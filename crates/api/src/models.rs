//! The page "Models and subscriptions" (ADR-0130 section 9): which model and effort each route of
//! the qb gateway runs, on which ladder step, and which logins the owner has connected, by name
//! only, with their state and limits; and the switch of one route's model, effort or step.
//!
//! Every fact comes from qb over its wire: the gateway's C4G `GET /v1/model/config/routes`,
//! `GET /v1/model/routes`, `GET /v1/model/ladder?role=` and `GET /v1/model/spend` on `qb.socket`,
//! and, with `api.qbd_bearer_file`, qbd's C4 `GET /v1/state`. A switch is qb's own edit of its
//! config, `PUT /v1/model/config/routes` with the `If-Match` of the read: this daemon never
//! writes qb's files. It answers only names, models, efforts, states, fractions and the install's
//! wall times: never a credential path, a key, a token or an amount of money.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paseka_contracts::generated::c4::{RolesResponse, StateResponse};
use paseka_contracts::generated::c4g::{
    ConfigRoute, ConfigRoutes, ConfigRoutesPut, ConfigRoutesWritten, LadderAnswer, RoutesAnswer,
    SpendAnswer,
};
use serde_json::{Map, Value, json};

/// The longest wait for the connect, the request and the answer of one call.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The most bytes of one answer read.
pub const MAX_ANSWER: usize = 2 * 1024 * 1024;
/// The efforts a pinned route may name (C4G `Effort`).
pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "max"];
/// qbd's socket when `api.qbd_socket` is unset: the path qb's packaged unit serves.
pub const DEFAULT_QBD_SOCKET: &str = "/run/qb/qb.sock";
/// The keys of the config that name a route, and what the install uses that route for.
pub const ROUTE_KEYS: [(&str, &str); 5] = [
    ("engine.default_route", "conversation"),
    ("engine.compression.route", "compression"),
    ("engine.no_ask_guard.route", "guard"),
    ("night.route", "night"),
    ("feedback.bug_route", "bug_reports"),
];

/// qb as `qb.socket` and `[api]` name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qb {
    /// The gateway's C4G socket, `qb.socket`.
    pub gateway: PathBuf,
    /// qbd's C4 socket, `api.qbd_socket`.
    pub qbd: PathBuf,
    /// The file holding the bearer of a qbd client, `api.qbd_bearer_file`; without it the
    /// logins' state is not read.
    pub qbd_bearer_file: Option<PathBuf>,
    /// Whether the page may switch a route, `api.models_edit` (default true).
    pub edit: bool,
    /// The routes the install's config names, with their use, in [`ROUTE_KEYS`] order.
    pub uses: Vec<(String, &'static str)>,
}

/// A refusal the dashboard answers: status, code and words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// The HTTP status.
    pub status: u16,
    /// `read_only`, `changed`, `not_found`, `invalid`, `refused`, `other_account`,
    /// `unavailable`.
    pub code: &'static str,
    /// The words, without a path or a secret.
    pub message: String,
}

impl Refused {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

/// One answer of qb: status, `ETag` without quotes, and the JSON body (`null` when empty).
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// The status code.
    pub status: u16,
    /// The strong `ETag`, unquoted.
    pub etag: Option<String>,
    /// The body.
    pub body: Value,
}

impl Answer {
    /// The words of an error answer: C4G's `message`, C4's `message`, else the status.
    fn message(&self) -> String {
        self.body
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| format!("answered {}", self.status), str::to_owned)
    }
}

