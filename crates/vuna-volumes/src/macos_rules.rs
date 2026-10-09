//! The macOS decisions that need no macOS: which volumes are shown and how `statfs` fields read.
//! Compiled on every OS (dead code off macOS outside the tests) so the tests run on Linux.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use crate::{DeviceKind, EjectError};

/// `MNT_RDONLY`, `MNT_LOCAL` and `MNT_DONTBROWSE` from `<sys/mount.h>`.
pub(crate) const MNT_RDONLY: u32 = 0x0000_0001;
pub(crate) const MNT_LOCAL: u32 = 0x0000_1000;
pub(crate) const MNT_DONTBROWSE: u32 = 0x0010_0000;

/// Whether a volume with these `NSURL` resource values is shown: local, browsable, and removable,
/// ejectable or not internal. This is what Finder's sidebar and `sysinfo` use.
pub(crate) fn should_display(
    local: bool,
    browsable: bool,
    removable: bool,
    ejectable: bool,
    internal: bool,
) -> bool {
    local && browsable && (removable || ejectable || !internal)
}

/// Whether a DiskArbitration description (`kDADiskDescriptionDeviceProtocolKey` and
/// `kDADiskDescriptionDeviceModelKey`) is that of a disk image (DMG, sparse image, the
/// CoreSimulator and Xcode runtime images) rather than a physical device. The kernel presents them
/// as a removable, ejectable, non-internal device with protocol "Virtual Interface" and model
/// "Disk Image", so the `NSURL` flags alone cannot tell them from a USB stick.
pub(crate) fn is_disk_image(protocol: Option<&str>, model: Option<&str>) -> bool {
    let is = |v: Option<&str>, want: &str| v.is_some_and(|v| v.trim().eq_ignore_ascii_case(want));
    is(protocol, "Virtual Interface") || is(model, "Disk Image")
}

/// Whether the Eject button is offered.
pub(crate) fn can_eject(removable: bool, ejectable: bool) -> bool {
    removable || ejectable
}

/// The device kind. `NSURL` does not say USB or SD, so an external volume is `External`.
pub(crate) fn device_kind(internal: bool) -> DeviceKind {
    if internal {
        DeviceKind::Other
    } else {
        DeviceKind::External
    }
}

/// The cheap first stage on the `statfs` result: only local mounts under `/Volumes` that are not
/// marked `MNT_DONTBROWSE` are worth asking `NSURL` about. Network mounts are dropped here, before
/// any call that could block on them.
pub(crate) fn is_candidate_mount(mount_on: &str, flags: u32) -> bool {
    mount_on.starts_with("/Volumes/") && flags & MNT_LOCAL != 0 && flags & MNT_DONTBROWSE == 0
}

/// A fixed size C string field (`f_mntonname`, `f_fstypename`) as text.
pub(crate) fn c_field_to_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Whether `statfs` marks the mount read only.
pub(crate) fn is_read_only(flags: u32) -> bool {
    flags & MNT_RDONLY != 0
}

