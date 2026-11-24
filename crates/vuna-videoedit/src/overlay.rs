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
//! as a mask's ([`crate::mask::Rect`]). It moves and changes size with keyframes, as a mask does
//! ([`crate::keyframe`]), when [`OverlayClip::motion`] is on; otherwise its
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
pub mod style;
mod text;

pub use text::{Align, MAX_CHARS, MAX_SIZE, MIN_SIZE, Outline, Plate, Shadow, TextSpec};

pub use filter::{
    PREVIEW_LEAD, PreviewTrack, Source, labelled_chain, preview_graph, preview_tracks,
};

use crate::audio::{AudioClip, AudioTimeline, ClipKind, ClipMode};
use crate::edl::Layers;
use crate::keyframe::{self, MaskKey, Rect};
use crate::lane::{self, get, get_mut};
use crate::sidecar;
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

/// What an overlay shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Content {
    /// A still picture from a file (a screenshot, a logo, a photo): shown for as long as the
    /// overlay lasts. Its own transparency is kept.
    Image,
    /// Words (the overlay's [`OverlayClip::text`]), drawn to a picture with a transparent
    /// background by the app, which keeps the file in [`OverlayClip::file`].
    Text,
    /// A video file (also what a kind this build does not know reads as).
    #[default]
    #[serde(other)]
    Video,
}

impl Content {
    /// A single picture shown for a while: an image or a text.
    pub fn is_still(self) -> bool {
        self != Content::Video
    }

    fn is_video(&self) -> bool {
        *self == Content::Video
    }
}

/// The part of the overlay's picture that is left, as fractions cut off each side (the picture
/// as shown: a turned video is cropped after it was turned upright).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    #[serde(default)]
    pub left: f64,
    #[serde(default)]
    pub top: f64,
    #[serde(default)]
    pub right: f64,
    #[serde(default)]
    pub bottom: f64,
}

/// The most that can be cut off from one side, and the least that is left across.
pub const MAX_CROP: f64 = 0.9;
pub const MIN_LEFT: f64 = 0.05;

impl Crop {
    pub fn is_none(&self) -> bool {
        self.left <= 0.0 && self.top <= 0.0 && self.right <= 0.0 && self.bottom <= 0.0
    }

    /// The part left, as fractions of the whole: width and height.
    pub fn kept(&self) -> (f64, f64) {
        (
            (1.0 - self.left - self.right).max(MIN_LEFT),
            (1.0 - self.top - self.bottom).max(MIN_LEFT),
        )
    }

    /// Each side from 0 to [`MAX_CROP`], and at least [`MIN_LEFT`] left across and down.
    pub fn normalise(&mut self) {
        let side = |v: f64| {
            if v.is_finite() {
                v.clamp(0.0, MAX_CROP)
            } else {
                0.0
            }
        };
        self.left = side(self.left);
        self.top = side(self.top);
        self.right = side(self.right);
        self.bottom = side(self.bottom);
        if self.left + self.right > 1.0 - MIN_LEFT {
            let k = (1.0 - MIN_LEFT) / (self.left + self.right);
            self.left *= k;
            self.right *= k;
        }
        if self.top + self.bottom > 1.0 - MIN_LEFT {
            let k = (1.0 - MIN_LEFT) / (self.top + self.bottom);
            self.top *= k;
            self.bottom *= k;
        }
    }
}

/// How an overlay comes in and goes out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnimKind {
    /// Fades in or out.
    Fade,
    /// Moves a little way up while it comes in (or goes out).
    Up,
    Down,
    Left,
    Right,
    /// Grows from a little smaller (or shrinks to it).
    Zoom,
    /// It is simply there (also what a kind this build does not know reads as).
    #[default]
    #[serde(other)]
    None,
}

impl AnimKind {
    /// From the window's code (0 none, 1 fade, 2 up, 3 down, 4 left, 5 right, 6 zoom).
    pub fn from_code(code: i32) -> AnimKind {
        match code {
            1 => AnimKind::Fade,
            2 => AnimKind::Up,
            3 => AnimKind::Down,
            4 => AnimKind::Left,
            5 => AnimKind::Right,
            6 => AnimKind::Zoom,
            _ => AnimKind::None,
        }
    }

