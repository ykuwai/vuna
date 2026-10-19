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

use crate::graph::{self, num, piecewise};
use crate::index::StreamInfo;
use crate::keyframe;
use crate::sidecar;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt::Write as _;

pub use crate::keyframe::{MIN_SIDE, MaskKey, Rect, remove as remove_key};

/// The sidecar's key for the masks.
pub const KEY: &str = "masks";
/// The version of the masks block this build writes.
pub const VERSION: u32 = 1;
/// The mask's alpha is drawn on a copy of its box at most this many pixels across, its edge
/// anti-aliased there and scaled up smoothly.
const ALPHA_SIZE: f64 = 256.0;
/// The corner radius of a rounded rectangle, as a fraction of its shorter side: the one value
/// the filters and the window's outline use.
pub const ROUNDED_RADIUS: f64 = 0.2;
/// A mask covers the frames whose time is at or after `start - MASK_SLACK` and before
/// `end - MASK_SLACK` (a frame's time comes rounded from its ticks); the filters and the planner
/// (which frames it may copy untouched, `plan/masks.rs`) use this one value.
pub const MASK_SLACK: f64 = graph::SLACK;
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
    /// Not a cover: the picture magnified so that the rectangle fills it (the part of the
    /// picture the rectangle holds, as large as the picture can show it), for the time range,
    /// the rectangle moving along its keyframes. Drawn after every other mask, so what they
    /// cover is magnified with the rest; videos and pictures placed over the picture stay as
    /// they are. The rectangle keeps the picture's proportions in the editor; the filter takes
    /// the larger of its two sides and its centre.
    Zoom,
}

impl MaskKind {
    /// The kind's strength, 0 for a solid colour.
    pub fn strength(&self) -> f64 {
        match *self {
            MaskKind::Mosaic { block } => block,
            MaskKind::Blur { sigma } => sigma,
            MaskKind::Solid { .. } | MaskKind::Zoom => 0.0,
        }
    }

    /// The weakest a mosaic block or a blur is drawn: a small safety only (blocks of 2 pixels, a
    /// blur of half a pixel), so a fine mosaic stays a mosaic and a light blur a blur; how strong
    /// it is otherwise is the user's choice. The same in the export and the preview.
    fn floor(&self) -> f64 {
        match self {
            MaskKind::Mosaic { .. } => 2.0,
            MaskKind::Blur { .. } => 0.5,
            MaskKind::Solid { .. } | MaskKind::Zoom => 0.0,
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
    /// The lane it is on ([`crate::lane`]); 0, the lowest, is not written (as in files from
    /// before lanes).
    #[serde(
        default,
        skip_serializing_if = "is_zero",
        deserialize_with = "crate::lane::tolerant"
    )]
    pub lane: u32,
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
            lane: 0,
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
            && keyframe::valid(&self.keyframes)
    }

    /// Shown at `t`: `start <= t < end`.
    pub fn active_at(&self, t: f64) -> bool {
        t >= self.start && t < self.end
    }

    /// Whether the mask moves or changes size at all.
    pub fn moves(&self) -> bool {
        keyframe::moves(&self.keyframes)
    }

    /// The rectangle at `t` ([`keyframe::rect_at`]).
    pub fn rect_at(&self, t: f64) -> Rect {
        keyframe::rect_at(&self.keyframes, t)
    }

    /// The box every keyframe's rectangle fits in (a moving mask never leaves it).
    pub fn bounds(&self) -> Rect {
        keyframe::bounds(&self.keyframes)
    }

    /// Puts the mask at `rect` at time `t`: the keyframe within `tolerance` seconds of `t` is
    /// changed, otherwise one is added there (a still mask dragged at another moment starts to
    /// move). Returns the keyframe's index.
    pub fn set_key(&mut self, t: f64, rect: Rect, tolerance: f64) -> usize {
        keyframe::set(&mut self.keyframes, t, rect, tolerance)
    }

    /// Adds a keyframe at `t` (also to a still mask, which then starts to move).
    pub fn insert_key(&mut self, t: f64, rect: Rect) -> usize {
        keyframe::insert(&mut self.keyframes, t, rect)
    }

    /// Removes keyframe `i`, never the last one left.
    pub fn remove_key(&mut self, i: usize) -> bool {
        keyframe::remove(&mut self.keyframes, i)
    }

    /// Moves the mask in time by `dt`, keyframes and all, kept inside `0..duration`.
    pub fn shift(&mut self, dt: f64, duration: f64) {
        let len = self.end - self.start;
        let start = (self.start + dt).clamp(0.0, (duration - len).max(0.0));
        keyframe::shift(&mut self.keyframes, start - self.start);
        self.start = start;
        self.end = start + len;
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
        keyframe::normalise(&mut self.keyframes);
    }

    /// The mask as this build reads `item`, when it can draw it.
    fn parse(item: &Value) -> Option<Mask> {
        serde_json::from_value::<Mask>(item.clone())
            .ok()
            .filter(Mask::is_valid)
    }
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

