//! The assistant's mail and calendar tools (ADR-0194): each call is one C11 `AssistantCall` line
//! to the connector runner's socket `<connectors.run_dir>/assistant.sock`, which makes it as
//! caller `assistant` through its broker. The runner holds the owner's Google grant and does the
//! work; mail to people, trash and deletion come back awaiting the owner's confirmation with a
//! one-time token, which only a later turn of the owner's own message may pass back. The engine
//! holds no secret, token or credential and builds no request to Google. An owner-designed
//! addition, not a port.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paseka_contracts::generated::c4g;
use paseka_contracts::generated::c11::{AssistantCall, AssistantReply};
use serde_json::{Map, Value};

use super::{Context, DuplicateTool, Interrupt, Output, Registry, untrusted};
use crate::journal::Turn;
use crate::line;
use crate::policy::Origin;

/// The file name of the assistant's socket in `connectors.run_dir`.
pub const ASSISTANT_SOCKET: &str = "assistant.sock";
/// How long one call may take, the runner's calls to Google included.
const DEADLINE: Duration = Duration::from_secs(90);
/// Most bytes of the runner's answer line.
const MAX_ANSWER: usize = 1024 * 1024;

/// The mail tools, then the calendar tools, as the model sees them: name, description and the
/// properties of the input; the gated ones also take `confirm`, and those that change something
/// name in `check` how to see whether they did.
const DEFINITIONS: &str = r#"[
{"name": "mail_search", "gmail": true, "description": "Search the owner's Gmail with Gmail's search syntax (for example `from:bank newer_than:30d`, `subject:invoice`, `is:unread`), newest first. Each message comes with its id, sender, recipients, subject, date, labels and snippet; read one whole with mail_read.",
 "properties": {"query": {"type": "string", "description": "Gmail search syntax."}, "limit": {"type": "integer", "description": "Most messages, 1 to 20; default 10."}}, "required": ["query"]},
{"name": "mail_read", "gmail": true, "description": "Read one message of the owner's Gmail by its id from mail_search: its headers, its plain text and the names of its attachments.",
 "properties": {"id": {"type": "string", "description": "The message id from mail_search."}}, "required": ["id"]},
{"name": "mail_draft", "gmail": true, "check": "mail_search with `in:drafts`", "description": "Create a draft in the owner's Gmail; nothing is sent, the owner finds it among their drafts. Use it when the owner asks for a draft or to prepare a letter.",
 "letter": true, "required": ["to", "subject", "text"]},
{"name": "mail_label", "gmail": true, "check": "mail_search with `label:<name>`", "description": "Add or remove labels of one message of the owner's Gmail, by label name; a label that does not exist yet is created. Removing INBOX archives the message, removing UNREAD marks it read. To trash a message use mail_trash.",
 "properties": {"id": {"type": "string", "description": "The message id from mail_search."}, "add": {"type": "array", "items": {"type": "string"}, "description": "Label names to add."}, "remove": {"type": "array", "items": {"type": "string"}, "description": "Label names to remove."}}, "required": ["id"]},
{"name": "mail_send", "gmail": true, "gated": true, "check": "mail_search with `in:sent`", "description": "Send an email from the owner's Gmail to people. It goes out only with the owner's confirmation: the first call sends nothing and answers awaiting_confirmation with a token; show the owner the recipients, the subject and the whole text and ask. Only after the owner confirms in their next message, call again with the same arguments and confirm set to the token.",
 "letter": true, "required": ["to", "subject", "text"]},
{"name": "mail_trash", "gmail": true, "gated": true, "check": "mail_search with `in:trash`", "description": "Move one message of the owner's Gmail to the trash, by its id. Only with the owner's confirmation: the first call answers awaiting_confirmation with a token; tell the owner which message it is and ask, then call again with the token after the owner confirms in their next message.",
 "properties": {"id": {"type": "string", "description": "The message id from mail_search."}}, "required": ["id"]},
{"name": "calendar_events", "gmail": false, "description": "List the events of the owner's primary Google Calendar between two times (RFC 3339 with the owner's offset, or YYYY-MM-DD, a whole day in the owner's time zone), by default the next 7 days, optionally matching a text.",
 "properties": {"from": {"type": "string", "description": "Start, default now; a date from its first moment."}, "to": {"type": "string", "description": "End, default 7 days after from; a date to its last moment."}, "query": {"type": "string", "description": "Text the events match."}, "limit": {"type": "integer", "description": "Most events, 1 to 100; default 25."}}, "required": []},
{"name": "calendar_add", "gmail": false, "check": "calendar_events over the event's dates", "description": "Add an event to the owner's primary Google Calendar that only the owner sees: no guests are invited and nobody is notified. Times are RFC 3339 with the owner's offset, or YYYY-MM-DD for an all-day event (end is the day after the last day).",
 "properties": {"summary": {"type": "string", "description": "The title."}, "start": {"type": "string", "description": "RFC 3339 time or YYYY-MM-DD."}, "end": {"type": "string", "description": "RFC 3339 time or YYYY-MM-DD."}, "location": {"type": "string", "description": "Where, optional."}, "description": {"type": "string", "description": "Notes, optional."}}, "required": ["summary", "start", "end"]},
{"name": "calendar_delete", "gmail": false, "gated": true, "check": "calendar_events over the event's dates", "description": "Delete one event of the owner's primary Google Calendar, by its id from calendar_events. Only with the owner's confirmation: the first call answers awaiting_confirmation with a token; tell the owner which event it is and ask, then call again with the token after the owner confirms in their next message.",
 "properties": {"id": {"type": "string", "description": "The event id from calendar_events."}}, "required": ["id"]}
]"#;

