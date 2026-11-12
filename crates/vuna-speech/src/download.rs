//! Downloading a model file: resumable, cancellable, checked against its SHA-256.
//!
//! The file grows as `<name>.part` beside where it will be. A download that stops (cancelled, the
//! network gone, vuna quit) leaves the part, and the next one asks the server for the rest
//! (`Range`). Only a complete file whose SHA-256 is the one listed for it is renamed into place; a
//! file that does not match is deleted.

use crate::catalog::Model;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::Duration;
use vuna_videoedit::backend::CancelFlag;

/// How many times a dropped connection is picked up again before giving up.
const ATTEMPTS: usize = 3;
const BLOCK: usize = 256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("cancelled")]
    Cancelled,
    #[error("the download failed: {0}")]
    Network(String),
    #[error("the downloaded file is not the model (checksum mismatch)")]
    Checksum,
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// The half-done download of `path`.
pub fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

/// The files being downloaded now, in this process: one writer for a `.part` at a time.
static BUSY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static FREED: Condvar = Condvar::new();

/// The right to write one file, given back when dropped.
struct Claim(PathBuf);

impl Drop for Claim {
    fn drop(&mut self) {
        let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        busy.retain(|p| p != &self.0);
        FREED.notify_all();
    }
}

/// Waits until nobody else downloads `dest` (or the wait is cancelled), then takes it.
fn claim(dest: &Path, cancel: &CancelFlag) -> Result<Claim, DownloadError> {
    let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    while busy.iter().any(|p| p == dest) {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        busy = FREED
            .wait_timeout(busy, Duration::from_millis(100))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    busy.push(dest.to_path_buf());
    Ok(Claim(dest.to_path_buf()))
}

/// `model` is being downloaded into `dir` now (by any thread of this process).
pub fn is_downloading(model: &Model, dir: &Path) -> bool {
    let dest = model.path_in(dir);
    BUSY.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|p| p == &dest)
}

