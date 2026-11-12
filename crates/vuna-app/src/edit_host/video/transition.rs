//! The editor's transitions (`vuna_videoedit::transition`): the panel over the band picks the
//! effect and its length for the whole edit. The player does not show it: it is made when the
//! video is exported.

use crate::app::App;
use crate::{AppWindow, TransitionState};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use vuna_videoedit::transition::{DEFAULT_SECS, Kind, Transition};

impl App {
    /// The panel's part of every sync.
    pub(super) fn transition_sync(&mut self) {
        let ui = self.ui();
        let st = ui.global::<TransitionState>();
        let Some(e) = self.front_editor() else {
            if st.get_open() {
                st.set_open(false);
            }
            return;
        };
        let t = e.edl.transition();
        st.set_kind(t.map_or(-1, |t| t.kind.index() as i32));
        st.set_secs(t.map_or(DEFAULT_SECS, |t| t.secs) as f32);
        st.set_joins(e.edl.kept_ranges().len().saturating_sub(1) as i32);
    }

    /// The panel's effect: -1 none, else a position in [`Kind::ALL`]. One undo step; the length
    /// stays what it was (the default for a first choice).
    fn set_transition_kind(&mut self, index: i32) {
        if let Some(e) = self.front_editor_mut()
            && !e.sound.recording()
            && !e.audio
        {
            let kind = usize::try_from(index).ok().and_then(|i| Kind::ALL.get(i));
            let secs = e.edl.transition().map_or(DEFAULT_SECS, |t| t.secs);
            let t = kind.map(|&k| Transition::new(k, secs));
            if e.edl.set_transition(t) {
                e.changed_keeping_range();
            }
        }
        self.video_edit_sync();
    }

    /// The panel's length. Applied when the slider is let go, so a drag is one undo step.
    fn set_transition_secs(&mut self, secs: f32, done: bool) {
        if !done {
            return;
        }
        if let Some(e) = self.front_editor_mut()
            && !e.sound.recording()
            && let Some(t) = e.edl.transition()
            && e.edl
                .set_transition(Some(Transition::new(t.kind, f64::from(secs))))
        {
            e.changed_keeping_range();
        }
        self.video_edit_sync();
    }
}

/// Connects the panel's callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<TransitionState>();
    on!(app, st.on_set_kind, |a, i| a.set_transition_kind(i));
    on!(app, st.on_set_secs, |a, v, done| a
        .set_transition_secs(v, done));
    let weak = ui.as_weak();
    st.on_close(move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<TransitionState>().set_open(false);
        }
    });
}
