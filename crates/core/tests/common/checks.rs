//! A loopback fake of the connectors' checks for `paseka-tg connector NAME` under its
//! `connector-loopback-http` test switch, and the synthetic keys of the registry's secrets.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use paseka_stash::{Secret, Store};

/// The stash name and synthetic value of each connector's key, in registry order.
pub(crate) const KEYS: [(&str, &str); 5] = [
    ("GARMIN_API_KEY", "garmin-garmin-0000"),
    ("EXA_API_KEY", "exa-exa-exa-0000"),
    ("GROQ_API_KEY", "groq-groq-groq-0000"),
    ("GITHUB_TOKEN", "github-github-0000"),
    ("CLOUDFLARE_API_TOKEN", "cloudflare-cloudflare-0000"),
];

/// Puts the synthetic key of each of `names` into the stash under `stash`.
pub(crate) fn put_keys(stash: &Path, names: &[&str]) {
    for (name, value) in KEYS.iter().filter(|(name, _)| names.contains(name)) {
        let secret = Secret {
            name: (*name).to_owned(),
            comment: String::new(),
            value: (*value).to_owned(),
        };
        Store::new(stash).put(&secret, 1).expect("put");
    }
}

/// The `paseka-tg` built beside the binary `exe` of this build.
pub(crate) fn tg_beside(exe: &Path) -> PathBuf {
    let tg = exe.with_file_name("paseka-tg");
    assert!(
        tg.is_file(),
        "no paseka-tg beside {}; build the workspace with its features \
         (cargo test --workspace --all-features)",
        exe.display()
    );
    tg
}

/// A fake that answers every request with the status last [`Checks::answer`]ed; the receiver
/// gets each request line.
pub(crate) struct Checks {
    pub(crate) url: String,
    status: Arc<Mutex<String>>,
    pub(crate) requests: Receiver<String>,
}

impl Checks {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let status = Arc::new(Mutex::new("200 OK".to_owned()));
        let answer = Arc::clone(&status);
        let (tx, requests) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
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
                let mut body = vec![0; length];
                reader.read_exact(&mut body).expect("body");
                let status = answer.lock().expect("status").clone();
                let mut stream = stream;
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .expect("answer");
                let _ = tx.send(head.swap_remove(0));
            }
        });
        Self {
            url,
            status,
            requests,
        }
    }

    /// Answers the next requests with `status`.
    pub(crate) fn answer(&self, status: &str) {
        status.clone_into(&mut self.status.lock().expect("status"));
    }
}
