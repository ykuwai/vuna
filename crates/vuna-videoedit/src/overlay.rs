//! Videos placed over the picture: a screen recording made on another device, a webcam, a
//! second camera, shown in a rectangle of the main video for a stretch of its timeline.
//!
//! **Time.** Like the sound's clips ([`crate::AudioClip`]), an overlay lies on the *source*
//! timeline of the main video, media seconds: `source_in..source_out` of its file is shown from
//! `at` on. The cuts of the edit list apply on top (an overlay over a removed part is removed with
//! it). An overlay may run on past the end of the main video: the edit then has a tail
//! ([`crate::tail`]), whose picture is the main video's last frame held (or black) with the
//! overlay still playing over it.
//!
//! **Place.** The rectangle is in *display* coordinates of the main picture, normalised to 0..1,
//! as a mask's ([`crate::mask::Rect`]). It moves and changes size with keyframes, the masks'
//! interpolation ([`crate::mask::keyed_rect`]), when [`OverlayClip::motion`] is on; otherwise its
//! first keyframe is where it stays. How the overlay's picture fills the rectangle is its
//! [`Fit`]. It has an opacity, a corner radius and an optional thin border.
//!
//! **Stacking.** Overlays sit on *lanes*: lane 0 is drawn first, right over the main picture, a
//! higher lane over it; on one lane the later in the list is drawn over the earlier. Masks are
//! drawn on the main picture *before* the overlays, so an overlay is never masked.
//!
//! **Sound.** An overlay's own sound is an ordinary clip of the sound timeline
//! ([`crate::AudioTimeline`]), mixed with the original (never replacing it), linked to the
//! overlay by [`OverlayClip::audio`]: moving or trimming the overlay moves or trims that clip
//! ([`sync_audio`]). The clip can be muted, soloed, have its volume changed, or be deleted like any
//! other; a deleted one simply unlinks it.
//!
//! **Undo.** The overlays are part of the edit list's undo history ([`crate::EditList`]), so a
//! change of an overlay and of its linked sound is one step.
//!
//! **In the edit file.** Under the sidecar key [`KEY`]: `{"version": 1, "items": [...]}`. Items
//! this build cannot read and fields it does not know are kept when the list is written again; a
//! value under the key that is not such a block is left alone.
//!
//! **Pictures.** The filter graphs that draw overlays (`filter.rs`) are used three ways: on the
//! re-encoded pieces of an export, on the whole video of an exact export and in the editor's
//! player. High dynamic range overlays are converted to 8 bit (10 bit over a 10 bit video)
//! without tone mapping: they look flat, which this version accepts.

mod filter;

pub use filter::{
    PREVIEW_LEAD, PreviewTrack, Source, covered, labelled_chain, preview_graph, preview_tracks,
};

use crate::audio::{AudioClip, AudioTimeline, ClipKind, ClipMode};
use crate::mask::{self, MaskKey, Rect};
use crate::sidecar::Sidecar;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The sidecar's key for the overlays.
pub const KEY: &str = "overlays";
/// The version of the overlays block this build writes.
pub const VERSION: u32 = 1;
/// The shortest overlay, seconds.
pub const MIN_LEN: f64 = 0.05;
/// The width of a new overlay, as a fraction of the main picture's width.
pub const DEFAULT_WIDTH: f64 = 0.35;
/// The space left between a new overlay and the picture's edges, as a fraction of its width.
pub const MARGIN: f64 = 0.03;
/// The largest corner radius, as a fraction of the overlay's shorter side.
pub const MAX_RADIUS: f64 = 0.5;

/// How the overlay's picture fills its rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// The rectangle filled, the overlay's edges cut off.
    Cover,
    /// The rectangle filled, the overlay's picture squeezed.
    Stretch,
    /// All of it, as large as fits, centred (the rest of the rectangle shows the video under
    /// it). Also what a fit this build does not know reads as.
    #[default]
    #[serde(other)]
    Contain,
}