/// One HTTP/1.1 request on a new connection to `socket`: `method target`, the extra `headers`,
/// and a JSON `body`. The answer is read to the end, at most [`MAX_ANSWER`] bytes.
///
/// # Errors
/// The connection, the exchange or the answer's form failed; the words name no secret.
pub fn call(
    socket: &Path,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<Answer, String> {
    let mut stream = UnixStream::connect(socket).map_err(|e| format!("connect: {e}"))?;
    stream
        .set_read_timeout(Some(TIMEOUT))
        .and_then(|()| stream.set_write_timeout(Some(TIMEOUT)))
        .map_err(|e| format!("socket: {e}"))?;
    let mut head =
        format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (name, value) in headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    if let Some(body) = body {
        let _ = write!(
            head,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    } else if method != "GET" {
        head.push_str("Content-Length: 0\r\n");
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body.unwrap_or_default());
    stream
        .write_all(&bytes)
        .map_err(|e| format!("write: {e}"))?;
    let mut raw = Vec::new();
    (&mut stream)
        .take(u64::try_from(MAX_ANSWER).unwrap_or(u64::MAX) + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("read: {e}"))?;
    if raw.len() > MAX_ANSWER {
        return Err("the answer is larger than is read".into());
    }
    parse(&raw)
}

/// The answer of `raw`.
///
/// # Errors
/// Not an HTTP/1.x answer with a JSON body, or a chunked one.
pub fn parse(raw: &[u8]) -> Result<Answer, String> {
    let malformed = || "malformed answer".to_owned();
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(malformed)?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| malformed())?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let status = match (first.next(), first.next()) {
        (Some(version), Some(code)) if version.starts_with("HTTP/1.") => {
            code.parse::<u16>().map_err(|_| malformed())?
        }
        _ => return Err(malformed()),
    };
    let mut etag = None;
    let mut length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("etag") {
            etag = Some(value.trim_matches('"').to_owned());
        } else if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.parse::<usize>().map_err(|_| malformed())?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err("a chunked answer is not read".into());
        }
    }
    let rest = &raw[end + 4..];
    let body = match length {
        Some(n) => rest.get(..n).ok_or_else(malformed)?,
        None => rest,
    };
    let body = if body.iter().all(u8::is_ascii_whitespace) {
        Value::Null
    } else {
        serde_json::from_slice(body).map_err(|_| malformed())?
    };
    Ok(Answer { status, etag, body })
}

/// Why a read of qb gave no value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Failed {
    /// No answer: the reason.
    Down(String),
    /// An answer other than 200: its status and words.
    Status(u16, String),
    /// A 200 whose body is not the contract's.
    Malformed,
}

impl Failed {
    fn text(&self) -> String {
        match self {
            Self::Down(reason) => reason.clone(),
            Self::Status(status, message) => format!("{status}: {message}"),
            Self::Malformed => "malformed answer".into(),
        }
    }
}

/// The 200 body and `ETag` of `GET target` on `socket`.
fn get(
    socket: &Path,
    target: &str,
    headers: &[(&str, &str)],
) -> Result<(Value, Option<String>), Failed> {
    let answer = call(socket, "GET", target, headers, None).map_err(Failed::Down)?;
    if answer.status == 200 {
        Ok((answer.body, answer.etag))
    } else {
        Err(Failed::Status(answer.status, answer.message()))
    }
}

fn config_routes(qb: &Qb) -> Result<ConfigRoutes, Failed> {
    let (body, _) = get(&qb.gateway, "/v1/model/config/routes", &[])?;
    serde_json::from_value(body).map_err(|_| Failed::Malformed)
}

fn routes(qb: &Qb) -> Result<RoutesAnswer, Failed> {
    let (body, _) = get(&qb.gateway, "/v1/model/routes", &[])?;
    serde_json::from_value(body).map_err(|_| Failed::Malformed)
}

fn ladder(qb: &Qb, role: &str) -> Result<LadderAnswer, Failed> {
    let target = format!("/v1/model/ladder?role={}", encode(role));
    let (body, _) = get(&qb.gateway, &target, &[])?;
    serde_json::from_value(body).map_err(|_| Failed::Malformed)
}

fn spend(qb: &Qb) -> Result<SpendAnswer, Failed> {
    let (body, _) = get(&qb.gateway, "/v1/model/spend", &[])?;
    serde_json::from_value(body).map_err(|_| Failed::Malformed)
}

/// qbd's state, `None` without `api.qbd_bearer_file`.
fn qbd_state(qb: &Qb) -> Option<Result<StateResponse, Failed>> {
    Some(qbd_get(qb, "/v1/state")?.and_then(|body| {
        serde_json::from_value::<StateResponse>(body).map_err(|_| Failed::Malformed)
    }))
}

/// The roles qbd runs, every step of every ladder; `None` without `api.qbd_bearer_file` or when
/// qbd does not answer them (the page then offers only the steps a route names).
fn qbd_roles(qb: &Qb) -> Option<RolesResponse> {
    match qbd_get(qb, "/v1/roles")? {
        Ok(body) => serde_json::from_value(body).ok(),
        Err(e) => {
            eprintln!("paseka-api: models: qbd's roles: {}", e.text());
            None
        }
    }
}