impl crate::lane::OnLane for Mask {
    fn id(&self) -> u64 {
        self.id
    }
    fn lane(&self) -> u32 {
        self.lane
    }
    fn set_lane(&mut self, lane: u32) {
        self.lane = lane;
    }
    fn span(&self) -> (f64, f64) {
        (self.start, self.end)
    }
}

/// The drawing order the list is kept in: lane by lane from the lowest, by start within a lane
/// (the preview and the export draw them in this order).
pub fn sort(list: &mut [Mask]) {
    list.sort_by(|a, b| a.lane.cmp(&b.lane).then(a.start.total_cmp(&b.start)));
}

// ---- the edit file ----

/// The masks remembered in a sidecar's fields, in drawing order ([`sort`]); masks that overlap on a lane (all
/// on lane 0 in files from before lanes) are spread over lanes ([`crate::lane::spread`]).
///
/// An item this build cannot read (a kind of mask from a newer vuna) but whose time range and
/// keyframes it can is given as a **stand-in**: an opaque black rectangle over the same place
/// and time, so that a privacy mask is never left out of an export by an older build. The
/// stand-in carries the item itself; [`write`] puts the item back as it was unless the stand-in
/// was changed (then the changed mask is written). Items that cannot be placed at all are kept by
/// [`write`] and counted by [`undrawable`].
pub fn read(extra: &Map<String, Value>) -> Vec<Mask> {
    let mut out: Vec<Mask> = sidecar::block_items(extra, KEY)
        .iter()
        .filter_map(|v| Mask::parse(v).or_else(|| stand_in(v)))
        .map(|mut m| {
            m.normalise();
            m
        })
        .collect();
    // Stand-ins for items with no id of their own get one each (in the order of the file, past
    // every id there), so they are told apart; it is not written into the item.
    let mut next = crate::fresh_id(out.iter().map(|m| m.id));
    for m in out.iter_mut().filter(|m| no_own_id(m)) {
        m.id = next;
        next = next.saturating_add(1);
    }
    crate::lane::spread(&mut out);
    sort(&mut out);
    out
}

/// The place and time of an item, whatever its kind.
#[derive(Deserialize)]
struct Placement {
    #[serde(default)]
    id: u64,
    start: f64,
    end: f64,
    #[serde(default, deserialize_with = "crate::lane::tolerant")]
    lane: u32,
    keyframes: Vec<MaskKey>,
}

/// An opaque black rectangle over the place and time of `item`, an item this build cannot
/// read as a mask, carrying the item. `None` when its place and time cannot be read either.
fn stand_in(item: &Value) -> Option<Mask> {
    let p: Placement = serde_json::from_value(item.clone()).ok()?;
    let black = MaskKind::Solid {
        rgba: [0, 0, 0, 255],
    };
    let mut m = Mask::new(p.id, black, p.start, p.end, Rect::FULL);
    m.keyframes = p.keyframes;
    m.lane = p.lane;
    m.extra.insert(STAND_IN_KEY.into(), item.clone());
    if !m.is_valid() {
        return None;
    }
    m.normalise();
    Some(m)
}

/// A stand-in for an item that has no id of its own.
fn no_own_id(m: &Mask) -> bool {
    m.extra
        .get(STAND_IN_KEY)
        .is_some_and(|item| item.get("id").and_then(Value::as_u64).is_none())
}

