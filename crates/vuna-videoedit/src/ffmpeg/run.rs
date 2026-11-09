//! Running ffmpeg and ffprobe: progress, cancel, error output.

use crate::backend::{CancelFlag, ExportError};
use crate::index::MediaIndex;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often a silent child is checked for cancel.
const POLL: Duration = Duration::from_millis(50);
/// Lines of stderr kept for the error message.
const LOG_LINES: usize = 64;

/// A command for `program` that does not flash a console window on Windows. On Unix the child
/// leads a process group of its own, so a cancel can kill it with anything it started; on Linux
/// it is also killed when the thread that starts it ends (every caller waits for its child, so
/// that only happens when vuna dies).
pub fn command(program: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new(program);
        // CREATE_NO_WINDOW
        cmd.creation_flags(0x0800_0000);
        cmd
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(program);
        cmd.process_group(0);
        #[cfg(target_os = "linux")]
        {
            let parent = std::process::id();
            // SAFETY: only async-signal-safe calls (prctl, getppid) run between fork and exec.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // vuna died before the line above: nobody would ever kill this child.
                    if libc::getppid() as u32 != parent {
                        return Err(std::io::Error::other("the parent is gone"));
                    }
                    Ok(())
                });
            }
        }
        cmd
    }
    #[cfg(not(any(unix, windows)))]
    Command::new(program)
}

/// Windows: every child joins one job object of this process that kills its members when the
/// last handle to it closes. vuna holds that handle until it exits, so a crash or a kill from
/// the Task Manager takes ffmpeg with it.
#[cfg(windows)]
mod kill_on_exit {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    /// The job's handle as a number (a raw handle is not `Sync`); 0 when it could not be made.
    fn job() -> usize {
        static JOB: OnceLock<usize> = OnceLock::new();
        *JOB.get_or_init(|| {
            // SAFETY: plain calls; the info struct lives across the call and the handle is
            // kept open for the life of the process on purpose.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return 0;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    return 0;
                }
                job as usize
            }
        })
    }

    pub(super) fn adopt(child: &Child) {
        let job = job();
        if job == 0 {
            return;
        }
        // SAFETY: both handles are valid: the job's is never closed, the child's lives as long
        // as `child`.
        let ok =
            unsafe { AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE) };
        if ok == 0 {
            tracing::debug!(
                "ffmpeg not added to the job object: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

/// stderr of a child, last [`LOG_LINES`] lines, collected by a thread so the pipe never fills.
struct LogTail(JoinHandle<VecDeque<String>>);

impl LogTail {
    fn start(stderr: impl Read + Send + 'static) -> LogTail {
        LogTail(thread::spawn(move || {
            let mut lines = VecDeque::new();
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                        if line.is_empty() {
                            continue;
                        }
                        if lines.len() == LOG_LINES {
                            lines.pop_front();
                        }
                        lines.push_back(line);
                    }
                }
            }
            lines
        }))
    }

    fn finish(self) -> String {
        let lines = self.0.join().unwrap_or_default();
        lines.into_iter().collect::<Vec<_>>().join("\n")
    }
}

/// Kills the child (on Unix its whole process group) and waits for it.
fn kill_and_wait(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: a plain syscall. The child has not been waited for, so its group id still
        // belongs to it.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn(cmd: &mut Command) -> Result<Child, ExportError> {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| ExportError::Io {
            op: "start",
            path: cmd.get_program().into(),
            source,
        })?;
    #[cfg(windows)]
    kill_on_exit::adopt(&child);
    Ok(child)
}

fn failure(status: ExitStatus, log: String) -> ExportError {
    ExportError::Ffmpeg {
        status: status.code(),
        log,
    }
}

/// Microseconds of a `out_time_us=` or `out_time_ms=` progress line (both are microseconds in
/// ffmpeg), as seconds.
fn parse_progress(line: &str) -> Option<f64> {
    let value = line
        .strip_prefix("out_time_us=")
        .or_else(|| line.strip_prefix("out_time_ms="))?;
    let us: i64 = value.trim().parse().ok()?;
    (us >= 0).then(|| us as f64 / 1e6)
}

/// Runs `cmd` (the caller added `-progress pipe:1 -nostats -loglevel error`). `on_time` gets the
/// output time in seconds whenever ffmpeg reports it. Cancel is checked at least every 100 ms;
/// a cancelled child is killed and waited for.
pub fn run_ffmpeg(
    cmd: &mut Command,
    cancel: &CancelFlag,
    on_time: &mut dyn FnMut(f64),
) -> Result<(), ExportError> {
    run_ffmpeg_watched(cmd, cancel, None, on_time)
}

