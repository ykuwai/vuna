//! Coarse audio peaks for the strip's waveform: mono 16-bit samples reduced to the loudest
//! sample of each small slice of time. Pure; the decoding is in `ffmpeg::waveform`.

/// Sample rate the waveform is decoded at. Plenty for seeing speech and silence.
pub const RATE: u32 = 8000;
/// Buckets per second of audio the waveform is reduced to: 10 ms each, so zooming in on a long
/// video still shows the words.
pub const BUCKETS_PER_SEC: f64 = 100.0;
/// Fewest buckets a file comes to (a short take keeps fine detail).
pub const MIN_BUCKETS: usize = 4000;
/// Most buckets a file comes to (200 KB of `u8`); a longer file gets fewer per second.
pub const MAX_BUCKETS: usize = 200_000;

/// About how many buckets a file of `duration_secs` is reduced to: [`BUCKETS_PER_SEC`], within
/// [`MIN_BUCKETS`] and [`MAX_BUCKETS`]. An unknown length (0) gets the minimum's worth of
/// seconds at a plain 50 per second, so nothing is ever kept per sample.
pub fn buckets_for(duration_secs: f64) -> usize {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return MIN_BUCKETS;
    }
    ((duration_secs * BUCKETS_PER_SEC).round() as usize).clamp(MIN_BUCKETS, MAX_BUCKETS)
}
/// Peaks below this (of 32768) count as silence: a quiet file is not stretched to full height.
const FLOOR: u16 = 1024;

/// Reduces little-endian `i16` PCM to peaks as it streams in.
pub struct PeakBuilder {
    per_bucket: usize,
    rate: u32,
    peak: u16,
    n: usize,
    carry: Option<u8>,
    out: Vec<u16>,
}

impl PeakBuilder {
    /// `duration_secs` is the file's, so that it comes to about `buckets` buckets.
    pub fn new(duration_secs: f64, rate: u32, buckets: usize) -> PeakBuilder {
        // An unknown length: 50 buckets a second, as a stream of that length would come to.
        let total = if duration_secs > 0.0 {
            duration_secs * f64::from(rate)
        } else {
            buckets.max(1) as f64 * f64::from(rate) / 50.0
        };
        let per_bucket = (total / buckets.max(1) as f64).round().max(1.0) as usize;
        PeakBuilder {
            per_bucket,
            rate,
            peak: 0,
            n: 0,
            carry: None,
            out: Vec::new(),
        }
    }

    pub fn push_samples(&mut self, samples: &[i16]) {
        for &s in samples {
            self.peak = self.peak.max(s.unsigned_abs());
            self.n += 1;
            if self.n == self.per_bucket {
                self.out.push(self.peak);
                self.peak = 0;
                self.n = 0;
            }
        }
    }

    /// Raw bytes from a pipe, which may split a sample.
    pub fn push_bytes(&mut self, bytes: &[u8]) {
        let mut bytes = bytes;
        if let Some(lo) = self.carry.take() {
            let Some((&hi, rest)) = bytes.split_first() else {
                self.carry = Some(lo);
                return;
            };
            self.push_samples(&[i16::from_le_bytes([lo, hi])]);
            bytes = rest;
        }
        let (pairs, rest) = bytes.as_chunks::<2>();
        if let [lo] = rest {
            self.carry = Some(*lo);
        }
        let mut block = [0i16; 512];
        let mut k = 0;
        for p in pairs {
            block[k] = i16::from_le_bytes([p[0], p[1]]);
            k += 1;
            if k == block.len() {
                self.push_samples(&block);
                k = 0;
            }
        }
        self.push_samples(&block[..k]);
    }

    /// The peaks, 0..=255 against the 98th percentile (or against a floor when all is quiet).
    /// `None` when there was nothing to see.
    pub fn finish(mut self) -> Option<Peaks> {
        if self.n > 0 {
            self.out.push(self.peak);
        }
        let max = self.out.iter().copied().max()?;
        // Against a high percentile, not the loudest peak: one bang in a recording must not
        // flatten the speech around it. A square root makes quiet speech readable.
        let mut sorted = self.out.clone();
        sorted.sort_unstable();
        let loud = sorted[(sorted.len() * 98 / 100).min(sorted.len() - 1)];
        let top = loud.max(FLOOR).min(max.max(FLOOR));
        let levels = self
            .out
            .iter()
            .map(|&p| {
                let x = (f32::from(p) / f32::from(top)).min(1.0);
                (x.sqrt() * 255.0) as u8
            })
            .collect();
        Some(Peaks {
            bucket_secs: self.per_bucket as f64 / f64::from(self.rate),
            levels,
            top,
        })
    }
}

