//! One vuna per user: launching vuna while it is already running hands the files to the running
//! instance (opened as new tabs of the window used last, D-012, or in a new window with
//! `--new-window`, D-062) and exits.
//!
//! Transport: a TCP listener on 127.0.0.1 (works the same on Windows, macOS and Linux without
//! platform-specific pipes), guarded by the same per-install token as the MCP server.
//! Message: `vuna-open <token>\n` (or `vuna-open <token> new-window\n`) followed by one absolute
//! path per line, then an empty line. The first line may end in ` activate=<desktop token>`
//! (`activation`), which vuna before 0.1.2 refuses: the launcher then asks again without it.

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

/// What a later launch hands over.
#[derive(Debug, Default, PartialEq)]
pub struct Handoff {
    pub paths: Vec<PathBuf>,
    /// They asked for a new window.
    pub new_window: bool,
    /// The desktop's token of that launch, for the window that comes to the front.
    pub activation: Option<String>,
}

/// Tries to hand `paths` to a running vuna. Returns true if one accepted them.
pub fn forward_to_running(
    paths: &[PathBuf],
    new_window: bool,
    token: &str,
    activation: Option<&str>,
) -> bool {
    let first = header(token, new_window);
    activation.is_some_and(|a| forward_to(addr(), paths, &format!("{first}{ACTIVATE}{a}")))
        || forward_to(addr(), paths, &first)
}

fn forward_to(addr: SocketAddr, paths: &[PathBuf], first: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut message = first.to_string();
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

const ACTIVATE: &str = " activate=";

/// The first line of a message, without the desktop's token.
fn header(token: &str, new_window: bool) -> String {
    if new_window {
        format!("vuna-open {token} new-window")
    } else {
        format!("vuna-open {token}")
    }
}

/// Accepts files from later launches. `on_open` runs on the listener thread.
pub fn listen(token: String, on_open: impl Fn(Handoff) + Send + 'static) {
    listen_on(addr(), token, on_open);
}

/// Returns whether the listener thread runs. When the port is taken (another vuna with another
/// token, or an unrelated program) nothing is started and this vuna simply runs on its own.
fn listen_on(addr: SocketAddr, token: String, on_open: impl Fn(Handoff) + Send + 'static) -> bool {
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
            let first = first.trim_end_matches(['\r', '\n']);
            let (first, activation) = match first.split_once(ACTIVATE) {
                Some((first, a)) => (first, Some(a.to_string())),
                None => (first, None),
            };
            let new_window = match first {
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
            on_open(Handoff {
                paths,
                new_window,
                activation,
            });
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
        assert!(!listen_on(taken, "t".into(), |_| panic!(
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
        assert!(listen_on(addr, "mine".into(), move |files| {
            let _ = tx.send(files);
        }));
        let started = Instant::now();
        assert!(!forward_to(
            addr,
            &[PathBuf::from("/x/a.mp4")],
            &header("theirs", false)
        ));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(rx.try_recv().is_err());
        // The same token is accepted, with the window flag.
        let first = header("mine", true);
        assert!(forward_to(addr, &[PathBuf::from("/x/a.mp4")], &first));
        let files = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(files.new_window);
        assert_eq!(files.paths.len(), 1);
        assert_eq!(files.activation, None);
        // And with the desktop's token, which may hold a space.
        let first = format!("{first}{ACTIVATE}gnome shell/7_TIME1");
        assert!(forward_to(addr, &[], &first));
        let files = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(files.new_window);
        assert_eq!(files.activation.as_deref(), Some("gnome shell/7_TIME1"));
    }
}
