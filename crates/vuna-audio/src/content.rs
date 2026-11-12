//! Telling speech from music by listening (D-083): a light look at a few seconds of the sound,
//! for the files whose tags do not settle it (see [`crate::spoken::decide`]).
//!
//! The scan decodes three windows of [`WINDOW_SECONDS`] each (at a quarter, half and three
//! quarters of the file, away from intros and applause) as mono at [`RATE`] Hz, and gives each
//! window to [`features`]. Four cheap measures, on frames of 32 ms, tell the two apart:
//!
//! - the share of quiet frames (below half the window's mean loudness): speech pauses between
//!   words and phrases, music rarely stops;
//! - the share of frames that cross zero far more often than the window's average: the hiss of
//!   consonants between voiced vowels, which music has much less of;
//! - how regular the onsets are: the strongest repeat of the onset strength between 0.25 s and
//!   1 s, a beat (240 to 60 a minute), which speech lacks;
//! - the loudness range (the 90th against the 10th percentile, capped): pauses make speech's wide.
//!
//! A logistic score of the four, fitted on a labelled set of synthetic speech and real music
//! (see the report in the commit that added this), gives each window a chance of being speech.
//! [`classify`] answers only when every window agrees with a clear margin, and answers speech
//! only for a file long enough to give three windows: otherwise it says [`Content::Unknown`],
//! and the tags decide as they did before. Speech over a music bed, singing and sound effects
//! mostly come out unknown.
//!
//! Everything here is plain arithmetic on samples: no decoding, no file, no allocation beyond
//! the frames of one window. A window costs well under a millisecond.

/// The sample rate the windows are decoded at.
pub const RATE: u32 = 8000;
/// How long each window is.
pub const WINDOW_SECONDS: f64 = 5.0;
/// A frame: 256 samples, 32 ms at [`RATE`].
const FRAME: usize = 256;
/// Fewer frames than this (about 2 s) say too little.
const MIN_FRAMES: usize = 64;
/// A window quieter than this on average (about -60 dBFS) is silence: it says nothing.
const SILENCE: f32 = 1e-3;
/// The loudness range counts up to this many dB: digital silence between words would otherwise
/// make a clean recording look far more like speech than a real one.
const RANGE_CAP: f32 = 45.0;
/// The window's chance of being speech must be at least this for speech, at most
/// `1 - SURE` for music.
const SURE: f64 = 0.85;

/// The logistic score: weights of the share of quiet frames, of high zero-crossing frames, of
/// the onset regularity and of the loudness range (as a share of [`RANGE_CAP`]), and the bias.
const WEIGHTS: [f64; 4] = [7.125, 12.351, -7.479, 6.120];
const BIAS: f64 = -4.325;

/// What the sound of a file is, as far as [`classify`] can tell. Stored by the library as a
/// number ([`Content::code`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    /// No clear answer (or nothing could be decoded): the tags decide.
    Unknown,
    Music,
    Speech,
}

impl Content {
    /// The number the library keeps: 0 unknown, 1 music, 2 speech.
    pub fn code(self) -> u8 {
        match self {
            Content::Unknown => 0,
            Content::Music => 1,
            Content::Speech => 2,
        }
    }

    /// The content a stored number names; anything else is unknown.
    pub fn from_code(code: u8) -> Content {
        match code {
            1 => Content::Music,
            2 => Content::Speech,
            _ => Content::Unknown,
        }
    }
}

/// Where the windows of a file of `duration` seconds start: at a quarter, half and three
/// quarters of it, or once in the middle of a file shorter than 30 s, and none for a file
/// shorter than 8 s (or of unknown length).
pub fn windows(duration: Option<f64>) -> Vec<f64> {
    let Some(d) = duration.filter(|d| d.is_finite()) else {
        return Vec::new();
    };
    let half = WINDOW_SECONDS / 2.0;
    if d < 8.0 {
        Vec::new()
    } else if d < 30.0 {
        vec![(d / 2.0 - half).max(0.0)]
    } else {
        [0.25, 0.5, 0.75].iter().map(|f| d * f - half).collect()
    }
}

/// What one window measures (see the module's notes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Features {
    /// The share of frames below half the window's mean loudness, 0..=1.
    pub quiet: f32,
    /// The share of frames that cross zero more than 1.5 times as often as the average, 0..=1.
    pub hiss: f32,
    /// The strongest repeat of the onset strength between 0.25 s and 1 s, -1..=1.
    pub beat: f32,
    /// The 90th minus the 10th percentile of the frames' loudness, in dB, at most 45.
    pub range: f32,
}