/// Neither readable nor placeable by this build.
fn unplaceable(item: &Value) -> bool {
    Mask::parse(item).is_none() && stand_in(item).is_none()
}

/// How many items of the masks block in a sidecar's fields cannot be drawn by this build at all (neither
/// read nor placed for a stand-in, see [`read`]) although they may cover something. An export
/// with such items would leave their regions as they are: the editor should refuse it or say so.
pub fn undrawable(extra: &Map<String, Value>) -> usize {
    sidecar::block_items(extra, KEY)
        .iter()
        .filter(|v| {
            // An item whose time range is empty covers nothing.
            let span = |k: &str| v.get(k).and_then(Value::as_f64);
            let empty = matches!((span("start"), span("end")), (Some(a), Some(b)) if a.is_finite() && b.is_finite() && b <= a);
            unplaceable(v) && !empty
        })
        .count()
}

/// Writes `masks` into the sidecar's fields, keeping the items there that this build cannot
/// place and the block's other fields. A stand-in ([`read`]) that was not changed (but for its
/// lane) is written as the item it stands for, on its lane.
pub fn write(extra: &mut Map<String, Value>, masks: &[Mask]) {
    let items = masks
        .iter()
        .filter_map(|m| match m.extra.get(STAND_IN_KEY) {
            Some(original) => match stand_in(original) {
                Some(s)
                    if Mask {
                        lane: m.lane,
                        // An id given on reading ([`read`]) is not part of the item.
                        id: if no_own_id(m) { m.id } else { s.id },
                        ..s.clone()
                    } == *m =>
                {
                    let mut item = original.clone();
                    if let Some(o) = item.as_object_mut().filter(|_| s.lane != m.lane) {
                        o.insert("lane".into(), Value::from(m.lane));
                    }
                    Some(item)
                }
                _ => {
                    let mut changed = m.clone();
                    changed.extra.remove(STAND_IN_KEY);
                    serde_json::to_value(&changed).ok()
                }
            },
            None => serde_json::to_value(m).ok(),
        })
        .collect();
    // Items that are placeable come back through their stand-ins, or are gone because the
    // stand-in was deleted.
    sidecar::write_block(extra, KEY, VERSION, items, unplaceable);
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

/// `(w, h)` as shown after `quarter_turns` clockwise quarter turns.
pub(crate) fn turned_size(w: u32, h: u32, quarter_turns: u8) -> (u32, u32) {
    if quarter_turns % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

impl Picture {
    /// Upright 8 bit frames of `width` x `height`.
    pub fn new(width: u32, height: u32) -> Picture {
        Picture {
            width,
            height,
            quarter_turns: 0,
            ten_bit: false,
            mirrored: false,
        }
    }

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
            ten_bit: info.is_ten_bit(),
            mirrored: info.mirrored,
        }
    }

    /// Frames already turned upright (ffmpeg's automatic rotation, as in an exact export).
    pub fn displayed(info: &StreamInfo) -> Picture {
        let (width, height) = turned_size(
            info.width.unwrap_or(0),
            info.height.unwrap_or(0),
            quarter_turns(info.rotation),
        );
        Picture {
            width,
            height,
            quarter_turns: 0,
            ten_bit: info.is_ten_bit(),
            mirrored: false,
        }
    }

    /// The display size: the frames turned.
    pub fn display_size(&self) -> (u32, u32) {
        turned_size(self.width, self.height, self.quarter_turns)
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

/// The window (for `within` of [`try_labelled_chain`]) that selects exactly the masks the
/// filters draw on a frame at media time `t`: those with `start - MASK_SLACK <= t < end -
/// MASK_SLACK`.
pub fn frame_window(t: f64) -> (f64, f64) {
    let at = t + MASK_SLACK;
    (at, at + 1e-9)
}

/// The effect made on the box `b` (a crop of the source frames).
fn effect(kind: &MaskKind, b: PixelBox) -> String {
    let floor = kind.floor();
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
        // Drawn by `zoom_filters`, never as an effect on a box.
        MaskKind::Zoom => "null".to_string(),
    }
}

/// The magnified picture of a zoom: `input` split, one copy scaled up (to the size that shows
/// the zoom's rectangle at the frame's size, per frame, and to nothing outside its time) and put
/// over the other so that the rectangle's part lies on the frame. `None` for a frame without a
/// size.
///
/// Per keyframe the rectangle (turned to the frames' own orientation) is its centre and the
/// larger of its sides `s`, the part of the picture shown; the part's corner is the centre less
/// half of it, kept inside the picture. The frame is scaled to `1 / s` of its size and put at
/// minus the corner's place in that size, so the part fills the frame. Two pixels more than
/// asked are scaled, so rounding never leaves the far edge uncovered.
fn zoom_filters(
    m: &Mask,
    i: usize,
    pic: &Picture,
    offset: f64,
    input: &str,
    output: &str,
) -> Option<String> {
    let (fw, fh) = (f64::from(pic.width), f64::from(pic.height));
    if fw < 2.0 || fh < 2.0 || !m.is_valid() {
        return None;
    }
    // (t, centre x, centre y, share of the picture shown), in the frames' orientation.
    let keys: Vec<(f64, f64, f64, f64)> = m
        .keyframes
        .iter()
        .map(|k| {
            let r = pic.to_frame(k.rect().clamped());
            (
                k.t,
                r.x + r.w / 2.0,
                r.y + r.h / 2.0,
                r.w.max(r.h).clamp(0.05, 1.0),
            )
        })
        .collect();
    let pick = |f: fn(&(f64, f64, f64, f64)) -> f64| {
        piecewise(&keys.iter().map(|k| (k.0, f(k))).collect::<Vec<_>>())
    };
    let (cx, cy, s) = (pick(|k| k.1), pick(|k| k.2), pick(|k| k.3));
    let clock = format!("st(0,t+{});", num(offset));
    let en = graph::enable(m.start, m.end, offset);
    let inside = format!(
        "between(ld(0),{},{})",
        num(m.start - MASK_SLACK),
        num(m.end - MASK_SLACK)
    );
    let (a, b, big) = (format!("[z{i}a]"), format!("[z{i}b]"), format!("[z{i}z]"));
    let (_, _, overlay_format) = graph::formats(pic.ten_bit);
    // The frame's size scaled by 1 / s, to even numbers, two more of them; 2x2 outside the time.
    let size = |full: f64| format!("{clock}if({inside},trunc(({}/({s}))/2)*2+2,2)", num(full));
    let x = format!("{clock}-clip(({cx})-({s})/2,0,1-({s}))*{}/({s})", num(fw));
    let y = format!("{clock}-clip(({cy})-({s})/2,0,1-({s}))*{}/({s})", num(fh));
    Some(format!(
        "{input}split{a}{b};{b}scale=w='{}':h='{}':eval=frame:flags=bicubic{big};{a}{big}overlay=x='{x}':y='{y}':eof_action=pass:format={overlay_format}:enable='{en}'{output}",
        size(fw),
        size(fh)
    ))
}

/// Whether a mask is drawn by a single `drawbox` on the frames (a still solid rectangle) and
/// needs no copy of them.
fn drawbox_only(m: &Mask) -> bool {
    !m.moves()
        && m.shape == MaskShape::Rect
        && m.feather <= 0.0
        && matches!(m.kind, MaskKind::Solid { .. })
}

/// The labels one mask's filters join (each like `[x]`, or empty): the frames it is drawn on,
/// the copy of the source frames its effect is made from (unused by a [`drawbox_only`] mask),
/// and where its result goes.
struct Labels<'a> {
    input: &'a str,
    src: &'a str,
    output: &'a str,
}

