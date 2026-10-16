//! The real audio system through cpal: Core Audio on macOS, WASAPI on Windows, ALSA on Linux
//! (which reaches PipeWire or PulseAudio through their ALSA plugins).
//!
//! Timing. cpal gives each callback a `callback` and a `capture` (input) or `playback`
//! (output) instant on the stream's own clock, whose origin differs between hosts and between
//! the input and the output stream. Only their difference is used: the callback reads
//! `Instant::now()` first, and the capture time is that minus `callback - capture`. Both
//! streams are thus placed on `std::time::Instant`, the clock the app shares.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::backend::{
    AudioBackend, DeviceChoice, InputDevice, InputFormat, OpenedInput, RunningStream, resolve,
};
use crate::error::RecordError;
use crate::rt::{BeepRenderer, InputSink};

/// The system's audio through its default host.
pub struct SystemAudio {
    host: cpal::Host,
}

impl Default for SystemAudio {
    fn default() -> SystemAudio {
        SystemAudio::new()
    }
}

impl SystemAudio {
    pub fn new() -> SystemAudio {
        SystemAudio {
            host: cpal::default_host(),
        }
    }

    fn devices(&self) -> Result<Vec<(InputDevice, cpal::Device)>, RecordError> {
        let default_id = self
            .host
            .default_input_device()
            .and_then(|d| d.id().ok())
            .map(|id| id.to_string());
        let mut out = Vec::new();
        let mut hidden = Vec::new();
        for d in self.host.input_devices().map_err(map_error)? {
            let Ok(id) = d.id() else { continue };
            let id = id.to_string();
            let name = d
                .description()
                .map(|desc| desc.name().to_owned())
                .unwrap_or_else(|_| id.clone());
            let entry = (
                InputDevice {
                    is_default: default_id.as_deref() == Some(id.as_str()),
                    id,
                    name,
                },
                d,
            );
            if listed(&entry.0.id) || entry.0.is_default {
                out.push(entry);
            } else {
                hidden.push(entry);
            }
        }
        // Ids not as expected (another host, a newer cpal): rather all than none.
        if out.is_empty() {
            return Ok(hidden);
        }
        Ok(out)
    }
}

/// Whether an input is worth offering. On Linux ALSA lists every hint and raw device:
/// `hw:`/`plughw:` (they take the hardware from the sound server, then fail as busy),
/// `front:`, `surround*`, `hdmi`, `iec958`, `dmix`, `null` ... Only the sound server's own
/// (`default`, `pipewire`, `pulse`) and `sysdefault:*` are kept. Everything is kept elsewhere.
fn listed(id: &str) -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    keep_linux_input(id)
}

/// The Linux rule of [`listed`], for any id (cpal's ids carry the host: `alsa:hw:CARD=...`).
fn keep_linux_input(id: &str) -> bool {
    let name = id.split_once(':').map_or(id, |(host, rest)| {
        if host.eq_ignore_ascii_case("alsa") {
            rest
        } else {
            id
        }
    });
    let base = name.split(':').next().unwrap_or(name).to_ascii_lowercase();
    matches!(
        base.as_str(),
        "default" | "pipewire" | "pulse" | "sysdefault"
    )
}

/// cpal's error as ours.
fn map_error(e: cpal::Error) -> RecordError {
    use cpal::ErrorKind as K;
    match e.kind() {
        K::PermissionDenied => RecordError::PermissionDenied,
        K::DeviceBusy => RecordError::DeviceBusy,
        K::DeviceNotAvailable | K::StreamInvalidated => RecordError::DeviceUnavailable,
        K::UnsupportedConfig => RecordError::UnsupportedFormat(e.to_string()),
        _ => RecordError::Backend(e.to_string()),
    }
}

/// A cpal stream and what its error callback reported.
struct CpalStream {
    _stream: cpal::Stream,
    errors: Arc<ErrorSlot>,
}

#[derive(Default)]
struct ErrorSlot {
    /// The first fatal error's kind, never lost: [`FATAL_NONE`] or one of the `FATAL_*`.
    kind: AtomicU8,
    /// Its message, best effort (the lock may be busy when the error arrives).
    fatal: Mutex<Option<RecordError>>,
    xruns: AtomicU64,
}

const FATAL_NONE: u8 = 0;
const FATAL_UNAVAILABLE: u8 = 1;
const FATAL_PERMISSION: u8 = 2;
const FATAL_BUSY: u8 = 3;
const FATAL_OTHER: u8 = 4;

