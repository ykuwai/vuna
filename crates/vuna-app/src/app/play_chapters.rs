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
//!
//! While the memo is being written for this file, the line goes into what is being written (the
//! editor saves it); a memo being written for another file is saved first. Otherwise the memo is
//! read from the library and written back for this file, by its path: the editor's file is left
//! alone.

use super::*;
use crate::PlayState;

/// The chapter just added, whose name the list asks for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Naming {
    /// A memo line of the file `path`, at `at` seconds, in the library's memo.
    Memo { path: PathBuf, at: f64 },
    /// A memo line at `at` seconds in the memo being written.
    Draft(f64),
    /// A chapter of the library.
    Bookmark(i64),
}

impl App {
    /// The library's id of the file `path` and its memo as the library has it now (the page's
    /// copy is read again only after a save). The id is found as a save finds it (the page's,
    /// else by its path, else by its fingerprint): `None` when the file has none, so that a memo
    /// that could not be read is never written over.
    fn play_memo_of(&self, path: &Path) -> Option<(vuna_core::MediaId, String)> {
        let lib = self.library.as_ref()?;
        let media = self
            .page_notes_media()
            .or_else(|| lib.media_at(path).ok().flatten())
            .or_else(|| vuna_library::fingerprint(path).ok())?;
        let memo = lib.memo(&media).ok()?.map(|m| m.text).unwrap_or_default();
        Some((media, memo))
    }

    /// Writes `text` as the memo of `path` (a video), whose library id is `media`.
    fn play_write_memo(&self, path: &Path, media: &vuna_core::MediaId, text: &str) {
        let Some(lib) = self.library.as_ref() else {
            return;
        };
        let saved = if text.trim().is_empty() {
            lib.clear_memo(media)
        } else {
            lib.set_memo(vuna_library::StoredKind::Video, media, path, text)
        };
        match saved {
            Ok(()) => super::play_page::notes_changed(),
            Err(e) => tracing::warn!("memo: {e}"),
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
        if st.get_chapters_over() {
            st.set_chapters_over(false);
            self.play_stop_naming();
        } else if over {
            st.set_chapters_over(true);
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
        let (at, title, added, naming) = if memo_shown || !file_chapters {
            let Some(path) = self.play_item_path() else {
                return;
            };
            // A memo being written for another file is saved for that file first.
            let editing = st.get_memo_editing();
            let editors_file = self.play_memo_target().unwrap_or_else(|| path.clone());
            if editing && editors_file != path {
                self.play_flush_memo();
            }
            let in_draft = editing && editors_file == path;
            let (memo, media) = if in_draft {
                (st.get_memo_draft().to_string(), None)
            } else {
                match self.play_memo_of(&path) {
                    Some((media, memo)) => (memo, Some(media)),
                    None => {
                        tracing::warn!("chapter not added: {} has no id", path.display());
                        return;
                    }
                }
            };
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
            let naming = match media {
                None => {
                    st.set_memo_draft(text.into());
                    Naming::Draft(at)
                }
                Some(media) => {
                    if added {
                        self.play_write_memo(&path, &media, &text);
                    }
                    Naming::Memo { path, at }
                }
            };
            (at, title, added, Some(naming))
        } else {
            let before = self.video().markers().len();
            let Some(row) = self.add_chapter_at(time) else {
                return;
            };
            let markers = self.video().markers();
            let Some(m) = markers.get(row) else {
                return;
            };
            let title = m
                .title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| format!("{word} {}", row + 1));
            // A chapter of the file itself (or the first one, which has no row in the library
            // yet) cannot be named here: the list shows it without a field.
            let naming = m.bookmark.map(Naming::Bookmark);
            (m.time, title, markers.len() > before, naming)
        };
        self.play.naming = naming;
        if self.play.naming.is_some() {
            st.set_naming_time(vuna_core::memo::format_timestamp(at).into());
            st.set_naming_text(title.into());
            st.set_naming_seq(st.get_naming_seq().wrapping_add(1));
        } else {
            st.set_naming_time(SharedString::new());
        }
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
        let ui = self.ui();
        let st = ui.global::<PlayState>();
        st.set_naming_time(SharedString::new());
        match self.play.naming.take() {
            Some(Naming::Memo { path, at }) => {
                if self.play_item_path().as_ref() != Some(&path) {
                    return;
                }
                if let Some((media, memo)) = self.play_memo_of(&path)
                    && let Some(text) = vuna_core::memo::rename_chapter_line(&memo, at, name)
                {
                    self.play_write_memo(&path, &media, &text);
                }
            }
            Some(Naming::Draft(at)) => {
                if !st.get_memo_editing() {
                    return;
                }
                let draft = st.get_memo_draft().to_string();
                if let Some(text) = vuna_core::memo::rename_chapter_line(&draft, at, name) {
                    st.set_memo_draft(text.into());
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
    /// closed, another item on the page): the default name stays.
    pub fn play_stop_naming(&mut self) {
        self.play.naming = None;
        self.ui()
            .global::<PlayState>()
            .set_naming_time(SharedString::new());
    }
}
