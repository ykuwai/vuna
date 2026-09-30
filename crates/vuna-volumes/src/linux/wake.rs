//! The blocking wait of the Linux source: `poll` on `/proc/self/mounts` (a mount or unmount
//! raises `POLLPRI`), on a netlink socket that receives the kernel's block device uevents (so an
//! unplug that leaves the mount table alone is seen), and on a pipe that [`Waker`](crate::Waker)
//! writes to. The wait costs nothing while nothing happens.
//!
//! The uevent socket is optional: without permission or netlink (a container) the source relies on
//! the mount table and the safety-net poll.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const NETLINK_KOBJECT_UEVENT: libc::c_int = 15;
/// The multicast group of raw kernel uevents (group 2 carries udev's processed ones).
const UEVENT_GROUP_KERNEL: u32 = 1;

pub(crate) struct Wake {
    mounts: Option<File>,
    uevents: Option<OwnedFd>,
    pipe_read: OwnedFd,
    pipe_write: Arc<OwnedFd>,
}

/// Whether a raw kernel uevent concerns a block device that could be a volume: `SUBSYSTEM=block`
/// for an add, remove or change, and not a loop, RAM or zram device (snap refreshes make many).
pub(crate) fn is_relevant_uevent(msg: &[u8]) -> bool {
    let mut block = false;
    let mut action_ok = false;
    for field in msg.split(|b| *b == 0) {
        if field == b"SUBSYSTEM=block" {
            block = true;
        } else if matches!(field, b"ACTION=add" | b"ACTION=remove" | b"ACTION=change") {
            action_ok = true;
        } else if let Some(path) = field.strip_prefix(b"DEVPATH=") {
            let path = String::from_utf8_lossy(path);
            let name = path.rsplit('/').next().unwrap_or("");
            if ["loop", "ram", "zram"].iter().any(|p| name.starts_with(p)) {
                return false;
            }
        }
    }
    block && action_ok
}

fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: `fds` is a valid array of two ints, as pipe2 requires.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
    if rc != 0 {
        return None;
    }
    // SAFETY: pipe2 succeeded, so both descriptors are open and owned by nobody else.
    Some(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn uevent_socket() -> Option<OwnedFd> {
    // SAFETY: plain socket(2) call; the result is checked.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            NETLINK_KOBJECT_UEVENT,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` is a fresh open descriptor that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: an all-zero sockaddr_nl is a valid value; the fields are set below.
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups = UEVENT_GROUP_KERNEL;
    // SAFETY: `addr` is a valid sockaddr_nl and the length passed is its size.
    let rc = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const addr).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    (rc == 0).then_some(fd)
}

impl Wake {
    /// `use_uevents` is false in tests, which must not open sockets on the real system.
    pub(crate) fn new(mounts: &Path, use_uevents: bool) -> Self {
        let (pipe_read, pipe_write) = pipe().expect("pipe2 failed");
        let mounts_file = File::open(mounts)
            .map_err(|e| {
                tracing::debug!(
                    "cannot watch {}: {e}; relying on the safety-net poll",
                    mounts.display()
                )
            })
            .ok();
        let uevents = if use_uevents {
            let s = uevent_socket();
            if s.is_none() {
                tracing::debug!(
                    "no uevent socket; relying on the mount table and the safety-net poll"
                );
            }
            s
        } else {
            None
        };
        Self {
            mounts: mounts_file,
            uevents,
            pipe_read,
            pipe_write: Arc::new(pipe_write),
        }
    }