/// The input of a letter tool.
const LETTER: &str = r#"{"to": {"type": "array", "items": {"type": "string"}, "description": "The recipients: `name@domain` or `Name <name@domain>` each."}, "cc": {"type": "array", "items": {"type": "string"}, "description": "Copies, optional: `name@domain` or `Name <name@domain>` each."}, "subject": {"type": "string", "description": "The subject, one line."}, "text": {"type": "string", "description": "The whole plain text of the letter."}}"#;

/// The `confirm` input of a gated tool.
const CONFIRM: &str = r#"{"type": "string", "description": "Only after the owner confirmed in their own message: the token of this tool's earlier `awaiting_confirmation` answer for the same arguments. Never set it on your own."}"#;

/// The mail and calendar tools the runner's assistant socket serves, as the settings set them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `<connectors.run_dir>/assistant.sock`.
    pub socket: PathBuf,
    /// `connectors.enabled` lists `gmail`.
    pub gmail: bool,
    /// `connectors.enabled` lists `calendar`.
    pub calendar: bool,
}

/// Why the runner gave no `AssistantReply`.
#[derive(Debug)]
pub(crate) enum Unanswered {
    /// Nothing listens on its socket.
    NotRunning(io::Error),
    /// The call was not sent: its socket cannot be reached.
    Unsent(io::Error),
    /// Its socket failed after the connection.
    Broken(io::Error),
    /// It did not answer in time.
    Late,
    /// The call was stopped before its answer.
    Stopped,
    /// Its answer is no `AssistantReply` line; the text can quote it.
    OutOfContract(String),
}

impl fmt::Display for Unanswered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning(e) => write!(
                f,
                "the connectors runner (paseka-connectors serve) is not running, so the owner's \
                 mail and calendar cannot be reached now: {e}"
            ),
            Self::Unsent(e) | Self::Broken(e) => write!(f, "the connectors runner's socket: {e}"),
            Self::Late => f.write_str("the connectors runner did not answer in time"),
            Self::Stopped => {
                f.write_str("the call was stopped before the connectors runner answered")
            }
            Self::OutOfContract(what) => write!(f, "the connectors runner's answer: {what}"),
        }
    }
}

/// The runner's answer to `call` on its assistant socket `socket`, within `budget` and until
/// `interrupt` fires.
pub(crate) fn exchange(
    socket: &Path,
    call: &AssistantCall,
    budget: Duration,
    interrupt: Option<&Interrupt>,
) -> Result<AssistantReply, Unanswered> {
    let line = serde_json::to_vec(call).map_err(|e| Unanswered::Unsent(e.into()))?;
    let answer =
        line::exchange(socket, line, budget, MAX_ANSWER, interrupt).map_err(|e| match e {
            line::Error::Connect(e) => match e.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                    Unanswered::NotRunning(e)
                }
                _ => Unanswered::Unsent(e),
            },
            line::Error::Io(e) => Unanswered::Broken(e),
            line::Error::Timeout => Unanswered::Late,
            line::Error::Interrupted => Unanswered::Stopped,
            line::Error::TooLong => Unanswered::OutOfContract("it is over 1 MiB".to_owned()),
        })?;
    let answer = answer
        .strip_suffix(b"\n")
        .ok_or_else(|| Unanswered::OutOfContract("it is not a whole line".to_owned()))?;
    serde_json::from_slice(answer).map_err(|e| Unanswered::OutOfContract(e.to_string()))
}

/// The assistant's socket for the calls of one turn.
#[derive(Debug, Clone)]
pub struct Broker {
    socket: PathBuf,
    /// `<session>:<turn number>`, C11 `AssistantCall.turn`.
    turn: String,
    origin: Origin,
}

impl Broker {
    /// The socket `socket` for the calls of `turn` of `origin`.
    pub fn new(socket: PathBuf, turn: Turn, origin: Origin) -> Self {
        Self {
            socket,
            turn: format!("{}:{}", turn.session, turn.number),
            origin,
        }
    }
}

