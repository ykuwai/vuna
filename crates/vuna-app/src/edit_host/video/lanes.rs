//! What masks and videos over the picture share (videolanes.slint): one is chosen, a bar on a
//! lane is moved in time, onto another lane or trimmed, a box over the picture is dragged, a
//! motion point is taken away, the chosen one is deleted. Both live in the edit list
//! (`vuna_videoedit::Layers`), so every change is one step of its single undo history, and both
//! sit on lanes by the same rule (`vuna_videoedit::lane`).

use super::{App, Chosen, Editor, Last};
use crate::{LaneBar, PictureBox};
use slint::{ModelRc, VecModel};
use vuna_videoedit::lane::{self, OnLane};
use vuna_videoedit::mask::{Mask, Picture, Rect};
use vuna_videoedit::{Layers, MediaIndex, OverlayClip, keyframe, overlay};

/// The picture the player's filters get, and the shown picture's width over height.
pub(super) fn picture_of(index: &MediaIndex) -> Option<(Picture, f64)> {
    let v = index.main_video()?;
    let pic = Picture::coded(&index.streams[v]);
    let (w, h) = pic.display_size();
    (w > 0 && h > 0).then(|| (pic, f64::from(w) / f64::from(h)))
}

/// The shown picture's width over height (16:9 while it is not known).
pub(super) fn aspect_of(e: &Editor) -> f64 {
    e.index
        .as_deref()
        .and_then(picture_of)
        .map_or(16.0 / 9.0, |(_, a)| a)
}

/// A bar from `start` to `end` on `lane`, with its motion points at `keys`.
pub(super) fn bar(
    item: &impl OnLane,
    selected: Option<u64>,
    keys: impl IntoIterator<Item = f64>,
) -> LaneBar {
    let keys: Vec<f32> = keys.into_iter().map(|t| t as f32).collect();
    let (start, end) = item.span();
    LaneBar {
        id: item.id() as i32,
        lane: item.lane() as i32,
        start: start as f32,
        end: end as f32,
        selected: Some(item.id()) == selected,
        keys: ModelRc::new(VecModel::from(keys)),
        ..LaneBar::default()
    }
}

/// A box over the picture at `r`; `radius` is a fraction of its shorter side.
pub(super) fn picture_box(id: u64, r: Rect, selected: bool, radius: f64) -> PictureBox {
    PictureBox {
        id: id as i32,
        x: r.x as f32,
        y: r.y as f32,
        w: r.w as f32,
        h: r.h as f32,
        selected,
        radius: radius as f32,
        ..PictureBox::default()
    }
}

/// One kind's part of the window: which one is chosen, and what the window last got.
#[derive(Default)]
pub(super) struct LaneUi {
    selected: Option<u64>,
    /// Bumped on every change of what the window shows of them.
    version: u64,
    bars: Last<u64>,
    /// The boxes the window has; `None` when it may have anything (new, or cleared), so the next
    /// list goes to it even when empty (an empty list after "Start over" must clear old boxes).
    boxes: Option<Vec<PictureBox>>,
}

impl LaneUi {
    /// The chosen one, while it is in `list`.
    pub fn selected<T: OnLane>(&self, list: &[T]) -> Option<u64> {
        self.selected.filter(|id| lane::get(list, *id).is_some())
    }

    /// The chosen one as noted (the caller checks it is still there).
    pub fn chosen(&self) -> Option<u64> {
        self.selected
    }

    /// Chooses `id` (none: none). `true` when that changed.
    pub fn select(&mut self, id: Option<u64>) -> bool {
        let changed = self.selected != id;
        if changed {
            self.selected = id;
            self.touch();
        }
        changed
    }

    /// What the window shows of them changed.
    pub fn touch(&mut self) {
        self.version += 1;
    }

    /// Whether the bars are new to the window; they count as given from now on.
    pub fn bars_new(&mut self) -> bool {
        self.bars.changed(self.version)
    }

