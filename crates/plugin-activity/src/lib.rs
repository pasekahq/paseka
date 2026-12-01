//! The program of the activity product plugin «Спорт и движение» (ADR-0141, ADR-0147): one C12
//! `Request` in, one `Response` out; the store, its migrations, and the tools.

#![forbid(unsafe_code)]

pub mod amount;
pub mod entry;
pub mod kind;
pub mod report;
pub mod store;
pub mod time;
pub mod tools;

use std::path::Path;

use paseka_contracts::generated::c12::{
    ContextLang, EventOut, Op, Refusal, RefusalCode, Request, Response, ResponseType,
};
use serde_json::{Value, json};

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
    })
}

/// The response to `request`.
pub fn handle(request: &Request) -> Response {
    match run(request) {
        Ok((result, events)) => answered(result, events),
        Err(fail) => refused(fail),
    }
}

fn run(request: &Request) -> Result<(Value, Vec<EventOut>), Fail> {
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
            let done = tools::call(&mut conn, &ctx, tool, &args)?;
            Ok((done.result, done.events))
        }
    }
}
