//! Paste into the viewer (the clipboard button of the Photos page): a path on the clipboard
//! opens that file, a picture on the clipboard is shown as it is. A picture is kept as a PNG in
//! the app's cache (old ones are cleaned away) so the viewer and its editor can work on a file.

use super::App;
use super::photo_view::Target;
use crate::Strings;
use crate::clipboard::{self, Pasted};
use slint::ComponentHandle;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Pasted pictures older than this are removed.
const KEEP: Duration = Duration::from_secs(14 * 24 * 3600);

/// The file a pasted picture is kept in, named by the time.
fn new_file(now: chrono_like::Stamp) -> Option<PathBuf> {
    let dir = crate::png_cache::dir("pasted")?;
    // (Two pastes in one second do not overwrite each other.)
    let sub = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_millis());
    Some(dir.join(format!("clipboard-{}-{sub:03}.png", now.text())))
}

/// A date and time as `20261020-231501`, from the system clock (UTC; only a name).
mod chrono_like {
    pub struct Stamp(pub i64);

    impl Stamp {
        pub fn now() -> Stamp {
            Stamp(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64),
            )
        }

        pub fn text(&self) -> String {
            let days = self.0.div_euclid(86_400);
            let secs = self.0.rem_euclid(86_400);
            // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
            let z = days + 719_468;
            let era = z.div_euclid(146_097);
            let doe = z.rem_euclid(146_097);
            let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
            let y = yoe + era * 400;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = doy - (153 * mp + 2) / 5 + 1;
            let m = if mp < 10 { mp + 3 } else { mp - 9 };
            let y = if m <= 2 { y + 1 } else { y };
            format!(
                "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
                secs / 3600,
                secs % 3600 / 60,
                secs % 60
            )
        }
    }
}

/// Removes pasted pictures older than [`KEEP`] (best effort).
fn clean_old() {
    let Some(dir) = crate::png_cache::dir("pasted") else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > KEEP);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

impl App {
    /// The clipboard button: opens the file whose path is on the clipboard, or shows the picture
    /// that is. A word when there is neither.
    pub fn paste_from_clipboard(&mut self) {
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        match clipboard::get() {
            Pasted::File(path) => {
                if crate::app::photo_view::is_photo(&path) || crate::folder::is_video_file(&path) {
                    self.open_in_new_tab(&path);
                } else {
                    self.note_error(strings.get_paste_not_media());
                }
            }
            Pasted::Image {
                width,
                height,
                rgba,
            } => {
                let Some(path) = new_file(chrono_like::Stamp::now()) else {
                    self.note_error(strings.get_paste_failed());
                    return;
                };
                clean_old();
                match crate::png_cache::write(&path, width, height, &rgba) {
                    Ok(()) => {
                        self.open_photo(&path, None, Target::Front);
                        self.note(strings.get_paste_shown());
                    }
                    Err(e) => {
                        tracing::warn!("pasted picture not kept: {e}");
                        self.note_error(strings.get_paste_failed());
                    }
                }
            }
            Pasted::Nothing => self.note(strings.get_paste_nothing()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::chrono_like::Stamp;

    #[test]
    fn a_moment_is_named_by_its_date_and_time() {
        assert_eq!(Stamp(0).text(), "19700101-000000");
        assert_eq!(Stamp(1_000_000_000).text(), "20010909-014640");
        assert_eq!(Stamp(1_791_933_301).text(), "20261013-231501");
    }
}
