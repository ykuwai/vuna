//! What sysfs and the udev symlinks say about a block device. Every root is a parameter, so the
//! tests build fixture trees in a temporary directory and no real `/sys` is needed.
//!
//! Nothing here reads a volume's contents: only `readlink`, `stat` and small reads inside sysfs
//! and `/dev/disk`.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::DeviceKind;

/// The places this source reads. [`Roots::system`] is the real machine.
#[derive(Clone, Debug)]
pub(crate) struct Roots {
    /// `/proc/self/mountinfo`, parsed for the list of mounts.
    pub mountinfo: PathBuf,
    /// `/proc/self/mounts`, polled for changes.
    pub mounts: PathBuf,
    /// `/sys`.
    pub sys: PathBuf,
    /// `/dev/disk`, holding `by-label` and `by-uuid`.
    pub dev_disk: PathBuf,
}

impl Roots {
    pub(crate) fn system() -> Self {
        Self {
            mountinfo: "/proc/self/mountinfo".into(),
            mounts: "/proc/self/mounts".into(),
            sys: "/sys".into(),
            dev_disk: "/dev/disk".into(),
        }
    }
}

/// A removable block device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BlockInfo {
    /// The kernel name of the node the volume is mounted from (`sdb1`, `mmcblk0p1`, `dm-0`).
    pub kernel_name: String,
    pub kind: DeviceKind,
    /// The size of the node in bytes.
    pub capacity: Option<u64>,
    /// The physical disks underneath (`sdb`), following device mapper `slaves`.
    pub disks: Vec<String>,
    /// The kernel marks the medium read only (SD write protect switch).
    pub read_only: bool,
}

const MAX_DEPTH: usize = 4;

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

