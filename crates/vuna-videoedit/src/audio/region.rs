//! Part of a track turned down, muted or made louder: a *gain region* on the Original (a noise
//! in the video's own sound) or on a clip track. Regions of one lane never overlap: a new one
//! takes its stretch from those under it. They lie on the source timeline like the clips, and
//! are applied where the pieces of the mix are made ([`AudioTimeline::pieces`]), so the export,
//! the preview and the strip's drawing all follow them. Their edges are crossfaded over
//! [`REGION_FADE`] (a boost or a cut fades in and out instead of jumping), and a muted one
//! fades out and back in over the same time.

use super::{AudioTimeline, Piece, clamp_gain, is_silent};
use crate::change;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// How long the volume takes to change at a region's edge, seconds.
pub const REGION_FADE: f64 = 0.010;
/// A region is at least this long, seconds.
pub const MIN_REGION: f64 = 0.02;

/// One stretch of a lane at another volume.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GainRegion {
    /// Unique among the regions of the timeline (all lanes); never reused.
    pub id: u64,
    /// On the source timeline, media seconds.
    pub start: f64,
    pub end: f64,
    /// Added to the lane's volume there, dB.
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// Fields written by a newer vuna, kept as they are.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl GainRegion {
    fn new(id: u64, start: f64, end: f64, gain_db: f64) -> GainRegion {
        GainRegion {
            id,
            start,
            end,
            gain_db: clamp_gain(gain_db),
            muted: false,
            extra: Map::new(),
        }
    }

    /// Nothing is heard in it.
    pub fn silent(&self) -> bool {
        self.muted || is_silent(self.gain_db)
    }

    /// It sounds different from the lane around it.
    pub fn changes(&self) -> bool {
        self.muted || self.gain_db.abs() > 1e-9
    }

    fn sane(&self) -> bool {
        self.start.is_finite() && self.end.is_finite() && self.gain_db.is_finite()
    }
}

/// Which lane regions lie on: the Original (`None`) or the clip track with this id.
pub type Lane = Option<u64>;