    /// Gives the window `boxes` when they differ from what it has.
    pub fn boxes(&mut self, boxes: Vec<PictureBox>, set: impl FnOnce(ModelRc<PictureBox>)) {
        if self.boxes.as_ref() != Some(&boxes) {
            set(ModelRc::new(VecModel::from(boxes.clone())));
            self.boxes = Some(boxes);
        }
    }

    /// The window was cleared (another tab, the editor closed): everything goes to it again.
    pub fn forget(&mut self) {
        self.bars.forget();
        self.boxes = None;
    }
}

/// Which list of the layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Mask,
    Overlay,
}

/// What one kind does to its items; the rest is shared.
trait Placed: OnLane + Sized {
    fn list(l: &mut Layers) -> &mut Vec<Self>;
    /// Moved in time by `dt` (the editor's video is `duration` long).
    fn shift(l: &mut Layers, id: u64, dt: f64, duration: f64) -> bool;
    /// The edges moved to `start` and `end` (none shorter than `min`).
    fn trim(l: &mut Layers, id: u64, start: f64, end: f64, min: f64, duration: f64) -> bool;
    /// Put at `r` at the playhead `t`, keyframes within `tolerance` of it changed.
    fn place(&mut self, t: f64, r: Rect, tolerance: f64) -> bool;
    fn keyframes(&mut self) -> &mut Vec<vuna_videoedit::MaskKey>;
    fn normalise(&mut self);
    fn remove(l: &mut Layers, id: u64) -> bool;
}

impl Placed for Mask {
    fn list(l: &mut Layers) -> &mut Vec<Mask> {
        &mut l.masks
    }
    fn shift(l: &mut Layers, id: u64, dt: f64, duration: f64) -> bool {
        lane::get_mut(&mut l.masks, id).is_some_and(|m| {
            m.shift(dt, duration);
            true
        })
    }
    fn trim(l: &mut Layers, id: u64, start: f64, end: f64, min: f64, duration: f64) -> bool {
        lane::get_mut(&mut l.masks, id).is_some_and(|m| {
            m.set_span(start, end, min, duration);
            true
        })
    }
    fn place(&mut self, t: f64, r: Rect, tolerance: f64) -> bool {
        self.set_key(t, r, tolerance);
        true
    }
    fn keyframes(&mut self) -> &mut Vec<vuna_videoedit::MaskKey> {
        &mut self.keyframes
    }
    fn normalise(&mut self) {
        Mask::normalise(self);
    }
    fn remove(l: &mut Layers, id: u64) -> bool {
        let n = l.masks.len();
        l.masks.retain(|m| m.id != id);
        l.masks.len() != n
    }
}

impl Placed for OverlayClip {
    fn list(l: &mut Layers) -> &mut Vec<OverlayClip> {
        &mut l.overlays
    }
    fn shift(l: &mut Layers, id: u64, dt: f64, _: f64) -> bool {
        let at = lane::get(&l.overlays, id).map_or(0.0, |o| o.at);
        overlay::move_to(l, id, at + dt)
    }
    fn trim(l: &mut Layers, id: u64, start: f64, end: f64, _: f64, _: f64) -> bool {
        overlay::trim(l, id, start, end)
    }
    fn place(&mut self, t: f64, r: Rect, tolerance: f64) -> bool {
        self.set_rect(t.clamp(self.at, self.end()), r, tolerance)
    }
    fn keyframes(&mut self) -> &mut Vec<vuna_videoedit::MaskKey> {
        &mut self.keyframes
    }
    fn normalise(&mut self) {
        OverlayClip::normalise(self);
    }
    fn remove(l: &mut Layers, id: u64) -> bool {
        overlay::remove(l, id)
    }
}

/// Where an [`Op`] happens: the playhead, a frame's length, the video's length.
#[derive(Clone, Copy)]
pub(super) struct At {
    pub position: f64,
    pub frame: f64,
    pub duration: f64,
}

