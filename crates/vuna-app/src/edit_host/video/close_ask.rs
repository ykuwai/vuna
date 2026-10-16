//! Closing the editor (its x, or the tab or the window it is in) while an edit is not yet
//! exported: a small sheet asks whether to keep the cuts (saved next to the video and listed in
//! Video editing), throw them away, or not close after all.
//!
//! It never meets the other question, "stop the export and close?": that one is asked while an
//! export runs, this one only when none does (see [`verdict`]). Both are answered before
//! anything is closed, and a close that was answered is not asked about again.

use super::*;
use crate::EditKeepState;
use slint::platform::Key;

/// What closing does with the editor as it stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Nothing to ask.
    Close,
    /// An export runs: closing stops it, so the user is asked first.
    StopExport,
    /// The edit is not exported and was changed: keep it or not?
    AskKeep,
}

/// The one rule for the two questions: a running export is asked about first, and only when none
/// runs an edit that is worth keeping asks about its cuts.
pub(super) fn verdict(exporting: bool, unsettled: bool) -> Verdict {
    if exporting {
        Verdict::StopExport
    } else if unsettled {
        Verdict::AskKeep
    } else {
        Verdict::Close
    }
}

/// The closing the question waits for, and when it opened.
#[derive(Default)]
pub(super) struct KeepAsk {
    pending: Option<(Closing, Instant)>,
}

impl KeepAsk {
    /// The question is open for `closing`; if it is already open, the wider closing is kept and
    /// so is the moment it opened.
    fn open_for(&mut self, closing: Closing) {
        self.pending = Some(match self.pending {
            Some((old, at)) if keep_breadth(old) >= keep_breadth(closing) => (old, at),
            Some((_, at)) => (closing, at),
            None => (closing, Instant::now()),
        });
    }

    pub(super) fn is_open(&self) -> bool {
        self.pending.is_some()
    }
}

/// How many recordings vuna made for `video` (what discarding its edit deletes with it).
pub(super) fn take_count(video: &Path) -> usize {
    std::fs::read_dir(sidecar::takes_dir(video))
        .map(|d| {
            d.flatten()
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with("take-") && name.to_ascii_lowercase().ends_with(".wav")
                })
                .count()
        })
        .unwrap_or(0)
}

/// How much a closing takes with it, for this question: closing the editor's tab takes the
/// editor with it, so it is wider than closing the editor alone.
fn keep_breadth(closing: Closing) -> u8 {
    match closing {
        Closing::Editor => 0,
        Closing::Tab(_) => 1,
        Closing::Window => 2,
        Closing::Quit => 3,
    }
}

/// Whether `closing`, asked while the question is open, waits for it too: only what takes the
/// editor with it does. Another tab of the window closes as usual.
fn waits_for_keep(closing: Closing, editor_tab: Option<TabId>) -> bool {
    match closing {
        Closing::Tab(id) => editor_tab == Some(id),
        _ => true,
    }
}

impl Editor {
    /// The edit has cuts that were made in this editor, that are not exported, and that would be
    /// lost from the list if nobody said to keep them. An edit that is just as it was saved (the
    /// editor was opened on it from the list, and nothing was changed) is not asked about again.
    pub(super) fn unsettled(&self) -> bool {
        self.store.is_some()
            && self.touched
            && self.state == EditState::Editing
            && self.edl.has_work()
    }
}

impl Slot {
    /// What closing `closing` does, for the editor this slot has.
    pub(super) fn verdict(&self, closing: Closing) -> Verdict {
        let Some(e) = self
            .editor
            .as_ref()
            .filter(|e| !matches!(closing, Closing::Tab(id) if id != e.tab))
        else {
            return Verdict::Close;
        };
        verdict(e.exporting(), e.unsettled())
    }
}

impl App {
    /// Before `closing` goes (the export question was not needed): when the edit is worth
    /// keeping, the sheet opens and `true` says to wait for its answer.
    pub(super) fn ask_keep(&mut self, closing: Closing) -> bool {
        // Asked again while open (the system's close, say): the question stays, widened. A
        // close that does not take the editor with it (another tab) is not held by it.
        if self.slot().ask.is_open() {
            let editor_tab = self.slot().editor.as_ref().map(|e| e.tab);
            if !waits_for_keep(closing, editor_tab) {
                return false;
            }
            self.slot_mut().ask.open_for(closing);
            return true;
        }
        if self.slot().verdict(closing) != Verdict::AskKeep {
            return false;
        }
        self.slot_mut().ask.open_for(closing);
        let ui = self.ui();
        let st = ui.global::<EditKeepState>();
        // "Keep the edit" has the focus: Enter alone never throws cuts away.
        st.set_focus(0);
        let name = self.slot().editor.as_ref().and_then(|e| e.path.file_name());
        st.set_name(
            name.map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
        );
        // Written now, so the question can say whether the edit is safe next to the video.
        let (save_error, takes) = self
            .slot()
            .editor
            .as_ref()
            .map(|e| {
                let error = e.store.and_then(|s| {
                    s.flush_one(&e.path);
                    s.last_error(&e.path)
                });
                (error.unwrap_or_default(), take_count(&e.path))
            })
            .unwrap_or_default();
        st.set_save_error(save_error.into());
        st.set_takes(i32::try_from(takes).unwrap_or(i32::MAX));
        st.set_open(true);
        true
    }