/// The 200 body of `GET target` on qbd with the bearer of `api.qbd_bearer_file`; `None` without
/// that key.
fn qbd_get(qb: &Qb, target: &str) -> Option<Result<Value, Failed>> {
    let file = qb.qbd_bearer_file.as_ref()?;
    let bearer = match std::fs::read_to_string(file) {
        Ok(text) if !text.trim().is_empty() => text.trim().to_owned(),
        Ok(_) => return Some(Err(Failed::Down("the qbd bearer file is empty".into()))),
        Err(e) => {
            return Some(Err(Failed::Down(format!(
                "the qbd bearer file cannot be read: {}",
                e.kind()
            ))));
        }
    };
    let authorization = format!("Bearer {bearer}");
    Some(
        get(
            &qb.qbd,
            target,
            &[("Authorization", authorization.as_str())],
        )
        .map(|(body, _)| body),
    )
}

/// `text` percent-encoded but for the unreserved characters of RFC 3986.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// The kind of a route: a ladder step of its role, a pin, or a chain of pins.
fn kind(route: &ConfigRoute) -> &'static str {
    if route.chain.is_some() {
        "chain"
    } else if route.difficulty.is_some() {
        "ladder"
    } else {
        "pin"
    }
}

/// The page: routes, ladders and logins; `local` writes a Unix time as the install's wall time.
///
/// # Errors
/// `unavailable` (503) when the gateway answers neither its routes nor its config.
pub fn page(qb: &Qb, local: &dyn Fn(u64) -> String) -> Result<Value, Refused> {
    let state = routes(qb);
    let config = config_routes(qb);
    if let (Err(a), Err(b)) = (&state, &config) {
        eprintln!(
            "paseka-api: models: the gateway: {}; {}",
            a.text(),
            b.text()
        );
        return Err(Refused::new(
            503,
            "unavailable",
            "the model gateway does not answer now",
        ));
    }
    let route_states: BTreeMap<String, Value> = state
        .as_ref()
        .map(|answer| {
            answer
                .routes
                .iter()
                .map(|r| {
                    let mut entry = Map::new();
                    entry.insert("state".into(), json!(r.state.as_str()));
                    if let Some(at) = r.resets_at {
                        entry.insert("resets_local".into(), json!(local(at)));
                    }
                    if let (Some(vendor), Some(model)) = (&r.vendor, &r.model) {
                        entry.insert("vendor".into(), json!(vendor));
                        entry.insert("model".into(), json!(model));
                    }
                    (r.alias.clone(), Value::Object(entry))
                })
                .collect()
        })
        .unwrap_or_default();
    let config_reason = match &config {
        Ok(_) => Value::Null,
        Err(Failed::Status(403, _)) => json!("other_account"),
        Err(e) => {
            eprintln!("paseka-api: models: the gateway's config: {}", e.text());
            json!("unreadable")
        }
    };
    let config = config.ok();
    let ladders = config.as_ref().map_or_else(
        || Ladders {
            answers: Vec::new(),
            roles: None,
        },
        |c| ladders(qb, c),
    );
    let ladder_values = ladders.values(local);
    let routes = match &config {
        Some(config) => config
            .routes
            .iter()
            .map(|route| route_value(qb, config, route, &route_states, &ladders))
            .collect::<Vec<_>>(),
        None => route_states
            .iter()
            .map(|(alias, state)| {
                let mut entry = Map::new();
                entry.insert("alias".into(), json!(alias));
                entry.insert("uses".into(), json!(uses_of(qb, alias)));
                entry.insert("editable".into(), json!(false));
                if let Some(fields) = state.as_object() {
                    entry.extend(fields.clone());
                }
                Value::Object(entry)
            })
            .collect(),
    };
    let (logins, logins_reason) = logins(qb, config.as_ref(), local);
    let editable = qb.edit && config.is_some();
    let edit_reason = if editable {
        Value::Null
    } else if qb.edit {
        config_reason.clone()
    } else {
        json!("read_only")
    };
    Ok(json!({
        "editable": editable,
        "edit_reason": edit_reason,
        "config_reason": config_reason,
        "sha256": config.as_ref().map(|c| c.sha256.clone()),
        "efforts": EFFORTS,
        "routes": routes,
        "ladders": ladder_values,
        "logins": logins,
        "logins_reason": logins_reason,
    }))
}

