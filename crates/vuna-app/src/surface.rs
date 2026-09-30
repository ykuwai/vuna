//! The video surface: an offscreen OpenGL texture that mpv renders into, shown by Slint as an
//! ordinary `Image`. The video can then sit anywhere in the layout (between sidebars, in cards)
//! instead of being painted straight into the window's bottom-left corner.

use glow::HasContext;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

/// How long the wanted size must stay the same before a roomy texture is shrunk to fit.
const SETTLE: Duration = Duration::from_millis(250);

/// A texture and the framebuffer that renders into it.
type Target = (glow::Framebuffer, glow::Texture);

/// Creates a `width`×`height` RGBA texture and a framebuffer drawing into it. `sampled`: the
/// texture is also shown by Slint, so it gets linear filtering and clamped edges. Leaves no
/// texture, framebuffer or binding behind. `None` when the driver can't make them.
///
/// # Safety
/// GL must be current.
unsafe fn make_target(
    gl: &glow::Context,
    width: u32,
    height: u32,
    sampled: bool,
) -> Option<Target> {
    // SAFETY: as documented on the function.
    unsafe {
        let texture = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width as i32,
            height as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        if sampled {
            for (name, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
        }
        gl.bind_texture(glow::TEXTURE_2D, None);
        let Ok(fbo) = gl.create_framebuffer() else {
            gl.delete_texture(texture);
            return None;
        };
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        Some((fbo, texture))
    }
}

/// Deletes what [`make_target`] made.
///
/// # Safety
/// GL must be current, and the objects must be ours.
unsafe fn delete_target(gl: &glow::Context, (fbo, texture): Target) {
    // SAFETY: as documented on the function.
    unsafe {
        gl.delete_framebuffer(fbo);
        gl.delete_texture(texture);
    }
}

/// Keeps the scissor test off while it lives (a framebuffer blit is subject to it) and puts it
/// back as it was found, on every way out.
struct ScissorOff<'a> {
    gl: &'a glow::Context,
    was_on: bool,
}

impl<'a> ScissorOff<'a> {
    /// GL must be current.
    fn new(gl: &'a glow::Context) -> Self {
        // SAFETY: plain GL calls on the current context.
        let was_on = unsafe {
            let on = gl.is_enabled(glow::SCISSOR_TEST);
            gl.disable(glow::SCISSOR_TEST);
            on
        };
        ScissorOff { gl, was_on }
    }
}

impl Drop for ScissorOff<'_> {
    fn drop(&mut self) {
        if self.was_on {
            // SAFETY: as in `new`; a guard lives only within one call that has GL current.
            unsafe { self.gl.enable(glow::SCISSOR_TEST) };
        }
    }
}

/// The framebuffer of scratch target `slot`, at least `w`×`h`.
///
/// # Safety
/// GL must be current.
unsafe fn scratch_at(
    gl: &glow::Context,
    scratch: &mut [Option<Scratch>; 2],
    slot: usize,
    w: u32,
    h: u32,
) -> Option<glow::Framebuffer> {
    if let Some(s) = &scratch[slot]
        && s.size.0 >= w
        && s.size.1 >= h
    {
        return Some(s.target.0);
    }
    // SAFETY: as documented on the function.
    unsafe {
        if let Some(old) = scratch[slot].take() {
            delete_target(gl, old.target);
        }
        let target = make_target(gl, w, h, false)?;
        scratch[slot] = Some(Scratch {
            target,
            size: (w, h),
        });
        Some(target.0)
    }
}

pub struct VideoSurface {
    gl: glow::Context,
    fbo: Option<glow::Framebuffer>,
    texture: Option<glow::Texture>,
    size: (u32, u32),
    /// The size last asked of [`VideoSurface::ensure_room`], and since when.
    wanted: (u32, u32),
    wanted_since: Instant,
    /// Replaced textures, kept for a few frames: Slint still shows the old image until the new
    /// one is set on the next turn of the event loop, and must not draw a deleted texture.
    retired: Vec<(glow::Framebuffer, glow::Texture, u8)>,
    /// Two ping-pong targets for [`VideoSurface::sample`] (grown on demand).
    scratch: [Option<Scratch>; 2],
    /// The last attempt to make a texture failed (and was logged).
    failed: bool,
}

/// A small offscreen target that `sample` halves the picture into.
struct Scratch {
    target: Target,
    size: (u32, u32),
}