/// A thin line around the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Border {
    /// Pixels of the main picture.
    pub width: f64,
    pub rgba: [u8; 4],
}

/// What is known about the overlay's file, read once when it is added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OverlayMedia {
    /// The coded size of its picture, pixels.
    pub width: u32,
    pub height: u32,
    /// Display matrix rotation, counter clockwise degrees (ffprobe's sign).
    #[serde(default)]
    pub rotation: f64,
    /// The length of the file, seconds (0: unknown).
    #[serde(default)]
    pub duration: f64,
    /// The container's start time, seconds: source time 0 of the overlay.
    #[serde(default)]
    pub start: f64,
    /// The file has sound.
    #[serde(default)]
    pub has_audio: bool,
    /// Where its sound's first sample is, seconds of source time (usually 0).
    #[serde(default)]
    pub audio_offset: f64,
}

impl OverlayMedia {
    /// Quarter turns clockwise from the coded frames to the display.
    pub fn quarter_turns(&self) -> u8 {
        mask::quarter_turns(Some(self.rotation))
    }

    /// The picture as shown, pixels.
    pub fn display_size(&self) -> (u32, u32) {
        if self.quarter_turns() % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    /// Width over height as shown (16:9 when unknown).
    pub fn aspect(&self) -> f64 {
        let (w, h) = self.display_size();
        if w > 0 && h > 0 {
            f64::from(w) / f64::from(h)
        } else {
            16.0 / 9.0
        }
    }
}

fn default_opacity() -> f64 {
    1.0
}

/// One video over the picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverlayClip {
    /// Unique within the edit; never reused.
    pub id: u64,
    /// The video file. A relative path is relative to the main video's folder.
    #[serde(with = "crate::portable_path")]
    pub file: PathBuf,
    /// The used part of the file, seconds of its source time.
    pub source_in: f64,
    pub source_out: f64,
    /// Where `source_in` is shown on the main video's timeline, media seconds.
    pub at: f64,
    /// The lane it is on (0 the lowest, drawn first).
    #[serde(default)]
    pub lane: u32,
    /// Where it is (rectangles in display coordinates of the main picture), sorted by time, at
    /// least one. Only the first counts when `motion` is off.
    pub keyframes: Vec<MaskKey>,
    /// Moving and resizing at other moments adds keyframes.
    #[serde(default)]
    pub motion: bool,
    #[serde(default)]
    pub fit: Fit,
    /// 0 (invisible) to 1.
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    /// The radius of its corners, as a fraction of its shorter side (0 to [`MAX_RADIUS`]).
    #[serde(default)]
    pub radius: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<Border>,
    /// The sound clip that plays its sound ([`crate::AudioClip::id`]); `None` for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<u64>,
    #[serde(default)]
    pub media: OverlayMedia,
    /// Fields written by a newer vuna, kept as they are.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl OverlayClip {
    /// The whole of `file` (`media.duration` long, `len` when that is unknown) at `at`, in `rect`.
    pub fn new(
        file: impl Into<PathBuf>,
        media: OverlayMedia,
        at: f64,
        len: f64,
        rect: Rect,
    ) -> Self {
        let len = if media.duration > 0.0 {
            media.duration
        } else {
            len
        };
        OverlayClip {
            id: 0,
            file: file.into(),
            source_in: 0.0,
            source_out: len.max(MIN_LEN),
            at,
            lane: 0,
            keyframes: vec![MaskKey::at(at, rect.clamped())],
            motion: false,
            fit: Fit::Contain,
            opacity: 1.0,
            radius: 0.0,
            border: None,
            audio: None,
            media,
            extra: Map::new(),
        }
    }

