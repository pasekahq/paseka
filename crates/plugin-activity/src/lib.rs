//! The program of the activity product plugin "Sport and movement" (ADR-0141, ADR-0147): one C12
//! `Request` in, one `Response` out; the store, its migrations, and the tools.

#![forbid(unsafe_code)]

pub mod amount;
pub mod entry;
pub mod kind;
pub mod report;
pub mod source;
pub mod store;
pub mod time;
pub mod tools;

use std::path::Path;

use paseka_contracts::generated::c12::{
    ContextLang, EventOut, Op, Refusal, RefusalCode, Request, Response, ResponseType,
};
use serde_json::{Map, Value, json};

use tools::{Ctx, Fail};

fn refused(fail: Fail) -> Response {
    Response {
        r#type: ResponseType::Response,
        ok: false,
        result: None,
        refusal: Some(Refusal {
            code: fail.code,
            message: fail.message,
        }),
        events: None,
    }
}

fn answered(result: Value, events: Vec<EventOut>) -> Response {
    Response {
        r#type: ResponseType::Response,
        ok: true,
        result: Some(result),
        refusal: None,
        events: (!events.is_empty()).then_some(events),
    }
}

/// The tool context of `request`.
///
/// # Errors
/// The request's `day_start` is not `HH:MM`, or its day is not `YYYY-MM-DD`.
pub fn context(request: &Request) -> Result<Ctx, Fail> {
    let c = &request.context;
    let day_start = time::parse_hhmm(&c.day_start)
        .ok_or_else(|| tools::invalid("context.day_start is not HH:MM"))?;
    if time::parse_date(&c.day).is_none() {
        return Err(tools::invalid("context.day is not YYYY-MM-DD"));
    }
    Ok(Ctx {
        now: i64::try_from(c.now).unwrap_or(i64::MAX),
        offset: c.utc_offset,
        day_start,
        day: c.day.clone(),
        ru: matches!(c.lang, ContextLang::Ru),
        words: locale(Path::new(&request.package)),
    })
}

/// The texts of the package's `locale.json` by key; none when it is missing or not an object.
fn locale(package: &Path) -> Map<String, Value> {
    std::fs::read(package.join("locale.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok())
        .unwrap_or_default()
}

/// The read tools of the plugins this one uses (ADR-0126 section 10), reached through the host
/// while a request is served: the program writes a C12 `Call` and reads its `CallResult`.
pub trait Relay {
    /// The answer of `tool` with `args`, or the host's refusal (`unavailable` when the plugin
    /// that serves it is off, not installed or of another version).
    ///
    /// # Errors
    /// The refusal of the call.
    fn call(&mut self, tool: &str, args: Map<String, Value>) -> Result<Value, Refusal>;
}

/// No relay: every call is `unavailable`, as for a request that may not call.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRelay;

impl Relay for NoRelay {
    fn call(&mut self, tool: &str, _args: Map<String, Value>) -> Result<Value, Refusal> {
        Err(Refusal {
            code: RefusalCode::Unavailable,
            message: format!("{tool}: this request may not call another plugin"),
        })
    }
}

/// The response to `request`, with no plugin to call.
pub fn handle(request: &Request) -> Response {
    handle_with(request, &mut NoRelay)
}

/// The response to `request`, calling the used plugins' read tools through `relay` when the
/// request may call.
pub fn handle_with(request: &Request, relay: &mut dyn Relay) -> Response {
    let mut none = NoRelay;
    let relay: &mut dyn Relay = if request.may_call { relay } else { &mut none };
    match run(request, relay) {
        Ok((result, events)) => answered(result, events),
        Err(fail) => refused(fail),
    }
}

fn run(request: &Request, relay: &mut dyn Relay) -> Result<(Value, Vec<EventOut>), Fail> {
    let ctx = context(request)?;
    let mut conn = store::open(Path::new(&request.store)).map_err(tools::internal)?;
    let package = Path::new(&request.package);
    match request.op {
        Op::Migrate => {
            let (before, after) = store::migrate(&mut conn, package).map_err(tools::internal)?;
            Ok((json!({"from": before, "to": after}), Vec::new()))
        }
        // The package ships no kind (ADR-0141 section 2): the owner creates his own.
        Op::Seed => Ok((json!({"kinds_added": 0}), Vec::new())),
        Op::Call => {
            let tool = request
                .tool
                .as_deref()
                .ok_or_else(|| tools::invalid("a call names its tool"))?;
            if store::version(&conn).map_err(tools::internal)? == 0 {
                return Err(Fail {
                    code: RefusalCode::Unavailable,
                    message: "the store is not migrated; enable the plugin again".to_owned(),
                });
            }
            let args = request.args.clone().unwrap_or_default();
            let done = if tool == source::SYNC_TOOL {
                source::sync(&mut conn, &ctx, request.event.as_ref(), &args, relay)?
            } else {
                tools::call(&mut conn, &ctx, tool, &args)?
            };
            Ok((done.result, done.events))
        }
    }
}
