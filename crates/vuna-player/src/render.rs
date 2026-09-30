//! Draws a [`Player`]'s video into the current OpenGL framebuffer (mpv's render API).
//!
//! The UI toolkit calls [`VideoRenderer::render`] right before it paints its own widgets, so the
//! video ends up underneath the controls in the same window.
//!
//! This talks to `libmpv2_sys` directly because the UI must never wait on mpv: rendering passes
//! `MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME = 0`, which libmpv2's safe wrapper can't express. With
//! mpv's default (blocking until the frame's display time) every UI repaint — e.g. the seek bar
//! following the mouse — was held back by video frame pacing.

use crate::{Error, Player};
use libmpv2::Mpv;
use libmpv2_sys as sys;
use std::ffi::{CStr, c_int, c_void};
use std::ptr;
use std::sync::Arc;

/// Resolves OpenGL function names, e.g. `eglGetProcAddress`.
pub type GetProcAddress<'a> = &'a dyn Fn(&CStr) -> *const c_void;

type UpdateFn = Box<dyn Fn() + Send + 'static>;

pub struct VideoRenderer {
    ctx: *mut sys::mpv_render_context,
    /// Owned by us, borrowed by mpv as the update callback's context; freed after `ctx`.
    update: *mut UpdateFn,
    /// Keeps the mpv core alive while the render context exists.
    _mpv: Arc<Mpv>,
}

unsafe extern "C" fn get_proc_address(
    ctx: *mut c_void,
    name: *const std::ffi::c_char,
) -> *mut c_void {
    // SAFETY: `ctx` points at a `GetProcAddress` that lives for the duration of
    // mpv_render_context_create, the only time mpv calls this (it resolves all GL functions then).
    let gl = unsafe { &*(ctx as *const GetProcAddress<'_>) };
    // SAFETY: mpv passes a NUL-terminated function name that stays valid during this call.
    let name = unsafe { CStr::from_ptr(name) };
    gl(name) as *mut c_void
}

unsafe extern "C" fn update_trampoline(ctx: *mut c_void) {
    // SAFETY: `ctx` is the `update` box, alive until after the render context is freed.
    let f = unsafe { &*(ctx as *const UpdateFn) };
    f();
}

impl VideoRenderer {
    /// Must be called on the thread that owns the current OpenGL context.
    /// `on_update` runs on an mpv thread whenever a new frame should be drawn; it must only
    /// schedule a redraw (no mpv calls).
    pub fn new(
        player: &Player,
        gl: GetProcAddress<'_>,
        on_update: impl Fn() + Send + 'static,
    ) -> Result<Self, Error> {
        let mpv = player.mpv().clone();
        let mut init = sys::mpv_opengl_init_params {
            get_proc_address: Some(get_proc_address),
            get_proc_address_ctx: &gl as *const GetProcAddress<'_> as *mut c_void,
        };
        let mut params = [
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_API_TYPE,
                data: c"opengl".as_ptr() as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: &mut init as *mut _ as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        let mut ctx: *mut sys::mpv_render_context = ptr::null_mut();
        // SAFETY: valid handle and a zero-terminated parameter list whose data outlives the call.
        let err = unsafe {
            sys::mpv_render_context_create(&mut ctx, mpv.ctx.as_ptr(), params.as_mut_ptr())
        };
        if err < 0 || ctx.is_null() {
            return Err(Error::Other(format!(
                "mpv_render_context_create failed ({err})"
            )));
        }
        let update: *mut UpdateFn = Box::into_raw(Box::new(Box::new(on_update)));
        // SAFETY: `ctx` is a live render context. `update` stays valid until Drop, which frees
        // the context (so mpv can no longer call the trampoline) before freeing `update`.
        unsafe {
            sys::mpv_render_context_set_update_callback(
                ctx,
                Some(update_trampoline),
                update as *mut c_void,
            );
        }
        player.renderer_attached();
        Ok(VideoRenderer {
            ctx,
            update,
            _mpv: mpv,
        })
    }

    /// Draws the current frame into framebuffer `fbo` (0 = the window) of `width`×`height`
    /// physical pixels. Never waits for the frame's display time.
    pub fn render(&self, fbo: i32, width: u32, height: u32) {
        self.render_flipped(fbo, width, height, true);
    }

    /// Like [`VideoRenderer::render`]; `flip_y` false renders top-down (for a texture that is
    /// sampled with a top-left origin).
    pub fn render_flipped(&self, fbo: i32, width: u32, height: u32, flip_y: bool) {
        let mut target = sys::mpv_opengl_fbo {
            fbo,
            w: width as c_int,
            h: height as c_int,
            internal_format: 0,
        };
        let mut flip_y: c_int = flip_y.into();
        let mut block: c_int = 0;
        let mut params = [
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_FBO,
                data: &mut target as *mut _ as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_FLIP_Y,
                data: &mut flip_y as *mut _ as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: &mut block as *mut _ as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: live context; parameters outlive the call.
        let err = unsafe { sys::mpv_render_context_render(self.ctx, params.as_mut_ptr()) };
        if err < 0 {
            tracing::warn!("mpv render failed ({err})");
        }
    }
}

impl Drop for VideoRenderer {
    fn drop(&mut self) {
        // SAFETY: `ctx` is freed exactly once; that also guarantees the update callback is no
        // longer called.
        unsafe { sys::mpv_render_context_free(self.ctx) };
        // SAFETY: `update` came from `Box::into_raw` in `new` and is freed exactly once, after
        // the only user of the pointer (the context) is gone.
        drop(unsafe { Box::from_raw(self.update) });
    }
}
