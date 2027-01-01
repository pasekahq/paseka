//! The C1 events `sprint_question` and `sprint_state` of ummanu's board (ADR-0204 section 6): the
//! check of what a caller hands over, their ids and their publish to the owner inbox.

use std::path::Path;

use paseka_contracts::generated::c1::Kind;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::inbox::{lower_hex, publish_event};
use crate::plugins::host::important::clip;

/// The most characters of a title, a goal or a reason the event carries, the mark `…` of a cut
/// one among them.
const MAX_TEXT: usize = 4_000;
/// The most characters of a reference or a time. A longer one is refused, never cut: the owner's
/// answer has to name the card and the handover event exactly.
const MAX_REFERENCE: usize = 200;
/// The most characters of the line refusing an input, which may quote the input.
const MAX_REFUSAL: usize = 300;

/// An event of a sprint, checked, with its texts cut.
pub struct SprintEvent {
    kind: Kind,
    id: String,
    payload: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    kind: Kind,
    payload: Map<String, Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    Ummanu,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum CardKind {
    Decision,
    Operation,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Closed,
    Stopped,
    Stalled,
}

impl Status {
    /// The wire value.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Stopped => "stopped",
            Self::Stalled => "stalled",
        }
    }
}

/// The payload of `sprint_question`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Question {
    source: Source,
    card: String,
    card_kind: CardKind,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sprint: Option<String>,
    handover_event: String,
    reason: String,
}

/// The payload of `sprint_state`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    source: Source,
    sprint: String,
    status: Status,
    goal: String,
    met: u64,
    total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl SprintEvent {
    /// The event of `input`, one JSON object with the `kind` and the `payload` C1 describes.
    ///
    /// # Errors
    /// One line: why `input` is not such an event.
    pub fn read(input: &[u8]) -> Result<Self, String> {
        let input: Map<String, Value> = serde_json::from_slice(input).map_err(|e| refusal(&e))?;
        let Input { kind, payload } = fields(input)?;
        let (id, payload) = match kind {
            Kind::SprintQuestion => question(fields(payload)?)?,
            Kind::SprintState => state(fields(payload)?)?,
            other => return Err(format!("{} is not an event of a sprint", other.as_str())),
        };
        Ok(Self { kind, id, payload })
    }

    /// The event's id: the same fact has the same one.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Publishes the event to the inbox at `socket`, signed with the producer key of `root`.
    ///
    /// # Errors
    /// One line: the key cannot be read, or the inbox cannot be reached or refuses.
    pub fn publish(&self, root: &Path, socket: &Path) -> Result<(), String> {
        publish_event(root, socket, self.kind, &self.id, &self.payload)
    }
}

/// The id and the payload of `question`: one event per handover of a card.
fn question(mut question: Question) -> Result<(String, String), String> {
    reference("card", &question.card)?;
    reference("handover_event", &question.handover_event)?;
    if let Some(sprint) = &question.sprint {
        reference("sprint", sprint)?;
    }
    question.title = cut("title", &question.title)?;
    question.reason = cut("reason", &question.reason)?;
    let id = event_id(
        "sprint_question",
        &[&question.card, &question.handover_event],
    );
    Ok((id, json(&question)?))
}

/// The id and the payload of `state`: one event per sprint, status and the time it began.
fn state(mut state: State) -> Result<(String, String), String> {
    reference("sprint", &state.sprint)?;
    let status = state.status.as_str();
    let mut facts = vec![state.sprint.as_str(), status];
    match (state.status, &state.since) {
        (Status::Closed, None) => {}
        (Status::Closed, Some(_)) => return Err("a closed sprint has no since".to_owned()),
        (_, None) => return Err(format!("a {status} sprint needs since")),
        (_, Some(since)) => {
            reference("since", since)?;
            facts.push(since);
        }
    }
    let id = event_id("sprint_state", &facts);
    state.goal = cut("goal", &state.goal)?;
    if let Some(reason) = &state.reason {
        state.reason = Some(cut("reason", reason)?);
    }
    Ok((id, json(&state)?))
}

/// `core:<kind>:` and the SHA-256 of `facts` as a JSON array, so that no two lists share an id.
fn event_id(kind: &str, facts: &[&str]) -> String {
    let facts = Value::from(facts).to_string();
    format!(
        "core:{kind}:{}",
        lower_hex(&Sha256::digest(facts.as_bytes()))
    )
}

/// Refuses the reference or time `value` of field `name` when it is blank or too long.
fn reference(name: &str, value: &str) -> Result<(), String> {
    not_blank(name, value)?;
    if value.chars().count() > MAX_REFERENCE {
        return Err(format!("{name} is over {MAX_REFERENCE} characters"));
    }
    Ok(())
}

/// The text `value` of field `name` cut to [`MAX_TEXT`]; a blank one is refused.
fn cut(name: &str, value: &str) -> Result<String, String> {
    not_blank(name, value)?;
    Ok(clip(value, MAX_TEXT))
}

fn not_blank(name: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("{name} is blank"));
    }
    Ok(())
}

/// The fields of `object` as a `T`.
fn fields<T: serde::de::DeserializeOwned>(object: Map<String, Value>) -> Result<T, String> {
    serde_json::from_value(Value::Object(object)).map_err(|e| refusal(&e))
}

fn json(payload: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(payload).map_err(|e| refusal(&e))
}

/// `error` on one line: it may quote a name or a value of the input.
fn refusal(error: &serde_json::Error) -> String {
    let line = error.to_string().replace(char::is_control, " ");
    clip(&line, MAX_REFUSAL)
}
