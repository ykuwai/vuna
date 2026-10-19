//! The video editor's masks: a mosaic, a blur or a colour over a region of the picture for a
//! stretch of time, moving along its motion points (`vuna_videoedit::mask`). They are part of the
//! edit list (`Layers::masks`): remembered in the sidecar under their own key, undone with the
//! cuts, drawn by the export. They sit on lanes as the videos over the picture do, and the window
//! moves them the same way (`lanes.rs`).
//!
//! **Preview.** The player of the editor's tab draws them itself: its `vf` gets the same ffmpeg
//! filter chain the export uses (`lavfi`), on the frames as decoded (mpv turns the picture after
//! its filters, as the export's re-encoded pieces do), and mpv's filter time is the media time
//! the masks are in. So the preview is live while playing and paused, moving masks move, and it is
//! what the export makes. The filter is set again only when the masks change, and taken off when
//! the editor closes. Over the video, Slint draws only the boxes to drag (`MaskOverlay`).
//!
//! **Colour picker.** It reads the frame at the playhead from the file with ffmpeg, upright as
//! shown, on a worker thread: the player's own picture already has the masks on it.

use super::lanes::{self, Kind, LaneUi, clear_lanes, picture_of};
use super::{App, Editor, find_tools, settings};
use crate::AppWindow;
use crate::MaskState;
use crate::sync::MutexExt;
use slint::{Color, ComponentHandle};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vuna_videoedit::keyframe::MaskKey;
use vuna_videoedit::lane;
use vuna_videoedit::mask::{self, Mask, MaskKind, MaskShape, Rect};
use vuna_videoedit::{CancelFlag, MediaIndex};

/// A new mask lasts this long, seconds.
const NEW_LENGTH: f64 = 5.0;
/// The label of the player's filter, so it is recognisable in mpv's logs.
/// The shapes in the order of the inspector's buttons.
const SHAPES: [MaskShape; 3] = [MaskShape::Rect, MaskShape::Rounded, MaskShape::Ellipse];

/// A colour the picker read on its worker, and the mask it was picked for.
type Picked = Arc<Mutex<Option<(u64, [u8; 3])>>>;

/// The masks' part of the window (the masks themselves are in the edit list).
#[derive(Default)]
pub(super) struct Masks {
    pub(super) ui: LaneUi,
    /// The colour picker waits for a click on the picture.
    pub(super) picking: bool,
    /// The colour the picker read, from its worker, and the mask it was picked for.
    picked: Picked,
    /// The filter last handed to the player of the editor's tab. It stays noted when the
    /// player refuses it (it is not handed again at every sync); `refused` then says so.
    pub(super) applied: Option<String>,
    /// The filter the player refused, once the user was told (not told again).
    refused: Option<String>,
    /// The mask whose strength slider is being dragged: its undo step was taken at the first
    /// move, the rest of the drag changes it without one ([`Editor::end_mask_drag`]).
    pub(super) live: Option<u64>,
}

impl Masks {
    /// The edit was thrown away: nothing is chosen. What is on the player stays noted, so the
    /// next sync takes it off.
    pub(super) fn reset(&mut self) {
        let applied = self.applied.take();
        *self = Masks {
            applied,
            ..Masks::default()
        };
    }
}

/// A new mask at `t`, lasting [`NEW_LENGTH`] (less at the end), a mosaic in the middle of the
/// picture, on the lowest lane free over its time.
fn new_mask(list: &[Mask], t: f64, duration: f64, picture_height: f64) -> Mask {
    // A playhead or a length that is not a number (a player not ready) would make a mask that
    // cannot be drawn, or panic in `clamp`: the start of the video stands in.
    let finite = |v: f64, or: f64| if v.is_finite() { v } else { or };
    let duration = finite(duration, 0.0).max(0.0);
    let t = finite(t, 0.0);
    let len = NEW_LENGTH.min(duration);
    let start = t.clamp(0.0, (duration - len).max(0.0));
    let block = (finite(picture_height, 720.0) / 30.0)
        .round()
        .clamp(8.0, 64.0);
    let mut m = Mask::new(
        lane::next_id(list),
        MaskKind::Mosaic { block },
        start,
        start + len,
        Rect::new(0.35, 0.35, 0.3, 0.3),
    );
    // The rectangle is where the playhead is, even when the mask had to start earlier.
    m.keyframes[0].t = t.clamp(start, start + len);
    m.lane = lane::free_lane(list, (m.start, m.end), 0, None);
    m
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
        MaskKind::Solid { .. } | MaskKind::Zoom => 0.0,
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
        MaskKind::Solid { .. } | MaskKind::Zoom => 0.0,
    }
}

/// The slider's 0 to 1 for a kind's strength on a picture whose shorter side is `short`.
fn strength_slider(kind: &MaskKind, short: f64) -> f64 {
    let top = strongest(kind, short);
    let at = |v: f64, low: f64| ((v / low).max(1.0).ln() / (top / low).ln()).clamp(0.0, 1.0);
    match *kind {
        MaskKind::Mosaic { block } => at(block, FINEST_BLOCK),
        MaskKind::Blur { sigma } => at(sigma, FINEST_BLUR),
        MaskKind::Solid { .. } | MaskKind::Zoom => 0.0,
    }
}