    pub fn code(self) -> i32 {
        match self {
            AnimKind::None => 0,
            AnimKind::Fade => 1,
            AnimKind::Up => 2,
            AnimKind::Down => 3,
            AnimKind::Left => 4,
            AnimKind::Right => 5,
            AnimKind::Zoom => 6,
        }
    }
}

fn default_anim_secs() -> f64 {
    0.5
}

/// The way an overlay comes in and goes out: its kind and how long it takes, each.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anim {
    #[serde(default)]
    pub enter: AnimKind,
    #[serde(default)]
    pub exit: AnimKind,
    #[serde(default = "default_anim_secs")]
    pub enter_secs: f64,
    #[serde(default = "default_anim_secs")]
    pub exit_secs: f64,
}

impl Default for Anim {
    fn default() -> Self {
        Anim {
            enter: AnimKind::None,
            exit: AnimKind::None,
            enter_secs: default_anim_secs(),
            exit_secs: default_anim_secs(),
        }
    }
}

/// The longest an animation takes.
pub const MAX_ANIM_SECS: f64 = 5.0;
/// The shortest.
pub const MIN_ANIM_SECS: f64 = 0.1;

impl Anim {
    /// No animation at either end.
    pub fn is_none(&self) -> bool {
        self.enter == AnimKind::None && self.exit == AnimKind::None
    }

    /// Whether it comes in or goes out by fading.
    pub fn fades(&self) -> bool {
        self.enter == AnimKind::Fade || self.exit == AnimKind::Fade
    }

    /// Whether it moves or changes size (not only fades).
    pub fn moves(&self) -> bool {
        let m = |k: AnimKind| !matches!(k, AnimKind::None | AnimKind::Fade);
        m(self.enter) || m(self.exit)
    }

