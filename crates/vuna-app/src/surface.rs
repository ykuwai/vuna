//! The video surface: an offscreen OpenGL texture that mpv renders into, shown by Slint as an
//! ordinary `Image`. The video can then sit anywhere in the layout (between sidebars, in cards)
//! instead of being painted straight into the window's bottom-left corner.

use glow::HasContext;
use std::num::NonZeroU32;

pub struct VideoSurface {
    gl: glow::Context,
    fbo: Option<glow::Framebuffer>,
    texture: Option<glow::Texture>,
    size: (u32, u32),
    /// Replaced textures, kept for a few frames: Slint still shows the old image until the new
    /// one is set on the next turn of the event loop, and must not draw a deleted texture.
    retired: Vec<(glow::Framebuffer, glow::Texture, u8)>,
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
            retired: Vec::new(),
        }
    }

    /// Makes sure the texture is `width`×`height`. Returns true if it was (re)created, in which
    /// case the Slint image must be rebuilt with [`VideoSurface::image`].
    pub fn ensure(&mut self, width: u32, height: u32) -> bool {
        self.age_retired();
        let (width, height) = (width.max(1), height.max(1));
        if self.size == (width, height) && self.texture.is_some() {
            return false;
        }
        if let (Some(fbo), Some(texture)) = (self.fbo.take(), self.texture.take()) {
            self.retired.push((fbo, texture, 0));
        }
        // SAFETY: plain GL object creation on the current context.
        unsafe {
            let gl = &self.gl;
            let texture = gl.create_texture().expect("texture");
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
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            let fbo = gl.create_framebuffer().expect("framebuffer");
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.texture = Some(texture);
            self.fbo = Some(fbo);
        }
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
                self.gl.delete_framebuffer(fbo);
                self.gl.delete_texture(texture);
            }
        }
    }

    /// Frees the GL objects; call while GL is current (rendering teardown).
    pub fn release(&mut self) {
        // SAFETY: deleting objects we created on the current context.
        unsafe {
            for (fbo, texture, _) in self.retired.drain(..) {
                self.gl.delete_framebuffer(fbo);
                self.gl.delete_texture(texture);
            }
            if let Some(fbo) = self.fbo.take() {
                self.gl.delete_framebuffer(fbo);
            }
            if let Some(texture) = self.texture.take() {
                self.gl.delete_texture(texture);
            }
        }
        self.size = (0, 0);
    }
}
