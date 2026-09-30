//! Linux (X11 and Wayland alike): mounted volumes from `/proc/self/mountinfo`, the removable flag,
//! bus and capacity from sysfs, label and UUID from udev's `/dev/disk` links, and eject through
//! UDisks2. No daemon is needed to list volumes.
//!
//! Limits of this first phase: volumes that are plugged in but not mounted are not listed, and
//! the UDisks2 hints `HintIgnore` and `HintSystem` cannot be read from sysfs, so a volume the
//! desktop chooses to hide can still show up. Thunderbolt or NVMe enclosures look internal to the
//! kernel and are not listed.

mod mountinfo;
mod sysfs;
mod udisks;
mod wake;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use crate::diff::normalize;
use crate::{EjectError, VolumeId, VolumeInfo, VolumeSource, Waker};
use sysfs::Roots;

/// Filesystems worth listing on removable media. Optical (`iso9660`, `udf`), network, FUSE
/// without a device, tmpfs and squashfs are all left out.
const FILESYSTEMS: &[&str] = &[
    "vfat", "msdos", "exfat", "ntfs", "ntfs3", "fuseblk", "ext2", "ext3", "ext4", "btrfs", "xfs",
    "f2fs", "hfsplus", "hfs", "apfs", "jfs",
];

/// The Linux [`VolumeSource`].
pub struct LinuxSource {
    roots: Roots,
    wake: wake::Wake,
    /// The last snapshot, returned again when the mount table cannot be read for a moment.
    last: Vec<VolumeInfo>,
    /// Device numbers by identity, for `eject`.
    devices: HashMap<VolumeId, (u32, u32)>,
}

impl LinuxSource {
    /// The source for the running system.
    pub fn new() -> Self {
        let roots = Roots::system();
        let wake = wake::Wake::new(&roots.mounts, true);
        Self {
            roots,
            wake,
            last: Vec::new(),
            devices: HashMap::new(),
        }
    }

    #[cfg(test)]
    fn with_roots(roots: Roots) -> Self {
        let wake = wake::Wake::new(&roots.mounts, false);
        Self {
            roots,
            wake,
            last: Vec::new(),
            devices: HashMap::new(),
        }
    }

    /// Lists the removable volumes described by `roots`. Returns each volume with its device number.
    fn scan(roots: &Roots) -> Option<Vec<(VolumeInfo, (u32, u32))>> {
        let text = fs::read_to_string(&roots.mountinfo).ok()?;
        let mut entries = mountinfo::parse(&text);
        entries.sort_by_key(|e| e.mount_id);

        let root_disks = entries
            .iter()
            .find(|e| e.mount_point == std::path::Path::new("/") && e.root == "/")
            .map(|e| sysfs::disks_of(roots, e.major, e.minor))
            .unwrap_or_default();
        let labels = sysfs::read_links(&roots.dev_disk.join("by-label"));
        let uuids = sysfs::read_links(&roots.dev_disk.join("by-uuid"));

        let mut seen: HashSet<(u32, u32)> = HashSet::new();
        let mut out = Vec::new();
        for e in &entries {
            // A bind mount of a sub directory is not the volume itself.
            if e.root != "/"
                || !e.source.starts_with("/dev/")
                || !FILESYSTEMS.contains(&e.fs_type.as_str())
            {
                continue;
            }
            if sysfs::is_system_mount_point(&e.mount_point) || !seen.insert((e.major, e.minor)) {
                continue;
            }
            let Some(block) = sysfs::describe(roots, e.major, e.minor) else {
                seen.remove(&(e.major, e.minor));
                continue;
            };
            if block.disks.iter().any(|d| root_disks.contains(d)) {
                continue;
            }
            let label = labels
                .names
                .get(&block.kernel_name)
                .cloned()
                .or_else(|| {
                    (!labels.exists)
                        .then(|| sysfs::label_from_mount_point(&e.mount_point))
                        .flatten()
                })
                .unwrap_or_default();
            let id = match uuids.names.get(&block.kernel_name) {
                Some(uuid) => VolumeId::from_uuid(uuid),
                None => VolumeId::from_hash(&e.source, &label, block.capacity),
            };
            out.push((
                VolumeInfo {
                    id,
                    label,
                    capacity: block.capacity,
                    mount_path: e.mount_point.clone(),
                    fs: Some(e.fs_type.clone()),
                    kind: block.kind,
                    ejectable: true,
                    read_only: e.read_only() || block.read_only,
                },
                (e.major, e.minor),
            ));
        }
        Some(out)
    }
}