/// The filters of mask `m` (the `i`th of its chain).
///
/// Every mask takes its copy from one `split` of the chain's input rather than splitting the
/// frames it gets: a chain of masks each splitting and overlaying the previous one's output
/// makes libavfilter's frame requests double with every mask (14 masks took a minute before a
/// frame came out, 30 never finished).
fn mask_filters(m: &Mask, i: usize, pic: &Picture, offset: f64, l: Labels<'_>) -> Option<String> {
    let Labels { input, src, output } = l;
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
    let en = graph::enable(m.start, m.end, offset);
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
    let fx = effect(&m.kind, b);
    let (_, alpha_format, overlay_format) = graph::formats(pic.ten_bit);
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
    let grow = 2.0 * m.feather.max(0.0);
    // Per keyframe: the centre and the half sizes, pixels of the box.
    let px: Vec<(f64, [f64; 4])> = m
        .keyframes
        .iter()
        .map(|key| {
            let r = pic.to_frame(key.rect().clamped());
            let (w, h) = (r.w * f64::from(fw), r.h * f64::from(fh));
            let x = r.x * f64::from(fw) - f64::from(b.x);
            let y = r.y * f64::from(fh) - f64::from(b.y);
            (key.t, [x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0])
        })
        .collect();
    let series = |c: usize| piecewise(&px.iter().map(|(t, v)| (*t, v[c])).collect::<Vec<_>>());
    let (cx, cy, hw, hh) = (series(0), series(1), series(2), series(3));
    // Covered in full up to the asked edge, the edge anti-aliased over one pixel of the alpha
    // outside it (so it never leaves the asked rectangle uncovered).
    let aa = num(sx.max(sy));
    let shape = match m.shape {
        MaskShape::Rect => {
            graph::rounded_coverage("ld(5)", "ld(6)", "ld(3)", "ld(4)", "0", "1", &aa)
        }
        MaskShape::Ellipse => graph::ellipse_coverage("ld(5)", "ld(6)", "ld(3)", "ld(4)", "1", &aa),
        MaskShape::Rounded => format!(
            "st(7,{}*min(ld(3),ld(4)));{}",
            num(2.0 * ROUNDED_RADIUS),
            graph::rounded_coverage("ld(5)", "ld(6)", "ld(3)", "ld(4)", "ld(7)", "1", &aa)
        ),
    };
    let value = num((255.0 * alpha).round());
    let expr = format!(
        "st(0,T+{off});st(1,{cx});st(2,{cy});st(3,{hw}+{g});st(4,{hh}+{g});st(5,abs((X+0.5)*{sx}-ld(1)));st(6,abs((Y+0.5)*{sy}-ld(2)));{shape}*{value}",
        off = num(offset),
        g = num(grow),
        sx = num(sx),
        sy = num(sy),
    );
    let soften = if m.feather > 0.0 {
        format!(",gblur=sigma={}", num((m.feather / k).max(0.3)))
    } else {
        String::new()
    };
    let (d, al, x) = (format!("[m{i}d]"), format!("[m{i}m]"), format!("[m{i}x]"));
    Some(format!(
        "{src}{crop},split{f}{d};{f}{fx},format={alpha_format}[m{i}e];\
         {d}scale={mw}:{mh},format=gray,geq=lum='{expr}':enable='{en}'{soften},scale={}:{}:flags=bilinear{al};\
         [m{i}e]{al}alphamerge{x};{input}{x}overlay=x={}:y={}:format={overlay_format}:enable='{en}'{output}",
        b.w, b.h, b.x, b.y
    ))
}