    pub fn len(&self) -> f64 {
        (self.source_out - self.source_in).max(0.0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() < MIN_LEN * 0.5
    }

    /// Where it ends on the timeline.
    pub fn end(&self) -> f64 {
        self.at + self.len()
    }

    /// Shown at `t`: `at <= t < end`.
    pub fn active_at(&self, t: f64) -> bool {
        t >= self.at && t < self.end()
    }

    /// Usable: finite numbers, a length, a keyframe, a picture size.
    pub fn is_valid(&self) -> bool {
        [
            self.source_in,
            self.source_out,
            self.at,
            self.opacity,
            self.radius,
        ]
        .iter()
        .all(|v| v.is_finite())
            && !self.is_empty()
            && !self.keyframes.is_empty()
            && self.keyframes.iter().all(|k| {
                [k.t, k.x, k.y, k.w, k.h].iter().all(|v| v.is_finite()) && k.w > 0.0 && k.h > 0.0
            })
            && self.media.width > 0
            && self.media.height > 0
    }

    /// The file's path, a relative one taken against `video_dir`.
    pub fn resolved(&self, video_dir: &Path) -> PathBuf {
        if self.file.is_absolute() {
            self.file.clone()
        } else {
            video_dir.join(&self.file)
        }
    }

    /// The keyframes that count: all of them with motion, the first alone without.
    pub fn keys(&self) -> &[MaskKey] {
        if self.motion {
            &self.keyframes
        } else {
            &self.keyframes[..self.keyframes.len().min(1)]
        }
    }

    /// Whether the rectangle changes over time.
    pub fn moves(&self) -> bool {
        self.motion && mask::keys_move(&self.keyframes)
    }

    /// The rectangle at `t`.
    pub fn rect_at(&self, t: f64) -> Rect {
        mask::keyed_rect(self.keys(), t)
    }

    /// Puts it at `rect` at time `t`: with motion the keyframe near `t` changes or one is added
    /// there; without, it is simply there all along. Returns whether anything changed.
    pub fn set_rect(&mut self, t: f64, rect: Rect, tolerance: f64) -> bool {
        let before = self.keyframes.clone();
        if self.motion {
            mask::set_key(&mut self.keyframes, t, rect, tolerance);
        } else {
            let kt = self.keyframes.first().map_or(self.at, |k| k.t);
            self.keyframes = vec![MaskKey::at(kt, rect.clamped())];
        }
        self.keyframes != before
    }

    /// Keyframes sorted, rectangles inside the picture, numbers in range.
    pub fn normalise(&mut self) {
        mask::normalise_keys(&mut self.keyframes);
        if self.keyframes.is_empty() {
            self.keyframes = vec![MaskKey::at(self.at, default_rect(16.0 / 9.0, 16.0 / 9.0))];
        }
        self.opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.radius = if self.radius.is_finite() {
            self.radius.clamp(0.0, MAX_RADIUS)
        } else {
            0.0
        };
        if let Some(b) = &mut self.border
            && (!b.width.is_finite() || b.width <= 0.0)
        {
            self.border = None;
        }
    }

    /// The span its linked sound clip takes: `(at, source_in, source_out)` of the clip, the
    /// file's sound lined up with its picture. `None` when the file has no sound there.
    pub fn audio_span(&self) -> Option<(f64, f64, f64)> {
        if !self.media.has_audio {
            return None;
        }
        let off = self.media.audio_offset;
        let source_in = (self.source_in - off).max(0.0);
        let at = self.at + (source_in + off - self.source_in);
        let source_out = self.source_out - off;
        (source_out - source_in >= crate::audio::MIN_PIECE * 10.0)
            .then_some((at, source_in, source_out))
    }
}

/// A rectangle for an overlay whose picture is `overlay_aspect` (width over height) on a main
/// picture of `main_aspect`: [`DEFAULT_WIDTH`] of the width (less when it would be taller than
/// most of the picture), its picture's own proportions, in the bottom right corner.
pub fn default_rect(main_aspect: f64, overlay_aspect: f64) -> Rect {
    preset_rect(Preset::BottomRight, main_aspect, overlay_aspect)
}

/// The places the inspector offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Full,
    LeftHalf,
    RightHalf,
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
}

