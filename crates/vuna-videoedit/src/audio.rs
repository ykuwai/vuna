//! The sound of an edit: the original audio of the video plus clips laid on the *source*
//! timeline (media seconds, as the edit list's segments). Recorded takes and imported files are
//! clips alike. Cuts of the [`crate::EditList`] apply on top: the export mixes this timeline and
//! then cuts and joins it exactly like the picture.
//!
//! Tracks, as in any editor: the *Original* track (the video's own sound, [`OriginalAudio`],
//! always there and never deleted) and any number of clip tracks ([`Track`]) under it, each
//! with its own name, mute, solo and volume. Every clip sits on one track ([`AudioClip::track`]).
//! The rules, the same for the export, the preview and the strip's drawing:
//!
//! - **Tracks add.** What is heard is the sum of every track that is heard.
//! - **Solo.** When any track (the Original included) is soloed, only the soloed tracks are
//!   heard; otherwise every track that is not muted is. A track that is not heard is off: its
//!   clips neither sound nor silence anything.
//! - **One track, one sound at a time.** Where two clips of one track overlap, the later one in
//!   [`AudioTimeline::clips`] (the newer, or the one dragged last) is heard and the earlier one
//!   is cut under it, whatever their modes ([`AudioTimeline::covered`]).
//! - **Replace.** A clip in [`ClipMode::Replace`] silences the *Original* track where it is heard
//!   (a re-recorded sentence); a clip in [`ClipMode::Mix`] leaves it (music, a remark). Clips on
//!   other tracks are never silenced by it.
//! - **Volume.** A clip's volume and its track's add up (in dB).
//! - A muted clip is off too, so muting a take brings back what it cut.
//!
//! [`AudioTimeline::pieces`] resolves this into the stretches that are heard, which both the
//! export and the preview render from ([`crate::ffmpeg`]); it is pure and unit tested.
//!
//! Files from before tracks existed have clips without one: [`AudioTimeline::normalize`] puts
//! them on a first track (as [`EditList::with_audio`](crate::EditList::with_audio) reads them).
//! A dropped file or a new take goes to the first track free over its span, or a new one
//! ([`AudioTimeline::place`]).

mod track;

use track::kind_of;
pub use track::{Track, TrackKind};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// Pieces shorter than this (seconds) are left out: inaudible and only clutter the graph.
pub const MIN_PIECE: f64 = 0.001;
/// A short fade where a layer is cut by a clip on top of it, or where a clip begins or ends, so
/// the edge does not click. Applied inside the audible piece, so a replaced span stays silent.
pub const EDGE_FADE: f64 = 0.005;
/// Gains are kept in this range (dB).
pub const GAIN_RANGE: (f64, f64) = (-60.0, 24.0);

/// The loudest volume the window offers, in percent (100 is the sound as it is; 200 is +6 dB).
pub const MAX_PERCENT: f64 = 200.0;

/// A volume in percent (100 = unchanged) as decibels: `20 * log10(p / 100)`. 0 percent is silent,
/// which the model keeps as its lowest gain.
pub fn percent_to_db(percent: f64) -> f64 {
    if !percent.is_finite() || percent <= 0.0 {
        return GAIN_RANGE.0;
    }
    (20.0 * (percent / 100.0).log10()).clamp(GAIN_RANGE.0, GAIN_RANGE.1)
}

/// Whether a gain (dB) is silence: the lowest gain (0 percent) and below. Such a layer is left
/// out of the mix altogether rather than played at -60 dB (which is audible).
pub fn is_silent(db: f64) -> bool {
    db.is_finite() && db <= GAIN_RANGE.0 + 1e-6
}

/// Decibels as a volume in percent; the lowest gain (and below) is 0.
pub fn db_to_percent(db: f64) -> f64 {
    if !db.is_finite() || db <= GAIN_RANGE.0 + 1e-6 {
        return 0.0;
    }
    100.0 * 10f64.powf(db / 20.0)
}

/// Where a clip comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipKind {
    /// Recorded in vuna from the microphone.
    Recording,
    /// A file the user brought (dropped onto the strip). Also what a kind this build does not
    /// know reads as.
    #[default]
    #[serde(other)]
    Imported,
}

/// How a clip meets the layers under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipMode {
    /// The clip is added on top (music, a remark over the original).
    Mix,
    /// The layers under the clip are silent for its span (a re-recorded sentence). Also what a
    /// mode this build does not know reads as.
    #[default]
    #[serde(other)]
    Replace,
}

