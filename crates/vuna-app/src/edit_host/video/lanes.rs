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
    key: Option<usize>,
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
        key: if Some(item.id()) == selected {
            key.map_or(-1, |i| i as i32)
        } else {
            -1
        },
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

/// Puts `rows` into the rows of `model` when it is a plain list of as many rows (what the window
/// shows is changed where it stands: a bar or a box that is being dragged is not made again, which
/// would let go of the drag). `None` then; else a new model of `rows` for the caller to set.
pub(super) fn fill_rows<T: Clone + 'static>(
    model: &ModelRc<T>,
    rows: Vec<T>,
) -> Option<ModelRc<T>> {
    use slint::Model;
    if let Some(list) = model.as_any().downcast_ref::<VecModel<T>>()
        && list.row_count() == rows.len()
    {
        for (i, row) in rows.into_iter().enumerate() {
            list.set_row_data(i, row);
        }
        return None;
    }
    Some(ModelRc::new(VecModel::from(rows)))
}

/// One kind's part of the window: which one is chosen, and what the window last got.
#[derive(Default)]
pub(super) struct LaneUi {
    selected: Option<u64>,
    /// The chosen one's motion point that is chosen (its index), if any.
    key: Option<usize>,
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
            self.key = None;
            self.touch();
        }
        changed
    }

    /// The chosen motion point of the chosen item.
    pub fn key(&self) -> Option<usize> {
        self.key
    }

    /// Chooses motion point `i` of the chosen item (none: none). `true` when that changed.
    pub fn select_key(&mut self, i: Option<usize>) -> bool {
        let changed = self.key != i;
        if changed {
            self.key = i;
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

    /// Gives the window `boxes` when they differ from what it has: in the rows of its model
    /// (`current`) when there are as many (the boxes on screen stay, a drag of one goes on), else
    /// as a new model through `set`.
    pub fn boxes(
        &mut self,
        boxes: Vec<PictureBox>,
        current: ModelRc<PictureBox>,
        set: impl FnOnce(ModelRc<PictureBox>),
    ) {
        if self.boxes.as_ref() != Some(&boxes) {
            if let Some(model) = fill_rows(&current, boxes.clone()) {
                set(model);
            }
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
        // A zoom keeps the picture's proportions: as tall as wide in fractions of it.
        let r = if matches!(self.kind, vuna_videoedit::MaskKind::Zoom) {
            super::masks::square_rect(r)
        } else {
            r
        };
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
        Op::MoveKey(i, t) => lane::get_mut(T::list(l), id).is_some_and(|o| {
            let (lo, hi) = o.span();
            keyframe::move_key(o.keyframes(), i, t, at.frame, lo, hi)
        }),
        Op::AddKey => lane::get_mut(T::list(l), id).is_some_and(|o| {
            let (lo, hi) = o.span();
            let half = at.frame * 0.5;
            if !(lo..hi).contains(&at.position)
                || keyframe::key_at(o.keyframes(), at.position, half).is_some()
            {
                return false;
            }
            let r = keyframe::rect_at(o.keyframes(), at.position);
            o.place(at.position, r, 0.0)
        }),
        Op::ClearMotion => lane::get_mut(T::list(l), id)
            .is_some_and(|o| keyframe::clear_motion(o.keyframes(), at.position)),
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

/// Where the playhead goes when a bar or a box is chosen.
#[derive(Clone, Copy)]
pub(super) enum Goes {
    /// To the start of the item, when the playhead is outside it.
    Start,
    /// To this second (kept inside the item), when the playhead is outside it.
    To(f64),
    /// Nowhere.
    Stay,
}

/// What the window asks of a bar or a box.
#[derive(Clone, Copy)]
pub(super) enum Op {
    /// Moved in time by `dt`, onto lane `to` (below 0: its own).
    MoveTime(f64, i32),
    Span(f64, f64),
    Moved(Rect),
    RemoveKey(usize),
    /// Motion point `i` moved to this time.
    MoveKey(usize, f64),
    /// A motion point at the playhead, where the item is there now.
    AddKey,
    /// Only the point nearest the playhead is kept: no motion.
    ClearMotion,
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
        self.end_typing();
        let done = self.edl.edit(f);
        if done {
            self.changed();
        }
        self.lane_ui(kind).touch();
        done
    }

    /// The motion points of item `id` of `kind`, seconds.
    pub(super) fn key_times(&self, kind: Kind, id: u64) -> Vec<f64> {
        match kind {
            Kind::Mask => lane::get(self.edl.masks(), id)
                .map(|m| m.keyframes.iter().map(|k| k.t).collect())
                .unwrap_or_default(),
            Kind::Overlay => lane::get(self.edl.overlays(), id)
                .map(|o| o.keyframes.iter().map(|k| k.t).collect())
                .unwrap_or_default(),
        }
    }

    /// Delete with a mask or an overlay chosen: its chosen motion point goes when one is (the
    /// last one stays), else the item itself (an overlay with its sound). `false` when none of
    /// `kind` is chosen.
    pub(super) fn delete_chosen(&mut self, kind: Kind) -> bool {
        let Some(id) = self.chosen(kind) else {
            return false;
        };
        if let Some(i) = self.lane_ui(kind).key() {
            let at = self.at(0.0);
            self.edit_layers(kind, |l| apply(kind, l, id, Op::RemoveKey(i), at));
            self.lane_ui(kind).select_key(None);
            return true;
        }
        let at = self.at(0.0);
        self.edit_layers(kind, |l| apply(kind, l, id, Op::Delete, at));
        self.choose(kind, None);
        true
    }
}

impl App {
    /// The editor in front, once its video is read (masks and overlays need its picture).
    pub(super) fn picture_editor(&mut self) -> Option<&mut Editor> {
        // A song has no picture: nothing goes over it.
        self.front_editor_mut()
            .filter(|e| e.index.is_some() && !e.audio)
    }

    /// A bar or a box was chosen. Where `at` says so the playhead goes inside it, so its box
    /// shows over the video: to `at` (where a bar was pressed) kept inside the bar, or to its
    /// start (`Start`, a box), only when it is outside; not at all for an edge that is taken to
    /// be dragged (`Stay`).
    pub(super) fn lane_select(&mut self, kind: Kind, id: u64, at: Goes) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let span = match kind {
            Kind::Mask => lane::get(e.edl.masks(), id).map(OnLane::span),
            Kind::Overlay => lane::get(e.edl.overlays(), id).map(OnLane::span),
        };
        let Some((start, end)) = span else { return };
        let target = match at {
            Goes::Stay => None,
            Goes::Start => Some(start),
            Goes::To(t) => Some(t.clamp(start, (end - e.frame * 0.5).max(start))),
        };
        // A click on the bar (`To`) goes to the place clicked; a box chosen on the picture goes
        // to the bar only when the playhead is outside it.
        let click = matches!(at, Goes::To(_));
        let seek = target
            .filter(|_| (click || !(start..end).contains(&position)) && start < e.edl.duration());
        e.choose(kind, Some(id));
        if let Some(t) = seek {
            self.apply(vuna_core::PlayerCommand::Seek(
                vuna_core::SeekTarget::Absolute(t),
            ));
        }
        self.video_edit_sync();
    }

    /// An end of a bar is being dragged: the player shows the frame at `t`.
    pub(super) fn lane_edge_preview(&mut self, t: f64) {
        let Some(e) = self.picture_editor() else {
            return;
        };
        let t = t.clamp(0.0, e.edl.duration());
        e.preview.on = false;
        self.apply(vuna_core::PlayerCommand::Seek(
            vuna_core::SeekTarget::Absolute(t),
        ));
    }

    /// A mask's box is being dragged: the mask is where the box is, as one undo step for the
    /// whole drag, so the picture shows it as it goes (the player's filter follows). Not while
    /// videos over the picture make the player's picture a composite (that is made again only
    /// when the drag ends).
    pub(super) fn lane_live_moved(&mut self, id: u64, r: Rect) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        if e.chosen(Kind::Mask) != Some(id) || super::overlays::composite_on(e) {
            return;
        }
        if e.masks.live != Some(id) {
            e.end_mask_drag();
            e.edl.checkpoint();
            e.masks.live = Some(id);
        }
        let at = e.at(position);
        apply(Kind::Mask, e.edl.untracked(), id, Op::Moved(r), at);
        e.version += 1;
        self.video_edit_sync();
    }

    /// The drag of a box that was moved live ended or was taken away: its step stays.
    pub(super) fn lane_live_ended(&mut self) {
        if let Some(e) = self.front_editor_mut() {
            e.end_mask_drag();
        }
        self.video_edit_sync();
    }

    /// A press on motion point `i` of item `id`: it is chosen, and the playhead goes to it so
    /// the box over the video is that point's (dragging it then changes that point).
    pub(super) fn lane_key_select(&mut self, kind: Kind, id: u64, i: usize) {
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some(&t) = e.key_times(kind, id).get(i) else {
            return;
        };
        e.choose(kind, Some(id));
        e.lane_ui(kind).select_key(Some(i));
        e.preview.on = false;
        self.apply(vuna_core::PlayerCommand::Seek(
            vuna_core::SeekTarget::Absolute(t),
        ));
        self.video_edit_sync();
    }

    /// The chosen item's motion point before (`dir` -1) or after (1) the playhead: the playhead
    /// goes there and it is chosen.
    pub(super) fn lane_key_step(&mut self, kind: Kind, dir: i32) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some(id) = e.chosen(kind) else { return };
        let half = e.frame * 0.5;
        let times = e.key_times(kind, id);
        let found = if dir < 0 {
            times.iter().rposition(|&t| t < position - half)
        } else {
            times.iter().position(|&t| t > position + half)
        };
        if let Some(i) = found {
            self.lane_key_select(kind, id, i);
        }
    }

    /// `[` and `]` while editing (`dir` -1 and 1): the previous or next motion point of the
    /// chosen mask or overlay when it has more than one, as the panel's arrows. Taken (`true`)
    /// also when there is no point that way, so the key never seeks a minute instead; `false`
    /// when no moving item is chosen (the key does what it always did).
    pub fn video_edit_motion_key(&mut self, dir: i32) -> bool {
        let Some(e) = self.front_editor() else {
            return false;
        };
        if e.sound.recording() {
            return false;
        }
        let moving = [Kind::Mask, Kind::Overlay].into_iter().find(|&kind| {
            e.chosen(kind)
                .is_some_and(|id| e.key_times(kind, id).len() > 1)
        });
        let Some(kind) = moving else {
            return false;
        };
        self.lane_key_step(kind, dir);
        true
    }

    /// The chosen item's motion points: one added at the playhead, the chosen one (or the one
    /// at the playhead) removed, or the motion cleared (the point nearest the playhead kept).
    pub(super) fn lane_key_edit(&mut self, kind: Kind, what: i32) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let Some(id) = e.chosen(kind) else { return };
        let half = e.frame * 0.5;
        let times = e.key_times(kind, id);
        let op = match what {
            0 => Op::AddKey,
            1 => {
                let here = e
                    .lane_ui(kind)
                    .key()
                    .or_else(|| times.iter().position(|&t| (t - position).abs() <= half));
                match here {
                    Some(i) => Op::RemoveKey(i),
                    None => return,
                }
            }
            _ => Op::ClearMotion,
        };
        let at = e.at(position);
        e.edit_layers(kind, |l| apply(kind, l, id, op, at));
        // The points were renumbered: the one at the playhead is the chosen one, if any.
        let times = e.key_times(kind, id);
        let key = times.iter().position(|&t| (t - position).abs() <= half);
        e.lane_ui(kind).select_key(key);
        self.video_edit_sync();
    }

    /// Item `id` of `kind` changed as the window asks, as one undo step.
    pub(super) fn lane_change(&mut self, kind: Kind, id: u64, op: Op) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        let at = e.at(position);
        // A mask moved live ends here: its last place goes in, and the one step stays.
        if kind == Kind::Mask && e.masks.live == Some(id) && matches!(op, Op::Moved(_)) {
            apply(Kind::Mask, e.edl.untracked(), id, op, at);
            e.version += 1;
            e.end_mask_drag();
            self.video_edit_sync();
            return;
        }
        // The chosen point, by its time: a point added before it (the box changed at another
        // moment) moves it along the list.
        let chosen_t = e
            .lane_ui(kind)
            .key()
            .and_then(|i| e.key_times(kind, id).get(i).copied());
        let before = lane::get(e.edl.overlays(), id).map(|o| o.rect_at(position));
        e.edit_layers(kind, |l| apply(kind, l, id, op, at));
        // A text's box dragged to another size makes its letters that much bigger or smaller
        // (a box only moved keeps its letters, whatever clamping did to its sides).
        if kind == Kind::Overlay
            && let Op::Moved(r) = op
            && before.is_none_or(|b| (r.w - b.w).abs() > 1e-4 || (r.h - b.h).abs() > 1e-4)
        {
            e.retarget_text(id, position);
        }
        // A motion point moved in time: it stays the chosen one, and the playhead goes with it.
        let mut seek = None;
        if let Op::MoveKey(i, _) = op {
            e.lane_ui(kind).select_key(Some(i));
            seek = e.key_times(kind, id).get(i).copied();
        } else if let Some(t) = chosen_t {
            let i = e
                .key_times(kind, id)
                .iter()
                .position(|&k| (k - t).abs() < 1e-9);
            e.lane_ui(kind).select_key(i);
        }
        if let Some(t) = seek {
            self.apply(vuna_core::PlayerCommand::Seek(
                vuna_core::SeekTarget::Absolute(t),
            ));
        }
        self.video_edit_sync();
    }

    /// The chosen mask's or overlay's motion points, for its panel: how many, the chosen one,
    /// whether the playhead is on one.
    pub(super) fn motion_sync(&mut self) {
        use slint::ComponentHandle;
        let position = self.state().position;
        let ui = self.ui();
        let st = ui.global::<crate::LaneState>();
        let (mut count, mut key, mut on_key) = (0, -1, false);
        if let Some(e) = self.front_editor() {
            for kind in [Kind::Mask, Kind::Overlay] {
                let Some(id) = e.chosen(kind) else { continue };
                let times = e.key_times(kind, id);
                count = times.len() as i32;
                let ui_key = match kind {
                    Kind::Mask => e.masks.ui.key(),
                    Kind::Overlay => e.overlays.ui.key(),
                };
                key = ui_key.filter(|&i| i < times.len()).map_or(-1, |i| i as i32);
                on_key = times.iter().any(|&t| (t - position).abs() <= e.frame * 0.5);
            }
        }
        st.set_motion_points(count);
        st.set_motion_key(key);
        st.set_motion_on_key(on_key);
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
    on!(app, st.on_select, |a, k, id| a.lane_select(
        kind(k),
        id as u64,
        Goes::Start
    ));
    on!(app, st.on_select_at, |a, k, id, t| a.lane_select(
        kind(k),
        id as u64,
        if t < 0.0 {
            Goes::Stay
        } else {
            Goes::To(f64::from(t))
        }
    ));
    on!(app, st.on_edge_preview, |a, _, t| a
        .lane_edge_preview(f64::from(t)));
    on!(app, st.on_live_moved, |a, k, id, x, y, w, h| {
        if k == 0 {
            a.lane_live_moved(
                id as u64,
                Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h)),
            )
        }
    });
    on!(app, st.on_live_ended, |a, _| a.lane_live_ended());
    on!(app, st.on_move_time, |a, k, id, dt, lane| {
        a.lane_change(kind(k), id as u64, Op::MoveTime(f64::from(dt), lane))
    });
    on!(app, st.on_copy, |a| {
        a.video_edit_copy_track();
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
    on!(app, st.on_key_press, |a, k, id, i| a.lane_key_select(
        kind(k),
        id as u64,
        i.max(0) as usize
    ));
    on!(app, st.on_move_key, |a, k, id, i, t| {
        a.lane_change(
            kind(k),
            id as u64,
            Op::MoveKey(i.max(0) as usize, f64::from(t)),
        )
    });
    on!(app, st.on_key_step, |a, k, dir| a
        .lane_key_step(kind(k), dir));
    on!(app, st.on_key_edit, |a, k, what| a
        .lane_key_edit(kind(k), what));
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

    #[test]
    fn motion_points_are_added_moved_removed_and_undone_and_delete_takes_the_point_first() {
        let mut e = super::super::testing::editor();
        e.index = Some(std::sync::Arc::new(super::super::testing::video_index()));
        let id = e.add_mask(1.0); // 1 to 6 s, one point at 1 s
        let times = |e: &Editor| e.key_times(Kind::Mask, id);
        assert_eq!(times(&e), vec![1.0]);
        // A point at 4 s, the box moved there.
        let at = |e: &Editor, t: f64| e.at(t);
        let a4 = at(&e, 4.0);
        assert!(e.edit_layers(Kind::Mask, |l| apply(Kind::Mask, l, id, Op::AddKey, a4)));
        let a4 = at(&e, 4.0);
        e.edit_layers(Kind::Mask, |l| {
            apply(
                Kind::Mask,
                l,
                id,
                Op::Moved(Rect::new(0.6, 0.1, 0.3, 0.3)),
                a4,
            )
        });
        assert_eq!(
            times(&e),
            vec![1.0, 4.0],
            "the drag at a point changed that point"
        );
        let mask = |e: &Editor| lane::get(e.edl.masks(), id).unwrap().clone();
        let mid = keyframe::rect_at(&mask(&e).keyframes, 2.5);
        assert!(
            (mid.x - (0.35 + 0.6) / 2.0).abs() < 1e-6,
            "halfway between: {mid:?}"
        );
        // Moved in time to 5 s: the place halfway is now at 3 s.
        let a = at(&e, 0.0);
        assert!(e.edit_layers(Kind::Mask, |l| apply(
            Kind::Mask,
            l,
            id,
            Op::MoveKey(1, 5.0),
            a
        )));
        assert_eq!(times(&e), vec![1.0, 5.0]);
        assert!((keyframe::rect_at(&mask(&e).keyframes, 3.0).x - mid.x).abs() < 1e-6);
        // Never before the first point: a frame after it.
        e.edit_layers(Kind::Mask, |l| {
            apply(Kind::Mask, l, id, Op::MoveKey(1, 0.0), a)
        });
        assert!((times(&e)[1] - (1.0 + e.frame)).abs() < 1e-9);
        assert!(e.undo_step());
        assert_eq!(times(&e), vec![1.0, 5.0]);
        // Delete with a point chosen takes the point, then (none chosen) the mask.
        e.choose(Kind::Mask, Some(id));
        e.lane_ui(Kind::Mask).select_key(Some(1));
        assert!(e.delete_chosen(Kind::Mask));
        assert_eq!(times(&e), vec![1.0]);
        assert_eq!(e.chosen(Kind::Mask), Some(id), "the mask stays");
        assert!(e.undo_step());
        assert_eq!(times(&e), vec![1.0, 5.0]);
        // Clearing the motion keeps the point nearest the playhead, still.
        let a5 = at(&e, 4.8);
        e.edit_layers(Kind::Mask, |l| {
            apply(Kind::Mask, l, id, Op::ClearMotion, a5)
        });
        assert_eq!(times(&e), vec![5.0]);
        assert!(e.undo_step());
        // Choosing another mask lets the point go.
        e.lane_ui(Kind::Mask).select_key(Some(0));
        e.lane_ui(Kind::Mask).select(None);
        assert_eq!(e.lane_ui(Kind::Mask).key(), None);
        assert!(e.delete_chosen(Kind::Mask) || e.chosen(Kind::Mask).is_none());
    }

    /// After "Start over" (a new `LaneUi`) or a cleared window, an empty list still goes to the
    /// window, so no box of the old edit stays there to be dragged.
    #[test]
    fn an_empty_list_reaches_a_window_that_may_still_show_boxes() {
        let sent = std::cell::Cell::new(0);
        let count = |_: ModelRc<PictureBox>| sent.set(sent.get() + 1);
        let mut ui = LaneUi::default();
        ui.boxes(Vec::new(), ModelRc::default(), count);
        assert_eq!(sent.get(), 1, "a new editor clears what the window had");
        ui.boxes(Vec::new(), ModelRc::default(), count);
        assert_eq!(sent.get(), 1, "the same list is not sent twice");
        ui.forget();
        ui.boxes(Vec::new(), ModelRc::default(), count);
        assert_eq!(sent.get(), 2, "a cleared window gets it again");
    }
}