impl Preset {
    /// From the window's code (0 full, 1 left half, 2 right half, 3 bottom right, 4 bottom left,
    /// 5 top right, 6 top left).
    pub fn from_code(code: i32) -> Option<Preset> {
        Some(match code {
            0 => Preset::Full,
            1 => Preset::LeftHalf,
            2 => Preset::RightHalf,
            3 => Preset::BottomRight,
            4 => Preset::BottomLeft,
            5 => Preset::TopRight,
            6 => Preset::TopLeft,
            _ => return None,
        })
    }
}

/// The rectangle of `preset` for an overlay of `overlay_aspect` on a picture of `main_aspect`.
/// The full picture and the halves are fixed; the corners keep the overlay's proportions.
pub fn preset_rect(preset: Preset, main_aspect: f64, overlay_aspect: f64) -> Rect {
    let sane = |a: f64| {
        if a.is_finite() && a > 0.0 {
            a
        } else {
            16.0 / 9.0
        }
    };
    let (ma, oa) = (sane(main_aspect), sane(overlay_aspect));
    match preset {
        Preset::Full => return Rect::new(0.0, 0.0, 1.0, 1.0),
        Preset::LeftHalf => return Rect::new(0.0, 0.0, 0.5, 1.0),
        Preset::RightHalf => return Rect::new(0.5, 0.0, 0.5, 1.0),
        _ => {}
    }
    // Width and height as fractions of the picture's own: same pixels of margin on both sides.
    let mut w = DEFAULT_WIDTH;
    let mut h = w * ma / oa;
    let max_h = 1.0 - 2.0 * MARGIN * ma;
    if h > max_h {
        h = max_h;
        w = h * oa / ma;
    }
    let (mx, my) = (MARGIN, MARGIN * ma);
    let (left, top) = (mx, my);
    let (right, bottom) = (1.0 - w - mx, 1.0 - h - my);
    let (x, y) = match preset {
        Preset::BottomLeft => (left, bottom),
        Preset::TopRight => (right, top),
        Preset::TopLeft => (left, top),
        _ => (right, bottom),
    };
    Rect::new(x, y, w, h).clamped()
}

// ---- the list and its links to the sound ----

/// A new overlay id.
pub fn next_id(list: &[OverlayClip]) -> u64 {
    list.iter().map(|o| o.id).max().map_or(1, |m| m + 1)
}

/// The lowest lane with nothing over `[at, end)` (but `except`).
pub fn free_lane(list: &[OverlayClip], at: f64, end: f64, except: Option<u64>) -> u32 {
    let mut lane = 0;
    loop {
        let busy = list.iter().any(|o| {
            o.lane == lane && Some(o.id) != except && o.at < end - 1e-9 && o.end() > at + 1e-9
        });
        if !busy {
            return lane;
        }
        lane += 1;
    }
}

/// How many lanes the overlays use (the highest lane plus one; 0 with none).
pub fn lane_count(list: &[OverlayClip]) -> u32 {
    list.iter().map(|o| o.lane + 1).max().unwrap_or(0)
}

/// Adds `clip` with a fresh id on the lowest free lane, and its sound (a clip that is mixed in,
/// on the first sound track free over its span) when `with_sound` and the file has any. Returns
/// its id.
pub fn add(
    list: &mut Vec<OverlayClip>,
    audio: &mut AudioTimeline,
    mut clip: OverlayClip,
    with_sound: bool,
) -> u64 {
    clip.id = next_id(list);
    clip.lane = free_lane(list, clip.at, clip.end(), None);
    clip.normalise();
    clip.audio = None;
    let id = clip.id;
    list.push(clip);
    if with_sound {
        set_sound(list, audio, id, true);
    }
    id
}

pub fn get(list: &[OverlayClip], id: u64) -> Option<&OverlayClip> {
    list.iter().find(|o| o.id == id)
}

pub fn get_mut(list: &mut [OverlayClip], id: u64) -> Option<&mut OverlayClip> {
    list.iter_mut().find(|o| o.id == id)
}

