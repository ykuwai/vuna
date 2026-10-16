//! Masks over parts of the picture: a mosaic, a blur or a solid colour over a rectangle, a
//! rounded rectangle or an ellipse, for a time range, moving with keyframes.
//!
//! **Coordinates.** A mask's keyframes are in *display* coordinates normalised to 0..1: the
//! picture as the viewer shows it (a phone video turned by its display matrix is upright). The
//! filters run on frames that may still be in the coded orientation (smart pieces and the
//! player decode with the rotation left to the renderer), so [`Picture`] says how the frames a
//! filter sees relate to the display, and every rectangle is turned by [`Picture::to_frame`].
//!
//! **Time.** Keyframe times, `start` and `end` are media seconds of the source (as the edit list).
//! Between two keyframes the rectangle moves linearly; before the first it is the first, after the
//! last it is the last ([`Mask::rect_at`]). A mask covers the frames shown in `[start, end)`.
//!
//! **Filters.** [`filter_chain`] turns masks into one ffmpeg filter chain (one input, one output)
//! used three ways: on the re-encoded pieces of an export, on the whole video of an exact export,
//! and on mpv's `lavfi` video filter for the live preview, whose `t` is the player's position, the
//! same media seconds. Per mask: the box that holds every keyframe's rectangle is cropped, the
//! effect is made on it (mosaic: scaled down with area averaging and up again with nearest
//! neighbour, so the blocks line up with the box's corner; blur: `gblur`; solid: `drawbox`), and
//! put back with `overlay` enabled only inside the time range. A mask that never moves and is a
//! plain rectangle is just that; any other gets an alpha made by `geq` on a small copy of the box
//! (a few hundred pixels across), grown by one of its pixels so the edge never leaves the asked
//! rectangle uncovered, scaled up smoothly (a soft edge of a few pixels) and merged before the
//! overlay. A still solid rectangle is a single `drawbox`.
//!
//! **In the edit file.** Masks live in the sidecar under their own key, [`KEY`]:
//! `{"version": 1, "items": [...]}`. Items this build cannot read (a newer kind of mask) and
//! fields it does not know are kept when the list is written again.

use crate::index::StreamInfo;
use crate::sidecar::Sidecar;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt::Write as _;

/// The sidecar's key for the masks.
pub const KEY: &str = "masks";
/// The version of the masks block this build writes.
pub const VERSION: u32 = 1;
/// The smallest side of a mask, as a fraction of the picture.
pub const MIN_SIDE: f64 = 0.01;
/// The mask's alpha is drawn on a copy of its box at most this many pixels across.
const ALPHA_SIZE: f64 = 192.0;
/// The corner radius of a rounded rectangle, as a fraction of its shorter side.
const ROUNDING: f64 = 0.25;
/// A frame's time comes rounded from its ticks: a mask covers the frames whose time is at or
/// after `start - MASK_SLACK` and before `end - MASK_SLACK`. The filters ([`filter_chain`]) and
/// the planner (which frames it may copy untouched, `plan/masks.rs`) use this one value.
pub const MASK_SLACK: f64 = 0.0005;
/// The key under which a stand-in for an item this build cannot read keeps that item.
const STAND_IN_KEY: &str = "vuna_unreadable_item";

/// What covers the region.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum MaskKind {
    /// Blocks of about `block` pixels of the source picture.
    Mosaic { block: f64 },
    /// A Gaussian blur of `sigma` pixels.
    Blur { sigma: f64 },
    /// A colour; its alpha is the opacity.
    Solid { rgba: [u8; 4] },
}

impl MaskKind {
    /// The kind's strength, 0 for a solid colour.
    pub fn strength(&self) -> f64 {
        match *self {
            MaskKind::Mosaic { block } => block,
            MaskKind::Blur { sigma } => sigma,
            MaskKind::Solid { .. } => 0.0,
        }
    }
}

/// The outline of the region.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MaskShape {
    Rounded,
    Ellipse,
    /// Also what a shape this build does not know reads as.
    #[default]
    #[serde(other)]
    Rect,
}

/// A rectangle normalised to the picture: `x`, `y` the top left corner, 0..1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    /// Inside the picture, no side under [`MIN_SIDE`].
    pub fn clamped(self) -> Rect {
        let fix = |v: f64, d: f64| if v.is_finite() { v } else { d };
        let w = fix(self.w, 0.2).clamp(MIN_SIDE, 1.0);
        let h = fix(self.h, 0.2).clamp(MIN_SIDE, 1.0);
        Rect {
            x: fix(self.x, 0.0).clamp(0.0, 1.0 - w),
            y: fix(self.y, 0.0).clamp(0.0, 1.0 - h),
            w,
            h,
        }
    }

    pub(crate) fn lerp(a: Rect, b: Rect, f: f64) -> Rect {
        let l = |p: f64, q: f64| p + (q - p) * f;
        Rect {
            x: l(a.x, b.x),
            y: l(a.y, b.y),
            w: l(a.w, b.w),
            h: l(a.h, b.h),
        }
    }

    /// The smallest rectangle holding both.
    fn union(self, o: Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect {
            x,
            y,
            w: (self.x + self.w).max(o.x + o.w) - x,
            h: (self.y + self.h).max(o.y + o.h) - y,
        }
    }
}

