//! A streaming sample rate converter for the writer thread (never the callback): a windowed sinc
//! (Blackman window) evaluated at each output position, normalised to unity gain. Used only when
//! the device cannot deliver 48 kHz. Output sample `n` lies exactly at input position
//! `n * in_rate / out_rate` (integer arithmetic, no drift), so output sample 0 is the time of
//! input sample 0 and the take's start time carries over unchanged.

use std::f64::consts::PI;

/// Zero crossings of the sinc on each side, at the output's bandwidth.
const ZERO_CROSSINGS: f64 = 16.0;
/// Cutoff as a fraction of the lower Nyquist frequency, leaving room for the transition band.
const CUTOFF: f64 = 0.94;
/// Kernel table entries per input sample; values between entries are interpolated linearly.
const OVERSAMPLE: usize = 512;

pub struct Resampler {
    in_rate: u64,
    out_rate: u64,
    /// Taps on each side of the centre, in input samples.
    half: usize,
    /// The kernel at x = i / OVERSAMPLE - half, plus one entry past the end.
    table: Vec<f64>,
    /// Input history; `buf[0]` is padded index `base`. The padding is `half` zeros in front.
    buf: Vec<f32>,
    base: u64,
    /// Next output sample.
    n: u64,
    /// Input samples received.
    total_in: u64,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Resampler {
        let fc = (f64::from(out_rate) / f64::from(in_rate)).min(1.0) * CUTOFF;
        let half = (ZERO_CROSSINGS / fc).ceil() as usize;
        let table = (0..=2 * half * OVERSAMPLE + 1)
            .map(|i| kernel(fc, half, i as f64 / OVERSAMPLE as f64 - half as f64))
            .collect();
        Resampler {
            in_rate: u64::from(in_rate),
            out_rate: u64::from(out_rate),
            half,
            table,
            buf: vec![0.0; half],
            base: 0,
            n: 0,
            total_in: 0,
        }
    }

    /// Feeds input and appends every output sample that can be computed now.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buf.extend_from_slice(input);
        self.total_in += input.len() as u64;
        self.produce(u64::MAX, out);
    }

    /// Ends the stream: appends the remaining outputs, `ceil(total_in * out / in)` in all.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let want = (self.total_in * self.out_rate).div_ceil(self.in_rate);
        self.buf.extend(std::iter::repeat_n(0.0, self.half + 1));
        self.produce(want, out);
    }

    fn produce(&mut self, limit: u64, out: &mut Vec<f32>) {
        let half = self.half as u64;
        let end = self.base + self.buf.len() as u64;
        while self.n < limit {
            let num = self.n * self.in_rate;
            let whole = half + num / self.out_rate;
            let frac = (num % self.out_rate) as f64 / self.out_rate as f64;
            // Taps whole-half+1 ..= whole+half.
            if whole + half >= end {
                break;
            }
            let first = whole + 1 - half;
            let mut acc = 0.0f64;
            let mut norm = 0.0f64;
            for k in 0..2 * half {
                let j = first + k;
                // Distance of tap j from the centre whole + frac.
                let x = j as f64 - (whole as f64 + frac);
                let w = self.lookup(x);
                acc += w * f64::from(self.buf[(j - self.base) as usize]);
                norm += w;
            }
            out.push((acc / norm) as f32);
            self.n += 1;
        }
        // Drop history no later output needs.
        let next_first = half + (self.n * self.in_rate) / self.out_rate + 1 - half;
        if next_first > self.base {
            let drop = ((next_first - self.base) as usize).min(self.buf.len());
            if drop > 4096 || drop == self.buf.len() {
                self.buf.drain(..drop);
                self.base += drop as u64;
            }
        }
    }

    fn lookup(&self, x: f64) -> f64 {
        let pos = (x + self.half as f64) * OVERSAMPLE as f64;
        if pos < 0.0 {
            return 0.0;
        }
        let i = pos as usize;
        if i + 1 >= self.table.len() {
            return 0.0;
        }
        let t = pos - i as f64;
        self.table[i] * (1.0 - t) + self.table[i + 1] * t
    }
}

