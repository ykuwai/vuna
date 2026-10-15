//! macOS: `getfsstat(MNT_NOWAIT)` lists the mounts without blocking on a stalled one, `NSURL`
//! resource values describe the local volumes under `/Volumes`, DiskArbitration callbacks are the
//! wake-up, and `NSWorkspace` unmounts and ejects.
//!
//! Reading a volume's name, capacity and flags does not need the user's consent (privacy prompt);
//! that prompt belongs to reading the volume's contents, which this crate never does. The very
//! first read of a volume's contents by the app is what triggers it (see
//! `NSRemovableVolumesUsageDescription`).

mod disk_arbitration;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{ClassType, msg_send};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{
    NSArray, NSDictionary, NSNumber, NSString, NSURL, NSURLVolumeIsBrowsableKey,
    NSURLVolumeIsEjectableKey, NSURLVolumeIsInternalKey, NSURLVolumeIsLocalKey,
    NSURLVolumeIsReadOnlyKey, NSURLVolumeIsRemovableKey, NSURLVolumeLocalizedNameKey,
    NSURLVolumeTotalCapacityKey, NSURLVolumeUUIDStringKey,
};

use crate::diff::normalize;
use crate::macos_rules::{
    c_field_to_string, can_eject, device_kind, eject_error, is_candidate_mount, is_disk_image,
    is_read_only, should_display,
};
use crate::source::Latch;
use crate::{EjectError, VolumeId, VolumeInfo, VolumeSource, Waker};

/// The macOS [`VolumeSource`].
pub struct MacSource {
    latch: Arc<Latch>,
    /// Kept for its `Drop`, which stops the callbacks.
    _watcher: Option<disk_arbitration::Watcher>,
    /// What `NSURL` said about each mount point, so a mount is asked about only once. `None`
    /// records a mount that is not shown.
    known: HashMap<String, (u32, Option<VolumeInfo>)>,
    mounts: HashMap<VolumeId, PathBuf>,
}

impl MacSource {
    /// The source for the running system.
    pub fn new() -> Self {
        let latch = Arc::new(Latch::default());
        let watcher = disk_arbitration::Watcher::start(Arc::clone(&latch));
        if watcher.is_none() {
            tracing::debug!("no DiskArbitration session; relying on the safety-net poll");
        }
        Self {
            latch,
            _watcher: watcher,
            known: HashMap::new(),
            mounts: HashMap::new(),
        }
    }
}

impl Default for MacSource {
    fn default() -> Self {
        Self::new()
    }
}

/// The mounts as `(mount_on, flags)`, from `getfsstat` with `MNT_NOWAIT`, which returns the
/// kernel's cached data and never waits for a mount that does not answer.
fn mounts() -> Vec<(String, u32)> {
    // SAFETY: a null buffer with size 0 only asks for the number of mounts.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    let Ok(capacity) = usize::try_from(count) else {
        return Vec::new();
    };
    if capacity == 0 {
        return Vec::new();
    }
    // Room for a mount that appeared between the two calls.
    let capacity = capacity + 8;
    // SAFETY: an all-zero statfs is a valid value; getfsstat overwrites the entries it reports.
    let mut buf: Vec<libc::statfs> = vec![unsafe { std::mem::zeroed() }; capacity];
    let bytes = (capacity * std::mem::size_of::<libc::statfs>()) as libc::c_int;
    // SAFETY: `buf` holds `capacity` statfs entries and `bytes` is exactly their size.
    let n = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    let n = usize::try_from(n).unwrap_or(0).min(capacity);
    buf[..n]
        .iter()
        .map(|s| {
            // SAFETY: `c_char` and `u8` have the same size; the array is the fixed field of a
            // live statfs.
            let raw = unsafe {
                std::slice::from_raw_parts(s.f_mntonname.as_ptr().cast::<u8>(), s.f_mntonname.len())
            };
            (c_field_to_string(raw), s.f_flags)
        })
        .collect()
}

/// The `NSURL` resource keys this source reads. They are constant strings of Foundation.
struct Keys {
    name: &'static NSString,
    capacity: &'static NSString,
    removable: &'static NSString,
    ejectable: &'static NSString,
    internal: &'static NSString,
    local: &'static NSString,
    browsable: &'static NSString,
    read_only: &'static NSString,
    uuid: &'static NSString,
}

impl Keys {
    fn load() -> Self {
        // SAFETY: these are immutable extern statics that Foundation initialises at load time.
        unsafe {
            Self {
                name: NSURLVolumeLocalizedNameKey,
                capacity: NSURLVolumeTotalCapacityKey,
                removable: NSURLVolumeIsRemovableKey,
                ejectable: NSURLVolumeIsEjectableKey,
                internal: NSURLVolumeIsInternalKey,
                local: NSURLVolumeIsLocalKey,
                browsable: NSURLVolumeIsBrowsableKey,
                read_only: NSURLVolumeIsReadOnlyKey,
                uuid: NSURLVolumeUUIDStringKey,
            }
        }
    }

    fn all(&self) -> [&'static NSString; 9] {
        [
            self.name,
            self.capacity,
            self.removable,
            self.ejectable,
            self.internal,
            self.local,
            self.browsable,
            self.read_only,
            self.uuid,
        ]
    }
}