/// The label of the masks' filter on mpv's `vf`.
pub const PLAYER_LABEL: &str = "@vunamasks";

/// `chain` as mpv's `vf` takes it for the masks: labelled ([`PLAYER_LABEL`]) and in mpv's own
/// quoting (the length in bytes between percent signs, then the text as it is).
pub fn player_vf(chain: &str) -> String {
    format!("{PLAYER_LABEL}:lavfi=graph=%{}%{chain}", chain.len())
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
    chain(masks, pic, offset, within, (input, output), false)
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
    chain(masks, pic, offset, within, (input, output), true)
}

/// A mask's keyframes as its filter draws them: those on a straight line between their
/// neighbours left out (nothing moves). A rectangle keeps at most [`keyframe::MAX_FILTER_KEYS`]:
/// when more had to go, every rectangle is grown by the furthest any edge moved, so it still
/// covers the whole path. An ellipse or a rounded rectangle keeps every other keyframe (inside
/// a slightly larger box such a shape does not always cover the one it replaces); the filter's
/// tree of `if` takes any number.
fn capped(m: &Mask) -> Vec<MaskKey> {
    let max = match m.shape {
        MaskShape::Rect => keyframe::MAX_FILTER_KEYS,
        MaskShape::Ellipse | MaskShape::Rounded => usize::MAX,
    };
    let (keys, err) = keyframe::simplified(&m.keyframes, max);
    keyframe::grown(&keys, err)
}

