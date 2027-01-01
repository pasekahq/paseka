//! HTTPS over a connection the caller opens (ADR-0191): HTTP/1.1 requests on a kept-alive
//! connection that a [`Dial`] supplies, and TLS by rustls with aws-lc-rs (ADR-0185) and the
//! bundled web roots. The caller owns every socket; this crate only reads and writes the streams
//! it is handed.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;

/// The longest a caller's connection should wait to read or write.
pub const TIMEOUT: Duration = Duration::from_secs(15);
/// The most bytes of one response, head included.
pub const MAX_RESPONSE: usize = 16 * 1024 * 1024;
/// How a request's error ends when its response is over [`MAX_RESPONSE`].
pub const TOO_LARGE: &str = "the response is over 16 MiB";
/// How the error of a request other than `GET` and `HEAD` ends when all of it was sent and no whole
/// response came: the server may have done it.
pub const NO_ANSWER: &str = "the request was sent and no whole answer came";

/// One HTTP response: its status and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The status code.
    pub status: u16,
    /// The body, de-chunked.
    pub body: Vec<u8>,
}

/// One HTTPS request to a host (port 443).
pub trait Https {
    /// Sends `method` `path` (with its query) to `host` with `headers` and `body`, and answers
    /// the response.
    ///
    /// # Errors
    /// The connection or TLS failed, the response is not HTTP, or the caller refused the request;
    /// the error ends with [`NO_ANSWER`] when the server may have done a write all the same.
    fn request(
        &mut self,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Reply, String>;
}

/// Opens one connection to `host` (port 443) for a [`Client`].
pub trait Dial {
    /// The connection: TLS over a socket the caller got, or a scripted stream in the tests.
    type Conn: Read + Write;

    /// A new connection to `host`.
    ///
    /// # Errors
    /// No socket for the host, or the connection or TLS failed.
    fn dial(&mut self, host: &str) -> Result<Self::Conn, String>;
}

/// HTTPS over `D` that keeps its last connection open (HTTP/1.1 keep-alive) and sends the next
/// request to the same host on it: a connector's broker hands out at most 32 connections a run
/// (ADR-0056 section 5.3), and one run can make more requests than that.
pub struct Client<D: Dial> {
    dial: D,
    agent: &'static str,
    open: Option<(String, D::Conn)>,
}

impl<D: Dial> std::fmt::Debug for Client<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("agent", &self.agent)
            .finish_non_exhaustive()
    }
}

impl<D: Dial> Client<D> {
    /// A client opening its connections through `dial`, naming itself `agent` in `User-Agent`.
    pub fn new(dial: D, agent: &'static str) -> Self {
        Self {
            dial,
            agent,
            open: None,
        }
    }
}