/// Loudness per slice of time, from the start of the audio.
#[derive(Clone, Debug, PartialEq)]
pub struct Peaks {
    pub bucket_secs: f64,
    pub levels: Vec<u8>,
    /// The raw peak (of 32768) that `levels` call full height: what this file was shown
    /// against. Two files shown against the same reference have waveforms as loud as they
    /// sound ([`Peaks::loudness_ratio`]). 0 when it is not known.
    pub top: u16,
}

impl Peaks {
    /// The peaks of `[from, to)` seconds only (a trimmed clip shows the part it uses).
    pub fn slice(&self, from: f64, to: f64) -> Peaks {
        let b = self.bucket_secs.max(1e-9);
        let n = self.levels.len();
        let i0 = ((from / b).floor().max(0.0) as usize).min(n);
        let i1 = ((to / b).ceil().max(0.0) as usize).clamp(i0, n);
        Peaks {
            bucket_secs: self.bucket_secs,
            levels: self.levels[i0..i1].to_vec(),
            top: self.top,
        }
    }

    /// The factor that takes this file's bars (drawn against its own `top`) to the scale of
    /// `reference` (another file's peaks): the bars of both then show how loud each is, on the
    /// reference's scale. The bars are the square root of the peak over `top`, so the factor is
    /// the square root of the ratio of the two tops. 1 when either scale is not known.
    pub fn bar_factor(&self, reference: &Peaks) -> f32 {
        if self.top == 0 || reference.top == 0 {
            1.0
        } else {
            (f32::from(self.top) / f32::from(reference.top)).sqrt()
        }
    }

