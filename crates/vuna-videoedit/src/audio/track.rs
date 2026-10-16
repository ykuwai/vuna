//! The clip tracks of an [`AudioTimeline`]: adding, removing, moving and naming them, their
//! mute, solo and volume, and where a new clip goes. The rules of what is heard are in the
//! parent module.

use super::{AudioClip, AudioTimeline, ClipKind, clamp_gain};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What a track was made for; only its default name ("Voice 2", "Audio 1") depends on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackKind {
    /// Made for a recorded take.
    Voice,
    /// Made for a sound file, or by hand. Also what a kind this build does not know reads as.
    #[default]
    #[serde(other)]
    Audio,
}

/// A track of clips.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// Unique within its timeline (separate from the clips' ids).
    pub id: u64,
    /// The name the user gave it; empty for the default one, which the window says in its own
    /// language from [`Track::kind`] and [`Track::number`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub kind: TrackKind,
    /// The number in the default name, fixed when the track was made.
    #[serde(default)]
    pub number: u32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    /// Added to the volume of each of its clips, dB.
    #[serde(default)]
    pub gain_db: f64,
    /// Fields written by a newer vuna, kept as they are.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Track {
    pub fn new(id: u64, kind: TrackKind, number: u32) -> Track {
        Track {
            id,
            name: String::new(),
            kind,
            number,
            muted: false,
            solo: false,
            gain_db: 0.0,
            extra: Map::new(),
        }
    }

    /// Nothing about it was changed: the default name, heard, at 0 dB.
    pub fn is_plain(&self) -> bool {
        self.name.is_empty() && !self.muted && !self.solo && self.gain_db.abs() <= 1e-9
    }
}

/// The kind of track a clip would make.
pub(super) fn kind_of(clip: &AudioClip) -> TrackKind {
    match clip.kind {
        ClipKind::Recording => TrackKind::Voice,
        ClipKind::Imported => TrackKind::Audio,
    }
}