impl Default for LinuxSource {
    fn default() -> Self {
        Self::new()
    }
}

impl VolumeSource for LinuxSource {
    fn snapshot(&mut self) -> Vec<VolumeInfo> {
        let Some(found) = Self::scan(&self.roots) else {
            return self.last.clone();
        };
        let infos = normalize(found.iter().map(|(v, _)| v.clone()).collect());
        let by_mount: HashMap<&PathBuf, (u32, u32)> =
            found.iter().map(|(v, d)| (&v.mount_path, *d)).collect();
        self.devices = infos
            .iter()
            .filter_map(|v| Some((v.id.clone(), *by_mount.get(&v.mount_path)?)))
            .collect();
        self.last = infos.clone();
        infos
    }

    fn wait(&mut self, timeout: Duration) {
        self.wake.wait(timeout);
    }

    fn eject(&self, id: &VolumeId) -> Result<(), EjectError> {
        let (major, minor) = *self.devices.get(id).ok_or(EjectError::Gone)?;
        udisks::eject(major, minor)
    }

    fn waker(&self) -> Waker {
        self.wake.waker()
    }

    fn poll_interval(&self) -> Duration {
        Duration::from_secs(30)
    }
}

#[cfg(test)]
mod tests {
    use super::sysfs::fixture::*;
    use super::*;
    use crate::DeviceKind;

    /// Builds the machine of the research note: an internal NVMe with `/` and `/home`, a USB stick
    /// with a space in its label, a USB NTFS disk with no label, an SD card, a loop device.
    fn machine() -> Tree {
        let t = Tree::new();
        // Internal NVMe: 259:1 is /, 259:2 is /home.
        t.device(
            NVME_PATH,
            "259:0",
            &[("removable", "0\n"), ("size", "1000000\n")],
        );
        t.device(
            &format!("{NVME_PATH}/nvme0n1p1"),
            "259:1",
            &[("partition", "1\n"), ("size", "900000\n")],
        );
        t.device(
            &format!("{NVME_PATH}/nvme0n1p2"),
            "259:2",
            &[("partition", "2\n"), ("size", "90000\n")],
        );
        // USB stick sdb1 (exfat, "USB STICK").
        t.device(
            USB_PATH,
            "8:16",
            &[("removable", "1\n"), ("size", "62521344\n")],
        );
        t.device(
            &format!("{USB_PATH}/sdb1"),
            "8:17",
            &[("partition", "1\n"), ("size", "62519296\n")],
        );
        // USB hard disk sdc1 (ntfs3, no label), removable=0.
        let sdc = "pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host7/target7:0:0/7:0:0:0/block/sdc";
        t.device(
            sdc,
            "8:32",
            &[("removable", "0\n"), ("size", "1953525168\n")],
        );
        t.device(
            &format!("{sdc}/sdc1"),
            "8:33",
            &[("partition", "1\n"), ("size", "1953523712\n")],
        );
        // SD card in the internal reader.
        t.device(
            SD_PATH,
            "179:0",
            &[
                ("removable", "0\n"),
                ("device/type", "SD\n"),
                ("size", "31116288\n"),
            ],
        );
        t.device(
            &format!("{SD_PATH}/mmcblk0p1"),
            "179:1",
            &[("partition", "1\n"), ("size", "31114240\n")],
        );
        // A snap loop device.
        t.device("virtual/block/loop5", "7:5", &[("size", "100\n")]);

        t.dev_link("by-label", "USB\\x20STICK", "sdb1");
        t.dev_link("by-label", "SD", "mmcblk0p1");
        t.dev_link("by-uuid", "AB12-CD34", "sdb1");
        t.dev_link("by-uuid", "0123456789ABCDEF", "sdc1");
        t.dev_link("by-uuid", "1111-2222", "mmcblk0p1");

        t.mountinfo(
            "\
61 29 8:17 / /run/media/alice/USB\\040STICK rw,nosuid,nodev,relatime shared:42 - exfat /dev/sdb1 rw,fmask=0022
62 29 8:33 / /run/media/alice/0123456789ABCDEF rw,nosuid,nodev,relatime shared:43 - ntfs3 /dev/sdc1 rw,uid=1000
63 29 179:1 / /run/media/alice/SD ro,nosuid,nodev,relatime shared:44 - vfat /dev/mmcblk0p1 ro,fmask=0022
64 29 7:5 / /snap/core/1 ro,nodev,relatime shared:45 - squashfs /dev/loop5 ro
65 29 259:1 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p1 rw
66 65 259:2 / /home rw,relatime shared:2 - ext4 /dev/nvme0n1p2 rw
67 29 0:50 / /mnt/nas rw,relatime - nfs4 server:/export rw
68 29 8:17 /videos /home/alice/Videos rw,relatime shared:42 - exfat /dev/sdb1 rw
69 29 8:17 / /mnt/second-mount rw,relatime - exfat /dev/sdb1 rw
70 29 11:0 / /run/media/alice/DISC ro,nosuid - iso9660 /dev/sr0 ro
",
        );
        t
    }

