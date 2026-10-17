//! Checking the microphone before recording: the input opened level-only
//! (`vuna_record::Recorder::monitor`, nothing recorded or played) while the user looks at the
//! meter. It opens on a worker (opening a device can take a moment), asks for the permission
//! first like a take does, closes by itself after `vuna_record::MONITOR_TIMEOUT`, and is always
//! closed before a take opens the microphone (`Sound::mic.stop()` in `video_edit_record`).
//!
//! A monitor that arrives after the test was stopped is never used: the worker's slot is then
//! owned by the worker alone, and dropping it closes the input at once.
//!
//! Nothing here touches the window, so it runs in tests on `vuna_record::fake::FakeBackend`.

use crate::sync::MutexExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_record::{
    DeviceChoice, LevelMonitor, METER_QUIET_DB, MeterDisplay, MicPermission, RecordError,
};

/// Opens a monitor (the system's audio, or a fake one in tests).
pub(super) type Opener =
    Arc<dyn Fn(&DeviceChoice) -> Result<LevelMonitor, RecordError> + Send + Sync>;

/// The system's microphone.
pub(super) fn system_opener() -> Opener {
    Arc::new(|choice| vuna_record::Recorder::system().monitor(choice))
}

/// After this long with only quiet input, the meter says so.
const QUIET_AFTER: Duration = Duration::from_secs(3);

type Slot = Arc<Mutex<Option<Result<LevelMonitor, RecordError>>>>;

#[derive(Default)]
enum Phase {
    #[default]
    Off,
    /// Waiting for the answer to the system's permission prompt.
    Asking(Arc<Mutex<Option<bool>>>),
    Opening(Slot),
    Live {
        monitor: LevelMonitor,
        since: Instant,
    },
}

/// What the meter says under it (`VideoSoundState.mic-hint`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hint {
    None = 0,
    /// Only exact zeros: muted, or the permission was refused without an error.
    Silent = 1,
    /// Some sound, but far too little to record well.
    Quiet = 2,
    /// Reaching the top: too loud, it will distort.
    Clipping = 3,
}

/// The microphone test of one editor.
#[derive(Default)]
pub(super) struct MicTest {
    phase: Phase,
    meter: MeterDisplay,
    choice: DeviceChoice,
    /// The opened microphone's name.
    pub device: String,
    /// Why it could not open, until the test is started again.
    pub failed: Option<RecordError>,
}

impl MicTest {
    /// The test is on (asking, opening or measuring).
    pub fn is_on(&self) -> bool {
        !matches!(self.phase, Phase::Off)
    }

    /// The microphone is open for the meter.
    pub fn is_live(&self) -> bool {
        matches!(self.phase, Phase::Live { .. })
    }

    /// 0 off, 1 getting the microphone ready, 2 measuring.
    pub fn stage(&self) -> i32 {
        match self.phase {
            Phase::Off => 0,
            Phase::Asking(_) | Phase::Opening(_) => 1,
            Phase::Live { .. } => 2,
        }
    }

    /// Starts the test on `choice` (stopping one running). With the permission refused it fails
    /// at once; never asked, it waits for the answer that [`MicTest::answer`] receives.
    pub fn start(
        &mut self,
        choice: DeviceChoice,
        permission: MicPermission,
        opener: Opener,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        self.stop();
        self.failed = None;
        self.choice = choice;
        if permission.is_refused() {
            self.failed = Some(RecordError::PermissionDenied);
            return;
        }
        if permission == MicPermission::NotDetermined {
            self.phase = Phase::Asking(Arc::default());
        } else {
            self.open(opener, wake);
        }
    }

    /// Where the permission prompt's answer goes, while it is awaited.
    pub fn answer(&self) -> Option<Arc<Mutex<Option<bool>>>> {
        match &self.phase {
            Phase::Asking(a) => Some(a.clone()),
            _ => None,
        }
    }

    fn open(&mut self, opener: Opener, wake: Arc<dyn Fn() + Send + Sync>) {
        let slot: Slot = Arc::default();
        self.phase = Phase::Opening(slot.clone());
        let choice = self.choice.clone();
        crate::spawn::named("vuna-record-monitor", move || {
            let result = opener(&choice);
            *slot.locked() = Some(result);
            // A test stopped meanwhile left this slot to the worker alone: dropping it here
            // closes the microphone at once.
            drop(slot);
            wake();
        });
    }

    /// Closes the microphone now (it is let go before this returns, or by the worker as soon as
    /// it has opened it).
    pub fn stop(&mut self) {
        self.phase = Phase::Off;
        self.meter.reset();
        self.device.clear();
    }