/// Where the mask is at time `t` (media seconds).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskKey {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl MaskKey {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.w, self.h)
    }

    pub fn at(t: f64, r: Rect) -> MaskKey {
        MaskKey {
            t,
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        }
    }
}

/// One mask.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub id: u64,
    pub kind: MaskKind,
    #[serde(default)]
    pub shape: MaskShape,
    /// Media seconds, `start < end`.
    pub start: f64,
    pub end: f64,
    /// Sorted by time, at least one.
    pub keyframes: Vec<MaskKey>,
    /// A soft edge of this many source pixels (0: as sharp as the alpha allows).
    #[serde(default)]
    pub feather: f64,
    /// Fields written by a newer vuna, kept as they are.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Mask {
    /// A still mask over `rect` from `start` to `end`.
    pub fn new(id: u64, kind: MaskKind, start: f64, end: f64, rect: Rect) -> Mask {
        Mask {
            id,
            kind,
            shape: MaskShape::Rect,
            start,
            end,
            keyframes: vec![MaskKey::at(start, rect.clamped())],
            feather: 0.0,
            extra: Map::new(),
        }
    }

    /// Usable: a time range and at least one keyframe, all numbers finite.
    pub fn is_valid(&self) -> bool {
        self.start.is_finite()
            && self.end.is_finite()
            && self.end > self.start
            && !self.keyframes.is_empty()
            && self.keyframes.iter().all(|k| {
                [k.t, k.x, k.y, k.w, k.h].iter().all(|v| v.is_finite()) && k.w > 0.0 && k.h > 0.0
            })
    }

    /// Shown at `t`: `start <= t < end`.
    pub fn active_at(&self, t: f64) -> bool {
        t >= self.start && t < self.end
    }

    /// Whether the mask moves or changes size at all.
    pub fn moves(&self) -> bool {
        keys_move(&self.keyframes)
    }

    /// The rectangle at `t`: the first keyframe's before it, the last one's after it, a straight
    /// line between two.
    pub fn rect_at(&self, t: f64) -> Rect {
        keyed_rect(&self.keyframes, t)
    }

    /// The box every keyframe's rectangle fits in (a moving mask never leaves it).
    pub fn bounds(&self) -> Rect {
        keys_bounds(&self.keyframes)
    }

    /// Puts the mask at `rect` at time `t`: the keyframe within `tolerance` seconds of `t` is
    /// changed, otherwise one is added there (a still mask dragged at another moment starts to
    /// move). Returns the keyframe's index.
    pub fn set_key(&mut self, t: f64, rect: Rect, tolerance: f64) -> usize {
        set_key(&mut self.keyframes, t, rect, tolerance)
    }

    /// Adds a keyframe at `t` (also to a still mask, which then starts to move).
    pub fn insert_key(&mut self, t: f64, rect: Rect) -> usize {
        insert_key(&mut self.keyframes, t, rect)
    }

    /// Removes keyframe `i`, never the last one left.
    pub fn remove_key(&mut self, i: usize) -> bool {
        remove_key(&mut self.keyframes, i)
    }

    /// Moves the mask in time by `dt`, keyframes and all, kept inside `0..duration`.
    pub fn shift(&mut self, dt: f64, duration: f64) {
        let len = self.end - self.start;
        let start = (self.start + dt).clamp(0.0, (duration - len).max(0.0));
        let dt = start - self.start;
        self.start = start;
        self.end = start + len;
        for k in &mut self.keyframes {
            k.t += dt;
        }
    }

    /// Sets the time range (ends swapped when needed, at least `min_len` long, inside
    /// `0..duration`). Keyframes stay where they are.
    pub fn set_span(&mut self, start: f64, end: f64, min_len: f64, duration: f64) {
        let (a, b) = (start.min(end).max(0.0), start.max(end).min(duration));
        let b = b.max((a + min_len).min(duration));
        let a = a.min((b - min_len).max(0.0));
        self.start = a;
        self.end = b;
    }

    /// Keyframes sorted, rectangles inside the picture.
    pub fn normalise(&mut self) {
        normalise_keys(&mut self.keyframes);
    }
}

// ---- keyframes, shared with the videos placed over the picture (`overlay.rs`) ----

/// The rectangle at `t` along `keys` (sorted by time): the first keyframe's before it, the last
/// one's after it, a straight line between two. The whole picture when there is none.
pub fn keyed_rect(keys: &[MaskKey], t: f64) -> Rect {
    let Some(first) = keys.first() else {
        return Rect::new(0.0, 0.0, 1.0, 1.0);
    };
    if t <= first.t || keys.len() == 1 {
        return first.rect().clamped();
    }
    let i = keys.partition_point(|key| key.t <= t);
    if i >= keys.len() {
        return keys[keys.len() - 1].rect().clamped();
    }
    let (a, b) = (&keys[i - 1], &keys[i]);
    let span = b.t - a.t;
    let f = if span > 0.0 { (t - a.t) / span } else { 1.0 };
    Rect::lerp(a.rect(), b.rect(), f.clamp(0.0, 1.0)).clamped()
}

