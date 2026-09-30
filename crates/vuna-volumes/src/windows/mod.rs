//! Windows: drive letters from `GetLogicalDrives`, the bus type of fixed drives so USB hard disks
//! are found, label and capacity from a helper thread that is abandoned when a drive hangs,
//! `WM_DEVICECHANGE` on a hidden window as the wake-up, and eject through Plug and Play.
//!
//! Only drives with a letter are listed; volumes mounted into folders and volumes without a letter
//! are not. A volume that cannot be read (BitLocker locked, no medium) is left out.

mod eject;
mod ffi;
mod notify;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::diff::normalize;
use crate::source::Latch;
use crate::windows_rules::{
    DRIVE_FIXED, DRIVE_REMOVABLE, classify_drive, guid_from_volume_name, unitmask_to_letters,
};
use crate::{EjectError, VolumeId, VolumeInfo, VolumeSource, Waker};

/// How long the label and capacity of a new drive may take before the probe is abandoned.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;

/// The outcome of probing a drive letter, kept until the letter goes away or the volume behind it
/// changes. A drive that is not listed (the system disk) is remembered too, so it is not probed
/// again at every wake-up.
struct Known {
    guid: Option<String>,
    info: Option<VolumeInfo>,
}

/// The Windows [`VolumeSource`].
pub struct WindowsSource {
    latch: Arc<Latch>,
    /// Kept for its `Drop`, which closes the hidden window.
    _notifier: Option<notify::Notifier>,
    known: HashMap<char, Known>,
    /// Letters whose probe was abandoned and may still be running, with its "finished" flag.
    stuck: HashMap<char, Arc<AtomicBool>>,
    letters: HashMap<VolumeId, char>,
}

impl WindowsSource {
    /// The source for the running system.
    pub fn new() -> Self {
        let latch = Arc::new(Latch::default());
        let notifier = notify::Notifier::start(Arc::clone(&latch));
        if notifier.is_none() {
            tracing::debug!("no device notification window; relying on the safety-net poll");
        }
        Self {
            latch,
            _notifier: notifier,
            known: HashMap::new(),
            stuck: HashMap::new(),
            letters: HashMap::new(),
        }
    }

    /// Probes one drive on a helper thread. `Ok` with no info means "not a listed volume"; `Err(())`
    /// means the probe did not finish in time and was abandoned.
    fn probe(&mut self, letter: char) -> Result<Known, ()> {
        if let Some(flag) = self.stuck.get(&letter) {
            if !flag.load(Ordering::SeqCst) {
                return Err(());
            }
            self.stuck.remove(&letter);
        }
        let done = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let flag = Arc::clone(&done);
        let spawned = std::thread::Builder::new()
            .name("vuna-volumes-probe".into())
            .spawn(move || {
                ffi::fail_critical_errors_quietly();
                let _ = tx.send(probe_drive(letter));
                flag.store(true, Ordering::SeqCst);
            });
        if spawned.is_err() {
            return Err(());
        }
        match rx.recv_timeout(PROBE_TIMEOUT) {
            Ok(result) => Ok(result),
            Err(_) => {
                tracing::debug!("probing {letter}: timed out, abandoning the call");
                self.stuck.insert(letter, done);
                Err(())
            }
        }
    }
}

impl Default for WindowsSource {
    fn default() -> Self {
        Self::new()
    }
}

/// Everything asked about a drive that can block. Runs on the probe thread.
fn probe_drive(letter: char) -> Known {
    let guid = ffi::volume_name(letter)
        .as_deref()
        .and_then(guid_from_volume_name);
    Known {
        info: probe_info(letter, guid.as_deref()),
        guid,
    }
}

fn probe_info(letter: char, guid: Option<&str>) -> Option<VolumeInfo> {
    let drive_type = ffi::drive_type(letter);
    let bus = ffi::open_query(&ffi::volume_device_path(letter)).and_then(|h| ffi::bus_type(&h));
    let kind = classify_drive(letter, drive_type, bus)?;
    // Fails for a card reader without a card and for a locked volume; neither is listed.
    let vi = ffi::volume_information(letter)?;
    let capacity = ffi::total_bytes(letter);
    let id = match guid {
        Some(g) => VolumeId::from_guid(g),
        None => VolumeId::from_hash(&ffi::root_path(letter), &vi.label, capacity),
    };
    Some(VolumeInfo {
        id,
        label: vi.label,
        capacity,
        mount_path: ffi::root_path(letter).into(),
        fs: (!vi.fs.is_empty()).then_some(vi.fs),
        kind,
        ejectable: true,
        read_only: vi.flags & FILE_READ_ONLY_VOLUME != 0,
    })
}

impl VolumeSource for WindowsSource {
    fn snapshot(&mut self) -> Vec<VolumeInfo> {
        let mask = ffi::logical_drives();
        let present = unitmask_to_letters(mask);
        self.known.retain(|l, _| present.contains(l));
        self.stuck.retain(|l, _| present.contains(l));
        for letter in present {
            // Network, optical and RAM drives are never listed, so nothing else is asked about them.
            if !matches!(ffi::drive_type(letter), DRIVE_REMOVABLE | DRIVE_FIXED) {
                self.known.remove(&letter);
                continue;
            }
            // A cheap mount manager lookup catches a different volume that took over the letter.
            let current_guid = ffi::volume_name(letter)
                .as_deref()
                .and_then(guid_from_volume_name);
            // Without a GUID (an empty card reader) nothing can be compared, so probe again.
            if current_guid.is_some()
                && self
                    .known
                    .get(&letter)
                    .is_some_and(|k| k.guid == current_guid)
            {
                continue;
            }
            self.known.remove(&letter);
            if let Ok(known) = self.probe(letter) {
                self.known.insert(letter, known);
            }
        }
        self.letters = self
            .known
            .iter()
            .filter_map(|(l, k)| Some((k.info.as_ref()?.id.clone(), *l)))
            .collect();
        normalize(self.known.values().filter_map(|k| k.info.clone()).collect())
    }

    fn wait(&mut self, timeout: Duration) {
        self.latch.wait(timeout);
    }

    fn eject(&self, id: &VolumeId) -> Result<(), EjectError> {
        let letter = *self.letters.get(id).ok_or(EjectError::Gone)?;
        eject::eject_drive(letter)
    }

    fn waker(&self) -> Waker {
        let latch = Arc::clone(&self.latch);
        Waker::new(move || latch.set())
    }

    fn poll_interval(&self) -> Duration {
        Duration::from_secs(10)
    }
}
