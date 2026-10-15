//! A take: open the microphone, play the count-in, record from the beat after the last beep
//! until stopped, publish the WAV file.

use std::fs::File;
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::backend::{AudioBackend, DeviceChoice, InputDevice, InputFormat, RunningStream};
use crate::countin::{CountIn, Timeline};
use crate::error::RecordError;
use crate::level::LevelMeter;
use crate::ring::{marker_ring, sample_ring};
use crate::rt::{BeepRenderer, Downmix, InputSink, OutputClock, nanos_since};
use crate::system::SystemAudio;
use crate::writer::{self, CoreStats, FILE_RATE, TakeCore, WriterFlags};

/// Mono samples the ring holds: about 5 s at 192 kHz, 21 s at 48 kHz (4 MiB).
const SAMPLE_RING: usize = 1 << 20;
/// Blocks the marker ring holds: about 40 s of 10 ms callbacks.
const MARKER_RING: usize = 4096;

/// What to record.
#[derive(Clone, Debug)]
pub struct TakeRequest {
    pub device: DeviceChoice,
    /// The WAV file to create. It must not exist: the take refuses to start rather than
    /// replace it. Written under a temporary name in the same folder until the take is stopped.
    pub dest: PathBuf,
    pub count_in: CountIn,
    pub downmix: Downmix,
    /// How long to wait for the output's first callback before giving up on the beeps and
    /// counting in silently.
    pub output_timeout: Duration,
}

impl TakeRequest {
    pub fn new(dest: impl Into<PathBuf>) -> TakeRequest {
        TakeRequest {
            device: DeviceChoice::Default,
            dest: dest.into(),
            count_in: CountIn::default(),
            downmix: Downmix::Average,
            output_timeout: Duration::from_secs(2),
        }
    }
}

/// Opens takes on an audio backend.
pub struct Recorder<B: AudioBackend = SystemAudio> {
    backend: B,
}

impl Recorder<SystemAudio> {
    /// The system's audio.
    pub fn system() -> Recorder<SystemAudio> {
        Recorder::new(SystemAudio::new())
    }
}

