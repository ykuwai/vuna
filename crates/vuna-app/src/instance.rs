//! One vuna per user: launching vuna while it is already running hands the files to the running
//! instance (opened as new tabs of the window used last, D-012, or in a new window with
//! `--new-window`, D-062) and exits.
//!
//! Transport: a TCP listener on 127.0.0.1 (works the same on Windows, macOS and Linux without
//! platform-specific pipes), guarded by the same per-install token as the MCP server.
//! Message: `vuna-open <token>\n` (or `vuna-open <token> new-window\n`) followed by one absolute
//! path per line, then an empty line.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

const PORT: u16 = 47812;

/// `VUNA_INSTANCE_PORT` moves it, for a second vuna that must not meet the first.
fn addr() -> SocketAddr {
    let port = std::env::var("VUNA_INSTANCE_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(PORT);
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// Tries to hand `paths` to a running vuna. Returns true if one accepted them.
pub fn forward_to_running(paths: &[PathBuf], new_window: bool, token: &str) -> bool {
    forward_to(addr(), paths, new_window, token)
}

fn forward_to(addr: SocketAddr, paths: &[PathBuf], new_window: bool, token: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut message = header(token, new_window);
    message.push('\n');
    for p in paths {
        let abs = crate::folder::canonical(p);
        message.push_str(&abs.to_string_lossy());
        message.push('\n');
    }
    message.push('\n');
    if stream.write_all(message.as_bytes()).is_err() {
        return false;
    }
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).is_ok() && reply.trim() == "ok"
}

/// The first line of a message.
fn header(token: &str, new_window: bool) -> String {
    if new_window {
        format!("vuna-open {token} new-window")
    } else {
        format!("vuna-open {token}")
    }
}

/// Accepts files from later launches. `on_open` runs on the listener thread, with the files and
/// whether they asked for a new window.
pub fn listen(token: String, on_open: impl Fn(Vec<PathBuf>, bool) + Send + 'static) {
    listen_on(addr(), token, on_open);
}

/// Returns whether the listener thread runs. When the port is taken (another vuna with another
/// token, or an unrelated program) nothing is started and this vuna simply runs on its own.
fn listen_on(
    addr: SocketAddr,
    token: String,
    on_open: impl Fn(Vec<PathBuf>, bool) + Send + 'static,
) -> bool {
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            tracing::info!("single-instance listener not started: {e}");
            return false;
        }
    };
    crate::spawn::named("vuna-instance", move || {
        for stream in listener.incoming() {
            // A failing accept (out of file descriptors, say) must not turn into a busy loop.
            let Ok(stream) = stream else {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut reader = BufReader::new(&stream);
            let mut first = String::new();
            if reader.read_line(&mut first).is_err() {
                continue;
            }
            let new_window = match first.trim_end() {
                line if line == header(&token, false) => false,
                line if line == header(&token, true) => true,
                _ => continue,
            };
            let mut paths = Vec::new();
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
                let p = line.trim_end_matches(['\r', '\n']);
                if p.is_empty() {
                    break;
                }
                paths.push(PathBuf::from(p));
                line.clear();
            }
            let _ = (&stream).write_all(b"ok\n");
            on_open(paths, new_window);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    fn free_addr() -> (TcpListener, SocketAddr) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let a = l.local_addr().unwrap();
        (l, a)
    }

    /// Another vuna (or any program) holds the port: no thread, no loop, and the caller goes on.
    #[test]
    fn taken_port_returns_at_once_without_a_listener() {
        let (_holder, taken) = free_addr();
        let started = Instant::now();
        assert!(!listen_on(taken, "t".into(), |_, _| panic!(
            "no files expected"
        )));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// A running vuna with another token (another HOME) does not take the files, and the
    /// launcher gives up promptly so it can start on its own.
    #[test]
    fn other_token_is_refused_quickly() {
        let (probe, addr) = free_addr();
        drop(probe);
        let (tx, rx) = mpsc::channel();
        assert!(listen_on(addr, "mine".into(), move |p, w| {
            let _ = tx.send((p, w));
        }));
        let started = Instant::now();
        assert!(!forward_to(
            addr,
            &[PathBuf::from("/x/a.mp4")],
            false,
            "theirs"
        ));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(rx.try_recv().is_err());
        // The same token is accepted, with the window flag.
        assert!(forward_to(addr, &[PathBuf::from("/x/a.mp4")], true, "mine"));
        let (paths, new_window) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(new_window);
        assert_eq!(paths.len(), 1);
    }
}
