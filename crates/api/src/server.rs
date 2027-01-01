//! The routes of `paseka-api` (ADR-0130 sections 3 and 4): the embedded client, the login and
//! the session, the core settings, the plugins and the goals (ADR-0189) through the plugin host,
//! the core's prompts (ADR-0138), the day summaries (ADR-0188) and the day's meetings (ADR-0194)
//! through the engine's C6 socket, and the people, those of goals and summaries among them,
//! through the garden's C7 socket.

use std::fmt::Write as _;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use paseka_contracts::BUILD_VERSION;
use paseka_contracts::generated::c6::{
    CorePromptDecideRequest, CorePromptHistory, CorePromptRequest, CorePromptRestoreRequest,
    CorePromptSetRequest, CorePrompts, DayMeetings, DayMeetingsRequest, DayMeetingsState,
    DaySummaryAnswer, DaySummaryRequest, Empty, Meeting, PromptStatus,
};
use paseka_contracts::plugin_client::{ConnectorGrant, ConnectorGrantReason};
use serde_json::{Value, json};

use crate::assets;
use crate::board::{self, Board};
use crate::config::{Settings, without_default_port};
use crate::engine::{self, Engine};
use crate::goals;
use crate::gzip;
use crate::host::{self, Host, Refusal};
use crate::http::{self, Request, Response};
use crate::models;
use crate::people;
use crate::session::{self, Refused, Store};
use crate::times;
use crate::topics;
use crate::who::Garden;
use paseka_civil::Zone;

/// The most connections served at once.
pub const MAX_CONNECTIONS: usize = 8;
/// The most `GET /api/days/<day>/meetings` answered at once: with a slow calendar they leave the
/// six connections a browser opens free for every other request.
pub const MAX_MEETING_READS: usize = MAX_CONNECTIONS - 6;
/// The longest wait for one read or write of a connection.
pub const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a kept-alive connection waits for its next request (ADR-0146).
pub const KEEP_ALIVE_IDLE: Duration = Duration::from_secs(5);
/// The most requests one connection serves.
pub const KEEP_ALIVE_MAX: usize = 100;
/// Connections kept open while fewer than this many are served at once; above it each answer
/// closes its connection, so idle ones never hold the last threads.
pub const KEEP_ALIVE_BELOW: usize = MAX_CONNECTIONS - 2;
/// The most tool calls of one `POST /api/plugins/<p>/calls`.
pub const MAX_CALLS: usize = 32;
/// The longest the calls of one batch take together, below the 45 s after which the client gives an
/// answer up (`ANSWER_MS` of `app.js`).
pub const BATCH_DEADLINE: Duration = Duration::from_secs(40);
/// The `Cache-Control` of a file named with this build's version: kept a year, never revalidated.
pub const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// The `Content-Security-Policy` of every answer: the client's own files only.
pub const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// What gives the current Unix time: the clock, or a stand-in in tests.
pub type Clock = dyn Fn() -> u64 + Send + Sync;

/// The shared state of the daemon.
pub struct Server {
    settings: Settings,
    store: Store,
    host: Box<dyn Host>,
    clock: Box<Clock>,
    zone: Zone,
    board: Option<Box<dyn Board>>,
    engine: Option<Box<dyn Engine>>,
    host_name: Option<String>,
    batch_deadline: Duration,
    connections: AtomicUsize,
    meeting_reads: AtomicUsize,
}

/// A read made beside others on a thread of its own, or at its join where the system gives no
/// thread: `Scope::spawn` would panic then, which ends the daemon (`panic = "abort"`).
struct Beside<'scope, 'read, T, F> {
    thread: Option<thread::ScopedJoinHandle<'scope, T>>,
    read: &'read F,
}

impl<'scope, 'read: 'scope, T, F> Beside<'scope, 'read, T, F>
where
    T: Send + 'scope,
    F: Fn() -> T + Sync,
{
    fn start(
        scope: &'scope thread::Scope<'scope, '_>,
        thread: thread::Builder,
        read: &'read F,
    ) -> Self {
        Self {
            thread: thread.spawn_scoped(scope, read).ok(),
            read,
        }
    }

    fn join(self) -> thread::Result<T> {
        match self.thread {
            Some(thread) => thread.join(),
            None => Ok((self.read)()),
        }
    }
}

/// `run` of each of `items` in order with the time it may take, zero when none is left: together
/// at most `total`, one at most `each`.
fn in_turn<T, R>(
    items: &[T],
    total: Duration,
    each: Duration,
    mut run: impl FnMut(&T, Duration) -> R,
) -> Vec<R> {
    let started = Instant::now();
    items
        .iter()
        .map(|item| run(item, total.saturating_sub(started.elapsed()).min(each)))
        .collect()
}

impl Server {
    /// A server of `settings` that asks the host at `settings.socket`.
    pub fn new(settings: Settings) -> Self {
        let socket = host::Socket::new(&settings.socket);
        Self::with(settings, Box::new(socket), Box::new(session::now))
    }