/// One clip on the timeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    /// Unique within its timeline; never reused.
    pub id: u64,
    /// The audio file. Relative paths are relative to the video's folder (takes are kept that
    /// way so a folder can move); see [`AudioClip::resolved`].
    #[serde(with = "crate::portable_path")]
    pub file: PathBuf,
    /// The used part of the file, seconds from its start.
    pub source_in: f64,
    pub source_out: f64,
    /// Where `source_in` sits on the source video's timeline, media seconds.
    pub at: f64,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub muted: bool,
    /// Fades of the clip's own edges, seconds (an edge always gets at least [`EDGE_FADE`]).
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    #[serde(default)]
    pub kind: ClipKind,
    #[serde(default)]
    pub mode: ClipMode,
    /// The whole file's length, seconds, when known (0: unknown). Trimming never goes past it.
    #[serde(default)]
    pub file_secs: f64,
    /// The id of the [`Track`] it is on (0 in files from before tracks: see
    /// [`AudioTimeline::normalize`]).
    #[serde(default)]
    pub track: u64,
    /// Fields written by a newer vuna, kept as they are.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl AudioClip {
    /// A clip of the whole of `file` (`file_secs` long) at `at`.
    pub fn new(file: impl Into<PathBuf>, file_secs: f64, at: f64, kind: ClipKind) -> AudioClip {
        AudioClip {
            id: 0,
            file: file.into(),
            source_in: 0.0,
            source_out: file_secs.max(0.0),
            at,
            gain_db: 0.0,
            muted: false,
            fade_in: 0.0,
            fade_out: 0.0,
            kind,
            mode: ClipMode::Replace,
            file_secs: file_secs.max(0.0),
            track: 0,
            extra: Map::new(),
        }
    }

    /// The same clip on track `track`.
    pub fn on(mut self, track: u64) -> AudioClip {
        self.track = track;
        self
    }

    /// The length of the used part.
    pub fn len(&self) -> f64 {
        (self.source_out - self.source_in).max(0.0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() < MIN_PIECE
    }

    /// Where it ends on the timeline.
    pub fn end(&self) -> f64 {
        self.at + self.len()
    }

    /// The file's path, a relative one taken against `video_dir`.
    pub fn resolved(&self, video_dir: &Path) -> PathBuf {
        if self.file.is_absolute() {
            self.file.clone()
        } else {
            video_dir.join(&self.file)
        }
    }

    fn sane(&self) -> bool {
        [
            self.source_in,
            self.source_out,
            self.at,
            self.gain_db,
            self.fade_in,
            self.fade_out,
            self.file_secs,
        ]
        .iter()
        .all(|v| v.is_finite())
    }
}

/// The video's own sound: the *Original* track.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OriginalAudio {
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub muted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub solo: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The sound of an edit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioTimeline {
    #[serde(default)]
    pub original: OriginalAudio,
    /// The clip tracks, top to bottom as the strip shows them (the Original is above them).
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Older first: where clips of one track overlap, the later one is heard.
    #[serde(default)]
    pub clips: Vec<AudioClip>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A layer of the mix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Original,
    /// The clip at this position of [`AudioTimeline::clips`].
    Clip(usize),
}

/// A stretch of one layer that is heard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub layer: Layer,
    /// On the timeline, media seconds.
    pub from: f64,
    pub to: f64,
    /// Where `from` is in the layer's own time: media seconds for the original, seconds of the
    /// file for a clip.
    pub source_from: f64,
    pub gain_db: f64,
    /// Fades at the two ends, seconds (0: none), never longer than half the piece.
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Piece {
    pub fn len(&self) -> f64 {
        self.to - self.from
    }

    pub fn is_empty(&self) -> bool {
        self.len() < MIN_PIECE
    }
}

/// `spans` minus the union of `holes`; both lists of `(from, to)`, any order.
fn subtract(spans: &[(f64, f64)], holes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut holes: Vec<(f64, f64)> = holes.iter().copied().filter(|h| h.1 > h.0).collect();
    holes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    for &(a, b) in spans {
        let mut start = a;
        for &(h0, h1) in &holes {
            if h1 <= start || h0 >= b {
                continue;
            }
            if h0 > start {
                out.push((start, h0.min(b)));
            }
            start = start.max(h1);
            if start >= b {
                break;
            }
        }
        if start < b {
            out.push((start, b));
        }
    }
    out.retain(|(a, b)| b - a >= MIN_PIECE);
    out
}

