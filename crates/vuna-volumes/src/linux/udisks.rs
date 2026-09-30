//! Ejecting through UDisks2 on the system bus.
//!
//! The plan (which filesystems to unmount, which LUKS containers to lock, whether to eject or
//! power off) is a pure function of a small model of UDisks2's objects, so it is tested with
//! fixtures. Only [`eject`] talks to D-Bus. Nothing is ever forced.

use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::EjectError;

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const IF_BLOCK: &str = "org.freedesktop.UDisks2.Block";
const IF_FS: &str = "org.freedesktop.UDisks2.Filesystem";
const IF_DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const IF_ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";

type Props = HashMap<String, OwnedValue>;
type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// A block device object, reduced to what the plan needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UBlock {
    pub path: String,
    /// `dev_t` of the node (`Block.DeviceNumber`).
    pub dev: u64,
    /// The `Drive` object this block belongs to, if any (loop devices have none).
    pub drive: Option<String>,
    /// For the cleartext device of an unlocked LUKS container, the container's block object.
    pub crypto_backing: Option<String>,
    /// It has a `Filesystem` interface with at least one mount point.
    pub mounted: bool,
}

/// A drive object.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UDrive {
    pub path: String,
    pub ejectable: bool,
    pub can_power_off: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Model {
    pub blocks: Vec<UBlock>,
    pub drives: Vec<UDrive>,
}

/// One D-Bus call of an eject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// `Filesystem.Unmount` on a block object.
    Unmount(String),
    /// `Encrypted.Lock` on the container's block object.
    Lock(String),
    /// `Drive.Eject`.
    Eject(String),
    /// `Drive.PowerOff`.
    PowerOff(String),
}

/// `dev_t` from major and minor as glibc's `makedev` does, which is what `Block.DeviceNumber` holds.
pub(crate) fn makedev(major: u32, minor: u32) -> u64 {
    let (major, minor) = (u64::from(major), u64::from(minor));
    ((major & 0xfff) << 8) | (minor & 0xff) | ((minor & !0xff) << 12) | ((major & !0xfff) << 32)
}

/// What to do to eject the volume on device number `dev`: unmount every filesystem on the same
/// drive (and on the cleartext devices of its LUKS containers), lock those containers, then eject
/// and power off the drive. For a device with no drive (a loop device) only the unmount is planned.
pub(crate) fn plan_eject(model: &Model, dev: u64) -> Result<Vec<Step>, EjectError> {
    let target = model
        .blocks
        .iter()
        .find(|b| b.dev == dev)
        .ok_or(EjectError::Gone)?;
    // An unlocked LUKS volume is a cleartext dm device; its drive is the container's.
    let anchor = target
        .crypto_backing
        .as_ref()
        .and_then(|p| model.blocks.iter().find(|b| &b.path == p))
        .unwrap_or(target);

    let Some(drive_path) = anchor.drive.as_ref() else {
        return Ok(if target.mounted {
            vec![Step::Unmount(target.path.clone())]
        } else {
            Vec::new()
        });
    };
    let on_drive: Vec<&UBlock> = model
        .blocks
        .iter()
        .filter(|b| b.drive.as_ref() == Some(drive_path))
        .collect();
    let cleartext: Vec<&UBlock> = model
        .blocks
        .iter()
        .filter(|b| {
            b.crypto_backing
                .as_ref()
                .is_some_and(|p| on_drive.iter().any(|d| &d.path == p))
        })
        .collect();

    let mut unmounts: Vec<String> = on_drive
        .iter()
        .chain(&cleartext)
        .filter(|b| b.mounted)
        .map(|b| b.path.clone())
        .collect();
    unmounts.sort();
    unmounts.dedup();
    let mut locks: Vec<String> = cleartext
        .iter()
        .filter_map(|b| b.crypto_backing.clone())
        .collect();
    locks.sort();
    locks.dedup();

    let mut steps: Vec<Step> = unmounts.into_iter().map(Step::Unmount).collect();
    steps.extend(locks.into_iter().map(Step::Lock));
    if let Some(drive) = model.drives.iter().find(|d| &d.path == drive_path) {
        if drive.ejectable {
            steps.push(Step::Eject(drive.path.clone()));
        }
        if drive.can_power_off {
            steps.push(Step::PowerOff(drive.path.clone()));
        }
    }
    Ok(steps)
}