/// The ladders of the roles the config's ladder routes name: the gateway's answers (the steps a
/// route names, with their states) and qbd's roles (every step), when qbd is read.
struct Ladders {
    answers: Vec<LadderAnswer>,
    roles: Option<RolesResponse>,
}

impl Ladders {
    /// Every step of `role`: those of the gateway's answer and of qbd's ladder, sorted.
    fn steps(&self, role: &str) -> Vec<u64> {
        let mut steps = BTreeSet::new();
        for answer in self.answers.iter().filter(|a| a.role == role) {
            steps.extend(answer.steps.iter().map(|s| s.difficulty));
        }
        for config in self.roles.iter().flat_map(|r| &r.roles) {
            if config.name == role {
                steps.extend(config.ladder.iter().map(|s| s.difficulty));
            }
        }
        steps.into_iter().collect()
    }

    /// The models every step of every ladder names for `vendor`.
    fn models(&self, vendor: &str) -> Vec<String> {
        let answered = self
            .answers
            .iter()
            .flat_map(|l| &l.steps)
            .flat_map(|s| &s.candidates)
            .filter(|c| c.vendor == vendor)
            .map(|c| c.model.clone());
        let run = self
            .roles
            .iter()
            .flat_map(|r| &r.roles)
            .flat_map(|r| &r.ladder)
            .flat_map(|s| &s.candidates)
            .filter(|c| c.vendor == vendor)
            .map(|c| c.model.clone());
        answered.chain(run).collect()
    }

    /// The page's ladders: each role's steps sorted, a step no route names with its candidates
    /// from qbd, without a state and with no route.
    fn values(&self, local: &dyn Fn(u64) -> String) -> Vec<Value> {
        self.answers
            .iter()
            .map(|answer| {
                let mut steps: BTreeMap<u64, Value> = answer
                    .steps
                    .iter()
                    .map(|step| {
                        let candidates: Vec<Value> = step
                            .candidates
                            .iter()
                            .map(|c| {
                                let mut entry = Map::new();
                                entry.insert("vendor".into(), json!(c.vendor));
                                entry.insert("model".into(), json!(c.model));
                                entry.insert("effort".into(), json!(c.effort));
                                entry.insert("tier".into(), json!(c.tier));
                                entry.insert("state".into(), json!(c.state.as_str()));
                                if let Some(at) = c.resets_at {
                                    entry.insert("resets_local".into(), json!(local(at)));
                                }
                                Value::Object(entry)
                            })
                            .collect();
                        let value = json!({"step": step.difficulty, "routes": step.routes,
                            "candidates": candidates});
                        (step.difficulty, value)
                    })
                    .collect();
                let run = self.roles.iter().flat_map(|r| &r.roles);
                for config in run.filter(|r| r.name == answer.role) {
                    for step in &config.ladder {
                        steps.entry(step.difficulty).or_insert_with(|| {
                            let candidates: Vec<Value> = step
                                .candidates
                                .iter()
                                .map(|c| {
                                    json!({"vendor": c.vendor, "model": c.model,
                                    "effort": c.effort, "tier": c.tier, "state": null})
                                })
                                .collect();
                            json!({"step": step.difficulty, "routes": [], "candidates": candidates})
                        });
                    }
                }
                json!({"role": answer.role, "steps": steps.into_values().collect::<Vec<_>>()})
            })
            .collect()
    }
}

/// The ladders of the roles the config's ladder routes name, in the order of their first route,
/// with qbd's roles when qbd is read.
fn ladders(qb: &Qb, config: &ConfigRoutes) -> Ladders {
    let mut seen = BTreeSet::new();
    let mut answers = Vec::new();
    for route in config.routes.iter().filter(|r| kind(r) == "ladder") {
        if !seen.insert(route.role.clone()) {
            continue;
        }
        match ladder(qb, &route.role) {
            Ok(answer) => answers.push(answer),
            Err(e) => eprintln!(
                "paseka-api: models: the ladder of {}: {}",
                route.role,
                e.text()
            ),
        }
    }
    let roles = if seen.is_empty() { None } else { qbd_roles(qb) };
    Ladders { answers, roles }
}