/// Whether the overlay's sound is heard through a clip that still exists.
pub fn has_sound(o: &OverlayClip, audio: &AudioTimeline) -> bool {
    o.audio.is_some_and(|id| audio.clip(id).is_some())
}

/// Lines the linked sound clip of overlay `id` up with it again (after a move or a trim).
pub fn sync_audio(list: &[OverlayClip], audio: &mut AudioTimeline, id: u64) -> bool {
    let Some(o) = get(list, id) else {
        return false;
    };
    let Some(cid) = o.audio else {
        return false;
    };
    let span = o.audio_span();
    let Some(c) = audio.clip_mut(cid) else {
        return false;
    };
    let Some((at, a, b)) = span else {
        return false;
    };
    let changed = (c.at - at).abs() > 1e-9
        || (c.source_in - a).abs() > 1e-9
        || (c.source_out - b).abs() > 1e-9;
    c.at = at;
    c.source_in = a;
    c.source_out = b;
    changed
}

/// Its sound on (a linked clip, made when missing) or off (the clip removed). `false` when
/// nothing changed or the file has no sound.
pub fn set_sound(list: &mut [OverlayClip], audio: &mut AudioTimeline, id: u64, on: bool) -> bool {
    let Some(o) = get(list, id) else {
        return false;
    };
    let linked = has_sound(o, audio);
    if on == linked {
        return false;
    }
    if !on {
        let cid = o.audio;
        if let Some(o) = get_mut(list, id) {
            o.audio = None;
        }
        return cid.is_some_and(|c| audio.remove(c));
    }
    let Some((at, a, b)) = o.audio_span() else {
        return false;
    };
    let mut clip = AudioClip::new(
        o.file.clone(),
        o.media.duration.max(b),
        at,
        ClipKind::Imported,
    );
    clip.mode = ClipMode::Mix;
    clip.source_in = a;
    clip.source_out = b;
    clip.file_secs = (o.media.duration - o.media.audio_offset).max(0.0);
    let cid = audio.place(clip, None);
    if let Some(o) = get_mut(list, id) {
        o.audio = Some(cid);
    }
    true
}

/// Removes overlay `id` and its sound clip.
pub fn remove(list: &mut Vec<OverlayClip>, audio: &mut AudioTimeline, id: u64) -> bool {
    let Some(i) = list.iter().position(|o| o.id == id) else {
        return false;
    };
    let o = list.remove(i);
    if let Some(cid) = o.audio {
        audio.remove(cid);
    }
    true
}

/// Moves overlay `id` (keyframes, sound and all) so it starts at `at` (not before 0).
pub fn move_to(list: &mut [OverlayClip], audio: &mut AudioTimeline, id: u64, at: f64) -> bool {
    let Some(o) = get_mut(list, id) else {
        return false;
    };
    let at = at.max(0.0);
    let dt = at - o.at;
    if !dt.is_finite() || dt.abs() < 1e-9 {
        return false;
    }
    o.at = at;
    for k in &mut o.keyframes {
        k.t += dt;
    }
    sync_audio(list, audio, id);
    true
}

/// Moves overlay `id`'s start edge to `t` on the timeline, its end staying where it is: the used
/// part of the file starts later or earlier, within the file.
pub fn trim_start(list: &mut [OverlayClip], audio: &mut AudioTimeline, id: u64, t: f64) -> bool {
    let Some(o) = get_mut(list, id) else {
        return false;
    };
    let lo = (-o.source_in).max(-o.at);
    let hi = o.len() - MIN_LEN;
    if hi < lo {
        return false;
    }
    let by = (t - o.at).clamp(lo, hi);
    if !by.is_finite() || by.abs() < 1e-9 {
        return false;
    }
    o.at += by;
    o.source_in += by;
    sync_audio(list, audio, id);
    true
}

