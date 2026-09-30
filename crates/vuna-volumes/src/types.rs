//! The plain data types of the crate.

use std::fmt;
use std::path::PathBuf;

/// A stable, opaque identity for a volume.
///
/// It is the filesystem UUID on Linux (`uuid:...`), the volume GUID on Windows (`guid:...`) and the
/// volume UUID on macOS (`uuid:...`). When the OS reports none, it is a stable hash of the device,
/// label and capacity (`hash:...`). The identity survives replugging the drive at another mount
/// point. Treat the text as opaque; only compare it and store it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VolumeId(String);

impl VolumeId {
    /// Wraps an already formed identity string.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// An identity from a filesystem or volume UUID. The case is folded so `ab12-CD34` and
    /// `AB12-CD34` are the same volume.
    pub fn from_uuid(uuid: &str) -> Self {
        Self(format!("uuid:{}", uuid.trim().to_ascii_uppercase()))
    }

    /// An identity from a Windows volume GUID such as `{01234567-89ab-cdef-0123-456789abcdef}`.
    pub fn from_guid(guid: &str) -> Self {
        Self(format!("guid:{}", guid.trim().to_ascii_lowercase()))
    }

    /// The fallback identity for a volume the OS gave no UUID: a stable hash of the device name,
    /// label and capacity. The hash is FNV-1a on purpose, so it never changes with the Rust
    /// version.
    pub fn from_hash(device: &str, label: &str, capacity: Option<u64>) -> Self {
        let mut h = crate::diff::Fnv1a::new();
        h.write(device.as_bytes());
        h.write(&[0]);
        h.write(label.as_bytes());
        h.write(&[0]);
        h.write(&capacity.unwrap_or(0).to_le_bytes());
        Self(format!("hash:{:016x}", h.finish()))
    }

    /// The identity as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VolumeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What kind of removable device a volume lives on. It only picks an icon; it never decides
/// whether the volume is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// A USB stick or a USB disk.
    Usb,
    /// An SD or MMC card.
    SdCard,
    /// Another external or removable drive (FireWire, a removable bus, an external disk on macOS).
    External,
    /// Removable, but none of the above.
    Other,
}

/// One mounted removable volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeInfo {
    /// The stable identity.
    pub id: VolumeId,
    /// The volume label. Empty when the volume has none; the UI supplies the text for that case.
    pub label: String,
    /// The size of the volume in bytes, when the OS tells without touching the volume.
    pub capacity: Option<u64>,
    /// Where the volume is mounted, for example `/run/media/alice/USB`, `E:\` or `/Volumes/USB`.
    pub mount_path: PathBuf,
    /// The filesystem name as the OS reports it (`exfat`, `NTFS`, `apfs`), when known.
    pub fs: Option<String>,
    /// The device kind.
    pub kind: DeviceKind,
    /// Whether the OS can eject this volume through [`VolumeSource::eject`](crate::VolumeSource::eject).
    pub ejectable: bool,
    /// Whether the volume is mounted read only (or the medium is write protected).
    pub read_only: bool,
}

/// A change to the set of volumes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeEvent {
    /// A volume appeared. The very first batch after starting a [`Monitor`](crate::Monitor)
    /// contains an `Added` for every volume that was already present.
    Added(VolumeInfo),
    /// A volume with the same identity now has different details (label, mount point, read only).
    Changed(VolumeInfo),
    /// A volume is gone.
    Removed(VolumeId),
}

/// Why an eject did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EjectError {
    /// Something still uses the volume (an open file, a process working directory).
    Busy,
    /// The OS refused: the user is not allowed to eject this volume.
    NotPermitted,
    /// The volume is already gone or unknown.
    Gone,
    /// This system has no way to eject (for example UDisks2 is not running). The text says why.
    Unsupported(String),
    /// Anything else. The text is the OS's own message, which can name the blocking program.
    Other(String),
}

impl fmt::Display for EjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("the volume is still in use"),
            Self::NotPermitted => f.write_str("not permitted to eject this volume"),
            Self::Gone => f.write_str("the volume is already gone"),
            Self::Unsupported(why) => write!(f, "eject is not supported here: {why}"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for EjectError {}
