//! Checking the microphone before a take: the input opened only to measure its level. Nothing
//! is recorded, nothing is written and nothing is played (no output stream is opened, so the
//! microphone is never heard through the speakers). Dropping the [`LevelMonitor`] closes the
//! input; the app closes it after a while on its own ([`LevelMonitor::expired`]) and always
//! before a take opens the microphone again.
//!
//! [`MeterDisplay`] turns the peaks read at the window's refresh rate into what a meter shows:
//! a bar on a decibel scale that falls back smoothly, a peak mark held for a moment, and the
//! colour zone (green, yellow, red).

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::backend::{AudioBackend, DeviceChoice, InputDevice, InputFormat, RunningStream};
use crate::error::RecordError;
use crate::level::LevelMeter;
use crate::recorder::Recorder;
use crate::ring::{marker_ring, sample_ring};
use crate::rt::{Downmix, InputSink};

/// How long a monitor stays open unless the app closes it sooner.
pub const MONITOR_TIMEOUT: Duration = Duration::from_secs(60);

/// The microphone, open only for its level.
pub struct LevelMonitor {
    input: Option<Box<dyn RunningStream>>,
    level: Arc<LevelMeter>,
    device: InputDevice,
    format: InputFormat,
    opened: Instant,
    timeout: Duration,
}

impl<B: AudioBackend> Recorder<B> {
    /// Opens `device` to measure its level only (see the module). Fails as a take would (no
    /// microphone, permission refused, in use).
    pub fn monitor(&self, device: &DeviceChoice) -> Result<LevelMonitor, RecordError> {
        let level = Arc::new(LevelMeter::new());
        // The sink wants rings; these tiny ones are never read and simply stay full. The level
        // is measured before the rings are looked at.
        let (samples, _) = sample_ring(2);
        let (markers, _) = marker_ring(2);
        let sink = InputSink::new(
            samples,
            markers,
            level.clone(),
            Instant::now(),
            Downmix::Average,
        );
        let input = self.backend().open_input(device, sink)?;
        Ok(LevelMonitor {
            input: Some(input.stream),
            level,
            device: input.device,
            format: input.format,
            opened: Instant::now(),
            timeout: MONITOR_TIMEOUT,
        })
    }
}

impl LevelMonitor {
    /// The live level; [`LevelMeter::take_peak`] at the meter's refresh rate.
    pub fn level(&self) -> &LevelMeter {
        &self.level
    }

    /// The microphone that was opened (the default one resolved to its name).
    pub fn device(&self) -> &InputDevice {
        &self.device
    }

    pub fn format(&self) -> &InputFormat {
        &self.format
    }

    /// The input's fatal error (unplugged), if any.
    pub fn error(&self) -> Option<RecordError> {
        self.input.as_ref().and_then(|s| s.error())
    }

    /// Closes after `timeout` instead of [`MONITOR_TIMEOUT`].
    pub fn with_timeout(mut self, timeout: Duration) -> LevelMonitor {
        self.timeout = timeout;
        self
    }

    /// Open longer than its timeout: the app should drop it.
    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.opened) >= self.timeout
    }

    /// Closes the input now (as dropping it does).
    pub fn stop(mut self) {
        self.input = None;
    }
}

/// The lowest level a meter shows, dBFS (its left end).
pub const METER_FLOOR_DB: f32 = -60.0;
/// From here the meter is yellow (loud enough, close to the top)…
pub const METER_HOT_DB: f32 = -12.0;
/// …and from here red (too loud: about to clip).
pub const METER_CLIP_DB: f32 = -3.0;
/// A whole take under this peak is too quiet to use well.
pub const METER_QUIET_DB: f32 = -40.0;

