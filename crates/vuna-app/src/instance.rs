//! One vuna per user: launching vuna while it is already running hands the files to the running
//! instance (opened as new tabs, D-012) and exits.
//!
//! Transport: a TCP listener on 127.0.0.1 (works the same on Windows, macOS and Linux without
//! platform-specific pipes), guarded by the same per-install token as the MCP server.
//! Message: `vuna-open <token>\n` followed by one absolute path per line, then an empty line.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

const PORT: u16 = 47812;

fn addr() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, PORT))
}

/// Tries to hand `paths` to a running vuna. Returns true if one accepted them.
pub fn forward_to_running(paths: &[PathBuf], token: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr(), Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut message = format!("vuna-open {token}\n");
    for p in paths {
        let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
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

/// Accepts files from later launches. `on_open` runs on the listener thread.
pub fn listen(token: String, on_open: impl Fn(Vec<PathBuf>) + Send + 'static) {
    let listener = match TcpListener::bind(addr()) {
        Ok(l) => l,
        Err(e) => {
            tracing::info!("single-instance listener not started: {e}");
            return;
        }
    };
    std::thread::Builder::new()
        .name("vuna-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut reader = BufReader::new(&stream);
                let mut header = String::new();
                if reader.read_line(&mut header).is_err()
                    || header.trim_end() != format!("vuna-open {token}")
                {
                    continue;
                }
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
                on_open(paths);
            }
        })
        .ok();
}