/// Whether the rectangle changes along `keys`.
pub fn keys_move(keys: &[MaskKey]) -> bool {
    keys.windows(2)
        .any(|w| w[0].rect().clamped() != w[1].rect().clamped())
}

/// The box every keyframe's rectangle fits in.
pub fn keys_bounds(keys: &[MaskKey]) -> Rect {
    keys.iter()
        .map(|k| k.rect().clamped())
        .reduce(Rect::union)
        .unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0))
}

/// Puts `rect` at time `t`: the keyframe within `tolerance` seconds of `t` is changed, otherwise
/// one is added there. Returns the keyframe's index.
pub fn set_key(keys: &mut Vec<MaskKey>, t: f64, rect: Rect, tolerance: f64) -> usize {
    let rect = rect.clamped();
    if keys.is_empty() {
        *keys = vec![MaskKey::at(t, rect)];
        return 0;
    }
    if let Some(i) = keys.iter().position(|k| (k.t - t).abs() <= tolerance) {
        let kt = keys[i].t;
        keys[i] = MaskKey::at(kt, rect);
        return i;
    }
    insert_key(keys, t, rect)
}

/// Adds a keyframe at `t` (one at the same moment is replaced).
pub fn insert_key(keys: &mut Vec<MaskKey>, t: f64, rect: Rect) -> usize {
    let i = keys.partition_point(|k| k.t < t);
    if keys.get(i).is_some_and(|k| (k.t - t).abs() < 1e-6) {
        keys[i] = MaskKey::at(t, rect.clamped());
    } else {
        keys.insert(i, MaskKey::at(t, rect.clamped()));
    }
    i
}

/// Removes keyframe `i`, never the last one left.
pub fn remove_key(keys: &mut Vec<MaskKey>, i: usize) -> bool {
    if keys.len() <= 1 || i >= keys.len() {
        return false;
    }
    keys.remove(i);
    true
}

/// Keyframes sorted by time, rectangles inside the picture.
pub fn normalise_keys(keys: &mut [MaskKey]) {
    keys.sort_by(|a, b| a.t.total_cmp(&b.t));
    for k in keys.iter_mut() {
        *k = MaskKey::at(k.t, k.rect().clamped());
    }
}

// ---- the edit file ----