    fn keep_closed(&mut self) -> Option<(Closing, Instant)> {
        self.ui().global::<EditKeepState>().set_open(false);
        self.slot_mut().ask.pending.take()
    }

    /// "Keep the edit": it stays saved and listed, and what waited closes.
    fn keep_yes(&mut self) {
        let Some((closing, _)) = self.keep_closed() else {
            return;
        };
        self.finish_closing(closing);
    }

    /// "Discard the edit": the sidecar and the entry go (the video is not touched), and what
    /// waited closes. Ignored for a moment after the question opened, so a held key cannot
    /// answer it.
    fn keep_discard(&mut self) {
        match self.slot().ask.pending {
            Some((_, at)) if at.elapsed() >= ARM_AFTER => {}
            _ => return,
        }
        let Some((closing, _)) = self.keep_closed() else {
            return;
        };
        let path = self.slot().editor.as_ref().map(|e| e.path.clone());
        if let (Some(path), Some(store)) = (path, edit_store()) {
            self.discard_edit_in(store, &path);
            self.video_edits_refresh();
        }
        self.finish_closing(closing);
    }

    /// "Cancel", Esc, or a click beside the question: nothing is closed.
    fn keep_cancel(&mut self) {
        self.keep_closed();
    }

    /// Does the closing that waited for an answer. The editor is dropped first, so the closing
    /// that follows does not ask again.
    fn finish_closing(&mut self, closing: Closing) {
        match closing {
            Closing::Editor => self.video_edit_close_now(),
            Closing::Tab(id) => {
                self.video_edit_stop();
                self.close_by_id(id);
            }
            Closing::Window => {
                self.video_edit_stop();
                crate::windows::request_close(self.window);
            }
            // Not from inside this window's callback (see `windows::quit`). Quitting goes on
            // the usual way: another window that exports or has an edit to keep asks too.
            Closing::Quit => {
                self.video_edit_stop();
                let _ = slint::invoke_from_event_loop(crate::windows::quit);
            }
        }
    }

    /// While the question is open it has the keyboard, and every key stops here. Left, Right and
    /// Tab move between its buttons, Enter presses the one with the ring, Esc cancels.
    pub(super) fn keep_confirm_key(&mut self, text: &str) -> bool {
        if !self.slot().ask.is_open() {
            return false;
        }
        let is = |k: Key| text == slint::SharedString::from(k).as_str();
        let ui = self.ui();
        let st = ui.global::<EditKeepState>();
        // The buttons stand Cancel, Discard, Keep from the left: 2, 1, 0.
        let focus = st.get_focus();
        if is(Key::LeftArrow) || is(Key::Backtab) {
            st.set_focus((focus + 1) % 3);
        } else if is(Key::RightArrow) || is(Key::Tab) {
            st.set_focus((focus + 2) % 3);
        } else if is(Key::Return) {
            match focus {
                0 => self.keep_yes(),
                1 => self.keep_discard(),
                _ => self.keep_cancel(),
            }
        } else if is(Key::Escape) {
            self.keep_cancel();
        }
        true
    }
}

