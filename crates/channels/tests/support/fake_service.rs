//! A loopback fake of one connector's service: it answers one request with a status and a body
//! and hands over what it received.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver};
use std::thread;

/// What the fake received: the request line, its headers with their names as sent, and the body.
pub(crate) struct Received {
    pub(crate) head: Vec<String>,
    pub(crate) body: String,
}

/// A fake that answers one request with `status` and `body`.
pub(crate) fn fake(status: &str, body: &str) -> (String, Receiver<Received>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let status = status.to_owned();
    let body = body.to_owned();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read");
            let line = line.trim_end().to_owned();
            if line.is_empty() {
                break;
            }
            head.push(line);
        }
        let length = head
            .iter()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("length"))
            })
            .unwrap_or(0);
        let mut sent = vec![0; length];
        reader.read_exact(&mut sent).expect("body");
        let mut stream = stream;
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("answer");
        let _ = tx.send(Received {
            head,
            body: String::from_utf8(sent).expect("UTF-8 body"),
        });
    });
    (url, rx)
}