/// Windowed sinc with cutoff `fc` (relative to the input's Nyquist frequency), zero outside
/// `half` input samples of the centre.
fn kernel(fc: f64, half: usize, x: f64) -> f64 {
    let h = half as f64;
    if x.abs() >= h {
        return 0.0;
    }
    let t = fc * x;
    let sinc = if t.abs() < 1e-12 {
        1.0
    } else {
        (PI * t).sin() / (PI * t)
    };
    let window = 0.42 + 0.5 * (PI * x / h).cos() + 0.08 * (2.0 * PI * x / h).cos();
    sinc * window
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f64, secs: f64) -> Vec<f32> {
        (0..(f64::from(rate) * secs) as usize)
            .map(|i| (2.0 * PI * freq * i as f64 / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }

    fn run(r: &mut Resampler, input: &[f32], chunk: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for c in input.chunks(chunk) {
            r.process(c, &mut out);
        }
        r.finish(&mut out);
        out
    }

    /// Frequency by counting rising zero crossings over the middle of the signal.
    fn frequency(s: &[f32], rate: u32) -> f64 {
        let mid = &s[s.len() / 4..s.len() * 3 / 4];
        let crossings = mid.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        crossings as f64 * f64::from(rate) / mid.len() as f64
    }

    #[test]
    fn length_is_exact_for_common_rates() {
        for (from, n, want) in [
            (44_100, 44_100, 48_000),
            (44_100, 1000, 1089), // 1088.4 rounded up
            (96_000, 96_000, 48_000),
            (16_000, 160, 480),
            (22_050, 7, 16), // 15.2 rounded up
        ] {
            let mut r = Resampler::new(from, 48_000);
            assert_eq!(
                run(&mut r, &vec![0.1; n], 333).len(),
                want,
                "{from} Hz, {n}"
            );
        }
    }

    #[test]
    fn chunking_does_not_change_the_output() {
        let input = sine(44_100, 440.0, 0.3);
        let a = run(&mut Resampler::new(44_100, 48_000), &input, 64);
        let b = run(&mut Resampler::new(44_100, 48_000), &input, 10_000);
        let c = run(&mut Resampler::new(44_100, 48_000), &input, 1);
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn a_tone_keeps_its_pitch_and_level() {
        for from in [44_100, 96_000, 16_000] {
            let out = run(
                &mut Resampler::new(from, 48_000),
                &sine(from, 1000.0, 1.0),
                4096,
            );
            let f = frequency(&out, 48_000);
            assert!((f - 1000.0).abs() < 3.0, "{from}: {f} Hz");
            let mid = &out[out.len() / 4..out.len() * 3 / 4];
            let peak = mid.iter().fold(0f32, |m, s| m.max(s.abs()));
            assert!((peak - 0.5).abs() < 0.01, "{from}: peak {peak}");
        }
    }

    #[test]
    fn dc_passes_at_unity_and_time_zero_lines_up() {
        let out = run(&mut Resampler::new(44_100, 48_000), &vec![0.25; 4410], 500);
        assert!(out[200..4000].iter().all(|s| (s - 0.25).abs() < 1e-4));
        // An impulse at input 0 peaks at output 0: no delay is added.
        let mut imp = vec![0.0; 2000];
        imp[0] = 1.0;
        let out = run(&mut Resampler::new(32_000, 48_000), &imp, 2000);
        let argmax = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0;
        assert_eq!(argmax, 0);
    }

    #[test]
    fn content_above_the_new_nyquist_is_removed() {
        // 30 kHz at 96 kHz would fold to 18 kHz at 48 kHz.
        let out = run(
            &mut Resampler::new(96_000, 48_000),
            &sine(96_000, 30_000.0, 0.2),
            4096,
        );
        let mid = &out[out.len() / 4..out.len() * 3 / 4];
        let peak = mid.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.01, "alias at {peak}");
    }
}
