//! HTTPS through the run's network broker (ADR-0151): the program has no TCP connect of its own
//! (Landlock), so it asks the host's broker on `Request.broker` for `host:443` with a C11
//! `BrokerRequest` line and gets the connected socket by `SCM_RIGHTS`; TLS is rustls with ring
//! and the bundled web roots. One request per connection (`Connection: close`), read to its end.

use std::io::{self, IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::net::TcpStream;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use paseka_contracts::generated::c11::{BrokerReply, BrokerRequest};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
use rustls::pki_types::ServerName;

/// The longest a connection may wait to read or write.
pub const TIMEOUT: Duration = Duration::from_secs(15);
/// The most bytes of one response, head included.
pub const MAX_RESPONSE: usize = 16 * 1024 * 1024;

/// One HTTP response: its status and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The status code.
    pub status: u16,
    /// The body, de-chunked.
    pub body: Vec<u8>,
}

/// What the sync needs from the network: one HTTPS request to `host` (port 443).
pub trait Https {
    /// Sends `method` `path` (with its query) to `host` with `headers` and an empty body, and
    /// answers the response.
    ///
    /// # Errors
    /// The broker refused the host, the connection or TLS failed, or the response is not HTTP.
    fn request(
        &mut self,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<Reply, String>;
}

/// The run's broker and the TLS configuration.
pub struct Broker {
    stream: UnixStream,
    tls: Arc<rustls::ClientConfig>,
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Broker").finish_non_exhaustive()
    }
}

impl Broker {
    /// Connects to the broker socket `path` of the request.
    ///
    /// # Errors
    /// The socket cannot be reached, or TLS cannot be configured.
    pub fn connect(path: &str) -> Result<Self, String> {
        let stream = UnixStream::connect(path).map_err(|e| format!("broker {path}: {e}"))?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("tls: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            stream,
            tls: Arc::new(tls),
        })
    }

    /// The connected socket for `entry` (`host:port`), or the broker's reason.
    fn socket(&self, entry: &str) -> Result<TcpStream, String> {
        let request = BrokerRequest {
            connect: entry.to_owned(),
        };
        let mut line = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
        line.push(b'\n');
        (&self.stream)
            .write_all(&line)
            .map_err(|e| format!("broker write: {e}"))?;
        let (mut reply, mut fd): (Vec<u8>, Option<OwnedFd>) = (Vec::new(), None);
        while !reply.ends_with(b"\n") {
            let mut buf = [0u8; 256];
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let got = rustix::net::recvmsg(
                &self.stream,
                &mut [IoSliceMut::new(&mut buf)],
                &mut control,
                RecvFlags::CMSG_CLOEXEC,
            )
            .map_err(|e| format!("broker recvmsg: {e}"))?;
            if got.bytes == 0 {
                return Err("the broker closed".to_owned());
            }
            reply.extend_from_slice(&buf[..got.bytes]);
            for message in control.drain() {
                if let RecvAncillaryMessage::ScmRights(mut rights) = message {
                    fd = fd.or_else(|| rights.next());
                }
            }
            if reply.len() > 4096 {
                return Err("the broker's reply is too long".to_owned());
            }
        }
        reply.pop();
        let answer: BrokerReply = serde_json::from_slice(&reply)
            .map_err(|e| format!("the broker's reply is not C11: {e}"))?;
        match (answer.ok, answer.error, fd) {
            (Some(_), _, Some(fd)) => Ok(TcpStream::from(fd)),
            (_, Some(code), _) => Err(format!("broker: {} {entry}", code.as_str())),
            _ => Err(format!("broker: no socket for {entry}")),
        }
    }
}