/// The masks remembered in `sc`, sorted by start.
///
/// An item this build cannot read (a kind of mask from a newer vuna) but whose time range and
/// keyframes it can is given as a **stand-in**: an opaque black rectangle over the same place
/// and time, so that a privacy mask is never left out of an export by an older build. The
/// stand-in carries the item itself; [`write`] puts the item back as it was unless the stand-in
/// was changed (then the changed mask is written). Items that cannot be placed at all are kept by
/// [`write`] and counted by [`undrawable`].
pub fn read(sc: &Sidecar) -> Vec<Mask> {
    let Some(items) = items(sc) else {
        return Vec::new();
    };
    let mut out: Vec<Mask> = items
        .iter()
        .filter_map(|v| match serde_json::from_value::<Mask>(v.clone()) {
            Ok(m) if m.is_valid() => Some(m),
            _ => stand_in(v),
        })
        .map(|mut m| {
            m.normalise();
            m
        })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

fn items(sc: &Sidecar) -> Option<&Vec<Value>> {
    sc.extra
        .get(KEY)
        .and_then(|b| b.get("items"))
        .and_then(Value::as_array)
}

/// The place and time of an item, whatever its kind.
#[derive(Deserialize)]
struct Placement {
    #[serde(default)]
    id: u64,
    start: f64,
    end: f64,
    keyframes: Vec<MaskKey>,
}

/// An opaque black rectangle over the place and time of `item`, an item this build cannot
/// read as a mask, carrying the item. `None` when its place and time cannot be read either.
fn stand_in(item: &Value) -> Option<Mask> {
    let p: Placement = serde_json::from_value(item.clone()).ok()?;
    let mut m = Mask::new(
        p.id,
        MaskKind::Solid {
            rgba: [0, 0, 0, 255],
        },
        p.start,
        p.end,
        Rect::new(0.0, 0.0, 1.0, 1.0),
    );
    m.keyframes = p.keyframes;
    m.extra.insert(STAND_IN_KEY.into(), item.clone());
    if !m.is_valid() {
        return None;
    }
    m.normalise();
    Some(m)
}

/// Whether `m` is a stand-in made by [`read`] for an item this build cannot read.
pub fn is_stand_in(m: &Mask) -> bool {
    m.extra.contains_key(STAND_IN_KEY)
}

/// How many items of the masks block in `sc` cannot be drawn by this build at all (neither
/// read nor placed for a stand-in, see [`read`]) although they may cover something. An export
/// with such items would leave their regions as they are: the editor should refuse it or say so.
pub fn undrawable(sc: &Sidecar) -> usize {
    let Some(items) = items(sc) else { return 0 };
    items
        .iter()
        .filter(|v| {
            let readable = serde_json::from_value::<Mask>((*v).clone())
                .ok()
                .is_some_and(|m| m.is_valid());
            if readable || stand_in(v).is_some() {
                return false;
            }
            // An item whose time range is empty covers nothing.
            let span = |k: &str| v.get(k).and_then(Value::as_f64);
            !matches!((span("start"), span("end")), (Some(a), Some(b)) if a.is_finite() && b.is_finite() && b <= a)
        })
        .count()
}

/// Writes `masks` into `sc`, keeping the items it holds that this build cannot place and the
/// block's other fields. A stand-in ([`read`]) that was not changed is written as the item it
/// stands for. No masks and nothing kept removes the key.
pub fn write(sc: &mut Sidecar, masks: &[Mask]) {
    let mut block = match sc.extra.get(KEY) {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    // Items neither readable nor placeable (those that are placeable come back through their
    // stand-ins, or are gone because the stand-in was deleted).
    let unknown: Vec<Value> = block
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|v| {
                    serde_json::from_value::<Mask>((*v).clone())
                        .ok()
                        .is_none_or(|m| !m.is_valid())
                        && stand_in(v).is_none()
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if masks.is_empty() && unknown.is_empty() {
        sc.extra.remove(KEY);
        return;
    }
    let mut items: Vec<Value> = masks
        .iter()
        .filter_map(|m| match m.extra.get(STAND_IN_KEY) {
            Some(original) if stand_in(original).as_ref() == Some(m) => Some(original.clone()),
            Some(_) => {
                let mut changed = m.clone();
                changed.extra.remove(STAND_IN_KEY);
                serde_json::to_value(&changed).ok()
            }
            None => serde_json::to_value(m).ok(),
        })
        .collect();
    items.extend(unknown);
    let version = block
        .get("version")
        .and_then(Value::as_u64)
        .map_or(VERSION, |v| (v as u32).max(VERSION));
    block.insert("version".into(), Value::from(version));
    block.insert("items".into(), Value::Array(items));
    sc.extra.insert(KEY.into(), Value::Object(block));
}

// ---- the picture the filters see ----

/// The frames a filter chain gets, and how they relate to the displayed picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
    /// Size of the frames the filter gets, pixels.
    pub width: u32,
    pub height: u32,
    /// The displayed picture is these frames (mirrored first when `mirrored`) turned clockwise
    /// by this many quarter turns.
    pub quarter_turns: u8,
    /// 10 bit frames: the alpha path keeps 10 bits.
    pub ten_bit: bool,
    /// The display matrix mirrors the frames (a negative determinant, front cameras): left and
    /// right are swapped before the turn.
    pub mirrored: bool,
}

/// Quarter turns clockwise from the coded frames to the display, from ffprobe's rotation
/// (counter clockwise degrees of the display matrix).
pub fn quarter_turns(rotation: Option<f64>) -> u8 {
    let r = rotation.unwrap_or(0.0);
    if !r.is_finite() {
        return 0;
    }
    ((-r / 90.0).round() as i64).rem_euclid(4) as u8
}

impl Picture {
    /// Frames as decoded, the rotation left to the player or the display matrix (smart pieces
    /// with `-noautorotate`, mpv's filters).
    pub fn coded(info: &StreamInfo) -> Picture {
        // ffprobe's rotation of a mirroring matrix is the turn of the matrix read as if it did
        // not mirror: half a turn away from the turn after the mirror.
        let q = quarter_turns(info.rotation);
        Picture {
            width: info.width.unwrap_or(0),
            height: info.height.unwrap_or(0),
            quarter_turns: if info.mirrored { (q + 2) % 4 } else { q },
            ten_bit: is_ten_bit(info),
            mirrored: info.mirrored,
        }
    }

    /// Frames already turned upright (ffmpeg's automatic rotation, as in an exact export).
    pub fn displayed(info: &StreamInfo) -> Picture {
        let q = quarter_turns(info.rotation);
        let (w, h) = (info.width.unwrap_or(0), info.height.unwrap_or(0));
        let (width, height) = if q % 2 == 1 { (h, w) } else { (w, h) };
        Picture {
            width,
            height,
            quarter_turns: 0,
            ten_bit: is_ten_bit(info),
            mirrored: false,
        }
    }

    /// The display size: the frames turned.
    pub fn display_size(&self) -> (u32, u32) {
        if self.quarter_turns % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    /// A rectangle in display coordinates, in the coordinates of these frames.
    pub fn to_frame(&self, r: Rect) -> Rect {
        let t = match self.quarter_turns % 4 {
            1 => Rect::new(r.y, 1.0 - (r.x + r.w), r.h, r.w),
            2 => Rect::new(1.0 - (r.x + r.w), 1.0 - (r.y + r.h), r.w, r.h),
            3 => Rect::new(1.0 - (r.y + r.h), r.x, r.h, r.w),
            _ => r,
        };
        if self.mirrored {
            Rect::new(1.0 - (t.x + t.w), t.y, t.w, t.h)
        } else {
            t
        }
    }

    /// A point of these frames (normalised), in display coordinates.
    pub fn frame_to_display(&self, x: f64, y: f64) -> (f64, f64) {
        let x = if self.mirrored { 1.0 - x } else { x };
        match self.quarter_turns % 4 {
            1 => (1.0 - y, x),
            2 => (1.0 - x, 1.0 - y),
            3 => (y, 1.0 - x),
            _ => (x, y),
        }
    }
}

pub(crate) fn is_ten_bit(info: &StreamInfo) -> bool {
    info.pix_fmt
        .as_deref()
        .is_some_and(|p| p.contains("10le") || p.contains("10be"))
}

// ---- filters ----

/// A box in whole pixels of the filter's frames: even corners (4:2:0 chroma), inside the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PixelBox {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

pub(crate) fn pixel_box(r: Rect, fw: u32, fh: u32) -> Option<PixelBox> {
    // Even corners and sizes (4:2:0 chroma), except that a box reaching the last column or row
    // of an odd sized frame takes it in (an odd size: `crop` is told to keep it exactly).
    let (ew, eh) = (fw & !1, fh & !1);
    let even_down = |v: f64| ((v / 2.0).floor() * 2.0).max(0.0) as u32;
    let even_up = |v: f64, limit: u32| (((v / 2.0).ceil() * 2.0) as u32).min(limit);
    let x = even_down(r.x * f64::from(fw)).min(ew.saturating_sub(2));
    let y = even_down(r.y * f64::from(fh)).min(eh.saturating_sub(2));
    let mut x2 = even_up((r.x + r.w) * f64::from(fw), ew).max(x + 2).min(ew);
    let mut y2 = even_up((r.y + r.h) * f64::from(fh), eh).max(y + 2).min(eh);
    if fw > ew && x2 == ew && (r.x + r.w) * f64::from(fw) > f64::from(ew) + 1e-9 {
        x2 = fw;
    }
    if fh > eh && y2 == eh && (r.y + r.h) * f64::from(fh) > f64::from(eh) + 1e-9 {
        y2 = fh;
    }
    (x2 > x && y2 > y).then(|| PixelBox {
        x,
        y,
        w: x2 - x,
        h: y2 - y,
    })
}

/// A number for a filter argument: no exponent, a few decimals.
pub(crate) fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s.into()
    }
}

/// A value that moves along the keyframes, as an expression of the media time held in
/// `ld(0)`: `(t, value)` pairs sorted by time.
pub(crate) fn piecewise(points: &[(f64, f64)]) -> String {
    let Some(&(_, first)) = points.first() else {
        return "0".into();
    };
    if points.iter().all(|p| (p.1 - first).abs() < 1e-6) {
        return num(first);
    }
    let mut out = String::new();
    let mut closing = 0;
    for w in points.windows(2) {
        let ((t0, v0), (t1, v1)) = (w[0], w[1]);
        let span = (t1 - t0).max(1e-6);
        let seg = format!(
            "{}+({})*clip((ld(0)-{})/{},0,1)",
            num(v0),
            num(v1 - v0),
            num(t0),
            num(span)
        );
        let _ = write!(out, "if(lte(ld(0),{}),{seg},", num(t1));
        closing += 1;
    }
    out.push_str(&num(points[points.len() - 1].1));
    out.push_str(&")".repeat(closing));
    out
}

/// The `enable` expression for frames shown in `[start, end)` media seconds, with the filter's
/// `t` being media seconds minus `offset`.
fn enable(start: f64, end: f64, offset: f64) -> String {
    format!(
        "gte(t,{})*lt(t,{})",
        num(start - offset - MASK_SLACK),
        num(end - offset - MASK_SLACK)
    )
}

/// The window (for `within` of [`try_labelled_chain`]) that selects exactly the masks the
/// filters draw on a frame at media time `t`: those with `start - MASK_SLACK <= t < end -
/// MASK_SLACK`.
pub fn frame_window(t: f64) -> (f64, f64) {
    let at = t + MASK_SLACK;
    (at, at + 1e-9)
}

/// The weakest a mosaic block or a blur is drawn on a box of `w` x `h` pixels: a block of at
/// least a sixteenth of the box's shorter side (8 pixels or more), a blur of at least a
/// twentyfourth of it (4 pixels or more). Weaker settings can leave text readable; they are
/// drawn at this strength (in the export and the preview alike). 0 for a solid colour, whose
/// opacity is the user's: see [`MaskKind::is_weak`].
pub fn strength_floor(kind: &MaskKind, w: u32, h: u32) -> f64 {
    let side = f64::from(w.min(h));
    match kind {
        MaskKind::Mosaic { .. } => (side / 16.0).max(8.0),
        MaskKind::Blur { .. } => (side / 24.0).max(4.0),
        MaskKind::Solid { .. } => 0.0,
    }
}

/// Below this opacity a solid colour is see-through enough to read through.
pub const WEAK_OPACITY: u8 = 200;

impl MaskKind {
    /// Whether this style, on a box of `w` x `h` pixels, may leave what it covers readable: a
    /// mosaic or blur below [`strength_floor`] (drawn at the floor anyway), a colour less opaque
    /// than [`WEAK_OPACITY`]. For a hint in the editor.
    pub fn is_weak(&self, w: u32, h: u32) -> bool {
        match *self {
            MaskKind::Solid { rgba } => rgba[3] < WEAK_OPACITY,
            _ => self.strength() < strength_floor(self, w, h),
        }
    }
}

/// `size`: the mask's own size in pixels (its largest keyframe), which the strength floor is
/// relative to: the same in every chain the mask is drawn by (the box `b` of a moving mask
/// holds all its places, and a piece of an export holds fewer of them than the preview).
fn effect(kind: &MaskKind, b: PixelBox, size: (u32, u32)) -> String {
    let floor = strength_floor(kind, size.0, size.1);
    match *kind {
        MaskKind::Mosaic { block } => {
            let block = block.max(floor);
            let nw = ((f64::from(b.w) / block).round() as u32).max(1);
            let nh = ((f64::from(b.h) / block).round() as u32).max(1);
            format!(
                "scale={nw}:{nh}:flags=area,scale={}:{}:flags=neighbor",
                b.w, b.h
            )
        }
        MaskKind::Blur { sigma } => format!(
            "gblur=sigma={}:steps=3",
            num(sigma.max(floor).clamp(0.5, 200.0))
        ),
        MaskKind::Solid { rgba } => format!(
            "drawbox=x=0:y=0:w=iw:h=ih:color=0x{:02X}{:02X}{:02X}:t=fill",
            rgba[0], rgba[1], rgba[2]
        ),
    }
}

/// The mask's own size on the frames of `pic`, pixels: its largest keyframe's width and height.
fn mask_size(m: &Mask, pic: &Picture) -> (u32, u32) {
    m.keyframes.iter().fold((0, 0), |(w, h), k| {
        let r = pic.to_frame(k.rect().clamped());
        (
            w.max((r.w * f64::from(pic.width)).round() as u32),
            h.max((r.h * f64::from(pic.height)).round() as u32),
        )
    })
}

/// Whether a mask is drawn by a single `drawbox` on the frames (a still solid rectangle) and
/// needs no copy of them.
fn drawbox_only(m: &Mask) -> bool {
    !m.moves()
        && m.shape == MaskShape::Rect
        && m.feather <= 0.0
        && matches!(m.kind, MaskKind::Solid { .. })
}

/// The filters of one mask: drawn on the frames from `input` (a label like `[x]`, or empty for
/// the chain's own input) out to `output` (a label, or empty), its effect made from the copy of
/// the source frames `src` (unused by a [`drawbox_only`] mask).
///
/// Every mask takes its copy from one `split` of the chain's input rather than splitting the
/// frames it gets: a chain of masks each splitting and overlaying the previous one's output
/// makes libavfilter's frame requests double with every mask (14 masks took a minute before a
/// frame came out, 30 never finished).
#[allow(clippy::too_many_arguments)]
fn mask_filters(
    m: &Mask,
    i: usize,
    pic: &Picture,
    offset: f64,
    input: &str,
    src: &str,
    output: &str,
    size: (u32, u32),
) -> Option<String> {
    let (fw, fh) = (pic.width, pic.height);
    if fw < 2 || fh < 2 || !m.is_valid() {
        return None;
    }
    let bounds = pic.to_frame(m.bounds());
    // A soft edge reaches out beyond the rectangle.
    let pad_x = m.feather.max(0.0) * 2.0 / f64::from(fw);
    let pad_y = m.feather.max(0.0) * 2.0 / f64::from(fh);
    let padded = Rect::new(
        (bounds.x - pad_x).max(0.0),
        (bounds.y - pad_y).max(0.0),
        (bounds.w + 2.0 * pad_x).min(1.0),
        (bounds.h + 2.0 * pad_y).min(1.0),
    );
    let b = pixel_box(padded, fw, fh)?;
    let en = enable(m.start, m.end, offset);
    let still = !m.moves() && m.shape == MaskShape::Rect && m.feather <= 0.0;
    let alpha = match m.kind {
        MaskKind::Solid { rgba } => f64::from(rgba[3]) / 255.0,
        _ => 1.0,
    };
    if still && let MaskKind::Solid { rgba } = m.kind {
        return Some(format!(
            "{input}drawbox=x={}:y={}:w={}:h={}:color=0x{:02X}{:02X}{:02X}@{}:t=fill:enable='{en}'{output}",
            b.x,
            b.y,
            b.w,
            b.h,
            rgba[0],
            rgba[1],
            rgba[2],
            num(alpha)
        ));
    }
    let f = format!("[m{i}f]");
    // ffmpeg's `crop` takes an odd size (`exact`) except one as long as an odd frame: such a
    // frame is padded to even sizes first (the padding is cropped away again).
    let crop = if b.w % 2 == 1 || b.h % 2 == 1 {
        // The numbers themselves: `pad` sees an odd 4:2:0 frame's `iw` rounded down already.
        let pad = if (b.w == fw && fw % 2 == 1) || (b.h == fh && fh % 2 == 1) {
            format!("pad={}:{},", fw + fw % 2, fh + fh % 2)
        } else {
            String::new()
        };
        format!("{pad}crop={}:{}:{}:{}:exact=1", b.w, b.h, b.x, b.y)
    } else {
        format!("crop={}:{}:{}:{}", b.w, b.h, b.x, b.y)
    };
    let fx = effect(&m.kind, b, size);
    let overlay_format = if pic.ten_bit { "yuv420p10" } else { "yuv420" };
    if still {
        return Some(format!(
            "{src}{crop},{fx}{f};{input}{f}overlay=x={}:y={}:format={overlay_format}:enable='{en}'{output}",
            b.x, b.y
        ));
    }
    // The alpha, drawn on a small copy of the box: `k` frame pixels to one of its pixels.
    let k = (f64::from(b.w.max(b.h)) / ALPHA_SIZE).ceil().max(1.0);
    let mw = ((f64::from(b.w) / k).ceil() as u32).max(1);
    let mh = ((f64::from(b.h) / k).ceil() as u32).max(1);
    let (sx, sy) = (
        f64::from(b.w) / f64::from(mw),
        f64::from(b.h) / f64::from(mh),
    );
    let grow_x = sx + 2.0 * m.feather.max(0.0);
    let grow_y = sy + 2.0 * m.feather.max(0.0);
    let key_px = |key: &MaskKey| {
        let r = pic.to_frame(key.rect().clamped());
        let (x, y) = (
            r.x * f64::from(fw) - f64::from(b.x),
            r.y * f64::from(fh) - f64::from(b.y),
        );
        let (w, h) = (r.w * f64::from(fw), r.h * f64::from(fh));
        (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0)
    };
    let px: Vec<(f64, (f64, f64, f64, f64))> =
        m.keyframes.iter().map(|k| (k.t, key_px(k))).collect();
    let series = |pick: fn(&(f64, f64, f64, f64)) -> f64| -> String {
        piecewise(&px.iter().map(|(t, v)| (*t, pick(v))).collect::<Vec<_>>())
    };
    let (cx, cy, hw, hh) = (
        series(|v| v.0),
        series(|v| v.1),
        series(|v| v.2),
        series(|v| v.3),
    );
    let shape = match m.shape {
        MaskShape::Rect => "lte(ld(5),ld(3))*lte(ld(6),ld(4))".to_string(),
        MaskShape::Ellipse => {
            "lte(pow(ld(5)/max(ld(3),0.001),2)+pow(ld(6)/max(ld(4),0.001),2),1)".to_string()
        }
        MaskShape::Rounded => format!(
            "st(7,{}*min(ld(3),ld(4)));lte(ld(5),ld(3))*lte(ld(6),ld(4))*lte(pow(max(ld(5)-ld(3)+ld(7),0),2)+pow(max(ld(6)-ld(4)+ld(7),0),2),pow(ld(7),2))",
            num(ROUNDING)
        ),
    };
    let value = num((255.0 * alpha).round());
    let expr = format!(
        "st(0,T+{off});st(1,{cx});st(2,{cy});st(3,{hw}+{gx});st(4,{hh}+{gy});st(5,abs((X+0.5)*{sx}-ld(1)));st(6,abs((Y+0.5)*{sy}-ld(2)));{shape}*{value}",
        off = num(offset),
        gx = num(grow_x),
        gy = num(grow_y),
        sx = num(sx),
        sy = num(sy),
    );
    let soften = if m.feather > 0.0 {
        format!(",gblur=sigma={}", num((m.feather / k).max(0.3)))
    } else {
        String::new()
    };
    let (d, al, x) = (format!("[m{i}d]"), format!("[m{i}m]"), format!("[m{i}x]"));
    let alpha_format = if pic.ten_bit {
        "yuva420p10le"
    } else {
        "yuva420p"
    };
    Some(format!(
        "{src}{crop},split{f}{d};{f}{fx},format={alpha_format}[m{i}e];\
         {d}scale={mw}:{mh},format=gray,geq=lum='{expr}':enable='{en}'{soften},scale={}:{}:flags=bilinear{al};\
         [m{i}e]{al}alphamerge{x};{input}{x}overlay=x={}:y={}:format={overlay_format}:enable='{en}'{output}",
        b.w, b.h, b.x, b.y
    ))
}

/// The filter chain that draws `masks` (those overlapping `within`, media seconds, when given)
/// on frames described by `pic`, whose filter time `t` is media seconds minus `offset`. One
/// input and one output, unlabelled, as `-vf` and mpv's `lavfi` take it; [`labelled_chain`]
/// gives it labels for a `-filter_complex`. `None` when no mask is drawn.
pub fn filter_chain(
    masks: &[Mask],
    pic: &Picture,
    offset: f64,
    within: Option<(f64, f64)>,
) -> Option<String> {
    labelled_chain(masks, pic, offset, within, "", "")
}

/// [`filter_chain`] from the label `input` to the label `output` (each like `[v]`, or empty).
/// A mask that cannot be drawn (no frame size known) is left out; exports use
/// [`try_labelled_chain`], which refuses instead.
pub fn labelled_chain(
    masks: &[Mask],
    pic: &Picture,
    offset: f64,
    within: Option<(f64, f64)>,
    input: &str,
    output: &str,
) -> Option<String> {
    chain(masks, pic, offset, within, input, output, false)
        .ok()
        .flatten()
}

/// Why masks cannot be drawn.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MaskError {
    #[error("the size of the picture is not known, the masks cannot be placed")]
    UnknownSize,
    #[error("mask {id} cannot be drawn on this picture")]
    Undrawable { id: u64 },
}

