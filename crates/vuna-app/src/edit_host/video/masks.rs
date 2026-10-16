//! The video editor's masks: a mosaic, a blur or a colour over a region of the picture for a
//! stretch of time, moving with keyframes (`vuna_videoedit::mask`). They are part of the edit:
//! remembered in the sidecar under their own key, undone with the cuts, and drawn by the export.
//!
//! **Preview.** The player of the editor's tab draws them itself: its `vf` gets the same ffmpeg
//! filter chain the export uses (`lavfi`), on the frames as decoded (mpv turns the picture after
//! its filters, as the export's re-encoded pieces do), and mpv's filter time is the media time
//! the masks are in. So the preview is live while playing and paused, moving masks move, and it is
//! what the export makes. The filter is set again only when the masks change, and taken off when
//! the editor closes. Over the video, Slint draws only the boxes to drag (`MaskOverlay`).
//!
//! **Lanes.** Masks sit on lanes, as the videos over the picture do: a new one goes to the lowest
//! lane free over its time, a bar is dragged up or down to another, and two masks never share a
//! lane where they overlap in time (one moved onto another goes up to the next free lane). The
//! lane is kept in the mask's own fields (`extra["lane"]`, which the sidecar keeps as it is), so
//! the file format needs nothing new. Masks draw lane by lane from the lowest, so a higher lane is
//! over a lower one where they overlap, in the preview and in the export alike (both get the list
//! in that order).
//!
//! **Colour picker.** It reads the frame at the playhead from the file with ffmpeg, upright as
//! shown, on a worker thread: the player's own picture already has the masks on it.

use super::{App, Editor, find_tools};
use crate::AppWindow;
use crate::sync::MutexExt;
use crate::{MaskBar, MaskBox, MaskState};
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vuna_videoedit::mask::{self, Mask, MaskKind, MaskShape, Picture, Rect};
use vuna_videoedit::{CancelFlag, MediaIndex};

/// How many changes of the masks can be undone.
const UNDO_DEPTH: usize = 200;
/// A new mask lasts this long, seconds.
const NEW_LENGTH: f64 = 5.0;
/// The label of the player's filter, so it is recognisable in mpv's logs.
const FILTER_LABEL: &str = "@vunamasks";
/// The mask's own field that holds its lane.
const LANE_KEY: &str = "lane";

/// The lane of mask `m` (0 the lowest; a mask from before lanes is on 0).
pub(super) fn lane_of(m: &Mask) -> u32 {
    m.extra
        .get(LANE_KEY)
        .and_then(serde_json::Value::as_u64)
        .map_or(0, |l| l.min(u64::from(u32::MAX)) as u32)
}

/// Puts `m` on `lane` (lane 0 is left unwritten, as a mask from before lanes has it).
fn set_lane(m: &mut Mask, lane: u32) {
    if lane == 0 {
        m.extra.remove(LANE_KEY);
    } else {
        m.extra.insert(LANE_KEY.into(), serde_json::Value::from(lane));
    }
}

/// Whether two masks' times overlap.
fn overlap(a: (f64, f64), b: (f64, f64)) -> bool {
    a.0 < b.1 - 1e-9 && a.1 > b.0 + 1e-9
}

/// The lowest lane from `from` up with no mask over `[start, end)` (but `except`).
fn free_lane(list: &[Mask], start: f64, end: f64, from: u32, except: Option<u64>) -> u32 {
    let mut lane = from;
    while list.iter().any(|m| {
        Some(m.id) != except && lane_of(m) == lane && overlap((m.start, m.end), (start, end))
    }) {
        lane += 1;
    }
    lane
}

/// How many lanes the masks use (the highest lane plus one; 0 with none).
pub(super) fn lane_count(list: &[Mask]) -> u32 {
    list.iter().map(|m| lane_of(m) + 1).max().unwrap_or(0)
}

/// Mask `id` goes up to the next free lane when it overlaps another on its own.
fn settle_lane(list: &mut [Mask], id: u64) {
    let Some(m) = list.iter().find(|m| m.id == id) else {
        return;
    };
    let lane = free_lane(list, m.start, m.end, lane_of(m), Some(id));
    if let Some(m) = list.iter_mut().find(|m| m.id == id) {
        set_lane(m, lane);
    }
}

/// The drawing order: lane by lane from the lowest, by start within a lane.
fn sort(list: &mut [Mask]) {
    list.sort_by(|a, b| {
        lane_of(a)
            .cmp(&lane_of(b))
            .then(a.start.total_cmp(&b.start))
    });
}

/// Which list an undo step belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Cuts,
    Masks,
}

/// A colour the picker read on its worker, and the mask it was picked for.
type Picked = Arc<Mutex<Option<(u64, [u8; 3])>>>;

#[derive(Default)]
pub(super) struct Masks {
    list: Vec<Mask>,
    selected: Option<u64>,
    undo: Vec<Vec<Mask>>,
    redo: Vec<Vec<Mask>>,
    /// The editor's undo steps in order, newest last, so Undo takes back the last change of
    /// either list; and the steps that Redo can bring back.
    steps: Vec<Step>,
    redo_steps: Vec<Step>,
    /// The colour picker waits for a click on the picture.
    picking: bool,
    /// The colour the picker read, from its worker, and the mask it was picked for.
    picked: Picked,
    /// The filter last handed to the player of the editor's tab. It stays noted when the
    /// player refuses it (it is not handed again at every sync); `refused` then says so.
    pub(super) applied: Option<String>,
    /// The filter the player refused, once the user was told (not told again).
    refused: Option<String>,
    /// The mask whose strength slider is being dragged: its undo step was taken at the first
    /// move, the rest of the drag changes it live (see [`Masks::change_live`]).
    live: Option<u64>,
    /// Bumped on every change, and what the window got last.
    version: u64,
    pushed: Option<u64>,
    boxes: Vec<(i32, [u64; 4], bool, i32)>,
}

impl Masks {
    pub(super) fn from_list(mut list: Vec<Mask>) -> Masks {
        list.retain(Mask::is_valid);
        // Masks from before lanes all sit on lane 0: those that overlap move up, in the order
        // they start.
        list.sort_by(|a, b| a.start.total_cmp(&b.start));
        let ids: Vec<u64> = list.iter().map(|m| m.id).collect();
        for (i, id) in ids.iter().enumerate() {
            let (before, _) = list.split_at(i);
            let m = &list[i];
            let lane = free_lane(before, m.start, m.end, lane_of(m), Some(*id));
            set_lane(&mut list[i], lane);
        }
        sort(&mut list);
        Masks {
            list,
            ..Masks::default()
        }
    }

    pub(super) fn list(&self) -> &[Mask] {
        &self.list
    }

