//! Reading a sound for what can be fixed ([`crate::fx`]): where it clips, where a plosive
//! thumps, and how loud the steady noise under the voice is. A [`Scanner`] is fed the decoded
//! sound (stereo, a fixed rate) as it streams in and keeps only a few numbers per ten
//! milliseconds, so an hour of sound costs a few megabytes and no file is written.
//!
//! - **Clipping.** A run of at least three samples at or very near full scale on one channel:
//!   a peak that was flattened by a recorder or an input that was too hot.
//! - **Plosives.** A burst of low frequencies (below about 150 Hz) lasting 20 to 150 ms that is
//!   far louder than the low end of the voice around it and has almost nothing above 1 kHz: the
//!   breath of a "p" or "b" on the microphone, not a word. (iZotope and others look for them in
//!   the 20 to 300 Hz band for the same reason.) A longer low rumble is a hum, not a plosive.
//! - **Noise.** The quietest steady stretch of the sound: its level is what a noise filter
//!   needs, and the stretch itself can be shown to the user, who can pick another.

use crate::fx::Span;

/// The time step of the per-frame numbers, seconds.
pub const HOP_SECS: f64 = 0.010;
/// A sample at or above this (of full scale 1.0) counts toward a clipped run.
const CLIP_LEVEL: f32 = 0.985;
/// Shortest run of such samples that is clipping.
const CLIP_RUN: usize = 3;
/// Clipped places closer than this are one (seconds), and each is widened by [`CLIP_PAD`].
const CLIP_JOIN: f64 = 0.020;
const CLIP_PAD: f64 = 0.002;
/// The low band for plosives (Hz), and the band above which a voice has most of its words.
const LOW_HZ: f32 = 150.0;
const HIGH_HZ: f32 = 1000.0;
/// A plosive lasts this long (seconds); a longer low sound is a rumble.
const POP_LEN: (f64, f64) = (0.020, 0.150);
/// What is added around a plosive when it is marked (seconds).
const POP_PAD: f64 = 0.015;
/// Frames the low end is compared with: the median of the second before.
const BASE_HOPS: usize = 100;
/// Quiet stretches this long (hops) are looked at for the noise level.
const NOISE_HOPS: usize = 30;
/// Below this a frame is digital silence, no noise to measure.
const SILENT_DB: f32 = -95.0;

/// One plosive found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pop {
    pub span: Span,
    /// How loud its low end is, dBFS (the louder, the more it is heard).
    pub level_db: f64,
}

/// The steady noise of a sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseEstimate {
    /// Its level, dBFS (RMS).
    pub floor_db: f64,
    /// The stretch it was measured on.
    pub sample: Span,
    /// The stretch is long enough (half a second) to trust.
    pub steady: bool,
    /// There is a real floor under the voice: the stretch is well below the voice's own level. A
    /// sound with no pauses (a tone, music, a voice that never stops) has none, and a "noise
    /// level" taken from it would be the voice itself.
    pub reliable: bool,
}

/// How sure the plosive search is before it marks something: 0 marks the surest only, 1 marks
/// anything that looks like one.
pub const DEFAULT_SENSITIVITY: f64 = 0.5;

/// What a scan found.
#[derive(Clone, Debug)]
pub struct AudioScan {
    pub seconds: f64,
    /// The loudest sample, dBFS.
    pub peak_db: f64,
    /// The loudness of the voice: the mean level of the frames that are not quiet, dBFS (RMS).
    pub loud_db: f64,
    pub clipped: Vec<Span>,
    pub noise: Option<NoiseEstimate>,
    /// Per frame of [`HOP_SECS`]: the whole level, the low band and the high band, dBFS. Kept so
    /// the plosive search can be run again with another sensitivity without reading the sound.
    full: Vec<f32>,
    low: Vec<f32>,
    high: Vec<f32>,
}

impl AudioScan {
    /// The plosives at `sensitivity` (0 to 1).
    pub fn pops(&self, sensitivity: f64) -> Vec<Pop> {
        find_pops(&self.low, &self.high, &self.full, sensitivity)
    }