impl AudioTimeline {
    pub fn track(&self, id: u64) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    /// Where the track is, top to bottom.
    pub fn track_index(&self, id: u64) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }

    fn next_track_id(&self) -> u64 {
        self.tracks.iter().map(|t| t.id).max().map_or(1, |m| m + 1)
    }

    /// Adds an empty track of `kind` at `index` (clamped: past the end is the bottom) and
    /// returns its id. Its default name takes the next number of its kind.
    pub fn add_track(&mut self, kind: TrackKind, index: usize) -> u64 {
        let id = self.next_track_id();
        let number = self
            .tracks
            .iter()
            .filter(|t| t.kind == kind)
            .map(|t| t.number)
            .max()
            .unwrap_or(0)
            + 1;
        let at = index.min(self.tracks.len());
        self.tracks.insert(at, Track::new(id, kind, number));
        id
    }

    /// The first track, made (of `kind`) when there is none.
    pub(super) fn first_track(&mut self, kind: TrackKind) -> u64 {
        match self.tracks.first() {
            Some(t) => t.id,
            None => self.add_track(kind, 0),
        }
    }

    /// Puts every clip that is on no track this timeline has (files from before tracks) on the
    /// first track, made when there is none. `true` when something changed.
    pub fn normalize(&mut self) -> bool {
        let orphan = |t: &AudioTimeline, c: &AudioClip| t.track(c.track).is_none();
        let Some(first) = self.clips.iter().find(|c| orphan(self, c)) else {
            return false;
        };
        let kind = if self
            .clips
            .iter()
            .any(|c| orphan(self, c) && c.kind == ClipKind::Recording)
        {
            TrackKind::Voice
        } else {
            kind_of(first)
        };
        let id = self.first_track(kind);
        let known: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
        for c in &mut self.clips {
            if !known.contains(&c.track) || c.track == 0 {
                c.track = id;
            }
        }
        true
    }

    /// Removes a track with its clips.
    pub fn remove_track(&mut self, id: u64) -> bool {
        let Some(i) = self.track_index(id) else {
            return false;
        };
        self.tracks.remove(i);
        self.clips.retain(|c| c.track != id);
        true
    }

    /// Moves a track to `index` (clamped), top to bottom.
    pub fn move_track(&mut self, id: u64, index: usize) -> bool {
        let Some(i) = self.track_index(id) else {
            return false;
        };
        let to = index.min(self.tracks.len() - 1);
        if to == i {
            return false;
        }
        let t = self.tracks.remove(i);
        self.tracks.insert(to, t);
        true
    }

    /// Names a track (surrounding spaces dropped; empty puts back the default name).
    pub fn rename_track(&mut self, id: u64, name: &str) -> bool {
        let name = name.trim();
        match self.track_mut(id) {
            Some(t) if t.name != name => {
                t.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    pub fn set_track_muted(&mut self, id: u64, muted: bool) -> bool {
        match self.track_mut(id) {
            Some(t) if t.muted != muted => {
                t.muted = muted;
                true
            }
            _ => false,
        }
    }

    pub fn set_track_solo(&mut self, id: u64, solo: bool) -> bool {
        match self.track_mut(id) {
            Some(t) if t.solo != solo => {
                t.solo = solo;
                true
            }
            _ => false,
        }
    }

    /// A track's volume, dB (kept within [`super::GAIN_RANGE`]).
    pub fn set_track_gain(&mut self, id: u64, db: f64) -> bool {
        let db = clamp_gain(db);
        match self.track_mut(id) {
            Some(t) if (t.gain_db - db).abs() > 1e-9 => {
                t.gain_db = db;
                true
            }
            _ => false,
        }
    }

    pub fn set_original_solo(&mut self, solo: bool) -> bool {
        if self.original.solo == solo {
            return false;
        }
        self.original.solo = solo;
        true
    }

    /// Moves a clip to another track (same place in time).
    pub fn set_clip_track(&mut self, clip: u64, track: u64) -> bool {
        if self.track(track).is_none() {
            return false;
        }
        match self.clip_mut(clip) {
            Some(c) if c.track != track => {
                c.track = track;
                true
            }
            _ => false,
        }
    }

    /// Makes a clip the latest, so it is the one heard where it overlaps another clip of its
    /// track.
    pub fn raise_clip(&mut self, id: u64) -> bool {
        let Some(i) = self.position(id) else {
            return false;
        };
        if i + 1 == self.clips.len() {
            return false;
        }
        let c = self.clips.remove(i);
        self.clips.push(c);
        true
    }

    /// Whether no clip of `track` (but `except`) overlaps `[at, end)`.
    pub fn is_free(&self, track: u64, at: f64, end: f64, except: Option<u64>) -> bool {
        !self.clips.iter().any(|c| {
            c.track == track
                && Some(c.id) != except
                && crate::span::overlaps((c.at, c.end()), (at, end))
        })
    }

    /// The first track, top to bottom, that is heard and has nothing over `[at, end)`.
    pub fn free_track(&self, at: f64, end: f64) -> Option<u64> {
        self.tracks
            .iter()
            .find(|t| self.track_heard(t.id) && self.is_free(t.id, at, end, None))
            .map(|t| t.id)
    }

    /// Adds a new clip (a take, a dropped file) where it belongs and returns its id: on
    /// `armed` when that track exists (it is then heard over what was there), else on the
    /// first track free over its span, else on a new track at the bottom.
    pub fn place(&mut self, mut clip: AudioClip, armed: Option<u64>) -> u64 {
        clip.track = match armed.filter(|&id| self.track(id).is_some()) {
            Some(id) => id,
            None => match self.free_track(clip.at, clip.end()) {
                Some(id) => id,
                None => self.add_track(kind_of(&clip), usize::MAX),
            },
        };
        self.add(clip)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ClipMode, Layer, Piece};
    use super::*;

    fn take(at: f64, len: f64) -> AudioClip {
        AudioClip::new("take.wav", len, at, ClipKind::Recording)
    }

    fn spans(pieces: &[Piece], layer: Layer) -> Vec<(f64, f64)> {
        pieces
            .iter()
            .filter(|p| p.layer == layer)
            .map(|p| ((p.from * 1e6).round() / 1e6, (p.to * 1e6).round() / 1e6))
            .collect()
    }

    #[test]
    fn two_takes_at_the_same_place_go_on_two_tracks_and_both_are_heard() {
        let mut t = AudioTimeline::default();
        let a = t.place(take(2.0, 3.0), None);
        let b = t.place(take(3.0, 3.0), None);
        assert_eq!(t.tracks.len(), 2);
        let (ta, tb) = (t.clip(a).unwrap().track, t.clip(b).unwrap().track);
        assert_ne!(ta, tb);
        assert_eq!(t.tracks[0].kind, TrackKind::Voice);
        assert_eq!((t.tracks[0].number, t.tracks[1].number), (1, 2));
        let p = t.pieces(10.0);
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(2.0, 5.0)]);
        assert_eq!(spans(&p, Layer::Clip(1)), vec![(3.0, 6.0)]);
        // Both replace the original where they are.
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 2.0), (6.0, 10.0)]);
        // A third take after them fits on the first track again.
        let c = t.place(take(7.0, 1.0), None);
        assert_eq!(t.clip(c).unwrap().track, ta);
        assert_eq!(t.tracks.len(), 2);
    }

    #[test]
    fn on_one_track_the_later_clip_is_heard_and_the_earlier_cut_under_it() {
        let mut t = AudioTimeline::default();
        let tr = t.add_track(TrackKind::Voice, 0);
        let mut music = take(1.0, 6.0).on(tr);
        music.mode = ClipMode::Mix;
        t.add(music);
        t.add(take(3.0, 1.0).on(tr)); // Replace
        t.add({
            let mut c = take(5.0, 1.0).on(tr);
            c.mode = ClipMode::Mix;
            c
        });
        let p = t.pieces(10.0);
        assert_eq!(
            spans(&p, Layer::Clip(0)),
            vec![(1.0, 3.0), (4.0, 5.0), (6.0, 7.0)]
        );
        assert_eq!(spans(&p, Layer::Clip(1)), vec![(3.0, 4.0)]);
        assert_eq!(spans(&p, Layer::Clip(2)), vec![(5.0, 6.0)]);
        // Only the replacing take silences the original.
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 3.0), (4.0, 10.0)]);
        // What the strip shades on the first clip.
        assert_eq!(t.covered(0), vec![(3.0, 4.0), (5.0, 6.0)]);
        assert!(t.covered(1).is_empty());
        // Raising the music makes it the one heard all along.
        let id = t.clips[0].id;
        assert!(t.raise_clip(id));
        assert!(!t.raise_clip(id));
        let p = t.pieces(10.0);
        assert_eq!(spans(&p, Layer::Clip(2)), vec![(1.0, 7.0)]);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 10.0)]);
    }

    #[test]
    fn a_replacing_clip_cut_by_a_mixed_one_lets_the_original_back_there() {
        let mut t = AudioTimeline::default();
        let tr = t.add_track(TrackKind::Voice, 0);
        t.add(take(2.0, 4.0).on(tr));
        let mut c = take(3.0, 1.0).on(tr);
        c.mode = ClipMode::Mix;
        t.add(c);
        let p = t.pieces(10.0);
        assert_eq!(
            spans(&p, Layer::Original),
            vec![(0.0, 2.0), (3.0, 4.0), (6.0, 10.0)]
        );
    }

    #[test]
    fn mute_solo_and_volume_of_tracks() {
        let mut t = AudioTimeline::default();
        let a = t.place(take(1.0, 2.0), None);
        let b = t.place(take(1.0, 2.0), None);
        let (ta, tb) = (t.clip(a).unwrap().track, t.clip(b).unwrap().track);
        // A muted track neither sounds nor silences.
        assert!(t.set_track_muted(tb, true));
        assert!(!t.set_track_muted(tb, true));
        let p = t.pieces(5.0);
        assert!(spans(&p, Layer::Clip(1)).is_empty());
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 1.0), (3.0, 5.0)]);
        t.set_track_muted(ta, true);
        assert_eq!(spans(&t.pieces(5.0), Layer::Original), vec![(0.0, 5.0)]);
        assert!(!t.changes_sound());
        t.set_track_muted(ta, false);
        t.set_track_muted(tb, false);
        // Solo one track: only it (and nothing of the original) is heard.
        assert!(t.set_track_solo(tb, true));
        let p = t.pieces(5.0);
        assert!(spans(&p, Layer::Original).is_empty());
        assert!(spans(&p, Layer::Clip(0)).is_empty());
        assert_eq!(spans(&p, Layer::Clip(1)), vec![(1.0, 3.0)]);
        // Solo the original too: both, and the soloed take silences the original under it.
        assert!(t.set_original_solo(true));
        let p = t.pieces(5.0);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 1.0), (3.0, 5.0)]);
        // The original alone: whole, as if nothing was added.
        t.set_track_solo(tb, false);
        let p = t.pieces(5.0);
        assert_eq!(spans(&p, Layer::Original), vec![(0.0, 5.0)]);
        assert_eq!(p.len(), 1);
        assert!(!t.changes_sound(), "the original alone is no change");
        t.set_original_solo(false);
        // A track's volume adds to its clips'.
        assert!(t.set_track_gain(ta, -6.0));
        t.set_gain(a, 2.0);
        let p = t.pieces(5.0);
        let g = p
            .iter()
            .find(|p| p.layer == Layer::Clip(0))
            .unwrap()
            .gain_db;
        assert_eq!(g, -4.0);
        t.set_track_gain(ta, 500.0);
        assert_eq!(t.track(ta).unwrap().gain_db, super::super::GAIN_RANGE.1);
    }

    #[test]
    fn an_armed_track_takes_the_new_take_over_what_is_there() {
        let mut t = AudioTimeline::default();
        let first = t.place(take(1.0, 2.0), None);
        let tr = t.clip(first).unwrap().track;
        let again = t.place(take(1.5, 2.0), Some(tr));
        assert_eq!(t.clip(again).unwrap().track, tr);
        assert_eq!(t.tracks.len(), 1);
        let p = t.pieces(5.0);
        assert_eq!(spans(&p, Layer::Clip(0)), vec![(1.0, 1.5)]);
        // An armed track that is gone: placed as usual.
        let other = t.place(take(1.0, 1.0), Some(99));
        assert_ne!(t.clip(other).unwrap().track, tr);
        // A muted track is not chosen for a new take.
        let mut t = AudioTimeline::default();
        let a = t.add_track(TrackKind::Voice, 0);
        t.set_track_muted(a, true);
        let id = t.place(take(0.0, 1.0), None);
        assert_ne!(t.clip(id).unwrap().track, a);
    }

    #[test]
    fn tracks_are_added_moved_renamed_and_removed_with_their_clips() {
        let mut t = AudioTimeline::default();
        let a = t.add_track(TrackKind::Voice, 0);
        let b = t.add_track(TrackKind::Audio, 9);
        let c = t.add_track(TrackKind::Voice, 0);
        assert_eq!(
            t.tracks.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![c, a, b]
        );
        assert_eq!(t.track(c).unwrap().number, 2);
        assert_eq!(t.track(b).unwrap().number, 1);
        assert!(t.move_track(c, 2));
        assert!(!t.move_track(c, 7));
        assert_eq!(t.track_index(c), Some(2));
        assert!(t.rename_track(a, "  Narration "));
        assert_eq!(t.track(a).unwrap().name, "Narration");
        assert!(!t.rename_track(a, "Narration"));
        assert!(!t.track(a).unwrap().is_plain());
        let id = t.add(take(0.0, 1.0).on(b));
        assert!(t.set_clip_track(id, a));
        assert!(!t.set_clip_track(id, 77));
        assert!(t.remove_track(a));
        assert!(t.clip(id).is_none(), "the clip went with its track");
        assert!(!t.remove_track(a));
        // A new track takes a fresh number even after one was removed.
        let d = t.add_track(TrackKind::Voice, 0);
        assert_eq!(t.track(d).unwrap().number, 3);
    }

    #[test]
    fn clips_from_before_tracks_go_on_a_first_track() {
        let text = r#"{"original": {"muted": false},
            "clips": [{"id": 1, "file": "a.wav", "source_in": 0.0, "source_out": 2.0, "at": 1.0,
                       "kind": "recording"},
                      {"id": 2, "file": "b.wav", "source_in": 0.0, "source_out": 2.0, "at": 5.0}]}"#;
        let mut t: AudioTimeline = serde_json::from_str(text).unwrap();
        assert!(t.tracks.is_empty());
        assert!(t.normalize());
        assert!(!t.normalize());
        assert_eq!(t.tracks.len(), 1);
        assert_eq!(t.tracks[0].kind, TrackKind::Voice);
        assert!(t.clips.iter().all(|c| c.track == t.tracks[0].id));
        // Written back with its track; a default name is not written.
        let back = serde_json::to_value(&t).unwrap();
        assert_eq!(back["clips"][0]["track"], 1);
        assert!(back["tracks"][0].get("name").is_none());
        assert!(back["original"].get("solo").is_none());
    }

    #[test]
    fn an_untouched_empty_track_is_nothing_to_remember_and_names_do_not_change_the_sound() {
        let mut t = AudioTimeline::default();
        let a = t.add_track(TrackKind::Voice, 0);
        assert!(!t.has_content());
        t.add(take(1.0, 1.0).on(a));
        let before = t.sound_only();
        t.rename_track(a, "Intro");
        assert_eq!(t.sound_only(), before);
        t.set_track_gain(a, 1.0);
        assert_ne!(t.sound_only(), before);
        let mut e = AudioTimeline::default();
        let b = e.add_track(TrackKind::Audio, 0);
        e.rename_track(b, "Music");
        assert!(e.has_content());
    }
}