impl<B: AudioBackend> Recorder<B> {
    pub fn new(backend: B) -> Recorder<B> {
        Recorder { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn input_devices(&self) -> Result<Vec<InputDevice>, RecordError> {
        self.backend.input_devices()
    }

    /// Starts a take and returns once the count-in's timeline is known (the output played its
    /// first block, at most `output_timeout`), which is before the first beep. The microphone
    /// is open from here on, so the level meter works during the count-in, and the device's
    /// start-up delay cannot eat the first word.
    pub fn start(&self, req: TakeRequest) -> Result<Take, RecordError> {
        let dest = req.dest.clone();
        if dest.symlink_metadata().is_ok() {
            return Err(RecordError::AlreadyExists(dest));
        }
        let dir = match dest.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let name = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "take.wav".into());
        let (tmp, file) = vuna_edit::create_temp_file(&dir, &name)
            .map_err(|e| RecordError::io(format!("cannot write in {}", dir.display()), e))?;
        let tmp_guard = TempFile(Some(tmp));

        let epoch = Instant::now();
        let level = Arc::new(LevelMeter::new());
        let (sp, sc) = sample_ring(SAMPLE_RING);
        let (mp, mc) = marker_ring(MARKER_RING);
        let sink = InputSink::new(sp, mp, level.clone(), epoch, req.downmix);
        let input = self.backend.open_input(&req.device, sink)?;

        let clock = Arc::new(OutputClock::default());
        let renderer = BeepRenderer::new(req.count_in, clock.clone(), epoch);
        let (output, output_error, origin) = if req.count_in.beats == 0 {
            (None, None, None)
        } else {
            match self.backend.open_output(renderer) {
                Ok(stream) => {
                    let deadline = Instant::now() + req.output_timeout;
                    let origin = loop {
                        if let Some((t, _)) = clock.origin(epoch) {
                            break Some(t);
                        }
                        if Instant::now() >= deadline {
                            break None;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    };
                    match origin {
                        Some(t) => (Some(stream), None, Some(t)),
                        None => (
                            None,
                            Some(RecordError::Backend(
                                "the audio output did not start in time".into(),
                            )),
                            None,
                        ),
                    }
                }
                Err(e) => {
                    tracing::warn!("count-in without sound: {e}");
                    (None, Some(e), None)
                }
            }
        };
        let audible = origin.is_some();
        let timeline =
            Timeline::from_origin(&req.count_in, origin.unwrap_or_else(Instant::now), audible);

        let core = TakeCore::new(
            BufWriter::with_capacity(1 << 16, file),
            input.format.sample_rate,
            nanos_since(epoch, timeline.record_start),
        )
        .map_err(|e| RecordError::io("cannot write the recording", e))?;
        let flags = Arc::new(WriterFlags::default());
        let f = flags.clone();
        let writer = std::thread::Builder::new()
            .name("vuna-record writer".into())
            .spawn(move || writer::run(core, sc, mc, f))
            .map_err(|e| RecordError::io("cannot start the writer thread", e))?;

        Ok(Take {
            input: Some(input.stream),
            output,
            output_error,
            writer: Some(writer),
            flags,
            level,
            timeline,
            device: input.device,
            format: input.format,
            epoch,
            tmp: tmp_guard,
            dest,
        })
    }
}

/// What the writer thread returns.
type WriterResult = io::Result<(BufWriter<File>, CoreStats)>;

/// Removes the temporary file unless it was published.
struct TempFile(Option<PathBuf>);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Where a running take is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TakeState {
    /// Before the take's start: beeps, pre-roll.
    CountingIn,
    /// Samples are going to the file.
    Recording,
    /// Writing failed (disk full, ...) or the device was lost; stop the take to get the error.
    Failed,
}

/// A take in progress. Dropping it without [`Take::stop`] cancels it (no file is left).
pub struct Take {
    input: Option<Box<dyn RunningStream>>,
    output: Option<Box<dyn RunningStream>>,
    output_error: Option<RecordError>,
    writer: Option<JoinHandle<WriterResult>>,
    flags: Arc<WriterFlags>,
    level: Arc<LevelMeter>,
    timeline: Timeline,
    device: InputDevice,
    format: InputFormat,
    epoch: Instant,
    tmp: TempFile,
    dest: PathBuf,
}

/// A finished take.
#[derive(Clone, Debug)]
pub struct TakeSummary {
    pub path: PathBuf,
    /// When the file's first sample was captured, on the monotonic clock: input latency
    /// already subtracted. Within one device frame after [`Timeline::record_start`]. Map it to
    /// media time with [`crate::PlaybackCue::media_time_at`].
    pub start: Instant,
    /// The input latency the device reported, or one buffer when it reported none
    /// (`latency_estimated`). Already accounted for in `start`; for diagnostics and for a
    /// manual offset setting.
    pub input_latency: Duration,
    pub latency_estimated: bool,
    /// Always [`FILE_RATE`].
    pub sample_rate: u32,
    pub frames: u64,
    pub duration: Duration,
    pub device_rate: u32,
    /// See [`CoreStats::measured_rate`].
    pub measured_device_rate: Option<f64>,
    /// Frames lost after the start (the writer fell behind) and written as silence.
    pub dropped_frames: u64,
    /// Samples at or near full scale while the microphone was open.
    pub clipped_samples: u64,
    pub max_peak: f32,
    /// Only exact digital zeros arrived: likely a refused permission or a muted input.
    pub silent: bool,
    /// The input stream reported a fatal error (unplugged); the file holds what came before.
    pub device_error: Option<RecordError>,
}

impl Take {
    pub fn timeline(&self) -> &Timeline {
        &self.timeline
    }

    /// The live level; read it from the UI thread.
    pub fn level(&self) -> Arc<LevelMeter> {
        self.level.clone()
    }

    pub fn device(&self) -> &InputDevice {
        &self.device
    }

    pub fn input_format(&self) -> &InputFormat {
        &self.format
    }

    /// Why the count-in is silent, when it is.
    pub fn output_error(&self) -> Option<&RecordError> {
        self.output_error.as_ref()
    }

    /// The monotonic instant all of this take's times are measured from.
    pub fn epoch(&self) -> Instant {
        self.epoch
    }

    pub fn state(&self) -> TakeState {
        if self.flags.failed.load(Ordering::Acquire)
            || self.input.as_ref().is_some_and(|s| s.error().is_some())
        {
            TakeState::Failed
        } else if self.flags.started.load(Ordering::Acquire) {
            TakeState::Recording
        } else {
            TakeState::CountingIn
        }
    }

    /// Stops the take and publishes the file. Stopped during the count-in, it leaves no file
    /// and returns [`RecordError::StoppedBeforeStart`].
    pub fn stop(mut self) -> Result<TakeSummary, RecordError> {
        let (result, device_error) = self.shut_down();
        let (out, stats) = result.map_err(|e| RecordError::io("cannot write the recording", e))?;
        let Some(start) = stats.start else {
            return Err(RecordError::StoppedBeforeStart);
        };
        let file = out
            .into_inner()
            .map_err(|e| RecordError::io("cannot write the recording", e.into_error()))?;
        file.sync_all()
            .map_err(|e| RecordError::io("cannot write the recording", e))?;
        drop(file);
        let tmp = self.tmp.0.as_deref().expect("kept until published");
        publish(tmp, &self.dest)?;
        self.tmp.0 = None;
        let start_at = if start.ns >= 0 {
            self.epoch + Duration::from_nanos(start.ns as u64)
        } else {
            self.epoch - Duration::from_nanos(start.ns.unsigned_abs())
        };
        Ok(TakeSummary {
            path: self.dest.clone(),
            start: start_at,
            input_latency: Duration::from_nanos(start.latency_ns),
            latency_estimated: start.latency_estimated,
            sample_rate: FILE_RATE,
            frames: stats.frames,
            duration: Duration::from_secs_f64(stats.frames as f64 / f64::from(FILE_RATE)),
            device_rate: self.format.sample_rate,
            measured_device_rate: stats.measured_rate,
            dropped_frames: stats.dropped_frames,
            clipped_samples: self.level.clipped_samples(),
            max_peak: self.level.max_peak(),
            silent: self.level.input_seems_silent(),
            device_error,
        })
    }

    /// Stops the take and removes its file.
    pub fn cancel(mut self) {
        let _ = self.shut_down();
    }

    /// Stops the streams (input first: after its drop no callback runs), lets the writer drain
    /// and finish. Idempotent.
    fn shut_down(&mut self) -> (WriterResult, Option<RecordError>) {
        let device_error = self.input.as_ref().and_then(|s| s.error());
        self.input = None;
        self.output = None;
        self.flags.stop.store(true, Ordering::Release);
        let result = match self.writer.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            Some(Err(_)) => Err(io::Error::other("the writer thread panicked")),
            None => Err(io::Error::other("the take was already stopped")),
        };
        (result, device_error)
    }
}

impl Drop for Take {
    fn drop(&mut self) {
        if self.writer.is_some() {
            let _ = self.shut_down();
        }
        // `tmp` removes the file if it was not published.
    }
}

fn publish(tmp: &Path, dest: &Path) -> Result<(), RecordError> {
    vuna_edit::publish_new_file(tmp, dest).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            RecordError::AlreadyExists(dest.to_path_buf())
        } else {
            RecordError::io(format!("cannot create {}", dest.display()), e)
        }
    })
}