    /// A server of `settings` that asks `host` and reads the time from `clock`.
    pub fn with(settings: Settings, host: Box<dyn Host>, clock: Box<Clock>) -> Self {
        Self {
            store: Store::new(&settings.state),
            zone: load_zone(settings.timezone.as_deref()),
            board: settings
                .hive
                .clone()
                .map(|cli| Box::new(board::Cli::new(cli)) as Box<dyn Board>),
            engine: settings
                .engine
                .as_deref()
                .map(|path| Box::new(engine::Socket::new(path)) as Box<dyn Engine>),
            host_name: std::fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty()),
            settings,
            host,
            clock,
            batch_deadline: BATCH_DEADLINE,
            connections: AtomicUsize::new(0),
            meeting_reads: AtomicUsize::new(0),
        }
    }

    /// This server with `board` as the hive's board, or none.
    #[must_use]
    pub fn with_board(mut self, board: Option<Box<dyn Board>>) -> Self {
        self.board = board;
        self
    }

    /// This server with `engine` as the engine's C6 socket, or none.
    #[must_use]
    pub fn with_engine(mut self, engine: Option<Box<dyn Engine>>) -> Self {
        self.engine = engine;
        self
    }

    /// This server with `limit` for the calls of one batch instead of [`BATCH_DEADLINE`].
    #[must_use]
    pub fn with_batch_deadline(mut self, limit: Duration) -> Self {
        self.batch_deadline = limit;
        self
    }

    /// The login and session store.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Serves `listener` for ever, one thread per connection, at most [`MAX_CONNECTIONS`].
    pub fn serve(self: &Arc<Self>, listener: &TcpListener) {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            if self.connections.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                self.connections.fetch_sub(1, Ordering::AcqRel);
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                let _ = Response::empty(503).write(&mut stream, false);
                continue;
            }
            let server = Arc::clone(self);
            let spawned = thread::Builder::new().spawn(move || {
                server.connection(stream);
                server.connections.fetch_sub(1, Ordering::AcqRel);
            });
            if spawned.is_err() {
                self.connections.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    /// Serves the requests of one connection: kept open after an answer while the client asks
    /// for it, fewer than [`KEEP_ALIVE_BELOW`] connections are served and it has served fewer
    /// than [`KEEP_ALIVE_MAX`]; an idle one closes after [`KEEP_ALIVE_IDLE`]. Each request is
    /// read whole within [`IO_TIMEOUT`] of its first byte, so a client sending slowly cannot
    /// hold one of the [`MAX_CONNECTIONS`] places longer.
    fn connection(&self, mut stream: TcpStream) {
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        let mut carry = Vec::new();
        for served in 1..=KEEP_ALIVE_MAX {
            if served > 1 && carry.is_empty() {
                // Kept open: wait at most KEEP_ALIVE_IDLE for the next request to start.
                let _ = stream.set_read_timeout(Some(KEEP_ALIVE_IDLE));
                if !matches!(stream.peek(&mut [0u8; 1]), Ok(n) if n > 0) {
                    return;
                }
            }
            let mut input = http::Deadline::new(&stream, Instant::now() + IO_TIMEOUT);
            let (response, head_only, keep) = match http::read_next(&mut input, &mut carry) {
                Ok((request, keep)) => {
                    let started = Instant::now();
                    let response = self.handle(&request);
                    if request.path.starts_with("/api/") {
                        eprintln!(
                            "paseka-api: {} {} {} {} ms",
                            request.method,
                            request.path,
                            response.status,
                            started.elapsed().as_millis()
                        );
                    }
                    let keep = keep
                        && served < KEEP_ALIVE_MAX
                        && self.connections.load(Ordering::Acquire) < KEEP_ALIVE_BELOW;
                    (response, request.method == "HEAD", keep)
                }
                Err(Some(status)) => (Response::empty(status), false, false),
                Err(None) => return,
            };
            if response.write_on(&mut stream, head_only, keep).is_err() || !keep {
                return;
            }
        }
    }

    /// The answer to one request.
    pub fn handle(&self, request: &Request) -> Response {
        let mut answer = self.route(request);
        // A JSON answer of 1 KiB or more goes gzip-compressed to a client that takes it: the
        // board, a card and a plugin's lists shrink four to eight times (ADR-0146).
        if answer.content_type == Some("application/json")
            && answer.body.len() >= gzip::MIN_BYTES
            && gzip::accepted(request.header("accept-encoding"))
        {
            answer.body = gzip::compress(&answer.body, gzip::ANSWER_LEVEL);
            answer = answer
                .with("Content-Encoding", "gzip")
                .with("Vary", "Accept-Encoding");
        }
        let cached = answer.headers.iter().any(|(n, _)| *n == "Cache-Control");
        let answer = answer
            .with("Content-Security-Policy", CSP)
            .with("X-Content-Type-Options", "nosniff")
            .with("Referrer-Policy", "no-referrer");
        if cached {
            answer
        } else {
            answer.with("Cache-Control", "no-cache")
        }
    }

    fn route(&self, request: &Request) -> Response {
        let Some(host) = request.header("host") else {
            return Response::empty(400);
        };
        if !self.known_authority(host) {
            return Response::empty(403);
        }
        let Some(api) = request.path.strip_prefix("/api/") else {
            return asset(request);
        };
        let changes = !matches!(request.method.as_str(), "GET" | "HEAD");
        if changes {
            if !json_body(request) {
                return Response::empty(415);
            }
            if let Some(origin) = request.header("origin")
                && !self.known_origin(origin)
            {
                return refusal(
                    403,
                    "origin",
                    "the request's Origin is not this dashboard's",
                );
            }
        }
        let parts: Vec<&str> = api.split('/').collect();
        if parts == ["login"] {
            return if request.method == "POST" {
                self.login(request)
            } else {
                Response::empty(405).with("Allow", "POST")
            };
        }
        let token = session::cookie_token(request.header("cookie"));
        let token = token.filter(|t| self.store.valid(t, (self.clock)()));
        if let ("GET", ["connectors", name, "callback"]) =
            (request.method.as_str(), parts.as_slice())
            && plugin_name(name)
        {
            return self.consent_callback(request, name, token);
        }
        let Some(token) = token else {
            return refusal(
                401,
                "session",
                "no session: open a login link of `paseka-api login`",
            );
        };
        let lang = match request.param("lang") {
            Some(l @ ("ru" | "en")) => l,
            _ => self.settings.language,
        };
        self.dispatch(request, &parts, token, lang)
    }

    /// The answer to an `/api/` request of a live session.
    fn dispatch(&self, request: &Request, parts: &[&str], token: &str, lang: &str) -> Response {
        let body = || serde_json::from_slice::<Value>(&request.body).ok();
        match (request.method.as_str(), parts) {
            ("POST", ["logout"]) => {
                self.store.end(token);
                Response::empty(204).with("Set-Cookie", self.cookie("", 0))
            }
            ("GET", ["session"]) => Response::json(200, &self.session_info()),
            // What the client needs before it draws any page, in one round trip (ADR-0146).
            ("GET", ["bootstrap"]) => Response::json(200, &self.bootstrap(lang)),
            ("GET", ["home"]) => Response::json(200, &self.home(lang)),
            // The plugins' days for the calendar, the Today tiles and the day page (ADR-0187):
            // the host's `days` answer, unchanged.
            ("GET", ["days"]) => match (request.param("from"), request.param("to")) {
                (Some(from), Some(to)) => self.ask(
                    "days",
                    &[
                        ("from", json!(from)),
                        ("to", json!(to)),
                        ("lang", json!(lang)),
                    ],
                ),
                _ => refusal(400, "invalid", "the query must name `from` and `to`"),
            },
            ("GET", ["board"]) => self.board(),
            ("GET", ["board", "card", id]) => self.board_card(id),
            ("GET", ["settings"]) => Response::json(200, &self.core_settings()),
            ("GET", ["models"]) => self.models(None),
            ("PUT", ["models", "chat"]) => {
                let body = body().unwrap_or(Value::Null);
                self.models(Some(&body))
            }
            // The core's own settings kept by the plugin host, such as the time of the one
            // evening summary (ADR-0139).
            ("GET", ["core-settings"]) => self.ask("core_settings", &[("lang", json!(lang))]),
            ("POST", ["core-settings"]) => self.core_setting_set(body().as_ref(), lang),
            (_, ["connectors", ..]) => self.connectors(request, parts, token, lang),
            (_, ["goals", ..]) => self.goals(request, parts),
            (_, ["people", ..]) => self.people(request, parts),
            ("GET", ["plugins"]) => self.ask("plugins", &[("lang", json!(lang))]),
            ("POST", ["plugins", name, "toggle"]) if plugin_name(name) => {
                match body()
                    .as_ref()
                    .and_then(|b| b.get("enabled"))
                    .and_then(Value::as_bool)
                {
                    Some(enabled) => self.ask(
                        "toggle",
                        &[
                            ("plugin", json!(name)),
                            ("enabled", json!(enabled)),
                            ("lang", json!(lang)),
                        ],
                    ),
                    None => refusal(400, "invalid", "the body must be {\"enabled\": true|false}"),
                }
            }
            (
                "GET",
                [
                    "plugins",
                    name,
                    "view",
                    view @ ("web" | "card" | "settings"),
                ],
            ) if plugin_name(name) => self.ask(
                "view",
                &[
                    ("plugin", json!(name)),
                    ("view", json!(view)),
                    ("lang", json!(lang)),
                ],
            ),
            ("POST", ["plugins", name, "call", tool]) if plugin_name(name) && tool_name(tool) => {
                match body() {
                    Some(args @ Value::Object(_)) => self.ask(
                        "call",
                        &[
                            ("plugin", json!(name)),
                            ("tool", json!(tool)),
                            ("args", args),
                            ("lang", json!(lang)),
                        ],
                    ),
                    _ => refusal(
                        400,
                        "invalid",
                        "the body must be the tool's arguments, a JSON object",
                    ),
                }
            }
            ("POST", ["plugins", name, "calls"]) if plugin_name(name) => {
                self.calls(name, body().as_ref(), lang)
            }
            ("GET", ["plugins", name, "settings"]) if plugin_name(name) => self.ask(
                "settings",
                &[("plugin", json!(name)), ("lang", json!(lang))],
            ),
            ("POST", ["plugins", name, "settings"]) if plugin_name(name) => {
                self.settings_set(name, body())
            }
            (_, ["core-prompts", ..]) => self.core_prompts(request, parts),
            ("GET", ["days", day, read]) => self.day_read(day, read),
            _ => refusal(404, "not_found", "no such endpoint"),
        }
    }

    /// The connectors of the registry with their live checks' state, and an OAuth connector's
    /// consent page with a state for this session (ADR-0159 section 6).
    fn connectors(&self, request: &Request, parts: &[&str], token: &str, lang: &str) -> Response {
        let dashboard = ("dashboard", json!(self.settings.url));
        match (request.method.as_str(), parts) {
            ("GET", ["connectors"]) => self.ask("connectors", &[("lang", json!(lang)), dashboard]),
            ("POST", ["connectors", name, "authorize"]) if plugin_name(name) => self.ask(
                "connector_authorize",
                &[
                    ("connector", json!(name)),
                    dashboard,
                    ("session", json!(session::id(token))),
                    ("lang", json!(lang)),
                ],
            ),
            _ => refusal(404, "not_found", "no such endpoint"),
        }
    }

    /// The goals through the plugin host (ADR-0130 section 4): the list, one goal, and the
    /// owner's changes of one.
    fn goals(&self, request: &Request, parts: &[&str]) -> Response {
        let (op, fields) = match goal_call(request, parts) {
            Ok(call) => call,
            Err(refused) => return refused,
        };
        let answer = self.host_answer(op, &fields).map(|mut answer| {
            self.finish_goals(&mut answer, &mut self.garden());
            answer
        });
        answered(answer)
    }

    /// The garden for one answer of this daemon.
    fn garden(&self) -> Garden<'_> {
        Garden::new(self.settings.garden.as_deref())
    }

    /// Gives a goal, or each goal of a list, the wall time of its journal's entries and its
    /// `people_now`; when `garden` refuses, `people_refusal` says why.
    fn finish_goals(&self, answer: &mut Value, garden: &mut Garden<'_>) {
        times::with_local(answer, &["at"], &|t| self.local_time(t));
        let learned = if let Some(list) = answer.get_mut("aims").and_then(Value::as_array_mut) {
            goals::with_people(list, garden)
        } else {
            goals::with_people(std::slice::from_mut(answer), garden)
        };
        if let Err(refused) = learned {
            answer["people_refusal"] = refused.body()["refusal"].clone();
        }
    }

    /// The people through the garden (ADR-0130 section 4): the list, one card, its facts, its
    /// goals and the owner's important mark.
    fn people(&self, request: &Request, parts: &[&str]) -> Response {
        answered(match (request.method.as_str(), parts) {
            ("GET", ["people", id, "goals"]) => self.person_goals(request, id),
            _ => self.garden_people(request, parts),
        })
    }

    /// The garden's own answer about people, with the wall time beside each time it shows and the
    /// topic of each attribute of a card.
    fn garden_people(&self, request: &Request, parts: &[&str]) -> Result<Value, Refusal> {
        let garden = self.settings.garden.as_deref();
        let garden = garden.ok_or_else(people::not_configured)?;
        let ask = people::asked(request, parts)?;
        let mut answer = people::answer(garden, &ask)?;
        times::with_local(&mut answer, &people::TIMES, &|t| self.local_time(t));
        if matches!(ask, people::Ask::Card(_)) {
            topics::mark(&mut answer);
        }
        Ok(answer)
    }

    /// The goals linked to the person `segment` names, in the query's `state` when given: the
    /// garden tells the ids that stand for the person, the host the goals kept under any of them.
    fn person_goals(&self, request: &Request, segment: &str) -> Result<Value, Refusal> {
        let asked = people::entity(segment)?;
        let mut garden = self.garden();
        garden.learn([asked.as_str()])?;
        let person = garden
            .person(&asked)
            .ok_or_else(|| Refusal::new("not_found", "no such person"))?;
        let mut lists = Vec::new();
        for ids in goals::ids_of(&asked, person).chunks(goals::MAX_IDS) {
            let mut fields = vec![("people", json!(ids))];
            fields.extend(state_field(request));
            lists.push(self.host_answer("aims_heads", &fields)?);
        }
        let mut answer = goals::joined(lists)?;
        self.finish_goals(&mut answer, &mut garden);
        Ok(answer)
    }

    /// The core's prompts through the engine (ADR-0138 section 6): list, one with its versions,
    /// the owner's edit, back to the seed or a version, the decision on an agent's proposal.
    fn core_prompts(&self, request: &Request, parts: &[&str]) -> Response {
        let Some(engine) = self.engine.as_deref() else {
            return refusal(
                503,
                "unavailable",
                "the engine is not configured: set engine.c6_socket",
            );
        };
        let (method, input) = match core_prompt_call(request, parts) {
            Ok(call) => call,
            Err(refused) => return refused,
        };
        let checked = engine.call(method, &input).and_then(|answer| {
            let retyped = if method == "core_prompts" {
                serde_json::from_value::<CorePrompts>(answer).and_then(serde_json::to_value)
            } else {
                serde_json::from_value::<CorePromptHistory>(answer).and_then(serde_json::to_value)
            };
            retyped.map_err(|_| Refusal::new("internal", "the engine's answer is not C6"))
        });
        match checked {
            Ok(mut answer) => {
                times::with_local(&mut answer, &["at"], &|t| self.local_time(t));
                Response::json(200, &answer)
            }
            Err(refused) => Response::json(refused.status(), &refused.body()),
        }
    }

    /// What the engine answers of the day `day`: its `summary` or its `meetings`.
    fn day_read(&self, day: &str, read: &str) -> Response {
        let without_method = match read {
            "summary" => "the engine does not write day summaries",
            "meetings" => "the engine does not read the calendar",
            _ => return refusal(404, "not_found", "no such endpoint"),
        };
        let Some(engine) = self.engine.as_deref() else {
            return refusal(
                404,
                "not_configured",
                "the engine is not configured: set engine.c6_socket",
            );
        };
        if !day_name(day) {
            return refusal(400, "invalid", "the day must be YYYY-MM-DD");
        }
        let answer = if read == "summary" {
            self.day_summary(engine, day)
        } else {
            self.day_meetings(engine, day)
        };
        match answer {
            Ok(answer) => Response::json(200, &answer),
            // The engine's `not_found`: an engine of an earlier build, without the method.
            Err(refused) if refused.code == "unknown_prompt" => {
                refusal(503, "unavailable", without_method)
            }
            Err(refused) => Response::json(refused.status(), &refused.body()),
        }
    }

    /// The summary of the past day `day` through the engine (ADR-0188 section 7): C6
    /// `day_summary` with `generate`, so that the first opening of a day without one has it
    /// written; the answer checked against C6 and passed on with `generated_local`, the install's
    /// `YYYY-MM-DD HH:MM` of the summary's `generated_at`, and the ids of its people.
    fn day_summary(&self, engine: &dyn Engine, day: &str) -> Result<Value, Refusal> {
        let input = serde_json::to_value(DaySummaryRequest {
            day: day.to_owned(),
            generate: true,
        })
        .unwrap_or(Value::Null);
        let mut answer = engine.call("day_summary", &input).and_then(|answer| {
            serde_json::from_value::<DaySummaryAnswer>(answer)
                .and_then(serde_json::to_value)
                .map_err(|_| Refusal::new("internal", "the engine's answer is not C6"))
        })?;
        times::with_local(&mut answer, &["generated_at"], &|t| self.local_time(t));
        self.with_person_ids(&mut answer);
        Ok(answer)
    }

    /// Gives each of the people of a day summary whose name names exactly one person, not the
    /// owner, the `entity` of that person; when the garden refuses, `people_refusal` says why.
    fn with_person_ids(&self, answer: &mut Value) {
        let people = answer.pointer_mut("/summary/people");
        let Some(people) = people.and_then(Value::as_array_mut) else {
            return;
        };
        let names: Vec<&str> = people.iter().filter_map(|p| p["name"].as_str()).collect();
        match self.garden().named(&names) {
            Ok(ids) => {
                for person in people {
                    let id = person["name"].as_str().and_then(|name| ids.get(name));
                    if let Some(id) = id {
                        person["entity"] = json!(id);
                    }
                }
            }
            Err(refused) => {
                answer["people_refusal"] = refused.body()["refusal"].clone();
            }
        }
    }

    /// The meetings of the date `day` through the engine (ADR-0194 section 3): C6 `day_meetings`,
    /// its answer checked against C6 and passed on unchanged. Over [`MAX_MEETING_READS`] at once
    /// it is refused `busy`.
    fn day_meetings(&self, engine: &dyn Engine, day: &str) -> Result<Value, Refusal> {
        if self.meeting_reads.fetch_add(1, Ordering::AcqRel) >= MAX_MEETING_READS {
            self.meeting_reads.fetch_sub(1, Ordering::AcqRel);
            return Err(Refusal::new("busy", "the calendar is still being read"));
        }
        let input = serde_json::to_value(DayMeetingsRequest {
            date: day.to_owned(),
        })
        .unwrap_or(Value::Null);
        let answer = engine.call("day_meetings", &input);
        self.meeting_reads.fetch_sub(1, Ordering::AcqRel);
        serde_json::from_value::<DayMeetings>(answer?)
            .ok()
            .filter(|meetings| answer_holds(meetings, day))
            .and_then(|meetings| serde_json::to_value(meetings).ok())
            .ok_or_else(|| Refusal::new("internal", "the engine's answer is not C6"))
    }

    /// The agents' pending proposals of core prompts for Home, oldest first, each with
    /// `at_local`; `Err` with the refusal when the engine cannot be asked, `None` without one.
    fn prompt_proposals(&self) -> Option<Result<Value, Refusal>> {
        let engine = self.engine.as_deref()?;
        Some(engine.call("core_prompts", &json!({})).and_then(|answer| {
            let list: CorePrompts = serde_json::from_value(answer)
                .map_err(|_| Refusal::new("internal", "the engine's answer is not C6"))?;
            let mut pending = Vec::new();
            for prompt in &list.prompts {
                for version in &prompt.pending {
                    if version.status != PromptStatus::Pending {
                        continue;
                    }
                    let at = i64::try_from(version.at).unwrap_or(i64::MAX);
                    pending.push((
                        at,
                        json!({
                            "id": prompt.id,
                            "kind": prompt.kind.as_str(),
                            "version": version.version,
                            "reason": version.reason,
                            "at_local": self.local_time(at),
                        }),
                    ));
                }
            }
            pending.sort_by_key(|(at, _)| *at);
            Ok(Value::Array(pending.into_iter().map(|(_, v)| v).collect()))
        }))
    }

    fn known_authority(&self, host: &str) -> bool {
        let host = host.trim().to_ascii_lowercase();
        let listen = self.settings.listen;
        host == listen.to_string()
            || without_default_port(self.settings.secure(), &host) == self.settings.url_authority()
            || (listen.ip().is_loopback() && host == format!("localhost:{}", listen.port()))
    }

    fn known_origin(&self, origin: &str) -> bool {
        let origin = origin.trim();
        let rest = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"));
        rest.is_some_and(|authority| {
            !authority.contains(['/', '@']) && self.known_authority(authority)
        })
    }

    fn cookie(&self, value: &str, max_age: u64) -> String {
        let secure = if self.settings.secure() {
            "; Secure"
        } else {
            ""
        };
        format!(
            "{}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}",
            session::COOKIE
        )
    }

    fn login(&self, request: &Request) -> Response {
        let token = serde_json::from_slice::<Value>(&request.body)
            .ok()
            .and_then(|b| b.get("token").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        match self.store.redeem(&token, (self.clock)()) {
            Ok(session) => {
                eprintln!("paseka-api: login: session started");
                Response::empty(204).with(
                    "Set-Cookie",
                    self.cookie(&session, session::SESSION_SECONDS),
                )
            }
            Err(Refused::Expired) => refusal(
                401,
                "login_expired",
                "this login link is older than ten minutes; run `paseka-api login` again",
            ),
            Err(Refused::Unknown) => refusal(
                401,
                "login_refused",
                "this login link is unknown or already used; run `paseka-api login` again",
            ),
        }
    }

    /// Where an OAuth connector's consent page sends the browser back: with this session's
    /// `state` and a `code`, the host has the code exchanged; every outcome redirects to the
    /// connectors' settings with no code, token or secret in the URL.
    fn consent_callback(&self, request: &Request, name: &str, token: Option<&str>) -> Response {
        let Some(token) = token else {
            // The consent page's redirect is a cross-site navigation, which carries no
            // SameSite=Strict cookie; one hop from this origin to the same URL brings it.
            return if request.param(BOUNCED).is_none() {
                bounce(request, name)
            } else {
                consent_outcome(name, Some("session"))
            };
        };
        if request.param("error").is_some() {
            return consent_outcome(name, Some("denied"));
        }
        let (Some(state), Some(code)) = (
            request.param_decoded("state").filter(|s| !s.is_empty()),
            request.param_decoded("code").filter(|c| !c.is_empty()),
        ) else {
            return consent_outcome(name, Some("state"));
        };
        let asked = host::request(
            "connector_grant",
            &[
                ("connector", json!(name)),
                ("session", json!(session::id(token))),
                ("state", json!(state)),
                ("code", json!(code)),
            ],
        )
        .and_then(|request| self.host.ask(&request));
        let grant = asked.and_then(|answer| {
            serde_json::from_value::<ConnectorGrant>(answer)
                .map_err(|_| Refusal::new("internal", "the host's answer is not C12"))
        });
        match grant {
            Ok(grant) if grant.granted => consent_outcome(name, None),
            Ok(grant) => consent_outcome(
                name,
                Some(match grant.reason {
                    Some(ConnectorGrantReason::State) => "state",
                    Some(ConnectorGrantReason::Client) => "client",
                    Some(ConnectorGrantReason::Exchange) | None => "exchange",
                }),
            ),
            Err(refused) => {
                eprintln!(
                    "paseka-api: {name} consent: the host refused: {}",
                    refused.code
                );
                consent_outcome(name, Some("unavailable"))
            }
        }
    }

    fn ask(&self, op: &str, fields: &[(&str, Value)]) -> Response {
        answered(self.host_answer(op, fields))
    }

    /// The host's result of `op` with `fields`.
    fn host_answer(&self, op: &str, fields: &[(&str, Value)]) -> Result<Value, Refusal> {
        host::request(op, fields).and_then(|request| self.host.ask(&request))
    }

    fn settings_set(&self, name: &str, body: Option<Value>) -> Response {
        let Some(Value::Object(body)) = body else {
            return refusal(
                400,
                "invalid",
                "the body must be {\"key\": ..., \"value\": ...}",
            );
        };
        let (Some(key), Some(value)) = (body.get("key").and_then(Value::as_str), body.get("value"))
        else {
            return refusal(
                400,
                "invalid",
                "the body must be {\"key\": ..., \"value\": ...}",
            );
        };
        let mut fields = vec![
            ("plugin", json!(name)),
            ("key", json!(key)),
            ("value", value.clone()),
        ];
        if let Some(from) = body.get("valid_from").filter(|v| !v.is_null()) {
            fields.push(("valid_from", from.clone()));
        }
        self.ask("settings_set", &fields)
    }

    fn core_setting_set(&self, body: Option<&Value>, lang: &str) -> Response {
        let key = body.and_then(|b| b.get("key")).and_then(Value::as_str);
        let value = body.and_then(|b| b.get("value")).and_then(Value::as_str);
        let (Some(key), Some(value)) = (key, value) else {
            return refusal(
                400,
                "invalid",
                "the body must be {\"key\": ..., \"value\": ...} with text values",
            );
        };
        self.ask(
            "core_settings_set",
            &[
                ("key", json!(key)),
                ("value", json!(value)),
                ("lang", json!(lang)),
            ],
        )
    }

    /// The session, the core settings and the plugins' list at once; the list's refusal in
    /// `plugins_refusal` with its status, as `GET /api/plugins` would answer.
    fn bootstrap(&self, lang: &str) -> Value {
        let plugins = self.ask("plugins", &[("lang", json!(lang))]);
        let list = serde_json::from_slice::<Value>(&plugins.body).unwrap_or(Value::Null);
        let (plugins, refusal) = if plugins.status == 200 {
            (list, Value::Null)
        } else {
            (
                Value::Null,
                json!({"status": plugins.status, "refusal": list["refusal"].clone()}),
            )
        };
        json!({
            "session": self.session_info(),
            "settings": self.core_settings(),
            "plugins": plugins,
            "plugins_refusal": refusal,
        })
    }

    /// Several `client` tool calls of one plugin in one request, in order, each as its own
    /// `POST /api/plugins/<p>/call/<tool>` would answer it: `{"results": [{"status", "body"}]}`.
    /// The calls are passed to the host one by one and unchanged: no argument is substituted and
    /// no answer kept (a view's identical calls are merged by the client). Together they take at
    /// most [`BATCH_DEADLINE`]; a call left without time is `unavailable` and not passed on, since the
    /// host runs one call of a plugin at a time and would only queue it behind the slow one.
    fn calls(&self, plugin: &str, body: Option<&Value>, lang: &str) -> Response {
        let Some(calls) = body
            .and_then(|b| b.get("calls"))
            .and_then(Value::as_array)
            .filter(|c| !c.is_empty() && c.len() <= MAX_CALLS)
        else {
            return refusal(
                400,
                "invalid",
                "the body must be {\"calls\": [{\"tool\": NAME, \"args\": {...}}, ...]}, 1 to 32 calls",
            );
        };
        let results = in_turn(calls, self.batch_deadline, host::DEADLINE, |call, limit| {
            let tool = call["tool"].as_str().filter(|t| tool_name(t));
            let answer = match (tool, &call["args"]) {
                (Some(_), Value::Object(_)) if limit.is_zero() => refusal(
                    503,
                    "unavailable",
                    "the plugin host answered the calls before this one too slowly",
                ),
                (Some(tool), args @ Value::Object(_)) => answered(
                    host::request(
                        "call",
                        &[
                            ("plugin", json!(plugin)),
                            ("tool", json!(tool)),
                            ("args", args.clone()),
                            ("lang", json!(lang)),
                        ],
                    )
                    .and_then(|request| self.host.ask_within(&request, limit)),
                ),
                _ => refusal(
                    400,
                    "invalid",
                    "each call is {\"tool\": NAME, \"args\": a JSON object}",
                ),
            };
            let body = serde_json::from_slice::<Value>(&answer.body).unwrap_or(Value::Null);
            json!({"status": answer.status, "body": body})
        });
        Response::json(200, &json!({ "results": results }))
    }

    fn session_info(&self) -> Value {
        json!({
            "language": self.settings.language,
            "url": self.settings.url,
            "version": BUILD_VERSION,
            "board": self.board.is_some(),
            "core_prompts": self.engine.is_some(),
            "day_summaries": self.engine.is_some(),
            "models": self.settings.qb.is_some(),
            "components": assets::COMPONENTS,
        })
    }

    /// The last outcome of the goals' run as Home shows it: its status (`ok`, `partial` with the
    /// items it left for the next run and the time it is behind from, or `failed` with its error)
    /// and when it started; null before the first run or when its file cannot be read.
    fn goals_run(&self) -> Value {
        /// The most bytes of the run's state file read.
        const MOST: u64 = 1024 * 1024;
        let Some(path) = &self.settings.aims_run else {
            return Value::Null;
        };
        let read = std::fs::File::open(path).and_then(|file| {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(file, MOST), &mut bytes)?;
            Ok(bytes)
        });
        let Some(last) = read
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|state| state.get("last").filter(|l| l.is_object()).cloned())
        else {
            return Value::Null;
        };
        json!({
            "status": last["status"],
            "started_at": last["started_at"],
            "left_out": last["left_out"],
            "behind_from": last["behind_from"],
            "stopped": last["stopped"],
            "error": last["error"],
            "shown": last["shown"],
        })
    }

    fn home(&self, lang: &str) -> Value {
        // The host's waiting questions and goals, the board's snapshot and the engine's proposals
        // do not depend on each other: asked at once, Home waits for the slowest, not for their sum.
        let read_proposals = || self.prompt_proposals();
        let read_snapshot = || self.board.as_deref().map(Board::snapshot);
        let read_goals =
            || host::request("aims_today", &[]).and_then(|request| self.host.ask(&request));
        let (waiting, goals, (snapshot, proposals)) = thread::scope(|scope| {
            let thread = thread::Builder::new;
            let proposals = Beside::start(scope, thread(), &read_proposals);
            let snapshot = Beside::start(scope, thread(), &read_snapshot);
            let goals = Beside::start(scope, thread(), &read_goals);
            let waiting = host::request("waiting", &[("lang", json!(lang))])
                .and_then(|request| self.host.ask(&request));
            let snapshot = snapshot
                .join()
                .unwrap_or_else(|_| Some(Err("the board's read panicked".into())));
            let proposals = proposals.join().unwrap_or(None);
            let goals = goals.join().unwrap_or_else(|_| {
                Err(host::Refusal::new("internal", "the goals' read panicked"))
            });
            (waiting, goals, (snapshot, proposals))
        });
        let (waiting, waiting_refusal) = match waiting {
            Ok(mut list) => {
                times::with_local(&mut list, &["created_at"], &|t| self.local_time(t));
                (list, Value::Null)
            }
            Err(refused) => (Value::Null, refused.body()["refusal"].clone()),
        };
        let (goals, goals_refusal) = match goals {
            Ok(list) => (list, Value::Null),
            Err(refused) => (Value::Null, refused.body()["refusal"].clone()),
        };
        let (done, next, why) = match snapshot {
            None => (Value::Null, Value::Null, "not_available"),
            Some(Err(e)) => {
                eprintln!("paseka-api: board: {e}");
                (Value::Null, Value::Null, "unavailable")
            }
            Some(Ok(snapshot)) => {
                let now = self.now();
                let today = self.today();
                (
                    board::done_today(&snapshot, &today, &|t| self.logical_day(t)),
                    board::next(&snapshot, now, &|t| self.local_time(t)),
                    "",
                )
            }
        };
        let reason = |v: &Value| if v.is_null() { json!(why) } else { Value::Null };
        let (proposals, proposals_refusal) = match proposals {
            None => (Value::Null, Value::Null),
            Some(Ok(list)) => (list, Value::Null),
            Some(Err(refused)) => (Value::Null, refused.body()["refusal"].clone()),
        };
        json!({
            "prompt_proposals": proposals,
            "prompt_proposals_refusal": proposals_refusal,
            "today": self.today(),
            "waiting": waiting,
            "waiting_refusal": waiting_refusal,
            "goals": goals,
            "goals_refusal": goals_refusal,
            "goals_run": self.goals_run(),
            "done_reason": reason(&done),
            "next_reason": reason(&next),
            "done": done,
            "next": next,
            // The snapshot is older than its fresh time and a newer one is being read: the client
            // asks again soon, as the board's page does.
            "board_refreshing": self.board.as_deref().is_some_and(Board::refreshing),
        })
    }

    /// Reads what the first requests would wait for (the hive's first board snapshot) in the
    /// background.
    pub fn warm(&self) {
        if let Some(board) = self.board.as_deref() {
            board.warm();
        }
    }

    /// The agents' board: the hive's board in five columns (`board::columns`).
    fn board(&self) -> Response {
        let Some(board) = self.board.as_ref() else {
            return refusal(
                404,
                "not_configured",
                "no hive: set hive_mcp.hive_command and hive_mcp.hive_config",
            );
        };
        match board.snapshot() {
            Ok(snapshot) => {
                let now = self.now();
                let mut answer = board::columns(&snapshot, now, &|t| self.local_time(t));
                answer["refreshing"] = json!(board.refreshing());
                // When the snapshot was read: the page says how current the board is.
                let age = board
                    .age()
                    .map_or(0, |a| i64::try_from(a.as_secs()).unwrap_or(0));
                answer["age_s"] = json!(age);
                answer["updated_local"] = json!(self.local_time(now - age));
                Response::json(200, &answer)
            }
            Err(e) => {
                eprintln!("paseka-api: board: {e}");
                refusal(503, "unavailable", "the hive's board cannot be read now")
            }
        }
    }

    /// One card of the agents' board from the inside, read only (`board::card_view`).
    fn board_card(&self, id: &str) -> Response {
        let Some(board) = self.board.as_ref() else {
            return refusal(
                404,
                "not_configured",
                "no hive: set hive_mcp.hive_command and hive_mcp.hive_config",
            );
        };
        if !board::card_id(id) {
            return refusal(404, "unknown_card", "no such card");
        }
        match board.card(id) {
            Ok(Some(read)) => Response::json(
                200,
                &board::card_view(&read, self.now(), &|t| self.local_time(t)),
            ),
            Ok(None) => refusal(404, "unknown_card", "no such card"),
            Err(e) => {
                eprintln!("paseka-api: board: card: {e}");
                refusal(503, "unavailable", "the hive's card cannot be read now")
            }
        }
    }

    /// The page "Models and subscriptions" (sections 9 and 11), or the switch of the
    /// conversation's model on it.
    fn models(&self, switch: Option<&Value>) -> Response {
        let Some(qb) = self.settings.qb.as_ref() else {
            return refusal(404, "not_configured", "no model gateway: set qb.socket");
        };
        let local = |t: u64| self.local_time(i64::try_from(t).unwrap_or(i64::MAX));
        let engine = self.engine.as_deref();
        let answer = match switch {
            None => models::page(qb, engine, &local),
            Some(body) => models::switch_chat(qb, engine, body),
        };
        match answer {
            Ok(value) => Response::json(200, &value),
            Err(refused) => refusal(refused.status, refused.code, &refused.message),
        }
    }

    fn core_settings(&self) -> Value {
        json!({
            "language": self.settings.language,
            "timezone": self.settings.timezone,
            "day_start": self.settings.day_start,
            "today": self.today(),
            "writable": false,
            "version": BUILD_VERSION,
            "server": {
                "name": self.host_name,
                "address": self.settings.url,
            },
        })
    }
}

