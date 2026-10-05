//! "Save frame as image": the frame on screen goes to the Pictures folder as a PNG, and a note
//! with the path and a way to show it in the file manager comes up (`ui/framesaved.slint`).

use super::*;
use crate::{Strings, framefile};

impl App {
    /// Whether a frame taken now has the subtitles on it (Settings, Playback).
    pub(super) fn frame_subtitles(&self) -> bool {
        !self.prefs.borrow().frame_subtitles_off
    }

    /// Takes the frame now on screen and writes it into `Pictures/vuna` without overwriting
    /// anything. The grab and the encoding run on a worker thread, so playback never waits.
    pub fn save_frame(&self) {
        let Some(player) = self.video().player() else {
            return;
        };
        let video = self
            .video()
            .path
            .as_deref()
            .map(|p| {
                p.file_stem()
                    .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let stem = framefile::stem(&video, self.video().state.position);
        let ui = self.ui.clone();
        player.grab_frame_with(self.frame_subtitles(), move |grabbed| {
            let saved = grabbed.map_err(|e| e.to_string()).and_then(|f| {
                let dir = framefile::pictures_dir()
                    .map(|p| framefile::target_dir(&p))
                    .ok_or_else(|| "no Pictures folder".to_owned())?;
                framefile::save_png(&dir, &stem, f.width, f.height, &f.rgba)
                    .map_err(|e| format!("{}: {e}", dir.display()))
            });
            if let Err(e) = &saved {
                tracing::warn!("save frame: {e}");
            }
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = ui.upgrade() else { return };
                match saved {
                    Ok(path) => {
                        let st = ui.global::<crate::SavedFrame>();
                        st.set_path(path.to_string_lossy().as_ref().into());
                        st.set_shown(framefile::short(&path, 56).into());
                        st.set_seq(st.get_seq().wrapping_add(1));
                    }
                    Err(_) => {
                        ui.set_bezel_icon(slint::Image::default());
                        ui.set_bezel_text(ui.global::<Strings>().get_frame_save_failed());
                        ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
                    }
                }
            });
        });
    }

    /// "Show in the file manager" on the note: the saved picture, selected.
    pub fn reveal_saved_frame(&self, path: &str) {
        let path = PathBuf::from(path);
        if path.is_file() {
            self.reveal(&path);
        }
    }
}