/// Connects the question's buttons.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<EditKeepState>();
    let a = app.clone();
    st.on_keep(move || a.borrow_mut().keep_yes());
    let a = app.clone();
    st.on_discard(move || a.borrow_mut().keep_discard());
    let a = app.clone();
    st.on_cancel(move || a.borrow_mut().keep_cancel());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(dir: &Path) -> Editor {
        let video = dir.join("clip.mp4");
        std::fs::write(&video, b"video").unwrap();
        let store: &'static EditStore = Box::leak(Box::new(EditStore::with_debounce(
            dir.join("data").join(EDITS_FILE),
            Duration::from_secs(3600),
        )));
        let load = (Arc::new(Mutex::new(Load::Reading)), CancelFlag::new());
        let mut e = Editor::with_load(7, video, 60.0, None, load);
        e.store = Some(store);
        e
    }

    #[test]
    fn the_two_questions_never_meet() {
        // A running export is asked about first, whatever the state of the cuts.
        assert_eq!(verdict(true, true), Verdict::StopExport);
        assert_eq!(verdict(true, false), Verdict::StopExport);
        assert_eq!(verdict(false, true), Verdict::AskKeep);
        assert_eq!(verdict(false, false), Verdict::Close);
    }

    #[test]
    fn nothing_is_asked_when_nothing_was_cut() {
        let dir = tempfile::tempdir().unwrap();
        let slot = Slot {
            editor: Some(editor(dir.path())),
            ..Slot::default()
        };
        assert_eq!(slot.verdict(Closing::Editor), Verdict::Close);
        assert_eq!(slot.verdict(Closing::Window), Verdict::Close);
    }

    #[test]
    fn a_changed_edit_that_is_not_exported_asks() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor(dir.path());
        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        assert!(e.unsettled());
        let tab = e.tab;
        let slot = Slot {
            editor: Some(e),
            ..Slot::default()
        };
        assert_eq!(slot.verdict(Closing::Editor), Verdict::AskKeep);
        assert_eq!(slot.verdict(Closing::Window), Verdict::AskKeep);
        assert_eq!(slot.verdict(Closing::Quit), Verdict::AskKeep);
        assert_eq!(slot.verdict(Closing::Tab(tab)), Verdict::AskKeep);
        // Another tab closing is none of this editor's business.
        assert_eq!(slot.verdict(Closing::Tab(tab + 1)), Verdict::Close);
    }

    #[test]
    fn an_exported_edit_does_not_ask() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor(dir.path());
        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        e.remember_export(Path::new("/out/clip cut.mp4"));
        assert!(!e.unsettled());
        // Changed again after the export: asks again.
        e.edl.split(40.0);
        e.changed();
        assert!(e.unsettled());
    }

    #[test]
    fn an_edit_opened_from_the_list_and_left_alone_does_not_ask_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = editor(dir.path());
        first.edl.split(20.0);
        first.edl.set_kept(1, false);
        first.changed();
        let video = first.path.clone();
        drop(first);
        let sc = sidecar::read(&video).unwrap().expect("saved");

        let mut again = editor(dir.path());
        again.edl = sc.edit_list().unwrap();
        again.state = sc.state;
        again.loaded = Some(sc);
        assert!(!again.unsettled(), "nothing changed in this editor");
        again.edl.split(30.0);
        again.changed();
        assert!(again.unsettled());
    }

    #[test]
    fn an_edit_back_to_nothing_does_not_ask() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor(dir.path());
        e.edl.split(20.0);
        e.changed();
        assert!(e.edl.undo());
        e.changed();
        assert!(!e.unsettled());
    }

    #[test]
    fn keeping_lists_the_edit_and_discarding_removes_the_sidecar_and_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor(dir.path());
        let (store, video) = (e.store.unwrap(), e.path.clone());
        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        // Keep: written at once, found by the page.
        store.flush_one(&video);
        assert!(sidecar::read(&video).unwrap().is_some());
        assert!(store.contains(&video));
        assert_eq!(store.list().len(), 1);

        // Discard: the sidecar and the entry are gone, the video is not touched, and the
        // editor is empty, so closing it keeps nothing.
        store.discard(&video).unwrap();
        e.start_over();
        assert!(sidecar::read(&video).unwrap().is_none());
        assert!(!store.contains(&video));
        assert!(store.list().is_empty());
        assert_eq!(std::fs::read(&video).unwrap(), b"video");
        assert!(!e.edl.is_modified());
        assert!(!e.unsettled());
        drop(e);
        // Nothing waits to bring the edit back when the editor goes.
        assert!(sidecar::read(&video).unwrap().is_none());
    }

    #[test]
    fn the_recordings_a_discard_deletes_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        assert_eq!(take_count(&video), 0);
        let takes = sidecar::takes_dir(&video);
        std::fs::create_dir_all(&takes).unwrap();
        for name in ["take-1.wav", "take-2.WAV", "notes.wav", ".take-3.wav.vuna-tmp-1-1"] {
            std::fs::write(takes.join(name), b"x").unwrap();
        }
        assert_eq!(take_count(&video), 2);
    }

    #[test]
    fn closing_another_tab_is_not_held_by_the_question() {
        assert!(!waits_for_keep(Closing::Tab(4), Some(3)));
        assert!(waits_for_keep(Closing::Tab(3), Some(3)));
        assert!(waits_for_keep(Closing::Window, Some(3)));
        assert!(waits_for_keep(Closing::Quit, None));
        // Closing the editor's tab while "close the editor" is asked: the tab is what waits.
        let mut ask = KeepAsk::default();
        ask.open_for(Closing::Editor);
        ask.open_for(Closing::Tab(3));
        assert_eq!(ask.pending.map(|p| p.0), Some(Closing::Tab(3)));
        ask.open_for(Closing::Editor);
        assert_eq!(ask.pending.map(|p| p.0), Some(Closing::Tab(3)));
    }

    #[test]
    fn a_question_asked_again_is_kept_wide_and_keeps_its_moment() {
        let mut ask = KeepAsk::default();
        assert!(!ask.is_open());
        ask.open_for(Closing::Tab(3));
        let (_, at) = ask.pending.unwrap();
        ask.open_for(Closing::Window);
        assert_eq!(ask.pending.map(|p| p.0), Some(Closing::Window));
        assert_eq!(ask.pending.map(|p| p.1), Some(at));
        // A narrower one does not shrink it.
        ask.open_for(Closing::Tab(3));
        assert_eq!(ask.pending.map(|p| p.0), Some(Closing::Window));
        ask.open_for(Closing::Quit);
        assert_eq!(ask.pending.map(|p| p.0), Some(Closing::Quit));
    }
}