fn clamp_gain(db: f64) -> f64 {
    if db.is_finite() {
        db.clamp(GAIN_RANGE.0, GAIN_RANGE.1)
    } else {
        0.0
    }
}

impl AudioTimeline {
    /// Whether exporting this sounds any different from the original: the original is not heard
    /// (muted, or another track soloed) or louder or softer, or a clip is heard.
    pub fn changes_sound(&self) -> bool {
        !self.original_heard()
            || self.original.gain_db.abs() > 1e-9
            || (0..self.clips.len()).any(|i| self.clip_heard(i))
    }

    /// Whether there is anything to remember (a muted clip counts, an empty track that was
    /// never changed does not).
    pub fn has_content(&self) -> bool {
        !self.clips.is_empty()
            || self.original.muted
            || self.original.solo
            || self.original.gain_db.abs() > 1e-9
            || self.tracks.iter().any(|t| !t.is_plain())
    }

    /// Whether any track, the Original included, is soloed.
    pub fn any_solo(&self) -> bool {
        self.original.solo || self.tracks.iter().any(|t| t.solo)
    }

    /// Whether the Original track is heard (see the module's rules).
    pub fn original_heard(&self) -> bool {
        if self.any_solo() {
            self.original.solo
        } else {
            !self.original.muted
        }
    }

    /// Whether the clip track `id` is heard. A track the list does not have (a clip not placed
    /// yet) is heard unless something is soloed.
    pub fn track_heard(&self, id: u64) -> bool {
        let solo = self.any_solo();
        match self.track(id) {
            Some(t) if solo => t.solo,
            Some(t) => !t.muted,
            None => !solo,
        }
    }

    /// A clip that takes part at all: not muted, not empty, sane numbers.
    fn clip_live(&self, i: usize) -> bool {
        let c = &self.clips[i];
        !c.muted && !c.is_empty() && c.sane()
    }

    /// Whether the clip at `i` is heard somewhere: it is live and its track is heard.
    pub fn clip_heard(&self, i: usize) -> bool {
        self.clip_live(i) && self.track_heard(self.clips[i].track)
    }

    /// Whether the clip at `i` is at 0 percent: its own volume, its track's, or both together at
    /// the lowest gain or below. It is in the mix as silence (a replacing clip still silences
    /// the original), and does not make the sound run on past the video (`tail::sound_end`).
    pub fn clip_silent(&self, i: usize) -> bool {
        let c = &self.clips[i];
        let track = self.track(c.track).map_or(0.0, |t| t.gain_db);
        is_silent(c.gain_db) || is_silent(track) || is_silent(c.gain_db + track)
    }

    /// The parts of the clip at `i` (timeline spans) cut by later clips of its track: the
    /// stretches where another clip of the same track is heard instead.
    pub fn covered(&self, i: usize) -> Vec<(f64, f64)> {
        let c = &self.clips[i];
        let holes: Vec<(f64, f64)> = (i + 1..self.clips.len())
            .filter(|&j| self.clips[j].track == c.track && self.clip_live(j))
            .map(|j| (self.clips[j].at, self.clips[j].end()))
            .collect();
        let spans = [(c.at, c.end())];
        let free = subtract(&spans, &holes);
        subtract(&spans, &free)
    }

    /// The parts of the clip at `i` that are its own (not cut by a later clip of its track),
    /// within `[0, duration)`. Empty when it is not heard.
    fn heard_spans(&self, i: usize, duration: f64) -> Vec<(f64, f64)> {
        if !self.clip_heard(i) {
            return Vec::new();
        }
        let c = &self.clips[i];
        let (a, b) = (c.at.max(0.0), c.end().min(duration));
        if b - a < MIN_PIECE {
            return Vec::new();
        }
        let holes: Vec<(f64, f64)> = (i + 1..self.clips.len())
            .filter(|&j| self.clips[j].track == c.track && self.clip_live(j))
            .map(|j| (self.clips[j].at, self.clips[j].end()))
            .collect();
        subtract(&[(a, b)], &holes)
    }