/// What the install uses `alias` for, in [`ROUTE_KEYS`] order.
fn uses_of(qb: &Qb, alias: &str) -> Vec<&'static str> {
    qb.uses
        .iter()
        .filter(|(a, _)| a == alias)
        .map(|(_, used)| *used)
        .collect()
}

/// The models a pinned route of `vendor` may switch to: every model the gateway's routes and
/// ladders name for that vendor, sorted.
fn choices(config: &ConfigRoutes, ladders: &Ladders, vendor: &str) -> Vec<String> {
    let mut models = BTreeSet::new();
    for route in &config.routes {
        if route.vendor.as_deref() == Some(vendor)
            && let Some(model) = &route.model
        {
            models.insert(model.clone());
        }
        for step in route.chain.iter().flatten() {
            if step.vendor == vendor {
                models.insert(step.model.clone());
            }
        }
    }
    models.extend(ladders.models(vendor));
    models.into_iter().collect()
}

fn route_value(
    qb: &Qb,
    config: &ConfigRoutes,
    route: &ConfigRoute,
    route_states: &BTreeMap<String, Value>,
    ladders: &Ladders,
) -> Value {
    let mut entry = Map::new();
    let kind = kind(route);
    entry.insert("alias".into(), json!(route.alias));
    entry.insert("uses".into(), json!(uses_of(qb, &route.alias)));
    entry.insert("kind".into(), json!(kind));
    entry.insert("role".into(), json!(route.role));
    entry.insert("logins".into(), json!(route.logins));
    let state = route_states.get(&route.alias);
    entry.insert(
        "state".into(),
        state
            .and_then(|s| s.get("state"))
            .cloned()
            .unwrap_or_else(|| json!("unknown")),
    );
    if let Some(resets) = state.and_then(|s| s.get("resets_local")) {
        entry.insert("resets_local".into(), resets.clone());
    }
    match kind {
        "chain" => {
            entry.insert(
                "chain".into(),
                json!(
                    route
                        .chain
                        .iter()
                        .flatten()
                        .map(|s| json!({"vendor": s.vendor, "model": s.model, "effort": s.effort}))
                        .collect::<Vec<_>>()
                ),
            );
            entry.insert("editable".into(), json!(false));
        }
        "ladder" => {
            let steps = ladders.steps(&route.role);
            entry.insert("step".into(), json!(route.difficulty));
            entry.insert("steps".into(), json!(steps));
            entry.insert("editable".into(), json!(qb.edit && steps.len() > 1));
        }
        _ => {
            let vendor = route.vendor.as_deref().unwrap_or_default();
            entry.insert("vendor".into(), json!(route.vendor));
            entry.insert("model".into(), json!(route.model));
            entry.insert("effort".into(), json!(route.effort));
            entry.insert("models".into(), json!(choices(config, ladders, vendor)));
            entry.insert("editable".into(), json!(qb.edit));
        }
    }
    Value::Object(entry)
}