/// The shorter side of the editor's picture, pixels (0 when it is not known yet).
fn short_side(e: &Editor) -> f64 {
    e.index
        .as_deref()
        .and_then(picture_of)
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
#[cfg(test)]
fn kind_for(code: i32, old: MaskKind) -> MaskKind {
    kind_with(code, old, &settings::MaskLast::default(), 0.0)
}

/// The kind `code` (0 mosaic, 1 blur, 2 colour) for a mask that was `old`: its own strength
/// or colour when it is that kind already, else the one that kind had last (`last`, on a
/// picture whose shorter side is `short`), else the usual one.
fn kind_with(code: i32, old: MaskKind, last: &settings::MaskLast, short: f64) -> MaskKind {
    let remembered = |p: Option<f64>, kind: MaskKind| {
        p.filter(|_| short > 0.0)
            .map(|p| strength_value(&kind, p, short))
    };
    match code {
        3 => MaskKind::Zoom,
        1 => MaskKind::Blur {
            sigma: match old {
                MaskKind::Blur { sigma } => sigma,
                _ => remembered(last.blur, MaskKind::Blur { sigma: 0.0 }).unwrap_or(12.0),
            },
        },
        2 => MaskKind::Solid {
            rgba: match old {
                MaskKind::Solid { rgba } => rgba,
                _ => last.rgba.unwrap_or([0, 0, 0, 255]),
            },
        },
        _ => MaskKind::Mosaic {
            block: match old {
                MaskKind::Mosaic { block } => block,
                _ => remembered(last.mosaic, MaskKind::Mosaic { block: 0.0 }).unwrap_or(16.0),
            },
        },
    }
}

/// The mask last set up, kept in the settings (the defaults in the tests).
fn last_mask() -> settings::MaskLast {
    if cfg!(test) {
        settings::MaskLast::default()
    } else {
        settings::Settings::load().mask_last()
    }
}

/// `last` with what `m` is now: its kind, shape, the strength of its kind (as the slider has
/// it, on a picture whose shorter side is `short`) or its colour.
fn remembered_mask(mut last: settings::MaskLast, m: &Mask, short: f64) -> settings::MaskLast {
    // A zoom is not something to start the next mask from.
    if matches!(m.kind, MaskKind::Zoom) {
        return last;
    }
    last.kind = Some(["mosaic", "blur", "solid"][kind_code(&m.kind) as usize].into());
    last.shape = Some(m.shape);
    match m.kind {
        MaskKind::Mosaic { .. } if short > 0.0 => {
            last.mosaic = Some(strength_slider(&m.kind, short))
        }
        MaskKind::Blur { .. } if short > 0.0 => last.blur = Some(strength_slider(&m.kind, short)),
        MaskKind::Solid { rgba } => last.rgba = Some(rgba),
        _ => {}
    }
    last
}

/// A new mask set up as the last one was (`last`), on a picture whose shorter side is `short`.
fn as_last(m: &mut Mask, last: &settings::MaskLast, short: f64) {
    let code = match last.kind.as_deref() {
        Some("blur") => 1,
        Some("solid") => 2,
        _ => 0,
    };
    if code != 0 || last.mosaic.is_some() {
        // A mosaic of the remembered strength is made from a blur, so the mosaic's own stays
        // out of the way.
        let start = if code == 0 {
            MaskKind::Blur { sigma: 0.0 }
        } else {
            m.kind
        };
        m.kind = kind_with(code, start, last, short);
    }
    if let Some(shape) = last.shape {
        m.shape = shape;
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
        MaskKind::Zoom => 3,
    }
}

/// `r` made as tall (in fractions of the picture) as it is wide, round its centre and inside
/// the picture: a rectangle with the picture's own proportions, which is what a zoom shows.
pub(super) fn square_rect(r: Rect) -> Rect {
    let s = r.w.max(r.h).clamp(0.1, 1.0);
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    Rect::new(
        (cx - s / 2.0).clamp(0.0, 1.0 - s),
        (cy - s / 2.0).clamp(0.0, 1.0 - s),
        s,
        s,
    )
}

/// A shape as the radius of its box's corners, a fraction of its shorter side.
fn shape_radius(shape: MaskShape) -> f64 {
    match shape {
        MaskShape::Rect => 0.0,
        MaskShape::Rounded => mask::ROUNDED_RADIUS,
        MaskShape::Ellipse => 0.5,
    }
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
        Some(chain) => mask::player_vf(&chain),
        None => String::new(),
    }
}

impl Editor {
    /// Whether a mask filter is on the player of the editor's tab.
    pub(super) fn masks_applied(&self) -> bool {
        self.masks.applied.is_some()
    }

    /// A new mask at the playhead `t` ([`new_mask`]), chosen. Returns its id.
    pub(super) fn add_mask(&mut self, t: f64) -> u64 {
        let height = self
            .index
            .as_deref()
            .and_then(picture_of)
            .map_or(720.0, |(p, _)| f64::from(p.display_size().1));
        let mut m = new_mask(self.edl.masks(), t, self.edl.duration(), height);
        // Set up as the last mask was.
        as_last(&mut m, &last_mask(), short_side(self));
        let id = m.id;
        self.edit_layers(Kind::Mask, |l| {
            l.masks.push(m);
            true
        });
        self.choose(Kind::Mask, Some(id));
        id
    }