impl ErrorSlot {
    /// The error callback. Over- and underruns are counted (the writer already sees the lost
    /// frames through the markers); anything else is kept: its kind always (an atomic), its
    /// message when the lock is free. `try_lock`: never wait here, the callback may run on the
    /// audio thread.
    fn report(&self, e: cpal::Error) {
        match e.kind() {
            cpal::ErrorKind::Xrun
            | cpal::ErrorKind::RealtimeDenied
            | cpal::ErrorKind::DeviceChanged => {
                self.xruns.fetch_add(1, Ordering::Relaxed);
            }
            _ => {
                let mapped = map_error(e);
                let kind = match mapped {
                    RecordError::DeviceUnavailable => FATAL_UNAVAILABLE,
                    RecordError::PermissionDenied => FATAL_PERMISSION,
                    RecordError::DeviceBusy => FATAL_BUSY,
                    _ => FATAL_OTHER,
                };
                let _ = self.kind.compare_exchange(
                    FATAL_NONE,
                    kind,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                if let Ok(mut slot) = self.fatal.try_lock() {
                    slot.get_or_insert(mapped);
                }
            }
        }
    }

    /// The first fatal error, if any: its message when it was kept, else one for its kind.
    fn error(&self) -> Option<RecordError> {
        let kind = self.kind.load(Ordering::Acquire);
        if kind == FATAL_NONE {
            return None;
        }
        if let Some(e) = self.fatal.lock().ok().and_then(|g| g.clone()) {
            return Some(e);
        }
        Some(match kind {
            FATAL_UNAVAILABLE => RecordError::DeviceUnavailable,
            FATAL_PERMISSION => RecordError::PermissionDenied,
            FATAL_BUSY => RecordError::DeviceBusy,
            _ => RecordError::Backend("the audio device reported an error".into()),
        })
    }
}

impl RunningStream for CpalStream {
    fn error(&self) -> Option<RecordError> {
        self.errors.error()
    }
}

fn format_name(f: SampleFormat) -> String {
    format!("{f:?}").to_lowercase()
}

/// Formats the callbacks handle.
fn usable(f: SampleFormat) -> bool {
    matches!(
        f,
        SampleFormat::F32
            | SampleFormat::F64
            | SampleFormat::I8
            | SampleFormat::I16
            | SampleFormat::I24
            | SampleFormat::I32
            | SampleFormat::U24
            | SampleFormat::U8
            | SampleFormat::U16
            | SampleFormat::U32
    )
}

/// The input config: the device's default, at the device's current rate. Asking for another
/// rate is avoided on purpose: on macOS cpal then changes the device's nominal rate for the
/// whole system, and a USB headset's output (playing the video's pre-roll) would glitch.
/// Rates other than 48 kHz are converted by the writer. Only when the default sample type is
/// one the callback does not handle is another config at the same rate looked for.
fn input_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, RecordError> {
    let default = device.default_input_config().map_err(map_error)?;
    if usable(default.sample_format()) {
        return Ok(default);
    }
    let rate = default.sample_rate();
    device
        .supported_input_configs()
        .map_err(map_error)?
        .filter(|r| r.contains_rate(rate) && usable(r.sample_format()))
        .min_by_key(|r| (r.channels(), r.sample_format() != SampleFormat::F32))
        .map(|r| r.with_sample_rate(rate))
        .ok_or_else(|| RecordError::UnsupportedFormat(format_name(default.sample_format())))
}

fn build_input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut sink: InputSink,
    errors: Arc<ErrorSlot>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let now = Instant::now();
            let ts = info.timestamp();
            let latency = ts.callback.checked_duration_since(ts.capture);
            sink.push(data, now, latency, |s| s.to_sample::<f32>());
        },
        move |e| errors.report(e),
        None,
    )
}

fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut renderer: BeepRenderer,
    errors: Arc<ErrorSlot>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    device.build_output_stream::<T, _, _>(
        config,
        move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
            let now = Instant::now();
            let ts = info.timestamp();
            let latency = ts
                .playback
                .checked_duration_since(ts.callback)
                .unwrap_or_default();
            renderer.begin_block(now + latency);
            for frame in out.chunks_mut(channels) {
                frame.fill(T::from_sample(renderer.next_sample()));
            }
        },
        move |e| errors.report(e),
        None,
    )
}

impl AudioBackend for SystemAudio {
    fn input_devices(&self) -> Result<Vec<InputDevice>, RecordError> {
        Ok(self.devices()?.into_iter().map(|(d, _)| d).collect())
    }