/// `regions` with `[start, end)` taken out of them (one that straddles it is split in two, the
/// second part getting `next_id`). Pieces shorter than [`MIN_REGION`] go.
fn cut_out(regions: &mut Vec<GainRegion>, start: f64, end: f64, next_id: &mut u64) {
    let mut out = Vec::with_capacity(regions.len() + 1);
    for r in regions.drain(..) {
        if r.end <= start || r.start >= end {
            out.push(r);
            continue;
        }
        if r.start < start && start - r.start >= MIN_REGION {
            out.push(GainRegion {
                end: start,
                ..r.clone()
            });
        }
        if r.end > end && r.end - end >= MIN_REGION {
            let id = if out.last().is_some_and(|o: &GainRegion| o.id == r.id) {
                let id = *next_id;
                *next_id += 1;
                id
            } else {
                r.id
            };
            out.push(GainRegion {
                id,
                start: end,
                ..r
            });
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    *regions = out;
}

/// The pieces `p` is made of once the regions of its lane are applied: split at their edges,
/// each part at the region's volume added to the piece's, the parts in a muted region left out.
/// Where two heard parts meet the volume is crossfaded over [`REGION_FADE`] (the two overlap by
/// that much, one fading out as the other fades in: the same sound, so the sum only changes
/// its level); where a heard part meets a silent one it fades within itself.
pub(super) fn apply(p: Piece, regions: &[GainRegion]) -> Vec<Piece> {
    let inside: Vec<&GainRegion> = regions
        .iter()
        .filter(|r| r.sane() && r.end > p.from && r.start < p.to && r.changes())
        .collect();
    if inside.is_empty() {
        return vec![p];
    }
    // The stretches of the piece and their region (if any), in order.
    let mut parts: Vec<(f64, f64, Option<&GainRegion>)> = Vec::new();
    let mut t = p.from;
    for r in &inside {
        let (a, b) = (r.start.max(p.from), r.end.min(p.to));
        if a > t {
            parts.push((t, a, None));
        }
        if b > a.max(t) {
            parts.push((a.max(t), b, Some(*r)));
        }
        t = t.max(b);
    }
    if t < p.to {
        parts.push((t, p.to, None));
    }
    let heard =
        |r: Option<&GainRegion>| r.is_none_or(|r| !r.silent() && !is_silent(p.gain_db + r.gain_db));
    let half = REGION_FADE / 2.0;
    let mut out = Vec::new();
    for (k, &(a, b, r)) in parts.iter().enumerate() {
        if !heard(r) {
            continue;
        }
        let before = k.checked_sub(1).map(|j| parts[j].2);
        let after = parts.get(k + 1).map(|n| n.2);
        let mut q = Piece {
            from: a,
            to: b,
            source_from: p.source_from + (a - p.from),
            gain_db: clamp_gain(p.gain_db + r.map_or(0.0, |r| r.gain_db)),
            fade_in: p.fade_in,
            fade_out: p.fade_out,
            ..p
        };
        match before {
            // The start of the piece itself keeps its own fade.
            None => {}
            // After a heard part: overlap it by half the crossfade.
            Some(prev) if heard(prev) => {
                q.from = (a - half).max(p.from);
                q.source_from = p.source_from + (q.from - p.from);
                q.fade_in = a - q.from + half.min(b - a);
            }
            // After a silent part: fade in within this one.
            Some(_) => q.fade_in = REGION_FADE,
        }
        match after {
            None => {}
            Some(next) if heard(next) => {
                q.to = (b + half).min(p.to);
                q.fade_out = q.to - b + half.min(b - a);
            }
            Some(_) => q.fade_out = REGION_FADE,
        }
        out.push(q);
    }
    out
}

impl AudioTimeline {
    /// The regions of `lane`, in order (none for a track the timeline does not have).
    pub fn regions(&self, lane: Lane) -> &[GainRegion] {
        match lane {
            None => &self.original.regions,
            Some(id) => self.track(id).map_or(&[], |t| &t.regions),
        }
    }

    fn regions_mut(&mut self, lane: Lane) -> Option<&mut Vec<GainRegion>> {
        match lane {
            None => Some(&mut self.original.regions),
            Some(id) => self.track_mut(id).map(|t| &mut t.regions),
        }
    }

    fn all_regions(&self) -> impl Iterator<Item = (Lane, &GainRegion)> {
        self.original.regions.iter().map(|r| (None, r)).chain(
            self.tracks
                .iter()
                .flat_map(|t| t.regions.iter().map(move |r| (Some(t.id), r))),
        )
    }

    fn next_region_id(&self) -> u64 {
        crate::fresh_id(self.all_regions().map(|(_, r)| r.id))
    }

    /// The region with this id and its lane.
    pub fn region(&self, id: u64) -> Option<(Lane, &GainRegion)> {
        self.all_regions().find(|(_, r)| r.id == id)
    }

    /// A new region over `[start, end)` of `lane` at `gain_db` (it takes that stretch from the
    /// regions there). Its id, or `None` when it is too short or the lane is not there.
    pub fn add_region(&mut self, lane: Lane, start: f64, end: f64, gain_db: f64) -> Option<u64> {
        let (start, end) = (start.max(0.0), end);
        if !(start.is_finite() && end.is_finite()) || end - start < MIN_REGION {
            return None;
        }
        let mut next = self.next_region_id();
        let id = next;
        next += 1;
        let regions = self.regions_mut(lane)?;
        cut_out(regions, start, end, &mut next);
        regions.push(GainRegion::new(id, start, end, gain_db));
        regions.sort_by(|a, b| a.start.total_cmp(&b.start));
        Some(id)
    }

    fn region_mut(&mut self, id: u64) -> Option<&mut GainRegion> {
        let lane = self.region(id)?.0;
        self.regions_mut(lane)?.iter_mut().find(|r| r.id == id)
    }

    pub fn set_region_gain(&mut self, id: u64, db: f64) -> bool {
        self.region_mut(id)
            .is_some_and(|r| super::change_gain(&mut r.gain_db, db))
    }

    pub fn set_region_muted(&mut self, id: u64, muted: bool) -> bool {
        self.region_mut(id)
            .is_some_and(|r| change(&mut r.muted, muted))
    }

    /// The region's ends moved to `[start, end)` (taking the stretch from its neighbours).
    pub fn set_region_span(&mut self, id: u64, start: f64, end: f64) -> bool {
        let Some((lane, r)) = self.region(id).map(|(l, r)| (l, r.clone())) else {
            return false;
        };
        let (start, end) = (start.max(0.0).min(end), end.max(start));
        if end - start < MIN_REGION
            || ((r.start - start).abs() < 1e-9 && (r.end - end).abs() < 1e-9)
        {
            return false;
        }
        let mut next = self.next_region_id();
        let Some(regions) = self.regions_mut(lane) else {
            return false;
        };
        regions.retain(|o| o.id != id);
        cut_out(regions, start, end, &mut next);
        regions.push(GainRegion { start, end, ..r });
        regions.sort_by(|a, b| a.start.total_cmp(&b.start));
        true
    }

    pub fn remove_region(&mut self, id: u64) -> bool {
        let Some(lane) = self.region(id).map(|(l, _)| l) else {
            return false;
        };
        self.regions_mut(lane).is_some_and(|rs| {
            let n = rs.len();
            rs.retain(|r| r.id != id);
            rs.len() != n
        })
    }

    /// Whether a region changes what is heard: on the Original while it is heard, or on a clip
    /// track over a clip of it that is heard.
    pub(super) fn regions_change_sound(&self) -> bool {
        (self.original_heard() && self.original.regions.iter().any(GainRegion::changes))
            || self.tracks.iter().any(|t| {
                t.regions.iter().any(|r| {
                    r.changes()
                        && self.clips.iter().enumerate().any(|(i, c)| {
                            c.track == t.id
                                && self.clip_heard(i)
                                && c.at < r.end
                                && c.end() > r.start
                        })
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{AudioClip, ClipKind, Layer};
    use super::*;

    fn spans(t: &AudioTimeline, d: f64) -> Vec<(f64, f64, f64)> {
        let r = |v: f64| (v * 1e4).round() / 1e4;
        t.pieces(d)
            .iter()
            .filter(|p| p.layer == Layer::Original)
            .map(|p| (r(p.from), r(p.to), r(p.gain_db)))
            .collect()
    }

    #[test]
    fn a_muted_part_of_the_original_is_left_out_with_soft_edges() {
        let mut t = AudioTimeline::default();
        assert!(!t.changes_sound());
        let id = t.add_region(None, 4.0, 5.0, 0.0).unwrap();
        // At 100% it changes nothing.
        assert!(!t.changes_sound());
        assert_eq!(spans(&t, 10.0), vec![(0.0, 10.0, 0.0)]);
        assert!(t.set_region_muted(id, true));
        assert!(t.changes_sound());
        assert_eq!(spans(&t, 10.0), vec![(0.0, 4.0, 0.0), (5.0, 10.0, 0.0)]);
        let p = t.pieces(10.0);
        assert!(
            (p[0].fade_out - REGION_FADE).abs() < 1e-9 && (p[1].fade_in - REGION_FADE).abs() < 1e-9
        );
        // At 0 percent the same.
        t.set_region_muted(id, false);
        t.set_region_gain(id, -60.0);
        assert_eq!(spans(&t, 10.0).len(), 2);
    }

    #[test]
    fn a_louder_part_is_crossfaded_in_and_out() {
        let mut t = AudioTimeline::default();
        t.add_region(None, 4.0, 5.0, 6.0).unwrap();
        let p = t.pieces(10.0);
        assert_eq!(p.len(), 3);
        let h = REGION_FADE / 2.0;
        // The parts overlap by the crossfade around each edge, fading one into the other.
        assert!((p[0].to - (4.0 + h)).abs() < 1e-9 && (p[0].fade_out - REGION_FADE).abs() < 1e-9);
        assert!((p[1].from - (4.0 - h)).abs() < 1e-9 && (p[1].fade_in - REGION_FADE).abs() < 1e-9);
        assert!((p[1].source_from - p[1].from).abs() < 1e-9);
        assert!((p[1].gain_db - 6.0).abs() < 1e-9);
        assert!((p[2].from - (5.0 - h)).abs() < 1e-9);
        // The original's volume adds up with the region's.
        t.set_original_gain(-3.0);
        assert!((t.pieces(10.0)[1].gain_db - 3.0).abs() < 1e-9);
    }

    #[test]
    fn regions_of_a_lane_never_overlap() {
        let mut t = AudioTimeline::default();
        let a = t.add_region(None, 2.0, 8.0, -6.0).unwrap();
        // A new one in the middle splits the old one in two.
        let b = t.add_region(None, 4.0, 5.0, 3.0).unwrap();
        let r: Vec<(u64, f64, f64)> = t
            .regions(None)
            .iter()
            .map(|r| (r.id, r.start, r.end))
            .collect();
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].0, r[0].1, r[0].2), (a, 2.0, 4.0));
        assert_eq!((r[1].0, r[1].1, r[1].2), (b, 4.0, 5.0));
        assert_eq!((r[2].1, r[2].2), (5.0, 8.0));
        assert_ne!(r[2].0, a, "the second part gets an id of its own");
        // Widened over its neighbours: they give way.
        assert!(t.set_region_span(b, 3.0, 7.5));
        let r: Vec<(f64, f64)> = t.regions(None).iter().map(|r| (r.start, r.end)).collect();
        assert_eq!(r, vec![(2.0, 3.0), (3.0, 7.5), (7.5, 8.0)]);
        assert!(t.regions(None).windows(2).all(|w| w[0].end <= w[1].start));
        assert!(t.remove_region(b));
        assert_eq!(t.regions(None).len(), 2);
        assert!(t.add_region(None, 1.0, 1.001, 0.0).is_none(), "too short");
        assert!(
            t.add_region(Some(99), 1.0, 2.0, 0.0).is_none(),
            "no such track"
        );
    }

    #[test]
    fn a_tracks_region_shapes_its_clips() {
        let mut t = AudioTimeline::default();
        let clip = t.add(AudioClip::new("m.wav", 10.0, 0.0, ClipKind::Imported));
        let track = t.clip(clip).unwrap().track;
        // Over no clip: nothing changes.
        t.add_region(Some(track), 20.0, 22.0, -12.0).unwrap();
        let before = t.changes_sound();
        let id = t.add_region(Some(track), 2.0, 3.0, 0.0).unwrap();
        t.set_region_muted(id, true);
        assert!(t.changes_sound() && before);
        let p: Vec<(f64, f64)> = t
            .pieces(10.0)
            .iter()
            .filter(|p| matches!(p.layer, Layer::Clip(_)))
            .map(|p| (p.from, p.to))
            .collect();
        assert_eq!(p, vec![(0.0, 2.0), (3.0, 10.0)]);
        // The clip's own file time follows the cut.
        let second = t
            .pieces(10.0)
            .into_iter()
            .filter(|p| matches!(p.layer, Layer::Clip(_)))
            .nth(1)
            .unwrap();
        assert!((second.source_from - 3.0).abs() < 1e-9);
    }

    #[test]
    fn regions_are_kept_with_what_a_newer_vuna_wrote() {
        let mut t = AudioTimeline::default();
        let id = t.add_region(None, 1.0, 2.0, 6.0).unwrap();
        t.set_region_muted(id, true);
        let mut v = serde_json::to_value(&t).unwrap();
        v["original"]["regions"][0]["curve"] = serde_json::json!("s");
        let back: AudioTimeline = serde_json::from_value(v).unwrap();
        assert_eq!(back.regions(None).len(), 1);
        assert!(back.regions(None)[0].muted);
        assert_eq!(back.regions(None)[0].extra["curve"], "s");
        // A file from before regions reads as having none, and none are written then.
        let old: AudioTimeline = serde_json::from_str(r#"{"original": {"gain_db": 0}}"#).unwrap();
        assert!(old.regions(None).is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("regions"));
    }
}