fn retained_key(key: &'static NSString) -> Retained<NSString> {
    // SAFETY: the reference is valid for 'static, so retaining it is sound.
    unsafe { Retained::retain(std::ptr::from_ref(key).cast_mut()) }.expect("non-null constant")
}

type Values = Retained<NSDictionary<NSString, AnyObject>>;

/// The value for `key` as `T`, when it is one (`NSNumber` for flags and sizes, `NSString` for text).
fn value_as<T: ClassType>(values: &Values, key: &NSString) -> Option<Retained<T>> {
    let obj = values.get_retained(key)?;
    // SAFETY: `isKindOfClass:` is understood by every NSObject and takes a class.
    let is_t: bool = unsafe { msg_send![&*obj, isKindOfClass: T::class()] };
    // SAFETY: the class check above proves the object is an instance of `T`.
    is_t.then(|| unsafe { Retained::cast::<T>(obj) })
}

fn number(values: &Values, key: &NSString) -> Option<Retained<NSNumber>> {
    value_as::<NSNumber>(values, key)
}

fn flag(values: &Values, key: &NSString) -> Option<bool> {
    number(values, key).map(|n| n.as_bool())
}

fn string(values: &Values, key: &NSString) -> Option<String> {
    value_as::<NSString>(values, key).map(|s| s.to_string())
}

/// Asks `NSURL` about one mount point. `None` when the volume is not shown or cannot be read.
fn describe(path: &str) -> Option<VolumeInfo> {
    autoreleasepool(|_| {
        let keys = Keys::load();
        // SAFETY: plain Foundation calls with valid objects; the array holds resource keys.
        let values = unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let array = NSArray::from_vec(keys.all().iter().map(|k| retained_key(k)).collect());
            url.resourceValuesForKeys_error(&array).ok()?
        };

        let removable = flag(&values, keys.removable).unwrap_or(false);
        let ejectable = flag(&values, keys.ejectable).unwrap_or(false);
        let internal = flag(&values, keys.internal).unwrap_or(true);
        let local = flag(&values, keys.local).unwrap_or(false);
        let browsable = flag(&values, keys.browsable).unwrap_or(false);
        if !should_display(local, browsable, removable, ejectable, internal) {
            return None;
        }
        // Disk images look like removable external drives to NSURL; DiskArbitration knows better.
        if let Some(desc) = disk_arbitration::description(path) {
            let protocol = string(&desc, &NSString::from_str("DADeviceProtocol"));
            let model = string(&desc, &NSString::from_str("DADeviceModel"));
            if is_disk_image(protocol.as_deref(), model.as_deref()) {
                return None;
            }
        }
        let label = string(&values, keys.name).unwrap_or_default();
        let capacity = number(&values, keys.capacity).and_then(|n| u64::try_from(n.as_i64()).ok());
        let id = match string(&values, keys.uuid) {
            Some(u) if !u.is_empty() => VolumeId::from_uuid(&u),
            _ => VolumeId::from_hash(path, &label, capacity),
        };
        Some(VolumeInfo {
            id,
            label,
            capacity,
            mount_path: PathBuf::from(path),
            fs: None,
            kind: device_kind(internal),
            ejectable: can_eject(removable, ejectable),
            read_only: flag(&values, keys.read_only).unwrap_or(false),
        })
    })
}

impl VolumeSource for MacSource {
    fn snapshot(&mut self) -> Vec<VolumeInfo> {
        let current: Vec<(String, u32)> = mounts()
            .into_iter()
            .filter(|(p, f)| is_candidate_mount(p, *f))
            .collect();
        self.known
            .retain(|path, _| current.iter().any(|(p, _)| p == path));
        for (path, flags) in current {
            if self.known.get(&path).is_some_and(|(f, _)| *f == flags) {
                continue;
            }
            let mut info = describe(&path);
            if let Some(i) = info.as_mut() {
                i.read_only |= is_read_only(flags);
            }
            self.known.insert(path, (flags, info));
        }
        let infos: Vec<VolumeInfo> = self.known.values().filter_map(|(_, i)| i.clone()).collect();
        let infos = normalize(infos);
        self.mounts = infos
            .iter()
            .map(|v| (v.id.clone(), v.mount_path.clone()))
            .collect();
        infos
    }

    fn wait(&mut self, timeout: Duration) {
        self.latch.wait(timeout);
    }

    fn eject(&self, id: &VolumeId) -> Result<(), EjectError> {
        let path = self.mounts.get(id).ok_or(EjectError::Gone)?;
        let path = path.to_string_lossy().into_owned();
        autoreleasepool(|_| {
            // SAFETY: `fileURLWithPath` is given a valid string; `sharedWorkspace` and
            // `unmountAndEjectDeviceAtURL:error:` are plain AppKit calls, and the latter blocks
            // until the OS answers, which is why the monitor runs eject on its own thread.
            let result = unsafe {
                let url = NSURL::fileURLWithPath(&NSString::from_str(&path));
                NSWorkspace::sharedWorkspace().unmountAndEjectDeviceAtURL_error(&url)
            };
            result.map_err(|e| {
                let domain = e.domain().to_string();
                eject_error(
                    &domain,
                    e.code() as i64,
                    &e.localizedDescription().to_string(),
                )
            })
        })
    }

    fn waker(&self) -> Waker {
        let latch = Arc::clone(&self.latch);
        Waker::new(move || latch.set())
    }

    fn poll_interval(&self) -> Duration {
        Duration::from_secs(5)
    }
}