/// Maps the `NSError` of `unmountAndEjectDeviceAtURL:error:` to an [`EjectError`]. POSIX `EBUSY`
/// is a busy volume; the Cocoa no-permission errors are refusals; anything else keeps the system's
/// own description, which macOS words for the user and sometimes names the blocking process.
pub(crate) fn eject_error(domain: &str, code: i64, description: &str) -> EjectError {
    const EPERM: i64 = 1;
    const ENOENT: i64 = 2;
    const EACCES: i64 = 13;
    const EBUSY: i64 = 16;
    const COCOA_FILE_NO_SUCH_FILE: i64 = 4;
    const COCOA_FILE_READ_NO_PERMISSION: i64 = 257;
    const COCOA_FILE_WRITE_NO_PERMISSION: i64 = 513;
    match (domain, code) {
        ("NSPOSIXErrorDomain", EBUSY) => EjectError::Busy,
        ("NSPOSIXErrorDomain", EPERM | EACCES) => EjectError::NotPermitted,
        ("NSPOSIXErrorDomain", ENOENT) => EjectError::Gone,
        ("NSCocoaErrorDomain", COCOA_FILE_NO_SUCH_FILE) => EjectError::Gone,
        ("NSCocoaErrorDomain", COCOA_FILE_READ_NO_PERMISSION | COCOA_FILE_WRITE_NO_PERMISSION) => {
            EjectError::NotPermitted
        }
        _ if description.is_empty() => EjectError::Other(format!("{domain} error {code}")),
        _ => EjectError::Other(description.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_rule() {
        // (local, browsable, removable, ejectable, internal)
        assert!(should_display(true, true, true, true, false), "usb stick");
        assert!(
            should_display(true, true, false, false, false),
            "external non-removable disk"
        );
        assert!(
            should_display(true, true, false, true, true),
            "ejectable disk image"
        );
        assert!(
            !should_display(true, true, false, false, true),
            "the boot volume"
        );
        assert!(
            !should_display(false, true, true, true, false),
            "network share"
        );
        assert!(
            !should_display(true, false, true, true, false),
            "hidden volume such as Recovery"
        );
    }

    #[test]
    fn disk_image_rule() {
        // DMG as macOS reports it: removable and ejectable, not internal, so the flags pass.
        assert!(should_display(true, true, true, true, false));
        assert!(is_disk_image(Some("Virtual Interface"), Some("Disk Image")));
        assert!(is_disk_image(Some("Virtual Interface"), None));
        assert!(is_disk_image(None, Some("Disk Image")));
        // Physical USB SSD, SD card reader, Thunderbolt drive, internal SSD.
        assert!(!is_disk_image(Some("USB"), Some("Portable SSD T7")));
        assert!(!is_disk_image(Some("USB"), Some("Storage Device")));
        assert!(!is_disk_image(
            Some("Secure Digital"),
            Some("SD Card Reader")
        ));
        assert!(!is_disk_image(Some("PCI-Express"), Some("Thunderbolt SSD")));
        assert!(!is_disk_image(
            Some("Apple Fabric"),
            Some("APPLE SSD AP0512Z")
        ));
        // Unknown description: keep the volume rather than hide a real drive.
        assert!(!is_disk_image(None, None));
    }

    #[test]
    fn eject_offer() {
        assert!(can_eject(true, false));
        assert!(can_eject(false, true));
        assert!(!can_eject(false, false));
    }

    #[test]
    fn candidate_mounts() {
        assert!(is_candidate_mount("/Volumes/USB", MNT_LOCAL));
        assert!(!is_candidate_mount("/Volumes/USB", 0), "network mount");
        assert!(!is_candidate_mount(
            "/Volumes/USB",
            MNT_LOCAL | MNT_DONTBROWSE
        ));
        assert!(!is_candidate_mount("/System/Volumes/Data", MNT_LOCAL));
        assert!(!is_candidate_mount("/", MNT_LOCAL));
        assert!(!is_candidate_mount("/Volumes", MNT_LOCAL));
    }

    #[test]
    fn eject_errors() {
        assert_eq!(eject_error("NSPOSIXErrorDomain", 16, "x"), EjectError::Busy);
        assert_eq!(
            eject_error("NSPOSIXErrorDomain", 1, "x"),
            EjectError::NotPermitted
        );
        assert_eq!(eject_error("NSPOSIXErrorDomain", 2, "x"), EjectError::Gone);
        assert_eq!(eject_error("NSCocoaErrorDomain", 4, "x"), EjectError::Gone);
        assert_eq!(
            eject_error("NSCocoaErrorDomain", 513, "x"),
            EjectError::NotPermitted
        );
        assert_eq!(
            eject_error(
                "NSCocoaErrorDomain",
                9999,
                "The volume is in use by Preview."
            ),
            EjectError::Other("The volume is in use by Preview.".into())
        );
        assert_eq!(
            eject_error("D", 5, ""),
            EjectError::Other("D error 5".into())
        );
    }

    #[test]
    fn statfs_strings_and_flags() {
        let mut field = [0u8; 16];
        field[..8].copy_from_slice(b"/Volumes");
        assert_eq!(c_field_to_string(&field), "/Volumes");
        assert_eq!(c_field_to_string(b"abc"), "abc");
        assert_eq!(c_field_to_string(b""), "");
        assert!(is_read_only(MNT_RDONLY | MNT_LOCAL));
        assert!(!is_read_only(MNT_LOCAL));
        assert_eq!(device_kind(false), DeviceKind::External);
        assert_eq!(device_kind(true), DeviceKind::Other);
    }
}