/// Does `op` to item `id` of kind `T`. `false` when nothing changed.
fn apply_to<T: Placed>(l: &mut Layers, id: u64, op: Op, at: At) -> bool {
    let changed = match op {
        Op::MoveTime(dt, to) => {
            let moved = T::shift(l, id, dt, at.duration);
            // A lane below 0: it stays on its own.
            let raised = to >= 0
                && lane::get_mut(T::list(l), id).is_some_and(|o| {
                    let changed = o.lane() != to as u32;
                    o.set_lane(to as u32);
                    changed
                });
            moved || raised
        }
        Op::Span(start, end) => T::trim(l, id, start, end, at.frame * 2.0, at.duration),
        Op::Moved(r) => {
            lane::get_mut(T::list(l), id).is_some_and(|o| o.place(at.position, r, at.frame * 0.5))
        }
        Op::RemoveKey(i) => {
            lane::get_mut(T::list(l), id).is_some_and(|o| keyframe::remove(o.keyframes(), i))
        }
        Op::Delete => T::remove(l, id),
    };
    if let Some(o) = lane::get_mut(T::list(l), id) {
        o.normalise();
    }
    // Moved or made longer over another on its lane: up to the next free one.
    lane::settle(T::list(l), id);
    changed
}

/// [`apply_to`] the list of `kind`.
pub(super) fn apply(kind: Kind, l: &mut Layers, id: u64, op: Op, at: At) -> bool {
    match kind {
        Kind::Mask => apply_to::<Mask>(l, id, op, at),
        Kind::Overlay => apply_to::<OverlayClip>(l, id, op, at),
    }
}

/// What the window asks of a bar or a box.
#[derive(Clone, Copy)]
pub(super) enum Op {
    /// Moved in time by `dt`, onto lane `to` (below 0: its own).
    MoveTime(f64, i32),
    Span(f64, f64),
    Moved(Rect),
    RemoveKey(usize),
    Delete,
}

impl Editor {
    pub(super) fn lane_ui(&mut self, kind: Kind) -> &mut LaneUi {
        match kind {
            Kind::Mask => &mut self.masks.ui,
            Kind::Overlay => &mut self.overlays.ui,
        }
    }

    /// The chosen item of `kind`, while it exists.
    pub(super) fn chosen(&self, kind: Kind) -> Option<u64> {
        match kind {
            Kind::Mask => self.masks.ui.selected(self.edl.masks()),
            Kind::Overlay => self.overlays.ui.selected(self.edl.overlays()),
        }
    }

    /// Chooses `id` of `kind` (none: none); what else was chosen is let go.
    pub(super) fn choose(&mut self, kind: Kind, id: Option<u64>) {
        if id.is_some() {
            self.let_go(match kind {
                Kind::Mask => Chosen::Mask,
                Kind::Overlay => Chosen::Overlay,
            });
        }
        if self.lane_ui(kind).select(id) && kind == Kind::Mask {
            self.masks.picking = false;
        }
    }

    /// Where an [`Op`] at playhead `position` happens.
    pub(super) fn at(&self, position: f64) -> At {
        At {
            position,
            frame: self.frame,
            duration: self.edl.duration(),
        }
    }

    /// Changes the layers as one undo step; the window shows them again either way.
    pub(super) fn edit_layers(&mut self, kind: Kind, f: impl FnOnce(&mut Layers) -> bool) -> bool {
        let done = self.edl.edit(f);
        if done {
            self.changed();
        }
        self.lane_ui(kind).touch();
        done
    }

    /// Delete with a mask or an overlay chosen: it goes (an overlay with its sound). `false`
    /// when none of `kind` is chosen.
    pub(super) fn delete_chosen(&mut self, kind: Kind) -> bool {
        let Some(id) = self.chosen(kind) else {
            return false;
        };
        let at = self.at(0.0);
        self.edit_layers(kind, |l| apply(kind, l, id, Op::Delete, at));
        self.choose(kind, None);
        true
    }
}

impl App {
    /// The editor in front, once its video is read (masks and overlays need its picture).
    pub(super) fn picture_editor(&mut self) -> Option<&mut Editor> {
        self.front_editor_mut().filter(|e| e.index.is_some())
    }