impl<D: Dial> Https for Client<D> {
    fn request(
        &mut self,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Reply, String> {
        let head = request_head(self.agent, method, host, path, headers, body.len())?;
        let no_body = method == "HEAD";
        let reads = matches!(method, "GET" | "HEAD");
        let failed = |lost: Lost| {
            if reads || !lost.sent || lost.why == TOO_LARGE {
                format!("{host}: {}", lost.why)
            } else {
                format!("{host}: {}: {NO_ANSWER}", lost.why)
            }
        };
        if let Some((open, mut conn)) = self.open.take()
            && open == host
        {
            match exchange(&mut conn, &head, body, no_body) {
                Ok((reply, keep)) => {
                    if keep {
                        self.open = Some((open, conn));
                    }
                    return Ok(reply);
                }
                // The server closed the idle connection: once more on a new one, unless it may
                // have done a write before.
                Err(lost) if lost.closed && (reads || !lost.sent) => {}
                Err(lost) => return Err(failed(lost)),
            }
        }
        let mut conn = self.dial.dial(host)?;
        let (reply, keep) = exchange(&mut conn, &head, body, no_body).map_err(failed)?;
        if keep {
            self.open = Some((host.to_owned(), conn));
        }
        Ok(reply)
    }
}

/// A TLS stream over the socket `S`.
pub type Tls<S> = rustls::StreamOwned<rustls::ClientConnection, S>;

/// The TLS client configuration of [`tls_config`], shared by every connection of a run.
pub type TlsConfig = Arc<rustls::ClientConfig>;

/// The TLS client configuration: the aws-lc-rs provider (ADR-0185), whose key exchange offers the
/// hybrid post-quantum `X25519MLKEM768` first, safe default versions and the bundled web roots.
///
/// # Errors
/// The provider refuses the default protocol versions.
pub fn tls_config() -> Result<TlsConfig, String> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// TLS under `config` to `host` over `socket`; the handshake runs on the first read or write.
///
/// # Errors
/// `host` is not a DNS name, or the connection cannot be set up.
pub fn tls<S: Read + Write>(config: &TlsConfig, host: &str, socket: S) -> Result<Tls<S>, String> {
    let name = ServerName::try_from(host.to_owned()).map_err(|e| format!("tls {host}: {e}"))?;
    let conn = rustls::ClientConnection::new(Arc::clone(config), name)
        .map_err(|e| format!("tls {host}: {e}"))?;
    Ok(rustls::StreamOwned::new(conn, socket))
}

/// The TLS crypto provider: aws-lc-rs (ADR-0185).
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Why an [`exchange`] gave no reply.
struct Lost {
    why: String,
    /// The whole request was written, so the server may have done it.
    sent: bool,
    /// The connection broke, not by a timeout, before anything came back.
    closed: bool,
}

/// Whether `error` is a socket's timeout.
fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// Sends `head` and `body` on `conn` and reads one response, which ends at its head when
/// `no_body` (the answer to `HEAD`), past any interim ones: the reply and whether `conn` may carry
/// the next request. A connection that sent more than the response carries no other request: the
/// rest would pass for its answer.
fn exchange(
    conn: &mut (impl Read + Write),
    head: &str,
    body: &[u8],
    no_body: bool,
) -> Result<(Reply, bool), Lost> {
    conn.write_all(head.as_bytes())
        .and_then(|()| conn.write_all(body))
        .and_then(|()| conn.flush())
        .map_err(|e| Lost {
            why: e.to_string(),
            sent: false,
            closed: !timed_out(&e),
        })?;
    let lost = |why: String, closed: bool| Lost {
        why,
        sent: true,
        closed,
    };
    let broken = |why: String| lost(why, false);
    let mut raw = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    let mut total = 0;
    let mut interim = false;
    loop {
        let ended = match conn.read(&mut buf) {
            Ok(0) => true,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                total += n;
                if total > MAX_RESPONSE {
                    return Err(broken(TOO_LARGE.to_owned()));
                }
                false
            }
            // A close without TLS's `close_notify` after some bytes ends the response, as
            // servers that close at once do.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => true,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let closed = raw.is_empty() && !interim && !timed_out(&e);
                return Err(lost(e.to_string(), closed));
            }
        };
        while let Some(end) = interim_end(&raw).map_err(broken)? {
            raw.drain(..end);
            interim = true;
        }
        if no_body && let Some((reply, len, keep)) = bodiless(&raw).map_err(broken)? {
            return Ok((reply, keep && !ended && raw.len() == len));
        }
        if ended {
            if raw.is_empty() {
                return Err(lost("the connection closed".to_owned(), !interim));
            }
            return parse(&raw).map(|reply| (reply, false)).map_err(broken);
        }
        if let Some((len, keep)) = framed(&raw).map_err(broken)? {
            return parse(&raw[..len])
                .map(|reply| (reply, keep && raw.len() == len))
                .map_err(broken);
        }
    }
}

/// The head of a response: its status, where its body starts, how the body ends and whether
/// the server keeps the connection.
struct Head {
    status: u16,
    body: usize,
    chunked: bool,
    length: Option<usize>,
    close: bool,
}

/// The head of `raw`; none while its end has not arrived.
///
/// # Errors
/// No status line.
fn head(raw: &[u8]) -> Result<Option<Head>, String> {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&raw[..end]);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let status = first
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("the response has no status line")?;
    let mut head = Head {
        status,
        body: end + 4,
        chunked: false,
        length: None,
        close: first.starts_with("HTTP/1.0"),
    };
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (
            key.trim().to_ascii_lowercase(),
            value.trim().to_ascii_lowercase(),
        );
        if key == "transfer-encoding" && value.contains("chunked") {
            head.chunked = true;
        } else if key == "content-length" {
            head.length = value.parse::<usize>().ok();
        } else if key == "connection" {
            head.close = value.contains("close");
        }
    }
    Ok(Some(head))
}