/// The canonical sysfs directory of a device number, or `None` when it no longer exists (the
/// device was unplugged).
fn resolve(roots: &Roots, major: u32, minor: u32) -> Option<(PathBuf, PathBuf)> {
    let sys = fs::canonicalize(&roots.sys).ok()?;
    let node =
        fs::canonicalize(roots.sys.join("dev/block").join(format!("{major}:{minor}"))).ok()?;
    node.starts_with(&sys).then_some((sys, node))
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Kernel names of nodes that are never removable volumes: loop devices (snaps), RAM disks, zram,
/// optical drives, floppies and network block devices.
fn is_virtual_name(name: &str) -> bool {
    ["loop", "ram", "zram", "sr", "fd", "nbd"].iter().any(|p| {
        name.strip_prefix(p)
            .is_some_and(|rest| rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn is_usb_component(c: &str) -> bool {
    c.strip_prefix("usb")
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// The disk directory of a node: the parent for a partition, the node itself otherwise.
fn disk_dir(node: &Path) -> PathBuf {
    if node.join("partition").exists() {
        node.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| node.to_path_buf())
    } else {
        node.to_path_buf()
    }
}

/// Follows `slaves/` of a device mapper node. Returns the canonical slave directories, sorted.
fn slaves(node: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(node.join("slaves")) else {
        return Vec::new();
    };
    let mut names: Vec<_> = rd.filter_map(Result::ok).map(|e| e.file_name()).collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|n| fs::canonicalize(node.join("slaves").join(n)).ok())
        .collect()
}

/// The physical disks under a node.
fn physical_disks(node: &Path, depth: usize) -> Vec<String> {
    if node.join("dm").is_dir() && depth < MAX_DEPTH {
        let mut out: Vec<String> = slaves(node)
            .iter()
            .flat_map(|s| physical_disks(s, depth + 1))
            .collect();
        out.sort();
        out.dedup();
        return out;
    }
    vec![name_of(&disk_dir(node))]
}

/// Decides whether the disk under `node` is removable and of which kind. `sys` is the canonical
/// sysfs root, used to look only at the path below it (a temporary directory in a test can be
/// called anything).
fn classify(sys: &Path, node: &Path, depth: usize) -> Option<DeviceKind> {
    if is_virtual_name(&name_of(node)) {
        return None;
    }
    if node.join("dm").is_dir() {
        if depth >= MAX_DEPTH {
            return None;
        }
        return slaves(node)
            .iter()
            .find_map(|s| classify(sys, s, depth + 1));
    }
    let disk = disk_dir(node);
    if is_virtual_name(&name_of(&disk)) {
        return None;
    }
    let rel = disk.strip_prefix(sys).ok()?;
    let comps: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let removable = read_trim(&disk.join("removable")).as_deref() == Some("1");
    let card_type = read_trim(&disk.join("device/type"));
    let sd = matches!(card_type.as_deref(), Some("SD" | "SDIO"));
    if comps.iter().any(|c| is_usb_component(c)) {
        // USB hard disks and UAS enclosures report removable=0; the bus is what counts.
        Some(DeviceKind::Usb)
    } else if comps.iter().any(|c| c.starts_with("mmc")) {
        // Internal eMMC sits on the same bus but is neither removable nor an SD card.
        (sd || removable).then_some(DeviceKind::SdCard)
    } else if removable {
        Some(DeviceKind::External)
    } else {
        None
    }
}

/// Describes the block device `major:minor` if it is a removable volume. `None` when it is an
/// internal disk, a virtual device, or gone.
pub(crate) fn describe(roots: &Roots, major: u32, minor: u32) -> Option<BlockInfo> {
    let (sys, node) = resolve(roots, major, minor)?;
    let kind = classify(&sys, &node, 0)?;
    let capacity = read_trim(&node.join("size"))
        .and_then(|s| s.parse::<u64>().ok())
        .and_then(|n| n.checked_mul(512));
    let read_only = read_trim(&node.join("ro")).as_deref() == Some("1");
    Some(BlockInfo {
        kernel_name: name_of(&node),
        kind,
        capacity,
        disks: physical_disks(&node, 0),
        read_only,
    })
}

/// The physical disks under `major:minor`, whatever their kind. Used to find the disk of `/`.
pub(crate) fn disks_of(roots: &Roots, major: u32, minor: u32) -> Vec<String> {
    resolve(roots, major, minor)
        .map(|(_, node)| physical_disks(&node, 0))
        .unwrap_or_default()
}

/// Decodes the udev escapes in a `/dev/disk` link name: `\xNN` is one byte (the bytes of a
/// non-ASCII label are UTF-8, so the result is decoded after all bytes are collected).
pub(crate) fn decode_udev(name: &str) -> String {
    let b = name.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && b.get(i + 1) == Some(&b'x')
            && let Some(hex) = name.get(i + 2..i + 4)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 4;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A directory such as `/dev/disk/by-label` read as "kernel name to decoded link name".
#[derive(Debug, Default)]
pub(crate) struct LinkDir {
    /// Whether the directory exists at all (without udev it does not).
    pub exists: bool,
    pub names: HashMap<String, String>,
}

/// Reads `dir`, whose entries are symlinks to `../../sdb1` and the like. The kernel name is matched
/// by the last component of the target, not by device number, because a test cannot make device
/// nodes. When several links point at one device the first by name wins.
pub(crate) fn read_links(dir: &Path) -> LinkDir {
    let Ok(rd) = fs::read_dir(dir) else {
        return LinkDir::default();
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).map(|e| e.file_name()).collect();
    entries.sort();
    let mut names = HashMap::new();
    for entry in entries {
        let Ok(target) = fs::read_link(dir.join(&entry)) else {
            continue;
        };
        let kernel = name_of(&target);
        names
            .entry(kernel)
            .or_insert_with(|| decode_udev(&entry.to_string_lossy()));
    }
    LinkDir {
        exists: true,
        names,
    }
}

/// Mount points that hold the running system, never listed even when their disk looks removable.
pub(crate) fn is_system_mount_point(p: &Path) -> bool {
    let comps: Vec<_> = p
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect();
    match comps.first() {
        None => true,
        Some(first) => {
            let first = first.as_os_str().to_string_lossy();
            (comps.len() == 1 && first == "home")
                || ["boot", "usr", "var", "nix", "etc"].contains(&&*first)
        }
    }
}

/// The volume name from a mount point under the usual automount directories (`/run/media/<user>/<name>`,
/// `/media/<user>/<name>`). Used only when udev's `by-label` does not exist at all.
pub(crate) fn label_from_mount_point(p: &Path) -> Option<String> {
    let comps: Vec<String> = p
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    match comps.as_slice() {
        [a, b, _user, name] if a == "run" && b == "media" => Some(name.clone()),
        [a, _user, name] if a == "media" => Some(name.clone()),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    //! Builds fake sysfs and /dev/disk trees.
    use super::*;
    use std::os::unix::fs::symlink;

    pub(crate) struct Tree {
        pub dir: tempfile::TempDir,
        pub roots: Roots,
    }

    impl Tree {
        pub(crate) fn new() -> Self {
            Self::with_prefix(".tmp")
        }

        /// A tree whose root directory name starts with `prefix`.
        pub(crate) fn with_prefix(prefix: &str) -> Self {
            let dir = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
            let root = dir.path().to_path_buf();
            fs::create_dir_all(root.join("sys/dev/block")).unwrap();
            fs::create_dir_all(root.join("sys/devices")).unwrap();
            fs::create_dir_all(root.join("proc")).unwrap();
            fs::create_dir_all(root.join("dev/disk")).unwrap();
            let roots = Roots {
                mountinfo: root.join("proc/mountinfo"),
                mounts: root.join("proc/mounts"),
                sys: root.join("sys"),
                dev_disk: root.join("dev/disk"),
            };
            Self { dir, roots }
        }

        fn sys(&self) -> PathBuf {
            self.dir.path().join("sys")
        }

        /// Creates `sys/devices/<path>` with the given files and links `sys/dev/block/M:N` to it
        /// by a relative link, as the real sysfs does.
        pub(crate) fn device(&self, path: &str, devnum: &str, files: &[(&str, &str)]) -> PathBuf {
            let full = self.sys().join("devices").join(path);
            fs::create_dir_all(&full).unwrap();
            for (name, content) in files {
                let f = full.join(name);
                fs::create_dir_all(f.parent().unwrap()).unwrap();
                fs::write(f, content).unwrap();
            }
            symlink(
                format!("../../devices/{path}"),
                self.sys().join("dev/block").join(devnum),
            )
            .unwrap();
            full
        }

        /// Makes `holder/slaves/<name>` a relative link to `target`, and `holder/dm` a directory.
        pub(crate) fn dm_slave(&self, holder: &Path, target: &Path) {
            fs::create_dir_all(holder.join("slaves")).unwrap();
            fs::create_dir_all(holder.join("dm")).unwrap();
            let rel = pathdiff(target, &holder.join("slaves"));
            symlink(rel, holder.join("slaves").join(name_of(target))).unwrap();
        }

        pub(crate) fn dev_link(&self, kind: &str, name: &str, kernel: &str) {
            let dir = self.roots.dev_disk.join(kind);
            fs::create_dir_all(&dir).unwrap();
            symlink(format!("../../{kernel}"), dir.join(name)).unwrap();
        }

        pub(crate) fn mountinfo(&self, text: &str) {
            fs::write(&self.roots.mountinfo, text).unwrap();
        }
    }

    /// A relative path from directory `from` to `to`, both absolute and without `..`.
    fn pathdiff(to: &Path, from: &Path) -> PathBuf {
        let t: Vec<_> = to.components().collect();
        let f: Vec<_> = from.components().collect();
        let common = t.iter().zip(&f).take_while(|(a, b)| a == b).count();
        let mut out = PathBuf::new();
        for _ in common..f.len() {
            out.push("..");
        }
        for c in &t[common..] {
            out.push(c);
        }
        out
    }

    pub(crate) const USB_PATH: &str =
        "pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/host6/target6:0:0/6:0:0:0/block/sdb";
    pub(crate) const NVME_PATH: &str = "pci0000:00/0000:00:1d.0/0000:3d:00.0/nvme/nvme0/nvme0n1";
    pub(crate) const SD_PATH: &str =
        "pci0000:00/0000:00:1e.0/mmc_host/mmc0/mmc0:0001/block/mmcblk0";
    pub(crate) const EMMC_PATH: &str = "platform/soc/mmc_host/mmc1/mmc1:0001/block/mmcblk1";
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;

    /// A USB stick: disk sdb (8:16) with partition sdb1 (8:17).
    fn usb_stick(t: &Tree) {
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
    }

    #[test]
    fn usb_stick_partition() {
        let t = Tree::new();
        usb_stick(&t);
        let b = describe(&t.roots, 8, 17).unwrap();
        assert_eq!(b.kernel_name, "sdb1");
        assert_eq!(b.kind, DeviceKind::Usb);
        assert_eq!(b.capacity, Some(62_519_296 * 512));
        assert_eq!(b.disks, vec!["sdb".to_owned()]);
        assert!(!b.read_only);
    }

    #[test]
    fn usb_hard_disk_with_removable_zero_is_still_usb() {
        let t = Tree::new();
        t.device(
            USB_PATH,
            "8:16",
            &[("removable", "0\n"), ("size", "1000\n")],
        );
        t.device(
            &format!("{USB_PATH}/sdb1"),
            "8:17",
            &[("partition", "1\n"), ("size", "900\n"), ("ro", "1\n")],
        );
        let b = describe(&t.roots, 8, 17).unwrap();
        assert_eq!(b.kind, DeviceKind::Usb);
        assert!(b.read_only);
    }

    #[test]
    fn sd_card_in_an_internal_reader() {
        let t = Tree::new();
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
        let b = describe(&t.roots, 179, 1).unwrap();
        assert_eq!(b.kind, DeviceKind::SdCard);
        assert_eq!(b.kernel_name, "mmcblk0p1");
        assert_eq!(b.disks, vec!["mmcblk0".to_owned()]);
    }

    #[test]
    fn internal_emmc_is_not_listed() {
        let t = Tree::new();
        t.device(
            EMMC_PATH,
            "179:8",
            &[
                ("removable", "0\n"),
                ("device/type", "MMC\n"),
                ("size", "100\n"),
            ],
        );
        t.device(
            &format!("{EMMC_PATH}/mmcblk1p1"),
            "179:9",
            &[("partition", "1\n"), ("size", "50\n")],
        );
        assert_eq!(describe(&t.roots, 179, 9), None);
    }

    #[test]
    fn internal_nvme_is_not_listed_but_has_disks() {
        let t = Tree::new();
        t.device(
            NVME_PATH,
            "259:0",
            &[("removable", "0\n"), ("size", "1000\n")],
        );
        t.device(
            &format!("{NVME_PATH}/nvme0n1p2"),
            "259:2",
            &[("partition", "2\n"), ("size", "500\n")],
        );
        assert_eq!(describe(&t.roots, 259, 2), None);
        assert_eq!(disks_of(&t.roots, 259, 2), vec!["nvme0n1".to_owned()]);
    }

    #[test]
    fn a_path_component_must_be_usbn_not_a_substring() {
        let t = Tree::new();
        // "usbstuff" and "husb1" are not the USB bus.
        t.device(
            "pci0000:00/usbstuff/husb1/block/sdz",
            "8:96",
            &[("removable", "0\n"), ("size", "1\n")],
        );
        assert_eq!(describe(&t.roots, 8, 96), None);
    }

    #[test]
    fn the_temp_dir_name_does_not_confuse_classification() {
        // The whole tree lives under a directory called "usb1-mmc...".
        let t = Tree::with_prefix("usb1-mmc");
        t.device(
            NVME_PATH,
            "259:0",
            &[("removable", "0\n"), ("size", "1000\n")],
        );
        assert_eq!(describe(&t.roots, 259, 0), None);
    }

    #[test]
    fn luks_mapper_on_usb_follows_slaves() {
        let t = Tree::new();
        usb_stick(&t);
        let sdb1 = t.roots.sys.join(format!("devices/{USB_PATH}/sdb1"));
        let dm = t.device("virtual/block/dm-0", "254:0", &[("size", "62517248\n")]);
        t.dm_slave(&dm, &sdb1);
        let b = describe(&t.roots, 254, 0).unwrap();
        assert_eq!(b.kernel_name, "dm-0");
        assert_eq!(b.kind, DeviceKind::Usb);
        assert_eq!(b.capacity, Some(62_517_248 * 512));
        assert_eq!(b.disks, vec!["sdb".to_owned()]);
    }

    #[test]
    fn lvm_on_internal_disk_is_not_listed() {
        let t = Tree::new();
        t.device(
            NVME_PATH,
            "259:0",
            &[("removable", "0\n"), ("size", "1000\n")],
        );
        t.device(
            &format!("{NVME_PATH}/nvme0n1p3"),
            "259:3",
            &[("partition", "3\n"), ("size", "900\n")],
        );
        let dm = t.device("virtual/block/dm-1", "254:1", &[("size", "800\n")]);
        t.dm_slave(
            &dm,
            &t.roots.sys.join(format!("devices/{NVME_PATH}/nvme0n1p3")),
        );
        assert_eq!(describe(&t.roots, 254, 1), None);
        assert_eq!(disks_of(&t.roots, 254, 1), vec!["nvme0n1".to_owned()]);
    }

    #[test]
    fn dm_without_slaves_and_loop_devices_are_ignored() {
        let t = Tree::new();
        let dm = t.device("virtual/block/dm-2", "254:2", &[("size", "8\n")]);
        std::fs::create_dir_all(dm.join("dm")).unwrap();
        assert_eq!(describe(&t.roots, 254, 2), None);
        t.device(
            "virtual/block/loop5",
            "7:5",
            &[("removable", "1\n"), ("size", "8\n")],
        );
        assert_eq!(describe(&t.roots, 7, 5), None);
        t.device(
            "pci/usb1/block/sr0",
            "11:0",
            &[("removable", "1\n"), ("size", "8\n")],
        );
        assert_eq!(describe(&t.roots, 11, 0), None);
    }

    #[test]
    fn plain_removable_disk_is_external() {
        let t = Tree::new();
        t.device(
            "pci0000:00/0000:00:1f.2/ata9/host8/target8:0:0/8:0:0:0/block/sdc",
            "8:32",
            &[("removable", "1\n"), ("size", "8\n")],
        );
        assert_eq!(
            describe(&t.roots, 8, 32).unwrap().kind,
            DeviceKind::External
        );
    }

    #[test]
    fn a_vanished_device_is_none() {
        let t = Tree::new();
        assert_eq!(describe(&t.roots, 8, 17), None);
        assert!(disks_of(&t.roots, 8, 17).is_empty());
        // A dangling link, as after an unplug.
        usb_stick(&t);
        std::fs::remove_dir_all(t.roots.sys.join(format!("devices/{USB_PATH}"))).unwrap();
        assert_eq!(describe(&t.roots, 8, 17), None);
    }

    #[test]
    fn udev_escapes() {
        assert_eq!(decode_udev("USB\\x20STICK"), "USB STICK");
        assert_eq!(decode_udev("a\\x2fb"), "a/b");
        assert_eq!(
            decode_udev("\\xe6\\x97\\xa5\\xe6\\x9c\\xac"),
            "\u{65e5}\u{672c}"
        );
        assert_eq!(decode_udev("plain"), "plain");
        assert_eq!(decode_udev("bad\\xZZ\\x4"), "bad\\xZZ\\x4");
    }

    #[test]
    fn link_dirs() {
        let t = Tree::new();
        assert!(!read_links(&t.roots.dev_disk.join("by-label")).exists);
        t.dev_link("by-label", "USB\\x20STICK", "sdb1");
        t.dev_link("by-label", "OTHER", "sdc1");
        t.dev_link("by-uuid", "AB12-CD34", "sdb1");
        let labels = read_links(&t.roots.dev_disk.join("by-label"));
        assert!(labels.exists);
        assert_eq!(
            labels.names.get("sdb1").map(String::as_str),
            Some("USB STICK")
        );
        assert_eq!(labels.names.get("sdc1").map(String::as_str), Some("OTHER"));
        let uuids = read_links(&t.roots.dev_disk.join("by-uuid"));
        assert_eq!(
            uuids.names.get("sdb1").map(String::as_str),
            Some("AB12-CD34")
        );
    }

    #[test]
    fn system_mount_points() {
        for p in [
            "/",
            "/home",
            "/boot",
            "/boot/efi",
            "/usr",
            "/usr/local",
            "/var/lib",
            "/nix/store",
            "/etc/x",
        ] {
            assert!(is_system_mount_point(Path::new(p)), "{p}");
        }
        for p in [
            "/run/media/a/USB",
            "/media/a/USB",
            "/mnt/usb",
            "/home/a/usb",
            "/homework",
        ] {
            assert!(!is_system_mount_point(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn labels_from_mount_points() {
        assert_eq!(
            label_from_mount_point(Path::new("/run/media/alice/My Stick")).as_deref(),
            Some("My Stick")
        );
        assert_eq!(
            label_from_mount_point(Path::new("/media/alice/X")).as_deref(),
            Some("X")
        );
        assert_eq!(label_from_mount_point(Path::new("/mnt/usb")), None);
        assert_eq!(label_from_mount_point(Path::new("/run/media/alice")), None);
    }
}
