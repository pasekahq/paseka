//! The people of the garden (ADR-0130 section 4): the C7 request of each `/api/people` route, and
//! the garden's answer to it, checked against C7.

use std::path::Path;
use std::time::Duration;

use paseka_contracts::generated::c7::{
    Error as WireError, FactsPart, PeopleRequest, PeopleResponse, PersonFactsRequest,
    PersonFactsResponse, PersonImportantRequest, PersonImportantResponse, PersonRequest,
    PersonResponse,
};
use serde_json::Value;

use crate::host::Refusal;
use crate::http::{self, Request};
use crate::unix_http;

/// The times of the garden's answers that the People pages show.
pub const TIMES: [&str; 7] = [
    "written_at",
    "valid_from",
    "valid_to",
    "expires_at",
    "stated_at",
    "last_fact_at",
    "queued_at",
];

/// One C7 request about people.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// `people`: a page of the list.
    List(PeopleRequest),
    /// `person`: one card, the owner's included.
    Card(PersonRequest),
    /// `person_facts`: a page of one part of a person's facts.
    Facts(PersonFactsRequest),
    /// `person_important`: the owner's mark set or cleared.
    Important(PersonImportantRequest),
}

/// What a request to the path `parts` after `/api/` asks the garden.
///
/// # Errors
/// `not_found` for another endpoint and for an id that is empty or does not decode, `invalid` for
/// a query or a body the route does not take.
pub fn asked(request: &Request, parts: &[&str]) -> Result<Ask, Refusal> {
    Ok(match (request.method.as_str(), parts) {
        ("GET", ["people"]) => Ask::List(PeopleRequest {
            q: text(request, "q")?,
            limit: number(request, "limit")?,
            offset: number(request, "offset")?,
        }),
        ("GET", ["people", id]) => Ask::Card(PersonRequest {
            entity: entity(id)?,
        }),
        ("GET", ["people", id, "facts"]) => Ask::Facts(PersonFactsRequest {
            entity: entity(id)?,
            part: part(request)?,
            limit: number(request, "limit")?,
            offset: number(request, "offset")?,
        }),
        ("POST", ["people", id, "important"]) => Ask::Important(PersonImportantRequest {
            entity: entity(id)?,
            important: mark(&request.body)?,
        }),
        _ => return Err(Refusal::new("not_found", "no such endpoint")),
    })
}

/// The answer of the garden at `socket` to `ask`, unchanged.
///
/// # Errors
/// The garden's refusal with its C7 code, `unavailable` when it does not answer, `internal` for
/// an answer that is not C7.
pub fn answer(socket: &Path, ask: &Ask) -> Result<Value, Refusal> {
    let (method, input) = match ask {
        Ask::List(input) => ("people", serde_json::to_value(input)),
        Ask::Card(input) => ("person", serde_json::to_value(input)),
        Ask::Facts(input) => ("person_facts", serde_json::to_value(input)),
        Ask::Important(input) => ("person_important", serde_json::to_value(input)),
    };
    let input = input.map_err(|e| Refusal::new("internal", format!("the request: {e}")))?;
    let body = call(socket, method, &input, unix_http::DEADLINE)?;
    // The typed value would write whole numbers of C7's `number` fields as decimals, so it only
    // checks and the body itself goes on.
    let typed = body.clone();
    let checked = match ask {
        Ask::List(_) => serde_json::from_value::<PeopleResponse>(typed).is_ok(),
        Ask::Card(_) => serde_json::from_value::<PersonResponse>(typed).is_ok(),
        Ask::Facts(_) => serde_json::from_value::<PersonFactsResponse>(typed).is_ok(),
        Ask::Important(_) => serde_json::from_value::<PersonImportantResponse>(typed).is_ok(),
    };
    checked.then_some(body).ok_or_else(not_c7)
}

/// The body of the garden's `200` answer to C7 `method` with `input`, whole within `wait`; the
/// caller checks its type.
///
/// # Errors
/// As [`answer`].
pub fn call(socket: &Path, method: &str, input: &Value, wait: Duration) -> Result<Value, Refusal> {
    let raw = unix_http::post(socket, "garden", method, input, wait)?;
    let (status, body) = unix_http::parse(&raw).ok_or_else(not_c7)?;
    if status == 200 {
        return Ok(body);
    }
    let error: WireError = serde_json::from_value(body).map_err(|_| not_c7())?;
    Err(Refusal::new(error.code.as_str(), error.message))
}

/// The refusal of an answer of the garden outside its contract.
pub fn not_c7() -> Refusal {
    Refusal::new("internal", "the garden's answer is not C7")
}

/// The refusal without `garden.socket`.
pub fn not_configured() -> Refusal {
    Refusal::new(
        "not_configured",
        "the garden is not configured: set garden.socket",
    )
}

/// The entity's id a path segment names.
///
/// # Errors
/// `not_found` for one that is empty or does not decode.
pub fn entity(segment: &str) -> Result<String, Refusal> {
    http::percent_decoded(segment)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Refusal::new("not_found", "no such person"))
}

/// The text of the query parameter `name`, if given.
fn text(request: &Request, name: &str) -> Result<Option<String>, Refusal> {
    if request.param(name).is_none() {
        return Ok(None);
    }
    request
        .param_decoded(name)
        .map(Some)
        .ok_or_else(|| Refusal::new("invalid", format!("`{name}` must be percent-encoded UTF-8")))
}

/// The whole number of the query parameter `name`, if given; its bounds are the garden's.
fn number(request: &Request, name: &str) -> Result<Option<u64>, Refusal> {
    let Some(given) = request.param(name) else {
        return Ok(None);
    };
    given
        .parse::<u64>()
        .ok()
        .filter(|_| given.bytes().all(|b| b.is_ascii_digit()))
        .map(Some)
        .ok_or_else(|| Refusal::new("invalid", format!("`{name}` must be a whole number")))
}

/// The part of the facts the query names.
fn part(request: &Request) -> Result<FactsPart, Refusal> {
    [FactsPart::Current, FactsPart::Past, FactsPart::Upcoming]
        .into_iter()
        .find(|part| request.param("part") == Some(part.as_str()))
        .ok_or_else(|| {
            Refusal::new(
                "invalid",
                "the query must name `part`: `current`, `past` or `upcoming`",
            )
        })
}

/// The mark of a body that is exactly `{"important": true|false}`.
fn mark(body: &[u8]) -> Result<bool, Refusal> {
    let body: Option<Value> = serde_json::from_slice(body).ok();
    body.as_ref()
        .and_then(Value::as_object)
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get("important"))
        .and_then(Value::as_bool)
        .ok_or_else(|| Refusal::new("invalid", "the body must be {\"important\": true|false}"))
}