/// Registers the mail tools with `settings.gmail` and the calendar tools with
/// `settings.calendar`, all calling through `broker`.
///
/// # Errors
/// A tool registered twice.
pub fn register(
    tools: &mut Registry,
    settings: &Settings,
    broker: &Broker,
) -> Result<(), DuplicateTool> {
    let definitions: Vec<Value> =
        serde_json::from_slice(DEFINITIONS.as_bytes()).unwrap_or_default();
    for definition in definitions {
        let gmail = definition["gmail"] == Value::Bool(true);
        if (gmail && settings.gmail) || (!gmail && settings.calendar) {
            tools.register(Box::new(ConnectorTool {
                definition,
                broker: broker.clone(),
            }))?;
        }
    }
    Ok(())
}

/// One mail or calendar tool over the assistant's socket.
struct ConnectorTool {
    /// Its entry of [`DEFINITIONS`].
    definition: Value,
    broker: Broker,
}

impl ConnectorTool {
    fn name(&self) -> &str {
        self.definition["name"].as_str().unwrap_or_default()
    }

    #[cold]
    fn call(&self, input: &Map<String, Value>, interrupt: &Interrupt) -> Result<Output, String> {
        let unknown = super::Tool::outcome_unknown(self, input);
        let mut args = input.clone();
        let confirm = match args.remove("confirm") {
            None | Some(Value::Null) => None,
            Some(Value::String(token)) if self.definition["gated"] == Value::Bool(true) => {
                Some(token)
            }
            Some(_) => {
                return Err("confirm must be the token of an awaiting_confirmation answer".into());
            }
        };
        if let Some(token) = &confirm {
            if self.broker.origin != Origin::TopLevelOwner {
                return Err(
                    "confirm is taken only on the owner's own message on the main \
                            channel; nothing was sent"
                        .to_owned(),
                );
            }
            if token.len() != 32
                || !token
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                return Err(
                    "confirm must be the token of this tool's awaiting_confirmation answer".into(),
                );
            }
        }
        let call = AssistantCall {
            tool: self.name().to_owned(),
            args,
            turn: self.broker.turn.clone(),
            confirm,
        };
        let lost = |why: String| match unknown {
            Some(unknown) => format!("{why}. {unknown}"),
            None => why,
        };
        let reply = match exchange(&self.broker.socket, &call, DEADLINE, Some(interrupt)) {
            Ok(reply) => reply,
            Err(why @ (Unanswered::NotRunning(_) | Unanswered::Unsent(_))) => {
                return Err(why.to_string());
            }
            Err(why) => return Err(lost(why.to_string())),
        };
        match (reply.result, reply.error) {
            (_, Some(error)) => Err(error),
            (Some(result), None) => {
                let output = Output::ok(Value::Object(result).to_string());
                Ok(if reply.untrusted == Some(true) {
                    untrusted(self.name(), output)
                } else {
                    output
                })
            }
            (None, None) => Err(lost(
                "the connectors runner answered neither a result nor an error".to_owned(),
            )),
        }
    }
}

impl super::Tool for ConnectorTool {
    fn definition(&self) -> c4g::Tool {
        let mut properties = match &self.definition["properties"] {
            Value::Object(p) => p.clone(),
            _ => serde_json::from_slice(LETTER.as_bytes()).unwrap_or_default(),
        };
        if self.definition["gated"] == Value::Bool(true) {
            properties.insert(
                "confirm".to_owned(),
                serde_json::from_slice(CONFIRM.as_bytes()).unwrap_or_default(),
            );
        }
        let mut schema = Map::new();
        schema.insert("type".into(), "object".into());
        schema.insert("properties".into(), Value::Object(properties));
        schema.insert("required".into(), self.definition["required"].clone());
        c4g::Tool {
            name: self.name().into(),
            description: self.definition["description"]
                .as_str()
                .unwrap_or_default()
                .into(),
            input_schema: schema,
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, ctx: Context<'_>) -> Output {
        self.call(input, ctx.interrupt)
            .unwrap_or_else(Output::error)
    }

    /// A gated call without its token only asks for one, so it leaves nothing to check.
    fn outcome_unknown(&self, input: &Map<String, Value>) -> Option<String> {
        let check = self.definition["check"].as_str()?;
        let asks = self.definition["gated"] == Value::Bool(true)
            && input.get("confirm").is_none_or(Value::is_null);
        (!asks).then(|| {
            format!(
                "The outcome is unknown: the connectors runner may have carried the call out or \
                 may still do so for a minute. Do not repeat it: check with {check}, where \
                 seeing no change yet proves nothing, and tell the owner that it may have gone \
                 through."
            )
        })
    }
}