impl Server {
    /// The owner's logical day now: the date of `engine.timezone` at now minus `engine.day_start`
    /// (ADR-0126 section 6), as the plugin host computes it.
    pub fn today(&self) -> String {
        self.logical_day(self.now())
    }

    /// The owner's logical day of Unix time `t`.
    pub fn logical_day(&self, t: i64) -> String {
        let start = self.settings.day_start.as_deref().map_or(0, minutes_of) * 60;
        let local = t + self.zone.offset_at(t) - start;
        date_of_days(local.div_euclid(86_400))
    }

    fn now(&self) -> i64 {
        i64::try_from((self.clock)()).unwrap_or(i64::MAX)
    }

    /// `YYYY-MM-DD HH:MM` of Unix time `t` in the install's zone.
    pub fn local_time(&self, t: i64) -> String {
        let local = t + self.zone.offset_at(t);
        let secs = local.rem_euclid(86_400);
        format!(
            "{} {:02}:{:02}",
            date_of_days(local.div_euclid(86_400)),
            secs / 3600,
            secs % 3600 / 60
        )
    }
}

/// The zone of `engine.timezone`, else of `/etc/localtime`, else UTC: the plugin host's choice.
fn load_zone(name: Option<&str>) -> Zone {
    let dirs: Vec<&Path> = paseka_civil::ZONEINFO_DIRS.iter().map(Path::new).collect();
    match name {
        Some(name) => Zone::named(name, &dirs),
        None => Zone::from_file(Path::new("/etc/localtime")),
    }
    .unwrap_or_else(|e| {
        eprintln!("paseka-api: time zone: {e}; using UTC");
        Zone::utc()
    })
}

