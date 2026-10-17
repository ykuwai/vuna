//! The two objects that live inside the audio callbacks. Everything they need is allocated
//! before the stream starts; in the callback they only do arithmetic, atomic loads and stores
//! and `Instant::now()` (a clock read, no lock).
//!
//! A backend owns them: it calls [`InputSink::prepare`] / [`BeepRenderer::prepare`] once with
//! the stream's format, then moves them into its callback.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::countin::CountIn;
use crate::level::{LevelMeter, block_stats};
use crate::ring::{Marker, MarkerProducer, SampleProducer};

/// How a multichannel input becomes mono.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Downmix {
    /// The mean of all channels (a stereo USB microphone usually sends the same signal twice).
    #[default]
    Average,
    /// One channel, counted from 0 (an interface with the microphone on input 1 and nothing on
    /// input 2 would otherwise lose 6 dB). Out of range means channel 0.
    Channel(u16),
    /// The loudest channel of each block (by its peak): an interface with the microphone on
    /// one input and nothing on the others records it at its own level, whichever input it is.
    Loudest,
}

/// Nanoseconds from `epoch` to `t`, negative when `t` is earlier.
pub(crate) fn nanos_since(epoch: Instant, t: Instant) -> i64 {
    match t.checked_duration_since(epoch) {
        Some(d) => d.as_nanos() as i64,
        None => -(epoch.duration_since(t).as_nanos() as i64),
    }
}

/// The instant `ns` nanoseconds after `epoch` (before it when negative).
pub(crate) fn instant_at(epoch: Instant, ns: i64) -> Instant {
    if ns >= 0 {
        epoch + Duration::from_nanos(ns as u64)
    } else {
        epoch - Duration::from_nanos(ns.unsigned_abs())
    }
}

/// The input callback's side: downmixes each block to mono into the sample ring, describes it
/// with a `Marker`, updates the level. Without rings it only measures the level.
pub struct InputSink {
    rings: Option<(SampleProducer, MarkerProducer)>,
    level: Arc<LevelMeter>,
    epoch: Instant,
    downmix: Downmix,
    channels: usize,
    rate: u32,
    /// Frames delivered so far, kept or not.
    frame: u64,
    /// Frames lost since the last marker.
    lost: u64,
}

impl InputSink {
    pub(crate) fn new(
        rings: Option<(SampleProducer, MarkerProducer)>,
        level: Arc<LevelMeter>,
        epoch: Instant,
        downmix: Downmix,
    ) -> InputSink {
        InputSink {
            rings,
            level,
            epoch,
            downmix,
            channels: 1,
            rate: 48_000,
            frame: 0,
            lost: 0,
        }
    }

    /// The stream's format, before the first block.
    pub fn prepare(&mut self, channels: u16, rate: u32) {
        self.channels = usize::from(channels.max(1));
        self.rate = rate.max(1);
        self.level.set_rate(self.rate);
    }

    /// One callback's block of interleaved samples. `now` is when the callback ran (read it
    /// first thing); `latency` is how long before that the block's first frame was captured,
    /// if the device says (`None` or zero: one block's duration is assumed, and the marker
    /// says it was a guess). Never blocks or allocates.
    pub fn push<S: Copy>(
        &mut self,
        data: &[S],
        now: Instant,
        latency: Option<Duration>,
        to_f32: impl Fn(S) -> f32,
    ) {
        let ch = self.channels;
        let frames = data.len() / ch;
        if frames == 0 {
            return;
        }
        let (latency, estimated) = match latency.filter(|d| !d.is_zero()) {
            Some(d) => (d, false),
            None => (
                Duration::from_secs_f64(frames as f64 / f64::from(self.rate)),
                true,
            ),
        };
        let latency_ns = latency.as_nanos() as i64;
        let capture_ns = nanos_since(self.epoch, now) - latency_ns;

        let data = &data[..frames * ch];
        // The channel a `Loudest` block takes.
        let loudest = match self.downmix {
            Downmix::Loudest if ch > 1 => {
                let mut best = (0usize, -1f32);
                for c in 0..ch {
                    let peak = (0..frames)
                        .map(|i| to_f32(data[i * ch + c]).abs())
                        .fold(0f32, f32::max);
                    if peak > best.1 {
                        best = (c, peak);
                    }
                }
                best.0
            }
            _ => 0,
        };
        let downmix = self.downmix;
        let mono = |f: &[S]| -> f32 {
            match downmix {
                Downmix::Channel(c) => to_f32(*f.get(usize::from(c)).unwrap_or(&f[0])),
                Downmix::Loudest => to_f32(f[loudest.min(f.len() - 1)]),
                Downmix::Average => f.iter().map(|s| to_f32(*s)).sum::<f32>() / ch as f32,
            }
        };
        // The meter measures what goes into the file.
        let (peak, clipped, nonzero) =
            block_stats((0..frames).map(|i| mono(&data[i * ch..(i + 1) * ch])));
        self.level.record(peak, clipped, frames as u64, nonzero);

        let first = self.frame;
        self.frame += frames as u64;
        let Some((samples, markers)) = &mut self.rings else {
            return;
        };
        if !markers.has_space() {
            self.lost += frames as u64;
            return;
        }
        let pushed = samples.push_with(frames, |i| mono(&data[i * ch..(i + 1) * ch]));
        if pushed == 0 {
            self.lost += frames as u64;
            return;
        }
        let pushed_marker = markers.push(Marker {
            frame: first,
            capture_ns,
            pushed: pushed as u32,
            lost_before: self.lost.min(u64::from(u32::MAX)) as u32,
            latency_ns: latency_ns as u64,
            latency_estimated: estimated,
        });
        debug_assert!(pushed_marker, "space was checked and there is one producer");
        // The tail that did not fit is lost before the next block.
        self.lost = (frames - pushed) as u64;
    }
}

