//! The editor's speed parts (`vuna_videoedit::speed`): the dragged range played faster or slower
//! in the result. The strip draws them as bands; a click on a band chooses its range again. The
//! player does not show it: it is made when the video is exported.

use super::Editor;
use crate::app::App;
use crate::{AppWindow, SpeedPart, VideoEditState};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

/// Hands the window the speed parts and the speed of the dragged range.
pub(super) fn push(e: &Editor, st: &VideoEditState<'_>) {
    let parts: Vec<SpeedPart> = e
        .edl
        .speeds()
        .iter()
        .map(|s| SpeedPart {
            start: s.start as f32,
            end: s.end as f32,
            factor: s.factor as f32,
        })
        .collect();
    st.set_speeds(ModelRc::new(VecModel::from(parts)));
    st.set_range_speed(e.range_speed() as f32);
}

impl Editor {
    /// The speed of the dragged range: 1 where nothing is set, the part's speed when the range
    /// lies in one part (or is exactly it), 0 when it holds several speeds.
    pub(super) fn range_speed(&self) -> f64 {
        let Some((a, b)) = self.tool_span() else {
            return 1.0;
        };
        let pieces = vuna_videoedit::speed::split(&[(a, b)], self.edl.speeds());
        match pieces.first() {
            Some(first) if pieces.iter().all(|p| (p.2 - first.2).abs() < 1e-9) => first.2,
            _ => 0.0,
        }
    }

    /// Plays the dragged range at `factor` (1 puts it back to normal), as one undo step.
    pub(super) fn set_range_speed(&mut self, factor: f64) {
        let Some((a, b)) = self.tool_span() else {
            return;
        };
        if self.edl.set_speed(a, b, factor) {
            self.changed_keeping_range();
        }
    }
}

impl App {
    fn video_edit_set_speed(&mut self, factor: f32) {
        if let Some(e) = self.front_editor_mut()
            && !e.sound.recording()
            && !e.exporting()
            && !e.audio
        {
            e.set_range_speed(f64::from(factor));
        }
        self.video_edit_sync();
    }

    pub(super) fn video_edit_split_range(&mut self) {
        if let Some(e) = self.front_editor_mut()
            && !e.sound.recording()
            && !e.exporting()
        {
            e.split_range();
        }
        self.video_edit_sync();
    }

    /// A click on a band: its part is the dragged range.
    fn video_edit_pick_speed(&mut self, index: i32) {
        let part = self.front_editor().and_then(|e| {
            usize::try_from(index)
                .ok()
                .and_then(|i| e.edl.speeds().get(i).copied())
        });
        if let Some(p) = part {
            self.video_edit_range(p.start, p.end);
        }
    }
}

/// Connects the speed callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<VideoEditState>();
    on!(app, st.on_set_speed, |a, f| a.video_edit_set_speed(f));
    on!(app, st.on_pick_speed, |a, i| a.video_edit_pick_speed(i));
}

impl App {
    /// A skip by `secs` in the editor: where it lands (from where the last skip was sent while
    /// the player is on its way, else from the playhead). The playhead shows it at once.
    pub fn video_edit_skip_target(&mut self, secs: f64) -> Option<f64> {
        let position = self.state().position;
        let e = self.front_editor_mut()?;
        let base = e.expected.map_or(position, |(t, _)| t);
        let target = (base + secs).clamp(0.0, e.edl.duration());
        e.expect_at(target);
        Some(target)
    }
}