    /// A bar or a box was chosen: the playhead goes inside it, so its box shows over the video.
    pub(super) fn lane_select(&mut self, kind: Kind, id: u64) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let span = match kind {
            Kind::Mask => lane::get(e.edl.masks(), id).map(OnLane::span),
            Kind::Overlay => lane::get(e.edl.overlays(), id).map(OnLane::span),
        };
        let Some((start, end)) = span else { return };
        let seek = !(start..end).contains(&position) && start < e.edl.duration();
        e.choose(kind, Some(id));
        if seek {
            self.apply(vuna_core::PlayerCommand::Seek(
                vuna_core::SeekTarget::Absolute(start),
            ));
        }
        self.video_edit_sync();
    }

    /// Item `id` of `kind` changed as the window asks, as one undo step.
    pub(super) fn lane_change(&mut self, kind: Kind, id: u64, op: Op) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let at = e.at(position);
        e.edit_layers(kind, |l| apply(kind, l, id, op, at));
        self.video_edit_sync();
    }

    /// Delete: removes the chosen mask or overlay. `false` when none is chosen.
    pub(super) fn lane_delete(&mut self, kind: Kind) -> bool {
        let done = self
            .front_editor_mut()
            .is_some_and(|e| e.delete_chosen(kind));
        if done {
            self.video_edit_sync();
        }
        done
    }
}

/// Connects `LaneState`, what the window asks of a bar or a box of either kind.
pub(super) fn wire(ui: &crate::AppWindow, app: &std::rc::Rc<std::cell::RefCell<App>>) {
    use slint::ComponentHandle;
    let st = ui.global::<crate::LaneState>();
    let kind = |k: i32| if k == 0 { Kind::Mask } else { Kind::Overlay };
    on!(app, st.on_select, |a, k, id| a
        .lane_select(kind(k), id as u64));
    on!(app, st.on_move_time, |a, k, id, dt, lane| {
        a.lane_change(kind(k), id as u64, Op::MoveTime(f64::from(dt), lane))
    });
    on!(app, st.on_set_span, |a, k, id, start, end| {
        a.lane_change(
            kind(k),
            id as u64,
            Op::Span(f64::from(start), f64::from(end)),
        )
    });
    on!(app, st.on_moved, |a, k, id, x, y, w, h| {
        let r = Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        a.lane_change(kind(k), id as u64, Op::Moved(r))
    });
    on!(app, st.on_remove_key, |a, k, id, i| {
        a.lane_change(kind(k), id as u64, Op::RemoveKey(i.max(0) as usize))
    });
    on!(app, st.on_delete, |a, k| {
        a.lane_delete(kind(k));
    });
}

/// Empties a kind's global (`MaskState`, `OverlayState`): another tab, the editor closed.
macro_rules! clear_lanes {
    ($st:expr) => {{
        let st = $st;
        st.set_count(0);
        st.set_lanes(0);
        st.set_bars(slint::ModelRc::default());
        st.set_boxes(slint::ModelRc::default());
        st.set_has_selected(false);
    }};
}
pub(super) use clear_lanes;

#[cfg(test)]
mod tests {
    use super::*;

    /// After "Start over" (a new `LaneUi`) or a cleared window, an empty list still goes to the
    /// window, so no box of the old edit stays there to be dragged.
    #[test]
    fn an_empty_list_reaches_a_window_that_may_still_show_boxes() {
        let sent = std::cell::Cell::new(0);
        let count = |_: ModelRc<PictureBox>| sent.set(sent.get() + 1);
        let mut ui = LaneUi::default();
        ui.boxes(Vec::new(), count);
        assert_eq!(sent.get(), 1, "a new editor clears what the window had");
        ui.boxes(Vec::new(), count);
        assert_eq!(sent.get(), 1, "the same list is not sent twice");
        ui.forget();
        ui.boxes(Vec::new(), count);
        assert_eq!(sent.get(), 2, "a cleared window gets it again");
    }
}
