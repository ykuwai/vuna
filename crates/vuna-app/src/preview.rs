//! Hover previews on Home cards, like YouTube: one muted player, created on first use and
//! reused, drawing into its own texture that the hovered card shows over its thumbnail.

use crate::surface::VideoSurface;
use std::path::PathBuf;
use std::sync::Arc;
use vuna_core::{PlayerCommand, SeekTarget, TrackSelection};
use vuna_player::{GetProcAddress, Player, VideoRenderer};

pub struct Preview {
    player: Arc<Player>,
    renderer: Option<VideoRenderer>,
    surface: Option<VideoSurface>,
    /// The card being previewed ("section:index" as the UI names it) and its file.
    pub key: Option<String>,
    pub path: Option<PathBuf>,
    /// Where the preview started; the card shows it once playback moved past it.
    start: f64,
    /// Texture size in physical pixels.
    size: (u32, u32),
    /// A frame of this file is on screen (until then the card keeps its thumbnail).
    pub shown: bool,
}

impl Preview {
    pub fn new(on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let player = Player::new(on_change).map_err(|e| e.to_string())?;
        player.apply(PlayerCommand::SetMute(true));
        player.apply(PlayerCommand::SetSubtitle(TrackSelection::Off));
        Ok(Preview {
            player: Arc::new(player),
            renderer: None,
            surface: None,
            key: None,
            path: None,
            start: 0.0,
            size: (1, 1),
            shown: false,
        })
    }

    /// Starts previewing `path` at `start` for card `key`, drawn at `width`×`height` pixels.
    pub fn start(&mut self, key: String, path: PathBuf, start: f64, width: u32, height: u32) {
        self.key = Some(key);
        self.path = Some(path.clone());
        self.start = start;
        self.size = (width.max(1), height.max(1));
        self.shown = false;
        self.player.apply(PlayerCommand::Open {
            path,
            start: Some(start),
        });
        self.player
            .apply(PlayerCommand::SetAudio(TrackSelection::Off));
        self.player.apply(PlayerCommand::Play);
    }

    pub fn stop(&mut self) {
        if self.key.take().is_some() {
            self.player.apply(PlayerCommand::Stop);
        }
        self.path = None;
        self.shown = false;
    }

    /// Seconds into the file, while previewing.
    pub fn position(&self) -> Option<f64> {
        self.key.as_ref()?;
        Some(self.player.state().position)
    }

    /// Jumps to `fraction` (0..1) of the file: hovering along the card's bar.
    pub fn scrub(&self, fraction: f32) {
        if self.key.is_none() {
            return;
        }
        let duration = self.player.state().duration();
        if duration > 0.0 {
            self.player.apply(PlayerCommand::Seek(SeekTarget::Absolute(
                duration * f64::from(fraction.clamp(0.0, 1.0)),
            )));
        }
    }

    /// True once the new file is playing past its start, so its frames are the ones drawn.
    pub fn check_ready(&mut self) -> bool {
        if self.shown || self.key.is_none() {
            return self.shown;
        }
        let st = self.player.state();
        let same = st
            .media
            .as_ref()
            .is_some_and(|m| Some(&m.path) == self.path.as_ref());
        if same && st.position > self.start + 0.05 {
            self.shown = true;
        }
        self.shown
    }

    /// Draws the current frame into the preview texture. Returns a new Slint image when the
    /// texture was (re)created. Call in the rendering notifier, GL current.
    pub fn render(
        &mut self,
        gl: GetProcAddress<'_>,
        redraw: impl Fn() + Send + Sync + 'static,
        window: (u32, u32),
    ) -> Option<slint::Image> {
        self.key.as_ref()?;
        let surface = self.surface.get_or_insert_with(|| VideoSurface::new(gl));
        let fresh = surface
            .ensure(self.size.0, self.size.1)
            .then(|| surface.image())
            .flatten();
        if self.renderer.is_none() {
            match VideoRenderer::new(&self.player, gl, redraw) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    tracing::warn!("preview renderer: {e}");
                    return fresh;
                }
            }
        }
        if let Some(r) = &self.renderer {
            let (w, h) = surface.size();
            r.render_flipped(surface.fbo_id(), w, h, false);
        }
        surface.restore_window_target(window.0, window.1);
        fresh
    }

    /// Rendering teardown: free the GL side while the context is current.
    pub fn release_gl(&mut self) {
        self.renderer = None;
        if let Some(mut s) = self.surface.take() {
            s.release();
        }
    }
}