impl Features {
    /// The chance that the window is speech, 0..=1.
    pub fn speech(&self) -> f64 {
        let x = [
            f64::from(self.quiet),
            f64::from(self.hiss),
            f64::from(self.beat),
            f64::from(self.range / RANGE_CAP),
        ];
        let z: f64 = x.iter().zip(WEIGHTS).map(|(x, w)| x * w).sum::<f64>() + BIAS;
        1.0 / (1.0 + (-z).exp())
    }
}

/// The features of one window of mono samples at [`RATE`] (-1..=1). `None` for a window too
/// short or silent to say anything.
pub fn features(samples: &[f32]) -> Option<Features> {
    let frames = samples.len() / FRAME;
    if frames < MIN_FRAMES {
        return None;
    }
    let frame = |t: usize| &samples[t * FRAME..(t + 1) * FRAME];
    let rms: Vec<f32> = (0..frames)
        .map(|t| (frame(t).iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt() + 1e-9)
        .collect();
    let mean = rms.iter().sum::<f32>() / frames as f32;
    if mean < SILENCE {
        return None;
    }
    let share = |n: usize| n as f32 / frames as f32;
    let quiet = share(rms.iter().filter(|r| **r < 0.5 * mean).count());
    let crossings: Vec<f32> = (0..frames)
        .map(|t| {
            let f = frame(t);
            let n = f.windows(2).filter(|w| sign(w[0]) != sign(w[1])).count();
            n as f32 / (FRAME - 1) as f32
        })
        .collect();
    let mean_cross = crossings.iter().sum::<f32>() / frames as f32;
    let hiss = share(crossings.iter().filter(|z| **z > 1.5 * mean_cross).count());
    let mut loud: Vec<f32> = rms.iter().map(|r| 20.0 * r.log10()).collect();
    loud.sort_by(f32::total_cmp);
    let range = (percentile(&loud, 0.9) - percentile(&loud, 0.1)).min(RANGE_CAP);
    let beat = onset_regularity(samples, frames);
    Some(Features {
        quiet,
        hiss,
        beat,
        range,
    })
}

fn sign(x: f32) -> i8 {
    if x > 0.0 {
        1
    } else if x < 0.0 {
        -1
    } else {
        0
    }
}

/// The `q`-quantile of the sorted `values`, interpolated between the two nearest.
fn percentile(sorted: &[f32], q: f32) -> f32 {
    let at = q * (sorted.len() - 1) as f32;
    let (lo, hi) = (at.floor() as usize, at.ceil() as usize);
    sorted[lo] + (sorted[hi] - sorted[lo]) * (at - lo as f32)
}

/// The onset strength of each frame (how much the log spectrum rose since the frame before,
/// summed over the bins), and its strongest normalised repeat at a lag of 0.25 s to 1 s.
fn onset_regularity(samples: &[f32], frames: usize) -> f32 {
    let fft = Fft::new();
    let mut previous: Option<Vec<f32>> = None;
    let mut onsets: Vec<f32> = Vec::with_capacity(frames);
    for t in 0..frames {
        let spectrum = fft.log_magnitudes(&samples[t * FRAME..(t + 1) * FRAME]);
        if let Some(before) = &previous {
            onsets.push(
                spectrum
                    .iter()
                    .zip(before)
                    .map(|(now, was)| (now - was).max(0.0))
                    .sum(),
            );
        }
        previous = Some(spectrum);
    }
    let mean = onsets.iter().sum::<f32>() / onsets.len().max(1) as f32;
    for o in &mut onsets {
        *o -= mean;
    }
    let at = |lag: usize| -> f32 {
        onsets
            .iter()
            .zip(&onsets[lag.min(onsets.len())..])
            .map(|(a, b)| a * b)
            .sum()
    };
    let energy = at(0);
    if energy <= 0.0 {
        return 0.0;
    }
    let per_second = f64::from(RATE) / FRAME as f64;
    let first = (0.25 * per_second).ceil() as usize;
    let last = (1.0 * per_second).floor() as usize;
    (first..=last.min(onsets.len().saturating_sub(1)))
        .map(|lag| at(lag) / energy)
        .fold(f32::MIN, f32::max)
        .max(-1.0)
}

/// The answer for a file from its windows' features (`None` for a window that said nothing).
/// Music when every window is clearly music; speech when there are three windows and every one
/// is clearly speech; unknown otherwise.
pub fn classify(windows: &[Option<Features>]) -> Content {
    let heard: Vec<f64> = windows.iter().flatten().map(Features::speech).collect();
    if heard.is_empty() || heard.len() * 2 < windows.len() {
        return Content::Unknown;
    }
    if heard.len() >= 3 && heard.iter().all(|p| *p >= SURE) {
        Content::Speech
    } else if heard.iter().all(|p| *p <= 1.0 - SURE) {
        Content::Music
    } else {
        Content::Unknown
    }
}

/// A radix-2 FFT of [`FRAME`] points, with its Hann window and twiddles made once.
struct Fft {
    window: Vec<f32>,
    cos: Vec<f32>,
    sin: Vec<f32>,
}

impl Fft {
    fn new() -> Fft {
        let n = FRAME;
        let tau = std::f32::consts::TAU;
        Fft {
            // As numpy's `hanning`: symmetric, zero at both ends.
            window: (0..n)
                .map(|i| 0.5 - 0.5 * (tau * i as f32 / (n - 1) as f32).cos())
                .collect(),
            cos: (0..n / 2)
                .map(|k| (tau * k as f32 / n as f32).cos())
                .collect(),
            sin: (0..n / 2)
                .map(|k| -(tau * k as f32 / n as f32).sin())
                .collect(),
        }
    }

    /// `ln(|X_k| + 1e-6)` for the bins 0..=N/2 of the windowed frame.
    fn log_magnitudes(&self, frame: &[f32]) -> Vec<f32> {
        let n = FRAME;
        let bits = n.trailing_zeros();
        let mut re = vec![0.0f32; n];
        let mut im = vec![0.0f32; n];
        for (i, (x, w)) in frame.iter().zip(&self.window).enumerate() {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            re[j] = x * w;
        }
        let mut size = 2;
        while size <= n {
            let half = size / 2;
            let step = n / size;
            for start in (0..n).step_by(size) {
                for k in 0..half {
                    let (c, s) = (self.cos[k * step], self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let tr = re[b] * c - im[b] * s;
                    let ti = re[b] * s + im[b] * c;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            size *= 2;
        }
        (0..=n / 2)
            .map(|k| ((re[k] * re[k] + im[k] * im[k]).sqrt() + 1e-6).ln())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = RATE as f32;

    fn seconds(s: f32) -> usize {
        (s * SR) as usize
    }

    /// A small, repeatable noise source.
    struct Noise(u32);

    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
        }
    }

    /// Three steady tones with a drum hit every half second: a plain piece of music.
    fn music(len: f32) -> Vec<f32> {
        let mut noise = Noise(7);
        (0..seconds(len))
            .map(|i| {
                let t = i as f32 / SR;
                let chord: f32 = [220.0f32, 277.2, 329.6]
                    .iter()
                    .map(|f| (std::f32::consts::TAU * f * t).sin())
                    .sum::<f32>()
                    * 0.15;
                let since = t % 0.5;
                let kick = if since < 0.06 {
                    noise.next() * 0.5 * (1.0 - since / 0.06)
                } else {
                    0.0
                };
                chord + kick
            })
            .collect()
    }

    /// Something shaped like speech: voiced "syllables" about four a second (a buzz whose pitch
    /// moves), each led by a short hiss, with a pause after every few, and a faint room noise.
    fn speechlike(len: f32) -> Vec<f32> {
        let mut noise = Noise(11);
        let mut out = Vec::with_capacity(seconds(len));
        let mut t = 0.0f32;
        let mut syllable = 0u32;
        while out.len() < seconds(len) {
            syllable += 1;
            let voiced = 0.12 + 0.08 * ((syllable * 37 % 11) as f32 / 11.0);
            let hiss = 0.04;
            let pitch = 110.0 + 40.0 * ((syllable * 13 % 7) as f32 / 7.0);
            for i in 0..seconds(hiss) {
                let _ = i;
                out.push(noise.next() * 0.2);
            }
            for i in 0..seconds(voiced) {
                let s = i as f32 / SR;
                let env = (std::f32::consts::PI * s / voiced).sin();
                let f = pitch * (1.0 + 0.2 * s / voiced);
                let buzz: f32 = (1..6)
                    .map(|h| (std::f32::consts::TAU * f * h as f32 * (t + s)).sin() / h as f32)
                    .sum();
                out.push(buzz * env * 0.3);
            }
            t += hiss + voiced;
            let gap = if syllable.is_multiple_of(5) {
                0.45
            } else {
                0.05
            };
            for _ in 0..seconds(gap) {
                out.push(noise.next() * 0.002);
            }
            t += gap;
        }
        out.truncate(seconds(len));
        out
    }

    #[test]
    fn the_windows_keep_away_from_the_ends_and_need_a_length() {
        assert!(windows(None).is_empty());
        assert!(windows(Some(5.0)).is_empty());
        assert_eq!(windows(Some(20.0)), [7.5]);
        assert_eq!(windows(Some(200.0)), [47.5, 97.5, 147.5]);
        assert!(windows(Some(f64::NAN)).is_empty());
    }

    #[test]
    fn silence_and_short_windows_say_nothing() {
        assert_eq!(features(&vec![0.0; seconds(5.0)]), None);
        assert_eq!(features(&vec![0.0005; seconds(5.0)]), None);
        assert_eq!(features(&music(1.0)), None);
    }

    #[test]
    fn a_steady_tone_has_no_quiet_frames_no_hiss_and_a_narrow_range() {
        let tone: Vec<f32> = (0..seconds(5.0))
            .map(|i| 0.3 * (std::f32::consts::TAU * 440.0 * i as f32 / SR).sin())
            .collect();
        let f = features(&tone).unwrap();
        assert_eq!(f.quiet, 0.0);
        assert_eq!(f.hiss, 0.0);
        assert!(f.range < 1.0, "{f:?}");
    }

    #[test]
    fn a_beat_every_half_second_is_regular() {
        let f = features(&music(5.0)).unwrap();
        assert!(f.beat > 0.5, "{f:?}");
        assert!(f.quiet < 0.1, "{f:?}");
        assert!(f.speech() < 0.15, "{f:?}");
    }

    #[test]
    fn speech_has_pauses_hiss_and_a_wide_range() {
        let f = features(&speechlike(5.0)).unwrap();
        assert!(f.quiet > 0.2, "{f:?}");
        assert!(f.hiss > 0.1, "{f:?}");
        assert!(f.range > 30.0, "{f:?}");
        assert!(f.speech() > 0.85, "{f:?}");
    }

    #[test]
    fn the_range_is_capped() {
        // Words between stretches of digital silence: a range of far more than the cap.
        let mut s = speechlike(5.0);
        for (i, x) in s.iter_mut().enumerate() {
            if (i / 4000) % 2 == 1 {
                *x = 0.0;
            }
        }
        assert_eq!(features(&s).unwrap().range, RANGE_CAP);
    }

    #[test]
    fn a_file_is_speech_only_when_three_windows_agree() {
        let speech = features(&speechlike(5.0));
        let music = features(&music(5.0));
        assert_eq!(classify(&[speech; 3]), Content::Speech);
        assert_eq!(classify(&[music; 3]), Content::Music);
        // One window (a short file) can say music, never speech.
        assert_eq!(classify(&[music]), Content::Music);
        assert_eq!(classify(&[speech]), Content::Unknown);
        // Windows that disagree, or that mostly said nothing, give no answer.
        assert_eq!(classify(&[speech, music, speech]), Content::Unknown);
        assert_eq!(classify(&[music, None, None]), Content::Unknown);
        assert_eq!(classify(&[]), Content::Unknown);
    }

    #[test]
    fn the_fft_finds_a_tone_in_its_bin() {
        let fft = Fft::new();
        // Bin 32 of 256 at 8 kHz is 1 kHz.
        let frame: Vec<f32> = (0..FRAME)
            .map(|i| (std::f32::consts::TAU * 32.0 * i as f32 / FRAME as f32).sin())
            .collect();
        let mags = fft.log_magnitudes(&frame);
        let peak = (0..mags.len())
            .max_by(|a, b| mags[*a].total_cmp(&mags[*b]))
            .unwrap();
        assert_eq!(peak, 32);
        // A windowed unit sine of 256 points: the peak is N/4 (the Hann window halves it).
        assert!((mags[32].exp() - 64.0).abs() < 1.0, "{}", mags[32].exp());
    }

    #[test]
    fn content_codes_round_trip() {
        for c in [Content::Unknown, Content::Music, Content::Speech] {
            assert_eq!(Content::from_code(c.code()), c);
        }
        assert_eq!(Content::from_code(9), Content::Unknown);
    }
}