    /// A mask made for the assistant: a mosaic (or blur) over the rectangle `r` (fractions of the
    /// picture) from `start` to `end`. Returns its id.
    pub(super) fn mcp_add_mask(&mut self, start: f64, end: f64, r: Rect, blur: bool) -> u64 {
        let height = self
            .index
            .as_deref()
            .and_then(picture_of)
            .map_or(720.0, |(p, _)| f64::from(p.display_size().1));
        let duration = self.edl.duration();
        let mut m = new_mask(self.edl.masks(), start, duration, height);
        let short = short_side(self);
        // A middling strength, as the slider's middle gives it.
        m.kind = if blur {
            MaskKind::Blur {
                sigma: strength_value(&MaskKind::Blur { sigma: 0.0 }, 0.5, short),
            }
        } else {
            MaskKind::Mosaic {
                block: strength_value(&MaskKind::Mosaic { block: 0.0 }, 0.5, short),
            }
        };
        let (start, end) = (start.clamp(0.0, duration), end.clamp(0.0, duration));
        m.start = start.min(end);
        m.end = end.max(start);
        m.keyframes = vec![MaskKey::at(m.start, r.clamped())];
        m.lane = lane::free_lane(self.edl.masks(), (m.start, m.end), 0, None);
        m.normalise();
        let id = m.id;
        self.edit_layers(Kind::Mask, |l| {
            l.masks.push(m);
            true
        });
        id
    }

    /// A new zoom at the playhead `t`: the picture magnified on its middle part for the usual
    /// length, chosen.
    pub(super) fn add_zoom(&mut self, t: f64) -> u64 {
        let mut m = new_mask(self.edl.masks(), t, self.edl.duration(), 720.0);
        m.kind = MaskKind::Zoom;
        m.shape = MaskShape::Rect;
        for k in &mut m.keyframes {
            (k.x, k.y, k.w, k.h) = (0.25, 0.25, 0.5, 0.5);
        }
        let id = m.id;
        self.edit_layers(Kind::Mask, |l| {
            l.masks.push(m);
            true
        });
        self.choose(Kind::Mask, Some(id));
        id
    }

    /// Changes the chosen mask as one undo step.
    fn change_chosen_mask(&mut self, f: impl FnOnce(&mut Mask)) {
        if let Some(id) = self.chosen(Kind::Mask) {
            self.change_mask(id, f);
        }
    }

    fn change_mask(&mut self, id: u64, f: impl FnOnce(&mut Mask)) {
        self.edit_layers(Kind::Mask, |l| {
            lane::get_mut(&mut l.masks, id).is_some_and(|m| {
                f(m);
                m.normalise();
                true
            })
        });
        self.remember_mask(id);
    }

    /// The mask's kind, shape, strength and colour are what the next new one starts with.
    fn remember_mask(&self, id: u64) {
        let Some(m) = self.edl.masks().iter().find(|m| m.id == id) else {
            return;
        };
        let short = short_side(self);
        let last = last_mask();
        let now = remembered_mask(last.clone(), m, short);
        // (Not from the tests, which share one settings file and would set each other's.)
        if now != last && !cfg!(test) {
            settings::Settings::change(|s| s.set_mask_last(now));
        }
    }

    /// The strength slider: while it is dragged (`done` false, about every 30 ms) the preview
    /// follows, and the whole drag is one undo step, ended when it is let go (`done`).
    fn set_mask_strength(&mut self, s: f64, done: bool) {
        let Some(id) = self.chosen(Kind::Mask) else {
            return;
        };
        if self.masks.live != Some(id) {
            self.end_mask_drag();
            self.edl.checkpoint();
            self.masks.live = Some(id);
        }
        let short = short_side(self);
        if let Some(m) = lane::get_mut(&mut self.edl.untracked().masks, id) {
            let v = strength_value(&m.kind, s, short);
            match &mut m.kind {
                MaskKind::Mosaic { block } => *block = v,
                MaskKind::Blur { sigma } => *sigma = v,
                MaskKind::Solid { .. } | MaskKind::Zoom => {}
            }
        }
        self.version += 1;
        self.masks.ui.touch();
        if done {
            self.end_mask_drag();
        }
    }

    /// The strength slider was let go: its step stays when it changed something.
    pub(super) fn end_mask_drag(&mut self) {
        if let Some(id) = self.masks.live.take()
            && !self.edl.drop_checkpoint_if_unchanged()
        {
            self.changed();
            self.remember_mask(id);
        }
    }
}

impl App {
    fn mask_add(&mut self) {
        let position = self.state().position;
        if let Some(e) = self.picture_editor() {
            e.add_mask(position);
        }
        self.video_edit_sync();
    }

    fn mask_add_zoom(&mut self) {
        let position = self.state().position;
        if let Some(e) = self.picture_editor() {
            e.add_zoom(position);
        }
        self.video_edit_sync();
    }