    /// `n` bars over `[from, to)` seconds, each 0..=1: the loudest bucket under it, 0 where
    /// there is no audio. The window draws them across its width, so no aspect ratio is involved.
    pub fn bars(&self, from: f64, to: f64, n: usize) -> Vec<f32> {
        let b = self.bucket_secs.max(1e-9);
        let n = n.max(1);
        let step = (to - from).max(1e-9) / n as f64;
        (0..n)
            .map(|i| {
                let t0 = from + i as f64 * step;
                let t1 = t0 + step;
                let i0 = (t0 / b).floor().max(0.0) as usize;
                let i1 = ((t1 / b).ceil().max(0.0) as usize).max(i0 + 1);
                self.levels
                    .iter()
                    .skip(i0)
                    .take(i1 - i0)
                    .copied()
                    .max()
                    .map_or(0.0, |l| f32::from(l) / 255.0)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn two_files_are_drawn_on_one_scale_by_the_bar_factor() {
        // The same tone, one ten times louder than the other.
        let make = |amp: i16| {
            let mut b = PeakBuilder::new(10.0, 8000, 100);
            b.push_samples(&vec![amp; 80_000]);
            b.finish().unwrap()
        };
        let (quiet, loud) = (make(3000), make(30000));
        // Each is drawn full height against its own scale...
        assert_eq!(quiet.levels[10], loud.levels[10]);
        // ...and on the quiet one's scale the loud one is sqrt(10) times as tall.
        let k = loud.bar_factor(&quiet);
        assert!((k - 10f32.sqrt()).abs() < 0.01, "{k}");
        assert!((quiet.bar_factor(&quiet) - 1.0).abs() < 1e-6);
        let unknown = Peaks {
            bucket_secs: 0.1,
            levels: vec![1],
            top: 0,
        };
        assert_eq!(unknown.bar_factor(&quiet), 1.0);
    }

    #[test]
    fn the_file_comes_to_about_the_target_number_of_buckets() {
        let mut b = PeakBuilder::new(10.0, 8000, 100);
        b.push_samples(&vec![1000; 80_000]);
        let p = b.finish().unwrap();
        assert_eq!(p.levels.len(), 100);
        assert!((p.bucket_secs - 0.1).abs() < 1e-9);
        assert!((p.bucket_secs * p.levels.len() as f64 - 10.0).abs() < 1e-9);
    }

    #[test]
    fn bucket_counts_grow_with_the_length_within_limits() {
        // A short take keeps the minimum, a video gets 100 a second, a very long one the cap.
        assert_eq!(buckets_for(10.0), MIN_BUCKETS);
        assert_eq!(buckets_for(0.0), MIN_BUCKETS);
        assert_eq!(buckets_for(f64::NAN), MIN_BUCKETS);
        assert_eq!(buckets_for(20.0 * 60.0), 120_000);
        assert_eq!(buckets_for(3.0 * 3600.0), MAX_BUCKETS);
        // A 20 minute video really comes out that fine (one byte a bucket).
        let mut b = PeakBuilder::new(1200.0, RATE, buckets_for(1200.0));
        b.push_samples(&vec![2000; 8000 * 60]);
        let p = b.finish().unwrap();
        assert_eq!(
            p.levels.len(),
            6000,
            "100 buckets for each of the 60 s pushed"
        );
        assert!((p.bucket_secs - 0.01).abs() < 1e-9);
        // An unknown length never makes a bucket of a sample.
        let mut b = PeakBuilder::new(0.0, RATE, buckets_for(0.0));
        b.push_samples(&vec![2000; 8000]);
        assert_eq!(b.finish().unwrap().levels.len(), 50);
    }

    #[test]
    fn zooming_in_on_a_long_file_shows_its_detail() {
        // Two bursts a second apart in a 20 minute file: a view of 4 s sees both as separate bars.
        let n = buckets_for(1200.0);
        let b = 1200.0 / n as f64;
        let mut levels = vec![10u8; n];
        levels[(100.0 / b) as usize] = 255;
        levels[(101.0 / b) as usize] = 255;
        let p = Peaks {
            top: 0,
            bucket_secs: b,
            levels,
        };
        let bars = p.bars(99.0, 103.0, 8);
        assert_eq!(bars.iter().filter(|&&v| v > 0.9).count(), 2);
    }

    #[test]
    fn a_bucket_keeps_its_loudest_sample_whatever_the_sign() {
        let mut b = PeakBuilder::new(0.0, 8000, 1);
        b.per_bucket = 4;
        b.push_samples(&[0, -20000, 5, 0, 100, 200, 300, 400]);
        let p = b.finish().unwrap();
        assert_eq!(
            p.levels,
            vec![255, ((400f32 / 20000.0).sqrt() * 255.0) as u8]
        );
    }

    #[test]
    fn a_short_last_bucket_is_kept_and_nothing_is_none() {
        let mut b = PeakBuilder::new(0.0, 8000, 1);
        b.per_bucket = 3;
        b.push_samples(&[10, 20, 30, 5]);
        assert_eq!(b.finish().unwrap().levels.len(), 2);
        assert!(PeakBuilder::new(1.0, 8000, 10).finish().is_none());
    }

    #[test]
    fn a_quiet_file_is_not_stretched_to_full_height() {
        let mut b = PeakBuilder::new(0.0, 8000, 1);
        b.per_bucket = 2;
        b.push_samples(&[100, 50]);
        assert!(b.finish().unwrap().levels[0] < 90);
    }

    #[test]
    fn one_bang_does_not_flatten_the_speech_around_it() {
        let mut b = PeakBuilder::new(0.0, 8000, 1);
        b.per_bucket = 1;
        let mut s = vec![6000i16; 200];
        s[100] = 32000;
        b.push_samples(&s);
        let levels = b.finish().unwrap().levels;
        // The speech reads well above a flat line, the bang is clipped to the top.
        assert!(levels[0] > 120, "{}", levels[0]);
        assert_eq!(levels[100], 255);
    }

    #[test]
    fn bars_cover_the_asked_seconds_and_are_empty_past_the_audio() {
        let p = Peaks {
            top: 0,
            bucket_secs: 1.0,
            levels: vec![255, 0, 0, 51],
        };
        // The whole file in two bars: the loud first bucket, then the quieter pair.
        assert_eq!(p.bars(0.0, 4.0, 2), vec![1.0, 0.2]);
        // A view that reaches past the end shows nothing there.
        assert_eq!(p.bars(2.0, 8.0, 3), vec![0.2, 0.0, 0.0]);
        // More bars than buckets: each bar still looks at one bucket.
        assert_eq!(p.bars(0.0, 1.0, 4), vec![1.0; 4]);
    }

    #[test]
    fn bytes_may_split_a_sample_anywhere() {
        let samples: Vec<i16> = (0..2000).map(|i| ((i * 37) % 3000 - 1500) as i16).collect();
        let bytes = pcm(&samples);
        let mut whole = PeakBuilder::new(0.0, 8000, 1);
        whole.per_bucket = 7;
        whole.push_samples(&samples);
        let mut cut = PeakBuilder::new(0.0, 8000, 1);
        cut.per_bucket = 7;
        for piece in bytes.chunks(13) {
            cut.push_bytes(piece);
        }
        assert_eq!(whole.finish(), cut.finish());
    }

    #[test]
    fn a_slice_keeps_the_buckets_of_its_seconds() {
        let p = Peaks {
            top: 0,
            bucket_secs: 0.5,
            levels: (0..10).collect(),
        };
        assert_eq!(p.slice(1.0, 2.0).levels, vec![2, 3]);
        assert_eq!(p.slice(1.2, 2.1).levels, vec![2, 3, 4]);
        assert_eq!(p.slice(-1.0, 99.0).levels.len(), 10);
        assert!(p.slice(9.0, 3.0).levels.is_empty());
    }
}
