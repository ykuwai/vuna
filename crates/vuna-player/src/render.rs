//! Draws a [`Player`]'s video into the current OpenGL framebuffer (mpv's render API).
//!
//! The UI toolkit calls [`VideoRenderer::render`] right before it paints its own widgets, so the
//! video ends up underneath the controls in the same window.

use crate::{Error, Player};
use libmpv2::Mpv;
use libmpv2::render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType};
use std::ffi::{CStr, CString, c_void};
use std::sync::Arc;

/// Resolves OpenGL function names, e.g. `eglGetProcAddress`.
pub type GetProcAddress<'a> = &'a dyn Fn(&CStr) -> *const c_void;

pub struct VideoRenderer {
    // Declared before `_mpv` so it is dropped first: the context borrows the mpv core.
    ctx: RenderContext<'static>,
    _mpv: Arc<Mpv>,
}

/// Carries the borrowed `get_proc_address` through libmpv2's `'static` context type.
/// mpv resolves all GL functions inside `mpv_render_context_create`, so the pointer is only
/// dereferenced while [`VideoRenderer::new`] runs.
#[derive(Clone, Copy)]
struct ProcCtx(*const (dyn Fn(&CStr) -> *const c_void + 'static));

fn get_proc_address(ctx: &ProcCtx, name: &str) -> *mut c_void {
    let Ok(name) = CString::new(name) else {
        return std::ptr::null_mut();
    };
    // SAFETY: see `ProcCtx`.
    unsafe { (*ctx.0)(&name) as *mut c_void }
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
        // SAFETY: lifetime erasure only; the closure is not used after this function returns.
        let proc_ctx = ProcCtx(unsafe {
            std::mem::transmute::<
                *const (dyn Fn(&CStr) -> *const c_void + '_),
                *const (dyn Fn(&CStr) -> *const c_void + 'static),
            >(gl as *const _)
        });
        // SAFETY: the context never outlives `mpv`, which this struct keeps alive (drop order).
        let core: &'static Mpv = unsafe { &*Arc::as_ptr(&mpv) };
        let mut ctx = core.create_render_context(vec![
            RenderParam::ApiType(RenderParamApiType::OpenGl),
            RenderParam::InitParams(OpenGLInitParams {
                get_proc_address,
                ctx: proc_ctx,
            }),
        ])?;
        ctx.set_update_callback(on_update);
        player.renderer_attached();
        Ok(VideoRenderer { ctx, _mpv: mpv })
    }

    /// Draws the current frame into framebuffer `fbo` (0 = the window) of `width`×`height`
    /// physical pixels.
    pub fn render(&self, fbo: i32, width: u32, height: u32) {
        if let Err(e) = self
            .ctx
            .render::<ProcCtx>(fbo, width as i32, height as i32, true)
        {
            tracing::warn!("mpv render failed: {e}");
        }
    }
}
