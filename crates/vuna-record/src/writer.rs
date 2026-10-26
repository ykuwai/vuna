//! The writer thread: takes the blocks the input callback left in the rings, drops everything
//! captured before the take's start, fills lost frames with silence (so that the file's length
//! keeps matching the time that passed), converts the rate if the device is not at 48 kHz and
//! writes the WAV file. [`TakeCore`] is the pure part; [`run`] is the thread's loop.

use std::io::{self, Seek, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::resample::Resampler;
use crate::ring::{Marker, MarkerConsumer, SampleConsumer};
use crate::wav::WavWriter;

/// The rate of every file this crate writes.
pub const FILE_RATE: u32 = 48_000;

/// The first sample in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartInfo {
    /// When it was captured, in nanoseconds after the session's epoch.
    pub ns: i64,
    /// The input latency reported with its block.
    pub latency_ns: u64,
    pub latency_estimated: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CoreStats {
    pub start: Option<StartInfo>,
    /// Frames in the file (at [`FILE_RATE`]).
    pub frames: u64,
    /// Device frames kept (before any rate conversion).
    pub device_frames: u64,
    /// Frames the device delivered after the start that were lost (written as silence).
    pub dropped_frames: u64,
    /// The device's rate as measured against the monotonic clock over the take, when it lasted
    /// long enough to say (at least 2 s). Differs from the nominal rate by the device clock's
    /// drift, typically tens of parts per million.
    pub measured_rate: Option<f64>,
    /// Frames of silence put in where the device delivered nothing for a while (its blocks'
    /// capture times jumped ahead): the rest of the take stays at its time. Counted in
    /// `dropped_frames` too.
    pub gap_frames: u64,
}

/// How many blocks in a row must arrive later than the frames say before a gap is filled
/// (one late callback is the system's scheduling, not lost sound).
const GAP_BLOCKS: usize = 3;
/// A gap shorter than this is not filled (callback timing jitters by a few milliseconds).
const GAP_MIN_NS: f64 = 30e6;

/// Watches the capture times of the blocks for a jump: frames the device never delivered.
#[derive(Debug, Default)]
struct GapWatch {
    /// The first kept block's capture time and the device frames written before it.
    origin: Option<i64>,
    /// How late blocks arrive against the frames written, settled (follows slow drift).
    base: f64,
    /// The last blocks' lateness.
    recent: Vec<f64>,
}

impl GapWatch {
    /// A block captured at `capture_ns` after `written` device frames; returns the frames of
    /// silence to put in before it.
    fn block(&mut self, capture_ns: i64, written: u64, rate: f64) -> u64 {
        let origin = *self.origin.get_or_insert(capture_ns);
        let expected = origin as f64 + written as f64 * 1e9 / rate;
        let late = capture_ns as f64 - expected;
        self.recent.push(late);
        if self.recent.len() > GAP_BLOCKS {
            self.recent.remove(0);
        }
        let least = self.recent.iter().copied().fold(f64::INFINITY, f64::min);
        if self.recent.len() == GAP_BLOCKS && least - self.base > GAP_MIN_NS {
            let gap = least - self.base;
            self.recent.clear();
            return (gap * rate / 1e9).round() as u64;
        }
        if self.recent.len() == GAP_BLOCKS {
            // Drift of the device clock: followed slowly.
            self.base += (least - self.base) * 0.05;
        }
        0
    }
}

pub struct TakeCore<W: Write + Seek> {
    rate: u32,
    record_start_ns: i64,
    wav: WavWriter<W>,
    resampler: Option<Resampler>,
    keep: Vec<f32>,
    out: Vec<f32>,
    stats: CoreStats,
    first_marker: Option<(u64, i64)>,
    last_marker: Option<(u64, i64)>,
    gaps: GapWatch,
}

impl<W: Write + Seek> TakeCore<W> {
    /// `rate` is the device's; the file is at [`FILE_RATE`].
    pub fn new(out: W, rate: u32, record_start_ns: i64) -> io::Result<TakeCore<W>> {
        if rate == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the input reports a sample rate of 0",
            ));
        }
        Ok(TakeCore {
            rate,
            record_start_ns,
            wav: WavWriter::new(out, FILE_RATE)?,
            resampler: (rate != FILE_RATE).then(|| Resampler::new(rate, FILE_RATE)),
            keep: Vec::new(),
            out: Vec::new(),
            stats: CoreStats::default(),
            first_marker: None,
            last_marker: None,
            gaps: GapWatch::default(),
        })
    }

    pub fn started(&self) -> bool {
        self.stats.start.is_some()
    }

    /// See [`WavWriter::set_limit`].
    #[cfg(test)]
    pub fn set_data_limit(&mut self, bytes: u64) {
        self.wav.set_limit(bytes);
    }

    /// One block: its marker and its `m.pushed` samples.
    pub fn block(&mut self, m: &Marker, samples: &[f32]) -> io::Result<()> {
        let lost = m.lost_before as usize;
        let total = lost + samples.len();
        if total == 0 {
            return Ok(());
        }
        let rate = f64::from(self.rate);
        let frame_ns = 1e9 / rate;
        // Time of the first lost frame (or of the first sample when none was lost).
        let t0 = m.capture_ns as f64 - lost as f64 * 1e9 / rate;
        self.keep.clear();
        if self.stats.start.is_none() {
            let start = self.record_start_ns as f64;
            if t0 + (total - 1) as f64 * frame_ns < start {
                return Ok(());
            }
            let i = (((start - t0) * rate / 1e9).ceil().max(0.0) as usize).min(total - 1);
            self.stats.start = Some(StartInfo {
                ns: (t0 + i as f64 * 1e9 / rate).round() as i64,
                latency_ns: m.latency_ns,
                latency_estimated: m.latency_estimated,
            });
            let zeros = lost.saturating_sub(i);
            self.stats.dropped_frames += zeros as u64;
            self.keep.resize(zeros, 0.0);
            self.keep
                .extend_from_slice(&samples[i.saturating_sub(lost)..]);
        } else {
            // Frames the device never delivered (its capture times jumped): silence, so the
            // rest stays at its time. The first lost frame's time is `t0`.
            let gap = self
                .gaps
                .block(t0.round() as i64, self.stats.device_frames, rate)
                .min(u64::from(self.rate) * 10) as usize;
            self.stats.gap_frames += gap as u64;
            self.stats.dropped_frames += (lost + gap) as u64;
            self.keep.resize(lost + gap, 0.0);
            self.keep.extend_from_slice(samples);
        }
        if self.gaps.origin.is_none() {
            // The first kept frame's time starts the watch.
            let first = self.stats.start.map_or(0, |s| s.ns);
            self.gaps.origin = Some(first - (self.stats.device_frames as f64 * 1e9 / rate) as i64);
        }
        if !samples.is_empty() {
            self.first_marker.get_or_insert((m.frame, m.capture_ns));
            self.last_marker = Some((m.frame, m.capture_ns));
        }
        self.stats.device_frames += self.keep.len() as u64;
        match &mut self.resampler {
            Some(r) => {
                self.out.clear();
                r.process(&self.keep, &mut self.out);
                self.wav.write(&self.out)
            }
            None => self.wav.write(&self.keep),
        }
    }

    /// What was counted so far, the file left as it is (after a write error: the take's file is
    /// mended from what reached the disk, see [`crate::wav::repair`]).
    pub fn abandon(mut self) -> CoreStats {
        self.stats.frames = self.wav.frames();
        self.stats
    }

    /// Ends the file: the resampler's tail, the sizes in the header.
    pub fn finish(mut self) -> io::Result<(W, CoreStats)> {
        if let Some(r) = &mut self.resampler {
            self.out.clear();
            r.finish(&mut self.out);
            self.wav.write(&self.out)?;
        }
        if let (Some((f0, t0)), Some((f1, t1))) = (self.first_marker, self.last_marker) {
            let secs = (t1 - t0) as f64 / 1e9;
            if secs >= 2.0 {
                self.stats.measured_rate = Some((f1 - f0) as f64 / secs);
            }
        }
        self.stats.frames = self.wav.frames();
        let out = self.wav.finish()?;
        Ok((out, self.stats))
    }
}