    /// The times in range, and none longer than half the overlay each (the two together never
    /// overlap).
    pub fn normalise(&mut self, len: f64) {
        let max = MAX_ANIM_SECS.min((len * 0.5).max(MIN_ANIM_SECS));
        let fix = |v: f64| {
            if v.is_finite() {
                v.clamp(MIN_ANIM_SECS, max)
            } else {
                default_anim_secs().min(max)
            }
        };
        self.enter_secs = fix(self.enter_secs);
        self.exit_secs = fix(self.exit_secs);
    }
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
        crate::mask::quarter_turns(Some(self.rotation))
    }

    /// The picture as shown, pixels.
    pub fn display_size(&self) -> (u32, u32) {
        crate::mask::turned_size(self.width, self.height, self.quarter_turns())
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
    #[serde(default, deserialize_with = "crate::lane::tolerant")]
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
    /// What it shows: a video (the default), an image, a text.
    #[serde(default, skip_serializing_if = "Content::is_video")]
    pub content: Content,
    /// The words of a text overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextSpec>,
    /// The part of its picture that shows.
    #[serde(default, skip_serializing_if = "Crop::is_none")]
    pub crop: Crop,
    /// How it comes in and goes out.
    #[serde(default, skip_serializing_if = "Anim::is_none")]
    pub anim: Anim,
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
            content: Content::Video,
            text: None,
            crop: Crop::default(),
            anim: Anim::default(),
            extra: Map::new(),
        }
    }

    /// A still picture of `file` for `len` seconds from `at`, in `rect`. `media` is its size
    /// ([`OverlayMedia::width`] and `height`); its length and sound are none.
    pub fn image(
        file: impl Into<PathBuf>,
        media: OverlayMedia,
        at: f64,
        len: f64,
        rect: Rect,
    ) -> Self {
        let media = OverlayMedia {
            duration: 0.0,
            start: 0.0,
            has_audio: false,
            audio_offset: 0.0,
            ..media
        };
        let mut o = OverlayClip::new(file, media, at, len, rect);
        o.content = Content::Image;
        o.source_out = len.max(MIN_LEN);
        o
    }

    /// A text for `len` seconds from `at`. Its picture is not drawn yet: the app draws it and
    /// puts its file and size in (`media`).
    pub fn text(spec: TextSpec, at: f64, len: f64, rect: Rect) -> Self {
        let mut o = OverlayClip::image("", OverlayMedia::default(), at, len, rect);
        o.content = Content::Text;
        o.text = Some(spec);
        o
    }

    pub fn is_still(&self) -> bool {
        self.content.is_still()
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
            && keyframe::valid(&self.keyframes)
            && (self.content == Content::Text && self.text.is_some()
                || self.media.width > 0 && self.media.height > 0)
    }

    /// Valid and ready to be drawn: a text has its picture made (a size, a file) and shows
    /// something.
    pub fn is_drawable(&self) -> bool {
        self.is_valid()
            && (self.content != Content::Text
                || self.media.width > 0
                    && self.media.height > 0
                    && !self.file.as_os_str().is_empty()
                    && self.text.as_ref().is_some_and(TextSpec::is_drawable))
    }

    /// The file's path, a relative one taken against `video_dir`.
    pub fn resolved(&self, video_dir: &Path) -> PathBuf {
        crate::portable_path::resolve(&self.file, video_dir)
    }

    fn placed(&mut self) -> crate::span::Placed<'_> {
        crate::span::Placed {
            at: &mut self.at,
            source_in: &mut self.source_in,
            source_out: &mut self.source_out,
            file_len: self.media.duration,
            min_len: MIN_LEN,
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
        self.motion && keyframe::moves(&self.keyframes)
    }

    /// The rectangle at `t`.
    pub fn rect_at(&self, t: f64) -> Rect {
        keyframe::rect_at(self.keys(), t)
    }

    /// Puts it at `rect` at time `t`: with motion the keyframe near `t` changes or one is added
    /// there; without, it is simply there all along. Returns whether anything changed.
    pub fn set_rect(&mut self, t: f64, rect: Rect, tolerance: f64) -> bool {
        let before = self.keyframes.clone();
        if self.motion {
            keyframe::set(&mut self.keyframes, t, rect, tolerance);
        } else {
            let kt = self.keyframes.first().map_or(self.at, |k| k.t);
            self.keyframes = vec![MaskKey::at(kt, rect.clamped())];
        }
        self.keyframes != before
    }

    /// Keyframes sorted, rectangles inside the picture, numbers in range.
    pub fn normalise(&mut self) {
        keyframe::normalise(&mut self.keyframes);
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
        self.crop.normalise();
        let len = self.len();
        self.anim.normalise(len);
        if let Some(t) = &mut self.text {
            t.normalise();
        }
    }

    /// The picture's width over height as shown, once cropped.
    pub fn shown_aspect(&self) -> f64 {
        let (kw, kh) = self.crop.kept();
        self.media.aspect() * kw / kh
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

impl crate::lane::OnLane for OverlayClip {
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
        (self.at, self.end())
    }
}

/// Adds `clip` with a fresh id on the lowest free lane, and its sound (a clip that is mixed in,
/// on the first sound track free over its span) when `with_sound` and the file has any. Returns
/// its id.
pub fn add(l: &mut Layers, mut clip: OverlayClip, with_sound: bool) -> u64 {
    clip.id = lane::next_id(&l.overlays);
    clip.lane = lane::free_lane(&l.overlays, (clip.at, clip.end()), 0, None);
    clip.normalise();
    clip.audio = None;
    let id = clip.id;
    l.overlays.push(clip);
    if with_sound {
        set_sound(l, id, true);
    }
    id
}

/// Whether the overlay's sound is heard through a clip that still exists.
pub fn has_sound(o: &OverlayClip, audio: &AudioTimeline) -> bool {
    o.audio.is_some_and(|id| audio.clip(id).is_some())
}