/// [`labelled_chain`] for an export: every mask overlapping `within` is drawn or the whole is
/// an error (a privacy mask is never left out silently). `Ok(None)` when no mask is in it.
pub fn try_labelled_chain(
    masks: &[Mask],
    pic: &Picture,
    offset: f64,
    within: Option<(f64, f64)>,
    input: &str,
    output: &str,
) -> Result<Option<String>, MaskError> {
    chain(masks, pic, offset, within, input, output, true)
}

/// The keyframes that matter inside `[a, b)`: from the last one at or before `a` to the first
/// one at or after `b` (a mask's place there depends on no other).
fn keys_within(keys: &[MaskKey], a: f64, b: f64) -> Vec<MaskKey> {
    if keys.len() <= 2 {
        return keys.to_vec();
    }
    let first = keys.partition_point(|k| k.t <= a).saturating_sub(1);
    let last = keys.partition_point(|k| k.t < b).min(keys.len() - 1);
    keys[first..=last.max(first)].to_vec()
}

fn chain(
    masks: &[Mask],
    pic: &Picture,
    offset: f64,
    within: Option<(f64, f64)>,
    input: &str,
    output: &str,
    strict: bool,
) -> Result<Option<String>, MaskError> {
    let mut chosen: Vec<(Mask, (u32, u32))> = masks
        .iter()
        .filter(|m| m.is_valid())
        .filter(|m| within.is_none_or(|(a, b)| m.start < b && m.end > a))
        .map(|m| {
            let size = mask_size(m, pic);
            let m = match within {
                // Only the keyframes around the window: shorter expressions, a smaller box.
                Some((a, b)) => Mask {
                    keyframes: keys_within(&m.keyframes, a.max(m.start), b.min(m.end)),
                    ..m.clone()
                },
                None => m.clone(),
            };
            (m, size)
        })
        .collect();
    // Solid colours last: every other mask makes its effect from the input frames (one copy
    // each, see `mask_filters`), so where it overlaps a colour, the colour must stay on top.
    chosen.sort_by_key(|(m, _)| matches!(m.kind, MaskKind::Solid { .. }));
    if chosen.is_empty() {
        return Ok(None);
    }
    if strict && (pic.width < 2 || pic.height < 2) {
        return Err(MaskError::UnknownSize);
    }
    if strict
        && let Some((m, _)) = chosen
            .iter()
            .find(|(m, size)| mask_filters(m, 0, pic, offset, "", "", "", *size).is_none())
    {
        return Err(MaskError::Undrawable { id: m.id });
    }
    // Masks that draw nothing (lenient: no size) are left out.
    let chosen: Vec<&(Mask, (u32, u32))> = chosen
        .iter()
        .filter(|(m, size)| mask_filters(m, 0, pic, offset, "", "", "", *size).is_some())
        .collect();
    if chosen.is_empty() {
        return Ok(None);
    }
    let mut parts: Vec<String> = Vec::new();
    let n = chosen.len();
    // One copy of the input frames per mask that makes its effect from them, and the main line.
    let copies = chosen.iter().filter(|(m, _)| !drawbox_only(m)).count();
    let mut main = input.to_string();
    if copies > 0 {
        let mut split = format!("{input}split={}[mmain]", copies + 1);
        for k in 0..copies {
            let _ = write!(split, "[ms{k}]");
        }
        parts.push(split);
        main = "[mmain]".to_string();
    }
    let mut copy = 0;
    for (i, (m, size)) in chosen.iter().enumerate() {
        let to = if i + 1 == n {
            output.to_string()
        } else {
            format!("[m{i}o]")
        };
        let src = if drawbox_only(m) {
            String::new()
        } else {
            copy += 1;
            format!("[ms{}]", copy - 1)
        };
        if let Some(f) = mask_filters(m, i, pic, offset, &main, &src, &to, *size) {
            parts.push(f);
        }
        main = to;
    }
    Ok(Some(parts.join(";")))
}