/// [`run_ffmpeg`] that gives up when the output time has not moved for `stall`: a child stuck on
/// a drive that went away would otherwise never end.
pub(crate) fn run_ffmpeg_watched(
    cmd: &mut Command,
    cancel: &CancelFlag,
    stall: Option<Duration>,
    on_time: &mut dyn FnMut(f64),
) -> Result<(), ExportError> {
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let mut child = spawn(cmd)?;
    let stderr = child.stderr.take().expect("stderr is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let tail = LogTail::start(stderr);
    let (tx, rx) = mpsc::channel::<String>();
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut last = -1.0;
    let mut moved = Instant::now();
    loop {
        if cancel.is_cancelled() {
            kill_and_wait(&mut child);
            return Err(ExportError::Cancelled);
        }
        if let Some(limit) = stall
            && moved.elapsed() > limit
        {
            kill_and_wait(&mut child);
            let _ = reader.join();
            let _ = tail.finish();
            return Err(ExportError::Ffmpeg {
                status: None,
                log: format!("no progress for {} s", limit.as_secs()),
            });
        }
        match rx.recv_timeout(POLL) {
            Ok(line) => {
                if let Some(secs) = parse_progress(&line)
                    && secs != last
                {
                    last = secs;
                    moved = Instant::now();
                    on_time(secs);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = reader.join();
    let status = child.wait().map_err(|source| ExportError::Io {
        op: "wait for",
        path: cmd.get_program().into(),
        source,
    })?;
    let log = tail.finish();
    if cancel.is_cancelled() && !status.success() {
        return Err(ExportError::Cancelled);
    }
    if status.success() {
        Ok(())
    } else {
        Err(failure(status, log))
    }
}

/// Runs `cmd` and hands its stdout to `sink` in blocks as it arrives (for decoded audio).
/// Cancel is checked between blocks and at least every 100 ms while ffmpeg is quiet; a cancelled
/// child is killed and waited for.
pub fn run_stream(
    cmd: &mut Command,
    cancel: &CancelFlag,
    sink: &mut dyn FnMut(&[u8]),
) -> Result<(), ExportError> {
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let mut child = spawn(cmd)?;
    let stderr = child.stderr.take().expect("stderr is piped");
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let tail = LogTail::start(stderr);
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(8);
    let reader = thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    loop {
        if cancel.is_cancelled() {
            kill_and_wait(&mut child);
            // The reader may be blocked handing over a block: let it go before waiting for it.
            drop(rx);
            let _ = reader.join();
            let _ = tail.finish();
            return Err(ExportError::Cancelled);
        }
        match rx.recv_timeout(POLL) {
            Ok(block) => sink(&block),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = reader.join();
    let status = child.wait().map_err(|source| ExportError::Io {
        op: "wait for",
        path: cmd.get_program().into(),
        source,
    })?;
    let log = tail.finish();
    if status.success() {
        Ok(())
    } else {
        Err(failure(status, log))
    }
}

/// Runs `program args`, returns its stdout. For ffprobe. Cancel is checked at least every
/// 100 ms. A failing run is an [`ExportError::Ffmpeg`] with the end of stderr.
pub fn run_capture(
    program: &Path,
    args: &[OsString],
    cancel: &CancelFlag,
) -> Result<String, ExportError> {
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let mut cmd = command(program);
    cmd.args(args);
    let mut child = spawn(&mut cmd)?;
    let stderr = child.stderr.take().expect("stderr is piped");
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let tail = LogTail::start(stderr);
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });

    let bytes = loop {
        if cancel.is_cancelled() {
            kill_and_wait(&mut child);
            return Err(ExportError::Cancelled);
        }
        match rx.recv_timeout(POLL) {
            Ok(bytes) => break bytes,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Vec::new(),
        }
    };
    let _ = reader.join();
    let status = child.wait().map_err(|source| ExportError::Io {
        op: "wait for",
        path: program.into(),
        source,
    })?;
    let log = tail.finish();
    if !status.success() {
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        return Err(failure(status, log));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A failed probe: everything but a cancel is [`ExportError::Probe`].
pub(super) fn probe_error(e: ExportError) -> ExportError {
    match e {
        ExportError::Cancelled => e,
        ExportError::Ffmpeg { log, .. } => ExportError::Probe(log),
        other => ExportError::Probe(other.to_string()),
    }
}

/// Reads the packet index of `path` with two ffprobe runs (see [`MediaIndex::from_ffprobe`]).
/// Failures other than cancel are [`ExportError::Probe`].
pub(super) fn probe_index(
    ffprobe: &Path,
    path: &Path,
    cancel: &CancelFlag,
) -> Result<MediaIndex, ExportError> {
    let show = super::probe_args(
        &[
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            "-of",
            "json",
        ],
        path,
    );
    let json = run_capture(ffprobe, &show, cancel).map_err(probe_error)?;
    let packets = super::probe_args(
        &[
            "-v",
            "error",
            "-show_entries",
            "packet=stream_index,pts,dts,duration,size,pos,flags",
            "-of",
            "compact=p=0",
        ],
        path,
    );
    let packets = run_capture(ffprobe, &packets, cancel).map_err(probe_error)?;
    MediaIndex::from_ffprobe(&json, &packets).map_err(|e| ExportError::Probe(e.to_string()))
}

/// Runs a short tool command (a capability check) and returns stdout and stderr joined, or
/// `None` when it could not run.
pub(super) fn run_quick(program: &Path, args: &[&str]) -> Option<String> {
    let out = command(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Some(text)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = command(Path::new("sh"));
        c.args(["-c", script]);
        c
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_stops_moving_is_given_up() {
        let started = Instant::now();
        let err = run_ffmpeg_watched(
            &mut sh("echo out_time_us=1000000; sleep 30"),
            &CancelFlag::new(),
            Some(Duration::from_millis(300)),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(
            matches!(err, ExportError::Ffmpeg { status: None, .. }),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn progress_lines() {
        assert_eq!(parse_progress("out_time_us=1500000"), Some(1.5));
        assert_eq!(parse_progress("out_time_ms=2000000"), Some(2.0));
        assert_eq!(parse_progress("out_time_us=N/A"), None);
        assert_eq!(parse_progress("out_time_us=-5"), None);
        assert_eq!(parse_progress("progress=end"), None);
    }

    #[test]
    fn reports_progress_and_success() {
        let mut seen = Vec::new();
        let mut cmd = sh("echo out_time_us=1000000; echo out_time_us=2000000; echo progress=end");
        run_ffmpeg(&mut cmd, &CancelFlag::new(), &mut |s| seen.push(s)).unwrap();
        assert_eq!(seen, [1.0, 2.0]);
    }

    #[test]
    fn failure_carries_the_last_stderr_lines() {
        let mut cmd = sh("i=0; while [ $i -lt 100 ]; do echo line$i >&2; i=$((i+1)); done; exit 3");
        let err = run_ffmpeg(&mut cmd, &CancelFlag::new(), &mut |_| {}).unwrap_err();
        match err {
            ExportError::Ffmpeg { status, log } => {
                assert_eq!(status, Some(3));
                assert_eq!(log.lines().count(), LOG_LINES);
                assert!(log.ends_with("line99"));
                assert!(!log.contains("line0\n"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_stream_cancelled_while_its_reader_waits_to_hand_over_stops() {
        // The reader fills the channel while the sink is slow; then the read is cancelled.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let cancel = CancelFlag::new();
            let mut first = true;
            let mut cmd = sh("exec cat /dev/zero");
            let r = run_stream(&mut cmd, &cancel, &mut |_| {
                if first {
                    first = false;
                    thread::sleep(Duration::from_millis(300));
                    cancel.cancel();
                }
            });
            let _ = done_tx.send(matches!(r, Err(ExportError::Cancelled)));
        });
        let cancelled = done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the cancelled read never returned");
        assert!(cancelled);
    }

    #[test]
    fn a_silent_child_can_be_cancelled() {
        let cancel = CancelFlag::new();
        let c2 = cancel.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            c2.cancel();
        });
        let start = Instant::now();
        let mut cmd = sh("exec sleep 30");
        let err = run_ffmpeg(&mut cmd, &cancel, &mut |_| {}).unwrap_err();
        t.join().unwrap();
        assert!(matches!(err, ExportError::Cancelled));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn capture_returns_stdout_and_cancels() {
        let args: Vec<OsString> = vec!["-c".into(), "echo hello".into()];
        let out = run_capture(Path::new("sh"), &args, &CancelFlag::new()).unwrap();
        assert_eq!(out.trim(), "hello");
        let cancel = CancelFlag::new();
        cancel.cancel();
        let args: Vec<OsString> = vec!["-c".into(), "exec sleep 30".into()];
        assert!(matches!(
            run_capture(Path::new("sh"), &args, &cancel),
            Err(ExportError::Cancelled)
        ));
        let c2 = CancelFlag::new();
        let c3 = c2.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            c3.cancel();
        });
        let args: Vec<OsString> = vec!["-c".into(), "exec sleep 30".into()];
        assert!(matches!(
            run_capture(Path::new("sh"), &args, &c2),
            Err(ExportError::Cancelled)
        ));
        t.join().unwrap();
    }

    #[test]
    fn capture_failure_is_an_error() {
        let args: Vec<OsString> = vec!["-c".into(), "echo bad >&2; exit 2".into()];
        match run_capture(Path::new("sh"), &args, &CancelFlag::new()) {
            Err(ExportError::Ffmpeg { status, log }) => {
                assert_eq!(status, Some(2));
                assert_eq!(log, "bad");
            }
            other => panic!("{other:?}"),
        }
    }
}