/// Where the interim response (1xx) at the start of `raw` ends, the final one following it; none
/// for another response or while its head has not all arrived.
///
/// # Errors
/// No status line, or `101`: this client never asks to switch protocols.
fn interim_end(raw: &[u8]) -> Result<Option<usize>, String> {
    match head(raw)? {
        Some(head) if head.status == 101 => {
            Err("the server switched protocols, which was not asked for".to_owned())
        }
        Some(head) if head.status / 100 == 1 => Ok(Some(head.body)),
        _ => Ok(None),
    }
}

/// The response at the start of `raw` that has no body, its length and whether its connection
/// may carry the next request; none while its head has not all arrived.
///
/// # Errors
/// No status line.
fn bodiless(raw: &[u8]) -> Result<Option<(Reply, usize, bool)>, String> {
    Ok(head(raw)?.map(|head| {
        let reply = Reply {
            status: head.status,
            body: Vec::new(),
        };
        (reply, head.body, !head.close)
    }))
}

/// The length of the whole response at the start of `raw` and whether its connection may carry
/// the next request; none while it has not all arrived or it ends only when the server closes.
///
/// # Errors
/// No status line or a malformed chunk size.
fn framed(raw: &[u8]) -> Result<Option<(usize, bool)>, String> {
    let Some(head) = head(raw)? else {
        return Ok(None);
    };
    let keep = !head.close;
    if head.status == 204 || head.status == 304 {
        return Ok(Some((head.body, keep)));
    }
    if head.chunked {
        return Ok(chunked_end(raw, head.body)?.map(|end| (end, keep)));
    }
    Ok(head
        .length
        .and_then(|n| head.body.checked_add(n))
        .filter(|&end| raw.len() >= end)
        .map(|end| (end, keep)))
}

/// Where the chunked body starting at `at` ends, its trailer included; none while it has not
/// all arrived.
fn chunked_end(raw: &[u8], mut at: usize) -> Result<Option<usize>, String> {
    let line_end = |from: usize| {
        raw.get(from..)?
            .windows(2)
            .position(|w| w == b"\r\n")
            .map(|p| from + p)
    };
    loop {
        let Some(eol) = line_end(at) else {
            return Ok(None);
        };
        let size_text = String::from_utf8_lossy(&raw[at..eol]);
        let size_text = size_text.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| format!("a chunk size {size_text:?} is not hex"))?;
        at = eol + 2;
        if size == 0 {
            // The trailer: header lines up to an empty one.
            loop {
                let Some(eol) = line_end(at) else {
                    return Ok(None);
                };
                let empty = eol == at;
                at = eol + 2;
                if empty {
                    return Ok(Some(at));
                }
            }
        }
        at = at.saturating_add(size).saturating_add(2);
        if raw.len() < at {
            return Ok(None);
        }
    }
}