    /// Where the Original is silenced by replacing clips that are heard (timeline spans within
    /// `[0, duration)`, unsorted, possibly overlapping).
    pub fn silenced_original(&self, duration: f64) -> Vec<(f64, f64)> {
        (0..self.clips.len())
            .filter(|&i| self.clips[i].mode == ClipMode::Replace)
            .flat_map(|i| self.heard_spans(i, duration))
            .collect()
    }

    /// This timeline as far as the sound goes: names and other looks of the tracks blanked, so
    /// two timelines that sound the same compare equal (the preview's rendered mix is kept
    /// across a rename).
    pub fn sound_only(&self) -> AudioTimeline {
        let mut t = self.clone();
        for tr in &mut t.tracks {
            tr.name.clear();
            tr.number = 0;
            tr.kind = TrackKind::default();
            tr.extra.clear();
        }
        t
    }

    /// This timeline with every clip's file as an absolute path (relative ones taken against
    /// `video_dir`), for the planner and the renderer.
    pub fn resolved(&self, video_dir: &Path) -> AudioTimeline {
        let mut t = self.clone();
        for c in &mut t.clips {
            c.file = c.resolved(video_dir);
        }
        t
    }

    /// A new clip id.
    pub fn next_id(&self) -> u64 {
        self.clips.iter().map(|c| c.id).max().map_or(1, |m| m + 1)
    }

    /// Adds `clip` on top of the others with a fresh id, which is returned. A clip whose track
    /// the timeline does not have goes on the first track (made when there is none); see
    /// [`AudioTimeline::place`] for choosing a free one.
    pub fn add(&mut self, mut clip: AudioClip) -> u64 {
        clip.id = self.next_id();
        if self.track(clip.track).is_none() {
            clip.track = self.first_track(kind_of(&clip));
        }
        let id = clip.id;
        self.clips.push(clip);
        id
    }

    pub fn position(&self, id: u64) -> Option<usize> {
        self.clips.iter().position(|c| c.id == id)
    }

    pub fn clip(&self, id: u64) -> Option<&AudioClip> {
        self.clips.iter().find(|c| c.id == id)
    }

    pub fn clip_mut(&mut self, id: u64) -> Option<&mut AudioClip> {
        self.clips.iter_mut().find(|c| c.id == id)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let n = self.clips.len();
        self.clips.retain(|c| c.id != id);
        self.clips.len() != n
    }

    /// Moves a clip so it starts at `at` (not before 0). `false` when nothing changed.
    pub fn move_clip(&mut self, id: u64, at: f64) -> bool {
        let Some(c) = self.clip_mut(id) else {
            return false;
        };
        let at = at.max(0.0);
        if !at.is_finite() || (c.at - at).abs() < 1e-9 {
            return false;
        }
        c.at = at;
        true
    }

    /// Moves the clip's start edge to `t` on the timeline, keeping the rest where it is: the
    /// used part of the file starts later or earlier. Stays inside the file and leaves at least
    /// [`MIN_PIECE`] * 10.
    pub fn trim_start(&mut self, id: u64, t: f64) -> bool {
        let Some(c) = self.clip_mut(id) else {
            return false;
        };
        let min_len = MIN_PIECE * 10.0;
        // How far the edge moves on the timeline, as far as the file and the other edge allow.
        let lo = (-c.source_in).max(-c.at);
        let hi = c.len() - min_len;
        if hi < lo {
            return false;
        }
        let by = (t - c.at).clamp(lo, hi);
        if !by.is_finite() || by.abs() < 1e-9 {
            return false;
        }
        c.at += by;
        c.source_in += by;
        true
    }

    /// Moves the clip's end edge to `t` on the timeline (inside the file when its length is
    /// known).
    pub fn trim_end(&mut self, id: u64, t: f64) -> bool {
        let Some(c) = self.clip_mut(id) else {
            return false;
        };
        let min_len = MIN_PIECE * 10.0;
        let mut out = c.source_in + (t - c.at);
        if c.file_secs > 0.0 {
            out = out.min(c.file_secs);
        }
        out = out.max(c.source_in + min_len);
        if !out.is_finite() || (out - c.source_out).abs() < 1e-9 {
            return false;
        }
        c.source_out = out;
        true
    }

    pub fn set_muted(&mut self, id: u64, muted: bool) -> bool {
        match self.clip_mut(id) {
            Some(c) if c.muted != muted => {
                c.muted = muted;
                true
            }
            _ => false,
        }
    }