/// Lines the linked sound clip of overlay `id` up with it again (after a move or a trim).
fn sync_audio(l: &mut Layers, id: u64) {
    let Some(o) = get(&l.overlays, id) else {
        return;
    };
    if let (Some(cid), Some((at, a, b))) = (o.audio, o.audio_span())
        && let Some(c) = l.audio.clip_mut(cid)
    {
        (c.at, c.source_in, c.source_out) = (at, a, b);
    }
}

/// Its sound on (a linked clip, made when missing) or off (the clip removed). `false` when
/// nothing changed or the file has no sound.
pub fn set_sound(l: &mut Layers, id: u64, on: bool) -> bool {
    let Some(o) = get(&l.overlays, id) else {
        return false;
    };
    if on == has_sound(o, &l.audio) {
        return false;
    }
    let cid = if on {
        let Some((at, a, b)) = o.audio_span() else {
            return false;
        };
        let mut clip = AudioClip::new(
            o.file.clone(),
            (o.media.duration - o.media.audio_offset).max(0.0),
            at,
            ClipKind::Imported,
        );
        clip.mode = ClipMode::Mix;
        (clip.source_in, clip.source_out) = (a, b);
        Some(l.audio.place(clip, None))
    } else {
        o.audio.map(|c| l.audio.remove(c));
        None
    };
    if let Some(o) = get_mut(&mut l.overlays, id) {
        o.audio = cid;
    }
    true
}

/// Removes overlay `id` and its sound clip.
pub fn remove(l: &mut Layers, id: u64) -> bool {
    let Some(i) = l.overlays.iter().position(|o| o.id == id) else {
        return false;
    };
    if let Some(cid) = l.overlays.remove(i).audio {
        l.audio.remove(cid);
    }
    true
}

/// Moves overlay `id` (keyframes, sound and all) so it starts at `at` (not before 0).
pub fn move_to(l: &mut Layers, id: u64, at: f64) -> bool {
    let Some(o) = get_mut(&mut l.overlays, id) else {
        return false;
    };
    let dt = at.max(0.0) - o.at;
    if !dt.is_finite() || dt.abs() < 1e-9 {
        return false;
    }
    o.at += dt;
    keyframe::shift(&mut o.keyframes, dt);
    sync_audio(l, id);
    true
}

/// Moves overlay `id`'s edges to `start` and `end` on the timeline: the used part of the file
/// starts or ends later or earlier, within the file (when its length is known).
pub fn trim(l: &mut Layers, id: u64, start: f64, end: f64) -> bool {
    let Some(o) = get_mut(&mut l.overlays, id) else {
        return false;
    };
    let a = o.placed().trim_start(start);
    let b = o.placed().trim_end(end);
    if a || b {
        sync_audio(l, id);
    }
    a || b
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
    let mut v: Vec<&OverlayClip> = list.iter().filter(|o| o.is_drawable()).collect();
    v.sort_by_key(|o| o.lane);
    v
}

/// Where the last overlay ends on the timeline (0 with none).
pub fn picture_end(list: &[OverlayClip]) -> f64 {
    list.iter()
        .filter(|o| o.is_drawable())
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

/// The overlay as this build reads `item`, when it can show it.
fn parse(item: &Value) -> Option<OverlayClip> {
    serde_json::from_value::<OverlayClip>(item.clone())
        .ok()
        .filter(OverlayClip::is_valid)
}

/// The overlays remembered in a sidecar's fields, those this build can read.
pub fn read(extra: &Map<String, Value>) -> Vec<OverlayClip> {
    sidecar::block_items(extra, KEY)
        .iter()
        .filter_map(parse)
        .map(|mut o| {
            o.normalise();
            o
        })
        .collect()
}

/// Writes `list` into the sidecar's fields, keeping the items this build cannot read and the
/// block's other fields.
pub fn write(extra: &mut Map<String, Value>, list: &[OverlayClip]) {
    let items = list
        .iter()
        .filter_map(|o| serde_json::to_value(o).ok())
        .collect();
    sidecar::write_block(extra, KEY, VERSION, items, |v| parse(v).is_none());
}

#[cfg(test)]
mod tests;