/// Downloads `model` into `dir` (created when missing) and returns the file's path. `progress`
/// hears the bytes there are and the bytes there will be, often. A model already there is not
/// downloaded again; one that another thread is downloading is waited for (and then used).
pub fn download(
    model: &Model,
    dir: &Path,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, DownloadError> {
    let dest = model.path_in(dir);
    if model.is_downloaded(dir) {
        return Ok(dest);
    }
    let _claim = claim(&dest, cancel)?;
    if model.is_downloaded(dir) {
        return Ok(dest);
    }
    fs::create_dir_all(dir)?;
    fetch(
        &model.url(),
        &dest,
        model.size,
        model.sha256,
        cancel,
        progress,
    )?;
    Ok(dest)
}

/// [`download`] for any URL (the tests serve their own).
pub(crate) fn fetch(
    url: &str,
    dest: &Path,
    size: u64,
    sha256: &str,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), DownloadError> {
    let part = part_path(dest);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .user_agent(concat!("vuna/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();

    let mut last_error = None;
    for _ in 0..ATTEMPTS {
        match attempt(&agent, url, &part, size, cancel, progress) {
            Ok(()) => {
                last_error = None;
                break;
            }
            Err(DownloadError::Network(e)) => {
                tracing::info!("model download interrupted, trying again: {e}");
                last_error = Some(DownloadError::Network(e));
            }
            Err(e) => return Err(e),
        }
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
    }
    if let Some(e) = last_error {
        return Err(e);
    }
    if cancel.is_cancelled() {
        return Err(DownloadError::Cancelled);
    }
    if fs::metadata(&part)?.len() != size || hash_file(&part, cancel)? != sha256 {
        let _ = fs::remove_file(&part);
        return Err(DownloadError::Checksum);
    }
    fs::rename(&part, dest)?;
    Ok(())
}

/// One request for what the part lacks; appends it.
fn attempt(
    agent: &ureq::Agent,
    url: &str,
    part: &Path,
    size: u64,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), DownloadError> {
    let mut have = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if have > size {
        fs::remove_file(part)?;
        have = 0;
    }
    if have == size {
        return Ok(());
    }
    progress(have, size);
    let mut request = agent.get(url);
    if have > 0 {
        request = request.header("Range", &format!("bytes={have}-"));
    }
    let response = match request.call() {
        Ok(r) => r,
        // The part is longer than the file the server has now: start over.
        Err(ureq::Error::StatusCode(416)) => {
            fs::remove_file(part)?;
            return Err(DownloadError::Network("range not satisfiable".into()));
        }
        Err(ureq::Error::StatusCode(code)) => {
            return Err(DownloadError::Network(format!("HTTP {code}")));
        }
        Err(e) => return Err(DownloadError::Network(e.to_string())),
    };
    // 200 to a ranged request: the server sends the whole file, so the part starts again.
    let resumed = have > 0 && response.status().as_u16() == 206;
    let mut file = if resumed {
        OpenOptions::new().append(true).open(part)?
    } else {
        have = 0;
        File::create(part)?
    };
    let mut body = response
        .into_body()
        .into_with_config()
        .limit(u64::MAX)
        .reader();
    let mut buf = vec![0u8; BLOCK];
    loop {
        if cancel.is_cancelled() {
            file.flush()?;
            return Err(DownloadError::Cancelled);
        }
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                file.flush()?;
                return Err(DownloadError::Network(e.to_string()));
            }
        };
        file.write_all(&buf[..n])?;
        have += n as u64;
        progress(have.min(size), size);
        if have > size {
            break;
        }
    }
    file.flush()?;
    if have < size {
        return Err(DownloadError::Network("the connection ended early".into()));
    }
    Ok(())
}

/// The SHA-256 of a file, in lower-case hex.
fn hash_file(path: &Path, cancel: &CancelFlag) -> Result<String, DownloadError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Serves `body` on loopback for `requests` requests, honouring `Range: bytes=N-`.
    fn serve(body: Vec<u8>, requests: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(requests) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut from = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        from = v.trim().trim_end_matches('-').parse().unwrap();
                    }
                }
                let rest = &body[from..];
                let status = if from > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    rest.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(rest).unwrap();
            }
        });
        format!("http://{addr}/model.bin")
    }

    #[test]
    fn a_second_writer_waits_for_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        let first = claim(&dest, &CancelFlag::new()).unwrap();
        let other = dest.clone();
        let waiter = std::thread::spawn(move || {
            let cancel = CancelFlag::new();
            let started = std::time::Instant::now();
            let _second = claim(&other, &cancel).unwrap();
            started.elapsed()
        });
        std::thread::sleep(Duration::from_millis(300));
        drop(first);
        assert!(waiter.join().unwrap() >= Duration::from_millis(250));
        // A cancelled wait gives up.
        let _held = claim(&dest, &CancelFlag::new()).unwrap();
        let cancel = CancelFlag::new();
        cancel.cancel();
        assert!(matches!(
            claim(&dest, &cancel),
            Err(DownloadError::Cancelled)
        ));
    }

    #[test]
    fn a_download_is_checked_and_renamed_into_place() {
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let url = serve(body.clone(), 1);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        let mut seen = 0;
        fetch(
            &url,
            &dest,
            body.len() as u64,
            &sha(&body),
            &CancelFlag::new(),
            &mut |have, _| seen = have,
        )
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body);
        assert_eq!(seen, body.len() as u64);
        assert!(!part_path(&dest).exists());
    }

    #[test]
    fn a_part_is_resumed_with_a_range() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 13) as u8).collect();
        let url = serve(body.clone(), 1);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        fs::write(part_path(&dest), &body[..70_000]).unwrap();
        fetch(
            &url,
            &dest,
            body.len() as u64,
            &sha(&body),
            &CancelFlag::new(),
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body);
    }

    #[test]
    fn a_wrong_checksum_deletes_the_file() {
        let body = vec![7u8; 1000];
        let url = serve(body.clone(), 1);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        let err = fetch(
            &url,
            &dest,
            1000,
            &sha(b"something else"),
            &CancelFlag::new(),
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, DownloadError::Checksum));
        assert!(!dest.exists());
        assert!(!part_path(&dest).exists());
    }

    #[test]
    fn a_cancelled_download_keeps_its_part() {
        let body = vec![1u8; 2_000_000];
        let url = serve(body.clone(), 1);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.bin");
        let cancel = CancelFlag::new();
        let c = cancel.clone();
        let err = fetch(
            &url,
            &dest,
            2_000_000,
            &sha(&body),
            &cancel,
            &mut |have, _| {
                if have > 0 {
                    c.cancel();
                }
            },
        )
        .unwrap_err();
        assert!(matches!(err, DownloadError::Cancelled));
        assert!(!dest.exists());
        assert!(part_path(&dest).exists());
    }
}