impl Https for Broker {
    fn request(
        &mut self,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Result<Reply, String> {
        let head = request_head(method, host, path, headers)?;
        let tcp = self.socket(&format!("{host}:443"))?;
        tcp.set_read_timeout(Some(TIMEOUT))
            .and_then(|()| tcp.set_write_timeout(Some(TIMEOUT)))
            .map_err(|e| format!("socket: {e}"))?;
        let name = ServerName::try_from(host.to_owned()).map_err(|e| format!("tls {host}: {e}"))?;
        let conn = rustls::ClientConnection::new(Arc::clone(&self.tls), name)
            .map_err(|e| format!("tls {host}: {e}"))?;
        let mut tls = rustls::StreamOwned::new(conn, tcp);
        tls.write_all(head.as_bytes())
            .and_then(|()| tls.flush())
            .map_err(|e| format!("{host}: {e}"))?;
        let raw = read_to_end(&mut tls).map_err(|e| format!("{host}: {e}"))?;
        parse(&raw)
    }
}

/// The request's head: a header value or the path with a line break is refused, so a key from
/// the stash cannot add a header.
///
/// # Errors
/// A line break in the path or a header.
pub fn request_head(
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<String, String> {
    let bad = |s: &str| s.contains(['\r', '\n']);
    if bad(path) || bad(host) || headers.iter().any(|(k, v)| bad(k) || bad(v)) {
        return Err("a line break in the request".to_owned());
    }
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nAccept-Encoding: identity\r\nUser-Agent: paseka-plugin-garmin\r\n"
    );
    if method == "POST" {
        head.push_str("Content-Length: 0\r\n");
    }
    for (key, value) in headers {
        head.push_str(key);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    Ok(head)
}

/// Everything `stream` sends until it closes, at most [`MAX_RESPONSE`] bytes. A close without
/// TLS's `close_notify` after some bytes ends the response, as servers that close at once do.
fn read_to_end(stream: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > MAX_RESPONSE {
                    return Err(io::Error::other("the response is over 16 MiB"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && !out.is_empty() => {
                return Ok(out);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// The status and body of a whole HTTP/1.1 response.
///
/// # Errors
/// No status line, no end of the head, or a malformed chunk.
pub fn parse(raw: &[u8]) -> Result<Reply, String> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("the response has no end of its head")?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("the response has no status line")?;
    let (mut chunked, mut length) = (false, None);
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
        if key == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        } else if key == "content-length" {
            length = value.parse::<usize>().ok();
        }
    }
    let rest = &raw[end + 4..];
    let body = if chunked {
        dechunk(rest)?
    } else if let Some(n) = length {
        rest.get(..n)
            .ok_or("the body is shorter than its length")?
            .to_vec()
    } else {
        rest.to_vec()
    };
    Ok(Reply { status, body })
}

/// The body of a chunked transfer.
fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("a chunk without its size line")?;
        let size_text = String::from_utf8_lossy(&rest[..eol]);
        let size_text = size_text.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| format!("a chunk size {size_text:?} is not hex"))?;
        rest = &rest[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        let chunk = rest.get(..size).ok_or("a chunk is cut short")?;
        out.extend_from_slice(chunk);
        rest = rest.get(size + 2..).ok_or("a chunk without its line end")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_response_with_a_length_or_chunks_parses() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX: y\r\n\r\nhelloEXTRA";
        assert_eq!(
            parse(plain).unwrap(),
            Reply {
                status: 200,
                body: b"hello".to_vec()
            }
        );
        let chunked =
            b"HTTP/1.1 401 Unauthorized\r\ntransfer-encoding: chunked\r\n\r\n4\r\nWiki\r\n5;x=1\r\npedia\r\n0\r\n\r\n";
        let reply = parse(chunked).unwrap();
        assert_eq!((reply.status, reply.body), (401, b"Wikipedia".to_vec()));
        let to_close = b"HTTP/1.1 204 No Content\r\n\r\n";
        assert_eq!(parse(to_close).unwrap().body, Vec::<u8>::new());
        assert!(parse(b"HTTP/1.1 200 OK\r\n").is_err());
        assert!(parse(b"garbage\r\n\r\n").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n").is_err());
    }

    #[test]
    fn the_head_refuses_a_line_break_from_a_key() {
        let head =
            request_head("POST", "h.example", "/t", &[("Authorization", "ApiKey k")]).unwrap();
        assert!(head.starts_with("POST /t HTTP/1.1\r\nHost: h.example\r\n"));
        assert!(head.contains("Content-Length: 0\r\n"));
        assert!(head.ends_with("Authorization: ApiKey k\r\n\r\n"));
        assert!(request_head("GET", "h", "/t", &[("Authorization", "ApiKey k\r\nX: 1")]).is_err());
        assert!(
            !request_head("GET", "h", "/t", &[])
                .unwrap()
                .contains("Content-Length")
        );
    }
}