    fn scan(t: &Tree) -> Vec<VolumeInfo> {
        let mut src = LinuxSource::with_roots(t.roots.clone());
        src.snapshot()
    }

    #[test]
    fn lists_only_removable_volumes() {
        let t = machine();
        let v = scan(&t);
        let mounts: Vec<_> = v.iter().map(|v| v.mount_path.to_str().unwrap()).collect();
        assert_eq!(
            mounts,
            vec![
                "/run/media/alice/0123456789ABCDEF",
                "/run/media/alice/SD",
                "/run/media/alice/USB STICK"
            ]
        );
    }

    #[test]
    fn stick_details() {
        let t = machine();
        let v = scan(&t);
        let stick = v.iter().find(|v| v.label == "USB STICK").unwrap();
        assert_eq!(stick.id, VolumeId::from_uuid("AB12-CD34"));
        assert_eq!(stick.capacity, Some(62_519_296 * 512));
        assert_eq!(stick.fs.as_deref(), Some("exfat"));
        assert_eq!(stick.kind, DeviceKind::Usb);
        assert!(!stick.read_only);
        assert!(stick.ejectable);
        // The duplicate mount of the same device and the bind mount did not make more entries.
        assert_eq!(v.iter().filter(|v| v.id == stick.id).count(), 1);
    }

    #[test]
    fn unlabeled_volume_has_an_empty_label_and_uuid_id() {
        let t = machine();
        let v = scan(&t);
        let disk = v.iter().find(|v| v.fs.as_deref() == Some("ntfs3")).unwrap();
        assert_eq!(disk.label, "");
        assert_eq!(disk.id.as_str(), "uuid:0123456789ABCDEF");
        assert_eq!(disk.kind, DeviceKind::Usb);
    }

    #[test]
    fn sd_card_is_read_only_from_the_mount_option() {
        let t = machine();
        let v = scan(&t);
        let sd = v.iter().find(|v| v.label == "SD").unwrap();
        assert!(sd.read_only);
        assert_eq!(sd.kind, DeviceKind::SdCard);
    }