    /// No masks and no undo steps (the edit was thrown away). What is on the player stays
    /// noted, so the next sync takes it off.
    pub(super) fn reset(&mut self) {
        let applied = self.applied.take();
        let version = self.version;
        *self = Masks {
            applied,
            version: version + 1,
            ..Masks::default()
        };
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub(super) fn selected(&self) -> Option<u64> {
        self.selected
            .filter(|id| self.list.iter().any(|m| m.id == *id))
    }

    pub(super) fn deselect(&mut self) {
        if self.selected.take().is_some() {
            self.picking = false;
            self.version += 1;
        }
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Mask> {
        self.list.iter_mut().find(|m| m.id == id)
    }

    /// Before a change: the list as it is becomes an undo step.
    fn snapshot(&mut self) {
        self.live = None;
        self.undo.push(self.list.clone());
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.push_step(Step::Masks);
    }

    /// A new change of either list: nothing is left to redo, of either.
    fn push_step(&mut self, step: Step) {
        self.steps.push(step);
        if self.steps.len() > UNDO_DEPTH * 2 {
            self.steps.remove(0);
        }
        self.redo_steps.clear();
        self.redo.clear();
    }

    /// The cuts changed (a new change, not an undo).
    pub(super) fn note_cuts(&mut self) {
        self.push_step(Step::Cuts);
    }

    /// The cuts' last step was dropped again (a drag that changed nothing): its place goes.
    pub(super) fn unnote_cuts(&mut self) {
        if let Some(i) = self.steps.iter().rposition(|s| *s == Step::Cuts) {
            self.steps.remove(i);
        }
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[cfg(test)]
    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Which list Undo takes back now. For the masks, it is done here.
    pub(super) fn take_undo(&mut self) -> Step {
        match self.steps.pop() {
            Some(Step::Masks) if !self.undo.is_empty() => {
                let back = self.undo.pop().unwrap_or_default();
                self.redo.push(std::mem::replace(&mut self.list, back));
                self.redo_steps.push(Step::Masks);
                self.after_restore();
                Step::Masks
            }
            Some(_) | None => {
                self.redo_steps.push(Step::Cuts);
                Step::Cuts
            }
        }
    }

    /// Which list Redo brings back now (for the masks, it is done here); `None` when nothing
    /// was undone since the last change (the cuts' own redo steps are stale then too).
    pub(super) fn take_redo(&mut self) -> Option<Step> {
        match self.redo_steps.pop()? {
            Step::Masks if !self.redo.is_empty() => {
                let again = self.redo.pop().unwrap_or_default();
                self.undo.push(std::mem::replace(&mut self.list, again));
                self.steps.push(Step::Masks);
                self.after_restore();
                Some(Step::Masks)
            }
            Step::Masks => None,
            Step::Cuts => {
                self.steps.push(Step::Cuts);
                Some(Step::Cuts)
            }
        }
    }

    /// Whether Redo has something to bring back, of either list.
    pub(super) fn can_redo_any(&self) -> bool {
        !self.redo_steps.is_empty()
    }

    fn after_restore(&mut self) {
        if self.selected().is_none() {
            self.selected = None;
            self.picking = false;
        }
        self.version += 1;
    }

    /// A new mask at `t`, lasting [`NEW_LENGTH`] (less at the end), a mosaic in the middle of the
    /// picture. It is chosen.
    pub(super) fn add(&mut self, t: f64, duration: f64, picture_height: f64) -> u64 {
        // A playhead or a length that is not a number (a player not ready) would make a mask
        // that cannot be drawn, or panic in `clamp`: the start of the video stands in.
        let duration = if duration.is_finite() {
            duration.max(0.0)
        } else {
            0.0
        };
        let t = if t.is_finite() { t } else { 0.0 };
        let picture_height = if picture_height.is_finite() {
            picture_height
        } else {
            720.0
        };
        self.snapshot();
        let id = self.list.iter().map(|m| m.id).max().unwrap_or(0) + 1;
        let len = NEW_LENGTH.min(duration);
        let start = t.clamp(0.0, (duration - len).max(0.0));
        let block = (picture_height / 30.0).round().clamp(8.0, 64.0);
        let m = Mask::new(
            id,
            MaskKind::Mosaic { block },
            start,
            start + len,
            Rect::new(0.35, 0.35, 0.3, 0.3),
        );
        // The rectangle is where the playhead is, even when the mask had to start earlier.
        let mut m = m;
        m.keyframes[0].t = t.clamp(start, start + len);
        // The lowest lane free over its time.
        set_lane(&mut m, free_lane(&self.list, start, start + len, 0, None));
        self.list.push(m);
        sort(&mut self.list);
        self.selected = Some(id);
        self.version += 1;
        id
    }

    /// Changes mask `id` (an undo step).
    fn change(&mut self, id: u64, f: impl FnOnce(&mut Mask)) -> bool {
        if !self.list.iter().any(|m| m.id == id) {
            return false;
        }
        self.snapshot();
        if let Some(m) = self.get_mut(id) {
            f(m);
            m.normalise();
        }
        // Moved or made longer over another on its lane: up to the next free one.
        settle_lane(&mut self.list, id);
        sort(&mut self.list);
        self.version += 1;
        true
    }

    /// Changes mask `id` while a slider is dragged: the first change of the drag is an undo
    /// step, the others are not ([`Masks::end_live`] ends the drag).
    fn change_live(&mut self, id: u64, f: impl FnOnce(&mut Mask)) -> bool {
        if !self.list.iter().any(|m| m.id == id) {
            return false;
        }
        if self.live != Some(id) {
            self.snapshot();
            self.live = Some(id);
        }
        if let Some(m) = self.get_mut(id) {
            f(m);
            m.normalise();
        }
        self.version += 1;
        true
    }

    /// The slider was let go: the next change is a step of its own.
    fn end_live(&mut self) {
        self.live = None;
    }

    fn delete_selected(&mut self) -> bool {
        let Some(id) = self.selected() else {
            return false;
        };
        self.snapshot();
        self.list.retain(|m| m.id != id);
        self.selected = None;
        self.picking = false;
        self.version += 1;
        true
    }
}

/// The weakest mosaic block and blur the slider gives (pixels of the picture).
const FINEST_BLOCK: f64 = 2.0;
const FINEST_BLUR: f64 = 0.5;

/// The strongest the slider gives on a picture whose shorter side is `short` pixels: blocks a
/// quarter of it, a blur of a twelfth of it.
fn strongest(kind: &MaskKind, short: f64) -> f64 {
    let short = if short.is_finite() && short > 0.0 {
        short
    } else {
        1080.0
    };
    match kind {
        MaskKind::Mosaic { .. } => (short / 4.0).max(8.0),
        MaskKind::Blur { .. } => (short / 12.0).max(8.0),
        MaskKind::Solid { .. } => 0.0,
    }
}

/// The mosaic's block and the blur's sigma from a slider's 0 to 1 on a picture whose shorter
/// side is `short`: from very fine to very coarse on a log scale, so every part of the slider
/// changes what is seen about as much.
fn strength_value(kind: &MaskKind, s: f64, short: f64) -> f64 {
    let s = s.clamp(0.0, 1.0);
    let top = strongest(kind, short);
    match kind {
        MaskKind::Mosaic { .. } => {
            let v = FINEST_BLOCK * (top / FINEST_BLOCK).powf(s);
            (v * 10.0).round() / 10.0
        }
        MaskKind::Blur { .. } => FINEST_BLUR * (top / FINEST_BLUR).powf(s),
        MaskKind::Solid { .. } => 0.0,
    }
}

/// The slider's 0 to 1 for a kind's strength on a picture whose shorter side is `short`.
fn strength_slider(kind: &MaskKind, short: f64) -> f64 {
    let top = strongest(kind, short);
    let at = |v: f64, low: f64| ((v / low).max(1.0).ln() / (top / low).ln()).clamp(0.0, 1.0);
    match *kind {
        MaskKind::Mosaic { block } => at(block, FINEST_BLOCK),
        MaskKind::Blur { sigma } => at(sigma, FINEST_BLUR),
        MaskKind::Solid { .. } => 0.0,
    }
}

/// The shorter side of the editor's picture, pixels (0 when it is not known yet).
fn short_side(e: &Editor) -> f64 {
    e.index
        .as_ref()
        .and_then(|i| picture_of(i))
        .map_or(0.0, |(p, _)| {
            let (w, h) = p.display_size();
            f64::from(w.min(h))
        })
}

/// A colour typed in: `#RRGGBB`, `RRGGBB`, `#RGB`, or three numbers 0 to 255 (`10, 20, 30`).
pub(super) fn parse_colour(text: &str) -> Option<[u8; 3]> {
    let t = text.trim();
    let numbers: Vec<&str> = t
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if numbers.len() == 3
        && numbers
            .iter()
            .all(|n| n.chars().all(|c| c.is_ascii_digit()))
    {
        let v: Vec<u8> = numbers.iter().filter_map(|n| n.parse().ok()).collect();
        return (v.len() == 3).then(|| [v[0], v[1], v[2]]);
    }
    let hex = t.strip_prefix('#').unwrap_or(t);
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |s: &str| u8::from_str_radix(s, 16).ok();
    match hex.len() {
        6 => Some([byte(&hex[0..2])?, byte(&hex[2..4])?, byte(&hex[4..6])?]),
        3 => {
            let d = |i: usize| byte(&hex[i..=i]).map(|v| v * 17);
            Some([d(0)?, d(1)?, d(2)?])
        }
        _ => None,
    }
}

/// The kind the inspector's buttons choose (`code` as [`kind_code`]), keeping the strength of
/// the same kind when it is chosen again.
fn kind_for(code: i32, old: MaskKind) -> MaskKind {
    match code {
        1 => MaskKind::Blur {
            sigma: match old {
                MaskKind::Blur { sigma } => sigma,
                _ => 12.0,
            },
        },
        2 => MaskKind::Solid {
            rgba: match old {
                MaskKind::Solid { rgba } => rgba,
                _ => [0, 0, 0, 255],
            },
        },
        _ => MaskKind::Mosaic {
            block: match old {
                MaskKind::Mosaic { block } => block,
                _ => 16.0,
            },
        },
    }
}

/// A solid mask's colour (its opacity stays); other kinds have none.
fn set_colour(m: &mut Mask, rgb: [u8; 3]) {
    if let MaskKind::Solid { rgba } = &mut m.kind {
        rgba[..3].copy_from_slice(&rgb);
    }
}

fn hex_of(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

fn kind_code(kind: &MaskKind) -> i32 {
    match kind {
        MaskKind::Mosaic { .. } => 0,
        MaskKind::Blur { .. } => 1,
        MaskKind::Solid { .. } => 2,
    }
}

fn shape_code(shape: MaskShape) -> i32 {
    match shape {
        MaskShape::Rect => 0,
        MaskShape::Rounded => 1,
        MaskShape::Ellipse => 2,
    }
}

/// The picture the player's filters get, and the shown picture's width over height.
fn picture_of(index: &MediaIndex) -> Option<(Picture, f64)> {
    let v = index.main_video()?;
    let pic = Picture::coded(&index.streams[v]);
    let (w, h) = pic.display_size();
    (w > 0 && h > 0).then(|| (pic, f64::from(w) / f64::from(h)))
}

/// What the player's `vf` is set to for these masks: empty for none. mpv (0.41) gives its
/// filters the playback time as `t`, rebased to 0 at the start of the file, also for MPEG-TS
/// and M2TS that start a second or more in (checked on real files with `rebase-start-time` at
/// its default, see `mpv_draws_a_transport_streams_masks_at_their_time`): the chain is timed
/// in media seconds with no offset. (The export's own chain is timed from the file's start,
/// where ffmpeg's `t` is the file's timestamps.)
pub(super) fn player_filter(masks: &[Mask], index: &MediaIndex) -> String {
    let Some((pic, _)) = picture_of(index) else {
        return String::new();
    };
    match mask::filter_chain(masks, &pic, 0.0, None) {
        // mpv's own quoting: the length in bytes between percent signs, then the text as it is.
        Some(chain) => format!("{FILTER_LABEL}:lavfi=graph=%{}%{chain}", chain.len()),
        None => String::new(),
    }
}

impl Editor {
    /// Whether a mask filter is on the player of the editor's tab.
    pub(super) fn masks_applied(&self) -> bool {
        self.masks.applied.is_some()
    }

    /// After a change of the masks: remembered, planned and shown again.
    pub(super) fn masks_changed(&mut self) {
        self.version += 1;
        self.remember();
        self.pushed = None;
    }
}

impl App {
    fn mask_editor(&mut self) -> Option<&mut Editor> {
        self.front_editor_mut().filter(|e| e.index.is_some())
    }

    fn mask_add(&mut self) {
        let position = self.state().position;
        let Some(e) = self.mask_editor() else { return };
        let height = e
            .index
            .as_ref()
            .and_then(|i| picture_of(i))
            .map_or(720.0, |(p, _)| f64::from(p.display_size().1));
        e.masks.add(position, e.edl.duration(), height);
        e.overlays.deselect();
        e.select_clip(None);
        e.selected.clear();
        e.range = None;
        e.masks_changed();
        self.video_edit_sync();
    }

    fn mask_select(&mut self, id: u64) {
        let position = self.state().position;
        let Some(e) = self.mask_editor() else { return };
        let Some(m) = e.masks.list.iter().find(|m| m.id == id) else {
            return;
        };
        // The playhead goes inside the mask, so its box shows over the video.
        let seek = (!m.active_at(position)).then_some(m.start);
        e.masks.selected = Some(id);
        e.masks.picking = false;
        e.masks.version += 1;
        e.overlays.deselect();
        e.select_clip(None);
        e.selected.clear();
        e.range = None;
        e.pushed = None;
        if let Some(t) = seek {
            self.apply(vuna_core::PlayerCommand::Seek(
                vuna_core::SeekTarget::Absolute(t),
            ));
        }
        self.video_edit_sync();
    }

    /// Applies `f` to mask `id` as one undo step.
    fn mask_change(&mut self, id: u64, f: impl FnOnce(&mut Mask, f64, f64)) {
        let Some(e) = self.mask_editor() else { return };
        let (duration, frame) = (e.edl.duration(), e.frame);
        if e.masks.change(id, |m| f(m, duration, frame)) {
            e.masks_changed();
        }
        self.video_edit_sync();
    }

    fn mask_selected_change(&mut self, f: impl FnOnce(&mut Mask, f64, f64)) {
        let id = self.front_editor().and_then(|e| e.masks.selected());
        if let Some(id) = id {
            self.mask_change(id, f);
        }
    }

    fn mask_moved(&mut self, id: u64, r: Rect) {
        let position = self.state().position;
        self.mask_change(id, move |m, _, frame| {
            m.set_key(position, r, frame * 0.5);
        });
    }

    fn mask_delete(&mut self) {
        let Some(e) = self.mask_editor() else { return };
        if e.masks.delete_selected() {
            e.masks_changed();
        }
        self.video_edit_sync();
    }

    /// Delete: removes the chosen mask. `false` when none is chosen.
    pub(super) fn mask_delete_key(&mut self) -> bool {
        if self
            .front_editor()
            .is_some_and(|e| e.masks.selected().is_some())
        {
            self.mask_delete();
            true
        } else {
            false
        }
    }

    fn mask_set_kind(&mut self, code: i32) {
        self.mask_selected_change(move |m, _, _| m.kind = kind_for(code, m.kind));
    }

    fn mask_set_shape(&mut self, code: i32) {
        self.mask_selected_change(move |m, _, _| {
            m.shape = match code {
                1 => MaskShape::Rounded,
                2 => MaskShape::Ellipse,
                _ => MaskShape::Rect,
            };
        });
    }

    /// The strength slider: while it is dragged (`done` false, about every 30 ms) the preview
    /// follows, and the whole drag is one undo step, ended when it is let go (`done`).
    fn mask_set_strength(&mut self, s: f64, done: bool) {
        let Some(e) = self.mask_editor() else { return };
        let Some(id) = e.masks.selected() else { return };
        let short = short_side(e);
        let changed = e.masks.change_live(id, |m| {
            let v = strength_value(&m.kind, s, short);
            match &mut m.kind {
                MaskKind::Mosaic { block } => *block = v,
                MaskKind::Blur { sigma } => *sigma = v,
                MaskKind::Solid { .. } => {}
            }
        });
        if done {
            e.masks.end_live();
        }
        if changed {
            e.masks_changed();
        }
        self.video_edit_sync();
    }

    fn mask_set_opacity(&mut self, a: f64) {
        self.mask_selected_change(move |m, _, _| {
            if let MaskKind::Solid { rgba } = &mut m.kind {
                rgba[3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });
    }

    fn mask_set_colour(&mut self, rgb: [u8; 3]) {
        self.mask_selected_change(move |m, _, _| set_colour(m, rgb));
    }

    fn mask_pick(&mut self) {
        let Some(e) = self.mask_editor() else { return };
        e.masks.picking = !e.masks.picking && e.masks.selected().is_some();
        e.masks.version += 1;
        self.video_edit_sync();
    }

    /// A click on the picture while the picker is on, at `(x, y)` (fractions of the picture as
    /// shown): the frame at the playhead is read from the file on a worker thread.
    fn mask_picked(&mut self, x: f64, y: f64) {
        let position = self.state().position;
        let weak = self.ui.clone();
        let Some(e) = self.mask_editor() else { return };
        e.masks.picking = false;
        e.masks.version += 1;
        let Some(for_mask) = e.masks.selected() else {
            return;
        };
        let (path, out) = (e.path.clone(), e.masks.picked.clone());
        crate::spawn::named("vuna-mask-colour", move || {
            let Ok(tools) = find_tools() else { return };
            match tools.frame_at(&path, position, &CancelFlag::new()) {
                Ok(frame) => {
                    if let Some(rgb) = frame.sample(x, y, 1) {
                        *out.locked() = Some((for_mask, rgb));
                        crate::app::notify::tick(&weak);
                    }
                }
                Err(err) => tracing::warn!("colour not read from {}: {err}", path.display()),
            }
        });
        self.video_edit_sync();
    }

    /// On every sync of the window: the colour the picker read, the player's filter, and what
    /// the window shows of the masks.
    pub(super) fn masks_sync(&mut self) {
        let ui = self.ui();
        let st = ui.global::<MaskState>();
        let position = self.state().position;
        let picked = self
            .front_editor()
            .and_then(|e| e.masks.picked.locked().take());
        // The colour goes to the mask it was picked for, whichever is chosen now.
        if let Some((id, rgb)) = picked {
            self.mask_change(id, move |m, _, _| set_colour(m, rgb));
            return;
        }
        let composite = self
            .front_editor_mut()
            .is_some_and(super::overlays::composite_on);
        let Some(e) = self.front_editor() else {
            if st.get_count() != 0 || st.get_picking() || st.get_has_selected() {
                clear_window(&st);
            }
            // An editor behind another tab gives the window everything again when it is back.
            if let Some(e) = self.slot_mut().editor.as_mut() {
                e.masks.pushed = None;
                e.masks.boxes.clear();
            }
            return;
        };
        let tab = e.tab;
        // With videos over the picture the masks are drawn in the player's composite, before
        // them (`overlays.rs`), not in its `vf`.
        let wanted = if composite {
            String::new()
        } else {
            e.index
                .as_ref()
                .map(|i| player_filter(&e.masks.list, i))
                .unwrap_or_default()
        };
        let applied = e.masks.applied.clone().unwrap_or_default();
        if wanted != applied {
            if let Some(t) = self.tabs.iter().find(|t| t.id == tab) {
                t.set_video_filter(&wanted);
            }
            if let Some(e) = self.front_editor_mut() {
                e.masks.applied = (!wanted.is_empty()).then_some(wanted);
            }
        }
        // The player may refuse the filter (hardware decoding it cannot copy back, a filter
        // its ffmpeg lacks): the user is told once that the preview shows no masks.
        let refused = self.front_editor().and_then(|e| {
            let applied = e.masks.applied.as_ref()?;
            // Said once per editor: a player that refuses one filter refuses the next ones
            // too, and a drag makes one at every step.
            if e.masks.refused.is_some() {
                return None;
            }
            let t = self.tabs.iter().find(|t| t.id == tab)?;
            t.video_filter_refused(applied).map(|why| (applied.clone(), why))
        });
        if let Some((filter, why)) = refused {
            tracing::warn!("the player refused the masks' filter: {why}");
            if let Some(e) = self.front_editor_mut() {
                e.masks.refused = Some(filter);
            }
            let text = ui.global::<crate::Strings>().get_masks_not_shown();
            self.note_error(text);
        }
        if let Some(e) = self.front_editor_mut() {
            push_window(e, &ui, position);
        }
    }

    /// Takes the masks off the player of the editor's tab (the editor is closing).
    pub(super) fn masks_release(&mut self) {
        let Some((tab, applied)) = self
            .slot()
            .editor
            .as_ref()
            .map(|e| (e.tab, e.masks.applied.is_some()))
        else {
            return;
        };
        if applied && let Some(t) = self.tabs.iter().find(|t| t.id == tab) {
            t.set_video_filter("");
        }
        if let Some(e) = self.slot_mut().editor.as_mut() {
            e.masks.applied = None;
        }
        clear_window(&self.ui().global::<MaskState>());
    }
}

fn clear_window(st: &MaskState<'_>) {
    st.set_count(0);
    st.set_lanes(0);
    st.set_bars(ModelRc::default());
    st.set_boxes(ModelRc::default());
    st.set_has_selected(false);
    st.set_picking(false);
}

/// Hands the window the masks: the bars when they changed, the boxes at the playhead when they
/// moved.
fn push_window(e: &mut Editor, ui: &AppWindow, position: f64) {
    let st = ui.global::<MaskState>();
    let short = short_side(e);
    let m = &mut e.masks;
    let selected = m.selected();
    // The chosen one last, so its box (and its handles) is over the others where they overlap.
    let mut boxes: Vec<(i32, [u64; 4], bool, i32)> = m
        .list
        .iter()
        .filter(|k| k.active_at(position))
        .map(|k| {
            let r = k.rect_at(position);
            (
                k.id as i32,
                [r.x.to_bits(), r.y.to_bits(), r.w.to_bits(), r.h.to_bits()],
                Some(k.id) == selected,
                shape_code(k.shape),
            )
        })
        .collect();
    boxes.sort_by_key(|b| b.2);
    if boxes != m.boxes || m.pushed != Some(m.version) {
        let model: Vec<MaskBox> = boxes
            .iter()
            .map(|(id, r, sel, shape)| MaskBox {
                id: *id,
                x: f64::from_bits(r[0]) as f32,
                y: f64::from_bits(r[1]) as f32,
                w: f64::from_bits(r[2]) as f32,
                h: f64::from_bits(r[3]) as f32,
                selected: *sel,
                shape: *shape,
            })
            .collect();
        st.set_boxes(ModelRc::new(VecModel::from(model)));
        m.boxes = boxes;
    }
    if m.pushed == Some(m.version) {
        return;
    }
    m.pushed = Some(m.version);
    let bars: Vec<MaskBar> = m
        .list
        .iter()
        .map(|k| MaskBar {
            id: k.id as i32,
            start: k.start as f32,
            end: k.end as f32,
            selected: Some(k.id) == selected,
            lane: lane_of(k) as i32,
            keys: ModelRc::new(VecModel::from(
                k.keyframes.iter().map(|f| f.t as f32).collect::<Vec<_>>(),
            )),
        })
        .collect();
    st.set_bars(ModelRc::new(VecModel::from(bars)));
    st.set_count(m.list.len() as i32);
    st.set_lanes(lane_count(&m.list) as i32);
    if let Some((_, aspect)) = e.index.as_ref().and_then(|i| picture_of(i)) {
        st.set_aspect(aspect as f32);
    }
    st.set_picking(m.picking);
    let chosen = selected.and_then(|id| m.list.iter().find(|k| k.id == id));
    st.set_has_selected(chosen.is_some());
    st.set_mirrored(e.index.as_ref().is_some_and(|i| {
        i.main_video().is_some_and(|v| i.streams[v].mirrored)
    }));
    if let Some(k) = chosen {
        st.set_kind(kind_code(&k.kind));
        st.set_shape(shape_code(k.shape));
        st.set_strength(strength_slider(&k.kind, short) as f32);
        if let MaskKind::Solid { rgba } = k.kind {
            st.set_color(Color::from_argb_u8(255, rgba[0], rgba[1], rgba[2]));
            st.set_opacity(f32::from(rgba[3]) / 255.0);
            st.set_hex(hex_of([rgba[0], rgba[1], rgba[2]]).into());
        }
    }
}

/// Connects the masks' callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<MaskState>();
    let a = app.clone();
    st.on_add(move || a.borrow_mut().mask_add());
    let a = app.clone();
    st.on_select(move |id| a.borrow_mut().mask_select(id as u64));
    let a = app.clone();
    st.on_move_time(move |id, dt, lane| {
        a.borrow_mut()
            .mask_change(id as u64, move |m, duration, _| {
                m.shift(f64::from(dt), duration);
                // A lane below 0: it stays on its own (a busy one sends it further up).
                if lane >= 0 {
                    set_lane(m, lane as u32);
                }
            });
    });
    let a = app.clone();
    st.on_set_span(move |id, start, end| {
        a.borrow_mut()
            .mask_change(id as u64, move |m, duration, frame| {
                m.set_span(f64::from(start), f64::from(end), frame * 2.0, duration);
            });
    });
    let a = app.clone();
    st.on_moved(move |id, x, y, w, h| {
        let r = Rect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        a.borrow_mut().mask_moved(id as u64, r);
    });
    let a = app.clone();
    st.on_remove_key(move |id, i| {
        a.borrow_mut().mask_change(id as u64, move |m, _, _| {
            m.remove_key(i.max(0) as usize);
        });
    });
    let a = app.clone();
    st.on_delete(move || a.borrow_mut().mask_delete());
    let a = app.clone();
    st.on_set_kind(move |k| a.borrow_mut().mask_set_kind(k));
    let a = app.clone();
    st.on_set_shape(move |k| a.borrow_mut().mask_set_shape(k));
    let a = app.clone();
    st.on_set_strength(move |v, done| a.borrow_mut().mask_set_strength(f64::from(v), done));
    let a = app.clone();
    st.on_set_opacity(move |v| a.borrow_mut().mask_set_opacity(f64::from(v)));
    let a = app.clone();
    st.on_set_hex(move |text: SharedString| {
        if let Some(rgb) = parse_colour(&text) {
            a.borrow_mut().mask_set_colour(rgb);
        } else {
            // Not a colour: the field shows the mask's own again.
            if let Some(e) = a.borrow_mut().front_editor_mut() {
                e.masks.version += 1;
            }
            a.borrow_mut().video_edit_sync();
        }
    });
    let a = app.clone();
    st.on_pick(move || a.borrow_mut().mask_pick());
    let a = app.clone();
    st.on_picked(move |x, y| a.borrow_mut().mask_picked(f64::from(x), f64::from(y)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masks() -> Masks {
        let mut m = Masks::default();
        m.add(2.0, 60.0, 720.0);
        m
    }

    #[test]
    fn colours_are_read_in_the_usual_ways() {
        assert_eq!(parse_colour("#336699"), Some([0x33, 0x66, 0x99]));
        assert_eq!(parse_colour(" 336699 "), Some([0x33, 0x66, 0x99]));
        assert_eq!(parse_colour("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_colour("10, 20, 30"), Some([10, 20, 30]));
        assert_eq!(parse_colour("10 20 30"), Some([10, 20, 30]));
        assert_eq!(parse_colour("300, 20, 30"), None);
        assert_eq!(parse_colour("#12345"), None);
        assert_eq!(parse_colour("blue"), None);
        assert_eq!(hex_of([1, 171, 255]), "#01ABFF");
    }

    #[test]
    fn strength_goes_both_ways() {
        for short in [360.0, 1080.0, 2160.0] {
            for s in [0.0, 0.25, 0.5, 1.0] {
                let blur = MaskKind::Blur {
                    sigma: strength_value(&MaskKind::Blur { sigma: 0.0 }, s, short),
                };
                assert!((strength_slider(&blur, short) - s).abs() < 1e-9);
            }
        }
        // From 2 px blocks to a quarter of the shorter side.
        let mosaic = |s| strength_value(&MaskKind::Mosaic { block: 0.0 }, s, 1080.0);
        assert_eq!((mosaic(0.0), mosaic(1.0)), (2.0, 270.0));
        let blur = |s| strength_value(&MaskKind::Blur { sigma: 0.0 }, s, 1080.0);
        assert_eq!((blur(0.0), blur(1.0)), (0.5, 90.0));
    }

    /// Every position of the slider (in steps of 2%) makes another mosaic and another blur: the
    /// values only grow, and the preview's filter of each is different from the one before.
    #[test]
    fn every_step_of_the_strength_slider_changes_the_picture() {
        let pic = Picture {
            width: 1920,
            height: 1080,
            quarter_turns: 0,
            ten_bit: false,
            mirrored: false,
        };
        for kind in [MaskKind::Mosaic { block: 0.0 }, MaskKind::Blur { sigma: 0.0 }] {
            let mut last: Option<(f64, String)> = None;
            for i in 0..=50 {
                let s = f64::from(i) / 50.0;
                let v = strength_value(&kind, s, 1080.0);
                let k = match kind {
                    MaskKind::Mosaic { .. } => MaskKind::Mosaic { block: v },
                    _ => MaskKind::Blur { sigma: v },
                };
                // A mask over most of the picture, so even big blocks differ.
                let m = Mask::new(1, k, 0.0, 5.0, Rect::new(0.0, 0.0, 1.0, 1.0));
                let g = vuna_videoedit::mask::filter_chain(&[m], &pic, 0.0, None).unwrap();
                if let Some((before, graph)) = &last {
                    assert!(v > *before, "{kind:?} at {s}: {v} after {before}");
                    assert_ne!(*graph, g, "{kind:?} at {s}: the same filter");
                }
                last = Some((v, g));
            }
        }
    }

    #[test]
    fn a_strength_drag_changes_the_mask_live_in_one_undo_step() {
        let mut m = masks();
        let id = m.selected().unwrap();
        let undo = m.undo.len();
        for b in [10.0, 20.0, 30.0] {
            assert!(m.change_live(id, |k| k.kind = MaskKind::Mosaic { block: b }));
        }
        m.end_live();
        assert_eq!(m.list[0].kind, MaskKind::Mosaic { block: 30.0 });
        assert_eq!(m.undo.len(), undo + 1, "one step for the drag");
        // The next drag is a step of its own.
        assert!(m.change_live(id, |k| k.kind = MaskKind::Mosaic { block: 5.0 }));
        assert_eq!(m.undo.len(), undo + 2);
        m.end_live();
        assert_eq!(m.take_undo(), Step::Masks);
        assert_eq!(m.list[0].kind, MaskKind::Mosaic { block: 30.0 });
        assert_eq!(m.take_undo(), Step::Masks);
        assert_eq!(m.list[0].kind, MaskKind::Mosaic { block: 24.0 });
    }

    #[test]
    fn a_new_mask_starts_at_the_playhead_and_is_chosen() {
        let m = masks();
        assert_eq!(m.list.len(), 1);
        assert_eq!(m.selected(), Some(1));
        assert_eq!((m.list[0].start, m.list[0].end), (2.0, 7.0));
        // Near the end it starts earlier but its rectangle is at the playhead.
        let mut m = Masks::default();
        m.add(58.0, 60.0, 1080.0);
        assert_eq!((m.list[0].start, m.list[0].end), (55.0, 60.0));
        assert_eq!(m.list[0].keyframes[0].t, 58.0);
        assert_eq!(m.list[0].kind, MaskKind::Mosaic { block: 36.0 });
    }

    #[test]
    fn undo_takes_back_the_last_change_of_either_list() {
        let mut m = masks();
        m.note_cuts();
        assert!(m.change(1, |k| k.shift(3.0, 60.0)));
        // Undo: the move of the mask, then the cut (done by the caller), then the new mask.
        assert_eq!(m.take_undo(), Step::Masks);
        assert_eq!(m.list[0].start, 2.0);
        assert_eq!(m.take_undo(), Step::Cuts);
        assert_eq!(m.take_undo(), Step::Masks);
        assert!(m.list.is_empty());
        assert_eq!(m.selected(), None);
        // Redo brings them back in order.
        assert_eq!(m.take_redo(), Some(Step::Masks));
        assert_eq!(m.list.len(), 1);
        assert_eq!(m.take_redo(), Some(Step::Cuts));
        assert_eq!(m.take_redo(), Some(Step::Masks));
        assert_eq!(m.list[0].start, 5.0);
        // A new change ends the redo, of both lists.
        assert_eq!(m.take_undo(), Step::Masks);
        m.note_cuts();
        assert!(!m.can_redo() && !m.can_redo_any());
        assert_eq!(m.take_redo(), None);
    }

    #[test]
    fn new_masks_take_the_lowest_lane_free_over_their_time() {
        let mut m = Masks::default();
        let a = m.add(2.0, 60.0, 720.0); // 2 to 7
        let b = m.add(4.0, 60.0, 720.0); // 4 to 9: over a
        let c = m.add(5.0, 60.0, 720.0); // 5 to 10: over both
        let d = m.add(20.0, 60.0, 720.0); // alone
        let lane = |m: &Masks, id| lane_of(m.list.iter().find(|k| k.id == id).unwrap());
        assert_eq!(
            [a, b, c, d].map(|id| lane(&m, id)),
            [0, 1, 2, 0]
        );
        assert_eq!(lane_count(&m.list), 3);
        // Lane 0 is not written: a mask from before lanes reads the same.
        assert!(!m.list.iter().find(|k| k.id == a).unwrap().extra.contains_key("lane"));
        // Drawn lane by lane from the lowest.
        let order: Vec<u64> = m.list.iter().map(|k| k.id).collect();
        assert_eq!(order, vec![a, d, b, c]);
    }

    #[test]
    fn a_mask_moved_onto_a_busy_lane_goes_up_to_a_free_one() {
        let mut m = Masks::default();
        let a = m.add(2.0, 60.0, 720.0); // lane 0
        let b = m.add(30.0, 60.0, 720.0); // lane 0, later
        let lane = |m: &Masks, id| lane_of(m.list.iter().find(|k| k.id == id).unwrap());
        // Moved in time over a, on the same lane: it goes up.
        assert!(m.change(b, |k| k.shift(-27.0, 60.0)));
        assert_eq!((lane(&m, a), lane(&m, b)), (0, 1));
        // Dragged down onto a's lane: still over a, so it stays up.
        assert!(m.change(b, |k| set_lane(k, 0)));
        assert_eq!(lane(&m, b), 1);
        // Moved clear of a, then down: lane 0 is free there.
        assert!(m.change(b, |k| {
            k.shift(20.0, 60.0);
            set_lane(k, 0);
        }));
        assert_eq!(lane(&m, b), 0);
        // Dragged to a new lane above the others: it is there, alone.
        assert!(m.change(b, |k| set_lane(k, 3)));
        assert_eq!((lane(&m, b), lane_count(&m.list)), (3, 4));
        // Undo puts the lane back with the rest.
        assert_eq!(m.take_undo(), Step::Masks);
        assert_eq!(lane(&m, b), 0);
    }

    #[test]
    fn masks_from_before_lanes_are_spread_over_lanes_where_they_overlap() {
        let rect = Rect::new(0.1, 0.1, 0.2, 0.2);
        let mosaic = MaskKind::Mosaic { block: 16.0 };
        let list = vec![
            Mask::new(1, mosaic, 0.0, 10.0, rect),
            Mask::new(2, mosaic, 5.0, 15.0, rect),
            Mask::new(3, mosaic, 12.0, 20.0, rect),
        ];
        let m = Masks::from_list(list);
        let lanes: Vec<(u64, u32)> = m.list.iter().map(|k| (k.id, lane_of(k))).collect();
        // 3 starts after 1 ends: back on lane 0. Lane 0 first, then lane 1.
        assert_eq!(lanes, vec![(1, 0), (3, 0), (2, 1)]);
    }

    #[test]
    fn overlapping_masks_on_different_lanes_are_all_drawn() {
        let mut m = Masks::default();
        m.add(2.0, 60.0, 720.0);
        m.add(3.0, 60.0, 720.0);
        assert_eq!(lane_count(&m.list), 2);
        let pic = Picture::coded(&vuna_videoedit::StreamInfo {
            index: 0,
            kind: Some(vuna_videoedit::StreamKind::Video),
            codec: "h264".into(),
            time_base: vuna_videoedit::TimeBase::new(1, 30000),
            width: Some(1280),
            height: Some(720),
            ..Default::default()
        });
        // The preview's chain and the export's for the time they share both draw the two.
        // Each mask drawn takes its own copy of the frames, `[ms0]` and `[ms1]`.
        let both = |chain: String| chain.contains("[ms0]") && chain.contains("[ms1]");
        assert!(both(mask::filter_chain(&m.list, &pic, 0.0, None).unwrap()));
        assert!(both(
            mask::filter_chain(&m.list, &pic, 0.0, Some((3.0, 7.0))).unwrap()
        ));
    }

    /// Regression: after a colour was chosen, switching to mosaic or blur showed only a dark
    /// box. The kind really changes, and the player's filter is made again for each.
    #[test]
    fn switching_the_kind_after_a_colour_changes_what_the_player_draws() {
        let index = MediaIndex {
            streams: vec![vuna_videoedit::StreamInfo {
                index: 0,
                kind: Some(vuna_videoedit::StreamKind::Video),
                codec: "h264".into(),
                time_base: vuna_videoedit::TimeBase::new(1, 30000),
                width: Some(1280),
                height: Some(720),
                ..Default::default()
            }],
            packets: vec![Vec::new()],
            ..Default::default()
        };
        let mut m = Masks::default();
        let id = m.add(2.0, 60.0, 720.0);
        let change = |m: &mut Masks, f: &dyn Fn(&mut Mask)| assert!(m.change(id, f));
        change(&mut m, &|k| k.kind = kind_for(2, k.kind));
        change(&mut m, &|k| set_colour(k, [200, 30, 40]));
        let solid = player_filter(&m.list, &index);
        assert!(solid.contains("0xC81E28") || solid.to_ascii_lowercase().contains("c81e28"), "{solid}");
        change(&mut m, &|k| k.kind = kind_for(0, k.kind));
        assert!(matches!(m.list[0].kind, MaskKind::Mosaic { .. }));
        let mosaic = player_filter(&m.list, &index);
        change(&mut m, &|k| k.kind = kind_for(1, k.kind));
        assert!(matches!(m.list[0].kind, MaskKind::Blur { .. }));
        let blur = player_filter(&m.list, &index);
        assert!(solid != mosaic && mosaic != blur && solid != blur);
        assert!(!mosaic.to_ascii_lowercase().contains("c81e28"), "no colour left: {mosaic}");
        // Back to a colour: the one chosen before is gone with the kind, black again.
        change(&mut m, &|k| k.kind = kind_for(2, k.kind));
        assert_eq!(m.list[0].kind, MaskKind::Solid { rgba: [0, 0, 0, 255] });
    }

    #[test]
    fn deleting_the_chosen_mask() {
        let mut m = masks();
        assert!(m.delete_selected());
        assert!(m.list.is_empty());
        assert!(!m.delete_selected());
        assert_eq!(m.take_undo(), Step::Masks);
        assert_eq!(m.list.len(), 1);
    }

    #[test]
    fn the_player_gets_the_exports_filters_in_mpvs_quoting() {
        let index = MediaIndex {
            streams: vec![vuna_videoedit::StreamInfo {
                index: 0,
                kind: Some(vuna_videoedit::StreamKind::Video),
                codec: "h264".into(),
                time_base: vuna_videoedit::TimeBase::new(1, 30000),
                width: Some(1280),
                height: Some(720),
                rotation: Some(-90.0),
                ..Default::default()
            }],
            packets: vec![Vec::new()],
            ..Default::default()
        };
        assert_eq!(player_filter(&[], &index), "");
        let m = masks();
        let f = player_filter(&m.list, &index);
        let chain =
            mask::filter_chain(&m.list, &Picture::coded(&index.streams[0]), 0.0, None).unwrap();
        assert_eq!(
            f,
            format!("@vunamasks:lavfi=graph=%{}%{chain}", chain.len())
        );
        // Shown upright: 720 wide, 1280 high.
        let (_, aspect) = picture_of(&index).unwrap();
        assert!((aspect - 720.0 / 1280.0).abs() < 1e-9);
    }

    /// A transport stream starts at 1.4 s, but mpv's filter time is the playback time: the
    /// player's chain is the same whatever the file's start (shifting it by the start would
    /// draw the masks 1.4 s late in the preview).
    #[test]
    fn the_players_masks_are_timed_in_playback_time_whatever_the_files_start() {
        let mut index = MediaIndex {
            streams: vec![vuna_videoedit::StreamInfo {
                index: 0,
                kind: Some(vuna_videoedit::StreamKind::Video),
                codec: "h264".into(),
                time_base: vuna_videoedit::TimeBase::new(1, 90000),
                width: Some(1280),
                height: Some(720),
                ..Default::default()
            }],
            packets: vec![Vec::new()],
            ..Default::default()
        };
        let m = masks();
        let pic = Picture::coded(&index.streams[0]);
        let from_zero = player_filter(&m.list, &index);
        index.start_secs = 1.4;
        let chain = mask::filter_chain(&m.list, &pic, 0.0, None).unwrap();
        assert_eq!(
            player_filter(&m.list, &index),
            format!("@vunamasks:lavfi=graph=%{}%{chain}", chain.len())
        );
        assert_eq!(player_filter(&m.list, &index), from_zero);
    }

    /// The same in mpv itself, on a real transport stream (skipped without ffmpeg and mpv): a
    /// black mask over the whole picture from 2 to 3 s covers the frame at 2.5 s and not the one
    /// at 1 s.
    #[test]
    fn mpv_draws_a_transport_streams_masks_at_their_time() {
        use std::process::Command;
        use vuna_videoedit::{Backend, Ffmpeg};
        let Ok(ff) = Ffmpeg::locate(None) else {
            eprintln!("skipped: no ffmpeg");
            return;
        };
        if !ff.caps.libx264 || Command::new("mpv").arg("--version").output().is_err() {
            eprintln!("skipped: no libx264 or no mpv");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("clip.ts");
        let made = Command::new(&ff.ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=s=320x180:r=25:d=5")
            .args(["-c:v", "libx264", "-g", "25", "-pix_fmt", "yuv420p", "-f", "mpegts"])
            .arg(&src)
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let index = ff.probe(&src, &CancelFlag::new()).unwrap();
        assert!(index.start_secs > 0.5, "a TS starts late: {}", index.start_secs);
        let black = Mask::new(
            1,
            MaskKind::Solid {
                rgba: [0, 0, 0, 255],
            },
            2.0,
            3.0,
            Rect::new(0.0, 0.0, 1.0, 1.0),
        );
        let vf = player_filter(&[black], &index);
        assert!(!vf.is_empty());
        // The mean brightness of the frame mpv shows at `start` (playback time) with `vf`.
        // mpv cannot seek a transport stream to a frame (it lands on a keyframe), so it plays
        // from the start and every frame is written: frame `n` (from 1) is at `(n - 1) / 25` s.
        // The mean brightness of the frames at 1 s and 2.5 s.
        let means = |vf: &str| -> (f64, f64) {
            let out = tempfile::tempdir_in(dir.path()).unwrap();
            let run = Command::new("mpv")
                .args([
                    "--no-config",
                    "--really-quiet",
                    "--ao=null",
                    "--vo=image",
                    "--vo-image-format=png",
                    "--frames=70",
                ])
                .arg(format!("--vo-image-outdir={}", out.path().display()))
                .arg(format!("--vf={vf}"))
                .arg(&src)
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
            let mean = |n: u32| {
                let gray = Command::new(&ff.ffmpeg)
                    .args(["-v", "error", "-i"])
                    .arg(out.path().join(format!("{n:08}.png")))
                    .args(["-vf", "format=gray", "-f", "rawvideo", "-"])
                    .output()
                    .unwrap();
                assert!(gray.status.success());
                let px = &gray.stdout;
                px.iter().map(|&v| f64::from(v)).sum::<f64>() / px.len().max(1) as f64
            };
            (mean(26), mean(63))
        };
        let (before, inside) = means(&vf);
        let (plain_before, plain_inside) = means("");
        assert!(inside < 20.0, "masked at 2.5 s: {inside} (plain {plain_inside})");
        assert!(
            (before - plain_before).abs() < 4.0,
            "not masked at 1 s: {before} vs {plain_before}"
        );
    }

    /// An editor on a real (temporary) video whose edit is remembered in `dir`.
    fn remembering(dir: &std::path::Path) -> (Editor, std::path::PathBuf) {
        use super::super::{EDITS_FILE, Load};
        let video = dir.join("clip.mp4");
        std::fs::write(&video, b"video").unwrap();
        let store: &'static vuna_videoedit::EditStore =
            Box::leak(Box::new(vuna_videoedit::EditStore::with_debounce(
                dir.join("data").join(EDITS_FILE),
                std::time::Duration::from_secs(3600),
            )));
        let load = (Arc::new(Mutex::new(Load::Reading)), CancelFlag::new());
        let mut e = Editor::with_load(1, video.clone(), 60.0, None, load);
        e.store = Some(store);
        (e, video)
    }

    #[test]
    fn masks_alone_are_an_edit_that_is_remembered_and_found_again() {
        use vuna_videoedit::sidecar;
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        e.masks.add(3.0, 60.0, 720.0);
        e.masks_changed();
        e.store.unwrap().flush();
        let sc = sidecar::read(&video)
            .unwrap()
            .expect("kept with no cut at all");
        assert_eq!(mask::read(&sc), e.masks.list().to_vec());
        // The next editor reads them back (as Editor::new does).
        let back = Masks::from_list(mask::read(&sc));
        assert_eq!(back.list(), e.masks.list());
        // A cut later keeps them; taking the mask away again forgets the edit.
        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        e.store.unwrap().flush();
        assert_eq!(
            mask::read(&sidecar::read(&video).unwrap().unwrap()).len(),
            1
        );
        while e.edl.undo() {}
        e.refreshed();
        assert!(e.masks.delete_selected());
        e.masks_changed();
        e.store.unwrap().flush();
        assert!(sidecar::read(&video).unwrap().is_none());
    }

    #[test]
    fn a_masks_lane_is_remembered_with_it() {
        use vuna_videoedit::sidecar;
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        e.masks.add(3.0, 60.0, 720.0);
        e.masks.add(4.0, 60.0, 720.0);
        e.masks_changed();
        e.store.unwrap().flush();
        let sc = sidecar::read(&video).unwrap().unwrap();
        let back = Masks::from_list(mask::read(&sc));
        let lanes: Vec<u32> = back.list().iter().map(lane_of).collect();
        assert_eq!(lanes, vec![0, 1]);
        assert_eq!(back.list(), e.masks.list());
    }

    #[test]
    fn masks_without_smart_pieces_make_the_whole_video_again() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = remembering(dir.path());
        e.exact_ok = true;
        // No plan yet: a copy is not known to be exact, so the whole video is made again.
        assert_eq!(e.effective(), vuna_videoedit::Precision::Exact);
        e.masks.add(3.0, 60.0, 720.0);
        assert_eq!(e.effective(), vuna_videoedit::Precision::Exact);
        e.exact_ok = false;
        assert_eq!(e.effective(), vuna_videoedit::Precision::Fast);
    }

    #[test]
    fn undo_in_the_editor_takes_the_mask_then_the_cut() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, _) = remembering(dir.path());
        e.edl.split(20.0);
        e.changed();
        e.masks.add(3.0, 60.0, 720.0);
        e.masks_changed();
        // As the Undo key does it.
        assert_eq!(e.masks.take_undo(), Step::Masks);
        assert!(e.masks.is_empty());
        assert_eq!(e.masks.take_undo(), Step::Cuts);
        assert!(e.edl.undo());
        assert!(!e.edl.is_modified());
        assert_eq!(e.masks.take_redo(), Some(Step::Cuts));
        assert!(e.edl.redo());
        assert_eq!(e.masks.take_redo(), Some(Step::Masks));
        assert_eq!(e.masks.list().len(), 1);
    }

    #[test]
    fn every_text_of_the_masks_has_japanese_in_its_place() {
        let po = include_str!("../../../../../locales/ja/LC_MESSAGES/vuna-app.po");
        let check = |source: &str, fixed: Option<&str>| {
            let mut context = "";
            for line in source.lines() {
                let l = line.trim_start();
                if let Some(rest) = l
                    .strip_prefix("export component ")
                    .or_else(|| l.strip_prefix("component "))
                {
                    context = rest.split_whitespace().next().unwrap_or("");
                }
                for part in line.split("@tr(\"").skip(1) {
                    let msgid = part.split('"').next().unwrap();
                    let ctx = fixed.unwrap_or(context);
                    let entry = format!("msgctxt \"{ctx}\"\nmsgid \"{msgid}\"\nmsgstr \"");
                    let at = po
                        .find(&entry)
                        .unwrap_or_else(|| panic!("no translation of {msgid} in {ctx}"));
                    let rest = &po[at + entry.len()..];
                    assert!(!rest.starts_with('"'), "empty translation of {msgid}");
                }
            }
        };
        check(include_str!("../../../ui/masks.slint"), None);
        // What the band and the sheet say about masks.
        let band = include_str!("../../../ui/videoedit.slint");
        for (msgid, ctx) in [
            ("Hide part of the picture", "EditPanel"),
            (
                "The moments with a hidden part of the picture are made again too.",
                "ExportSheet",
            ),
        ] {
            assert!(band.contains(msgid));
            check(&format!("@tr(\"{msgid}\")"), Some(ctx));
        }
    }
}