    /// The noise level measured on `span` instead (a stretch the user chose).
    pub fn noise_on(&self, span: Span) -> Option<NoiseEstimate> {
        let a = (span.start / HOP_SECS).floor().max(0.0) as usize;
        let b = ((span.end / HOP_SECS).ceil() as usize).min(self.full.len());
        if b <= a + 2 {
            return None;
        }
        let db = mean_db(&self.full[a..b]);
        db.is_finite().then_some(NoiseEstimate {
            floor_db: f64::from(db),
            sample: span,
            steady: span.len() >= 0.5,
            // Chosen by the user: believed.
            reliable: true,
        })
    }
}

/// A second order filter (RBJ biquad), one channel.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn new(low_pass: bool, hz: f32, rate: u32) -> Biquad {
        let w = 2.0 * std::f32::consts::PI * hz / rate as f32;
        let (s, c) = (w.sin(), w.cos());
        let alpha = s / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = if low_pass {
            ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0)
        } else {
            ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0)
        };
        Biquad {
            b: [b0 / a0, b1 / a0, b2 / a0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
            z: [0.0; 2],
        }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

fn to_db(power: f32) -> f32 {
    if power <= 1e-12 {
        -120.0
    } else {
        10.0 * power.log10()
    }
}

/// Reads stereo frames as they arrive.
pub struct Scanner {
    rate: u32,
    hop: usize,
    in_hop: usize,
    sums: [f32; 3],
    low: Biquad,
    high: Biquad,
    full: Vec<f32>,
    lows: Vec<f32>,
    highs: Vec<f32>,
    peak: f32,
    samples: u64,
    run: usize,
    run_from: u64,
    clipped: Vec<Span>,
}

impl Scanner {
    pub fn new(rate: u32) -> Scanner {
        Scanner {
            rate,
            hop: ((f64::from(rate) * HOP_SECS).round() as usize).max(1),
            in_hop: 0,
            sums: [0.0; 3],
            low: Biquad::new(true, LOW_HZ, rate),
            high: Biquad::new(false, HIGH_HZ, rate),
            full: Vec::new(),
            lows: Vec::new(),
            highs: Vec::new(),
            peak: 0.0,
            samples: 0,
            run: 0,
            run_from: 0,
            clipped: Vec::new(),
        }
    }

    /// Seconds read so far.
    pub fn seconds(&self) -> f64 {
        self.samples as f64 / f64::from(self.rate)
    }

    pub fn push(&mut self, frames: &[[f32; 2]]) {
        for f in frames {
            let loud = f[0].abs().max(f[1].abs());
            self.peak = self.peak.max(loud);
            if loud >= CLIP_LEVEL {
                if self.run == 0 {
                    self.run_from = self.samples;
                }
                self.run += 1;
            } else {
                self.end_run();
            }
            let m = (f[0] + f[1]) * 0.5;
            let (l, h) = (self.low.run(m), self.high.run(m));
            self.sums[0] += m * m;
            self.sums[1] += l * l;
            self.sums[2] += h * h;
            self.in_hop += 1;
            if self.in_hop == self.hop {
                let n = self.hop as f32;
                self.full.push(to_db(self.sums[0] / n));
                self.lows.push(to_db(self.sums[1] / n));
                self.highs.push(to_db(self.sums[2] / n));
                self.sums = [0.0; 3];
                self.in_hop = 0;
            }
            self.samples += 1;
        }
    }

    fn end_run(&mut self) {
        if self.run >= CLIP_RUN {
            let r = f64::from(self.rate);
            self.clipped.push(Span::new(
                (self.run_from as f64 / r - CLIP_PAD).max(0.0),
                (self.run_from + self.run as u64) as f64 / r + CLIP_PAD,
            ));
        }
        self.run = 0;
    }

    /// The scan, `None` when nothing was read.
    pub fn finish(mut self) -> Option<AudioScan> {
        self.end_run();
        if self.samples == 0 {
            return None;
        }
        let mut clipped: Vec<Span> = Vec::new();
        for s in std::mem::take(&mut self.clipped) {
            match clipped.last_mut() {
                Some(last) if s.start - last.end <= CLIP_JOIN => last.end = last.end.max(s.end),
                _ => clipped.push(s),
            }
        }
        let loud_db = voice_level(&self.full);
        let mut noise = find_noise(&self.full);
        if let Some(n) = &mut noise {
            // A floor within 12 dB of the voice (or louder than -30 dBFS) is no floor.
            n.reliable = n.floor_db < f64::from(loud_db) - 12.0 && n.floor_db < -30.0;
        }
        Some(AudioScan {
            seconds: self.seconds(),
            peak_db: f64::from(to_db(self.peak * self.peak)),
            loud_db: f64::from(loud_db),
            clipped,
            noise,
            full: self.full,
            low: self.lows,
            high: self.highs,
        })
    }
}

/// Mean level (dBFS) of frames, by power.
fn mean_db(frames: &[f32]) -> f32 {
    if frames.is_empty() {
        return f32::NEG_INFINITY;
    }
    let p: f32 = frames.iter().map(|d| 10f32.powf(d / 10.0)).sum::<f32>() / frames.len() as f32;
    to_db(p)
}

/// The mean level of the frames within 25 dB of the loudest tenth: the voice, not the pauses.
fn voice_level(full: &[f32]) -> f32 {
    let mut sorted: Vec<f32> = full.iter().copied().filter(|d| *d > SILENT_DB).collect();
    if sorted.is_empty() {
        return -120.0;
    }
    sorted.sort_by(f32::total_cmp);
    let top = sorted[(sorted.len() * 9 / 10).min(sorted.len() - 1)];
    let voice: Vec<f32> = sorted.into_iter().filter(|d| *d >= top - 25.0).collect();
    mean_db(&voice)
}

/// The quietest steady stretch: the window of [`NOISE_HOPS`] frames with the least power,
/// widened while its neighbours stay within 3 dB of it. `None` when everything is silence.
fn find_noise(full: &[f32]) -> Option<NoiseEstimate> {
    if full.len() < NOISE_HOPS {
        return None;
    }
    let power: Vec<f32> = full
        .iter()
        .map(|d| {
            if *d <= SILENT_DB {
                0.0
            } else {
                10f32.powf(d / 10.0)
            }
        })
        .collect();
    // Window means by a running sum (in f64: over an hour of frames a f32 sum drifts, and a loud
    // passage leaves an error as big as a quiet floor).
    let mut best: Option<(usize, f32)> = None;
    let mut sum: f64 = power[..NOISE_HOPS].iter().map(|p| f64::from(*p)).sum();
    for i in 0..=power.len() - NOISE_HOPS {
        if i > 0 {
            sum += f64::from(power[i + NOISE_HOPS - 1]) - f64::from(power[i - 1]);
        }
        let mean = (sum.max(0.0) / NOISE_HOPS as f64) as f32;
        // A window with digital silence in it is no noise.
        let silent = power[i..i + NOISE_HOPS].contains(&0.0);
        if !silent && best.is_none_or(|(_, m)| mean < m) {
            best = Some((i, mean));
        }
    }
    let (at, mean) = best?;
    let limit = mean * 2.0; // +3 dB
    let (mut a, mut b) = (at, at + NOISE_HOPS);
    while a > 0 && power[a - 1] > 0.0 && power[a - 1] <= limit {
        a -= 1;
    }
    while b < power.len() && power[b] > 0.0 && power[b] <= limit {
        b += 1;
    }
    let sample = Span::new(a as f64 * HOP_SECS, b as f64 * HOP_SECS);
    Some(NoiseEstimate {
        floor_db: f64::from(to_db(mean)),
        steady: sample.len() >= 0.5,
        sample,
        reliable: true,
    })
}

/// The median of a window of recent values, kept sorted.
struct Median {
    sorted: Vec<f32>,
    order: std::collections::VecDeque<f32>,
    cap: usize,
}

impl Median {
    fn new(cap: usize) -> Median {
        Median {
            sorted: Vec::with_capacity(cap),
            order: Default::default(),
            cap,
        }
    }

    fn push(&mut self, v: f32) {
        if self.order.len() == self.cap
            && let Some(old) = self.order.pop_front()
            && let Ok(at) = self.sorted.binary_search_by(|x| x.total_cmp(&old))
        {
            self.sorted.remove(at);
        }
        let at = self.sorted.partition_point(|x| x.total_cmp(&v).is_lt());
        self.sorted.insert(at, v);
        self.order.push_back(v);
    }

    fn get(&self) -> Option<f32> {
        (!self.sorted.is_empty()).then(|| self.sorted[self.sorted.len() / 2])
    }
}

/// Plosives: runs of frames whose low end is far above its recent median and far above their
/// own high end, lasting 20 to 150 ms. `sensitivity` moves both margins.
fn find_pops(low: &[f32], high: &[f32], full: &[f32], sensitivity: f64) -> Vec<Pop> {
    let s = sensitivity.clamp(0.0, 1.0) as f32;
    // The low end must rise this much over the voice's usual, and exceed the high end by this.
    let rise = 12.0 - 6.0 * s;
    let over_high = 22.0 - 8.0 * s;
    let floor = -45.0 + 8.0 * s;
    let mut base = Median::new(BASE_HOPS);
    let mut flagged = vec![false; low.len()];
    for i in 0..low.len() {
        let reference = base.get();
        let hit = reference.is_some_and(|m| low[i] > (m + rise).max(floor))
            && low[i] - high[i] >= over_high
            && full[i] > floor - 10.0;
        flagged[i] = hit;
        // Frames inside a candidate would pull the median up toward the plosive itself.
        if !hit {
            base.push(low[i]);
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < flagged.len() {
        if !flagged[i] {
            i += 1;
            continue;
        }
        let from = i;
        while i < flagged.len() && flagged[i] {
            i += 1;
        }
        let len = (i - from) as f64 * HOP_SECS;
        if len >= POP_LEN.0 && len <= POP_LEN.1 {
            let level = low[from..i].iter().copied().fold(f32::MIN, f32::max);
            out.push(Pop {
                span: Span::new(
                    (from as f64 * HOP_SECS - POP_PAD).max(0.0),
                    i as f64 * HOP_SECS + POP_PAD,
                ),
                level_db: f64::from(level),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A deterministic noise in -1..1.
    fn noise(state: &mut u32) -> f32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    /// `secs` of a "voice": a 200 Hz tone with harmonics up to 3 kHz, at `amp`, over `hiss`.
    fn voice(secs: f64, amp: f32, hiss: f32) -> Vec<[f32; 2]> {
        let mut st = 7u32;
        (0..(secs * f64::from(RATE)) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let tone: f32 = (1..=15)
                    .map(|h| (2.0 * std::f32::consts::PI * 200.0 * h as f32 * t).sin() / h as f32)
                    .sum::<f32>()
                    * 0.25;
                let v = amp * tone + hiss * noise(&mut st);
                [v, v]
            })
            .collect()
    }

    fn scan(frames: &[[f32; 2]]) -> AudioScan {
        let mut s = Scanner::new(RATE);
        for chunk in frames.chunks(4800) {
            s.push(chunk);
        }
        s.finish().unwrap()
    }

    #[test]
    fn nothing_read_is_no_scan() {
        assert!(Scanner::new(RATE).finish().is_none());
    }

    #[test]
    fn a_flattened_peak_is_found_and_a_clean_one_is_not() {
        let mut x = voice(3.0, 0.5, 0.0);
        assert!(scan(&x).clipped.is_empty(), "clean");
        // Flatten the sound between 1.0 and 1.05 s.
        for f in &mut x[48_000..50_400] {
            *f = [f[0].signum() * 1.0, f[1]];
        }
        let s = scan(&x);
        assert_eq!(s.clipped.len(), 1, "{:?}", s.clipped);
        let c = s.clipped[0];
        assert!(c.start >= 0.99 && c.end <= 1.06, "{c:?}");
        assert!((s.peak_db - 0.0).abs() < 0.1, "{}", s.peak_db);
    }

    #[test]
    fn two_samples_at_the_top_are_not_clipping() {
        let mut x = voice(1.0, 0.3, 0.0);
        x[10_000] = [0.99, 0.0];
        x[10_001] = [0.99, 0.0];
        assert!(scan(&x).clipped.is_empty());
    }

    #[test]
    fn a_low_thump_in_the_middle_of_speech_is_a_plosive_and_speech_is_not() {
        let mut x = voice(4.0, 0.3, 0.002);
        assert!(scan(&x).pops(0.5).is_empty(), "speech alone");
        // A 60 ms burst of 70 Hz at 2.0 s, much louder than the voice's low end.
        for i in 0..2880 {
            let t = i as f32 / RATE as f32;
            let env = (std::f32::consts::PI * i as f32 / 2880.0).sin();
            let v = 0.7 * env * (2.0 * std::f32::consts::PI * 70.0 * t).sin();
            let at = 96_000 + i;
            x[at][0] += v;
            x[at][1] += v;
        }
        let pops = scan(&x).pops(0.5);
        assert_eq!(pops.len(), 1, "{pops:?}");
        let p = pops[0].span;
        assert!(
            p.start > 1.9 && p.start < 2.03 && p.end > 2.05 && p.end < 2.15,
            "{p:?}"
        );
    }

    #[test]
    fn a_long_rumble_is_not_a_plosive() {
        let mut x = voice(4.0, 0.3, 0.002);
        for i in 0..48_000 {
            let t = i as f32 / RATE as f32;
            let v = 0.5 * (2.0 * std::f32::consts::PI * 60.0 * t).sin();
            x[48_000 + i][0] += v;
            x[48_000 + i][1] += v;
        }
        assert!(scan(&x).pops(0.5).is_empty());
    }

    #[test]
    fn the_quietest_steady_stretch_gives_the_noise_level() {
        // 1 s of hiss at about -46 dBFS, then 3 s of voice over the same hiss.
        let hiss = 0.0071; // uniform noise: rms = a / sqrt(3), about -47.7 dBFS
        let mut x = voice(1.0, 0.0, hiss);
        x.extend(voice(3.0, 0.3, hiss));
        let n = scan(&x).noise.unwrap();
        assert!(n.steady);
        assert!(
            n.sample.start < 0.1 && n.sample.end > 0.8 && n.sample.end < 1.2,
            "{n:?}"
        );
        assert!((n.floor_db + 47.7).abs() < 1.5, "{}", n.floor_db);
    }

    #[test]
    fn a_voice_that_never_pauses_has_no_reliable_noise_floor() {
        let x = voice(4.0, 0.3, 0.0005);
        let n = scan(&x).noise.unwrap();
        assert!(!n.reliable, "{n:?}");
        // With pauses it has.
        let mut y = voice(1.0, 0.0, 0.0071);
        y.extend(voice(3.0, 0.3, 0.0071));
        assert!(scan(&y).noise.unwrap().reliable);
    }

    #[test]
    fn a_stretch_the_user_chose_is_measured_as_it_is() {
        let mut x = voice(2.0, 0.0, 0.01);
        x.extend(voice(2.0, 0.3, 0.01));
        let s = scan(&x);
        let quiet = s.noise_on(Span::new(0.2, 1.2)).unwrap();
        let loud = s.noise_on(Span::new(2.5, 3.5)).unwrap();
        assert!(loud.floor_db > quiet.floor_db + 10.0, "{quiet:?} {loud:?}");
        assert!(s.noise_on(Span::new(1.0, 1.01)).is_none(), "too short");
    }

    #[test]
    fn digital_silence_has_no_noise_to_measure() {
        let x = vec![[0.0f32; 2]; RATE as usize * 2];
        assert!(scan(&x).noise.is_none());
    }

    #[test]
    fn the_voice_level_is_the_level_of_the_loud_parts() {
        let mut x = voice(2.0, 0.0, 0.001);
        x.extend(voice(2.0, 0.4, 0.001));
        let s = scan(&x);
        assert!(s.loud_db > -25.0 && s.loud_db < -8.0, "{}", s.loud_db);
    }

    #[test]
    fn a_higher_sensitivity_finds_at_least_what_a_lower_one_does() {
        let mut x = voice(3.0, 0.3, 0.002);
        for i in 0..1920 {
            let env = (std::f32::consts::PI * i as f32 / 1920.0).sin();
            let v = 0.3 * env * (2.0 * std::f32::consts::PI * 80.0 * i as f32 / RATE as f32).sin();
            x[48_000 + i][0] += v;
            x[48_000 + i][1] += v;
        }
        let s = scan(&x);
        assert!(s.pops(1.0).len() >= s.pops(0.0).len());
    }
}