    fn mask_change(&mut self, f: impl FnOnce(&mut Mask)) {
        if let Some(e) = self.picture_editor() {
            e.change_chosen_mask(f);
        }
        self.video_edit_sync();
    }

    fn mask_set_strength(&mut self, s: f64, done: bool) {
        if let Some(e) = self.picture_editor() {
            e.set_mask_strength(s, done);
        }
        self.video_edit_sync();
    }

    fn mask_pick(&mut self) {
        let Some(e) = self.picture_editor() else {
            return;
        };
        e.masks.picking = !e.masks.picking && e.chosen(Kind::Mask).is_some();
        e.masks.ui.touch();
        self.video_edit_sync();
    }

    /// A click on the picture while the picker is on, at `(x, y)` (fractions of the picture as
    /// shown): the frame at the playhead is read from the file on a worker thread.
    fn mask_picked(&mut self, x: f64, y: f64) {
        let position = self.state().position;
        let weak = self.ui.clone();
        let Some(e) = self.picture_editor() else {
            return;
        };
        e.masks.picking = false;
        e.masks.ui.touch();
        let Some(for_mask) = e.chosen(Kind::Mask) else {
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
            if let Some(e) = self.front_editor_mut() {
                e.change_mask(id, |m| set_colour(m, rgb));
            }
            self.video_edit_sync();
            return;
        }
        let composite = self
            .front_editor_mut()
            .is_some_and(super::overlays::composite_on);
        let Some(e) = self.front_editor() else {
            if st.get_count() != 0 || st.get_picking() || st.get_has_selected() {
                clear_lanes!(&st);
                st.set_picking(false);
            }
            // An editor behind another tab gives the window everything again when it is back.
            if let Some(e) = self.slot_mut().editor.as_mut() {
                e.masks.ui.forget();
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
                .map(|i| player_filter(e.edl.masks(), i))
                .unwrap_or_default()
        };
        let applied = e.masks.applied.clone().unwrap_or_default();
        if wanted != applied {
            if let Some(t) = self.video_by_id(tab) {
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
            let t = self.video_by_id(tab)?;
            t.video_filter_refused(applied)
                .map(|why| (applied.clone(), why))
        });
        if let Some((filter, why)) = refused {
            tracing::warn!("the player refused the masks' filter: {why}");
            if let Some(e) = self.front_editor_mut() {
                e.masks.refused = Some(filter);
            }
            self.say(super::Note::MasksNotShown);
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
        if applied && let Some(t) = self.video_by_id(tab) {
            t.set_video_filter("");
        }
        if let Some(e) = self.slot_mut().editor.as_mut() {
            e.masks.applied = None;
        }
        let ui = self.ui();
        let st = ui.global::<MaskState>();
        clear_lanes!(&st);
        st.set_picking(false);
    }
}

/// Hands the window the masks: the bars when they changed, the boxes at the playhead when they
/// moved.
fn push_window(e: &mut Editor, ui: &AppWindow, position: f64) {
    let st = ui.global::<MaskState>();
    let short = short_side(e);
    let aspect = lanes::aspect_of(e);
    let mirrored = e
        .index
        .as_ref()
        .is_some_and(|i| i.main_video().is_some_and(|v| i.streams[v].mirrored));
    let selected = e.chosen(Kind::Mask);
    let list = e.edl.masks();
    // The chosen one last, so its box (and its handles) is over the others where they overlap.
    let mut boxes: Vec<_> = list
        .iter()
        .filter(|k| k.active_at(position))
        .map(|k| {
            let chosen = Some(k.id) == selected;
            lanes::picture_box(k.id, k.rect_at(position), chosen, shape_radius(k.shape))
        })
        .collect();
    boxes.sort_by_key(|b| b.selected);
    let m = &mut e.masks;
    m.ui.boxes(boxes, st.get_boxes(), |model| st.set_boxes(model));
    if !m.ui.bars_new() {
        return;
    }
    let bars: Vec<_> = list
        .iter()
        .map(|k| {
            let mut bar = lanes::bar(k, selected, k.keyframes.iter().map(|f| f.t), m.ui.key());
            bar.kind = if matches!(k.kind, MaskKind::Zoom) {
                3
            } else {
                0
            };
            bar
        })
        .collect();
    if let Some(model) = lanes::fill_rows(&st.get_bars(), bars) {
        st.set_bars(model);
    }
    st.set_count(list.len() as i32);
    st.set_lanes(lane::lane_count(list) as i32);
    st.set_aspect(aspect as f32);
    st.set_picking(m.picking);
    let chosen = selected.and_then(|id| lane::get(list, id));
    st.set_has_selected(chosen.is_some());
    st.set_mirrored(mirrored);
    if let Some(k) = chosen {
        st.set_kind(kind_code(&k.kind));
        st.set_shape(SHAPES.iter().position(|s| *s == k.shape).unwrap_or(0) as i32);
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
    on!(app, st.on_add, |a| a.mask_add());
    on!(app, st.on_add_zoom, |a| a.mask_add_zoom());
    on!(app, st.on_set_kind, |a, k| {
        let last = last_mask();
        let short = a.front_editor().map_or(0.0, short_side);
        a.mask_change(move |m| {
            m.kind = kind_with(k, m.kind, &last, short);
            // A zoom shows a part with the picture's proportions.
            if matches!(m.kind, MaskKind::Zoom) {
                m.shape = MaskShape::Rect;
                for key in &mut m.keyframes {
                    let r = square_rect(key.rect());
                    (key.x, key.y, key.w, key.h) = (r.x, r.y, r.w, r.h);
                }
            }
        })
    });
    on!(app, st.on_set_shape, |a, k| a.mask_change(move |m| {
        m.shape = SHAPES.get(k.max(0) as usize).copied().unwrap_or_default();
    }));
    on!(app, st.on_set_strength, |a, v, done| a
        .mask_set_strength(f64::from(v), done));
    on!(app, st.on_set_opacity, |a, v| a.mask_change(move |m| {
        if let MaskKind::Solid { rgba } = &mut m.kind {
            rgba[3] = (f64::from(v).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }));
    on!(app, st.on_set_hex, |a, text| {
        if let Some(rgb) = parse_colour(&text) {
            a.mask_change(move |m| set_colour(m, rgb));
        } else {
            // Not a colour: the field shows the mask's own again.
            if let Some(e) = a.front_editor_mut() {
                e.masks.ui.touch();
            }
            a.video_edit_sync();
        }
    });
    on!(app, st.on_pick, |a| a.mask_pick());
    on!(app, st.on_picked, |a, x, y| a
        .mask_picked(f64::from(x), f64::from(y)));
}

#[cfg(test)]
mod tests {
    use super::super::lanes::Op;
    use super::super::testing::{editor, remembering, video_index};
    use super::*;
    use vuna_videoedit::mask::Picture;

    /// One mask from 2 to 7 s on a minute of 720p.
    fn masks() -> Vec<Mask> {
        vec![new_mask(&[], 2.0, 60.0, 720.0)]
    }

    /// An editor on a minute of 720p video, read.
    fn ready() -> Editor {
        let mut e = editor();
        e.index = Some(Arc::new(video_index()));
        e
    }

    fn lane_of(e: &Editor, id: u64) -> u32 {
        lane::get(e.edl.masks(), id).unwrap().lane
    }

    #[test]
    fn a_zoom_keeps_the_pictures_proportions_when_dragged() {
        let mut e = ready();
        let id = e.add_zoom(10.0);
        let m = lane::get(e.edl.masks(), id).unwrap();
        assert_eq!(m.kind, MaskKind::Zoom);
        assert_eq!(kind_code(&m.kind), 3);
        assert_eq!(m.rect_at(10.0), Rect::new(0.25, 0.25, 0.5, 0.5));
        // Dragged to a wide box: made as tall as wide, round its centre.
        let at = e.at(10.0);
        e.edit_layers(Kind::Mask, |l| {
            lanes::apply(
                Kind::Mask,
                l,
                id,
                Op::Moved(Rect::new(0.1, 0.4, 0.6, 0.2)),
                at,
            )
        });
        let r = lane::get(e.edl.masks(), id).unwrap().rect_at(10.0);
        assert!(
            (r.w - r.h).abs() < 1e-9 && (r.w - 0.6).abs() < 1e-9,
            "{r:?}"
        );
        assert!((r.x + r.w / 2.0 - 0.4).abs() < 1e-9 && (r.y + r.h / 2.0 - 0.5).abs() < 1e-9);
        // Chosen as a kind for an ordinary mask, it takes the proportions too.
        let other = e.add_mask(20.0);
        e.change_mask(other, |m| {
            m.kind = kind_with(3, m.kind, &settings::MaskLast::default(), 0.0);
            for key in &mut m.keyframes {
                let r = square_rect(Rect::new(0.1, 0.1, 0.4, 0.2));
                (key.x, key.y, key.w, key.h) = (r.x, r.y, r.w, r.h);
            }
        });
        assert_eq!(
            lane::get(e.edl.masks(), other).unwrap().kind,
            MaskKind::Zoom
        );
        // A zoom is not what the next mask starts as.
        let last = remembered_mask(
            settings::MaskLast::default(),
            lane::get(e.edl.masks(), id).unwrap(),
            720.0,
        );
        assert_eq!(last, settings::MaskLast::default());
        // The player's filter draws it.
        let filter = player_filter(e.edl.masks(), e.index.as_ref().unwrap());
        assert!(
            filter.contains("overlay") && filter.contains("scale"),
            "{filter}"
        );
    }

    #[test]
    fn a_box_dragged_live_is_one_undo_step_and_undo_waits_for_the_drag() {
        let mut e = ready();
        let id = e.add_mask(10.0);
        let steps = e.edl.undo_steps();
        // What the window's live callbacks do, tick after tick.
        let at = e.at(10.0);
        e.edl.checkpoint();
        e.masks.live = Some(id);
        for x in [0.4, 0.45, 0.5] {
            lanes::apply(
                Kind::Mask,
                e.edl.untracked(),
                id,
                Op::Moved(Rect::new(x, 0.3, 0.2, 0.2)),
                at,
            );
        }
        assert!(e.dragging(), "Undo waits while the box is dragged");
        assert_eq!(e.edl.undo_steps(), steps + 1);
        e.end_mask_drag();
        assert!(!e.dragging());
        assert_eq!(e.edl.undo_steps(), steps + 1, "one step for the whole drag");
        let r = lane::get(e.edl.masks(), id).unwrap().rect_at(10.0);
        assert!((r.x - 0.5).abs() < 1e-9);
        assert!(e.undo_step());
        assert!((lane::get(e.edl.masks(), id).unwrap().rect_at(10.0).x - 0.35).abs() < 1e-9);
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

    /// Every position of the slider (in steps of 2%) makes another mosaic and another blur: the
    /// values only grow, and the preview's filter of each is different from the one before.
    #[test]
    fn every_step_of_the_strength_slider_changes_the_picture() {
        let pic = Picture::new(1920, 1080);
        for kind in [
            MaskKind::Mosaic { block: 0.0 },
            MaskKind::Blur { sigma: 0.0 },
        ] {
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
        let mut e = ready();
        let id = e.add_mask(2.0);
        let steps = e.edl.undo_steps();
        for s in [0.2, 0.4, 0.6] {
            e.set_mask_strength(s, false);
        }
        e.set_mask_strength(0.7, true);
        let after = e.edl.masks()[0].kind;
        assert_eq!(e.edl.undo_steps(), steps + 1, "one step for the drag");
        // The next drag is a step of its own.
        e.set_mask_strength(0.1, true);
        assert_eq!(e.edl.undo_steps(), steps + 2);
        assert!(e.undo_step());
        assert_eq!(e.edl.masks()[0].kind, after);
        assert!(e.undo_step());
        assert_eq!(e.edl.masks()[0].kind, MaskKind::Mosaic { block: 24.0 });
        assert_eq!(e.chosen(Kind::Mask), Some(id));
    }

    #[test]
    fn a_new_mask_starts_at_the_playhead_and_is_chosen() {
        let mut e = ready();
        let id = e.add_mask(2.0);
        assert_eq!(e.chosen(Kind::Mask), Some(id));
        let m = &e.edl.masks()[0];
        assert_eq!((m.start, m.end), (2.0, 7.0));
        // Near the end it starts earlier but its rectangle is at the playhead.
        let m = new_mask(&[], 58.0, 60.0, 1080.0);
        assert_eq!((m.start, m.end), (55.0, 60.0));
        assert_eq!(m.keyframes[0].t, 58.0);
        assert_eq!(m.kind, MaskKind::Mosaic { block: 36.0 });
    }

    #[test]
    fn every_step_of_a_strength_drag_gives_the_player_a_new_filter() {
        let mut e = ready();
        e.add_mask(1.0);
        let index = e.index.clone().unwrap();
        let mut sent: Vec<String> = Vec::new();
        for s in [0.1, 0.2, 0.35, 0.5, 0.7] {
            e.set_mask_strength(s, false);
            sent.push(player_filter(e.edl.masks(), &index));
        }
        assert!(sent.windows(2).all(|w| w[0] != w[1]), "{sent:?}");
        // Let go: one undo step for the whole drag.
        let steps = e.edl.undo_steps();
        e.set_mask_strength(0.7, true);
        assert_eq!(e.edl.undo_steps(), steps);
    }

    #[test]
    fn the_strength_is_a_percent_both_ways_and_rises_with_it() {
        // From 2 px blocks to a quarter of the shorter side, a blur from half a pixel to a
        // twelfth of it.
        let mosaic = |s| strength_value(&MaskKind::Mosaic { block: 0.0 }, s, 1080.0);
        assert_eq!((mosaic(0.0), mosaic(1.0)), (2.0, 270.0));
        let blur = |s| strength_value(&MaskKind::Blur { sigma: 0.0 }, s, 1080.0);
        assert_eq!((blur(0.0), blur(1.0)), (0.5, 90.0));
        for kind in [
            MaskKind::Mosaic { block: 0.0 },
            MaskKind::Blur { sigma: 0.0 },
        ] {
            let short = 1080.0;
            let mut last = 0.0;
            for p in 0..=100 {
                let v = strength_value(&kind, f64::from(p) / 100.0, short);
                assert!(v >= last, "{kind:?} at {p}");
                last = v;
                let k = match kind {
                    MaskKind::Mosaic { .. } => MaskKind::Mosaic { block: v },
                    _ => MaskKind::Blur { sigma: v },
                };
                // What the field shows comes back as the percent typed (a mosaic's block is
                // rounded to a tenth of a pixel: within one).
                let back = (strength_slider(&k, short) * 100.0).round();
                assert!((back - f64::from(p)).abs() <= 1.0, "{kind:?} {p} -> {back}");
            }
        }
    }

    #[test]
    fn a_new_mask_starts_as_the_last_one_was_set_up() {
        let short = 720.0;
        let mut m = new_mask(&[], 1.0, 10.0, 720.0);
        let plain = m.clone();
        // Nothing remembered: the usual mosaic.
        as_last(&mut m, &settings::MaskLast::default(), short);
        assert_eq!(m, plain);
        // A blur, rounded, at 40%: the next one is that, also on a picture of another size.
        let mut was = plain.clone();
        was.kind = MaskKind::Blur {
            sigma: strength_value(&MaskKind::Blur { sigma: 0.0 }, 0.4, short),
        };
        was.shape = MaskShape::Rounded;
        let last = remembered_mask(settings::MaskLast::default(), &was, short);
        let mut next = new_mask(&[], 1.0, 10.0, 1080.0);
        as_last(&mut next, &last, 1080.0);
        assert_eq!(next.shape, MaskShape::Rounded);
        assert!(matches!(next.kind, MaskKind::Blur { .. }));
        assert!((strength_slider(&next.kind, 1080.0) - 0.4).abs() < 0.01);
        // Each kind keeps its own: back to a mosaic, its strength from before (none: the usual).
        assert_eq!(
            kind_with(0, next.kind, &last, 1080.0),
            MaskKind::Mosaic { block: 16.0 }
        );
        let colour = remembered_mask(
            last.clone(),
            &Mask {
                kind: MaskKind::Solid {
                    rgba: [9, 8, 7, 128],
                },
                ..was
            },
            short,
        );
        assert_eq!(
            kind_with(2, next.kind, &colour, short),
            MaskKind::Solid {
                rgba: [9, 8, 7, 128]
            }
        );
        // The blur's strength is still the one remembered.
        assert_eq!(colour.blur, last.blur);
    }

    #[test]
    fn new_masks_take_the_lowest_lane_free_over_their_time() {
        let mut e = ready();
        let a = e.add_mask(2.0); // 2 to 7
        let b = e.add_mask(4.0); // 4 to 9: over a
        let c = e.add_mask(5.0); // 5 to 10: over both
        let d = e.add_mask(20.0); // alone
        assert_eq!([a, b, c, d].map(|id| lane_of(&e, id)), [0, 1, 2, 0]);
        assert_eq!(lane::lane_count(e.edl.masks()), 3);
        // Drawn lane by lane from the lowest.
        let order: Vec<u64> = e.edl.masks().iter().map(|k| k.id).collect();
        assert_eq!(order, vec![a, d, b, c]);
    }

    #[test]
    fn a_mask_moved_onto_a_busy_lane_goes_up_to_a_free_one() {
        let mut e = ready();
        let a = e.add_mask(2.0); // lane 0
        let b = e.add_mask(30.0); // lane 0, later
        let op = |e: &mut Editor, op: Op| {
            let at = e.at(0.0);
            e.edit_layers(Kind::Mask, |l| {
                super::super::lanes::apply(Kind::Mask, l, b, op, at)
            })
        };
        // Moved in time over a, on the same lane: it goes up.
        assert!(op(&mut e, Op::MoveTime(-27.0, -1)));
        assert_eq!((lane_of(&e, a), lane_of(&e, b)), (0, 1));
        // Dragged down onto a's lane: still over a, so it stays up.
        assert!(!op(&mut e, Op::MoveTime(0.0, 0)));
        assert_eq!(lane_of(&e, b), 1);
        // Moved clear of a and down: lane 0 is free there.
        assert!(op(&mut e, Op::MoveTime(20.0, 0)));
        assert_eq!(lane_of(&e, b), 0);
        // Dragged to a new lane above the others: it is there, alone.
        assert!(op(&mut e, Op::MoveTime(0.0, 3)));
        assert_eq!((lane_of(&e, b), lane::lane_count(e.edl.masks())), (3, 4));
        // Undo puts the lane back with the rest.
        assert!(e.undo_step());
        assert_eq!(lane_of(&e, b), 0);
    }

    #[test]
    fn overlapping_masks_on_different_lanes_are_all_drawn() {
        let mut e = ready();
        e.add_mask(2.0);
        e.add_mask(3.0);
        assert_eq!(lane::lane_count(e.edl.masks()), 2);
        let pic = Picture::coded(&video_index().streams[0]);
        // The preview's chain and the export's for the time they share both draw the two.
        // Each mask drawn takes its own copy of the frames, `[ms0]` and `[ms1]`.
        let both = |chain: String| chain.contains("[ms0]") && chain.contains("[ms1]");
        let list = e.edl.masks();
        assert!(both(mask::filter_chain(list, &pic, 0.0, None).unwrap()));
        assert!(both(
            mask::filter_chain(list, &pic, 0.0, Some((3.0, 7.0))).unwrap()
        ));
    }

    /// Regression: after a colour was chosen, switching to mosaic or blur showed only a dark
    /// box. The kind really changes, and the player's filter is made again for each.
    #[test]
    fn switching_the_kind_after_a_colour_changes_what_the_player_draws() {
        let index = video_index();
        let mut e = ready();
        e.add_mask(2.0);
        let kind =
            |e: &mut Editor, code: i32| e.change_chosen_mask(|k| k.kind = kind_for(code, k.kind));
        kind(&mut e, 2);
        e.change_chosen_mask(|k| set_colour(k, [200, 30, 40]));
        let solid = player_filter(e.edl.masks(), &index);
        assert!(
            solid.contains("0xC81E28") || solid.to_ascii_lowercase().contains("c81e28"),
            "{solid}"
        );
        kind(&mut e, 0);
        assert!(matches!(e.edl.masks()[0].kind, MaskKind::Mosaic { .. }));
        let mosaic = player_filter(e.edl.masks(), &index);
        kind(&mut e, 1);
        assert!(matches!(e.edl.masks()[0].kind, MaskKind::Blur { .. }));
        let blur = player_filter(e.edl.masks(), &index);
        assert!(solid != mosaic && mosaic != blur && solid != blur);
        assert!(
            !mosaic.to_ascii_lowercase().contains("c81e28"),
            "no colour left: {mosaic}"
        );
        // Back to a colour: the one chosen before is gone with the kind, black again.
        kind(&mut e, 2);
        assert_eq!(
            e.edl.masks()[0].kind,
            MaskKind::Solid {
                rgba: [0, 0, 0, 255]
            }
        );
    }

    #[test]
    fn deleting_the_chosen_mask() {
        let mut e = ready();
        e.add_mask(2.0);
        assert!(e.delete_chosen(Kind::Mask));
        assert!(e.edl.masks().is_empty());
        assert!(!e.delete_chosen(Kind::Mask));
        assert!(e.undo_step());
        assert_eq!(e.edl.masks().len(), 1);
    }

    #[test]
    fn the_player_gets_the_exports_filters_timed_in_playback_time() {
        let mut index = video_index();
        index.streams[0].rotation = Some(-90.0);
        assert_eq!(player_filter(&[], &index), "");
        let m = masks();
        let chain = mask::filter_chain(&m, &Picture::coded(&index.streams[0]), 0.0, None).unwrap();
        assert_eq!(player_filter(&m, &index), mask::player_vf(&chain));
        // Shown upright: 720 wide, 1280 high.
        let (_, aspect) = picture_of(&index).unwrap();
        assert!((aspect - 720.0 / 1280.0).abs() < 1e-9);
        // A transport stream starts at 1.4 s, but mpv's filter time is the playback time: the
        // chain is the same whatever the file's start (shifting it would draw the masks late).
        index.streams[0].time_base = vuna_videoedit::TimeBase::new(1, 90000);
        let from_zero = player_filter(&m, &index);
        index.start_secs = 1.4;
        assert_eq!(player_filter(&m, &index), from_zero);
    }

    /// The same in mpv itself, on a real transport stream (skipped without ffmpeg and mpv): a
    /// black mask over the whole picture from 2 to 3 s covers the frame at 2.5 s and not the one
    /// at 1 s.
    // Heavy (ffmpeg and mpv): `cargo test -p vuna-app -- --ignored` runs it (section 13 of
    // docs/research/video-edit-2026-10.md).
    #[test]
    #[ignore = "end to end with ffmpeg and mpv; cargo test -- --ignored"]
    fn mpv_draws_a_transport_streams_masks_at_their_time() {
        use std::process::Command;
        use vuna_videoedit::{Backend, Ffmpeg};
        let Ok(ff) = Ffmpeg::locate(None) else {
            vuna_core::tools_missing("no ffmpeg");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        // mpv with a config folder of its own, which it makes even with `--no-config`.
        let mpv = || {
            let mut c = Command::new("mpv");
            c.env("MPV_HOME", dir.path());
            c
        };
        if !ff.caps.libx264 || mpv().arg("--version").output().is_err() {
            vuna_core::tools_missing("no libx264 or no mpv");
            return;
        }
        let src = dir.path().join("clip.ts");
        let made = Command::new(&ff.ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=s=320x180:r=25:d=5")
            .args([
                "-c:v", "libx264", "-g", "25", "-pix_fmt", "yuv420p", "-f", "mpegts",
            ])
            .arg(&src)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let index = ff.probe(&src, &CancelFlag::new()).unwrap();
        assert!(
            index.start_secs > 0.5,
            "a TS starts late: {}",
            index.start_secs
        );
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
            let run = mpv()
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
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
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
        assert!(
            inside < 20.0,
            "masked at 2.5 s: {inside} (plain {plain_inside})"
        );
        assert!(
            (before - plain_before).abs() < 4.0,
            "not masked at 1 s: {before} vs {plain_before}"
        );
    }

    #[test]
    fn masks_alone_are_an_edit_that_is_remembered_and_found_again() {
        use vuna_videoedit::sidecar;
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        e.add_mask(3.0);
        e.add_mask(4.0);
        e.store.unwrap().flush();
        let sc = sidecar::read(&video)
            .unwrap()
            .expect("kept with no cut at all");
        // The next editor reads them back, on their lanes.
        let back = sc.edit_list().unwrap();
        assert_eq!(back.masks(), e.edl.masks());
        let lanes: Vec<u32> = back.masks().iter().map(|m| m.lane).collect();
        assert_eq!(lanes, vec![0, 1]);
        // A cut later keeps them; taking the masks away again forgets the edit.
        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        e.store.unwrap().flush();
        assert_eq!(
            sidecar::read(&video)
                .unwrap()
                .unwrap()
                .edit_list()
                .unwrap()
                .masks()
                .len(),
            2
        );
        while e.undo_step() {}
        e.store.unwrap().flush();
        assert!(sidecar::read(&video).unwrap().is_none());
    }
}