impl VideoSurface {
    /// `get_proc_address` from Slint's `GraphicsAPI::NativeOpenGL`; call while GL is current.
    pub fn new(get_proc_address: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void) -> Self {
        // SAFETY: the loader resolves functions of the current context.
        let gl = unsafe {
            glow::Context::from_loader_function_cstr(|name| get_proc_address(name) as *const _)
        };
        VideoSurface {
            gl,
            fbo: None,
            texture: None,
            size: (0, 0),
            wanted: (0, 0),
            wanted_since: Instant::now(),
            retired: Vec::new(),
            scratch: [None, None],
            failed: false,
        }
    }

    /// Whether [`VideoSurface::sample`] can work here (framebuffer blits need OpenGL 3.0 or
    /// OpenGL ES 3.0; an older context simply gets no ambient glow).
    pub fn can_sample(&self) -> bool {
        self.gl.version().major >= 3
    }

    /// Averages the `(x, y, w, h)` part of the picture (texture pixels, `y` counted from the
    /// picture's top) down to `out` pixels and reads them back as tightly packed RGBA, top row
    /// first. The picture is halved by linear blits until it is `out` big, so every pixel is
    /// a fair average of its part (a single blit would only look at 2x2 pixels of it). Call
    /// right after mpv drew, with the window's GL context current; a few tiny blits and one
    /// read of `out.0 * out.1 * 4` bytes, no shaders.
    pub fn sample(&mut self, rect: (u32, u32, u32, u32), out: (u32, u32)) -> Option<Vec<u8>> {
        let mut src_fbo = self.fbo?;
        let (mut sx, mut sy, mut sw, mut sh) = rect;
        let (tw, th) = self.size;
        if sw == 0 || sh == 0 || sx + sw > tw || sy + sh > th {
            return None;
        }
        let mut pixels = vec![0u8; (out.0 * out.1 * 4) as usize];
        let gl = &self.gl;
        let scratch = &mut self.scratch;
        // The scissor test that a blit is subject to comes back on every way out.
        let _scissor = ScissorOff::new(gl);
        // SAFETY: plain GL calls on the current context, on objects we created; the bindings
        // are put back as they were found.
        unsafe {
            let mut slot = 0;
            loop {
                let nw = (sw / 2).max(out.0);
                let nh = (sh / 2).max(out.1);
                let Some(target) = scratch_at(gl, scratch, slot, nw, nh) else {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                    return None;
                };
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(src_fbo));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
                gl.blit_framebuffer(
                    sx as i32,
                    sy as i32,
                    (sx + sw) as i32,
                    (sy + sh) as i32,
                    0,
                    0,
                    nw as i32,
                    nh as i32,
                    glow::COLOR_BUFFER_BIT,
                    glow::LINEAR,
                );
                src_fbo = target;
                (sx, sy, sw, sh) = (0, 0, nw, nh);
                slot ^= 1;
                if (nw, nh) == out {
                    break;
                }
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(src_fbo));
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(
                0,
                0,
                out.0 as i32,
                out.1 as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        Some(pixels)
    }

    /// Copies the whole picture into `dst` (which must be the same size, see
    /// [`VideoSurface::ensure`]) with a framebuffer blit. Returns false when this context
    /// can't blit (before OpenGL 3.0) or the sizes differ. Call with the window's GL context
    /// current, before mpv draws the next frame.
    pub fn copy_to(&self, dst: &VideoSurface) -> bool {
        let (Some(src_fbo), Some(dst_fbo)) = (self.fbo, dst.fbo) else {
            return false;
        };
        if self.size != dst.size || !self.can_sample() {
            return false;
        }
        let gl = &self.gl;
        let _scissor = ScissorOff::new(gl);
        // SAFETY: plain GL calls on the current context, on objects we created; the bindings
        // are put back as they were found.
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(src_fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(dst_fbo));
            let (w, h) = (self.size.0 as i32, self.size.1 as i32);
            gl.blit_framebuffer(
                0,
                0,
                w,
                h,
                0,
                0,
                w,
                h,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        true
    }

    /// Like [`VideoSurface::ensure`], but the texture may be larger than `width`×`height`: the
    /// caller draws into its top-left corner and shows only that part. While the size keeps
    /// changing (the window or the sidebar being resized) the texture is only ever grown, with
    /// room to spare, instead of being re-created on every step; once the size has settled, a
    /// texture much larger than needed is shrunk to fit. Returns true if it was (re)created.
    pub fn ensure_room(&mut self, width: u32, height: u32) -> bool {
        let (width, height) = (width.max(1), height.max(1));
        let now = Instant::now();
        let was_steady = now.duration_since(self.wanted_since) >= SETTLE;
        if self.wanted != (width, height) {
            self.wanted = (width, height);
            self.wanted_since = now;
        }
        let steady = now.duration_since(self.wanted_since) >= SETTLE;
        let (tw, th) = self.size;
        let fits = self.texture.is_some() && tw >= width && th >= height;
        let wasteful = u64::from(tw) * u64::from(th) > u64::from(width) * u64::from(height) * 3 / 2;
        let size = if !fits {
            if was_steady || self.texture.is_none() {
                // The first texture, or a single change (full screen, a maximize): exactly
                // what is needed.
                (width, height)
            } else {
                // Still changing: grow with room for the next steps.
                let roomy = |want: u32, have: u32| {
                    if want <= have {
                        have
                    } else {
                        (want + (want / 4).max(256)).next_multiple_of(64)
                    }
                };
                (roomy(width, tw), roomy(height, th))
            }
        } else if steady && wasteful {
            (width, height)
        } else {
            self.age_retired();
            return false;
        };
        self.ensure(size.0, size.1)
    }

    /// Makes sure the texture is `width`×`height`. Returns true if it was (re)created, in which
    /// case the Slint image must be rebuilt with [`VideoSurface::image`]. If the driver can't
    /// make the texture, this is logged once, the old texture (if any) stays and false is
    /// returned; the next call tries again.
    pub fn ensure(&mut self, width: u32, height: u32) -> bool {
        self.age_retired();
        let (width, height) = (width.max(1), height.max(1));
        if self.size == (width, height) && self.texture.is_some() {
            return false;
        }
        // SAFETY: plain GL object creation on the current context.
        let made = unsafe { make_target(&self.gl, width, height, true) };
        let Some((fbo, texture)) = made else {
            if !std::mem::replace(&mut self.failed, true) {
                tracing::warn!("video surface: no texture of {width}x{height} pixels");
            }
            return false;
        };
        self.failed = false;
        if let (Some(fbo), Some(texture)) = (self.fbo.take(), self.texture.take()) {
            self.retired.push((fbo, texture, 0));
        }
        self.texture = Some(texture);
        self.fbo = Some(fbo);
        self.size = (width, height);
        true
    }

    /// Framebuffer id to hand to mpv.
    pub fn fbo_id(&self) -> i32 {
        self.fbo.map(|f| f.0.get() as i32).unwrap_or(0)
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// A Slint image showing the texture (rebuild after `ensure` returns true).
    pub fn image(&self) -> Option<slint::Image> {
        let texture = self.texture?;
        let id = NonZeroU32::new(texture.0.get())?;
        // SAFETY: after `ensure` replaces a texture it stays alive for two more frames (see
        // `retired`), by which time the new image has replaced this one; the current texture
        // lives until `release`, at rendering teardown.
        Some(unsafe {
            slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(
                id,
                (self.size.0, self.size.1).into(),
            )
            .build()
        })
    }

    /// Back to drawing into the window after mpv rendered into our framebuffer.
    pub fn restore_window_target(&self, window_width: u32, window_height: u32) {
        // SAFETY: rebinding the default framebuffer on the current context.
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl
                .viewport(0, 0, window_width as i32, window_height as i32);
        }
    }

    /// Deletes replaced textures once no frame can show them any more (called every frame).
    fn age_retired(&mut self) {
        for r in &mut self.retired {
            r.2 += 1;
        }
        let (old, keep): (Vec<_>, Vec<_>) = self.retired.drain(..).partition(|r| r.2 > 2);
        self.retired = keep;
        // SAFETY: deleting objects we created on the current context.
        unsafe {
            for (fbo, texture, _) in old {
                delete_target(&self.gl, (fbo, texture));
            }
        }
    }

    /// Frees the GL objects; call while GL is current (rendering teardown).
    pub fn release(&mut self) {
        // SAFETY: deleting objects we created on the current context.
        unsafe {
            for (fbo, texture, _) in self.retired.drain(..) {
                delete_target(&self.gl, (fbo, texture));
            }
            for s in self.scratch.iter_mut().filter_map(Option::take) {
                delete_target(&self.gl, s.target);
            }
            if let (Some(fbo), Some(texture)) = (self.fbo.take(), self.texture.take()) {
                delete_target(&self.gl, (fbo, texture));
            }
        }
        self.size = (0, 0);
    }
}
