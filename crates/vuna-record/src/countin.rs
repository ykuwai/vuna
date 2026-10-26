//! The count-in: beeps a second apart, then the take starts. The beeps are synthesised here
//! (a sine with short raised cosine ramps, so they do not click) and played on the default
//! output; the video's audio plays no part in it.
//!
//! Times come in two forms. [`CountIn`] gives offsets from the count-in's origin, which is all
//! the output callback needs (it counts frames). Once the output stream runs, the origin is
//! known on the monotonic clock and the session publishes a [`Timeline`] of [`Instant`]s, from
//! which the app derives when to start the video ([`Timeline::cue`]) and where the recorded
//! audio lands on the media timeline ([`PlaybackCue::media_time_at`]).

use std::f64::consts::PI;
use std::time::{Duration, Instant};

/// One beep's sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beep {
    pub frequency_hz: f32,
    pub duration: Duration,
    /// Peak amplitude, full scale 1.0.
    pub amplitude: f32,
}

impl Default for Beep {
    fn default() -> Beep {
        Beep {
            frequency_hz: 1000.0,
            duration: Duration::from_millis(80),
            amplitude: 0.4,
        }
    }
}

/// Fade in and out of each beep.
pub const RAMP: Duration = Duration::from_millis(5);

impl Beep {
    /// The beep's samples at `rate`, mono.
    pub fn synth(&self, rate: u32) -> Vec<f32> {
        let r = f64::from(rate);
        let n = (self.duration.as_secs_f64() * r).round() as usize;
        let ramp = ((RAMP.as_secs_f64() * r).round() as usize).clamp(1, n.max(2) / 2);
        let w = 2.0 * PI * f64::from(self.frequency_hz) / r;
        (0..n)
            .map(|i| {
                let edge = i.min(n - 1 - i);
                let gain = if edge < ramp {
                    0.5 - 0.5 * (PI * edge as f64 / ramp as f64).cos()
                } else {
                    1.0
                };
                (f64::from(self.amplitude) * gain * (w * i as f64).sin()) as f32
            })
            .collect()
    }
}

/// What the count-in is: `beats` beeps `interval` apart, the first `lead` after the origin, and
/// the take one `interval` after the last beep (on the beat that would come next). With
/// `beats == 0` the take starts `lead` after the origin, silently.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CountIn {
    pub beats: u32,
    pub interval: Duration,
    /// Silence before the first beep: room for the output to settle, and for a pre-roll longer
    /// than the count-in (see [`CountIn::lead_for_pre_roll`]).
    pub lead: Duration,
    pub beep: Beep,
    /// Pitch of the last beep, when it should stand out; `None` keeps them all alike.
    pub last_beep_hz: Option<f32>,
}

impl Default for CountIn {
    fn default() -> CountIn {
        CountIn {
            beats: 3,
            interval: Duration::from_secs(1),
            lead: Duration::from_millis(200),
            beep: Beep::default(),
            last_beep_hz: None,
        }
    }
}

impl CountIn {
    /// Offset of each beep from the origin.
    pub fn beat_offsets(&self) -> Vec<Duration> {
        (0..self.beats)
            .map(|k| self.lead + self.interval * k)
            .collect()
    }

    /// Offset of the take's start from the origin.
    pub fn record_offset(&self) -> Duration {
        self.lead + self.interval * self.beats
    }

    /// The beep of beat `k`.
    pub fn beep_for(&self, k: u32) -> Beep {
        match self.last_beep_hz {
            Some(hz) if k + 1 == self.beats => Beep {
                frequency_hz: hz,
                ..self.beep
            },
            _ => self.beep,
        }
    }

    /// The count-in with its `lead` lengthened if needed so that a video started `pre_roll`
    /// before the take starts no earlier than the origin plus `min_lead` (the video then never
    /// has to start before the session exists).
    pub fn lead_for_pre_roll(mut self, pre_roll: Duration, min_lead: Duration) -> CountIn {
        let needed = (pre_roll + min_lead).saturating_sub(self.interval * self.beats);
        self.lead = self.lead.max(needed);
        self
    }

    /// The frame (at `rate`) where each beep starts, and the take's start frame.
    pub fn frames(&self, rate: u32) -> (Vec<u64>, u64) {
        let f = |d: Duration| (d.as_secs_f64() * f64::from(rate)).round() as u64;
        (
            self.beat_offsets().into_iter().map(f).collect(),
            f(self.record_offset()),
        )
    }
}

/// The count-in on the monotonic clock, known once the output plays (or, without an output,
/// from the moment the session started it).
#[derive(Clone, Debug, PartialEq)]
pub struct Timeline {
    /// When each beep is heard (its first sample leaves the speaker, as far as the output
    /// device's reported latency goes).
    pub beats: Vec<Instant>,
    /// When the take starts: the first sample in the file is the one captured at (or the first
    /// one after) this instant. The exact time is in the take's summary.
    pub record_start: Instant,
    /// The beeps are actually played. False when no output device could be opened; the
    /// timeline still holds, silently.
    pub audible: bool,
    /// The output's latency as the device reported it for the count-in (callback to heard),
    /// when the beeps play. The video's sound leaves through the same default output: the app
    /// can start the video this much earlier instead of guessing (a Bluetooth headset adds
    /// 150 ms and more).
    pub output_latency: Option<Duration>,
}