/// The request's head, naming the client `agent`, with `Content-Length: length` for a `POST` or
/// a body: a header value or the path with a line break is refused, so a key from the stash
/// cannot add a header.
///
/// # Errors
/// A line break in the path, the host or a header.
pub fn request_head(
    agent: &str,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    length: usize,
) -> Result<String, String> {
    let bad = |s: &str| s.contains(['\r', '\n']);
    if bad(path) || bad(host) || headers.iter().any(|(k, v)| bad(k) || bad(v)) {
        return Err("a line break in the request".to_owned());
    }
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nAccept-Encoding: identity\r\nUser-Agent: {agent}\r\n"
    );
    if method == "POST" || length > 0 {
        head.push_str("Content-Length: ");
        head.push_str(&length.to_string());
        head.push_str("\r\n");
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

/// The status and body of a whole HTTP/1.1 response.
///
/// # Errors
/// No status line, no end of the head, or a malformed chunk.
pub fn parse(raw: &[u8]) -> Result<Reply, String> {
    let Head {
        status,
        body,
        chunked,
        length,
        ..
    } = head(raw)?.ok_or("the response has no end of its head")?;
    let rest = &raw[body..];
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

    const AGENT: &str = "paseka-https-test";

    /// The client offers the hybrid post-quantum group first (ADR-0185); ring has none.
    #[test]
    fn the_tls_offers_x25519mlkem768_first() {
        let groups: Vec<_> = provider().kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(
            groups.first(),
            Some(&rustls::NamedGroup::X25519MLKEM768),
            "{groups:?}"
        );
        assert!(groups.contains(&rustls::NamedGroup::X25519), "{groups:?}");
        assert!(tls_config().is_ok());
    }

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

    /// One scripted connection: it answers `left` more requests, each with its path and the
    /// length of its body as the body, alternately by length and in chunks, a few bytes a read,
    /// then reads as closed.
    struct Conn {
        left: usize,
        close: bool,
        written: Vec<u8>,
        out: std::collections::VecDeque<u8>,
        answered: usize,
    }

    impl Conn {
        /// The whole requests in `written`, each answered unless none are left.
        fn answer_written(&mut self) {
            while let Some(end) = self.written.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8(self.written[..end + 4].to_vec()).unwrap();
                assert!(!head.contains("Connection: close"), "{head}");
                let length: usize = head
                    .split("\r\n")
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .map_or(0, |n| n.parse().unwrap());
                if self.written.len() < end + 4 + length {
                    return;
                }
                self.written.drain(..end + 4 + length);
                let path = format!("{}#{length}", head.split(' ').nth(1).unwrap());
                if self.left == 0 {
                    continue;
                }
                self.left -= 1;
                let close = if self.close {
                    "Connection: close\r\n"
                } else {
                    ""
                };
                let response = if head.starts_with("HEAD ") {
                    format!(
                        "HTTP/1.1 200 OK\r\n{close}Content-Length: {}\r\n\r\n",
                        path.len()
                    )
                } else if self.answered.is_multiple_of(2) {
                    format!(
                        "HTTP/1.1 200 OK\r\n{close}Content-Length: {}\r\n\r\n{path}",
                        path.len()
                    )
                } else {
                    let (a, b) = path.split_at(2);
                    format!(
                        "HTTP/1.1 200 OK\r\n{close}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x};x=1\r\n{b}\r\n0\r\nX-T: 1\r\n\r\n",
                        a.len(),
                        b.len()
                    )
                };
                self.answered += 1;
                self.out.extend(response.bytes());
            }
        }
    }

    impl Write for Conn {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            self.answer_written();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for Conn {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(7).min(self.out.len());
            for (slot, byte) in buf.iter_mut().zip(self.out.drain(..n)) {
                *slot = byte;
            }
            Ok(n)
        }
    }

    /// The broker's rule in small: at most 32 connections a run, then `limit`.
    struct Script {
        dials: usize,
        per_conn: usize,
        close: bool,
    }

    impl Dial for Script {
        type Conn = Conn;

        fn dial(&mut self, host: &str) -> Result<Conn, String> {
            if self.dials >= 32 {
                return Err(format!("broker: limit {host}:443"));
            }
            self.dials += 1;
            Ok(Conn {
                left: self.per_conn,
                close: self.close,
                written: Vec::new(),
                out: std::collections::VecDeque::new(),
                answered: 0,
            })
        }
    }

    fn get_many(client: &mut Client<Script>, n: usize) {
        for i in 0..n {
            let path = format!("/wellness/day/{i}");
            let reply = client
                .request(
                    "GET",
                    "h.example",
                    &path,
                    &[("Authorization", "Bearer t")],
                    b"",
                )
                .unwrap_or_else(|e| panic!("request {i}: {e}"));
            assert_eq!(
                (reply.status, reply.body),
                (200, format!("{path}#0").into_bytes())
            );
        }
    }

    #[test]
    fn a_history_of_sixty_requests_fits_one_connection_under_the_broker_limit() {
        let mut client = Client::new(
            Script {
                dials: 0,
                per_conn: usize::MAX,
                close: false,
            },
            AGENT,
        );
        get_many(&mut client, 60);
        assert_eq!(client.dial.dials, 1);
    }

    #[test]
    fn a_connection_the_server_closed_or_will_close_is_dialed_again() {
        // The server answers one request a connection and closes it idle.
        let mut client = Client::new(
            Script {
                dials: 0,
                per_conn: 1,
                close: false,
            },
            AGENT,
        );
        get_many(&mut client, 3);
        assert_eq!(client.dial.dials, 3);
        // The server says `Connection: close`.
        let mut client = Client::new(
            Script {
                dials: 0,
                per_conn: usize::MAX,
                close: true,
            },
            AGENT,
        );
        get_many(&mut client, 3);
        assert_eq!(client.dial.dials, 3);
    }

    #[test]
    fn a_head_answer_ends_at_its_head_and_its_connection_carries_the_next_request() {
        let mut client = Client::new(
            Script {
                dials: 0,
                per_conn: usize::MAX,
                close: false,
            },
            AGENT,
        );
        let reply = client
            .request("HEAD", "h.example", "/items", &[], b"")
            .unwrap();
        assert_eq!((reply.status, reply.body), (200, Vec::new()));
        get_many(&mut client, 2);
        assert_eq!(client.dial.dials, 1);
    }

    #[test]
    fn a_post_sends_its_body_after_the_head_on_the_kept_connection() {
        let mut client = Client::new(
            Script {
                dials: 0,
                per_conn: usize::MAX,
                close: false,
            },
            AGENT,
        );
        let reply = client
            .request("POST", "h.example", "/token", &[], b"a=1&b=2")
            .unwrap();
        assert_eq!((reply.status, reply.body), (200, b"/token#7".to_vec()));
        get_many(&mut client, 2);
        assert_eq!(client.dial.dials, 1);
    }

    #[test]
    fn a_response_is_framed_by_its_length_or_its_last_chunk() {
        let whole = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        assert_eq!(framed(whole).unwrap(), Some((whole.len(), true)));
        assert_eq!(framed(&whole[..whole.len() - 1]).unwrap(), None);
        assert_eq!(framed(b"HTTP/1.1 200 OK\r\nContent-Le").unwrap(), None);
        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n0\r\n\r\n";
        assert_eq!(framed(chunked).unwrap(), Some((chunked.len(), true)));
        for cut in 1..12 {
            assert_eq!(framed(&chunked[..chunked.len() - cut]).unwrap(), None);
        }
        let closing = b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
        assert_eq!(framed(closing).unwrap(), Some((closing.len(), false)));
        // No length and no chunks: the body ends when the server closes.
        assert_eq!(framed(b"HTTP/1.1 200 OK\r\n\r\nabc").unwrap(), None);
        assert!(framed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n").is_err());
    }

    /// An answer of [`Told`] that never comes: the read times out.
    const LATE: &str = "late";
    /// An answer of [`Told`] to a request it does not take: the write fails.
    const GONE: &str = "gone";

    /// A connection that answers each request with the next of its scripted texts, `chunk` bytes
    /// a read, and reads as closed after them.
    struct Told {
        answers: std::collections::VecDeque<&'static str>,
        chunk: usize,
        out: std::collections::VecDeque<u8>,
        late: bool,
    }

    impl Write for Told {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.ends_with(b"\r\n\r\n") {
                match self.answers.pop_front().unwrap_or_default() {
                    LATE => self.late = true,
                    GONE => return Err(io::ErrorKind::BrokenPipe.into()),
                    answer => self.out.extend(answer.bytes()),
                }
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for Told {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.late {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let n = buf.len().min(self.chunk).min(self.out.len());
            for (slot, byte) in buf.iter_mut().zip(self.out.drain(..n)) {
                *slot = byte;
            }
            Ok(n)
        }
    }

    /// Gives each dial the next connection's answers.
    struct Tale {
        conns: std::collections::VecDeque<Vec<&'static str>>,
        chunk: usize,
    }

    impl Dial for Tale {
        type Conn = Told;

        fn dial(&mut self, _host: &str) -> Result<Told, String> {
            let answers = self.conns.pop_front().ok_or("no more connections")?;
            Ok(Told {
                answers: answers.into(),
                chunk: self.chunk,
                out: std::collections::VecDeque::new(),
                late: false,
            })
        }
    }

    /// The status and body of an answer, or the error.
    type Outcome = Result<(u16, String), String>;

    /// The outcome of each request of `methods` to a client whose connections answer `conns`,
    /// `chunk` bytes a read, and the connections left undialed.
    fn told(conns: &[&[&'static str]], chunk: usize, methods: &[&str]) -> (Vec<Outcome>, usize) {
        let conns = conns.iter().map(|answers| answers.to_vec()).collect();
        let mut client = Client::new(Tale { conns, chunk }, AGENT);
        let replies = methods
            .iter()
            .map(|method| {
                client
                    .request(method, "h.example", "/", &[], b"")
                    .map(|r| (r.status, String::from_utf8(r.body).unwrap()))
            })
            .collect();
        (replies, client.dial.conns.len())
    }

    const EARLY: &str = "HTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\nHTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\na";
    const EARLY_HEAD: &str =
        "HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n";
    const A: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\na";
    const B: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nb";

    #[test]
    fn an_interim_response_is_skipped_and_the_connection_carries_the_next_request() {
        let ok = |body: &str| Ok((200, body.to_owned()));
        for chunk in [1, 7, 4096] {
            let answered = told(&[&[EARLY, B]], chunk, &["GET", "GET"]);
            assert_eq!(answered, (vec![ok("a"), ok("b")], 0), "{chunk}");
            let answered = told(&[&[EARLY_HEAD, B]], chunk, &["HEAD", "GET"]);
            assert_eq!(answered, (vec![ok(""), ok("b")], 0), "{chunk}");
        }
    }

    #[test]
    fn a_connection_that_sent_more_than_its_answer_is_not_used_again() {
        let ok = |body: &str| Ok((200, body.to_owned()));
        let extra = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\naHTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx";
        let answered = told(&[&[extra, A], &[B]], 4096, &["GET", "GET"]);
        assert_eq!(answered, (vec![ok("a"), ok("b")], 0));
        // A server that wrongly sends a body to `HEAD`.
        let answered = told(&[&[A, A], &[B]], 4096, &["HEAD", "GET"]);
        assert_eq!(answered, (vec![ok(""), ok("b")], 0));
    }

    #[test]
    fn switched_protocols_and_an_interim_response_alone_are_errors_sent_once() {
        let switch = "HTTP/1.1 101 Switching Protocols\r\n\r\n";
        let hint = "HTTP/1.1 103 Early Hints\r\n\r\n";
        for (answer, why) in [(switch, "switched protocols"), (hint, "closed")] {
            // The second request goes out on the kept connection and is not sent again.
            let (replies, left) = told(&[&[A, answer], &[B]], 4096, &["GET", "GET"]);
            let error = replies[1].as_ref().unwrap_err();
            assert!(error.contains(why), "{error}");
            assert_eq!(left, 1);
        }
    }

    #[test]
    fn a_write_that_was_sent_is_not_sent_again_and_its_error_says_so() {
        for method in ["POST", "PATCH", "PUT", "DELETE"] {
            // The server reads the write, then times out, closes, or cuts its answer.
            for answer in [LATE, "", "HTTP/1.1 200 OK\r\nContent-Le"] {
                let (replies, left) = told(&[&[A, answer], &[B]], 4096, &["GET", method]);
                let error = replies[1].as_ref().unwrap_err();
                assert!(error.ends_with(NO_ANSWER), "{method} {answer:?}: {error}");
                assert_eq!(left, 1, "{method} {answer:?}");
                // The same on a connection of its own.
                let (replies, _) = told(&[&[answer]], 4096, &[method]);
                let error = replies[0].as_ref().unwrap_err();
                assert!(error.ends_with(NO_ANSWER), "{method} {answer:?}: {error}");
            }
        }
    }

    #[test]
    fn a_read_or_an_unsent_write_is_sent_again_after_a_close_and_never_after_a_timeout() {
        let again = vec![Ok((200, "a".to_owned())), Ok((200, "b".to_owned()))];
        for (method, answer) in [("GET", ""), ("GET", GONE), ("POST", GONE)] {
            let answered = told(&[&[A, answer], &[B]], 4096, &["GET", method]);
            assert_eq!(answered, (again.clone(), 0), "{method} {answer:?}");
        }
        let (replies, left) = told(&[&[A, LATE], &[B]], 4096, &["GET", "GET"]);
        let error = replies[1].as_ref().unwrap_err();
        assert!(!error.contains(NO_ANSWER), "{error}");
        assert_eq!(left, 1);
        // No connection, or one that did not take the request: nothing was done.
        for conns in [&[][..], &[&[GONE][..]]] {
            let (replies, _) = told(conns, 4096, &["POST"]);
            let error = replies[0].as_ref().unwrap_err();
            assert!(!error.contains(NO_ANSWER), "{error}");
        }
    }

    #[test]
    fn the_head_refuses_a_line_break_from_a_key() {
        let head = request_head(
            AGENT,
            "POST",
            "h.example",
            "/t",
            &[("Authorization", "ApiKey k")],
            0,
        )
        .unwrap();
        assert!(head.starts_with("POST /t HTTP/1.1\r\nHost: h.example\r\n"));
        assert!(head.contains("User-Agent: paseka-https-test\r\nContent-Length: 0\r\n"));
        assert!(head.ends_with("Authorization: ApiKey k\r\n\r\n"));
        let bad = [("Authorization", "ApiKey k\r\nX: 1")];
        assert!(request_head(AGENT, "GET", "h", "/t", &bad, 0).is_err());
        assert!(
            !request_head(AGENT, "GET", "h", "/t", &[], 0)
                .unwrap()
                .contains("Content-Length")
        );
    }
}
