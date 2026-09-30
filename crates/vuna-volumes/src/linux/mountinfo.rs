//! Parsing `/proc/self/mountinfo` (see proc_pid_mountinfo(5)). Pure: it takes the file's text.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// One line of mountinfo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MountEntry {
    pub mount_id: u32,
    pub major: u32,
    pub minor: u32,
    /// The root of the mount within its file system. `/` for a whole file system, anything else
    /// for a bind mount of a sub directory (or a btrfs subvolume).
    pub root: String,
    /// The mount point with octal escapes decoded.
    pub mount_point: PathBuf,
    /// The per-mount options (`rw,nosuid,...`).
    pub options: String,
    pub fs_type: String,
    /// The source, usually a device node (`/dev/sdb1`), with escapes decoded.
    pub source: String,
}

impl MountEntry {
    /// Whether the mount is read only (`ro` among the per-mount options).
    pub(crate) fn read_only(&self) -> bool {
        self.options.split(',').any(|o| o == "ro")
    }
}

/// Decodes the octal escapes mountinfo uses for space (`\040`), tab (`\011`), newline (`\012`) and
/// backslash (`\134`). Any other backslash is kept as it is.
pub(crate) fn unescape_octal(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let v = u32::from(b[i + 1] - b'0') * 64
                + u32::from(b[i + 2] - b'0') * 8
                + u32::from(b[i + 3] - b'0');
            if let Ok(byte) = u8::try_from(v) {
                out.push(byte);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn unescape_string(s: &str) -> String {
    String::from_utf8_lossy(&unescape_octal(s)).into_owned()
}

/// Parses the whole file. Lines that do not have the documented shape are skipped.
pub(crate) fn parse(text: &str) -> Vec<MountEntry> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<MountEntry> {
    let mut f = line.split(' ').filter(|s| !s.is_empty());
    let mount_id = f.next()?.parse().ok()?;
    let _parent_id: u32 = f.next()?.parse().ok()?;
    let (major, minor) = f.next()?.split_once(':')?;
    let root = unescape_string(f.next()?);
    let mount_point = PathBuf::from(OsString::from_vec(unescape_octal(f.next()?)));
    let options = f.next()?.to_owned();
    // Optional fields (`shared:42`, `master:1`, ...) run up to the `-` separator.
    loop {
        if f.next()? == "-" {
            break;
        }
    }
    let fs_type = f.next()?.to_owned();
    let source = unescape_string(f.next()?);
    Some(MountEntry {
        mount_id,
        major: major.parse().ok()?,
        minor: minor.parse().ok()?,
        root,
        mount_point,
        options,
        fs_type,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
61 29 8:17 / /run/media/alice/USB\\040STICK rw,nosuid,nodev,relatime shared:42 - exfat /dev/sdb1 rw,fmask=0022,dmask=0022,iocharset=utf8
62 29 8:33 / /run/media/alice/BACKUP rw,nosuid,nodev,relatime shared:43 - ntfs3 /dev/sdc1 rw,uid=1000
63 29 179:1 / /run/media/alice/SD ro,nosuid,nodev,relatime shared:44 - vfat /dev/mmcblk0p1 ro,fmask=0022
64 29 7:5 / /snap/core/1 ro,nodev,relatime shared:45 - squashfs /dev/loop5 ro
65 29 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw
66 29 0:50 / /mnt/nas rw,relatime - nfs4 server:/export rw,vers=4.2
67 29 8:17 /videos /home/alice/Videos rw,relatime shared:42 - exfat /dev/sdb1 rw
68 29 8:1 / /mnt/nofields rw,relatime - vfat /dev/sda1 rw
";

    #[test]
    fn parses_the_documented_fields() {
        let e = parse(SAMPLE);
        assert_eq!(e.len(), 8);
        assert_eq!(e[0].mount_id, 61);
        assert_eq!((e[0].major, e[0].minor), (8, 17));
        assert_eq!(e[0].root, "/");
        assert_eq!(
            e[0].mount_point,
            PathBuf::from("/run/media/alice/USB STICK")
        );
        assert_eq!(e[0].fs_type, "exfat");
        assert_eq!(e[0].source, "/dev/sdb1");
        assert!(!e[0].read_only());
        assert!(e[2].read_only());
        assert_eq!(e[2].fs_type, "vfat");
        assert_eq!((e[2].major, e[2].minor), (179, 1));
    }

    #[test]
    fn handles_missing_optional_fields_and_network_sources() {
        let e = parse(SAMPLE);
        assert_eq!(e[5].fs_type, "nfs4");
        assert_eq!(e[5].source, "server:/export");
        assert_eq!(e[7].mount_point, PathBuf::from("/mnt/nofields"));
    }

    #[test]
    fn keeps_bind_mount_roots() {
        let e = parse(SAMPLE);
        assert_eq!(e[6].root, "/videos");
        assert_eq!(e[6].mount_point, PathBuf::from("/home/alice/Videos"));
    }

    #[test]
    fn octal_escapes() {
        assert_eq!(unescape_octal("a\\040b\\011c\\012d\\134e"), b"a b\tc\nd\\e");
        // Not an escape: too short, not octal digits, lone backslash.
        assert_eq!(unescape_octal("a\\04"), b"a\\04");
        assert_eq!(unescape_octal("a\\089"), b"a\\089");
        assert_eq!(unescape_octal("\\"), b"\\");
        // A value above 255 is not a byte.
        assert_eq!(unescape_octal("\\777"), b"\\777");
        // UTF-8 bytes survive.
        assert_eq!(
            String::from_utf8(unescape_octal("\\346\\227\\245")).unwrap(),
            "日"
        );
    }

    #[test]
    fn mount_point_with_utf8_and_spaces() {
        let e = parse(
            "70 29 8:17 / /media/a/My\\040\u{30c7}\u{30a4}\u{30b9}\u{30af} rw - vfat /dev/sdb1 rw\n",
        );
        assert_eq!(
            e[0].mount_point,
            PathBuf::from("/media/a/My \u{30c7}\u{30a4}\u{30b9}\u{30af}")
        );
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let e = parse(
            "garbage\n\n1 2 3 / /x rw\n61 29 8:17 / /ok rw - vfat /dev/sdb1 rw\nx y 8:1 / / rw - a b\n",
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].mount_point, PathBuf::from("/ok"));
    }
}