/// Where `peak` (1.0 full scale) sits on the meter, 0 at [`METER_FLOOR_DB`] to 1 at 0 dBFS.
pub fn meter_position(peak: f32) -> f32 {
    let db = crate::level::dbfs(peak.clamp(0.0, 1.0));
    if !db.is_finite() {
        return 0.0;
    }
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// The meter's position of a level in dBFS.
pub fn meter_position_of_db(db: f32) -> f32 {
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// What a meter shows: the bar (0 to 1 on the dB scale), the held peak mark, and whether the
/// input clipped lately.
#[derive(Clone, Debug)]
pub struct MeterDisplay {
    bar: f32,
    hold: f32,
    hold_until: Option<Instant>,
    clip_until: Option<Instant>,
    last: Option<Instant>,
    /// The loudest peak since [`MeterDisplay::reset`] (1.0 full scale).
    loudest: f32,
}

/// How long the peak mark stays before it falls.
pub const PEAK_HOLD: Duration = Duration::from_millis(1500);
/// How fast the bar falls, meter widths per second.
const FALL_PER_SEC: f32 = 1.2;

impl Default for MeterDisplay {
    fn default() -> MeterDisplay {
        MeterDisplay::new()
    }
}

impl MeterDisplay {
    pub fn new() -> MeterDisplay {
        MeterDisplay {
            bar: 0.0,
            hold: 0.0,
            hold_until: None,
            clip_until: None,
            last: None,
            loudest: 0.0,
        }
    }

    pub fn reset(&mut self) {
        *self = MeterDisplay::new();
    }

    /// Takes the peak since the previous update (1.0 full scale), read at `now`.
    pub fn update(&mut self, peak: f32, now: Instant) {
        let peak = if peak.is_finite() { peak.abs() } else { 0.0 };
        self.loudest = self.loudest.max(peak);
        let pos = meter_position(peak);
        let dt = self
            .last
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
        self.last = Some(now);
        self.bar = pos.max(self.bar - FALL_PER_SEC * dt).max(0.0);
        if pos >= self.hold {
            self.hold = pos;
            self.hold_until = Some(now + PEAK_HOLD);
        } else if self.hold_until.is_none_or(|t| now >= t) {
            // The hold is over: the mark falls, never below the bar.
            self.hold = (self.hold - FALL_PER_SEC * dt).max(self.bar);
        }
        if peak >= crate::level::CLIP_LEVEL || crate::level::dbfs(peak) >= METER_CLIP_DB {
            self.clip_until = Some(now + PEAK_HOLD);
        }
    }

    /// The bar's length, 0 to 1.
    pub fn bar(&self) -> f32 {
        self.bar
    }

    /// The held peak mark, 0 to 1.
    pub fn hold(&self) -> f32 {
        self.hold
    }

    /// The input reached the red zone in the last [`PEAK_HOLD`].
    pub fn clipping(&self, now: Instant) -> bool {
        self.clip_until.is_some_and(|t| now < t)
    }

    /// The loudest peak since the meter was reset, dBFS.
    pub fn loudest_db(&self) -> f32 {
        crate::level::dbfs(self.loudest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeBackend, FakeInput};

    fn wait_for(mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_monitor_measures_the_level_without_recording_or_playing_and_lets_go() {
        let backend = FakeBackend::default();
        let (open, played) = (backend.open_inputs.clone(), backend.played.clone());
        let rec = Recorder::new(backend);
        let m = rec.monitor(&DeviceChoice::Default).unwrap();
        assert_eq!(m.device().name, "Fake Microphone");
        assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 1);
        wait_for(|| m.level().frames() > 4800);
        let peak = m.level().take_peak();
        assert!((peak - 0.5).abs() < 0.05, "{peak}");
        assert!(m.error().is_none());
        assert!(!m.expired(Instant::now()));
        assert!(m.expired(Instant::now() + MONITOR_TIMEOUT));
        let m = m.with_timeout(Duration::ZERO);
        assert!(m.expired(Instant::now()));
        m.stop();
        // Closed: the device is free again, and nothing was ever played.
        assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(played.lock().unwrap().is_empty());
        // Dropping closes it too.
        let m = rec.monitor(&DeviceChoice::Default).unwrap();
        assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 1);
        drop(m);
        assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn a_monitor_fails_as_a_take_would() {
        let rec = Recorder::new(FakeBackend {
            input_error: Some(RecordError::PermissionDenied),
            ..FakeBackend::default()
        });
        assert!(matches!(
            rec.monitor(&DeviceChoice::Default),
            Err(RecordError::PermissionDenied)
        ));
        let rec = Recorder::new(FakeBackend {
            devices: Vec::new(),
            ..FakeBackend::default()
        });
        assert!(matches!(
            rec.monitor(&DeviceChoice::Default),
            Err(RecordError::NoInputDevice)
        ));
        let silent = Recorder::new(FakeBackend {
            input: FakeInput {
                amplitude: 0.0,
                ..FakeInput::default()
            },
            ..FakeBackend::default()
        });
        let m = silent.monitor(&DeviceChoice::Default).unwrap();
        wait_for(|| m.level().input_seems_silent());
    }

    #[test]
    fn the_meter_is_on_a_decibel_scale_falls_back_and_holds_its_peak() {
        assert_eq!(meter_position(1.0), 1.0);
        assert_eq!(meter_position(0.0), 0.0);
        assert!(
            (meter_position(0.001) - 0.0).abs() < 1e-6,
            "-60 dB is the floor"
        );
        assert!((meter_position(0.1) - 2.0 / 3.0).abs() < 1e-3, "-20 dB");
        assert_eq!(meter_position_of_db(-30.0), 0.5);
        let t0 = Instant::now();
        let mut m = MeterDisplay::new();
        m.update(0.1, t0);
        let loud = m.bar();
        assert!((loud - 2.0 / 3.0).abs() < 1e-3);
        // Quiet after: the bar falls at its speed, the mark stays.
        m.update(0.0, t0 + Duration::from_millis(100));
        assert!((m.bar() - (loud - 0.12)).abs() < 1e-3, "{}", m.bar());
        assert!((m.hold() - loud).abs() < 1e-6);
        m.update(0.0, t0 + Duration::from_millis(1000));
        assert_eq!(m.bar(), 0.0);
        assert!((m.hold() - loud).abs() < 1e-6, "held");
        m.update(0.0, t0 + Duration::from_millis(1700));
        assert!(m.hold() < loud, "falls after the hold");
        assert!(!m.clipping(t0 + Duration::from_millis(1700)));
        // Close to full scale: red for a moment.
        m.update(0.95, t0 + Duration::from_secs(2));
        assert!(m.clipping(t0 + Duration::from_secs(2)));
        assert!(!m.clipping(t0 + Duration::from_secs(4)));
        assert!((m.loudest_db() - crate::level::dbfs(0.95)).abs() < 1e-4);
        m.reset();
        assert_eq!(m.loudest_db(), f32::NEG_INFINITY);
    }
}