/// Minutes after midnight of `HH:MM`; 0 when malformed.
fn minutes_of(text: &str) -> i64 {
    let Some((h, m)) = text.split_once(':') else {
        return 0;
    };
    match (h.trim().parse::<i64>(), m.trim().parse::<i64>()) {
        (Ok(h), Ok(m)) if (0..24).contains(&h) && (0..60).contains(&m) => h * 60 + m,
        _ => 0,
    }
}

/// `YYYY-MM-DD` of a day count since 1970-01-01.
fn date_of_days(days: i64) -> String {
    let (y, m, d) = paseka_civil::civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The response of an answer, or of the refusal in its place.
fn answered(answer: Result<Value, Refusal>) -> Response {
    match answer {
        Ok(answer) => Response::json(200, &answer),
        Err(refused) => Response::json(refused.status(), &refused.body()),
    }
}

fn refusal(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &Refusal::new(code, message).body())
}

/// The query parameter of a callback that came through [`bounce`] once.
const BOUNCED: &str = "paseka_bounced";

/// The query parameters of a consent page's redirect that [`Server::consent_callback`] reads.
const CALLBACK_PARAMS: [&str; 3] = ["state", "code", "error"];

/// A page that loads the callback of the connector `name` again from this origin with
/// [`BOUNCED`] and the [`CALLBACK_PARAMS`] of the request; what else a consent page sends, such as
/// `scope` and `iss`, is left out. One of the three with a character outside those of a
/// percent-encoded value gets the `session` outcome instead.
fn bounce(request: &Request, name: &str) -> Response {
    let mut query = String::new();
    for param in CALLBACK_PARAMS {
        let Some(value) = request.param(param) else {
            continue;
        };
        let safe = value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'%' | b'=' | b'+' | b'.' | b'_' | b'~' | b'-' | b'/')
        });
        if !safe {
            return consent_outcome(name, Some("session"));
        }
        let _ = write!(query, "{param}={value}&amp;");
    }
    let page = format!(
        "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" \
         content=\"0;url={}?{query}{BOUNCED}=1\"><title>paseka</title>",
        request.path,
    );
    Response {
        status: 200,
        headers: vec![("Cache-Control", "no-store".to_owned())],
        content_type: Some("text/html; charset=utf-8"),
        body: page.into_bytes(),
    }
}

