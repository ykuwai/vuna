//! The Windows decisions that need no Windows: which drives count as removable, how the
//! drive-letter bitmask reads, and what a Plug and Play eject result means. Compiled on every OS
//! (dead code off Windows outside the tests) so the tests run on Linux.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::{DeviceKind, EjectError};

pub(crate) const DRIVE_REMOVABLE: u32 = 2;
pub(crate) const DRIVE_FIXED: u32 = 3;

pub(crate) const BUS_1394: u32 = 4;
pub(crate) const BUS_USB: u32 = 7;
pub(crate) const BUS_SD: u32 = 12;
pub(crate) const BUS_MMC: u32 = 13;

/// The device kind for a `STORAGE_BUS_TYPE`, for the buses that mean "plugged in from outside".
pub(crate) fn bus_type_kind(bus: u32) -> Option<DeviceKind> {
    match bus {
        BUS_USB => Some(DeviceKind::Usb),
        BUS_SD | BUS_MMC => Some(DeviceKind::SdCard),
        BUS_1394 => Some(DeviceKind::External),
        _ => None,
    }
}

/// Whether a drive is listed, and as what.
///
/// `DRIVE_REMOVABLE` drives are listed (floppy letters A and B excepted); `DRIVE_FIXED` drives
/// only when their bus says USB, SD, MMC or FireWire, because Windows reports USB hard disks and
/// many flash drives as fixed. CD-ROM, network and RAM drives never are. `bus` is `None` when the
/// bus query failed.
pub(crate) fn classify_drive(
    letter: char,
    drive_type: u32,
    bus: Option<u32>,
) -> Option<DeviceKind> {
    let by_bus = bus.and_then(bus_type_kind);
    match drive_type {
        DRIVE_REMOVABLE => by_bus.or_else(|| {
            (!matches!(letter.to_ascii_uppercase(), 'A' | 'B')).then_some(DeviceKind::Other)
        }),
        DRIVE_FIXED => by_bus,
        _ => None,
    }
}

/// The drive letters in a `GetLogicalDrives` bitmask (bit 0 is `A`).
pub(crate) fn unitmask_to_letters(mask: u32) -> Vec<char> {
    (0..26u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| char::from(b'A' + bit))
        .collect()
}

/// Whether a `WM_DEVICECHANGE` `wParam` means the set of volumes may have changed: a device
/// arrived (`DBT_DEVICEARRIVAL`), was removed (`DBT_DEVICEREMOVECOMPLETE`) or the device tree
/// changed (`DBT_DEVNODES_CHANGED`).
pub(crate) fn is_relevant_device_event(wparam: usize) -> bool {
    matches!(wparam, 0x8000 | 0x8004 | 0x0007)
}