    /// A function that makes the current or next [`wait`](Self::wait) return.
    pub(crate) fn waker(&self) -> crate::Waker {
        let fd = Arc::clone(&self.pipe_write);
        crate::Waker::new(move || {
            // SAFETY: writes one byte from a valid buffer to an open descriptor. A full pipe
            // (EAGAIN) already holds a pending wake, so the result is ignored.
            let _ = unsafe { libc::write(fd.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
        })
    }

    /// Blocks until the mount table changed, a relevant block uevent arrived, the waker fired, or
    /// `timeout` passed.
    pub(crate) fn wait(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let mut fds: Vec<libc::pollfd> = Vec::with_capacity(3);
            fds.push(libc::pollfd {
                fd: self.pipe_read.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            // Only POLLPRI: the kernel reports POLLIN for /proc/self/mounts all the time.
            let mounts_idx = self.mounts.as_ref().map(|f| {
                fds.push(libc::pollfd {
                    fd: f.as_raw_fd(),
                    events: libc::POLLPRI,
                    revents: 0,
                });
                fds.len() - 1
            });
            let uevent_idx = self.uevents.as_ref().map(|f| {
                fds.push(libc::pollfd {
                    fd: f.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
                fds.len() - 1
            });
            let ms = i32::try_from(left.as_micros().div_ceil(1000).min(i32::MAX as u128))
                .unwrap_or(i32::MAX);
            // SAFETY: `fds` is a valid array of `fds.len()` pollfd structures.
            let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
            if rc < 0 {
                // EINTR or a failure: return, the monitor takes a snapshot and waits again.
                return;
            }
            if rc == 0 {
                return;
            }
            if fds[0].revents != 0 {
                self.drain_pipe();
                return;
            }
            let mut changed = false;
            if let Some(i) = mounts_idx {
                let r = fds[i].revents;
                if r & libc::POLLNVAL != 0 {
                    self.mounts = None;
                } else if r & (libc::POLLPRI | libc::POLLERR) != 0 {
                    self.reread_mounts();
                    changed = true;
                }
            }
            if let Some(i) = uevent_idx
                && fds[i].revents != 0
            {
                changed |= self.drain_uevents();
            }
            if changed {
                return;
            }
        }
    }

    /// Reading the file from the start re-arms the change detection of `/proc/self/mounts`.
    fn reread_mounts(&mut self) {
        if let Some(f) = self.mounts.as_mut() {
            let mut sink = Vec::new();
            if f.seek(SeekFrom::Start(0)).is_err() || f.read_to_end(&mut sink).is_err() {
                self.mounts = None;
            }
        }
    }

    fn drain_pipe(&self) {
        let mut buf = [0u8; 64];
        loop {
            // SAFETY: reads at most `buf.len()` bytes into a valid buffer from an open descriptor.
            let n = unsafe {
                libc::read(
                    self.pipe_read.as_raw_fd(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                )
            };
            if n <= 0 {
                break;
            }
        }
    }

    /// Reads every queued uevent; true when one of them is relevant.
    fn drain_uevents(&mut self) -> bool {
        let Some(fd) = self.uevents.as_ref().map(AsRawFd::as_raw_fd) else {
            return false;
        };
        let mut relevant = false;
        let mut buf = vec![0u8; 8192];
        loop {
            // SAFETY: receives at most `buf.len()` bytes into a valid buffer from an open socket.
            let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    break;
                }
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                // ENOBUFS means events were dropped, which is itself a reason to look.
                relevant = true;
                if err.raw_os_error() != Some(libc::ENOBUFS) {
                    self.uevents = None;
                    break;
                }
                continue;
            }
            if n == 0 {
                break;
            }
            relevant |= is_relevant_uevent(&buf[..n as usize]);
        }
        relevant
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(parts: &[&str]) -> Vec<u8> {
        let mut v = Vec::new();
        for p in parts {
            v.extend_from_slice(p.as_bytes());
            v.push(0);
        }
        v
    }

    #[test]
    fn relevant_uevents() {
        let add = msg(&[
            "add@/devices/x/block/sdb/sdb1",
            "ACTION=add",
            "DEVPATH=/devices/x/block/sdb/sdb1",
            "SUBSYSTEM=block",
            "DEVTYPE=partition",
        ]);
        assert!(is_relevant_uevent(&add));
        let remove = msg(&[
            "remove@/x",
            "ACTION=remove",
            "DEVPATH=/devices/x/block/sdb",
            "SUBSYSTEM=block",
        ]);
        assert!(is_relevant_uevent(&remove));
        let usb = msg(&[
            "add@/x",
            "ACTION=add",
            "DEVPATH=/devices/x/usb1/1-2",
            "SUBSYSTEM=usb",
        ]);
        assert!(!is_relevant_uevent(&usb));
        let lp = msg(&[
            "change@/x",
            "ACTION=change",
            "DEVPATH=/devices/virtual/block/loop3",
            "SUBSYSTEM=block",
        ]);
        assert!(!is_relevant_uevent(&lp));
        let bind = msg(&[
            "bind@/x",
            "ACTION=bind",
            "DEVPATH=/devices/x/block/sdb",
            "SUBSYSTEM=block",
        ]);
        assert!(!is_relevant_uevent(&bind));
        assert!(!is_relevant_uevent(b"libudev\0\xfe\xed\xca\xfe"));
        assert!(!is_relevant_uevent(b""));
    }

    #[test]
    fn times_out_without_events() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mounts");
        std::fs::write(&file, "x\n").unwrap();
        let mut w = Wake::new(&file, false);
        let t = Instant::now();
        w.wait(Duration::from_millis(80));
        let e = t.elapsed();
        assert!(
            e >= Duration::from_millis(70) && e < Duration::from_secs(3),
            "{e:?}"
        );
    }

    #[test]
    fn waker_interrupts_and_latches() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mounts");
        std::fs::write(&file, "x\n").unwrap();
        let mut w = Wake::new(&file, false);
        let waker = w.waker();
        // Latched before the wait.
        waker.wake();
        let t = Instant::now();
        w.wait(Duration::from_secs(30));
        assert!(t.elapsed() < Duration::from_secs(5));
        // From another thread during the wait.
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            waker.wake();
        });
        let t = Instant::now();
        w.wait(Duration::from_secs(30));
        assert!(t.elapsed() < Duration::from_secs(5));
        h.join().unwrap();
        // The latch was consumed: the next wait really waits.
        let t = Instant::now();
        w.wait(Duration::from_millis(60));
        assert!(t.elapsed() >= Duration::from_millis(50));
    }

    #[test]
    fn a_missing_mounts_file_falls_back_to_timeouts() {
        let mut w = Wake::new(Path::new("/nonexistent-vuna-test/mounts"), false);
        let t = Instant::now();
        w.wait(Duration::from_millis(50));
        assert!(t.elapsed() >= Duration::from_millis(40));
    }
}