    fn open_input(
        &self,
        choice: &DeviceChoice,
        mut sink: InputSink,
    ) -> Result<OpenedInput, RecordError> {
        if crate::permission::microphone_permission().is_refused() {
            return Err(RecordError::PermissionDenied);
        }
        let devices = self.devices()?;
        let list: Vec<InputDevice> = devices.iter().map(|(d, _)| d.clone()).collect();
        let chosen = resolve(&list, choice)?.clone();
        let device = &devices
            .iter()
            .find(|(d, _)| d.id == chosen.id)
            .expect("resolved from this list")
            .1;
        let supported = input_config(device)?;
        let format = supported.sample_format();
        let mut config = supported.config();
        config.buffer_size = cpal::BufferSize::Default;
        sink.prepare(config.channels, config.sample_rate);
        let errors = Arc::new(ErrorSlot::default());
        let e = errors.clone();
        let stream = match format {
            SampleFormat::F32 => build_input::<f32>(device, config, sink, e),
            SampleFormat::F64 => build_input::<f64>(device, config, sink, e),
            SampleFormat::I8 => build_input::<i8>(device, config, sink, e),
            SampleFormat::I16 => build_input::<i16>(device, config, sink, e),
            SampleFormat::I24 => build_input::<cpal::I24>(device, config, sink, e),
            SampleFormat::U24 => build_input::<cpal::U24>(device, config, sink, e),
            SampleFormat::I32 => build_input::<i32>(device, config, sink, e),
            SampleFormat::U8 => build_input::<u8>(device, config, sink, e),
            SampleFormat::U16 => build_input::<u16>(device, config, sink, e),
            SampleFormat::U32 => build_input::<u32>(device, config, sink, e),
            other => return Err(RecordError::UnsupportedFormat(format_name(other))),
        }
        .map_err(map_error)?;
        stream.play().map_err(map_error)?;
        Ok(OpenedInput {
            stream: Box::new(CpalStream {
                _stream: stream,
                errors,
            }),
            device: chosen,
            format: InputFormat {
                sample_rate: config.sample_rate,
                channels: config.channels,
                sample_format: format_name(format),
            },
        })
    }

    fn open_output(
        &self,
        mut renderer: BeepRenderer,
    ) -> Result<Box<dyn RunningStream>, RecordError> {
        let device = self
            .host
            .default_output_device()
            .ok_or_else(|| RecordError::Backend("no audio output device".into()))?;
        let supported = device.default_output_config().map_err(map_error)?;
        let format = supported.sample_format();
        let config = supported.config();
        renderer.prepare(config.sample_rate);
        let errors = Arc::new(ErrorSlot::default());
        let e = errors.clone();
        let stream = match format {
            SampleFormat::F32 => build_output::<f32>(&device, config, renderer, e),
            SampleFormat::F64 => build_output::<f64>(&device, config, renderer, e),
            SampleFormat::I8 => build_output::<i8>(&device, config, renderer, e),
            SampleFormat::I16 => build_output::<i16>(&device, config, renderer, e),
            SampleFormat::I32 => build_output::<i32>(&device, config, renderer, e),
            SampleFormat::U8 => build_output::<u8>(&device, config, renderer, e),
            SampleFormat::U16 => build_output::<u16>(&device, config, renderer, e),
            SampleFormat::U32 => build_output::<u32>(&device, config, renderer, e),
            other => return Err(RecordError::UnsupportedFormat(format_name(other))),
        }
        .map_err(map_error)?;
        stream.play().map_err(map_error)?;
        Ok(Box::new(CpalStream {
            _stream: stream,
            errors,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists the real devices. Ignored by default: CI machines have no audio hardware.
    /// `cargo test -p vuna-record -- --ignored --nocapture` on a desk.
    #[test]
    #[ignore = "needs audio hardware"]
    fn lists_real_devices() {
        let devices = SystemAudio::new().input_devices().unwrap();
        for d in &devices {
            println!("{d:?}");
        }
    }

    #[test]
    fn linux_lists_only_the_sound_servers_inputs() {
        for keep in [
            "alsa:default",
            "alsa:pipewire",
            "alsa:pulse",
            "alsa:sysdefault:CARD=PCH",
            "default",
        ] {
            assert!(keep_linux_input(keep), "{keep}");
        }
        for drop in [
            "alsa:hw:CARD=PCH,DEV=0",
            "alsa:plughw:CARD=PCH,DEV=0",
            "alsa:front:CARD=PCH,DEV=0",
            "alsa:surround51:CARD=PCH,DEV=0",
            "alsa:hdmi:CARD=HDMI,DEV=0",
            "alsa:iec958:CARD=PCH,DEV=0",
            "alsa:dmix:CARD=PCH,DEV=0",
            "alsa:null",
        ] {
            assert!(!keep_linux_input(drop), "{drop}");
        }
    }

    #[test]
    fn a_fatal_error_is_never_lost_while_its_message_is_being_read() {
        let slot = ErrorSlot::default();
        // The UI holds the lock right then: the kind still gets through.
        let guard = slot.fatal.lock().unwrap();
        slot.report(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        drop(guard);
        assert!(matches!(slot.error(), Some(RecordError::DeviceUnavailable)));
        let slot = ErrorSlot::default();
        assert!(slot.error().is_none());
        slot.report(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(slot.error().is_none(), "an xrun is not fatal");
    }

    #[test]
    fn cpal_errors_map_to_ours() {
        use cpal::ErrorKind as K;
        assert!(matches!(
            map_error(cpal::Error::new(K::PermissionDenied)),
            RecordError::PermissionDenied
        ));
        assert!(matches!(
            map_error(cpal::Error::new(K::DeviceNotAvailable)),
            RecordError::DeviceUnavailable
        ));
        assert!(matches!(
            map_error(cpal::Error::new(K::DeviceBusy)),
            RecordError::DeviceBusy
        ));
    }
}