/// The redirect of a consent of the connector `name` to the connectors' settings: granted without
/// `reason`, else refused with it.
fn consent_outcome(name: &str, reason: Option<&str>) -> Response {
    let outcome = match reason {
        None => "granted".to_owned(),
        Some(reason) => format!("refused&reason={reason}"),
    };
    Response::empty(303)
        .with(
            "Location",
            format!("/#/settings/connectors?connector={name}&outcome={outcome}"),
        )
        .with("Cache-Control", "no-store")
}

fn json_body(request: &Request) -> bool {
    request
        .header("content-type")
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case("application/json")
}

fn asset(request: &Request) -> Response {
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        return Response::empty(405).with("Allow", "GET, HEAD");
    }
    let Some((index, file)) = assets::find(&request.path) else {
        return Response::empty(404);
    };
    let Some(served) = assets::served(index) else {
        return Response::empty(404);
    };
    // A file the index of this build names (`?v=<version>`) never changes under that name: the
    // browser keeps it without asking again. The index, and a file asked for without the
    // version, are revalidated by their ETag.
    let cache = if file.path != "/index.html" && request.param("v") == Some(assets::version()) {
        IMMUTABLE
    } else {
        "no-cache"
    };
    let zipped = gzip::accepted(request.header("accept-encoding"));
    // The compressed body is another representation: its own ETag.
    let tag = if zipped {
        format!("{}-gz\"", served.etag.trim_end_matches('"'))
    } else {
        served.etag.clone()
    };
    let known = request
        .header("if-none-match")
        .is_some_and(|v| v.split(',').any(|t| t.trim() == tag));
    let mut answer = Response {
        status: if known { 304 } else { 200 },
        headers: vec![("ETag", tag), ("Vary", "Accept-Encoding".to_owned())],
        content_type: (!known).then_some(file.content_type),
        body: Vec::new(),
    }
    .with("Cache-Control", cache);
    if !known {
        if zipped {
            answer.body = served.gzip();
            answer = answer.with("Content-Encoding", "gzip");
        } else {
            answer.body = served.plain();
        }
    }
    answer
}

