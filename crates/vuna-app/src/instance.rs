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

fn addr() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, PORT))
}

/// Tries to hand `paths` to a running vuna. Returns true if one accepted them.
pub fn forward_to_running(paths: &[PathBuf], new_window: bool, token: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr(), Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut message = header(token, new_window);
    message.push('\n');
    for p in paths {
        let abs = dunce::canonicalize(p).unwrap_or_else(|_| p.clone());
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
    let listener = match TcpListener::bind(addr()) {
        Ok(l) => l,
        Err(e) => {
            tracing::info!("single-instance listener not started: {e}");
            return;
        }
    };
    let spawned = std::thread::Builder::new()
        .name("vuna-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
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
        });
    if let Err(e) = spawned {
        tracing::warn!("single-instance thread not started: {e}");
    }
}