/// The outcome of mapping a D-Bus error.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Mapped {
    /// The step's goal already holds (not mounted, not locked): carry on.
    Skip,
    Fail(EjectError),
}

/// Maps a D-Bus error name and message to an [`EjectError`].
pub(crate) fn map_dbus_error(name: &str, message: &str) -> Mapped {
    let short = name.rsplit('.').next().unwrap_or(name);
    let lower = message.to_lowercase();
    match short {
        "DeviceBusy" => Mapped::Fail(EjectError::Busy),
        "NotMounted" | "NotLocked" => Mapped::Skip,
        s if s.starts_with("NotAuthorized") => Mapped::Fail(EjectError::NotPermitted),
        "UnknownObject" | "UnknownInterface" => Mapped::Fail(EjectError::Gone),
        "ServiceUnknown" | "NameHasNoOwner" => {
            Mapped::Fail(EjectError::Unsupported("UDisks2 is not running".into()))
        }
        _ if lower.contains("target is busy") || lower.contains("device is busy") => {
            Mapped::Fail(EjectError::Busy)
        }
        _ if lower.contains("not mounted") => Mapped::Skip,
        _ => Mapped::Fail(EjectError::Other(if message.is_empty() {
            name.to_owned()
        } else {
            message.to_owned()
        })),
    }
}

fn map_error(e: &zbus::Error) -> Mapped {
    use zbus::fdo::Error as Fdo;
    match e {
        zbus::Error::MethodError(name, desc, _) => {
            map_dbus_error(name.as_str(), desc.as_deref().unwrap_or(""))
        }
        zbus::Error::FDO(f) => match &**f {
            Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_) => {
                Mapped::Fail(EjectError::Unsupported("UDisks2 is not running".into()))
            }
            Fdo::UnknownObject(_) | Fdo::UnknownInterface(_) => Mapped::Fail(EjectError::Gone),
            Fdo::AccessDenied(_) | Fdo::AuthFailed(_) => Mapped::Fail(EjectError::NotPermitted),
            other => Mapped::Fail(EjectError::Other(other.to_string())),
        },
        other => Mapped::Fail(EjectError::Other(other.to_string())),
    }
}

fn as_bool(v: Option<&OwnedValue>) -> bool {
    matches!(v.map(|v| &**v), Some(Value::Bool(true)))
}

fn as_path(v: Option<&OwnedValue>) -> Option<String> {
    match v.map(|v| &**v) {
        Some(Value::ObjectPath(p)) if p.as_str() != "/" => Some(p.as_str().to_owned()),
        _ => None,
    }
}

/// Builds the model from `GetManagedObjects`.
fn model_from(objects: &Objects) -> Model {
    let mut model = Model::default();
    for (path, ifaces) in objects {
        let path = path.as_str().to_owned();
        if let Some(block) = ifaces.get(IF_BLOCK) {
            let dev = match block.get("DeviceNumber").map(|v| &**v) {
                Some(Value::U64(n)) => *n,
                _ => 0,
            };
            let mounted = ifaces.get(IF_FS).is_some_and(|fs| {
                matches!(fs.get("MountPoints").map(|v| &**v), Some(Value::Array(a)) if !a.is_empty())
            });
            model.blocks.push(UBlock {
                path: path.clone(),
                dev,
                drive: as_path(block.get("Drive")),
                crypto_backing: as_path(block.get("CryptoBackingDevice")),
                mounted,
            });
        }
        if let Some(drive) = ifaces.get(IF_DRIVE) {
            model.drives.push(UDrive {
                path,
                ejectable: as_bool(drive.get("Ejectable")),
                can_power_off: as_bool(drive.get("CanPowerOff")),
            });
        }
    }
    model.blocks.sort_by(|a, b| a.path.cmp(&b.path));
    model.drives.sort_by(|a, b| a.path.cmp(&b.path));
    model
}

fn call(conn: &Connection, path: &str, iface: &str, method: &str) -> Result<(), zbus::Error> {
    let proxy = Proxy::new(conn, SERVICE, path.to_owned(), iface.to_owned())?;
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    proxy.call::<_, _, ()>(method, &(options,))
}

