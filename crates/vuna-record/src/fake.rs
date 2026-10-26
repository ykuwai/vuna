//! An audio backend without hardware, for tests (here and in the app): the input is a sine
//! tone delivered by a thread in real time, block by block, with a fixed reported latency; the
//! output is a thread that pulls the count-in's samples and keeps them for inspection.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::backend::{
    AudioBackend, DeviceChoice, InputDevice, InputFormat, OpenedInput, RunningStream, resolve,
};
use crate::error::RecordError;
use crate::rt::{BeepRenderer, InputSink};

/// The fake input's signal and timing.
#[derive(Clone, Debug)]
pub struct FakeInput {
    pub rate: u32,
    pub channels: u16,
    /// Frames per callback.
    pub block: usize,
    /// What the "device" reports as input latency (`None`: nothing, as some hosts do).
    pub latency: Option<Duration>,
    pub tone_hz: f32,
    pub amplitude: f32,
    /// After this many blocks the device delivers nothing more (and says nothing): a stall.
    pub stop_after: Option<u64>,
    /// After this many blocks the device reports this error (and delivers nothing more).
    pub fail_after: Option<(u64, RecordError)>,
    /// From block `.0` on, the device lost `.1` blocks' worth of frames once: the following
    /// blocks are stamped that much later (their sound is the signal from then on).
    pub gap: Option<(u64, u64)>,
}

impl Default for FakeInput {
    fn default() -> FakeInput {
        FakeInput {
            rate: 48_000,
            channels: 1,
            block: 480,
            latency: Some(Duration::from_millis(5)),
            tone_hz: 440.0,
            amplitude: 0.5,
            stop_after: None,
            fail_after: None,
            gap: None,
        }
    }
}

impl FakeInput {
    /// The signal's value at device frame `frame` (same on every channel).
    pub fn sample(&self, frame: u64) -> f32 {
        let t = frame as f64 / f64::from(self.rate);
        (f64::from(self.amplitude)
            * (2.0 * std::f64::consts::PI * f64::from(self.tone_hz) * t).sin()) as f32
    }
}

#[derive(Clone, Debug)]
pub struct FakeOutput {
    pub rate: u32,
    pub block: usize,
    /// Callback to "heard".
    pub latency: Duration,
}

impl Default for FakeOutput {
    fn default() -> FakeOutput {
        FakeOutput {
            rate: 48_000,
            block: 480,
            latency: Duration::from_millis(10),
        }
    }
}

pub struct FakeBackend {
    pub devices: Vec<InputDevice>,
    pub input: FakeInput,
    /// Returned by `open_input` instead of opening (permission refused, busy, ...).
    pub input_error: Option<RecordError>,
    /// `None`: there is no output device.
    pub output: Option<FakeOutput>,
    /// Every sample the count-in output produced.
    pub played: Arc<Mutex<Vec<f32>>>,
    /// Inputs open right now: up on each open, down when its stream is dropped (so a test can
    /// tell the microphone was let go).
    pub open_inputs: Arc<AtomicUsize>,
}

impl Default for FakeBackend {
    fn default() -> FakeBackend {
        FakeBackend {
            devices: vec![InputDevice {
                id: "fake:0".into(),
                name: "Fake Microphone".into(),
                is_default: true,
            }],
            input: FakeInput::default(),
            input_error: None,
            output: Some(FakeOutput::default()),
            played: Arc::default(),
            open_inputs: Arc::default(),
        }
    }
}

/// A thread pretending to be a device's callback; dropping it stops and joins the thread.
struct FakeStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Counted down when the stream goes.
    count: Option<Arc<AtomicUsize>>,
    /// The error the device reported, if it did.
    error: Arc<Mutex<Option<RecordError>>>,
}

impl RunningStream for FakeStream {
    fn error(&self) -> Option<RecordError> {
        self.error.lock().ok().and_then(|e| e.clone())
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(c) = self.count.take() {
            c.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Runs `block(k, due)` for k = 0, 1, ... at `due = t0 + k * period`, until stopped. The
/// blocks are stamped with `due`, not with the moment the thread woke: like a device clock,
/// the stamps stay exactly a period apart however late the thread runs on a busy machine.
fn paced(period: Duration, mut block: impl FnMut(u64, Instant) + Send + 'static) -> FakeStream {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let thread = std::thread::spawn(move || {
        let t0 = Instant::now();
        let mut k = 0u64;
        while !s.load(Ordering::Acquire) {
            let due = t0 + period * k as u32;
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            block(k, due);
            k += 1;
        }
    });
    FakeStream {
        stop,
        thread: Some(thread),
        count: None,
        error: Arc::default(),
    }
}

impl AudioBackend for FakeBackend {
    fn input_devices(&self) -> Result<Vec<InputDevice>, RecordError> {
        Ok(self.devices.clone())
    }

    fn open_input(
        &self,
        choice: &DeviceChoice,
        mut sink: InputSink,
    ) -> Result<OpenedInput, RecordError> {
        let device = resolve(&self.devices, choice)?.clone();
        if let Some(e) = &self.input_error {
            return Err(e.clone());
        }
        let input = self.input.clone();
        sink.prepare(input.channels, input.rate);
        let period = Duration::from_secs_f64(input.block as f64 / f64::from(input.rate));
        let ch = usize::from(input.channels);
        let mut data = vec![0f32; input.block * ch];
        let error: Arc<Mutex<Option<RecordError>>> = Arc::default();
        let reported = error.clone();
        let mut stream = paced(period, move |k, now| {
            if input.stop_after.is_some_and(|n| k >= n) {
                return;
            }
            if let Some((n, e)) = &input.fail_after
                && k >= *n
            {
                if let Ok(mut slot) = reported.lock() {
                    slot.get_or_insert_with(|| e.clone());
                }
                return;
            }
            // Lost frames: this block and the next ones are that much later.
            let (k, now) = match input.gap {
                Some((at, lost)) if k >= at => (k + lost, now + period * lost as u32),
                _ => (k, now),
            };
            let first = k * input.block as u64;
            for (i, frame) in data.chunks_mut(ch).enumerate() {
                frame.fill(input.sample(first + i as u64));
            }
            sink.push(&data, now, input.latency, |s| s);
        });
        stream.error = error;
        self.open_inputs.fetch_add(1, Ordering::SeqCst);
        stream.count = Some(self.open_inputs.clone());
        Ok(OpenedInput {
            stream: Box::new(stream),
            device,
            format: InputFormat {
                sample_rate: self.input.rate,
                channels: self.input.channels,
                sample_format: "f32".into(),
            },
        })
    }

    fn open_output(
        &self,
        mut renderer: BeepRenderer,
    ) -> Result<Box<dyn RunningStream>, RecordError> {
        let out = self
            .output
            .clone()
            .ok_or_else(|| RecordError::Backend("no audio output device".into()))?;
        renderer.prepare(out.rate);
        let played = self.played.clone();
        let period = Duration::from_secs_f64(out.block as f64 / f64::from(out.rate));
        let stream = paced(period, move |_, now| {
            renderer.begin_block(now + out.latency);
            let block: Vec<f32> = (0..out.block).map(|_| renderer.next_sample()).collect();
            if let Ok(mut p) = played.lock() {
                p.extend(block);
            }
        });
        Ok(Box::new(stream))
    }
}
