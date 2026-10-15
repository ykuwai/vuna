//! The live input level, written by the audio callback and read by the UI's meter. Only atomics:
//! the callback publishes a block's peak with `fetch_max` on the float's bits (for non-negative
//! floats the bit pattern orders like the value), and the meter takes it with `swap(0)`.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// A sample at or above this (absolute, full scale 1.0) counts as clipped.
pub const CLIP_LEVEL: f32 = 0.999;

/// How long an input of exact digital zeros must last before [`LevelMeter::input_seems_silent`]
/// says so. A real microphone always has some noise; exact zeros for this long usually mean the
/// microphone permission was refused (macOS delivers silence then) or the device is muted.
pub const SILENCE_SECS: f64 = 0.5;

/// Shared between the callback and any number of readers.
#[derive(Debug, Default)]
pub struct LevelMeter {
    peak_bits: AtomicU32,
    max_bits: AtomicU32,
    clipped: AtomicU64,
    frames: AtomicU64,
    nonzero: AtomicBool,
    rate: AtomicU32,
}

impl LevelMeter {
    pub fn new() -> LevelMeter {
        LevelMeter::default()
    }

    pub(crate) fn set_rate(&self, rate: u32) {
        self.rate.store(rate, Ordering::Relaxed);
    }

    /// Called from the callback with one block's figures. Lock free.
    pub(crate) fn record(&self, peak: f32, clipped: u64, frames: u64, nonzero: bool) {
        let bits = peak.abs().to_bits();
        self.peak_bits.fetch_max(bits, Ordering::Relaxed);
        self.max_bits.fetch_max(bits, Ordering::Relaxed);
        if clipped > 0 {
            self.clipped.fetch_add(clipped, Ordering::Relaxed);
        }
        self.frames.fetch_add(frames, Ordering::Relaxed);
        if nonzero {
            self.nonzero.store(true, Ordering::Relaxed);
        }
    }

    /// The highest absolute sample (1.0 is full scale) since the previous call, and resets it.
    /// Call it at the meter's refresh rate; the meter does its own decay or hold.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.swap(0, Ordering::Relaxed))
    }

    /// The highest absolute sample since the input opened.
    pub fn max_peak(&self) -> f32 {
        f32::from_bits(self.max_bits.load(Ordering::Relaxed))
    }

    /// Samples at or above [`CLIP_LEVEL`] since the input opened.
    pub fn clipped_samples(&self) -> u64 {
        self.clipped.load(Ordering::Relaxed)
    }

    /// Frames the device has delivered.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// True once at least [`SILENCE_SECS`] of input arrived and every sample was exactly zero.
    pub fn input_seems_silent(&self) -> bool {
        let rate = self.rate.load(Ordering::Relaxed);
        rate > 0
            && !self.nonzero.load(Ordering::Relaxed)
            && self.frames() as f64 >= SILENCE_SECS * f64::from(rate)
    }
}

/// Decibels relative to full scale; `-inf` for silence.
pub fn dbfs(peak: f32) -> f32 {
    20.0 * peak.abs().log10()
}

/// The figures of one block of samples: peak, clipped count, any non-zero sample.
pub(crate) fn block_stats(samples: impl Iterator<Item = f32>) -> (f32, u64, bool) {
    let mut peak = 0f32;
    let mut clipped = 0u64;
    let mut nonzero = false;
    for s in samples {
        let a = s.abs();
        // NaN is ignored by max.
        peak = peak.max(a);
        clipped += u64::from(a >= CLIP_LEVEL);
        nonzero |= s != 0.0;
    }
    (peak, clipped, nonzero)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_is_the_max_since_the_last_read() {
        let m = LevelMeter::new();
        m.record(0.25, 0, 10, true);
        m.record(-0.5, 0, 10, true);
        m.record(0.1, 0, 10, true);
        assert_eq!(m.take_peak(), 0.5);
        assert_eq!(m.take_peak(), 0.0);
        m.record(0.2, 0, 10, true);
        assert_eq!(m.take_peak(), 0.2);
        assert_eq!(m.max_peak(), 0.5);
        assert_eq!(m.frames(), 40);
    }

    #[test]
    fn block_stats_count_clips_and_ignore_nan() {
        let (peak, clipped, nonzero) =
            block_stats([0.0, -1.0, 0.3, 1.2, f32::NAN, -0.9995].into_iter());
        assert_eq!(peak, 1.2);
        assert_eq!(clipped, 3);
        assert!(nonzero);
        assert_eq!(block_stats([0.0f32; 4].into_iter()), (0.0, 0, false));
    }

    #[test]
    fn silence_is_reported_after_half_a_second_of_zeros_only() {
        let m = LevelMeter::new();
        m.set_rate(48_000);
        m.record(0.0, 0, 20_000, false);
        assert!(!m.input_seems_silent(), "too short to say");
        m.record(0.0, 0, 4_000, false);
        assert!(m.input_seems_silent());
        m.record(0.001, 0, 10, true);
        assert!(!m.input_seems_silent());
    }

    #[test]
    fn dbfs_of_full_scale_and_half() {
        assert_eq!(dbfs(1.0), 0.0);
        assert!((dbfs(0.5) + 6.0206).abs() < 1e-3);
        assert_eq!(dbfs(0.0), f32::NEG_INFINITY);
    }
}