/// Ejects the volume on device `major:minor` through UDisks2. Blocks for as long as the daemon
/// takes; the monitor runs it on its own thread with a timeout.
pub(crate) fn eject(major: u32, minor: u32) -> Result<(), EjectError> {
    let conn = Connection::system()
        .map_err(|e| EjectError::Unsupported(format!("no system D-Bus: {e}")))?;
    let manager = Proxy::new(&conn, SERVICE, ROOT, "org.freedesktop.DBus.ObjectManager")
        .map_err(|e| unwrap_fail(map_error(&e)))?;
    let objects: Objects = manager
        .call("GetManagedObjects", &())
        .map_err(|e| unwrap_fail(map_error(&e)))?;
    let steps = plan_eject(&model_from(&objects), makedev(major, minor))?;

    let mut ejected = false;
    for step in steps {
        let (path, iface, method) = match &step {
            Step::Unmount(p) => (p, IF_FS, "Unmount"),
            Step::Lock(p) => (p, IF_ENCRYPTED, "Lock"),
            Step::Eject(p) => (p, IF_DRIVE, "Eject"),
            Step::PowerOff(p) => (p, IF_DRIVE, "PowerOff"),
        };
        match call(&conn, path, iface, method) {
            Ok(()) => ejected |= matches!(step, Step::Eject(_)),
            Err(e) => match map_error(&e) {
                Mapped::Skip => {}
                // The drive vanished after the eject, which is the goal.
                Mapped::Fail(EjectError::Gone)
                    if matches!(step, Step::Eject(_) | Step::PowerOff(_)) =>
                {
                    return Ok(());
                }
                Mapped::Fail(_) if ejected && matches!(step, Step::PowerOff(_)) => {
                    tracing::debug!("power off after eject failed: {e}");
                }
                Mapped::Fail(err) => return Err(err),
            },
        }
    }
    Ok(())
}