impl Timeline {
    /// Builds the timeline from the instant of the count-in's origin.
    pub fn from_origin(count_in: &CountIn, origin: Instant, audible: bool) -> Timeline {
        Timeline {
            beats: count_in
                .beat_offsets()
                .into_iter()
                .map(|d| origin + d)
                .collect(),
            record_start: origin + count_in.record_offset(),
            audible,
            output_latency: None,
        }
    }

    /// When and where to start the video so that it plays `pre_roll` seconds of context and
    /// reaches `range_start` (media seconds) as the take starts. A range nearer the start of
    /// the file than `pre_roll` gets a shorter pre-roll (the video cannot start before 0).
    pub fn cue(&self, range_start: f64, pre_roll: f64) -> PlaybackCue {
        let pre = pre_roll.max(0.0).min(range_start.max(0.0));
        PlaybackCue {
            at: self.record_start - Duration::from_secs_f64(pre),
            media_pos: range_start.max(0.0) - pre,
        }
    }
}

/// The video's playback start: at instant `at` the video should be at `media_pos` (seconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaybackCue {
    pub at: Instant,
    pub media_pos: f64,
}

impl PlaybackCue {
    /// The media time that plays at `t`, assuming the video started on cue at normal speed.
    /// Give it the take's exact start (from its summary) to know where the recorded audio's
    /// first sample belongs on the timeline.
    pub fn media_time_at(&self, t: Instant) -> f64 {
        match t.checked_duration_since(self.at) {
            Some(d) => self.media_pos + d.as_secs_f64(),
            None => self.media_pos - self.at.duration_since(t).as_secs_f64(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beep_has_its_length_level_and_soft_edges() {
        let b = Beep::default();
        let s = b.synth(48_000);
        assert_eq!(s.len(), 3840);
        assert_eq!(s[0], 0.0);
        assert!(s[s.len() - 1].abs() < 1e-3);
        let peak = s.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.4).abs() < 0.01, "{peak}");
        // The first 5 ms rise slowly: no sample there reaches the full amplitude.
        assert!(s[..120].iter().all(|v| v.abs() < 0.4));
        // 1 kHz: 80 cycles in 80 ms.
        let crossings = s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((79..=80).contains(&crossings), "{crossings}");
    }

    #[test]
    fn a_tiny_beep_does_not_panic() {
        let b = Beep {
            duration: Duration::from_micros(30),
            ..Beep::default()
        };
        assert_eq!(b.synth(48_000).len(), 1);
        let b = Beep {
            duration: Duration::ZERO,
            ..Beep::default()
        };
        assert!(b.synth(48_000).is_empty());
    }

    #[test]
    fn three_beeps_a_second_apart_after_the_lead() {
        let c = CountIn {
            beats: 3,
            interval: Duration::from_secs(1),
            lead: Duration::from_millis(200),
            beep: Beep::default(),
            last_beep_hz: None,
        };
        assert_eq!(
            c.beat_offsets(),
            [200, 1200, 2200].map(Duration::from_millis)
        );
        assert_eq!(c.record_offset(), Duration::from_millis(3200));
        assert_eq!(c.frames(48_000), (vec![9_600, 57_600, 105_600], 153_600));
        assert_eq!(c.beep_for(2), c.beep);
        let accent = CountIn {
            last_beep_hz: Some(1500.0),
            ..c
        };
        assert_eq!(accent.beep_for(1).frequency_hz, 1000.0);
        assert_eq!(accent.beep_for(2).frequency_hz, 1500.0);
    }

    #[test]
    fn a_long_pre_roll_lengthens_the_lead() {
        let c = CountIn::default();
        let same = c.lead_for_pre_roll(Duration::from_secs(2), Duration::from_millis(200));
        assert_eq!(same.lead, c.lead);
        let longer = c.lead_for_pre_roll(Duration::from_secs(5), Duration::from_millis(200));
        assert_eq!(longer.lead, Duration::from_millis(2200));
        assert_eq!(longer.record_offset(), Duration::from_millis(5200));
    }

    #[test]
    fn cue_and_media_time_line_up_with_the_take() {
        let origin = Instant::now();
        let t = Timeline::from_origin(&CountIn::default(), origin, true);
        assert_eq!(t.beats.len(), 3);
        assert_eq!(t.record_start, origin + Duration::from_millis(3200));

        let cue = t.cue(65.0, 2.0);
        assert_eq!(cue.media_pos, 63.0);
        assert_eq!(cue.at, origin + Duration::from_millis(1200));
        assert!((cue.media_time_at(t.record_start) - 65.0).abs() < 1e-9);
        // A take that started 3 ms late belongs 3 ms later on the timeline.
        let late = t.record_start + Duration::from_millis(3);
        assert!((cue.media_time_at(late) - 65.003).abs() < 1e-9);
        assert!((cue.media_time_at(cue.at - Duration::from_millis(500)) - 62.5).abs() < 1e-9);

        // Near the start of the file the pre-roll shrinks.
        let near = t.cue(0.5, 2.0);
        assert_eq!(near.media_pos, 0.0);
        assert_eq!(near.at, t.record_start - Duration::from_millis(500));
    }
}
