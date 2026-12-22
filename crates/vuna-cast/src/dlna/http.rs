//! The little HTTP/1.1 client DLNA needs: a GET for the description and a POST for every SOAP
//! action, to a device on the local network by IP address. Plain `http` only, one request per
//! connection (`Connection: close`), a deadline for the whole exchange, a cap on the size of
//! the answer, and `Content-Length`, chunked and read-to-close bodies, because renderers use
//! all three. An HTTP error status is an answer, not an error: UPnP faults arrive as 500 with a
//! body that says what went wrong.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// The most that is read as an answer.
pub const MAX_BODY: usize = 1024 * 1024;
const MAX_HEAD: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HttpUrl {
    pub ip: IpAddr,
    pub port: u16,
    /// Path and query, always starting with `/`.
    pub path: String,
}

impl HttpUrl {
    /// `http://192.168.1.5:49152/desc.xml`. Only an IP address is accepted as the host: a name
    /// would need a lookup, and the devices of a LAN announce addresses.
    pub fn parse(url: &str) -> Option<HttpUrl> {
        let rest = url.trim().strip_prefix("http://")?;
        let (authority, path) = match rest.find(['/', '?']) {
            Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], rest[i..].to_string()),
            Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
            None => (rest, "/".to_string()),
        };
        let authority = authority.rsplit('@').next()?;
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, after) = v6.split_once(']')?;
            let port = match after.strip_prefix(':') {
                Some(p) => p.parse().ok()?,
                None if after.is_empty() => 80,
                None => return None,
            };
            (h, port)
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h, p.parse().ok()?),
                None => (authority, 80),
            }
        };
        Some(HttpUrl {
            ip: host.parse().ok()?,
            port,
            path,
        })
    }

    /// Resolves `reference` (as written in a description) against this URL: an absolute URL,
    /// an absolute path, or a path relative to this one.
    pub fn join(&self, reference: &str) -> Option<HttpUrl> {
        let r = reference.trim();
        if r.is_empty() {
            return Some(self.clone());
        }
        if r.starts_with("http://") {
            return HttpUrl::parse(r);
        }
        if r.contains("://") {
            return None;
        }
        if let Some(abs) = r.strip_prefix('/') {
            return Some(HttpUrl {
                path: format!("/{abs}"),
                ..self.clone()
            });
        }
        let dir = match self.path.split('?').next().unwrap_or("/").rfind('/') {
            Some(i) => &self.path[..=i],
            None => "/",
        };
        Some(HttpUrl {
            path: format!("{dir}{r}"),
            ..self.clone()
        })
    }

    pub fn addr(&self) -> SocketAddr {
        SocketAddr::new(self.ip, self.port)
    }

    fn host_header(&self) -> String {
        match self.ip {
            IpAddr::V4(ip) => format!("{ip}:{}", self.port),
            IpAddr::V6(ip) => format!("[{ip}]:{}", self.port),
        }
    }
}

impl std::fmt::Display for HttpUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "http://{}{}", self.host_header(), self.path)
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One request. `timeout` bounds the whole exchange, connecting included.
pub fn request(
    url: &HttpUrl,
    method: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
) -> io::Result<Response> {
    let deadline = Instant::now() + timeout;
    let mut tcp = TcpStream::connect_timeout(&url.addr(), timeout)?;
    tcp.set_nodelay(true).ok();
    tcp.set_write_timeout(Some(timeout))?;
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: vuna\r\n",
        url.path,
        url.host_header()
    );
    for (k, v) in headers {
        if v.contains(['\r', '\n']) {
            return Err(io::Error::other("a header holds a line break"));
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if method == "POST" || !body.is_empty() {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    tcp.write_all(head.as_bytes())?;
    tcp.write_all(body)?;
    read_response(&mut tcp, deadline, method == "HEAD")
}

struct Reader<'a> {
    tcp: &'a mut TcpStream,
    buf: Vec<u8>,
    pos: usize,
    deadline: Instant,
}

fn too_slow() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the device answered too slowly")
}

impl Reader<'_> {
    /// Reads more into the buffer. `false` at the end of the stream.
    fn fill(&mut self) -> io::Result<bool> {
        let left = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(too_slow)?;
        self.tcp.set_read_timeout(Some(left))?;
        let mut chunk = [0u8; 8192];
        loop {
            match self.tcp.read(&mut chunk) {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    if self.buf.len() + n > MAX_BODY + MAX_HEAD {
                        return Err(io::Error::other("the answer is too large"));
                    }
                    self.buf.extend_from_slice(&chunk[..n]);
                    return Ok(true);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(too_slow()),
                Err(e) => return Err(e),
            }
        }
    }

    fn line(&mut self) -> io::Result<String> {
        loop {
            if let Some(i) = self.buf[self.pos..].iter().position(|b| *b == b'\n') {
                let raw = &self.buf[self.pos..self.pos + i];
                let s = String::from_utf8_lossy(raw)
                    .trim_end_matches('\r')
                    .to_string();
                self.pos += i + 1;
                return Ok(s);
            }
            if !self.fill()? {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the answer ends early",
                ));
            }
        }
    }

    fn take(&mut self, n: usize) -> io::Result<Vec<u8>> {
        while self.buf.len() - self.pos < n {
            if !self.fill()? {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the body ends early",
                ));
            }
        }
        let out = self.buf[self.pos..self.pos + n].to_vec();
        self.pos += n;
        Ok(out)
    }

    fn rest(&mut self) -> io::Result<Vec<u8>> {
        while self.fill()? {}
        let out = self.buf[self.pos..].to_vec();
        self.pos = self.buf.len();
        Ok(out)
    }
}