    #[test]
    fn write_protected_medium_is_read_only() {
        let t = machine();
        std::fs::write(
            t.roots.sys.join(format!("devices/{USB_PATH}/sdb1/ro")),
            "1\n",
        )
        .unwrap();
        let v = scan(&t);
        assert!(v.iter().find(|v| v.label == "USB STICK").unwrap().read_only);
    }

    #[test]
    fn a_volume_without_uuid_gets_a_stable_hash_id() {
        let t = machine();
        std::fs::remove_file(t.roots.dev_disk.join("by-uuid/0123456789ABCDEF")).unwrap();
        let a = scan(&t);
        let b = scan(&t);
        let disk = a.iter().find(|v| v.fs.as_deref() == Some("ntfs3")).unwrap();
        assert!(disk.id.as_str().starts_with("hash:"));
        assert_eq!(a, b);
    }

    #[test]
    fn unplugged_device_disappears_although_still_in_mountinfo() {
        let t = machine();
        std::fs::remove_file(t.roots.sys.join("dev/block/8:17")).unwrap();
        let v = scan(&t);
        assert!(v.iter().all(|v| v.label != "USB STICK"));
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn without_udev_the_label_comes_from_the_mount_point() {
        let t = machine();
        std::fs::remove_dir_all(&t.roots.dev_disk).unwrap();
        let v = scan(&t);
        let stick = v
            .iter()
            .find(|v| v.mount_path.ends_with("USB STICK"))
            .unwrap();
        assert_eq!(stick.label, "USB STICK");
        assert!(stick.id.as_str().starts_with("hash:"));
    }

    #[test]
    fn a_stick_holding_the_root_is_excluded() {
        // A live system running from the USB stick: / lives on sdb1.
        let t = machine();
        t.mountinfo("65 29 8:17 / / rw,relatime - ext4 /dev/sdb1 rw\n62 29 8:33 / /run/media/a/D rw - ntfs3 /dev/sdc1 rw\n");
        let v = scan(&t);
        assert_eq!(v.len(), 1);
        assert!(v[0].mount_path.ends_with("D"));
    }

    #[test]
    fn luks_on_usb_is_listed_by_its_cleartext_uuid() {
        let t = machine();
        let sdb1 = t.roots.sys.join(format!("devices/{USB_PATH}/sdb1"));
        let dm = t.device("virtual/block/dm-0", "254:0", &[("size", "62517248\n")]);
        t.dm_slave(&dm, &sdb1);
        t.dev_link("by-label", "Vault", "dm-0");
        t.dev_link("by-uuid", "aaaa-bbbb-cccc", "dm-0");
        t.mountinfo(
            "70 29 254:0 / /run/media/alice/Vault rw,relatime - ext4 /dev/mapper/luks-1234 rw\n",
        );
        let v = scan(&t);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].label, "Vault");
        assert_eq!(v[0].id, VolumeId::from_uuid("aaaa-bbbb-cccc"));
        assert_eq!(v[0].kind, DeviceKind::Usb);
        assert_eq!(v[0].capacity, Some(62_517_248 * 512));
    }

    #[test]
    fn an_unreadable_mount_table_keeps_the_last_list() {
        let t = machine();
        let mut src = LinuxSource::with_roots(t.roots.clone());
        let first = src.snapshot();
        assert_eq!(first.len(), 3);
        std::fs::remove_file(&t.roots.mountinfo).unwrap();
        assert_eq!(src.snapshot(), first);
    }

    #[test]
    fn eject_of_an_unknown_id_is_gone() {
        let t = machine();
        let mut src = LinuxSource::with_roots(t.roots.clone());
        src.snapshot();
        assert_eq!(src.eject(&VolumeId::new("nope")), Err(EjectError::Gone));
    }

    #[test]
    fn known_devices_are_recorded_for_eject() {
        let t = machine();
        let mut src = LinuxSource::with_roots(t.roots.clone());
        src.snapshot();
        assert_eq!(
            src.devices.get(&VolumeId::from_uuid("AB12-CD34")),
            Some(&(8, 17))
        );
    }
}