/// Moves overlay `id`'s end edge to `t` on the timeline (within the file when its length is
/// known).
pub fn trim_end(list: &mut [OverlayClip], audio: &mut AudioTimeline, id: u64, t: f64) -> bool {
    let Some(o) = get_mut(list, id) else {
        return false;
    };
    let mut out = o.source_in + (t - o.at);
    if o.media.duration > 0.0 {
        out = out.min(o.media.duration);
    }
    out = out.max(o.source_in + MIN_LEN);
    if !out.is_finite() || (out - o.source_out).abs() < 1e-9 {
        return false;
    }
    o.source_out = out;
    sync_audio(list, audio, id);
    true
}

/// Puts overlay `id` on `lane` (a higher lane is drawn over a lower one).
pub fn set_lane(list: &mut [OverlayClip], id: u64, lane: u32) -> bool {
    match get_mut(list, id) {
        Some(o) if o.lane != lane => {
            o.lane = lane;
            true
        }
        _ => false,
    }
}

/// Forgets links to sound clips that were deleted. `true` when one was.
pub fn drop_dead_links(list: &mut [OverlayClip], audio: &AudioTimeline) -> bool {
    let mut changed = false;
    for o in list.iter_mut() {
        if o.audio.is_some_and(|id| audio.clip(id).is_none()) {
            o.audio = None;
            changed = true;
        }
    }
    changed
}

/// The list in drawing order: lane by lane from the lowest, in list order within a lane.
pub fn drawing_order(list: &[OverlayClip]) -> Vec<&OverlayClip> {
    let mut v: Vec<&OverlayClip> = list.iter().filter(|o| o.is_valid()).collect();
    v.sort_by_key(|o| o.lane);
    v
}

/// Where the last overlay ends on the timeline (0 with none).
pub fn picture_end(list: &[OverlayClip]) -> f64 {
    list.iter()
        .filter(|o| o.is_valid())
        .map(OverlayClip::end)
        .filter(|e| e.is_finite())
        .fold(0.0, f64::max)
}

/// This list with every file as an absolute path (relative ones taken against `video_dir`).
pub fn resolved(list: &[OverlayClip], video_dir: &Path) -> Vec<OverlayClip> {
    list.iter()
        .map(|o| OverlayClip {
            file: o.resolved(video_dir),
            ..o.clone()
        })
        .collect()
}

// ---- the edit file ----

/// The overlays remembered in `sc`, those this build can read.
pub fn read(sc: &Sidecar) -> Vec<OverlayClip> {
    read_extra(&sc.extra)
}

/// [`read`] from a sidecar's fields.
pub fn read_extra(extra: &Map<String, Value>) -> Vec<OverlayClip> {
    let Some(items) = extra
        .get(KEY)
        .and_then(|b| b.get("items"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| serde_json::from_value::<OverlayClip>(v.clone()).ok())
        .filter(OverlayClip::is_valid)
        .map(|mut o| {
            o.normalise();
            o
        })
        .collect()
}

/// Writes `list` into the sidecar's fields, keeping the items this build cannot read and the
/// block's other fields. No overlays and nothing kept removes the key; a value under the key
/// that is not a block of this kind is left as it is when there is nothing to write.
pub fn write_extra(extra: &mut Map<String, Value>, list: &[OverlayClip]) {
    let mut block = match extra.get(KEY) {
        Some(Value::Object(m)) => m.clone(),
        Some(_) if list.is_empty() => return,
        _ => Map::new(),
    };
    let unknown: Vec<Value> = block
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|v| {
                    serde_json::from_value::<OverlayClip>((*v).clone())
                        .ok()
                        .is_none_or(|o| !o.is_valid())
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if list.is_empty() && unknown.is_empty() {
        extra.remove(KEY);
        return;
    }
    let mut items: Vec<Value> = list
        .iter()
        .filter_map(|o| serde_json::to_value(o).ok())
        .collect();
    items.extend(unknown);
    let version = block
        .get("version")
        .and_then(Value::as_u64)
        .map_or(VERSION, |v| (v as u32).max(VERSION));
    block.insert("version".into(), Value::from(version));
    block.insert("items".into(), Value::Array(items));
    extra.insert(KEY.into(), Value::Object(block));
}

#[cfg(test)]
mod tests;
