# Research: a "Devices" section for removable volumes (2026-10-01)

Goal: the sidebar lists the removable storage that is connected right now (USB sticks, SD cards,
external drives) by name and capacity, updates live on plug and unplug, opens a volume as an
ordinary folder page, and offers "eject". Eject only asks the OS to unmount and eject; it never
deletes anything. vuna does not touch a volume's contents until the user opens it. MTP phones are
out of scope. Windows, macOS and Linux (X11 and Wayland, any desktop) must work.

Tags: **[V]** verified (at the linked source, in a crate's source on disk, by our own compile
check, or on this machine), **[I]** inference or reported behaviour we could not check here.

Nothing in this note was run against a real device. Nothing on this machine's mounts was listed;
only the column layout of `/proc/self/mountinfo` and the polkit policy file were read.

## Summary

- **One trait, three sources, one worker.** `VolumeSource { snapshot(), wait(timeout), eject() }` with a
  per-OS implementation. A single background thread waits on the source's wake signal or a slow
  poll timer, takes a snapshot, diffs it, debounces 300 ms, and posts the result to the UI thread
  with `slint::invoke_from_event_loop`. Polling is the safety net everywhere; events only make it
  fast.
- **Linux.** List from `/proc/self/mountinfo` plus sysfs plus udev's `/dev/disk/by-label`. This
  needs no daemon, no D-Bus and no glib, and it is fully testable with fixture directories. The
  fast path is `poll(POLLPRI)` on the mounts file [V for `/proc/self/mounts`, I for mountinfo, see 1.1]. Eject goes through UDisks2 on
  the **system** bus with `zbus` (already in the tree, MIT), and shows "eject from your file
  manager" if udisksd is absent. Phase 2 adds UDisks2 `ObjectManager` so that plugged but not yet
  mounted volumes appear and can be mounted on click.
- **macOS.** `getfsstat(MNT_NOWAIT)` every 2 s on the worker (libc only), then `NSURL` resource
  keys for the volumes that are new. Eject with `NSWorkspace unmountAndEjectDeviceAtURL:error:` on
  the worker. No observer on winit's main loop is needed in phase 1; `NSWorkspace` mount
  notifications can later be added purely as a "wake now" nudge. Reading names and capacities
  most likely needs no TCC consent; the first read of a volume's contents does.
- **Windows.** `GetLogicalDrives` every second (a bitmask, microseconds), `GetDriveTypeW` plus a
  bus-type query for `DRIVE_FIXED` drives, so USB hard disks are found. A hidden top-level window
  on its own thread receives `WM_DEVICECHANGE` as a wake-up. Eject with
  `CM_Request_Device_EjectW` on the removable ancestor of the disk, which needs no admin rights.
- **Cross-platform crates.** Build, do not buy. `sysinfo` 0.39.6 (MIT) has no events and its
  "removable" flag is `usb-` in `/dev/disk/by-id` on Linux and `DRIVE_REMOVABLE` only on Windows
  [V, source], both wrong for our purpose. Every API we need is already reachable through
  dependencies that are in `Cargo.lock`.
- **Put the code in a new pure-Rust crate `vuna-volumes`** with no Slint, no mpv and no C build
  scripts. We verified that `cargo check --target x86_64-pc-windows-gnu` and
  `--target aarch64-apple-darwin` work for such a crate on this Linux machine with the pinned
  1.98.1 toolchain, while `vuna-app` itself fails to cross-check here (mingw gcc is missing for a
  C build script) [V]. That is how the Windows and macOS code stays cfg-correct without hardware.
- **Effort.** Core, Linux, tests and UI glue about 4 days. Windows about 3 days. macOS about 2
  days, plus a real Mac to verify. Linux phase 2 (UDisks2 mount on click) about 2 days.

## 1. Linux

### 1.1 Options compared

| Option | Gives | Needs | Verdict |
|---|---|---|---|
| `/proc/self/mountinfo` | Mounted filesystems, mount point, fs type, source device, `ro`, major:minor | Nothing. Pollable [V] | **Primary source of truth for "mounted"** |
| sysfs `/sys/dev/block/M:N` | `removable`, `size` in 512 byte sectors, `partition`, bus via the resolved path (`/usb`, `/mmc`), dm `slaves/` | Nothing | **Use for the removable flag and capacity** |
| udev symlinks `/dev/disk/by-label`, `by-uuid` | Label (escaped as `\x20`), UUID | systemd-udev or eudev, present on any normal desktop | **Use for label and identity** |
| UDisks2 D-Bus | Everything above, plus `Drive.Removable`, `Ejectable`, `ConnectionBus`, `HintSystem`, `HintIgnore`, unmounted volumes, Mount, Unmount, Eject, PowerOff, locked LUKS | `udisksd` on the **system** bus | **Eject now; enumeration of unmounted volumes in phase 2** |
| GIO `GVolumeMonitor` | The same as GNOME's Files sees | glib and gio, which are not in our tree | Rejected (LGPL, heavy, and it talks to UDisks2 anyway) |
| libudev (`udev` 0.9.3, MIT, in `Cargo.lock`) | Netlink events, properties | `libudev-dev` at build time, so a new system dependency | Rejected; mountinfo polling covers the same need |
| `notify` / inotify on `/proc/self/mounts` | Nothing | inotify does not work on procfs | Rejected [I]. Use `poll(POLLPRI)` instead |
| `/run/media/$USER`, `/media/$USER` | Conventions of udisks and older automounters | Not guaranteed (`/mnt`, `~/mnt`, autofs) | Only as a hint to disambiguate labels, never as the filter |

**Facts behind the table**

- [V] proc(5) for `/proc/[pid]/mounts`: "Since Linux 2.6.15, this file is pollable: after opening the file for reading, a
  change in this file (i.e., a filesystem mount or unmount) causes select(2) to mark the file
  descriptor as having an exceptional condition, and poll(2) and epoll_wait(2) mark the file as
  having a priority event (POLLPRI)." <https://man7.org/linux/man-pages/man5/proc_pid_mounts.5.html>
- [I] The mountinfo page we fetched says nothing about polling. `mounts`, `mountinfo` and `mountstats`
  share one kernel poll implementation and libmount's `mnt_monitor` watches mountinfo this way, so
  polling `/proc/self/mountinfo` should behave the same. To stay on documented ground, open
  `/proc/self/mounts` for the `poll` and keep `mountinfo` for parsing; check on a real box.
- [V] mountinfo has 11 fields per line: mount ID, parent ID, major:minor, root, mount point,
  options, optional fields, a `-` separator, fs type, source, super options. The mount point uses
  octal escapes (`\040` for a space) that must be decoded.
  <https://man7.org/linux/man-pages/man5/proc_pid_mountinfo.5.html>
- [V] UDisks2 `Drive.Removable` is "a hint whether the drive and/or its media is considered
  removable by the user", `Ejectable` is an estimate, `ConnectionBus` is `usb`, `sdio` or
  `ieee1394`, and `MediaRemovable` may be overridden because USB sticks often claim non-removable
  media. <https://storaged.org/doc/udisks2-api/latest/gdbus-org.freedesktop.UDisks2.Drive.html>