/// Where the output callback publishes the instant its first frame is heard.
#[derive(Debug, Default)]
pub struct OutputClock {
    origin_ns: AtomicI64,
    rate: AtomicU32,
    ready: AtomicBool,
    /// The output latency of the first block: from the callback to its first frame being heard.
    latency_ns: AtomicI64,
    /// Every beep has been played (as of the last block begun).
    finished: AtomicBool,
}

impl OutputClock {
    /// (origin, output rate) once the first block was rendered.
    pub(crate) fn origin(&self, epoch: Instant) -> Option<(Instant, u32)> {
        if !self.ready.load(Ordering::Acquire) {
            return None;
        }
        let t = instant_at(epoch, self.origin_ns.load(Ordering::Relaxed));
        Some((t, self.rate.load(Ordering::Relaxed)))
    }

    /// Every beep has been played: the output can be closed.
    pub fn beeps_done(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    /// The output's latency as the device reported it for the first block (callback to heard),
    /// once known. The video's sound goes out through the same device: the app can place
    /// takes with it instead of a fixed guess of the player's output delay.
    pub fn output_latency(&self) -> Option<Duration> {
        self.ready
            .load(Ordering::Acquire)
            .then(|| Duration::from_nanos(self.latency_ns.load(Ordering::Relaxed).max(0) as u64))
    }
}

/// The output callback's side: plays the count-in's beeps at their frames. Frame 0 is the
/// count-in's origin; its instant goes to the `OutputClock`.
pub struct BeepRenderer {
    count_in: CountIn,
    clock: Arc<OutputClock>,
    epoch: Instant,
    /// One sound per beat (they may differ in pitch).
    sounds: Vec<Vec<f32>>,
    starts: Vec<u64>,
    frame: u64,
    next_beat: usize,
}

impl BeepRenderer {
    pub(crate) fn new(count_in: CountIn, clock: Arc<OutputClock>, epoch: Instant) -> BeepRenderer {
        BeepRenderer {
            count_in,
            clock,
            epoch,
            sounds: Vec::new(),
            starts: Vec::new(),
            frame: 0,
            next_beat: 0,
        }
    }

    /// Synthesises the beeps at the output's rate. Allocates; call before the stream starts.
    pub fn prepare(&mut self, rate: u32) {
        let rate = rate.max(1);
        self.sounds = (0..self.count_in.beats)
            .map(|k| self.count_in.beep_for(k).synth(rate))
            .collect();
        self.starts = self.count_in.frames(rate).0;
        self.clock.rate.store(rate, Ordering::Relaxed);
    }

    /// Starts a callback's block. `first_frame_heard` is when the block's first frame leaves
    /// the device (callback time plus the output latency the device reports).
    pub fn begin_block(&mut self, first_frame_heard: Instant) {
        if self.frame == 0 && !self.clock.ready.load(Ordering::Relaxed) {
            self.clock.origin_ns.store(
                nanos_since(self.epoch, first_frame_heard),
                Ordering::Relaxed,
            );
            let latency = first_frame_heard
                .checked_duration_since(Instant::now())
                .unwrap_or_default();
            self.clock
                .latency_ns
                .store(latency.as_nanos() as i64, Ordering::Relaxed);
            self.clock.ready.store(true, Ordering::Release);
        }
        self.clock
            .finished
            .store(self.finished(), Ordering::Relaxed);
    }

