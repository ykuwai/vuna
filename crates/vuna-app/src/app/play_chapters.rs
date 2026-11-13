//! The play page's chapter list over the player (`PlayState.chapters-over`): what the chapter
//! button shows in full screen, where the column's list is out of sight, and when the video has
//! no chapters yet (an empty state that says how to make some). Its "Add a chapter here" (and
//! Shift+B on the play page) adds a chapter where the video is, with its name ready to be typed.
//!
//! The chapter goes where the page reads its chapters from (`vuna_core::memo::choose_chapters`):
//! a line of the memo when the memo's timestamp lines are the chapters, or when the video has no
//! chapters at all (the memo then gets a first line at 0:00 too, two lines being what makes the
//! memo the chapters); a chapter of the library (a bookmark, as Shift+B makes in a video tab)
//! when the file's chapters are shown, which a memo line would hide.

use super::*;
use crate::PlayState;

/// The chapter just added, whose name the list asks for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Naming {
    /// A memo line of the file `path`, at `at` seconds.
    Memo { path: PathBuf, at: f64 },
    /// A chapter of the library.
    Bookmark(i64),
}

impl App {
    /// The memo of the file on the page as the library has it now (the page's copy is read
    /// again only after a save).
    fn play_memo_now(&self) -> String {
        let media = self.page_notes_media();
        match (self.library.as_ref(), media) {
            (Some(lib), Some(media)) => lib
                .memo(&media)
                .ok()
                .flatten()
                .map(|m| m.text)
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// The chapter button of the play page's player: the list over the player in full screen
    /// and while there are no chapters; else the panel at the top of the column folds or opens.
    pub(super) fn play_toggle_chapters(&mut self) {
        let ui = self.ui();
        let st = ui.global::<PlayState>();
        // The press of this click put the list away already (it was outside the list).
        let press = ui.global::<crate::MarkEdit>().get_press_gen();
        if st.get_chapters_dismissed() == press {
            st.set_chapters_dismissed(-1);
            return;
        }
        let over = super::chrome_fullscreen(&ui) || st.get_chapter_count() == 0;
        if over || st.get_chapters_over() {
            st.set_chapters_over(!st.get_chapters_over());
        } else {
            st.set_panel_closed(!st.get_panel_closed());
        }
    }

    /// "Add a chapter here" on the play page (its list over the player, Shift+B): a chapter
    /// where the video is, kept where the page's chapters come from, and the list shows it with
    /// a field for its name.
    pub fn play_add_chapter(&mut self) {
        let Some(ov) = self.overlay_video.as_ref() else {
            return;
        };
        let time = ov.tab.state.position;
        let file_chapters = !ov.tab.markers().is_empty();
        let memo_shown = self.play.memo_markers.is_some();
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        let word = strings.get_chapter().to_string();
        let st = ui.global::<PlayState>();
        let (at, title, added) = if memo_shown || !file_chapters {
            let Some(path) = self.play_item_path() else {
                return;
            };
            let memo = self.play_memo_now();
            let stamps = vuna_core::memo::memo_timestamps(&memo);
            let n = stamps.len()
                + if stamps.is_empty() && time >= 1.0 {
                    2
                } else {
                    1
                };
            let title = format!("{word} {n}");
            let (text, at) =
                vuna_core::memo::add_chapter_line(&memo, time, &title, &format!("{word} 1"));
            let added = text != memo;
            let title = if added {
                title
            } else {
                stamps
                    .iter()
                    .find(|s| (s.time - at).abs() < 1.0)
                    .map(|s| s.title.clone())
                    .unwrap_or(title)
            };
            if added {
                self.play_write_memo(text);
            }
            self.play.naming = Some(Naming::Memo { path, at });
            (at, title, added)
        } else {
            let before = self.video().markers().len();
            let Some(row) = self.add_chapter_at(time) else {
                return;
            };
            let markers = self.video().markers();
            let Some(m) = markers.get(row) else {
                return;
            };
            self.play.naming = m.bookmark.map(Naming::Bookmark);
            let title = m
                .title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| format!("{word} {}", row + 1));
            (m.time, title, markers.len() > before)
        };
        st.set_naming_time(vuna_core::memo::format_timestamp(at).into());
        st.set_naming_text(title.into());
        st.set_naming_seq(st.get_naming_seq().wrapping_add(1));
        st.set_chapters_over(true);
        self.note(if added {
            strings.get_chapter_added()
        } else {
            strings.get_chapter_here()
        });
        self.poke();
    }

    /// The name typed for the chapter just added (Enter in the list's field).
    pub fn play_name_chapter(&mut self, name: &str) {
        self.ui()
            .global::<PlayState>()
            .set_naming_time(SharedString::new());
        match self.play.naming.take() {
            Some(Naming::Memo { path, at }) => {
                if self.play_item_path().as_ref() != Some(&path) {
                    return;
                }
                let memo = self.play_memo_now();
                if let Some(text) = vuna_core::memo::rename_chapter_line(&memo, at, name) {
                    self.play_write_memo(text);
                }
            }
            Some(Naming::Bookmark(id)) => {
                let Some(lib) = self.library.clone() else {
                    return;
                };
                let name = name.trim();
                let title = (!name.is_empty()).then_some(name);
                if let Err(e) = lib.update_bookmark(id, title, None) {
                    tracing::warn!("update_bookmark: {e}");
                }
                self.reload_bookmarks();
            }
            None => {}
        }
    }

    /// The name of the chapter just added is not asked for any more (Esc in the field, the list
    /// closed): the default name stays.
    pub fn play_stop_naming(&mut self) {
        self.play.naming = None;
        self.ui()
            .global::<PlayState>()
            .set_naming_time(SharedString::new());
    }

    /// Writes the memo of the file on the page now; the page reads it again.
    fn play_write_memo(&mut self, text: String) {
        // Not the editor's file: the one on the page.
        self.play_clear_memo_target();
        self.play_save_memo_now(text);
    }
}