- [V] `Block.IdLabel` is blank if there is no label, `Block.IdUUID` is the filesystem UUID,
  `HintSystem` marks devices needing extra permissions, `HintIgnore` means hide from users,
  `HintAuto` means "should be automatically mounted", `ReadOnly` is a plain flag.
  <https://storaged.org/doc/udisks2-api/latest/gdbus-org.freedesktop.UDisks2.Block.html>
- [V] `Filesystem.MountPoints` is `aay` (NUL-terminated byte arrays), empty when unmounted.
  `Mount({})` returns the path, "usually a sub-directory of `/run/media/$USER`". `Unmount` takes
  `force` (we never pass it).
  <https://storaged.org/doc/udisks2-api/latest/gdbus-org.freedesktop.UDisks2.Filesystem.html>
- [V] On this machine (Ubuntu udisks2 policy, `/usr/share/polkit-1/actions/org.freedesktop.UDisks2.policy`)
  `filesystem-mount`, `eject-media` and `power-off-drive` are `allow_active=yes`, while the
  `-system`, `-other-seat`, `-other-user` and `unmount-others` variants are `auth_admin_keep`.
  So mounting, ejecting and powering off a plain removable drive in the user's own active
  session never asks for a password; a `HintSystem` device or someone else's mount does.
  `udisksd` is running here and the polkit file is dated 17 Aug.
- [V] `sysinfo` 0.39.6 on Linux marks a disk removable only when a `usb-*` entry in
  `/dev/disk/by-id` resolves to its device (so SD cards in an internal reader are missed), and it
  reads `/proc/mounts`. <https://github.com/GuillaumeGomez/sysinfo/blob/master/src/unix/linux/disk.rs>

### 1.2 Recommended enumeration, no daemon

For each mountinfo line:

1. **Keep** only real block filesystems: source starts with `/dev/`, fs type in a small allow list
   (`vfat`, `exfat`, `ntfs`, `ntfs3`, `fuseblk` (ntfs-3g and exfat-fuse), `ext2/3/4`, `btrfs`,
   `xfs`, `f2fs`, `hfsplus`, `apfs` via a driver if any). **Drop** `iso9660` and `udf` (optical is
   out of scope), everything that is not `/dev/...` (network, fuse, tmpfs, squashfs), and
   `/dev/loop*` (snaps).
2. **Resolve the device.** `major:minor` gives `/sys/dev/block/M:N`, a symlink into
   `/sys/devices/...`. If it has a `partition` file, the parent directory is the disk.
   For `dm-*` devices (LUKS, LVM) follow `slaves/` to the backing disk.