/// `^[a-z][a-z0-9_]{0,31}$`, a plugin name.
pub fn plugin_name(name: &str) -> bool {
    name.len() <= 32
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `^[a-z][a-z0-9_]{0,63}$`, a tool name.
pub fn tool_name(name: &str) -> bool {
    name.len() <= 64
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The cause's reason of an owner's change of a goal that names none.
const GOAL_REASON: &str = "changed in the dashboard";

/// One field of a host request: its name and value.
type Field = (&'static str, Value);

/// The host's op and its fields of a `/api/goals` request (ADR-0130 section 4), or the answer
/// refusing it. A change's cause is always the owner.
fn goal_call(request: &Request, parts: &[&str]) -> Result<(&'static str, Vec<Field>), Response> {
    let (op, id) = match (request.method.as_str(), parts) {
        ("GET", ["goals"]) => {
            return Ok(("aims_heads", state_field(request).into_iter().collect()));
        }
        ("GET", ["goals", id]) => ("aim_get", id),
        ("POST", ["goals", id, "state"]) => ("aim_state", id),
        ("POST", ["goals", id, "edit"]) => ("aim_edit", id),
        _ => return Err(refusal(404, "not_found", "no such endpoint")),
    };
    let Some(id) = goal_id(id) else {
        return Err(refusal(404, "not_found", "no such goal"));
    };
    let mut fields = vec![("aim", json!(id))];
    if op == "aim_get" {
        return Ok((op, fields));
    }
    let Ok(Value::Object(mut body)) = serde_json::from_slice(&request.body) else {
        return Err(refusal(400, "invalid", "the body must be a JSON object"));
    };
    let reason = body.remove("reason").unwrap_or_else(|| json!(GOAL_REASON));
    let mut given = body.into_iter();
    let change = match (op, given.next(), given.next()) {
        ("aim_state", Some((name, state)), None)
            if name == "state" && (state == "done" || state == "rejected") =>
        {
            ("state", state)
        }
        ("aim_edit", Some((name, value)), None)
            if matches!(name.as_str(), "gist" | "due" | "next_step") =>
        {
            ("edit", json!({ name: value }))
        }
        ("aim_state", ..) => {
            return Err(refusal(
                400,
                "invalid",
                "the body must be {\"state\": \"done\"|\"rejected\"}, with a \"reason\" if any",
            ));
        }
        _ => {
            return Err(refusal(
                400,
                "invalid",
                "the body must have exactly one of \"gist\", \"due\" and \"next_step\", with a \"reason\" if any",
            ));
        }
    };
    fields.push(change);
    fields.push(("cause", json!({"actor": "owner", "reason": reason})));
    Ok((op, fields))
}

/// The state of the goals the query asks for, as a field of a host request.
fn state_field(request: &Request) -> Option<Field> {
    request.param("state").map(|state| ("state", json!(state)))
}

/// The goal's id a path names: a positive whole number in digits only.
fn goal_id(text: &str) -> Option<i64> {
    text.parse::<i64>()
        .ok()
        .filter(|id| *id > 0 && text.bytes().all(|b| b.is_ascii_digit()))
}

/// The C6 method and input of a `/api/core-prompts` request, or the answer refusing it.
fn core_prompt_call(request: &Request, parts: &[&str]) -> Result<(&'static str, Value), Response> {
    let body = serde_json::from_slice::<Value>(&request.body).ok();
    let field = |name: &str| body.as_ref().and_then(|b| b.get(name)).cloned();
    let wire = |value: Result<Value, serde_json::Error>| value.unwrap_or(Value::Null);
    Ok(match (request.method.as_str(), parts) {
        ("GET", ["core-prompts"]) => ("core_prompts", wire(serde_json::to_value(Empty {}))),
        ("GET", ["core-prompts", id]) if core_prompt_id(id) => (
            "core_prompt",
            wire(serde_json::to_value(CorePromptRequest {
                id: (*id).to_owned(),
            })),
        ),
        ("PUT", ["core-prompts", id]) if core_prompt_id(id) => {
            match field("text").as_ref().and_then(Value::as_str) {
                Some(text) if !text.trim().is_empty() => (
                    "core_prompt_set",
                    wire(serde_json::to_value(CorePromptSetRequest {
                        id: (*id).to_owned(),
                        text: text.to_owned(),
                    })),
                ),
                _ => {
                    return Err(refusal(
                        400,
                        "invalid",
                        "the body must be {\"text\": \"...\"} with a text that is not blank",
                    ));
                }
            }
        }
        ("POST", ["core-prompts", id, "restore"]) if core_prompt_id(id) => {
            let version = match field("version") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_u64().filter(|v| *v > 0).ok_or_else(|| {
                    refusal(400, "invalid", "version must be a positive integer")
                })?),
            };
            (
                "core_prompt_restore",
                wire(serde_json::to_value(CorePromptRestoreRequest {
                    id: (*id).to_owned(),
                    version,
                })),
            )
        }
        ("POST", ["core-prompts", id, "decide"]) if core_prompt_id(id) => {
            let version = field("version").as_ref().and_then(Value::as_u64);
            let confirm = field("confirm").as_ref().and_then(Value::as_bool);
            let (Some(version), Some(confirm)) = (version.filter(|v| *v > 0), confirm) else {
                return Err(refusal(
                    400,
                    "invalid",
                    "the body must be {\"version\": N, \"confirm\": true|false}",
                ));
            };
            (
                "core_prompt_decide",
                wire(serde_json::to_value(CorePromptDecideRequest {
                    id: (*id).to_owned(),
                    version,
                    confirm,
                })),
            )
        }
        _ => return Err(refusal(404, "not_found", "no such endpoint")),
    })
}

/// A day, C6 `Day`: `^[0-9]{4}-[0-9]{2}-[0-9]{2}$`.
pub fn day_name(day: &str) -> bool {
    day.len() == 10
        && day.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Whether `answer` is of `day` and keeps what C6 `DayMeetings` says beyond its types: the fields
/// of its state and no others, and each meeting's times.
fn answer_holds(answer: &DayMeetings, day: &str) -> bool {
    let fields = match (
        answer.state,
        &answer.meetings,
        answer.more,
        answer.reason.as_deref(),
    ) {
        (DayMeetingsState::NotConnected, None, None, None) => true,
        (DayMeetingsState::Connected, Some(meetings), Some(_), None) => {
            meetings.iter().all(meeting_holds)
        }
        (DayMeetingsState::Failed, None, None, Some(reason)) => !reason.is_empty(),
        _ => false,
    };
    fields && answer.date == day
}

/// Whether `meeting` has both wall times, or neither when it takes whole days.
fn meeting_holds(meeting: &Meeting) -> bool {
    match (&meeting.start, &meeting.end) {
        (None, None) => meeting.all_day,
        (Some(start), Some(end)) => !meeting.all_day && wall_time(start) && wall_time(end),
        _ => false,
    }
}

/// An owner's wall time as C6 writes it, `YYYY-MM-DD HH:MM`.
fn wall_time(text: &str) -> bool {
    text.split_once(' ').is_some_and(|(day, clock)| {
        day_name(day)
            && matches!(
                clock.as_bytes(),
                [b'0' | b'1', b'0'..=b'9', b':', b'0'..=b'5', b'0'..=b'9']
                    | [b'2', b'0'..=b'3', b':', b'0'..=b'5', b'0'..=b'9']
            )
    })
}

/// A core prompt's id, C6 `CorePromptId`: `^[a-z][a-z0-9_]{0,63}$`.
pub fn core_prompt_id(id: &str) -> bool {
    id.len() <= 64
        && id.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two of three calls hang (issue 1211): the batch keeps its deadline and the answer before
    /// them, and the call after them is left without time.
    #[test]
    fn slow_calls_end_a_batch_at_its_deadline() {
        let ms = Duration::from_millis;
        let limits = in_turn(
            &[false, true, true, false],
            ms(80),
            ms(50),
            |hangs, limit| {
                if *hangs {
                    thread::sleep(limit);
                }
                limit
            },
        );
        assert_eq!(limits[..2], [ms(50), ms(50)]);
        assert!(limits[2] <= ms(30), "{limits:?}");
        assert_eq!(limits[3], Duration::ZERO);
    }

    /// A stack larger than the address space, for which the system gives no thread.
    #[test]
    fn a_read_without_a_thread_is_made_at_its_join() {
        let here = thread::current().id();
        let read = || thread::current().id();
        thread::scope(|scope| {
            let beside = Beside::start(scope, thread::Builder::new(), &read);
            assert_ne!(beside.join().unwrap(), here);
            let refused = thread::Builder::new().stack_size(1 << 60);
            let beside = Beside::start(scope, refused, &read);
            assert!(beside.thread.is_none());
            assert_eq!(beside.join().unwrap(), here);
        });
    }

    #[test]
    fn names() {
        assert!(plugin_name("nutrition") && plugin_name("a_b1"));
        assert!(!plugin_name("Nutrition") && !plugin_name("") && !plugin_name("1a"));
        assert!(!plugin_name(&"a".repeat(33)) && !plugin_name("a-b"));
        assert!(tool_name("nutrition_day") && !tool_name("nutrition-day"));
        assert!(day_name("2026-12-16"));
        assert!(!day_name("2026-12-1") && !day_name("16.12.2026") && !day_name("2026-12-16x"));
    }

    #[test]
    fn day_start_minutes() {
        assert_eq!(minutes_of("04:30"), 270);
        assert_eq!(minutes_of("00:00"), 0);
        assert_eq!(minutes_of("24:00"), 0);
        assert_eq!(minutes_of("x"), 0);
        assert_eq!(date_of_days(0), "1970-01-01");
    }
}