    /// Moves the test along at `now`: the permission's answer, the opened microphone, the
    /// level. `true` when the test's stage changed (the level alone is no news).
    pub fn pump(
        &mut self,
        now: Instant,
        opener: impl FnOnce() -> Opener,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> bool {
        if let Phase::Asking(answer) = &self.phase {
            let given = *answer.locked();
            match given {
                Some(true) => self.open(opener(), wake),
                Some(false) => {
                    self.stop();
                    self.failed = Some(RecordError::PermissionDenied);
                }
                None => return false,
            }
            return true;
        }
        match &mut self.phase {
            Phase::Off | Phase::Asking(_) => false,
            Phase::Opening(slot) => {
                let taken = slot.locked().take();
                let Some(result) = taken else {
                    return false;
                };
                match result {
                    Ok(monitor) => {
                        self.device = monitor.device().name.clone();
                        self.meter.reset();
                        self.phase = Phase::Live {
                            monitor,
                            since: now,
                        };
                    }
                    Err(e) => {
                        self.stop();
                        self.failed = Some(e);
                    }
                }
                true
            }
            Phase::Live { monitor, .. } => {
                if let Some(e) = monitor.error() {
                    self.stop();
                    self.failed = Some(e);
                    return true;
                }
                if monitor.expired(now) {
                    self.stop();
                    return true;
                }
                // The level is handed to the window on every sync; only a change of what the
                // test is doing counts as news.
                let peak = monitor.level().take_peak();
                self.meter.update(peak, now);
                false
            }
        }
    }

    /// The bar, 0 to 1 on the meter's dB scale.
    pub fn bar(&self) -> f32 {
        self.meter.bar()
    }

    /// The held peak mark, 0 to 1.
    pub fn hold(&self) -> f32 {
        self.meter.hold()
    }

    pub fn clipping(&self, now: Instant) -> bool {
        self.is_live() && self.meter.clipping(now)
    }

    /// What to say about the input so far.
    pub fn hint(&self, now: Instant) -> Hint {
        let Phase::Live { monitor, since } = &self.phase else {
            return Hint::None;
        };
        if self.meter.clipping(now) {
            Hint::Clipping
        } else if monitor.level().input_seems_silent() {
            Hint::Silent
        } else if now.saturating_duration_since(*since) >= QUIET_AFTER
            && self.meter.loudest_db() < METER_QUIET_DB
        {
            Hint::Quiet
        } else {
            Hint::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use vuna_record::fake::{FakeBackend, FakeInput};

    fn fake(backend: FakeBackend) -> (Opener, Arc<std::sync::atomic::AtomicUsize>) {
        let open = backend.open_inputs.clone();
        let rec = Arc::new(vuna_record::Recorder::new(backend));
        (Arc::new(move |c| rec.monitor(c)), open)
    }

    fn noop() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    fn pump_until(t: &mut MicTest, opener: &Opener, done: impl Fn(&MicTest) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(t) {
            t.pump(Instant::now(), || opener.clone(), noop());
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_test_shows_the_level_and_lets_the_microphone_go_when_stopped() {
        let (opener, open) = fake(FakeBackend::default());
        let mut t = MicTest::default();
        t.start(
            DeviceChoice::Default,
            MicPermission::Granted,
            opener.clone(),
            noop(),
        );
        assert!(t.is_on());
        assert_eq!(t.stage(), 1);
        pump_until(&mut t, &opener, |t| t.bar() > 0.8);
        assert_eq!(t.stage(), 2);
        assert_eq!(t.device, "Fake Microphone");
        // A 0.5 tone is -6 dB: the upper part of the meter, not clipping.
        assert!((t.bar() - 0.9).abs() < 0.03, "{}", t.bar());
        assert_eq!(t.hint(Instant::now()), Hint::None);
        assert_eq!(open.load(Ordering::SeqCst), 1);
        t.stop();
        assert_eq!(open.load(Ordering::SeqCst), 0, "the microphone was let go");
        assert!(!t.is_on());
    }

    #[test]
    fn a_monitor_that_opens_after_the_test_stopped_is_closed_at_once() {
        let (inner, open) = fake(FakeBackend::default());
        // Counts the worker's opening, so the test waits for it to have happened.
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        let opener: Opener = Arc::new(move |d| {
            let opened = inner(d);
            c.fetch_add(1, Ordering::SeqCst);
            opened
        });
        let mut t = MicTest::default();
        t.start(
            DeviceChoice::Default,
            MicPermission::NotApplicable,
            opener,
            noop(),
        );
        // Stopped before the worker is done (as a take starting would).
        t.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        // The worker opens, finds no one waiting, and closes it again.
        while calls.load(Ordering::SeqCst) == 0 || open.load(Ordering::SeqCst) != 0 {
            assert!(
                Instant::now() < deadline,
                "the late monitor kept the microphone"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!t.is_on());
    }

    #[test]
    fn a_refused_permission_and_a_missing_microphone_are_said() {
        let (opener, _) = fake(FakeBackend::default());
        let mut t = MicTest::default();
        t.start(
            DeviceChoice::Default,
            MicPermission::Denied,
            opener.clone(),
            noop(),
        );
        assert!(!t.is_on());
        assert!(matches!(t.failed, Some(RecordError::PermissionDenied)));
        // Never asked: waits for the answer, then fails or opens.
        t.start(
            DeviceChoice::Default,
            MicPermission::NotDetermined,
            opener.clone(),
            noop(),
        );
        assert!(t.failed.is_none());
        *t.answer().unwrap().locked() = Some(false);
        t.pump(Instant::now(), || opener.clone(), noop());
        assert!(matches!(t.failed, Some(RecordError::PermissionDenied)));
        let (none, _) = fake(FakeBackend {
            devices: Vec::new(),
            ..FakeBackend::default()
        });
        t.start(
            DeviceChoice::Default,
            MicPermission::Granted,
            none.clone(),
            noop(),
        );
        pump_until(&mut t, &none, |t| !t.is_on());
        assert!(matches!(t.failed, Some(RecordError::NoInputDevice)));
    }

    #[test]
    fn a_silent_input_is_said() {
        let (opener, _) = fake(FakeBackend {
            input: FakeInput {
                amplitude: 0.0,
                ..FakeInput::default()
            },
            ..FakeBackend::default()
        });
        let mut t = MicTest::default();
        t.start(
            DeviceChoice::Default,
            MicPermission::Granted,
            opener.clone(),
            noop(),
        );
        pump_until(&mut t, &opener, |t| t.hint(Instant::now()) == Hint::Silent);
        assert_eq!(t.bar(), 0.0);
    }
}