/// What a player's video filter (mpv's `vf`) is set to for `masks` on the video `index`
/// describes, under the filter label `label` (like `@vunamasks`): the chain on the frames as mpv
/// decodes them (the coded orientation, a mirror included), timed in mpv's filter time, which is
/// the file's own timestamps (media seconds plus the start: MPEG-TS starts at a second or more),
/// in mpv's quoting. Empty when no mask is drawn or the video's size is not known.
pub fn player_filter(masks: &[Mask], index: &crate::index::MediaIndex, label: &str) -> String {
    let Some(v) = index.main_video() else {
        return String::new();
    };
    let pic = Picture::coded(&index.streams[v]);
    match filter_chain(masks, &pic, -index.start_secs, None) {
        // mpv's own quoting: the length in bytes between percent signs, then the text as it is.
        Some(chain) => format!("{label}:lavfi=graph=%{}%{chain}", chain.len()),
        None => String::new(),
    }
}

/// The media time ranges the masks cover, sorted and merged.
pub fn covered(masks: &[Mask]) -> Vec<(f64, f64)> {
    let mut v: Vec<(f64, f64)> = masks
        .iter()
        .filter(|m| m.is_valid())
        .map(|m| (m.start, m.end))
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in v {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

#[cfg(test)]
mod tests;
