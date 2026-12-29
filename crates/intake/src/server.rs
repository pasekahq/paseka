//! The routes of `paseka-intake` (ADR-0137 section 4): `POST /v1/report`, `POST /v1/batch`,
//! `DELETE /v1/install/<install id>` and `GET /v1/health`, also under any prefix a front mounts
//! them at. One thread per connection, at most [`MAX_CONNECTIONS`]; the log names the kind, the
//! id, the size and the status, never a peer address or a body.

use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::check;
use crate::http::{self, Deadline, Refused, Request, Response};
use crate::store::{Kind, Limits, Store, Stored};

/// The most connections served at once; one more is answered 503.
pub const MAX_CONNECTIONS: usize = 16;
/// The deadline of reading one whole request, head and body.
pub const READ_DEADLINE: Duration = Duration::from_secs(10);
/// The longest wait for the write of an answer.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// What gives the current Unix time in seconds: the clock, or a stand-in in tests.
pub type Clock = dyn Fn() -> i64 + Send + Sync;

/// The shared state of the daemon.
pub struct Server {
    store: Mutex<Store>,
    limits: Limits,
    clock: Box<Clock>,
    connections: AtomicUsize,
}

impl Server {
    /// A server of `store` within `limits` reading the time from `clock`.
    pub fn new(store: Store, limits: Limits, clock: Box<Clock>) -> Self {
        Self {
            store: Mutex::new(store),
            limits,
            clock,
            connections: AtomicUsize::new(0),
        }
    }

    /// Runs `f` on the store.
    pub fn with_store<T>(&self, f: impl FnOnce(&mut Store) -> T) -> T {
        let mut store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut store)
    }

    /// Serves `listener` for ever, one thread per connection, at most [`MAX_CONNECTIONS`].
    pub fn serve(self: &Arc<Self>, listener: &TcpListener) {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            if self.connections.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                self.connections.fetch_sub(1, Ordering::AcqRel);
                let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
                let _ = Response::error(503, "busy").write(&mut stream);
                continue;
            }
            let server = Arc::clone(self);
            let spawned = thread::Builder::new().spawn(move || {
                server.connection(&stream);
                server.connections.fetch_sub(1, Ordering::AcqRel);
            });
            if spawned.is_err() {
                self.connections.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    fn connection(&self, stream: &TcpStream) {
        let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
        let mut input = Deadline::new(stream, Instant::now() + READ_DEADLINE);
        let response = match http::read_request(&mut input) {
            Ok(request) => self.handle(&request),
            Err(Refused::Status(status)) => {
                eprintln!("paseka-intake: refused {status}");
                Response::error(status, "refused")
            }
            Err(Refused::Gone) => return,
        };
        let mut out = stream;
        let _ = response.write(&mut out);
    }

    /// The answer to one request.
    pub fn handle(&self, request: &Request) -> Response {
        // A front may mount the intake under a prefix it does not strip.
        let Some(at) = request.path.find("/v1/") else {
            return Response::error(404, "not found");
        };
        let path = &request.path[at..];
        let method = request.method.as_str();
        let allow = |allowed: &'static str| {
            Response::error(405, "method not allowed").with("Allow", allowed)
        };
        match path {
            "/v1/health" => match method {
                "GET" | "HEAD" => Response::text(200, "ok\n"),
                _ => allow("GET, HEAD"),
            },
            "/v1/report" | "/v1/batch" => {
                if method != "POST" {
                    return allow("POST");
                }
                let kind = if path == "/v1/report" {
                    Kind::Report
                } else {
                    Kind::Batch
                };
                self.store(kind, request)
            }
            _ => match path.strip_prefix("/v1/install/") {
                Some(id) if method == "DELETE" => self.delete(id),
                Some(_) => allow("DELETE"),
                None => Response::error(404, "not found"),
            },
        }
    }

    fn store(&self, kind: Kind, request: &Request) -> Response {
        let body = &request.body;
        let sha256 = crate::sha256_hex(body);
        if let Some(claimed) = request.header("x-paseka-sha256")
            && !claimed.eq_ignore_ascii_case(&sha256)
        {
            eprintln!("paseka-intake: {} - {} B 400", kind.as_str(), body.len());
            return Response::error(400, "X-Paseka-Sha256 is not the sha256 of the body");
        }
        let checked = match check::check(kind, body) {
            Ok(c) => c,
            Err(reason) => {
                eprintln!("paseka-intake: {} - {} B 422", kind.as_str(), body.len());
                return Response::error(422, &reason);
            }
        };
        let now = (self.clock)();
        let stored = self
            .with_store(|s| s.insert(kind, &checked.install_id, body, &sha256, now, &self.limits));
        let (status, id) = match stored {
            Ok(Stored::New(id)) => (201, id),
            Ok(Stored::Existing(id)) => (200, id),
            Ok(Stored::Refused(status, reason)) => {
                eprintln!(
                    "paseka-intake: {} - {} B {status}",
                    kind.as_str(),
                    body.len()
                );
                return Response::error(status, reason);
            }
            Err(e) => {
                eprintln!(
                    "paseka-intake: {} - {} B 500: {e}",
                    kind.as_str(),
                    body.len()
                );
                return Response::error(500, "the store failed");
            }
        };
        eprintln!(
            "paseka-intake: {} {id} {} B {status}",
            kind.as_str(),
            body.len()
        );
        Response::json(status, &json!({ "id": id, "sha256": sha256 }))
    }

    fn delete(&self, install_id: &str) -> Response {
        if !check::is_install_id(install_id) {
            return Response::error(404, "not an install id");
        }
        match self.with_store(|s| s.delete_install(install_id)) {
            Ok(n) => {
                eprintln!("paseka-intake: delete {n} documents 200");
                Response::json(200, &json!({ "deleted": n }))
            }
            Err(e) => {
                eprintln!("paseka-intake: delete 500: {e}");
                Response::error(500, "the store failed; send the same request again")
            }
        }
    }
}
