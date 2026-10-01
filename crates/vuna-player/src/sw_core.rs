//! What the scene detector and the seek-bar thumbnailer have in common: a silent libmpv core
//! whose video is rendered into CPU memory with the software render API, driven by one worker
//! thread that sleeps until mpv, the renderer or the owner wakes it.
//!
//! The two engines differ in what they do with the frames; the mpv options, the load and seek
//! logic and the frame analysis stay with them.

use std::ffi::{CStr, c_int, c_void};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use libmpv2::Mpv;
use libmpv2_sys as sys;

/// Pixel format requested from the software renderer: 4 bytes per pixel, R at the lowest
/// address, the 4th byte undefined.
const SW_FORMAT: &CStr = c"rgb0";
/// Alignment recommended by `render.h` for the SW pointer and stride.
pub(crate) const SW_ALIGN: usize = 64;

/// Why a worker stops.
pub(crate) enum Exit {
    Shutdown,
    Failed(String),
}

/// The wakeup flags plus whatever the engine's owner wants to hand to its worker (`U`).
#[derive(Default)]
pub(crate) struct State<U> {
    pub(crate) shutdown: bool,
    /// Set by mpv's wakeup callback: there may be new events in the queue.
    mpv_wakeup: bool,
    /// Set by the render update callback: `mpv_render_context_update` should be called.
    render_update: bool,
    pub(crate) user: U,
}

/// One mutex + condvar for every kind of wakeup, so the worker can sleep on all of them at once.
#[derive(Default)]
pub(crate) struct Shared<U> {
    state: Mutex<State<U>>,
    cond: Condvar,
}

impl<U> Shared<U> {
    pub(crate) fn lock(&self) -> MutexGuard<'_, State<U>> {
        // Poisoning can only come from a panic while holding this short lock; the state stays
        // consistent, so keep going (this also runs inside mpv's C callbacks, which must not
        // panic).
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn signal(&self, f: impl FnOnce(&mut State<U>)) {
        f(&mut self.lock());
        self.cond.notify_all();
    }
}

/// mpv's wakeup callback. `ctx` is the `Shared<U>` pointer registered in [`SwCore::new`].
unsafe extern "C" fn on_mpv_wakeup<U>(ctx: *mut c_void) {
    // SAFETY: see `SwCore::new` for why `ctx` is valid whenever mpv calls this.
    let shared = unsafe { &*(ctx as *const Shared<U>) };
    shared.signal(|s| s.mpv_wakeup = true);
}

/// The render context's update callback; `ctx` as for [`on_mpv_wakeup`].
unsafe extern "C" fn on_render_update<U>(ctx: *mut c_void) {
    // SAFETY: see `SwCore::new` for why `ctx` is valid whenever mpv calls this.
    let shared = unsafe { &*(ctx as *const Shared<U>) };
    shared.signal(|s| s.render_update = true);
}

/// The mpv core, its software render context and the frame buffer. Lives on the worker only.
pub(crate) struct SwCore<U> {
    /// Freed in `Drop::drop`, before the core (`mpv`) is destroyed, as render.h requires.
    render: *mut sys::mpv_render_context,
    // Fields drop in this order after `drop` ran: the core goes before `shared`.
    pub(crate) mpv: Mpv,
    shared: Arc<Shared<U>>,
    width: u32,
    height: u32,
    stride: usize,
    /// Stride-padded rgb0 target, over-allocated so it can start at a 64-byte boundary.
    buffer: Vec<u8>,
}