fn read_response(tcp: &mut TcpStream, deadline: Instant, head_only: bool) -> io::Result<Response> {
    let mut r = Reader {
        tcp,
        buf: Vec::new(),
        pos: 0,
        deadline,
    };
    let mut status_line = r.line()?;
    // "100 Continue" is skipped.
    while status_line.split_whitespace().nth(1) == Some("100") {
        while !r.line()?.is_empty() {}
        status_line = r.line()?;
    }
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| io::Error::other("not an HTTP answer"))?;
    let mut headers = Vec::new();
    let mut total = 0;
    loop {
        let l = r.line()?;
        if l.is_empty() {
            break;
        }
        total += l.len();
        if total > MAX_HEAD {
            return Err(io::Error::other("the header is too large"));
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let get = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let chunked =
        get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = get("content-length").and_then(|v| v.parse::<usize>().ok());
    let bodyless = head_only || status == 204 || status == 304 || (100..200).contains(&status);
    let body = if bodyless {
        Vec::new()
    } else if chunked {
        let mut body = Vec::new();
        loop {
            let size_line = r.line()?;
            let size_text = size_line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_text, 16)
                .map_err(|_| io::Error::other("a bad chunk size"))?;
            if size == 0 {
                break;
            }
            if body.len() + size > MAX_BODY {
                return Err(io::Error::other("the answer is too large"));
            }
            body.extend(r.take(size)?);
            r.line()?;
        }
        body
    } else if let Some(n) = length {
        if n > MAX_BODY {
            return Err(io::Error::other("the answer is too large"));
        }
        r.take(n)?
    } else {
        let body = r.rest()?;
        if body.len() > MAX_BODY {
            return Err(io::Error::other("the answer is too large"));
        }
        body
    };
    Ok(Response {
        status,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_once(reply: &'static [u8]) -> HttpUrl {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            // The whole request is read before the answer: a socket closed with bytes still
            // unread is reset on Windows, and the client would see that instead of the answer.
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
                    let body = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if got.len() >= end + 4 + body {
                        break;
                    }
                }
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got.extend_from_slice(&buf[..n]),
                }
            }
            let _ = s.write_all(reply);
        });
        HttpUrl::parse(&format!("http://127.0.0.1:{port}/x")).unwrap()
    }

    #[test]
    fn urls_parse_and_join() {
        let u = HttpUrl::parse("http://192.168.1.5:49152/dev/desc.xml").unwrap();
        assert_eq!(u.port, 49152);
        assert_eq!(u.path, "/dev/desc.xml");
        assert_eq!(u.join("ctl").unwrap().path, "/dev/ctl");
        assert_eq!(u.join("/AVT/ctl").unwrap().path, "/AVT/ctl");
        assert_eq!(
            u.join("http://192.168.1.5:8080/z").unwrap().to_string(),
            "http://192.168.1.5:8080/z"
        );
        assert_eq!(u.join("").unwrap(), u);
        assert!(u.join("https://192.168.1.5/z").is_none());
        assert!(HttpUrl::parse("http://tv.local/desc").is_none());
        assert!(HttpUrl::parse("https://192.168.1.5/").is_none());
        let d = HttpUrl::parse("http://10.0.0.2").unwrap();
        assert_eq!((d.port, d.path.as_str()), (80, "/"));
        let q = HttpUrl::parse("http://10.0.0.2:5?a=b").unwrap();
        assert_eq!(q.path, "/?a=b");
        let v6 = HttpUrl::parse("http://[fd00::1]:8000/a").unwrap();
        assert_eq!(v6.to_string(), "http://[fd00::1]:8000/a");
    }

    #[test]
    fn content_length_chunked_and_close_delimited_bodies() {
        let t = Duration::from_secs(3);
        let a = request(
            &serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-A: b\r\n\r\nhello"),
            "GET",
            &[],
            b"",
            t,
        )
        .unwrap();
        assert_eq!(
            (a.status, a.text().as_str(), a.header("x-a")),
            (200, "hello", Some("b"))
        );
        let b = request(
            &serve_once(
                b"HTTP/1.1 500 Err\r\nTransfer-Encoding: chunked\r\n\r\n3;ext=1\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
            ),
            "POST",
            &[("A", "b")],
            b"x",
            t,
        )
        .unwrap();
        assert_eq!((b.status, b.text().as_str()), (500, "abcde"));
        let c = request(
            &serve_once(b"HTTP/1.0 200 OK\r\n\r\nuntil close"),
            "GET",
            &[],
            b"",
            t,
        )
        .unwrap();
        assert_eq!(c.text(), "until close");
    }

    #[test]
    fn a_truncated_answer_and_a_silent_device_are_errors() {
        let t = Duration::from_secs(2);
        let r = request(
            &serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort"),
            "GET",
            &[],
            b"",
            t,
        );
        assert!(r.is_err());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = HttpUrl::parse(&format!(
            "http://127.0.0.1:{}/",
            l.local_addr().unwrap().port()
        ))
        .unwrap();
        let start = Instant::now();
        let r = request(&url, "GET", &[], b"", Duration::from_millis(300));
        assert!(r.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_header_with_a_line_break_is_refused() {
        let u = HttpUrl::parse("http://127.0.0.1:9/").unwrap();
        assert!(
            request(
                &u,
                "GET",
                &[("A", "b\r\nC: d")],
                b"",
                Duration::from_secs(1)
            )
            .is_err()
        );
    }
}