fn unwrap_fail(m: Mapped) -> EjectError {
    match m {
        Mapped::Fail(e) => e,
        Mapped::Skip => EjectError::Other("unexpected skip".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blk(
        path: &str,
        dev: u64,
        drive: Option<&str>,
        backing: Option<&str>,
        mounted: bool,
    ) -> UBlock {
        UBlock {
            path: format!("/org/freedesktop/UDisks2/block_devices/{path}"),
            dev,
            drive: drive.map(|d| format!("/org/freedesktop/UDisks2/drives/{d}")),
            crypto_backing: backing.map(|b| format!("/org/freedesktop/UDisks2/block_devices/{b}")),
            mounted,
        }
    }

    fn drive(name: &str, ejectable: bool, power: bool) -> UDrive {
        UDrive {
            path: format!("/org/freedesktop/UDisks2/drives/{name}"),
            ejectable,
            can_power_off: power,
        }
    }

    fn b(p: &str) -> String {
        format!("/org/freedesktop/UDisks2/block_devices/{p}")
    }

    fn d(p: &str) -> String {
        format!("/org/freedesktop/UDisks2/drives/{p}")
    }

    #[test]
    fn makedev_matches_glibc() {
        assert_eq!(makedev(8, 17), 0x811);
        assert_eq!(makedev(259, 2), 0x1_0302);
        assert_eq!(
            makedev(8, 300),
            (8 << 8) | (300 & 0xff) | ((300 & !0xff) << 12)
        );
        assert_eq!(makedev(0, 0), 0);
    }

    #[test]
    fn stick_with_two_partitions_unmounts_both_then_powers_off() {
        let model = Model {
            blocks: vec![
                blk("sdb", 0x810, Some("Stick"), None, false),
                blk("sdb1", 0x811, Some("Stick"), None, true),
                blk("sdb2", 0x812, Some("Stick"), None, true),
                blk("sda1", 0x801, Some("Internal"), None, true),
            ],
            drives: vec![drive("Stick", false, true), drive("Internal", false, false)],
        };
        let steps = plan_eject(&model, 0x811).unwrap();
        assert_eq!(
            steps,
            vec![
                Step::Unmount(b("sdb1")),
                Step::Unmount(b("sdb2")),
                Step::PowerOff(d("Stick"))
            ]
        );
    }

    #[test]
    fn card_reader_ejects_then_powers_off() {
        let model = Model {
            blocks: vec![blk("sdc1", 0x821, Some("Reader"), None, true)],
            drives: vec![drive("Reader", true, true)],
        };
        assert_eq!(
            plan_eject(&model, 0x821).unwrap(),
            vec![
                Step::Unmount(b("sdc1")),
                Step::Eject(d("Reader")),
                Step::PowerOff(d("Reader"))
            ]
        );
    }

    #[test]
    fn luks_on_usb_unmounts_cleartext_locks_then_powers_off() {
        // sdb1 is the LUKS container (no filesystem of its own), dm_2d0 the unlocked cleartext.
        let model = Model {
            blocks: vec![
                blk("sdb", 0x810, Some("Stick"), None, false),
                blk("sdb1", 0x811, Some("Stick"), None, false),
                blk("dm_2d0", 0xfe00, None, Some("sdb1"), true),
            ],
            drives: vec![drive("Stick", false, true)],
        };
        let expect = vec![
            Step::Unmount(b("dm_2d0")),
            Step::Lock(b("sdb1")),
            Step::PowerOff(d("Stick")),
        ];
        // Asked with the cleartext device, as mountinfo has it.
        assert_eq!(plan_eject(&model, 0xfe00).unwrap(), expect);
        // And with the container.
        assert_eq!(plan_eject(&model, 0x811).unwrap(), expect);
    }

    #[test]
    fn a_locked_container_alone_has_nothing_to_unmount() {
        let model = Model {
            blocks: vec![blk("sdb1", 0x811, Some("Stick"), None, false)],
            drives: vec![drive("Stick", false, true)],
        };
        assert_eq!(
            plan_eject(&model, 0x811).unwrap(),
            vec![Step::PowerOff(d("Stick"))]
        );
    }

    #[test]
    fn a_device_without_a_drive_is_only_unmounted() {
        let model = Model {
            blocks: vec![blk("loop0", 0x700, None, None, true)],
            drives: vec![],
        };
        assert_eq!(
            plan_eject(&model, 0x700).unwrap(),
            vec![Step::Unmount(b("loop0"))]
        );
    }

    #[test]
    fn an_unknown_device_is_gone() {
        assert_eq!(plan_eject(&Model::default(), 0x811), Err(EjectError::Gone));
    }

    #[test]
    fn dbus_error_names() {
        let f = |n: &str, m: &str| map_dbus_error(n, m);
        assert_eq!(
            f("org.freedesktop.UDisks2.Error.DeviceBusy", "x"),
            Mapped::Fail(EjectError::Busy)
        );
        assert_eq!(
            f("org.freedesktop.UDisks2.Error.NotAuthorized", ""),
            Mapped::Fail(EjectError::NotPermitted)
        );
        assert_eq!(
            f("org.freedesktop.UDisks2.Error.NotAuthorizedCanObtain", ""),
            Mapped::Fail(EjectError::NotPermitted)
        );
        assert_eq!(
            f("org.freedesktop.UDisks2.Error.NotAuthorizedDismissed", ""),
            Mapped::Fail(EjectError::NotPermitted)
        );
        assert_eq!(
            f("org.freedesktop.UDisks2.Error.NotMounted", ""),
            Mapped::Skip
        );
        assert_eq!(
            f("org.freedesktop.DBus.Error.UnknownObject", ""),
            Mapped::Fail(EjectError::Gone)
        );
        assert!(matches!(
            f("org.freedesktop.DBus.Error.ServiceUnknown", ""),
            Mapped::Fail(EjectError::Unsupported(_))
        ));
        assert_eq!(
            f(
                "org.freedesktop.UDisks2.Error.Failed",
                "Error unmounting /dev/sdb1: target is busy"
            ),
            Mapped::Fail(EjectError::Busy)
        );
        assert_eq!(
            f("org.freedesktop.UDisks2.Error.Failed", "boom"),
            Mapped::Fail(EjectError::Other("boom".into()))
        );
        assert_eq!(f("x.Y", ""), Mapped::Fail(EjectError::Other("x.Y".into())));
    }
}
