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
//! | The meter | [`LevelMeter`], [`MeterDisplay`] |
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
//! the clock (`rt.rs`); a writer thread drains the ring to disk (`writer.rs`). Everything else
//! (WAV, ring, level, resampling, beeps, schedule) is plain logic tested without hardware.
//!
//! Times. Every instant is a `std::time::Instant`. The input's capture time is the callback's
//! `Instant::now()` minus the latency the device reports (callback minus capture timestamp),
//! the output's heard time is `Instant::now()` plus its reported playback latency. Hardware
//! converter delays the driver does not report are not included.

mod backend;
mod countin;
mod error;
pub mod fake;
mod level;
mod monitor;
mod permission;
mod recorder;
mod resample;
mod ring;
mod rt;
mod system;
mod wav;
mod writer;

pub use backend::{
    AudioBackend, DeviceChoice, InputDevice, InputFormat, OpenedInput, RunningStream,
};
pub use countin::{Beep, CountIn, PlaybackCue, Timeline};
pub use error::RecordError;
pub use level::LevelMeter;
pub use monitor::{LevelMonitor, METER_QUIET_DB, MONITOR_TIMEOUT, MeterDisplay};
pub use permission::{MicPermission, microphone_permission, request_microphone_access};
pub use recorder::{Recorder, Take, TakeRequest, TakeState, TakeSummary};
pub use rt::{BeepRenderer, Downmix, InputSink};
pub use system::SystemAudio;

#[cfg(test)]
mod tests;