fn chain(
    masks: &[Mask],
    pic: &Picture,
    offset: f64,
    within: Option<(f64, f64)>,
    (input, output): (&str, &str),
    strict: bool,
) -> Result<Option<String>, MaskError> {
    let mut chosen: Vec<Mask> = masks
        .iter()
        .filter(|m| m.is_valid())
        .filter(|m| within.is_none_or(|(a, b)| m.start < b && m.end > a))
        .map(|m| {
            // The keyframes the filter draws (the same ones in every chain, so a piece, the
            // whole video and the preview draw one path).
            let keys = capped(m);
            match within {
                // Only the keyframes around the window: shorter expressions, a smaller box.
                Some((a, b)) => Mask {
                    keyframes: keyframe::around(&keys, a.max(m.start), b.min(m.end)),
                    ..m.clone()
                },
                None => Mask {
                    keyframes: keys,
                    ..m.clone()
                },
            }
        })
        .collect();
    // Solid colours last: every other mask makes its effect from the input frames (one copy
    // each, see `mask_filters`), so where it overlaps a colour, the colour must stay on top.
    chosen.sort_by_key(|m| matches!(m.kind, MaskKind::Solid { .. }));
    if chosen.is_empty() {
        return Ok(None);
    }
    if strict && (pic.width < 2 || pic.height < 2) {
        return Err(MaskError::UnknownSize);
    }
    let drawable = |m: &Mask| {
        let none = Labels {
            input: "",
            src: "",
            output: "",
        };
        mask_filters(m, 0, pic, offset, none).is_some()
    };
    if strict && let Some(m) = chosen.iter().find(|m| !drawable(m)) {
        return Err(MaskError::Undrawable { id: m.id });
    }
    // Masks that draw nothing (lenient: no size) are left out.
    chosen.retain(drawable);
    if chosen.is_empty() {
        return Ok(None);
    }
    // Zooms are drawn last, over what the other masks made.
    let (zooms, others): (Vec<Mask>, Vec<Mask>) = chosen
        .into_iter()
        .partition(|m| matches!(m.kind, MaskKind::Zoom));
    let chosen = others;
    let n_zoom = zooms.len();
    let mut parts: Vec<String> = Vec::new();
    let mut main = input.to_string();
    let after_masks = if n_zoom == 0 {
        output.to_string()
    } else {
        "[mzin]".to_string()
    };
    // One copy of the input frames per mask that makes its effect from them.
    let copies = chosen.iter().filter(|m| !drawbox_only(m)).count();
    if copies > 0 {
        let mut split = format!("{input}split={}[mmain]", copies + 1);
        for k in 0..copies {
            let _ = write!(split, "[ms{k}]");
        }
        parts.push(split);
        main = "[mmain]".to_string();
    }
    let mut copy = 0;
    let n = chosen.len();
    for (i, m) in chosen.iter().enumerate() {
        let to = if i + 1 == n {
            after_masks.clone()
        } else {
            format!("[m{i}o]")
        };
        let src = if drawbox_only(m) {
            String::new()
        } else {
            copy += 1;
            format!("[ms{}]", copy - 1)
        };
        let labels = Labels {
            input: &main,
            src: &src,
            output: &to,
        };
        if let Some(f) = mask_filters(m, i, pic, offset, labels) {
            parts.push(f);
        }
        main = to;
    }
    for (j, z) in zooms.iter().enumerate() {
        let to = if j + 1 == n_zoom {
            output.to_string()
        } else {
            format!("[zo{j}]")
        };
        // With no other mask the zoom's input is the chain's own.
        let from = if j == 0 && n == 0 {
            input
        } else {
            main.as_str()
        };
        if let Some(f) = zoom_filters(z, j, pic, offset, from, &to) {
            parts.push(f);
            main = to;
        } else {
            // Cannot be drawn: the chain goes on with what it had (the label must still lead
            // somewhere).
            parts.push(format!("{from}null{to}"));
            main = to;
        }
    }
    Ok(Some(parts.join(";")))
}

#[cfg(test)]
mod tests;
