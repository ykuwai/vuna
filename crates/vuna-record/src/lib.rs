//! Recording a voice from the microphone to re-record part of a video (phase 2 of the video
//! editor, research in `docs/research/video-edit-2026-10.md`): a count-in of beeps, then mono
//! 48 kHz 16-bit WAV until stopped, with a live level and the timing the app needs to start the
//! video's pre-roll on cue and to place the take on the media timeline.
//!
//! | Need | Item |
//! |---|---|
//! | Microphones, the default one, a saved choice | [`Recorder::input_devices`], [`DeviceChoice`] |
//! | The macOS permission | [`microphone_permission`], [`request_microphone_access`] |
//! | Starting and stopping a take | [`Recorder::start`], [`TakeRequest`], [`Take`], [`TakeSummary`] |
//! | Count-in beeps and their times | [`CountIn`], [`Beep`], [`Timeline`] |
//! | When to start the video, where the take lands | [`Timeline::cue`], [`PlaybackCue`] |
//! | The meter | [`LevelMeter`], [`dbfs`], [`MeterDisplay`] |
//! | Checking the input before a take (level only, nothing recorded or played) | [`Recorder::monitor`], [`LevelMonitor`] |
//! | Tests without hardware | [`fake::FakeBackend`] |
//!
//! How a take goes, in the app:
//!
//! 0. Before the first take, if [`microphone_permission`] is
//!    [`MicPermission::NotDetermined`], call [`request_microphone_access`] and wait for the
//!    answer; otherwise the first take records silence while the system prompt is on screen.
//! 1. `let take = recorder.start(TakeRequest { count_in: CountIn::default()
//!    .lead_for_pre_roll(pre_roll, min_lead), .. })?` returns before the first beep, with the
//!    microphone already open and the count-in's [`Timeline`] known.
//! 2. `let cue = take.timeline().cue(range_start, pre_roll)`: seek the video to
//!    `cue.media_pos` and start it at `cue.at` (minus the player's own output latency), so it
//!    reaches `range_start` as the take starts. The video's sound plays as usual; the
//!    microphone is not monitored.
//! 3. Read `take.level().take_peak()` for the meter, `take.state()` for the status.
//! 4. `let summary = take.stop()?`: the file is published at the requested path. Its first
//!    sample belongs at media time `cue.media_time_at(summary.start)`.
//!
//! Real time. The device callbacks only downmix into a lock-free ring, update atomics and read
//! the clock ([`rt`]); a writer thread drains the ring to disk ([`writer`]). Everything else
//! (WAV, ring, level, resampling, beeps, schedule) is plain logic tested without hardware.
//!
//! Times. Every instant is a `std::time::Instant`. The input's capture time is the callback's
//! `Instant::now()` minus the latency the device reports (callback minus capture timestamp),
//! the output's heard time is `Instant::now()` plus its reported playback latency. Hardware
//! converter delays the driver does not report are not included.

pub mod backend;
pub mod countin;
mod error;
pub mod fake;
pub mod level;
mod monitor;
mod permission;
mod recorder;
pub mod resample;
pub mod ring;
pub mod rt;
mod system;
pub mod wav;
pub mod writer;

pub use backend::{AudioBackend, DeviceChoice, InputDevice, InputFormat, RunningStream};
pub use countin::{Beep, CountIn, PlaybackCue, Timeline};
pub use error::{RecordError, permission_hint};
pub use level::{LevelMeter, dbfs};
pub use monitor::{
    LevelMonitor, METER_CLIP_DB, METER_FLOOR_DB, METER_HOT_DB, METER_QUIET_DB, MONITOR_TIMEOUT,
    MeterDisplay, PEAK_HOLD, meter_position, meter_position_of_db,
};
pub use permission::{MicPermission, microphone_permission, request_microphone_access};
pub use recorder::{
    FIRST_FRAMES, Recorder, STALL, Take, TakeRequest, TakeState, TakeSummary, recover,
};
pub use rt::{Downmix, OutputClock};
pub use system::SystemAudio;
pub use writer::FILE_RATE;

#[cfg(test)]
mod tests;