3. **Removable** is true when any of these holds on the disk node: `removable` reads `1`; the
   resolved path contains `/usb` (USB hard disks and UAS enclosures report `removable=0`); or the
   path contains `/mmc` or the name starts with `mmcblk` and the bus is not the internal eMMC
   (internal eMMC has `/mmc_host/` and no `removable` flag; check that `removable=1` or the
   `type` file says `SD`). Then **exclude** mount points that are `/`, `/boot`, `/boot/efi`,
   `/home`, `/usr`, `/var`, `/nix` and anything else mounted with the same disk as `/`. [I]
   Thunderbolt or NVMe enclosures look internal to the kernel; they will not be listed in phase
   1 (UDisks2's `ConnectionBus` and `Removable` do not catch them either).
4. **Capacity** is `size` from sysfs times 512 (the partition's size). This never touches the
   volume, so a sleeping disk is not woken and a hung filesystem cannot block us. `statvfs` on the
   mount point is not used in the listing.
5. **Label** comes from `/dev/disk/by-label/*`: read the directory, decode the udev escapes
   (`\x20`), and match the symlink target's device number against `major:minor` (compare
   `rdev` of the `/dev` node, not the mounted volume). No label means the entry is named by the UI
   from a translated string plus the capacity ("Untitled volume, 32 GB"). If `by-label` is
   missing, fall back to the base name of the mount point (udisks mounts at
   `/run/media/$USER/<label>`).
6. **Identity** is `by-uuid` (FAT `XXXX-XXXX`, NTFS 16 hex, ext UUID). It stays the same when the
   stick is replugged at a new mount point, and is what per-volume settings should key on.
7. **Liveness.** A yanked stick stays in mountinfo until udisks or gvfs lazily unmounts it. Every
   snapshot therefore also checks that `/sys/dev/block/M:N` still exists and drops the volume when
   it does not. This is a `readlink`, not a `stat` of the volume.

Multiple partitions on one stick appear as separate volumes; an eject acts on the whole drive.

### 1.3 Live events

- **Fast path, no D-Bus.** A dedicated thread opens `/proc/self/mounts` (documented as pollable), and `poll`s it with
  `POLLPRI` (the crate `rustix` 1.1.5 has `rustix::event::poll` with `PollFlags::PRI` and is
  already in the tree, licence `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT`; `libc`
  works too). After each wake it re-reads from offset 0 (seek and re-read the same fd) and
  signals the worker.
- **Safety net.** The worker also wakes every 3 s. That catches the unplug that changes only
  sysfs, and any missed edge. The cost is one file read and a few `readlink` calls.
- **Why not udev netlink.** It is what UDisks2 itself uses, but it needs libudev (new system
  dependency) or hand-written netlink code, and a mount only shows up after udisks has mounted the
  volume anyway.
- **Limit.** Without a running automounter (bare i3 or sway with no udiskie, no gvfs, no KDE
  Solid) nothing is ever mounted, so phase 1 shows nothing. The volume can only be seen through
  UDisks2 (phase 2) and is then mounted on click.

### 1.4 Phase 2: UDisks2 enumeration and mount on click

- `zbus::blocking::Connection::system()`, then `org.freedesktop.DBus.ObjectManager`
  (`zbus::fdo::ObjectManagerProxy` exists in zbus 5.19.0 [V, source on disk]) at
  `/org/freedesktop/UDisks2`: `GetManagedObjects()` once, then the `InterfacesAdded` and
  `InterfacesRemoved` signals on a `MessageIterator`. Mount state changes arrive as
  `org.freedesktop.DBus.Properties.PropertiesChanged` on `.Filesystem` (`MountPoints`), so add a
  match rule with `path_namespace='/org/freedesktop/UDisks2'`.
- A plug produces a burst (drive, block, partition table, filesystem, then MountPoints), so the
  300 ms debounce is essential.
- Filter: object has `.Block` and `.Filesystem`, `HintIgnore == false`, `HintSystem == false`,
  and its `Drive` has `Removable` or `ConnectionBus` in {`usb`, `sdio`}. A locked LUKS container
  has `IdType == "crypto_LUKS"` and no `.Filesystem`; show it as "Locked" and offer nothing.
- **Should vuna mount on click?** Yes, for an entry that is present but not mounted, call
  `Filesystem.Mount({})` with no options. It is `allow_active=yes` for a non-system device
  [V, local policy]. It runs on the worker, may take seconds on NTFS, and the result path is
  opened as an ordinary folder page. It fails with a polkit error over SSH or on another seat;
  show that message rather than retrying. Never pass `fstype` or `options`.
- **zbus features.** The repo has `zbus = { version = "5", default-features = false, features =
  ["async-io", "blocking-api"] }` (`crates/vuna-app/Cargo.toml`, locked at 5.19.0, MIT) and uses
  only the session bus for the theme setting (`appearance.rs`). The system bus needs no new
  feature. The `proxy` macro is available (`zbus_macros` is not feature gated).
- Third party wrappers exist (`udisks2` 0.3.1 is **LGPL-2.1**, `dbus-udisks2` 0.3.0 last released
  2022-11) but the surface we need is about ten calls, so we write it against zbus directly.

### 1.5 Eject on Linux (needed in phase 1)

1. On the UI thread only collect the volume id. On the worker: derive the UDisks2 object path
   `/org/freedesktop/UDisks2/block_devices/<name>` from the device name (or find it by
   `Manager.GetBlockDevices` with the `device-number` option, more robust).
2. For every filesystem of the same `Drive`, `Filesystem.Unmount({})` (no `force`).
3. If the block device is an unlocked LUKS cleartext device (`Block.CryptoBackingDevice` is not
   `/`), call `Encrypted.Lock({})` on the backing block object after the unmount. Otherwise the
   cleartext dm device still exists and eject or power off can fail. [I]
4. `Drive.Eject({})` if `Ejectable`, then `Drive.PowerOff({})` if `CanPowerOff`, which is what
   file managers do for USB disks (spins the disk down and lets the user pull it).
5. Errors map to "still in use" (`org.freedesktop.UDisks2.Error.DeviceBusy`) or "not allowed"
   (polkit). Never retry with force. [I: error names from UDisks2 source, check on a real box]
- No udisksd: show a one-line message telling the user to eject from their file manager. Do not
  shell out to `umount`, which needs root or fstab entries.
- **Flatpak.** The sandbox has no `/run/media` unless the user grants `--filesystem=/run/media`
  (or `/media`, `/mnt`), and reaching UDisks2 needs `--system-talk-name=org.freedesktop.UDisks2`.
  The file chooser portal treats all files alike and cannot list drives. [I, from search results
  citing Flatpak docs and issue #2185] For a first release we treat Flatpak as unsupported for this
  feature and note the two `finish-args` in the packaging docs; mountinfo inside the sandbox only
  shows what was granted, so the list is simply empty rather than wrong. [I]

### 1.6 Filesystem particulars

- **FAT, exFAT, NTFS.** Labels are read by blkid into udev's `ID_FS_LABEL`. FAT labels are upper
  case 11 characters. exFAT and NTFS labels can hold Unicode; udev escapes them as `\xNN` bytes
  of UTF-8, so decode to bytes first and then to `String` with `from_utf8_lossy`.
- Case handling on FAT, exFAT and NTFS mounts is case-insensitive in practice, so per-folder
  settings keyed by an absolute path should compare a normalised form (see section 6).
- NTFS through `ntfs3` or `ntfs-3g` shows as `ntfs3` or `fuseblk`; both are in the allow list.

### 1.7 Linux code sketch

| Piece | Sketch | Lines |
|---|---|---|
| `linux/mountinfo.rs` | `parse(&str) -> Vec<MountEntry>` (pure), `unescape_octal` | 70 |
| `linux/sysfs.rs` | `Roots { proc_, sys, dev }` injected; `disk_of(major, minor)`, `is_removable`, `size_bytes`, `by_label(&Roots)` | 130 |
| `linux/source.rs` | `impl VolumeSource`: `snapshot()`, `wait(timeout)` via `poll(POLLPRI)` | 90 |
| `linux/udisks.rs` (eject) | `eject(&Volume) -> Result<(), EjectError>` using `zbus::blocking::Proxy` | 100 |
| `linux/udisks.rs` (phase 2) | ObjectManager snapshot and signal thread, `mount()` | 220 |

## 2. macOS

### 2.1 Enumeration

- [V] `objc2-foundation` 0.2.2 (the version `vuna-app` already uses, MIT) exposes
  `NSFileManager::mountedVolumeURLsIncludingResourceValuesForKeys_options` and the constants
  `NSURLVolumeNameKey`, `NSURLVolumeLocalizedNameKey`, `NSURLVolumeTotalCapacityKey`,
  `NSURLVolumeIsRemovableKey`, `NSURLVolumeIsEjectableKey`, `NSURLVolumeIsInternalKey`,
  `NSURLVolumeIsLocalKey`, `NSURLVolumeIsBrowsableKey`, `NSURLVolumeIsReadOnlyKey`,
  `NSURLVolumeUUIDStringKey`. `NSWorkspace::unmountAndEjectDeviceAtURL_error` and
  `NSWorkspaceDidMount/DidUnmount/WillUnmountNotification` are in `objc2-app-kit` 0.2.2.
  We compiled a spike using all of them for `aarch64-apple-darwin` with the pinned toolchain
  (type check only, never run) [V].
- Features to add to `objc2-foundation`: `NSFileManager`, `NSError`, `NSValue` (this is where
  `NSNumber` lives in 0.2.x), `NSDictionary`, `NSEnumerator` (for `NSArray::iter`),
  `NSNotification`, `NSOperation` and `block2` (only if the observer is added later). The
  ones already enabled (`NSArray`, `NSGeometry`, `NSObject`, `NSString`, `NSURL`) stay. In
  `objc2-app-kit` `NSWorkspace` is already enabled. [V, compiled]
  - `NSURLResourceKey` is `NSString`, and `NSArray::from_slice` does not accept it in
    objc2 0.5 (`NSString` is not `IsRetainable`); build the array with
    `NSArray::from_vec(vec![Retained::retain(key)..])`. [V, compile error and fix]
- **Filtering rule.** Ask for volumes with `NSVolumeEnumerationSkipHiddenVolumes`, then keep
  those with `IsLocal && IsBrowsable && (IsRemovable || IsEjectable || !IsInternal)`. Show the
  Eject button when `IsEjectable || IsRemovable`. This is the same rule `sysinfo` uses on macOS
  (`kCFURLVolumeIsEjectableKey || kCFURLVolumeIsRemovableKey || !internal`, plus skipping
  non-browsable and non-local volumes) [V, source].
  <https://github.com/GuillaumeGomez/sysinfo/blob/master/src/unix/apple/disk.rs>
  Disk images (`.dmg`) are ejectable and will show; that matches Finder's sidebar and is fine.
- **Cheap first stage.** Call `libc::getfsstat(MNT_NOWAIT)` (returns cached data and does not
  block on a stalled mount [I]) and only ask `NSURL` about mounts under `/Volumes` whose
  `f_flags` contain `MNT_LOCAL`. This avoids `NSURL` I/O on a hung SMB mount.
- `/Volumes/Macintosh HD` is a symlink to `/` and is internal; it is filtered by `IsInternal`.
- **Identity.** `NSURLVolumeUUIDStringKey` (the filesystem UUID); it survives replugging.

### 2.2 Live events

| Approach | Pros | Cons |
|---|---|---|
| Poll `getfsstat` every 2 s on the worker | No ObjC on the main thread, no run loop coupling, trivially cfg-testable | up to 2 s latency, tiny constant cost |
| `NSWorkspace.notificationCenter` `didMount/didUnmount/willUnmount` | Instant | Observer must be registered and delivered on the main run loop, which winit already runs [I]; the block is `Fn`, needs `block2` and an `NSOperationQueue` or `None` |
| DiskArbitration (`objc2-disk-arbitration` 0.3.2, `Zlib OR Apache-2.0 OR MIT`, verified on crates.io, but 0.3 line differs from the 0.2 line the app uses) | Runs on its own dispatch queue, independent of winit | New crate, C callbacks, and a second objc2 major in the tree |

**Recommendation.** Phase 1 uses only the 2 s poll. Phase 1.5 may register one
`NSWorkspaceDidMountNotification` and `DidUnmountNotification` observer from the UI thread at
start-up (`NSWorkspace::sharedWorkspace().notificationCenter()`, `addObserverForName:object:
queue:usingBlock:` with `queue = None`), whose block does nothing but set the worker's wake flag.
The observer does no NSURL work, so it cannot deadlock the main thread and cannot be wrong;
it only shortens the latency. [I: notification delivery thread is not stated in the pages we
could fetch; Apple's pages are JavaScript rendered and returned only their titles]

### 2.3 Eject

`NSWorkspace::sharedWorkspace().unmountAndEjectDeviceAtURL_error(&url)` returns
`Result<(), Retained<NSError>>`. It is synchronous [I]: call it from the worker thread, and
before that close every file vuna holds on the volume (section 5). On failure, show
`localizedDescription` (macOS names the blocking process in some cases). Never force. For a
multi-volume APFS or partitioned external disk, this ejects the physical device and unmounts its
other volumes [I]; check on a Mac and, if it does not, use DiskArbitration's `DADiskEject`.

### 2.4 Privacy (TCC) on removable volumes

What Apple's material says, and what we infer:

- [V] Removable volumes are in the "Files and Folders" privacy category (with Desktop, Documents,
  Downloads, network volumes) [V, Apple Platform Security guide, https://support.apple.com/guide/security/controlling-app-access-to-files-secddd1d86a6/1/web/1]. The Info.plist key is `NSRemovableVolumesUsageDescription`, "a
  message that tells people why the app needs access to files on a removable volume".
  <https://developer.apple.com/documentation/bundleresources/information-property-list/nsremovablevolumesusagedescription>
- [I, wording seen only in a search engine summary of Apple's pages; the fetched Apple Platform
  Security guide "Controlling app access to files in macOS" confirms only that removable volumes
  are a protected category and says nothing about user intent] "The first time your app tries to
  access a file on a removable volume without implied user consent, the system prompts the user."
  Consent is implied when the user selects the file in an Open or Save panel, drags it onto the
  app, or opens it in Finder; the app then has access "right away and any time in the future".
- [V] Apple engineer on the developer forums ("On File System Permissions"): "This system only
  displays this alert once. It remembers the user's initial choice ... This relies on your code
  having a stable code signing identity. If your code is unsigned, or signed ad hoc ... the system
  can't tell that version N+1 of your code is the same as version N, and thus you'll encounter
  excessive prompts." <https://developer.apple.com/forums/thread/678819>
  and "Filesystem privileges in an unsigned app" (thread 678816): ad hoc signing "gives TCC a
  handle ... but that handle isn't stable", and unsigned code will not even run on Apple silicon.
- [I, one unanswered forum post] A forum post (thread 655944) reports that the same app got no prompt when started
  from Finder but did when started from Terminal: TCC attributes the access to the "responsible
  process", which for a program started from a shell is the terminal app.
- [I] **Listing `/Volumes` and reading volume name and capacity do not need consent.** These
  come from `getfsstat`, `statfs` and volume attributes on the mount, and `/Volumes` itself is
  not a protected location. The prompt fires when the process first reads the volume's
  **contents** (`opendir`, `open` of a file) without implied consent. This is the behaviour
  of `df`, `mount`, and third party volume lists, but we found no Apple statement, so it is the
  first thing to test on a Mac with an ad hoc build and an unsigned-style dev build.
- [I] **Non-sandboxed, notarised, hardened-runtime apps need no entitlement** for this prompt.
  The `com.apple.security.files.*` entitlements belong to the App Sandbox (for example
  `user-selected`), and we found no removable-volume entitlement. Add
  `NSRemovableVolumesUsageDescription` to `Info.plist` anyway, with a sentence that says vuna
  reads only the folder you open. Without the key some reports say the read is silently denied
  with no prompt [I, secondary]; do not rely on that.
- **Dev builds.** A cargo-built binary is only linker or ad hoc signed [I], so each rebuild is a
  new identity and prompts again; running it under Terminal attributes the request to Terminal.
  This is a development nuisance, not a product bug. The release bundle signed with a Developer
  ID gets one prompt per user.
- **Mitigations for the product.**
  1. Open the volume's folder page from the worker thread and treat `EPERM` or `EACCES`
     ("Operation not permitted") on the first `opendir` as "needs permission", not as an empty or
     failed folder. Show a page that explains it and offers a button that opens System Settings
     at Privacy & Security, Files and Folders. [I: the URL scheme
     `x-apple.systempreferences:com.apple.preference.security?Privacy_RemovableVolumes` is
     commonly used; check it.]
  2. The prompt **blocks the `opendir` call until the user answers**, possibly for a minute
     [I]. The first listing of a removable volume on macOS must have no short timeout, and must
     run on a worker (already the rule everywhere, section 5).
  3. If the user opens a file or folder from a volume through the Open panel (`rfd`), drag and
     drop or "Open With", consent is implied and no prompt appears. Security-scoped bookmarks
     are for sandboxed apps and are not needed.

### 2.5 macOS code sketch

| Piece | Sketch | Lines |
|---|---|---|
| `macos/source.rs` | `snapshot()`: `getfsstat`, then per new mount `NSURL` keys via `resourceValuesForKeys_error`; `NSNumber` to `bool` via `downcast`; `classify(flags) -> Option<Kind>` is pure and unit tested on Linux | 120 |
| `macos/eject.rs` | `eject(url)` calling `unmountAndEjectDeviceAtURL_error` | 30 |
| Optional observer | `NSWorkspace` notification block that sets a wake flag | 40 |

## 3. Windows

### 3.1 Enumeration

- `GetLogicalDrives()` returns a bitmask of letters (`kernel32`, microseconds). Diff it against
  the previous mask each second, and only ask heavy questions about letters that appeared.
  Volumes mounted into folders and volumes with no letter are not listed in phase 1.
- `GetDriveTypeW("X:\\")` [V, docs]: `DRIVE_REMOVABLE` ("thumb drive, or flash card reader"),
  `DRIVE_FIXED` ("hard disk drive **or flash drive**"), `DRIVE_REMOTE`, `DRIVE_CDROM`. The docs
  themselves point to `SPDRP_REMOVAL_POLICY` to detect USB.
  <https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getdrivetypew>
  `sysinfo` uses `drive_type == DRIVE_REMOVABLE` only [V, source], so USB hard disks and many
  sticks are missed.
- **Reliable and simple rule.** Include when `DRIVE_REMOVABLE`. When `DRIVE_FIXED`, open
  `\\.\X:` with **desired access 0** and share read/write (no admin needed, and no data access
  [I]), `DeviceIoControl(IOCTL_STORAGE_QUERY_PROPERTY, StorageDeviceProperty)`, and read
  `STORAGE_DEVICE_DESCRIPTOR.BusType`. Include for `BusTypeUsb`, `BusTypeSd`, `BusTypeMmc` and
  `BusType1394`; the same descriptor has `RemovableMedia`. Exclude `DRIVE_CDROM`, `DRIVE_REMOTE`,
  `DRIVE_RAMDISK`. The constants `BusTypeUsb = 7`, `BusTypeSd = 12`, `BusTypeMmc = 13`,
  `BusType1394 = 4` exist in windows-sys 0.60.2 [V, source].
  - Alternatives considered: SetupAPI `SPDRP_REMOVAL_POLICY` (more calls, more code) and WMI
    (COM, slow start-up). Bus type is simplest. Thunderbolt NVMe enclosures report
    `BusTypeNvme` or `BusTypeSata` and will not be listed; a second stage using
    `CM_Get_DevNode_Registry_PropertyW(CM_DRP_REMOVAL_POLICY)` on the disk's devnode can catch
    them (`CM_REMOVAL_POLICY_EXPECT_SURPRISE_REMOVAL`) and is an easy later addition.
- **Label** `GetVolumeInformationW` (label, fs name, serial). **Capacity**
  `GetDiskFreeSpaceExW` (only the `lpTotalNumberOfBytes` out parameter, the others null) on the
  worker behind the abandon-after-3-s thread. [V, from the constants] We first considered
  `IOCTL_DISK_GET_LENGTH_INFO` and `IOCTL_STORAGE_READ_CAPACITY` on the zero-access handle, but
  the required access is bits 14 and 15 of the IOCTL code, and both decode to 1
  (`FILE_READ_ACCESS`), so they need a read handle on the volume, which is refused for a standard
  user on fixed disks [I]. `IOCTL_STORAGE_QUERY_PROPERTY` (0x2D1400), `IOCTL_STORAGE_GET_DEVICE_NUMBER`
  (0x2D1080) decode to 0 and are fine on a zero-access handle. (Eject and media-removal IOCTLs
  decode to 1, another reason to use `CM_Request_Device_EjectW`.) `GetDiskFreeSpaceExW` may walk the
  allocation bitmap on a very large exFAT volume to compute *free* space [I]; if a measurement
  shows that, fall back to the length IOCTL only for `DRIVE_REMOVABLE` volumes opened with read access.
- Both calls can take seconds on a waking or failing device, so they run only on the worker.
  A BitLocker-locked volume fails `GetVolumeInformationW` (access denied) [I]; show "Locked" and
  no open action, no prompt.
- **Identity.** `GetVolumeNameForVolumeMountPointW("X:\\")` returns `\\?\Volume{GUID}\`, plus the
  volume serial from `GetVolumeInformationW`. The GUID is kept by the mount manager [I]. Use
  `{GUID}` as the id and the serial as a second check.
- **Paths.** Use `X:\` and let `dunce` (already a dependency) strip `\\?\`.

### 3.2 Live events

- **Hidden top-level window on its own thread.** `RegisterClassW`, `CreateWindowExW` (a normal
  hidden top-level window, not `HWND_MESSAGE`), and a `GetMessageW` loop. The window procedure
  handles `WM_DEVICECHANGE` with `DBT_DEVICEARRIVAL` (0x8000), `DBT_DEVICEREMOVECOMPLETE`
  (0x8004) and, for `DBT_DEVTYP_VOLUME` in `DEV_BROADCAST_VOLUME`, `dbcv_unitmask`. It does
  nothing but signal the worker; the worker re-reads `GetLogicalDrives`. [V] the message and
  the events are documented; [I] volume events are broadcast to top-level windows without
  registration, while message-only windows do not get broadcasts.
  <https://learn.microsoft.com/en-us/windows/win32/devio/wm-devicechange>
- **Why not winit's hook.** winit 0.30.13 has `EventLoopBuilderExtWindows::with_msg_hook`
  [V, `platform/windows.rs`], but the hook is invoked from the `PeekMessageW` loop in
  `event_loop.rs` [V, line 412]. `WM_DEVICECHANGE` is a *sent* message, delivered straight to the
  window procedure, so the hook would never see it [I]. It would also need Slint's event loop
  builder. An independent window avoids both problems.
- **Alternative.** `CM_Register_Notification` (Windows 8 and later, callback on a thread-pool
  thread, no window) with `GUID_DEVINTERFACE_VOLUME` [V, docs]; it fires when the volume
  interface arrives, which can be before the drive letter is assigned, so the worker must
  retry after 500 ms. Prefer the window.
- **Poll.** `GetLogicalDrives` every 1 s regardless. It is so cheap that phase 1 could ship with
  the poll alone.

### 3.3 Eject

The plain lock, dismount, `IOCTL_STORAGE_EJECT_MEDIA` sequence needs a read and write handle on
`\\.\X:` and fails for `DRIVE_FIXED` USB disks without administrator rights [I]. Use the Plug
and Play route, which is what "Safely Remove Hardware" does:

1. `CreateFileW(\\.\X:, 0, ...)`, `IOCTL_STORAGE_GET_DEVICE_NUMBER` gives `(DeviceType, DeviceNumber)`.
2. `CM_Get_Device_Interface_ListW(GUID_DEVINTERFACE_DISK)`, open each interface path with access 0,
   compare the device number, then `CM_Get_Device_Interface_PropertyW(DEVPKEY_Device_InstanceId)`
   and `CM_Locate_DevNodeW`.
3. Climb with `CM_Get_Parent` until `CM_Get_DevNode_Status` reports `DN_REMOVABLE`.
4. `CM_Request_Device_EjectW(devnode, &mut veto, name_buf, MAX_PATH, 0)`. With a non-null name
   buffer the PnP manager shows no dialog of its own; we show ours, including the veto name
   (the program that holds the drive) [V, docs]. Callers of a non-dock device in a non-interactive
   or remote session need `SeLoadDriverPrivilege`; a normal interactive desktop session does not.
   <https://learn.microsoft.com/en-us/windows/win32/api/cfgmgr32/nf-cfgmgr32-cm_request_device_ejectw>
5. `CR_SUCCESS` means done; `CR_REMOVE_VETOED` with `PNP_VetoOutstandingOpen` and similar values
   maps to "still in use by <veto name>". This route is the one described by Uwe Sieber's
   RemoveDrive tool (parent via `CM_Get_Parent`, `DN_REMOVABLE`, then
   `CM_Request_Device_Eject`) [I, known only from search result summaries]; details need a real drive to confirm.

### 3.4 windows-sys features

`vuna-app` enables `Win32_Foundation`, `Win32_Graphics_Gdi`, `Win32_System_Com`,
`Win32_System_Ole`, `Win32_UI_Shell`, `Win32_UI_Shell_Common`, `Win32_UI_WindowsAndMessaging`
on 0.60. Needed in addition (all present in 0.60.2):

`Win32_Security` (for `CreateFileW`'s `SECURITY_ATTRIBUTES`), `Win32_Storage_FileSystem`,
`Win32_System_IO` (`DeviceIoControl`), `Win32_System_Ioctl` (IOCTL codes, `BusType*` are in
`Storage_FileSystem`), `Win32_System_WindowsProgramming` (**`DRIVE_REMOVABLE`, `DRIVE_FIXED` and
friends live here**), `Win32_System_LibraryLoader` (`GetModuleHandleW` for the window class),
`Win32_Devices_DeviceAndDriverInstallation` (all `CM_*`), `Win32_Devices_Properties`
(`DEVPKEY_Device_InstanceId`).

[V] A spike crate with exactly these features, calling `GetLogicalDrives`, `GetDriveTypeW`,
`CreateFileW`, `DeviceIoControl`, `GetVolumeInformationW`, `CM_Request_Device_EjectW`,
`CM_Get_Parent`, `CM_Get_DevNode_Status`, `CM_Locate_DevNodeW`, `CM_Get_Device_Interface_ListW`,
`CM_Register_Notification` and the `DBT_*` constants, type checks with
`cargo +1.98.1 check --target x86_64-pc-windows-gnu`. (Window creation calls such as
`CreateWindowExW` were not in the spike.)

### 3.5 Windows code sketch

| Piece | Sketch | Lines |
|---|---|---|
| `windows/drives.rs` | `snapshot()`, `bus_type(letter)`, `label_and_serial`, `total_bytes`, `volume_guid` | 130 |
| `windows/notify.rs` | hidden window thread and wndproc | 80 |
| `windows/eject.rs` | steps 1 to 5, `veto_message(PNP_VETO_TYPE)` | 150 |

## 4. Cross-platform crates and the architecture

### 4.1 Build or buy

| Crate | Version, date | Licence | Removable flag | Events | Verdict |
|---|---|---|---|---|---|
| `sysinfo` `Disks` | 0.39.6, 2026-07-09 | MIT | Linux: `usb-*` in `by-id`. Windows: `DRIVE_REMOVABLE` only. macOS: ejectable, removable, or not internal [V, source] | None | Not in `Cargo.lock`. Pulls in the whole system-info crate (`default-features = false, features = ["disk"]` trims it). Fine as a reference, wrong flag on two of three OSes, no eject, no events |
| `mountpoints` | 0.2.1, 2022-09 | MIT OR Apache-2.0 | None | None | Stale, only mount points |
| `proc-mounts` | 0.3.0, 2022-03 | MIT | None | None | Stale (about 1.5 M downloads); our parser is 70 lines and is what we must fixture-test anyway |
| `udisks2` | 0.3.1, 2026-01 | **LGPL-2.1** | UDisks2's | Signals | GPL-3.0-or-later compatible in principle, but a wrapper over an API we use ten calls of |
| `notify` | n/a | n/a | n/a | inotify does not work on `/proc` or on mount changes | Not applicable |
| `drives`, `disks` | not found maintained | | | | Not evaluated further |

**Recommendation: build.** New workspace member `crates/vuna-volumes`, dependencies all already in
`Cargo.lock`, so no new supply chain:

| Need | Crate and version | Licence |
|---|---|---|
| Linux D-Bus | `zbus` 5.19.0 (features as today) | MIT |
| Linux poll | `rustix` 1.1.5 with `event`, `fs` (or `libc` 0.2.189) | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT; MIT OR Apache-2.0 |
| Windows | `windows-sys` 0.60.2 with the features in 3.4 | MIT OR Apache-2.0 |
| macOS | `objc2` 0.5.2, `objc2-foundation` 0.2.2, `objc2-app-kit` 0.2.2, `libc` | MIT |
| Tests | `tempfile` 3.27.0 (workspace dev-dep) | MIT OR Apache-2.0 |

All are compatible with GPL-3.0-or-later. `objc2-foundation` and `objc2-app-kit` are pinned to
the 0.2 line because winit 0.30 and `vuna-app` use it; the 0.3 line (`Zlib OR Apache-2.0 OR MIT`)
is in the tree too, but mixing the two in our own code would duplicate types.

### 4.2 The trait

```rust
pub struct Volume {
    pub id: VolumeId,          // "uuid:XXXX-XXXX" (Linux, macOS), "guid:{...}" (Windows)
    pub label: Option<String>, // None means "Untitled", translated by the UI
    pub mount: PathBuf,        // where to open it
    pub capacity: Option<u64>, // bytes; None when unknown
    pub fs: String,            // "exfat", "ntfs", "apfs", ...
    pub read_only: bool,
    pub state: State,          // Ready | Locked | NotMounted (Linux phase 2)
    pub can_eject: bool,
}
pub trait VolumeSource: Send {
    /// Cheap, never touches volume contents. May take a while on a stalled device.
    fn snapshot(&mut self) -> Result<Vec<Volume>, SourceError>;
    /// Blocks until something may have changed or `timeout` passes.
    fn wait(&mut self, timeout: Duration);
    /// Asks the OS to unmount and eject; never force, never delete.
    fn eject(&self, id: &VolumeId) -> Result<(), EjectError>;
}
```

`wait` is implemented per OS: Linux `poll(POLLPRI)` on mountinfo with the timeout, Windows waits on
a `Condvar` that the window thread signals (timeout 1 s), macOS sleeps 2 s (later a `Condvar`
signalled by the observer). The generic `Worker` owns a `Box<dyn VolumeSource>`, so tests inject a
fake source with a script of snapshots.

**Worker loop:** `wait(poll)`, `snapshot()`, compare by `VolumeId` (a `BTreeMap`), if unchanged
continue; otherwise keep waiting up to 300 ms for more wake-ups (debounce, trailing edge, and a
hard cap of 1 s so a flapping device cannot starve the UI), take a final snapshot, publish. A
failed snapshot keeps the previous list and logs once.

**Poll intervals.** Linux 3 s, Windows 1 s, macOS 2 s. With events wired the poll can be
relaxed to 10 s; not needed at these costs.

### 4.3 Reaching the Slint UI

The existing pattern is a worker thread plus `slint::invoke_from_event_loop`
(`app/notify.rs::tick`, `tick_if_clean`, `app.rs:603`, `app/hover.rs:297`). Volumes are global,
not per window, like the theme (`appearance.rs`) and `windows::Shared`. So:

- `windows::Shared` owns `VolumeWatcher` (started once, after the first window exists).
- On a change the worker builds an `Arc<[VolumeRow]>` (labels already disambiguated) and calls
  `invoke_from_event_loop(move || windows::for_each_window(|w| w.apply_volumes(rows.clone())))`.
  One hop, no dirty flag needed because the worker already debounces; a generation number lets the
  UI ignore an older post that overtakes a newer one.
- The sidebar has a `VecModel<VolumeRow>`. Clicking a row calls the existing folder page opener
  (which already lists on a worker via `spawn_folder_listing`). That is the first and only moment
  the volume is read.
- Eject: the UI calls `watcher.eject(id)`, which runs `VolumeSource::eject` on a short-lived worker
  thread (it blocks) and reports back with `invoke_from_event_loop` to show a toast or dialog.
- All strings ("Devices", "Eject", "Untitled volume", "Locked", "Read only", error messages) go
  through the translation files (CLAUDE.md rule). Sizes format with the app's existing size helper.

## 5. Edge cases and recommended behaviour

| Case | Behaviour |
|---|---|
| No label | Show a translated "Untitled volume" plus capacity, for example "Untitled volume, 32 GB". Never show the device node. |
| Label collisions | Two "USB DRIVE" sticks. Windows: always "Label (X:)" like Explorer. Linux and macOS: the mount base name already differs when the OS deduplicates (`USB DRIVE1`, `USB DRIVE 1`); if the two displayed names are still equal append capacity, then the last 4 characters of the UUID. |
| Locked (LUKS, BitLocker, FileVault) | Linux: a locked LUKS container is only visible through UDisks2 (phase 2), shown as "Locked", no open action; after unlock in the desktop, the dm device is mounted and appears normally (its removable flag comes from `slaves/`). Windows: drive letter exists but `GetVolumeInformationW` fails, show "Locked". macOS: a locked FileVault or APFS-encrypted external is not mounted, so it is not listed. vuna never asks for or handles passphrases. |
| Read-only (SD write-protect, `ro` mount) | Show a small "Read only" marker from `ro` in mountinfo options, `NSURLVolumeIsReadOnlyKey`, or the `GetVolumeInformationW` flag `FILE_READ_ONLY_VOLUME`. Rename and move actions on that folder must fail with a plain message, not a panic. Thumbnails and caches live in the app's cache dir, never on the volume. |
| Optical discs | Filtered out (`iso9660`, `udf`, `DRIVE_CDROM`, `cd9660`). Must not crash if a listing of one arrives through another path. |
| Network shares | Filtered out (no `/dev/` source, `DRIVE_REMOTE`, `!IsLocal`). Not devices in this phase. |
| Unplug while a video plays | The volume's removal event finds every tab whose path is under that `mount`. Pause it, save the position (history keys on the content fingerprint, so resume works after replug), and show "The drive was removed" in the player instead of an mpv error. Do not auto-advance the queue and do not drop the tab. When the same `VolumeId` returns the tab offers "Reopen". |
| Unplug while a folder page is open | Keep the page and its already loaded cards, grey them, show a banner "The drive was removed". Cancel the running listing, thumbnail and duplicate jobs for that root. On return with the same id, offer "Reload". Never navigate the user away. |
| Replug with another mount point | `VolumeId` is the UUID/GUID, so per-volume state survives. Per-folder settings key on path today; for paths under a removable volume store `(VolumeId, path relative to the mount)` and keep the absolute path as a fallback lookup for old entries. Bookmarks and history already key on the fingerprint. |
| Path comparison | macOS APFS and Windows are case-insensitive by default, macOS stores decomposed (NFD) names, FAT, exFAT and NTFS are case-insensitive on Linux too. Compare relative paths after NFC (`icu_normalizer` is already a dependency for search) and case fold for those file systems; the on-disk path is still used for I/O. |
| Very slow or hanging media | Nothing touches a volume on the UI thread. `snapshot()` never reads contents. The worker call for the listing carries its own deadline only after the first success (see the macOS TCC prompt, which can legitimately block for a long time). Windows `GetVolumeInformationW` and Linux `statvfs` on a hung mount can block forever, which is why the Linux list uses sysfs, and every remaining call (Windows label and capacity, macOS `NSURL` keys) runs on a disposable thread the worker abandons after 3 s. |
| Eject a volume vuna is using | Before asking the OS: (1) stop every tab playing from the volume (`stop` and unload the file in mpv, which otherwise keeps it open), (2) stop the hover preview if it is from the volume, (3) cancel listing, thumbnail, search and duplicate jobs rooted there, (4) drop file watchers, (5) make sure no `rfd` dialog or the current directory points into it. Then call eject once, never with force. If the OS still refuses, show its reason (Linux "device is busy", Windows veto name, macOS `NSError`) and leave vuna's state as it was. Position is saved before step 1. |
| Eject removes several volumes | One physical disk with three partitions has three rows and one eject; the confirmation text says all volumes on the device will be unmounted. |
| Flapping device | The 300 ms debounce with a 1 s cap prevents UI churn. |
| Permission denied on open | Show a page that says so, with the macOS System Settings button. It is not an empty folder. |

## 6. Test strategy

**Design rule for testability.** Keep parsing and classification as pure functions with no
`cfg`, and compile them on every OS (only the syscall wrappers are `cfg`). Then Linux CI can unit
test Windows and macOS logic.

**Linux, without hardware and without root.**
- `Roots { proc, sys, dev }` is a struct of paths. Tests build a `tempfile::tempdir()` containing:
  a `proc/self/mountinfo` file, `sys/dev/block/8:17` as a symlink to
  `sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/host6/target6:0:0/6:0:0:0/block/sdb/sdb1`
  (real directories with `removable`, `size`, `partition` files), `dev/disk/by-label/USB\x20STICK`
  symlink to `../../sdb1`. No mount is ever created.
- Sample fixture lines (synthetic):
  ```
  61 29 8:17 / /run/media/alice/USB\040STICK rw,nosuid,nodev,relatime shared:42 - exfat /dev/sdb1 rw,fmask=0022,dmask=0022,iocharset=utf8
  62 29 8:33 / /run/media/alice/BACKUP rw,nosuid,nodev,relatime shared:43 - ntfs3 /dev/sdc1 rw,uid=1000
  63 29 179:1 / /run/media/alice/SD ro,nosuid,nodev,relatime shared:44 - vfat /dev/mmcblk0p1 ro,fmask=0022
  64 29 7:5 / /snap/core/1 ro,nodev,relatime shared:45 - squashfs /dev/loop5 ro
  65 29 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw
  ```
  Expected: rows 61 to 63 listed, 64 and 65 not; label `USB STICK`; `ro` on the third.
- Cases: no label, escaped label with a space and with UTF-8, a dm-crypt device with `slaves/`,
  a mount whose `sys` node vanished (unplug), optical `iso9660`, a network mount, an internal
  eMMC, a bind mount, duplicated mount of the same device, and octal escapes in the mount path.
- The worker, debounce and diff logic run against a `FakeSource` that returns a scripted
  sequence and a `wait` that advances a fake clock. Tests assert one UI post per burst.
- `poll(POLLPRI)`: a test can open a regular file and check that the wake plumbing (timeout path)
  works; the real wake needs a real mount, so it is **manual**.
- UDisks2 code: a test can talk to a `zbus` service we implement in the test on a private
  `dbus-daemon`; that is heavy and needs the daemon binary, so make it an ignored test and rely
  on manual checks with a real USB stick (or `udisksctl loop-setup` on a file, which is allowed
  for the desktop user via polkit [I], but is not required for CI).

**Windows and macOS, on this machine.**
- Pure functions compiled and tested on Linux: `unitmask_to_letters`, wide string trimming,
  `classify_bus_type`, `veto_message`, the macOS `classify(local, browsable, removable, ejectable,
  internal)`, the NFC and case folding helpers.
- **cfg correctness.** `cargo check -p vuna-volumes --target x86_64-pc-windows-gnu` and
  `--target aarch64-apple-darwin` work here with the pinned toolchain [V, with the spike crate].
  `xtask` should gain a `check-targets` command that runs both, and CI should run the same on
  `windows-latest` and `macos-latest` runners (including `cargo test -p vuna-volumes`, which
  runs the pure tests natively and compiles the FFI code). Keep the crate free of C build
  scripts: `cargo check -p vuna-app --target x86_64-pc-windows-gnu` fails here on a missing
  `x86_64-w64-mingw32-gcc` [V], which is why the crate split matters. `clippy` with
  `--target` for both keeps `unsafe_op_in_unsafe_fn = "deny"` honest.

**Can only be verified by hand (on real hardware).**
- Windows: USB stick (`DRIVE_REMOVABLE`), USB hard disk (`DRIVE_FIXED` plus `BusTypeUsb`), SD in
  a card reader, BitLocker To Go stick locked and unlocked, `WM_DEVICECHANGE` arrival and
  removal, eject while a file is open (veto message), eject success as a standard user, two
  partitions on one stick.
- macOS: TCC behaviour with an ad hoc build, a Developer ID build and a Terminal launch; whether
  listing needs consent; prompt blocking time; `unmountAndEjectDeviceAtURL` on a multi-volume
  disk; a `.dmg`; a network volume being excluded; hot unplug of a mounted disk.
- Linux: real USB stick and SD on GNOME (automount via gvfs and udisks), KDE (Solid), and
  sway plus udiskie; a lazy unmount after yanking; the polkit behaviour of `Unmount` and
  `Eject` for another user's mount; Flatpak with and without the two permissions; Wayland vs X11
  changes nothing here.

## 7. Effort and order

| Step | Estimate |
|---|---|
| `vuna-volumes` skeleton, trait, worker, debounce, fake source, tests | 1.5 days |
| Linux mountinfo/sysfs/by-label source, fixtures, poll thread | 1.5 days |
| Linux eject via UDisks2 | 1 day |
| UI: sidebar section, row model, folder page opening, toasts, translations | 1.5 days |
| Eject-in-use choreography (stop tabs, cancel jobs), removed-volume banners | 1.5 days |
| Windows source, window thread, eject | 3 days |
| macOS source, eject | 2 days plus a Mac session |
| Linux phase 2 (UDisks2 enumeration, mount on click) | 2 days |
| Per-folder settings keyed by `(VolumeId, relative path)` with fallback | 1 day |

Suggested order: skeleton and Linux first (the only platform that can be run here), with Windows
and macOS written against the pure tests and cross `check`, then verified on real machines before
release.

## 8. Open questions

1. Should vuna list volumes that are present but not mounted on Linux (phase 2), and mount on
   click, or only ever show what the desktop has already mounted? Plain mounted-only is simpler
   and safer, but bare window managers would show nothing.
2. On Windows, should volumes mounted into folders (no drive letter) be listed? Phase 1 says no.
3. Should Thunderbolt or USB4 NVMe enclosures, which look internal to every OS API used here,
   count as external? Needs a removal-policy or `ConnectionBus`-style second check and a
   decision about internal SSD false positives.
4. Should the sidebar show the device's free space? It needs `statvfs`, `GetDiskFreeSpaceExW`
   or NSURL available-capacity keys, which touch the volume; the current proposal shows capacity
   only, as requested.
5. Should per-folder settings really move to `(VolumeId, relative path)` for removable volumes,
   or is "path only" acceptable when the drive letter or mount point is the same?
6. Flatpak is not covered by this design beyond notes. Decide whether Flatpak is a supported
   distribution channel.
7. macOS eject of a single APFS volume on a multi-volume external disk: does it eject the whole
   disk? Needs a Mac to answer.

## Sources

- proc(5) mounts and mountinfo: <https://man7.org/linux/man-pages/man5/proc_pid_mounts.5.html>,
  <https://man7.org/linux/man-pages/man5/proc_pid_mountinfo.5.html>
- UDisks2 API: <https://storaged.org/doc/udisks2-api/latest/gdbus-org.freedesktop.UDisks2.Drive.html>,
  `...Block.html`, `...Filesystem.html`
- Local polkit policy: `/usr/share/polkit-1/actions/org.freedesktop.UDisks2.policy` (this machine)
- Flatpak notes: <https://github.com/flatpak/flatpak/issues/2185>,
  <https://docs.flatpak.org/en/latest/flatpak-command-reference.html>
- sysinfo 0.39.6 (crates.io, docs.rs `Disk`) and its sources
  `src/unix/linux/disk.rs`, `src/windows/disk.rs`, `src/unix/apple/disk.rs`
- crates.io: zbus 5.19.0 (MIT), windows-sys 0.61.2 latest / 0.60.2 locked (MIT OR Apache-2.0),
  objc2-app-kit 0.3.2 (Zlib OR Apache-2.0 OR MIT), objc2-disk-arbitration 0.3.2, udisks2 0.3.1
  (LGPL-2.1), mountpoints 0.2.1, proc-mounts 0.3.0; licences of the locked 0.2 objc2 line read
  from the crate manifests on disk
- Sources on disk (`~/.cargo/registry`): zbus 5.19.0 `src/fdo/object_manager.rs`, winit 0.30.13
  `platform/windows.rs` and `platform_impl/windows/event_loop.rs`, windows-sys 0.60.2,
  objc2-foundation 0.2.2 and objc2-app-kit 0.2.2
- Microsoft Learn: `GetDriveTypeW`, `WM_DEVICECHANGE`, `CM_Request_Device_EjectW`,
  `CM_Register_Notification`
- Apple: `NSRemovableVolumesUsageDescription`
  <https://developer.apple.com/documentation/bundleresources/information-property-list/nsremovablevolumesusagedescription>;
  developer forums "On File System Permissions" <https://developer.apple.com/forums/thread/678819>,
  "Filesystem privileges in an unsigned app" <https://developer.apple.com/forums/thread/678816>,
  "Removable Volumes access to local applications" <https://developer.apple.com/forums/thread/655944>
- Uwe Sieber's RemoveDrive approach, through search result summaries (not fetched directly)
- Our compile checks (not committed): a scratch crate checked with `cargo +1.98.1 check --target
  x86_64-pc-windows-gnu` and `--target aarch64-apple-darwin`