/// A UTF-16 buffer up to the first NUL, as text.
pub(crate) fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Text as a NUL-terminated UTF-16 buffer.
pub(crate) fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `{GUID}` from `\\?\Volume{GUID}\`.
pub(crate) fn guid_from_volume_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("\\\\?\\Volume")?;
    let end = rest.find('}')?;
    (rest.starts_with('{') && end > 1).then(|| rest[..=end].to_owned())
}

pub(crate) const CR_SUCCESS: u32 = 0x00;
pub(crate) const CR_INVALID_DEVNODE: u32 = 0x03;
pub(crate) const CR_NO_SUCH_DEVNODE: u32 = 0x0D;
pub(crate) const CR_REMOVE_VETOED: u32 = 0x17;
pub(crate) const CR_ACCESS_DENIED: u32 = 0x33;

const VETO_PENDING_CLOSE: u32 = 2;
const VETO_WINDOWS_APP: u32 = 3;
const VETO_WINDOWS_SERVICE: u32 = 4;
const VETO_OUTSTANDING_OPEN: u32 = 5;
const VETO_INSUFFICIENT_RIGHTS: u32 = 12;
const VETO_ALREADY_REMOVED: u32 = 13;

/// What a `CM_Request_Device_EjectW` result means. `veto_type` is the `PNP_VETO_TYPE` and
/// `veto_name` the name of the program or device that refused. A veto that names its source is an
/// [`EjectError::Other`] whose text carries the name, so the UI can show who holds the drive; one
/// that does not is [`EjectError::Busy`].
pub(crate) fn eject_result(cr: u32, veto_type: u32, veto_name: &str) -> Result<(), EjectError> {
    match cr {
        CR_SUCCESS => Ok(()),
        CR_REMOVE_VETOED => match veto_type {
            VETO_INSUFFICIENT_RIGHTS => Err(EjectError::NotPermitted),
            VETO_ALREADY_REMOVED => Err(EjectError::Gone),
            _ if !veto_name.is_empty() => Err(EjectError::Other(format!("in use by {veto_name}"))),
            VETO_PENDING_CLOSE
            | VETO_WINDOWS_APP
            | VETO_WINDOWS_SERVICE
            | VETO_OUTSTANDING_OPEN => Err(EjectError::Busy),
            _ => Err(EjectError::Busy),
        },
        CR_ACCESS_DENIED => Err(EjectError::NotPermitted),
        CR_NO_SUCH_DEVNODE | CR_INVALID_DEVNODE => Err(EjectError::Gone),
        other => Err(EjectError::Other(format!(
            "Plug and Play refused the eject (error {other:#x})"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_types() {
        assert_eq!(bus_type_kind(7), Some(DeviceKind::Usb));
        assert_eq!(bus_type_kind(12), Some(DeviceKind::SdCard));
        assert_eq!(bus_type_kind(13), Some(DeviceKind::SdCard));
        assert_eq!(bus_type_kind(4), Some(DeviceKind::External));
        // SATA, NVMe, SCSI, RAID, virtual, unknown.
        for b in [0, 1, 3, 8, 11, 14, 17] {
            assert_eq!(bus_type_kind(b), None, "{b}");
        }
    }

    #[test]
    fn drive_classification() {
        // A USB hard disk is DRIVE_FIXED with a USB bus.
        assert_eq!(
            classify_drive('E', DRIVE_FIXED, Some(BUS_USB)),
            Some(DeviceKind::Usb)
        );
        // The system disk.
        assert_eq!(classify_drive('C', DRIVE_FIXED, Some(17)), None);
        assert_eq!(classify_drive('C', DRIVE_FIXED, None), None);
        // A stick or card reader reported as removable.
        assert_eq!(
            classify_drive('F', DRIVE_REMOVABLE, Some(BUS_USB)),
            Some(DeviceKind::Usb)
        );
        assert_eq!(
            classify_drive('F', DRIVE_REMOVABLE, None),
            Some(DeviceKind::Other)
        );
        assert_eq!(
            classify_drive('G', DRIVE_REMOVABLE, Some(BUS_SD)),
            Some(DeviceKind::SdCard)
        );
        // Floppy letters.
        assert_eq!(classify_drive('A', DRIVE_REMOVABLE, None), None);
        assert_eq!(classify_drive('b', DRIVE_REMOVABLE, None), None);
        // Network, CD-ROM, RAM disk, unknown, no root directory.
        for t in [0, 1, 4, 5, 6] {
            assert_eq!(classify_drive('Z', t, Some(BUS_USB)), None, "{t}");
        }
    }

    #[test]
    fn drive_letter_mask() {
        assert!(unitmask_to_letters(0).is_empty());
        assert_eq!(unitmask_to_letters(0b101), vec!['A', 'C']);
        assert_eq!(unitmask_to_letters(1 << 25), vec!['Z']);
        // Bits above Z are ignored.
        assert!(unitmask_to_letters(1 << 26).is_empty());
        assert_eq!(unitmask_to_letters(0b0001_0100), vec!['C', 'E']);
    }

    #[test]
    fn device_change_events() {
        assert!(is_relevant_device_event(0x8000));
        assert!(is_relevant_device_event(0x8004));
        assert!(is_relevant_device_event(0x0007));
        assert!(!is_relevant_device_event(0x8001));
        assert!(!is_relevant_device_event(0));
    }

    #[test]
    fn wide_strings() {
        assert_eq!(
            wide_to_string(&[b'U' as u16, b'S' as u16, b'B' as u16, 0, b'x' as u16]),
            "USB"
        );
        assert_eq!(wide_to_string(&[b'a' as u16, b'b' as u16]), "ab");
        assert_eq!(wide_to_string(&[]), "");
        assert_eq!(to_wide("E:\\"), vec![69, 58, 92, 0]);
        let jp = "\u{30c7}\u{30a3}\u{30b9}\u{30af}";
        assert_eq!(wide_to_string(&to_wide(jp)), jp);
    }

    #[test]
    fn volume_guids() {
        assert_eq!(
            guid_from_volume_name("\\\\?\\Volume{01234567-89ab-cdef-0123-456789abcdef}\\")
                .as_deref(),
            Some("{01234567-89ab-cdef-0123-456789abcdef}")
        );
        assert_eq!(guid_from_volume_name("E:\\"), None);
        assert_eq!(guid_from_volume_name("\\\\?\\Volume{}\\"), None);
        assert_eq!(guid_from_volume_name("\\\\?\\Volume{abc"), None);
    }

    #[test]
    fn eject_results() {
        assert_eq!(eject_result(CR_SUCCESS, 0, ""), Ok(()));
        assert_eq!(
            eject_result(CR_REMOVE_VETOED, VETO_OUTSTANDING_OPEN, ""),
            Err(EjectError::Busy)
        );
        assert_eq!(
            eject_result(CR_REMOVE_VETOED, VETO_OUTSTANDING_OPEN, "vlc.exe"),
            Err(EjectError::Other("in use by vlc.exe".into()))
        );
        assert_eq!(
            eject_result(CR_REMOVE_VETOED, VETO_INSUFFICIENT_RIGHTS, "x"),
            Err(EjectError::NotPermitted)
        );
        assert_eq!(
            eject_result(CR_REMOVE_VETOED, VETO_ALREADY_REMOVED, ""),
            Err(EjectError::Gone)
        );
        assert_eq!(
            eject_result(CR_ACCESS_DENIED, 0, ""),
            Err(EjectError::NotPermitted)
        );
        assert_eq!(
            eject_result(CR_NO_SUCH_DEVNODE, 0, ""),
            Err(EjectError::Gone)
        );
        assert!(matches!(
            eject_result(0x99, 0, ""),
            Err(EjectError::Other(_))
        ));
    }
}
