//! Removable volumes for vuna: which USB sticks, SD cards and external drives are connected right
//! now, live plug and unplug events, and asking the OS to eject.
//!
//! The crate is pure Rust with no C build scripts, no Slint and no mpv, so the Windows and macOS
//! code can be type checked from Linux (`cargo check --target x86_64-pc-windows-gnu`, `--target
//! aarch64-apple-darwin`). Everything that decides something (parsing, classification, diffing,
//! debouncing, path matching) is a plain function with unit tests that run anywhere.
//!
//! # Use
//!
//! [`Monitor::start`] takes a [`VolumeSource`] (normally [`platform_source`]) and a callback. The
//! callback receives batches of [`VolumeEvent`]s on the monitor's worker thread. [`Monitor::volumes`],
//! [`Monitor::volume_of`] and [`Monitor::is_removable_path`] read the latest list without blocking,
//! and [`Monitor::eject`] asks the OS to unmount and eject on a separate thread. Nothing here ever
//! reads the contents of a volume.
//!
//! # How the monitor learns about changes
//!
//! Events are the primary mechanism on every OS and the worker sleeps in the OS until one arrives.
//! Polling is only a slow safety net for a lost notification; it stretches from the source's base
//! interval up to 60 s while nothing changes and starts over on any change. A burst of events is
//! debounced (300 ms of quiet, at most 1 s) into one report.
//!
//! | OS | Primary wake | Safety net | Idle cost |
//! |---|---|---|---|
//! | Linux | `poll(POLLPRI)` on `/proc/self/mounts` plus a kernel uevent socket for block devices | 30 s | one thread blocked in `poll` |
//! | Windows | `WM_DEVICECHANGE` on a hidden top-level window (`DBT_DEVICEARRIVAL`, `DBT_DEVICEREMOVECOMPLETE`, `DBT_DEVNODES_CHANGED`) | 10 s | one thread blocked in `GetMessageW`, one blocked in a condition variable |
//! | macOS | DiskArbitration appeared, disappeared and description-changed callbacks on a private dispatch queue | 5 s | a dispatch queue, one thread blocked in a condition variable |
//! | other | none | 60 s | none |
//!
//! Where the event source cannot be set up (a sandbox without `/proc`, no netlink), the source
//! falls back to the safety net alone and logs it.
//!
//! # Known limits
//!
//! Only mounted volumes are listed. Linux volumes that are plugged in but not mounted, and
//! Windows volumes without a drive letter, do not appear. Thunderbolt and NVMe enclosures look
//! internal to the OS interfaces used here and are not listed. On Linux the UDisks2 hints
//! `HintIgnore` and `HintSystem` cannot be read from sysfs, so a volume the desktop hides may
//! still be listed.

mod diff;
mod fake;
mod monitor;
mod paths;
mod source;
mod types;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod macos_rules;
#[cfg(windows)]
mod windows;
#[cfg(any(windows, test))]
mod windows_rules;

pub use diff::{diff, normalize};
pub use fake::FakeSource;
pub use monitor::Monitor;
pub use paths::{Comparer, PathRules, PathStyle, case_insensitive, exact, find_volume};
pub use source::{NoSource, VolumeSource, Waker, platform_source};
pub use types::{DeviceKind, EjectError, VolumeEvent, VolumeId, VolumeInfo};