/// Flags shared between the writer thread and the take.
#[derive(Debug, Default)]
pub struct WriterFlags {
    /// Set by the take after the input stream is stopped: drain what is left and finish.
    pub stop: AtomicBool,
    /// The first sample has been written.
    pub started: AtomicBool,
    /// Writing failed: what was written is kept, nothing more is (see [`WriterEnd`]).
    pub failed: AtomicBool,
}

/// How the writer thread ended.
pub struct WriterEnd<W> {
    /// The file, finished (sizes in its header), when writing never failed.
    pub out: Option<W>,
    pub stats: CoreStats,
    /// Writing failed (the disk is full, the 4 GiB a WAV file can hold were reached ...): the
    /// samples before it are in the file, which is to be mended from what is on disk.
    pub error: Option<io::Error>,
}

/// The writer thread's loop.
pub fn run<W: Write + Seek>(
    mut core: TakeCore<W>,
    mut samples: SampleConsumer,
    mut markers: MarkerConsumer,
    flags: Arc<WriterFlags>,
) -> WriterEnd<W> {
    let mut buf = Vec::with_capacity(1 << 14);
    let result = (|| loop {
        let stopping = flags.stop.load(Ordering::Acquire);
        let mut any = false;
        while let Some(m) = markers.pop() {
            buf.clear();
            let got = samples.pop_into(m.pushed as usize, &mut buf);
            debug_assert_eq!(
                got, m.pushed as usize,
                "samples are pushed before their marker"
            );
            core.block(&m, &buf)?;
            any = true;
        }
        if core.started() {
            flags.started.store(true, Ordering::Release);
        }
        if stopping && !any {
            return Ok(());
        }
        if !any {
            std::thread::sleep(Duration::from_millis(5));
        }
    })();
    if let Err(e) = result {
        flags.failed.store(true, Ordering::Release);
        return WriterEnd {
            out: None,
            stats: core.abandon(),
            error: Some(e),
        };
    }
    let stats_if_failed = core.stats.clone();
    match core.finish() {
        Ok((out, stats)) => WriterEnd {
            out: Some(out),
            stats,
            error: None,
        },
        Err(e) => {
            flags.failed.store(true, Ordering::Release);
            WriterEnd {
                out: None,
                stats: stats_if_failed,
                error: Some(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{read_mono16, to_i16};
    use std::io::Cursor;

    const MS: i64 = 1_000_000;

    fn marker(frame: u64, capture_ns: i64, pushed: u32, lost_before: u32) -> Marker {
        Marker {
            frame,
            capture_ns,
            pushed,
            lost_before,
            latency_ns: 7 * MS as u64,
            latency_estimated: false,
        }
    }

    /// Blocks of 480 frames at 48 kHz (10 ms), sample value = (frame % 1000) / 1000.
    fn block(k: u64) -> (Marker, Vec<f32>) {
        let first = k * 480;
        (
            marker(first, k as i64 * 10 * MS, 480, 0),
            (first..first + 480)
                .map(|f| (f % 1000) as f32 / 1000.0)
                .collect(),
        )
    }

    fn samples_of(out: Cursor<Vec<u8>>) -> Vec<i16> {
        read_mono16(&out.into_inner()).unwrap().1
    }

    #[test]
    fn the_file_starts_at_the_first_frame_at_or_after_the_start() {
        // 25.01 ms: frame 1201 (at 25.0208 ms) is the first one not earlier.
        let mut core = TakeCore::new(Cursor::new(Vec::new()), 48_000, 25 * MS + 10_000).unwrap();
        for k in 0..5 {
            let (m, s) = block(k);
            core.block(&m, &s).unwrap();
        }
        let (out, stats) = core.finish().unwrap();
        let start = stats.start.unwrap();
        assert_eq!(start.ns, (1201.0 * 1e9 / 48_000.0f64).round() as i64);
        assert_eq!(start.latency_ns, 7 * MS as u64);
        assert_eq!(stats.frames, 2400 - 1201);
        let s = samples_of(out);
        assert_eq!(s[0], to_i16(0.201));
        assert_eq!(s[1], to_i16(0.202));
        assert_eq!(stats.dropped_frames, 0);
    }

    #[test]
    fn blocks_before_the_start_write_nothing() {
        let mut core = TakeCore::new(Cursor::new(Vec::new()), 48_000, 1000 * MS).unwrap();
        for k in 0..5 {
            let (m, s) = block(k);
            core.block(&m, &s).unwrap();
        }
        assert!(!core.started());
        let (_, stats) = core.finish().unwrap();
        assert_eq!(stats.start, None);
        assert_eq!(stats.frames, 0);
    }

    #[test]
    fn lost_frames_become_silence_and_keep_the_length() {
        let mut core = TakeCore::new(Cursor::new(Vec::new()), 48_000, 0).unwrap();
        let (m, s) = block(0);
        core.block(&m, &s).unwrap();
        // Block 1 lost entirely, block 2 arrives with 480 lost before it.
        let (mut m2, s2) = block(2);
        m2.lost_before = 480;
        core.block(&m2, &s2).unwrap();
        let (out, stats) = core.finish().unwrap();
        assert_eq!(stats.frames, 1440);
        assert_eq!(stats.dropped_frames, 480);
        let s = samples_of(out);
        assert!(s[480..960].iter().all(|v| *v == 0));
        assert_eq!(s[960], to_i16(0.96));
    }

    #[test]
    fn the_start_can_fall_in_the_lost_frames() {
        // Block 1 (10..20 ms) lost; the start at 12 ms is inside it.
        let mut core = TakeCore::new(Cursor::new(Vec::new()), 48_000, 12 * MS).unwrap();
        let (m, s) = block(0);
        core.block(&m, &s).unwrap();
        let (mut m2, s2) = block(2);
        m2.lost_before = 480;
        core.block(&m2, &s2).unwrap();
        let (_, stats) = core.finish().unwrap();
        assert_eq!(stats.start.unwrap().ns, 12 * MS);
        // 8 ms of silence (384 frames) then block 2.
        assert_eq!(stats.dropped_frames, 384);
        assert_eq!(stats.frames, 384 + 480);
    }

    #[test]
    fn a_device_at_another_rate_is_converted() {
        let mut core = TakeCore::new(Cursor::new(Vec::new()), 44_100, 0).unwrap();
        for k in 0..100u64 {
            let m = marker(k * 441, k as i64 * 10 * MS, 441, 0);
            core.block(&m, &[0.25; 441]).unwrap();
        }
        let (out, stats) = core.finish().unwrap();
        assert_eq!(stats.device_frames, 44_100);
        assert_eq!(stats.frames, 48_000);
        let (rate, s) = read_mono16(&out.into_inner()).unwrap();
        assert_eq!(rate, 48_000);
        assert!(
            s[100..47_000]
                .iter()
                .all(|v| (*v - to_i16(0.25)).abs() <= 2)
        );
    }

    #[test]
    fn the_device_rate_is_measured_against_the_clock() {
        // 480 frames every 10.0005 ms: a device running 50 ppm slow.
        let mut core = TakeCore::new(Cursor::new(Vec::new()), 48_000, 0).unwrap();
        for k in 0..400u64 {
            let m = marker(k * 480, (k as f64 * 10.0005e6) as i64, 480, 0);
            core.block(&m, &[0.0; 480]).unwrap();
        }
        let (_, stats) = core.finish().unwrap();
        let r = stats.measured_rate.unwrap();
        assert!((r - 47_997.6).abs() < 0.1, "{r}");
    }

    #[test]
    fn the_thread_drains_everything_after_stop() {
        use crate::ring::{marker_ring, sample_ring};
        let (mut sp, sc) = sample_ring(1 << 12);
        let (mut mp, mc) = marker_ring(64);
        let flags = Arc::new(WriterFlags::default());
        let core = TakeCore::new(Cursor::new(Vec::new()), 48_000, 0).unwrap();
        let f = flags.clone();
        let t = std::thread::spawn(move || run(core, sc, mc, f));
        for k in 0..20u64 {
            while sp.free() < 100 {
                std::thread::yield_now();
            }
            sp.push_with(100, |_| 0.5);
            while !mp.push(marker(k * 100, k as i64 * MS, 100, 0)) {
                std::thread::yield_now();
            }
        }
        flags.stop.store(true, Ordering::Release);
        let end = t.join().unwrap();
        assert!(end.error.is_none());
        let (out, stats) = (end.out.unwrap(), end.stats);
        assert_eq!(stats.frames, 2000);
        assert!(flags.started.load(Ordering::Acquire));
        assert_eq!(samples_of(out).len(), 2000);
    }

    #[test]
    fn a_jump_in_capture_times_is_filled_with_silence_and_one_late_block_is_not() {
        let mut core = TakeCore::new(Cursor::new(Vec::new()), 48_000, 0).unwrap();
        for k in 0..10 {
            let (m, s) = block(k);
            core.block(&m, &s).unwrap();
        }
        // One block 20 ms late (the system ran the callback late): nothing put in.
        let (mut m, s) = block(10);
        m.capture_ns += 20 * MS;
        core.block(&m, &s).unwrap();
        for k in 11..15 {
            let (m, s) = block(k);
            core.block(&m, &s).unwrap();
        }
        assert_eq!(core.stats.gap_frames, 0);
        // From block 15 on everything is 100 ms later: 4800 frames the device never gave.
        for k in 15..25 {
            let (mut m, s) = block(k);
            m.capture_ns += 100 * MS;
            core.block(&m, &s).unwrap();
        }
        let (out, stats) = core.finish().unwrap();
        assert_eq!(stats.gap_frames, 4800);
        assert_eq!(stats.frames, 25 * 480 + 4800);
        assert_eq!(samples_of(out).len() as u64, stats.frames);
    }

    /// Writes `limit` bytes, then fails as a full disk does.
    struct Full {
        data: Vec<u8>,
        pos: usize,
        limit: usize,
    }

    impl Write for Full {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.pos + b.len() > self.limit {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"));
            }
            let end = self.pos + b.len();
            if self.data.len() < end {
                self.data.resize(end, 0);
            }
            self.data[self.pos..end].copy_from_slice(b);
            self.pos = end;
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Full {
        fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
            self.pos = match to {
                io::SeekFrom::Start(p) => p as usize,
                io::SeekFrom::End(d) => (self.data.len() as i64 + d) as usize,
                io::SeekFrom::Current(d) => (self.pos as i64 + d) as usize,
            };
            Ok(self.pos as u64)
        }
    }

    #[test]
    fn a_write_error_ends_the_take_with_what_was_written() {
        use crate::ring::{marker_ring, sample_ring};
        let (mut sp, sc) = sample_ring(1 << 14);
        let (mut mp, mc) = marker_ring(256);
        let flags = Arc::new(WriterFlags::default());
        let out = Full {
            data: Vec::new(),
            pos: 0,
            limit: 44 + 3000,
        };
        let core = TakeCore::new(out, 48_000, 0).unwrap();
        for k in 0..20u64 {
            sp.push_with(100, |_| 0.5);
            assert!(mp.push(marker(k * 100, k as i64 * MS, 100, 0)));
        }
        flags.stop.store(true, Ordering::Release);
        let end = run(core, sc, mc, flags.clone());
        assert!(end.error.is_some());
        assert!(end.out.is_none());
        assert!(
            end.stats.start.is_some(),
            "the start is known: the take can be placed"
        );
        assert!(flags.failed.load(Ordering::Acquire));
    }
}