/// The logins by name with their kind, state, windows and the used share of a monthly cap;
/// the reason when qbd's state is not read.
fn logins(
    qb: &Qb,
    config: Option<&ConfigRoutes>,
    local: &dyn Fn(u64) -> String,
) -> (Vec<Value>, Value) {
    let keys: BTreeSet<String> = config
        .and_then(|c| c.spend_caps.as_ref())
        .map(|caps| caps.keys().cloned().collect())
        .unwrap_or_default();
    let spent: BTreeMap<String, Value> = spend(qb)
        .map(|answer| {
            answer
                .logins
                .iter()
                .filter(|l| l.cap_usd > 0.0)
                .map(|l| {
                    let used = (l.spent_usd + l.reserved_usd.unwrap_or(0.0)) / l.cap_usd;
                    (
                        l.login.clone(),
                        json!({"used": share(used), "resets_local": local(l.period_end)}),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let (state, reason) = match qbd_state(qb) {
        None => (None, json!("not_configured")),
        Some(Ok(state)) => (Some(state), Value::Null),
        Some(Err(e)) => {
            eprintln!("paseka-api: models: qbd's state: {}", e.text());
            (None, json!("unavailable"))
        }
    };
    let mut out = Vec::new();
    if let Some(state) = state {
        for login in &state.logins {
            let windows: Vec<Value> = login
                .windows
                .iter()
                .map(|w| {
                    let mut entry = Map::new();
                    entry.insert("name".into(), json!(w.name));
                    entry.insert("used".into(), json!(share(w.used)));
                    entry.insert("known".into(), json!(w.observed_at > 0));
                    entry.insert("stale".into(), json!(w.stale));
                    if let Some(at) = w.resets_at {
                        entry.insert("resets_local".into(), json!(local(at)));
                    }
                    Value::Object(entry)
                })
                .collect();
            let subscription = login
                .windows
                .iter()
                .any(|w| w.name != "spend" && !keys.contains(&login.login));
            out.push(json!({
                "name": login.login,
                "vendor": login.vendor,
                "kind": if subscription { "subscription" } else { "key" },
                "state": login.status.as_str(),
                "until_local": login.dead_until.map(local),
                "windows": windows,
                "cap": spent.get(&login.login),
            }));
        }
    } else {
        let mut names: BTreeSet<String> = keys.clone();
        for route in config.iter().flat_map(|c| &c.routes) {
            names.extend(route.logins.iter().flatten().cloned());
        }
        for name in names {
            out.push(json!({
                "name": name,
                "kind": if keys.contains(&name) { "key" } else { "subscription" },
                "state": Value::Null,
                "windows": [],
                "cap": spent.get(&name),
            }));
        }
    }
    (out, reason)
}

/// A share of 0 to 1 rounded to hundredths.
fn share(used: f64) -> f64 {
    (used.clamp(0.0, 9.99) * 100.0).round() / 100.0
}

/// `PUT /api/models/routes/<alias>`: the route's new model and effort (a pin) or step (a ladder
/// route), checked against the config read now, written by qb with that read's `If-Match`.
/// `body` is `{"sha256": <the page's>, "model": ..., "effort": ... | null}` or
/// `{"sha256": ..., "step": <n>}`.
///
/// # Errors
/// `read_only` (403) with `api.models_edit = false`, `changed` (409) when the config changed
/// since the page read it, `not_found` (404), `invalid` (400), `refused` (400) qb refused the
/// candidate, `other_account` (403), `unavailable` (503).
pub fn switch(qb: &Qb, alias: &str, body: &Value) -> Result<Value, Refused> {
    if !qb.edit {
        return Err(Refused::new(
            403,
            "read_only",
            "switching models is turned off on this server (api.models_edit = false)",
        ));
    }
    let config = config_routes(qb).map_err(|e| match e {
        Failed::Status(403, _) => Refused::new(
            403,
            "other_account",
            "the model gateway runs as another account and does not let this one edit it",
        ),
        e => {
            eprintln!("paseka-api: models: the gateway's config: {}", e.text());
            Refused::new(
                503,
                "unavailable",
                "the model gateway's config cannot be read now",
            )
        }
    })?;
    if body.get("sha256").and_then(Value::as_str) != Some(config.sha256.as_str()) {
        return Err(Refused::new(
            409,
            "changed",
            "the gateway's config changed since the page was read; reload the page",
        ));
    }
    let mut routes = config.routes.clone();
    let Some(route) = routes.iter_mut().find(|r| r.alias == alias) else {
        return Err(Refused::new(404, "not_found", "no such route"));
    };
    edit(qb, &config, route, body)?;
    put(qb, &config, routes, alias)
}

/// `route` with the step, or the model and effort, of `body`, checked against `config`.
fn edit(
    qb: &Qb,
    config: &ConfigRoutes,
    route: &mut ConfigRoute,
    body: &Value,
) -> Result<(), Refused> {
    match kind(route) {
        "chain" => Err(Refused::new(
            400,
            "invalid",
            "a chain route is changed in the gateway's config, not here",
        )),
        "ladder" => {
            let step = body
                .get("step")
                .and_then(Value::as_u64)
                .ok_or_else(|| Refused::new(400, "invalid", "the body must name the step"))?;
            let steps = ladders(qb, config).steps(&route.role);
            if steps.is_empty() {
                return Err(Refused::new(
                    503,
                    "unavailable",
                    "the role's ladder cannot be read now",
                ));
            }
            if !steps.contains(&step) {
                return Err(Refused::new(
                    400,
                    "invalid",
                    "the role's ladder has no such step",
                ));
            }
            route.difficulty = Some(i64::try_from(step).unwrap_or(i64::MAX));
            Ok(())
        }
        _ => {
            let model = body
                .get("model")
                .and_then(Value::as_str)
                .ok_or_else(|| Refused::new(400, "invalid", "the body must name the model"))?;
            let vendor = route.vendor.clone().unwrap_or_default();
            if !choices(config, &ladders(qb, config), &vendor)
                .iter()
                .any(|m| m == model)
            {
                return Err(Refused::new(
                    400,
                    "invalid",
                    "the gateway names no such model for this route's vendor",
                ));
            }
            route.model = Some(model.to_owned());
            match body.get("effort") {
                None => Ok(()),
                Some(Value::Null) => {
                    route.effort = None;
                    Ok(())
                }
                Some(Value::String(effort)) if EFFORTS.contains(&effort.as_str()) => {
                    route.effort = Some(effort.clone());
                    Ok(())
                }
                Some(_) => Err(Refused::new(
                    400,
                    "invalid",
                    "the effort must be low, medium, high, max or null",
                )),
            }
        }
    }
}

/// qb's edit of its config: `routes` for the items of `config`, with its hash as `If-Match`.
fn put(
    qb: &Qb,
    config: &ConfigRoutes,
    routes: Vec<ConfigRoute>,
    alias: &str,
) -> Result<Value, Refused> {
    let put = ConfigRoutesPut {
        routes: Some(routes),
        spend_caps: None,
    };
    let bytes = serde_json::to_vec(&put)
        .map_err(|_| Refused::new(500, "internal", "the request cannot be written"))?;
    let if_match = format!("\"{}\"", config.sha256);
    let answer = call(
        &qb.gateway,
        "PUT",
        "/v1/model/config/routes",
        &[("If-Match", if_match.as_str())],
        Some(&bytes),
    )
    .map_err(|e| {
        eprintln!("paseka-api: models: the switch: {e}");
        Refused::new(503, "unavailable", "the model gateway does not answer now")
    })?;
    match answer.status {
        200 => {
            let written: ConfigRoutesWritten = serde_json::from_value(answer.body)
                .map_err(|_| Refused::new(502, "internal", "the gateway's answer is malformed"))?;
            eprintln!(
                "paseka-api: models: route {alias} switched, config sha256 {}",
                written.sha256
            );
            Ok(json!({"sha256": written.sha256, "written": written.backup.is_some()}))
        }
        412 | 428 => Err(Refused::new(
            409,
            "changed",
            "the gateway's config changed since the page was read; reload the page",
        )),
        400 => Err(Refused::new(400, "refused", answer.message())),
        403 => Err(Refused::new(
            403,
            "other_account",
            "the model gateway runs as another account and does not let this one edit it",
        )),
        status => {
            eprintln!(
                "paseka-api: models: the switch: {status}: {}",
                answer.message()
            );
            Err(Refused::new(
                502,
                "unavailable",
                "the model gateway could not save the change",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn answers_are_parsed() {
        let raw = b"HTTP/1.1 200 OK\r\nETag: \"ab12\"\r\nContent-Length: 11\r\n\r\n{\"a\": true}";
        let answer = parse(raw).unwrap();
        assert_eq!(answer.status, 200);
        assert_eq!(answer.etag.as_deref(), Some("ab12"));
        assert_eq!(answer.body, json!({"a": true}));
        let empty = parse(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        assert_eq!(empty.body, Value::Null);
        assert!(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").is_err());
        assert!(parse(b"nonsense").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}").is_err());
    }

    #[test]
    fn roles_are_encoded() {
        assert_eq!(encode("hive-heads_1.x~"), "hive-heads_1.x~");
        assert_eq!(encode("a b&c"), "a%20b%26c");
    }

    #[test]
    fn shares_are_rounded_and_clamped() {
        assert!((share(0.666) - 0.67).abs() < 1e-9);
        assert!(share(-1.0).abs() < 1e-9);
        assert!((share(0.78487) - 0.78).abs() < 1e-9);
    }
}