    pub fn set_mode(&mut self, id: u64, mode: ClipMode) -> bool {
        match self.clip_mut(id) {
            Some(c) if c.mode != mode => {
                c.mode = mode;
                true
            }
            _ => false,
        }
    }

    /// A clip's volume, dB (kept within [`GAIN_RANGE`]).
    pub fn set_gain(&mut self, id: u64, db: f64) -> bool {
        let db = clamp_gain(db);
        match self.clip_mut(id) {
            Some(c) if (c.gain_db - db).abs() > 1e-9 => {
                c.gain_db = db;
                true
            }
            _ => false,
        }
    }

    /// The original sound's volume, dB.
    pub fn set_original_gain(&mut self, db: f64) -> bool {
        let db = clamp_gain(db);
        if (self.original.gain_db - db).abs() <= 1e-9 {
            return false;
        }
        self.original.gain_db = db;
        true
    }

    pub fn set_original_muted(&mut self, muted: bool) -> bool {
        if self.original.muted == muted {
            return false;
        }
        self.original.muted = muted;
        true
    }

    /// The stretches that are heard, the Original first, then clip by clip, over
    /// `[0, duration)` (see the module's rules).
    pub fn pieces(&self, duration: f64) -> Vec<Piece> {
        let mut out = Vec::new();
        let fade_for = |edge_is_own: bool, own_fade: f64| {
            if edge_is_own {
                own_fade.max(EDGE_FADE)
            } else {
                EDGE_FADE
            }
        };
        // The original (at 0 percent: silent, left out).
        if self.original_heard() && duration > 0.0 && !is_silent(self.original.gain_db) {
            let gain = clamp_gain(self.original.gain_db);
            for (a, b) in subtract(&[(0.0, duration)], &self.silenced_original(duration)) {
                // The ends of the video need no fade; an edge made by a clip on top does.
                let fi = if a > MIN_PIECE { EDGE_FADE } else { 0.0 };
                let fo = if b < duration - MIN_PIECE {
                    EDGE_FADE
                } else {
                    0.0
                };
                out.push(Piece {
                    layer: Layer::Original,
                    from: a,
                    to: b,
                    source_from: a,
                    gain_db: gain,
                    fade_in: fi,
                    fade_out: fo,
                });
            }
        }
        // The clips. A clip at 0 percent, or on a track at 0 percent, is silent: no piece (it
        // still silences the original where it replaces it, `silenced_original`).
        for (i, c) in self.clips.iter().enumerate() {
            if self.clip_silent(i) {
                continue;
            }
            let gain = clamp_gain(c.gain_db + self.track(c.track).map_or(0.0, |t| t.gain_db));
            for (pa, pb) in self.heard_spans(i, duration) {
                let own_start = (pa - c.at).abs() < 1e-9;
                let own_end = (pb - c.end()).abs() < 1e-9;
                out.push(Piece {
                    layer: Layer::Clip(i),
                    from: pa,
                    to: pb,
                    source_from: c.source_in + (pa - c.at),
                    gain_db: gain,
                    fade_in: fade_for(own_start, c.fade_in),
                    fade_out: fade_for(own_end, c.fade_out),
                });
            }
        }
        for p in &mut out {
            let half = p.len() / 2.0;
            p.fade_in = p.fade_in.min(half);
            p.fade_out = p.fade_out.min(half);
        }
        out.retain(|p| !p.is_empty());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{GAIN_RANGE, MAX_PERCENT, db_to_percent, percent_to_db};

    #[test]
    fn percent_and_decibels_map_both_ways() {
        // 100 percent is the sound as it is, 200 is +6 dB, half is -6 dB.
        assert_eq!(percent_to_db(100.0), 0.0);
        assert!((percent_to_db(MAX_PERCENT) - 6.0206).abs() < 1e-3);
        assert!((percent_to_db(50.0) + 6.0206).abs() < 1e-3);
        assert_eq!(
            percent_to_db(0.0),
            GAIN_RANGE.0,
            "silent is the lowest gain"
        );
        assert_eq!(percent_to_db(-5.0), GAIN_RANGE.0);
        assert_eq!(percent_to_db(f64::NAN), GAIN_RANGE.0);
        assert_eq!(db_to_percent(GAIN_RANGE.0), 0.0);
        assert_eq!(db_to_percent(0.0), 100.0);
        // Every whole percent of the slider comes back as itself.
        for p in 1..=200 {
            let back = db_to_percent(percent_to_db(f64::from(p))).round();
            assert_eq!(back, f64::from(p), "{p}");
        }
        // A louder gain from an older edit reads as more than 200.
        assert_eq!(db_to_percent(12.0).round(), 398.0);
    }

    use super::*;

    fn clip(at: f64, len: f64, mode: ClipMode) -> AudioClip {
        let mut c = AudioClip::new("take.wav", len, at, ClipKind::Recording);
        c.mode = mode;
        c
    }

    fn spans(pieces: &[Piece], layer: Layer) -> Vec<(f64, f64)> {
        pieces
            .iter()
            .filter(|p| p.layer == layer)
            .map(|p| ((p.from * 1e6).round() / 1e6, (p.to * 1e6).round() / 1e6))
            .collect()
    }

    #[test]
    fn volumes_are_set_clamped_and_reach_the_pieces() {
        let mut t = AudioTimeline::default();
        let id = t.add(clip(2.0, 3.0, ClipMode::Mix));
        assert!(t.set_gain(id, 3.5));
        assert!(!t.set_gain(id, 3.5));
        assert!(!t.set_gain(99, 1.0));
        assert!(t.set_original_gain(-6.0));
        assert!(!t.set_original_gain(-6.0));
        let pieces = t.pieces(10.0);
        let of = |l: Layer| pieces.iter().find(|p| p.layer == l).unwrap().gain_db;
        assert_eq!(of(Layer::Original), -6.0);
        assert_eq!(of(Layer::Clip(0)), 3.5);
        // Out of range and not-a-number values are kept sane.
        t.set_gain(id, 500.0);
        assert_eq!(t.clip(id).unwrap().gain_db, GAIN_RANGE.1);
        t.set_gain(id, f64::NAN);
        assert_eq!(t.clip(id).unwrap().gain_db, 0.0);
        // A louder original alone is a change of the sound.
        let mut quiet = AudioTimeline::default();
        assert!(!quiet.changes_sound());
        quiet.set_original_gain(2.0);
        assert!(quiet.changes_sound());
    }

    #[test]
    fn subtraction_cuts_holes_out_of_spans() {
        assert_eq!(subtract(&[(0.0, 10.0)], &[]), vec![(0.0, 10.0)]);
        assert_eq!(
            subtract(&[(0.0, 10.0)], &[(6.0, 8.0), (2.0, 3.0)]),
            vec![(0.0, 2.0), (3.0, 6.0), (8.0, 10.0)]
        );
        // Overlapping holes, holes over the ends, a hole that covers everything.
        assert_eq!(
            subtract(
                &[(0.0, 10.0)],
                &[(2.0, 5.0), (4.0, 6.0), (-1.0, 1.0), (9.0, 12.0)]
            ),
            vec![(1.0, 2.0), (6.0, 9.0)]
        );
        assert!(subtract(&[(3.0, 4.0)], &[(0.0, 10.0)]).is_empty());
    }

    #[test]
    fn nothing_on_the_timeline_is_the_original_alone() {
        let t = AudioTimeline::default();
        assert!(!t.changes_sound());
        assert!(!t.has_content());
        let p = t.pieces(20.0);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].layer, Layer::Original);
        assert_eq!(
            (p[0].from, p[0].to, p[0].fade_in, p[0].fade_out),
            (0.0, 20.0, 0.0, 0.0)
        );
    }

    #[test]
    fn a_replacing_take_silences_the_original_for_its_span() {
        let mut t = AudioTimeline::default();
        let id = t.add(clip(5.0, 2.0, ClipMode::Replace));
        assert_eq!(id, 1);
        assert!(t.changes_sound());
        let p = t.pieces(20.0);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 5.0), (7.0, 20.0)]);
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(5.0, 7.0)]);
        // The original fades out before the take and in after it, never inside it.
        let o: Vec<&Piece> = p.iter().filter(|p| p.layer == Layer::Original).collect();
        assert_eq!((o[0].fade_in, o[0].fade_out), (0.0, EDGE_FADE));
        assert_eq!((o[1].fade_in, o[1].fade_out), (EDGE_FADE, 0.0));
        let c = p.iter().find(|p| p.layer == Layer::Clip(0)).unwrap();
        assert_eq!(c.source_from, 0.0);
    }

    #[test]
    fn a_mixed_clip_leaves_the_original_whole() {
        let mut t = AudioTimeline::default();
        t.add(clip(5.0, 2.0, ClipMode::Mix));
        let p = t.pieces(20.0);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 20.0)]);
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(5.0, 7.0)]);
    }

    #[test]
    fn on_one_track_a_newer_clip_cuts_older_ones_and_on_another_it_adds() {
        let mut t = AudioTimeline::default();
        t.add(clip(2.0, 6.0, ClipMode::Mix)); // music 2..8, on the first track
        t.add(clip(4.0, 1.0, ClipMode::Replace)); // a take 4..5 on the same track
        let p = t.pieces(20.0);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 4.0), (5.0, 20.0)]);
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(2.0, 4.0), (5.0, 8.0)]);
        assert_eq!(spans(&p, Layer::Clip(1)), vec![(4.0, 5.0)]);
        // The music's second piece starts 3 s into its file.
        let second = p
            .iter()
            .filter(|p| p.layer == Layer::Clip(0))
            .nth(1)
            .unwrap();
        assert!((second.source_from - 3.0).abs() < 1e-9);
        // A remark 5..9 on a track of its own is added to everything.
        let other = t.add_track(TrackKind::Voice, 1);
        t.add(clip(5.0, 4.0, ClipMode::Mix).on(other));
        let p = t.pieces(20.0);
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(2.0, 4.0), (5.0, 8.0)]);
        assert_eq!(spans(&p, Layer::Clip(2)), vec![(5.0, 9.0)]);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 4.0), (5.0, 20.0)]);
    }

    #[test]
    fn an_older_replace_under_a_newer_replace_is_cut_too() {
        let mut t = AudioTimeline::default();
        t.add(clip(2.0, 4.0, ClipMode::Replace)); // 2..6
        t.add(clip(5.0, 2.0, ClipMode::Replace)); // 5..7
        let p = t.pieces(10.0);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 2.0), (7.0, 10.0)]);
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(2.0, 5.0)]);
        assert_eq!(spans(&p, Layer::Clip(1)), vec![(5.0, 7.0)]);
    }

    #[test]
    fn a_muted_take_neither_sounds_nor_silences() {
        let mut t = AudioTimeline::default();
        let id = t.add(clip(5.0, 2.0, ClipMode::Replace));
        assert!(t.set_muted(id, true));
        assert!(!t.set_muted(id, true));
        assert!(!t.changes_sound());
        assert!(t.has_content());
        let p = t.pieces(20.0);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 20.0)]);
        assert!(spans(&p, Layer::Clip(0)).is_empty());
    }

    #[test]
    fn a_muted_original_leaves_only_the_clips() {
        let mut t = AudioTimeline::default();
        assert!(t.set_original_muted(true));
        assert!(t.changes_sound());
        t.add(clip(1.0, 1.0, ClipMode::Mix));
        let p = t.pieces(5.0);
        assert!(spans(&p, Layer::Original).is_empty());
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(1.0, 2.0)]);
    }

    #[test]
    fn a_clip_past_either_end_of_the_video_is_cut_there() {
        let mut t = AudioTimeline::default();
        let mut early = clip(-1.0, 3.0, ClipMode::Replace);
        early.source_in = 0.0;
        t.clips.push(early);
        t.clips.push(clip(9.0, 5.0, ClipMode::Replace));
        let p = t.pieces(10.0);
        assert_eq!(spans(&p, Layer::Original), vec![(2.0, 9.0)]);
        let first = p.iter().find(|p| p.layer == Layer::Clip(0)).unwrap();
        assert_eq!((first.from, first.to), (0.0, 2.0));
        // The second second of the file plays at 0.
        assert!((first.source_from - 1.0).abs() < 1e-9);
        assert_eq!(spans(&p, Layer::Clip(1)), vec![(9.0, 10.0)]);
        // Wholly outside: nothing.
        let mut t = AudioTimeline::default();
        t.add(clip(12.0, 1.0, ClipMode::Replace));
        assert!(spans(&t.pieces(10.0), Layer::Clip(0)).is_empty());
    }

    #[test]
    fn fades_never_exceed_half_a_piece_and_own_fades_are_kept() {
        let mut t = AudioTimeline::default();
        let mut c = clip(1.0, 0.004, ClipMode::Mix);
        c.fade_in = 1.0;
        t.clips.push(c);
        let mut c = clip(3.0, 2.0, ClipMode::Mix);
        c.fade_in = 0.3;
        t.clips.push(c);
        let p = t.pieces(10.0);
        let tiny = p.iter().find(|p| p.layer == Layer::Clip(0)).unwrap();
        assert!(tiny.fade_in <= 0.002 + 1e-12);
        let c = p.iter().find(|p| p.layer == Layer::Clip(1)).unwrap();
        assert_eq!((c.fade_in, c.fade_out), (0.3, EDGE_FADE));
    }

    #[test]
    fn moving_and_trimming_stay_inside_the_file() {
        let mut t = AudioTimeline::default();
        let id = t.add(AudioClip::new("a.wav", 10.0, 5.0, ClipKind::Imported));
        assert!(t.move_clip(id, 7.0));
        assert!(!t.move_clip(id, 7.0));
        assert!(t.move_clip(id, -3.0));
        assert_eq!(t.clip(id).unwrap().at, 0.0);
        t.move_clip(id, 5.0);
        // Start edge 2 s later: the file's first 2 s are left out, the end stays.
        assert!(t.trim_start(id, 7.0));
        let c = t.clip(id).unwrap();
        assert_eq!((c.at, c.source_in, c.end()), (7.0, 2.0, 15.0));
        // Back past the file's start: stops at its start.
        assert!(t.trim_start(id, 0.0));
        let c = t.clip(id).unwrap();
        assert_eq!((c.at, c.source_in), (5.0, 0.0));
        // The end edge stops at the file's end, and never before the start.
        assert!(t.trim_end(id, 9.0));
        assert_eq!(t.clip(id).unwrap().source_out, 4.0);
        assert!(t.trim_end(id, 100.0));
        assert_eq!(t.clip(id).unwrap().source_out, 10.0);
        assert!(t.trim_end(id, 1.0));
        assert!((t.clip(id).unwrap().len() - MIN_PIECE * 10.0).abs() < 1e-9);
        assert!(!t.trim_end(99, 1.0));
        assert!(t.set_mode(id, ClipMode::Mix));
        assert!(!t.set_mode(id, ClipMode::Mix));
        assert!(t.remove(id));
        assert!(!t.remove(id));
    }

    #[test]
    fn ids_are_never_reused_while_a_higher_one_exists() {
        let mut t = AudioTimeline::default();
        let a = t.add(clip(0.0, 1.0, ClipMode::Mix));
        let b = t.add(clip(0.0, 1.0, ClipMode::Mix));
        assert_eq!((a, b), (1, 2));
        t.remove(a);
        assert_eq!(t.add(clip(0.0, 1.0, ClipMode::Mix)), 3);
    }

    #[test]
    fn relative_files_are_found_next_to_the_video() {
        let c = AudioClip::new(
            ".clip.mp4.vuna-edit/takes/1.wav",
            1.0,
            0.0,
            ClipKind::Recording,
        );
        assert_eq!(
            c.resolved(Path::new("/v")),
            PathBuf::from("/v/.clip.mp4.vuna-edit/takes/1.wav")
        );
        let c = AudioClip::new("/music/a.mp3", 1.0, 0.0, ClipKind::Imported);
        assert_eq!(c.resolved(Path::new("/v")), PathBuf::from("/music/a.mp3"));
    }

    #[test]
    fn unknown_fields_and_kinds_survive_a_round_trip() {
        let text = r#"{"original": {"muted": true, "eq": "warm"},
            "clips": [{"id": 3, "file": "a.wav", "source_in": 0.0, "source_out": 2.0, "at": 1.0,
                       "kind": "synth", "mode": "duck", "pan": -0.5}],
            "bus": 2}"#;
        let t: AudioTimeline = serde_json::from_str(text).unwrap();
        assert!(t.original.muted);
        assert_eq!(t.clips[0].kind, ClipKind::Imported);
        assert_eq!(t.clips[0].mode, ClipMode::Replace);
        let back: Value = serde_json::to_value(&t).unwrap();
        assert_eq!(back["original"]["eq"], "warm");
        assert_eq!(back["clips"][0]["pan"], -0.5);
        assert_eq!(back["bus"], 2);
    }
}