    /// The next mono sample. A beep still sounding when the next one starts is cut there.
    pub fn next_sample(&mut self) -> f32 {
        let f = self.frame;
        self.frame += 1;
        while self.next_beat + 1 < self.starts.len() && f >= self.starts[self.next_beat + 1] {
            self.next_beat += 1;
        }
        let Some(&start) = self.starts.get(self.next_beat) else {
            return 0.0;
        };
        if f < start {
            return 0.0;
        }
        let sound = &self.sounds[self.next_beat];
        let i = (f - start) as usize;
        if i < sound.len() {
            return sound[i];
        }
        if self.next_beat + 1 == self.starts.len() {
            self.next_beat += 1;
        }
        0.0
    }

    /// True once every beep has been played.
    pub fn finished(&self) -> bool {
        self.next_beat >= self.starts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::{marker_ring, sample_ring};

    fn sink(
        cap: usize,
        markers: usize,
        downmix: Downmix,
    ) -> (
        InputSink,
        crate::ring::SampleConsumer,
        crate::ring::MarkerConsumer,
        Arc<LevelMeter>,
        Instant,
    ) {
        let (sp, sc) = sample_ring(cap);
        let (mp, mc) = marker_ring(markers);
        let level = Arc::new(LevelMeter::new());
        let epoch = Instant::now();
        let mut s = InputSink::new(Some((sp, mp)), level.clone(), epoch, downmix);
        s.prepare(2, 48_000);
        (s, sc, mc, level, epoch)
    }

    #[test]
    fn a_block_is_downmixed_and_timed() {
        let (mut s, mut sc, mut mc, level, epoch) = sink(64, 4, Downmix::Average);
        let data = [0.5f32, 0.1, -0.2, -0.4, 0.0, 0.0];
        let now = epoch + Duration::from_millis(100);
        s.push(&data, now, Some(Duration::from_millis(10)), |x| x);
        let m = mc.pop().unwrap();
        assert_eq!(m.frame, 0);
        assert_eq!(m.capture_ns, 90_000_000);
        assert_eq!((m.pushed, m.lost_before), (3, 0));
        assert!(!m.latency_estimated);
        let mut out = Vec::new();
        sc.pop_into(10, &mut out);
        assert_eq!(out, [0.3, -0.3, 0.0]);
        // The meter reads the downmixed samples, as the file has them.
        assert!((level.take_peak() - 0.3).abs() < 1e-6);
        // No latency from the device: one block (3 frames at 48 kHz = 62.5 us) is assumed.
        s.push(&data, now, None, |x| x);
        let m = mc.pop().unwrap();
        assert_eq!(m.frame, 3);
        assert!(m.latency_estimated);
        assert_eq!(m.latency_ns, 62_500);
    }

    /// Devices that give 24 bit and 8 bit samples: their full range comes in as full scale,
    /// and what reaches past it is clipped in the file.
    #[test]
    fn integer_inputs_come_in_at_full_scale() {
        use cpal::Sample;
        // Two channels, the first one recorded: the lowest and the highest value it takes.
        let (mut s, mut sc, _mc, _l, epoch) = sink(64, 4, Downmix::Channel(0));
        let i24 = [
            cpal::I24::new(-(1 << 23)).unwrap(),
            cpal::I24::new(0).unwrap(),
            cpal::I24::new((1 << 23) - 1).unwrap(),
            cpal::I24::new(1 << 22).unwrap(),
        ];
        s.push(&i24, epoch, None, |x| x.to_sample::<f32>());
        let mut out = Vec::new();
        sc.pop_into(10, &mut out);
        assert_eq!(out[0], -1.0);
        assert!((out[1] - 1.0).abs() < 1e-6, "{}", out[1]);
        let u8s = [0u8, 128, 255, 64];
        s.push(&u8s, epoch, None, |x| x.to_sample::<f32>());
        let mut out = Vec::new();
        sc.pop_into(10, &mut out);
        assert_eq!(out[0], -1.0);
        assert!(out[1] > 0.99, "{}", out[1]);
        // In the file: full scale and past it are the loudest 16 bit values, never wrapped.
        use crate::wav::to_i16;
        assert_eq!(
            (to_i16(1.0), to_i16(1.7), to_i16(-1.0), to_i16(-3.0)),
            (32767, 32767, -32767, -32767)
        );
        assert_eq!(to_i16(f32::NAN), 0);
    }

    /// The meter reads what goes into the file: the loudest input when that is recorded.
    #[test]
    fn the_meter_reads_the_loudest_input_as_the_file_has_it() {
        let (mut s, mut sc, _mc, level, epoch) = sink(64, 4, Downmix::Loudest);
        // A microphone on input 2, nothing on input 1.
        s.push(&[0.0f32, 0.5, 0.0, -0.5], epoch, None, |x| x);
        assert_eq!(level.take_peak(), 0.5);
        let mut out = Vec::new();
        sc.pop_into(10, &mut out);
        assert_eq!(out, [0.5, -0.5], "the loudest input");
    }

    #[test]
    fn one_channel_can_be_picked() {
        let (mut s, mut sc, _mc, _l, epoch) = sink(64, 4, Downmix::Channel(1));
        s.push(&[1i16, 2, 3, 4], epoch, None, f32::from);
        let mut out = Vec::new();
        sc.pop_into(10, &mut out);
        assert_eq!(out, [2.0, 4.0]);
        let (mut s, mut sc, _mc, _l, epoch) = sink(64, 4, Downmix::Channel(7));
        s.push(&[1i16, 2, 3, 4], epoch, None, f32::from);
        out.clear();
        sc.pop_into(10, &mut out);
        assert_eq!(out, [1.0, 3.0], "a missing channel falls back to the first");
    }

    #[test]
    fn what_does_not_fit_is_counted_before_the_next_block() {
        // Room for 4 mono samples.
        let (mut s, mut sc, mut mc, _l, epoch) = sink(4, 4, Downmix::Average);
        let block = [0.1f32; 6]; // 3 frames
        s.push(&block, epoch, None, |x| x);
        s.push(&block, epoch, None, |x| x); // 1 fits, 2 lost
        s.push(&block, epoch, None, |x| x); // nothing fits: 3 more lost
        let mut out = Vec::new();
        sc.pop_into(10, &mut out);
        s.push(&block, epoch, None, |x| x);
        let ms: Vec<_> = std::iter::from_fn(|| mc.pop()).collect();
        assert_eq!(ms.len(), 3);
        assert_eq!((ms[0].frame, ms[0].pushed, ms[0].lost_before), (0, 3, 0));
        assert_eq!((ms[1].frame, ms[1].pushed, ms[1].lost_before), (3, 1, 0));
        assert_eq!((ms[2].frame, ms[2].pushed, ms[2].lost_before), (9, 3, 5));
    }

    #[test]
    fn a_full_marker_ring_loses_the_whole_block() {
        let (mut s, _sc, mut mc, _l, epoch) = sink(64, 2, Downmix::Average);
        let block = [0.1f32; 4];
        for _ in 0..3 {
            s.push(&block, epoch, None, |x| x);
        }
        mc.pop();
        mc.pop();
        s.push(&block, epoch, None, |x| x);
        let m = mc.pop().unwrap();
        assert_eq!((m.frame, m.pushed, m.lost_before), (6, 2, 2));
    }

    #[test]
    fn beeps_land_on_their_frames_and_the_origin_is_published() {
        let clock = Arc::new(OutputClock::default());
        let epoch = Instant::now();
        let c = CountIn {
            beats: 2,
            interval: Duration::from_millis(10),
            lead: Duration::from_millis(5),
            ..CountIn::default()
        };
        let mut r = BeepRenderer::new(c, clock.clone(), epoch);
        r.prepare(8_000);
        assert_eq!(clock.origin(epoch), None);
        let heard = epoch + Duration::from_millis(30);
        r.begin_block(heard);
        assert_eq!(clock.origin(epoch), Some((heard, 8_000)));
        r.begin_block(heard + Duration::from_secs(1)); // later blocks do not move it
        assert_eq!(clock.origin(epoch).unwrap().0, heard);
        let out: Vec<f32> = (0..2_000).map(|_| r.next_sample()).collect();
        let beep = c.beep.synth(8_000); // 640 samples, longer than the interval: cut short
        assert!(out[..40].iter().all(|s| *s == 0.0));
        assert_eq!(out[40..120], beep[..80]);
        assert_eq!(out[120..120 + 640], beep[..]);
        assert!(out[760..].iter().all(|s| *s == 0.0));
        assert!(r.finished());
    }
}