impl<U> SwCore<U> {
    /// Attaches a software render context to `mpv` (which must be set to `vo=libmpv`) and hooks
    /// the wakeup callbacks up to `shared`. The render target is `width` x `height` pixels.
    ///
    /// The render context has to exist before a file is loaded so that the VO can attach to it.
    pub(crate) fn new(
        mpv: Mpv,
        shared: Arc<Shared<U>>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let mut core = Self {
            render: ptr::null_mut(),
            mpv,
            shared,
            width: 0,
            height: 0,
            stride: 0,
            buffer: Vec::new(),
        };
        core.resize(width, height);

        // The one lifetime argument for the callback context pointer: it is `Arc::as_ptr` of
        // `core.shared`, an `Arc` that `core` keeps alive until after `Drop::drop` has cleared
        // the wakeup callback and freed the render context (freeing the context guarantees its
        // update callback is not called again). So mpv can only call the callbacks while
        // the pointee exists.
        let ctx = Arc::as_ptr(&core.shared) as *mut c_void;
        // SAFETY: valid handle; `ctx` is valid as argued above.
        unsafe {
            sys::mpv_set_wakeup_callback(core.mpv.ctx.as_ptr(), Some(on_mpv_wakeup::<U>), ctx)
        };

        let mut params = [
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_API_TYPE,
                data: c"sw".as_ptr() as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: valid handle; params are terminated by INVALID and alive for the call.
        let err = unsafe {
            sys::mpv_render_context_create(
                &mut core.render,
                core.mpv.ctx.as_ptr(),
                params.as_mut_ptr(),
            )
        };
        if err < 0 || core.render.is_null() {
            core.render = ptr::null_mut();
            return Err(format!(
                "mpv_render_context_create(sw) failed: {}",
                sys::mpv_error_str(err)
            ));
        }
        // SAFETY: valid render context; `ctx` is valid as argued above.
        unsafe {
            sys::mpv_render_context_set_update_callback(
                core.render,
                Some(on_render_update::<U>),
                ctx,
            )
        };
        Ok(core)
    }

    pub(crate) fn shared(&self) -> &Arc<Shared<U>> {
        &self.shared
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn stride(&self) -> usize {
        self.stride
    }

    /// Changes the render target's size, clearing its content.
    pub(crate) fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.stride = (width as usize * 4).next_multiple_of(SW_ALIGN);
        self.buffer = vec![0; self.stride * height as usize + SW_ALIGN];
    }

    /// The rendered rgb0 image: rows of `stride()` bytes, `height()` of them (there may be more
    /// bytes after them).
    pub(crate) fn image(&self) -> &[u8] {
        &self.buffer[self.buffer.as_ptr().align_offset(SW_ALIGN)..]
    }

    /// Whether the worker was asked to stop.
    pub(crate) fn shutdown_requested(&self) -> bool {
        self.shared.lock().shutdown
    }

    /// Whether mpv has a new video frame ready to be rendered. Must be called from the thread
    /// that renders.
    pub(crate) fn frame_ready(&self) -> bool {
        // SAFETY: valid render context, called from the only thread that renders.
        let flags = unsafe { sys::mpv_render_context_update(self.render) };
        flags & u64::from(sys::mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME) != 0
    }

    /// What the frame `mpv_render_context_render` would draw next is; `None` if mpv can't say.
    pub(crate) fn next_frame_info(&self) -> Option<sys::mpv_render_frame_info> {
        let mut info = sys::mpv_render_frame_info {
            flags: 0,
            target_time: 0,
        };
        let param = sys::mpv_render_param {
            type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_NEXT_FRAME_INFO,
            data: &mut info as *mut sys::mpv_render_frame_info as *mut c_void,
        };
        // SAFETY: valid render context; `param.data` points to a live `mpv_render_frame_info`.
        let err = unsafe { sys::mpv_render_context_get_info(self.render, param) };
        (err >= 0).then_some(info)
    }

    /// Renders the current video frame into the buffer, without waiting for its display time.
    pub(crate) fn render(&mut self) -> Result<(), Exit> {
        let offset = self.buffer.as_ptr().align_offset(SW_ALIGN);
        let target = self.buffer[offset..].as_mut_ptr();
        let mut size: [c_int; 2] = [self.width as c_int, self.height as c_int];
        let mut stride: usize = self.stride;
        let mut block: c_int = 0;
        let mut params = [
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_SIZE,
                data: size.as_mut_ptr() as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_FORMAT,
                data: SW_FORMAT.as_ptr() as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_STRIDE,
                data: &mut stride as *mut usize as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_POINTER,
                data: target as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: &mut block as *mut c_int as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: `target` points to at least `stride * height` writable bytes aligned to 64
        // (the buffer has `SW_ALIGN` spare bytes after the offset), and every param points to a
        // live local of the documented type.
        let err = unsafe { sys::mpv_render_context_render(self.render, params.as_mut_ptr()) };
        if err < 0 {
            return Err(Exit::Failed(format!(
                "mpv_render_context_render failed: {}",
                sys::mpv_error_str(err)
            )));
        }
        Ok(())
    }

    pub(crate) fn clear_wakeups(&self) {
        let mut state = self.shared.lock();
        state.mpv_wakeup = false;
        state.render_update = false;
    }

    /// Blocks until something happened since `clear_wakeups` (an mpv event or a render update),
    /// `wake` says so for the state, shutdown, or `deadline` (`None`: no limit).
    pub(crate) fn sleep(
        &self,
        deadline: Option<Instant>,
        wake: impl Fn(&State<U>) -> bool,
    ) -> Result<(), Exit> {
        let mut state = self.shared.lock();
        loop {
            if state.shutdown {
                return Err(Exit::Shutdown);
            }
            if state.mpv_wakeup || state.render_update || wake(&state) {
                return Ok(());
            }
            state = match deadline {
                None => self
                    .shared
                    .cond
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                        return Ok(());
                    };
                    self.shared
                        .cond
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }
}

impl<U> Drop for SwCore<U> {
    fn drop(&mut self) {
        // SAFETY: `render` was created for `mpv`, is freed exactly once, and before `mpv` is
        // destroyed, as render.h requires. Clearing the wakeup callback keeps mpv from calling
        // it while the core shuts down.
        unsafe {
            if !self.render.is_null() {
                sys::mpv_render_context_free(self.render);
            }
            sys::mpv_set_wakeup_callback(self.mpv.ctx.as_ptr(), None, ptr::null_mut());
        }
    }
}
