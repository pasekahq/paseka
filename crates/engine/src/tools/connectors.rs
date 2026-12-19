//! The assistant's mail and calendar tools (ADR-0194): each call goes as C11 `BrokerCall` lines to
//! the connector runner's assistant socket `<connectors.run_dir>/assistant.sock`, whose broker
//! holds the owner's Google grant and answers as caller `assistant`: reads and the owner's own
//! writes go through, mail to people, trash and deletion come back `gated` with a one-time token
//! that only a later turn of the owner's own message may pass back. The engine holds no secret,
//! token or credential. An owner-designed addition, not a port.

use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use paseka_contracts::generated::c4g;
use paseka_contracts::generated::c11::{BrokerCall, BrokerCallError, BrokerCallReply};
use serde_json::{Map, Value, json};

use super::{Args, Context, DuplicateTool, Output, Registry, object_schema, untrusted};
use crate::journal::Turn;
use crate::policy::Origin;
use crate::zone::{parse_utc, rfc3339};

/// The file name of the assistant's socket in `connectors.run_dir`.
pub const ASSISTANT_SOCKET: &str = "assistant.sock";
/// Name of the tool searching the owner's mail.
pub const MAIL_SEARCH: &str = "mail_search";
/// Name of the tool reading one message of the owner's mail.
pub const MAIL_READ: &str = "mail_read";
/// Name of the tool creating a draft in the owner's mail.
pub const MAIL_DRAFT: &str = "mail_draft";
/// Name of the tool changing the labels of a message.
pub const MAIL_LABEL: &str = "mail_label";
/// Name of the tool sending mail, through the owner's gate.
pub const MAIL_SEND: &str = "mail_send";
/// Name of the tool moving a message to the trash, through the owner's gate.
pub const MAIL_TRASH: &str = "mail_trash";
/// Name of the tool listing the events of the owner's calendar.
pub const CALENDAR_EVENTS: &str = "calendar_events";
/// Name of the tool adding an event only the owner sees to the owner's calendar.
pub const CALENDAR_ADD: &str = "calendar_add";
/// Name of the tool deleting an event of the owner's calendar, through the owner's gate.
pub const CALENDAR_DELETE: &str = "calendar_delete";

/// How long one tool call may take, all its broker calls together.
const DEADLINE: Duration = Duration::from_secs(60);
/// Bytes of the broker's answer line, newline included.
const MAX_ANSWER: u64 = 8 * 1024;
/// Most bytes of a response body the broker passes, C11 `BrokerCallReply.length`.
const MAX_BODY: u64 = 16 * 1024 * 1024;
/// Gmail's API host.
const GMAIL: &str = "gmail.googleapis.com";
/// Calendar's API host.
const CALENDAR: &str = "www.googleapis.com";
/// Gmail's messages of the owner.
const MESSAGES: &str = "/gmail/v1/users/me/messages";
/// Gmail's drafts of the owner.
const DRAFTS: &str = "/gmail/v1/users/me/drafts";
/// Gmail's labels of the owner.
const LABELS: &str = "/gmail/v1/users/me/labels";
/// The events of the owner's primary calendar.
const EVENTS: &str = "/calendar/v3/calendars/primary/events";
/// Most messages of one search.
const MAX_SEARCH: i64 = 20;
/// Messages of a search without `limit`.
const DEFAULT_SEARCH: i64 = 10;
/// Most events of one listing.
const MAX_EVENTS: i64 = 100;
/// Events of a listing without `limit`.
const DEFAULT_EVENTS: i64 = 25;
/// Most characters of a message's text in `mail_read`.
const MAX_TEXT_CHARS: usize = 30_000;
/// Most characters of an event's description in `calendar_events`.
const MAX_DESCRIPTION_CHARS: usize = 2_000;
/// Most characters of Google's own error message kept in an error.
const MAX_GOOGLE_MESSAGE_CHARS: usize = 300;
/// Bytes of UTF-8 in one RFC 2047 encoded word, so that it stays within 75 characters.
const ENCODED_WORD_BYTES: usize = 45;

/// What the gated tools tell the model about the token.
const GATE_NOTE: &str = "Nothing was sent or changed: this needs the owner's confirmation. \
    Show the owner exactly what would happen (the preview below: for mail the recipients, the \
    subject and the whole text) and ask whether to go ahead. Only after the owner's next message \
    confirms it, call this tool again with the same arguments and `confirm` set to this token. \
    The token works once, for exactly these arguments, within 15 minutes, and only on the \
    owner's own message; never say it was done before the tool answers that it was.";

/// The confirm field of a gated tool's schema.
const CONFIRM_DESCRIPTION: &str = "Only after the owner confirmed in their own message: the \
    token of this tool's earlier `awaiting_confirmation` answer for the same arguments. Never \
    set it on your own.";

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

/// The assistant's socket for the calls of one turn.
#[derive(Debug, Clone)]
pub struct Broker {
    socket: PathBuf,
    /// `<session>:<turn number>`, C11 `BrokerCall.turn`.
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

    /// One connection for the calls of one tool call: the runner's holder of the grant lives
    /// as long as it.
    fn open(&self) -> Result<Session, String> {
        let stream = UnixStream::connect(&self.socket).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => format!(
                "the connectors runner (paseka-connectors serve) is not running, so the owner's \
                 mail and calendar cannot be reached now: {e}"
            ),
            _ => format!("the connectors runner's socket: {e}"),
        })?;
        let writer = stream
            .try_clone()
            .map_err(|e| format!("the connectors runner's socket: {e}"))?;
        Ok(Session {
            reader: BufReader::new(stream),
            writer,
            deadline: Instant::now() + DEADLINE,
            turn: self.turn.clone(),
        })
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
    let mut kinds = Vec::new();
    if settings.gmail {
        kinds.extend([
            Kind::MailSearch,
            Kind::MailRead,
            Kind::MailDraft,
            Kind::MailLabel,
            Kind::MailSend,
            Kind::MailTrash,
        ]);
    }
    if settings.calendar {
        kinds.extend([
            Kind::CalendarEvents,
            Kind::CalendarAdd,
            Kind::CalendarDelete,
        ]);
    }
    for kind in kinds {
        tools.register(Box::new(ConnectorTool {
            kind,
            broker: broker.clone(),
        }))?;
    }
    Ok(())
}

/// What one broker call answered.
enum Answer {
    /// A response of Google, any status.
    Response { status: u64, body: Vec<u8> },
    /// The owner's confirmation is needed; the token that passes this call once.
    Gated {
        token: Option<String>,
        message: String,
    },
}

/// One connection to the assistant's socket.
struct Session {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    deadline: Instant,
    turn: String,
}

impl Session {
    /// The time left of the tool call.
    fn left(&self) -> Result<Duration, String> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "the connectors runner did not answer in time".to_owned())
    }

    /// `method` `path` on `host` with `body` and `confirm`, and its answer; a refusal other than
    /// `gated` is an error the model reads.
    fn call(
        &mut self,
        (method, host, path): (&str, &str, &str),
        body: Option<Map<String, Value>>,
        confirm: Option<&str>,
    ) -> Result<Answer, String> {
        let call = BrokerCall {
            method: method.to_owned(),
            host: host.to_owned(),
            path: path.to_owned(),
            body,
            turn: Some(self.turn.clone()),
            confirm: confirm.map(str::to_owned),
        };
        let failed = |e: io::Error| format!("the connectors runner's socket: {e}");
        let mut line = serde_json::to_vec(&call).map_err(|e| e.to_string())?;
        line.push(b'\n');
        self.writer
            .set_write_timeout(Some(self.left()?))
            .map_err(failed)?;
        self.writer.write_all(&line).map_err(failed)?;
        self.writer.flush().map_err(failed)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.left()?))
            .map_err(failed)?;
        let mut answer = Vec::new();
        (&mut self.reader)
            .take(MAX_ANSWER)
            .read_until(b'\n', &mut answer)
            .map_err(failed)?;
        let answer = answer
            .strip_suffix(b"\n")
            .ok_or("the connectors runner closed the call without an answer")?;
        let reply: BrokerCallReply = serde_json::from_slice(answer)
            .map_err(|e| format!("the connectors runner answered out of contract: {e}"))?;
        match (reply.status, reply.length, reply.error) {
            (Some(status), Some(length), None) if length <= MAX_BODY => {
                let mut body = Vec::new();
                self.reader
                    .get_ref()
                    .set_read_timeout(Some(self.left()?))
                    .map_err(failed)?;
                (&mut self.reader)
                    .take(length)
                    .read_to_end(&mut body)
                    .map_err(failed)?;
                if u64::try_from(body.len()).is_ok_and(|n| n == length) {
                    Ok(Answer::Response { status, body })
                } else {
                    Err("the connectors runner's answer ended early".to_owned())
                }
            }
            (None, None, Some(BrokerCallError::Gated)) => Ok(Answer::Gated {
                token: reply.confirm,
                message: reply.message.unwrap_or_default(),
            }),
            (None, None, Some(error)) => Err(refusal(error, &reply)),
            _ => Err("the connectors runner answered out of contract".to_owned()),
        }
    }

    /// The JSON of a 2xx response to the call, which is not gated; else an error naming the
    /// call.
    fn json(
        &mut self,
        call: (&str, &str, &str),
        body: Option<Map<String, Value>>,
    ) -> Result<Value, String> {
        match self.call(call, body, None)? {
            Answer::Gated { message, .. } => Err(format!(
                "the call needs the owner's confirmation, which this tool cannot take: {message}"
            )),
            Answer::Response { status, body } => success(call, status, &body),
        }
    }
}

/// The JSON body of a 2xx `status` of `call`, `null` for an empty one; an error naming the call,
/// the status and Google's status word and message otherwise.
fn success(
    (method, host, path): (&str, &str, &str),
    status: u64,
    body: &[u8],
) -> Result<Value, String> {
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    if (200..300).contains(&status) {
        return match parsed {
            Some(value) => Ok(value),
            None if body.iter().all(u8::is_ascii_whitespace) => Ok(Value::Null),
            None => Err(format!(
                "{method} {host}{} answered a body that is not JSON",
                route(path)
            )),
        };
    }
    let error = parsed.as_ref().and_then(|v| v.get("error"));
    let word = error
        .and_then(|e| e.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map_or_else(String::new, |m| cut(m, MAX_GOOGLE_MESSAGE_CHARS));
    let hint = match status {
        401 | 403 => {
            "; the owner's Google grant may lack this service: the owner grants it on the dashboard (Settings, Connectors)"
        }
        404 => "; no such item: check its id",
        429 => "; Google limits the calls now: try again later",
        _ => "",
    };
    Err(format!(
        "{method} {host}{} answered HTTP {status} {word}: {message}{hint}",
        route(path)
    ))
}

/// The error the model reads for a broker refusal other than `gated`.
fn refusal(error: BrokerCallError, reply: &BrokerCallReply) -> String {
    let message = reply.message.clone().unwrap_or_default();
    match error {
        BrokerCallError::Refused => format!("the broker refused the call: {message}"),
        BrokerCallError::NotDeclared => {
            format!("no operation the broker knows matches the call: {message}")
        }
        BrokerCallError::KeyUnreadable | BrokerCallError::AuthFailed => format!(
            "the owner's Google grant cannot be used: {message}; the owner grants Google on the \
             dashboard (Settings, Connectors)"
        ),
        BrokerCallError::SourceUnavailable => format!("Google could not be reached: {message}"),
        BrokerCallError::TooLarge => format!("Google's answer is over 16 MiB: {message}"),
        BrokerCallError::Gated | BrokerCallError::Internal => {
            format!("the connectors runner failed: {message}")
        }
    }
}

/// `path` without its query.
fn route(path: &str) -> &str {
    path.split_once('?').map_or(path, |(route, _)| route)
}

/// `text` cut to `max` characters followed by `…` when longer.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// `text` percent-encoded for a query value.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Standard base64 of `bytes` in the URL-safe alphabet without padding, Gmail's `raw`.
fn base64url(bytes: &[u8]) -> String {
    crate::images::base64(bytes)
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect()
}

/// The bytes of URL-safe base64 with or without padding, Gmail's `data`.
fn decode_base64url(text: &str) -> Option<Vec<u8>> {
    let mut standard: String = text
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    while !standard.len().is_multiple_of(4) {
        standard.push('=');
    }
    super::archive::decode(&standard)
}

/// Whether `id` is one path segment of the ids Google gives.
fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1024
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The field `name` of `args` as an id, or an error naming the field.
fn id<'a>(args: &Args<'a>, name: &str) -> Result<&'a str, String> {
    let id = args.str(name)?;
    if is_id(id) {
        Ok(id)
    } else {
        Err(format!(
            "{name} must be an id from an earlier answer: ASCII letters, digits, `-` and `_`"
        ))
    }
}

/// The strings of the array `name` of `args`; none when it is absent.
fn strings(args: &Args<'_>, name: &str) -> Result<Vec<String>, String> {
    match args.present(name) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{name} must be a list of strings"))
            })
            .collect(),
        Some(_) => Err(format!("{name} must be a list of strings")),
    }
}

/// `n` of `args` clamped to `1..=max`, `default` when absent.
fn limit(args: &Args<'_>, default: i64, max: i64) -> Result<usize, String> {
    let n = args.opt_i64("limit")?.unwrap_or(default).clamp(1, max);
    usize::try_from(n).map_err(|e| e.to_string())
}

/// `text` as a header value: as it is when ASCII, else RFC 2047 encoded words of at most
/// [`ENCODED_WORD_BYTES`] bytes each, folded.
fn header_text(text: &str) -> String {
    if text.is_ascii() {
        return text.to_owned();
    }
    let mut words = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for (at, c) in text.char_indices() {
        let next = at + c.len_utf8();
        if next - start > ENCODED_WORD_BYTES && end > start {
            words.push(&text[start..end]);
            start = end;
        }
        end = next;
    }
    words.push(&text[start..end]);
    words
        .iter()
        .map(|word| format!("=?UTF-8?B?{}?=", crate::images::base64(word.as_bytes())))
        .collect::<Vec<_>>()
        .join("\r\n ")
}

/// One recipient as a header gives it: `addr@domain` or `Name <addr@domain>`, a name outside
/// ASCII encoded.
fn recipient(text: &str) -> Result<String, String> {
    let text = text.trim();
    let bad = || {
        format!(
            "recipient {text:?} is not an address: give `name@domain` or `Name <name@domain>`, \
             one per list item"
        )
    };
    if text.chars().any(|c| c.is_control() || c == ',' || c == ';') {
        return Err(bad());
    }
    let (name, address) = match text.strip_suffix('>').and_then(|t| t.rsplit_once('<')) {
        Some((name, address)) => (name.trim().trim_matches('"').trim(), address.trim()),
        None => ("", text),
    };
    let valid = address.is_ascii()
        && !address.contains(char::is_whitespace)
        && !address.contains(['<', '>', '"'])
        && address
            .split_once('@')
            .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'));
    if !valid {
        return Err(bad());
    }
    Ok(if name.is_empty() {
        address.to_owned()
    } else if name.is_ascii() {
        format!("\"{}\" <{address}>", name.replace(['"', '\\'], ""))
    } else {
        format!("{} <{address}>", header_text(name))
    })
}

/// A plain-text message to `to` and `cc` with `subject` and `text`, the same bytes for the same
/// arguments: no `Date` or `Message-ID`, which Gmail adds.
///
/// # Errors
/// No recipient, a recipient that is not an address, or a subject with a line break.
pub fn message(to: &[String], cc: &[String], subject: &str, text: &str) -> Result<Vec<u8>, String> {
    if to.is_empty() {
        return Err("to must list at least one recipient".to_owned());
    }
    if subject.contains(['\r', '\n']) {
        return Err("subject must be one line".to_owned());
    }
    let list = |names: &[String]| -> Result<String, String> {
        Ok(names
            .iter()
            .map(String::as_str)
            .map(recipient)
            .collect::<Result<Vec<_>, _>>()?
            .join(", "))
    };
    let mut out = format!("To: {}\r\n", list(to)?);
    if !cc.is_empty() {
        let _ = write!(out, "Cc: {}\r\n", list(cc)?);
    }
    let _ = write!(
        out,
        "Subject: {}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n",
        header_text(subject)
    );
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let encoded = crate::images::base64(text.as_bytes());
    for line in encoded.as_bytes().chunks(76) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push_str("\r\n");
    }
    Ok(out.into_bytes())
}

/// Which tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    MailSearch,
    MailRead,
    MailDraft,
    MailLabel,
    MailSend,
    MailTrash,
    CalendarEvents,
    CalendarAdd,
    CalendarDelete,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::MailSearch => MAIL_SEARCH,
            Self::MailRead => MAIL_READ,
            Self::MailDraft => MAIL_DRAFT,
            Self::MailLabel => MAIL_LABEL,
            Self::MailSend => MAIL_SEND,
            Self::MailTrash => MAIL_TRASH,
            Self::CalendarEvents => CALENDAR_EVENTS,
            Self::CalendarAdd => CALENDAR_ADD,
            Self::CalendarDelete => CALENDAR_DELETE,
        }
    }

    /// Whether the broker answers it `gated` until the owner confirms.
    fn gated(self) -> bool {
        matches!(
            self,
            Self::MailSend | Self::MailTrash | Self::CalendarDelete
        )
    }

    fn description(self) -> &'static str {
        match self {
            Self::MailSearch => {
                "Search the owner's Gmail with Gmail's search syntax (for example \
                 `from:bank newer_than:30d`, `subject:invoice`, `is:unread`), newest first. \
                 Each message comes with its id, sender, recipients, subject, date, labels and \
                 snippet; read one whole with mail_read."
            }
            Self::MailRead => {
                "Read one message of the owner's Gmail by its id from mail_search: its headers, \
                 its plain text and the names of its attachments."
            }
            Self::MailDraft => {
                "Create a draft in the owner's Gmail; nothing is sent, the owner finds it among \
                 their drafts. Use it when the owner asks for a draft or to prepare a letter."
            }
            Self::MailLabel => {
                "Add or remove labels of one message of the owner's Gmail, by label name; a \
                 label that does not exist yet is created. Removing INBOX archives the message, \
                 removing UNREAD marks it read. To trash a message use mail_trash."
            }
            Self::MailSend => {
                "Send an email from the owner's Gmail to people. It goes out only with the \
                 owner's confirmation: the first call sends nothing and answers \
                 awaiting_confirmation with a token; show the owner the recipients, the subject \
                 and the whole text and ask. Only after the owner confirms in their next message, \
                 call again with the same arguments and confirm set to the token."
            }
            Self::MailTrash => {
                "Move one message of the owner's Gmail to the trash, by its id. Only with the \
                 owner's confirmation: the first call answers awaiting_confirmation with a \
                 token; tell the owner which message it is and ask, then call again with the \
                 token after the owner confirms in their next message."
            }
            Self::CalendarEvents => {
                "List the events of the owner's primary Google Calendar between two times \
                 (RFC 3339 with the owner's offset, or YYYY-MM-DD), by default the next 7 days, \
                 optionally matching a text."
            }
            Self::CalendarAdd => {
                "Add an event to the owner's primary Google Calendar that only the owner sees: \
                 no guests are invited and nobody is notified. Times are RFC 3339 with the \
                 owner's offset, or YYYY-MM-DD for an all-day event (end is the day after the \
                 last day)."
            }
            Self::CalendarDelete => {
                "Delete one event of the owner's primary Google Calendar, by its id from \
                 calendar_events. Only with the owner's confirmation: the first call answers \
                 awaiting_confirmation with a token; tell the owner which event it is and ask, \
                 then call again with the token after the owner confirms in their next message."
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one schema per tool, each a few lines"
    )]
    fn schema(self) -> Map<String, Value> {
        let id = |what: &str| json!({"type": "string", "description": what});
        let addresses = |what: &str| {
            json!({"type": "array", "items": {"type": "string"},
                   "description": format!("{what}: `name@domain` or `Name <name@domain>` each.")})
        };
        let letter = || {
            json!({
                "to": addresses("The recipients"),
                "cc": addresses("Copies, optional"),
                "subject": {"type": "string", "description": "The subject, one line."},
                "text": {"type": "string", "description": "The whole plain text of the letter."}
            })
        };
        let (mut properties, required): (Value, Vec<&str>) = match self {
            Self::MailSearch => (
                json!({
                    "query": {"type": "string", "description": "Gmail search syntax."},
                    "limit": {"type": "integer", "description":
                        format!("Most messages, 1 to {MAX_SEARCH}; default {DEFAULT_SEARCH}.")}
                }),
                vec!["query"],
            ),
            Self::MailRead | Self::MailTrash => (
                json!({"id": id("The message id from mail_search.")}),
                vec!["id"],
            ),
            Self::MailDraft | Self::MailSend => (letter(), vec!["to", "subject", "text"]),
            Self::MailLabel => (
                json!({
                    "id": id("The message id from mail_search."),
                    "add": {"type": "array", "items": {"type": "string"},
                            "description": "Label names to add."},
                    "remove": {"type": "array", "items": {"type": "string"},
                               "description": "Label names to remove."}
                }),
                vec!["id"],
            ),
            Self::CalendarEvents => (
                json!({
                    "from": {"type": "string", "description": "Start, default now."},
                    "to": {"type": "string", "description": "End, default 7 days after from."},
                    "query": {"type": "string", "description": "Text the events match."},
                    "limit": {"type": "integer", "description":
                        format!("Most events, 1 to {MAX_EVENTS}; default {DEFAULT_EVENTS}.")}
                }),
                Vec::new(),
            ),
            Self::CalendarAdd => (
                json!({
                    "summary": {"type": "string", "description": "The title."},
                    "start": {"type": "string", "description": "RFC 3339 time or YYYY-MM-DD."},
                    "end": {"type": "string", "description": "RFC 3339 time or YYYY-MM-DD."},
                    "location": {"type": "string", "description": "Where, optional."},
                    "description": {"type": "string", "description": "Notes, optional."}
                }),
                vec!["summary", "start", "end"],
            ),
            Self::CalendarDelete => (
                json!({"id": id("The event id from calendar_events.")}),
                vec!["id"],
            ),
        };
        if self.gated()
            && let Some(object) = properties.as_object_mut()
        {
            object.insert(
                "confirm".to_owned(),
                json!({"type": "string", "description": CONFIRM_DESCRIPTION}),
            );
        }
        object_schema(properties, &required)
    }
}

/// One mail or calendar tool over the assistant's socket.
struct ConnectorTool {
    kind: Kind,
    broker: Broker,
}

impl ConnectorTool {
    fn call(&self, args: &Args<'_>, ctx: &Context<'_>) -> Result<Output, String> {
        let confirm = if self.kind.gated() {
            args.opt_str("confirm")?
        } else {
            None
        };
        if let Some(token) = confirm {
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
                    "confirm must be the token of this tool's awaiting_confirmation answer"
                        .to_owned(),
                );
            }
        }
        let name = self.kind.name();
        match self.kind {
            Kind::MailSearch => self.mail_search(args, ctx).map(|o| untrusted(name, o)),
            Kind::MailRead => self.mail_read(args).map(|o| untrusted(name, o)),
            Kind::MailDraft => self.mail_draft(args),
            Kind::MailLabel => self.mail_label(args),
            Kind::MailSend => self.mail_send(args, confirm),
            Kind::MailTrash => {
                let id = id(args, "id")?;
                let path = format!("{MESSAGES}/{id}/trash");
                self.gated(
                    ("POST", GMAIL, path.as_str()),
                    None,
                    confirm,
                    json!({"trash": id}),
                )
                .map(|done| done.unwrap_or_else(|_| ok(&json!({"trashed": id}))))
            }
            Kind::CalendarEvents => self.calendar_events(args).map(|o| untrusted(name, o)),
            Kind::CalendarAdd => self.calendar_add(args),
            Kind::CalendarDelete => {
                let id = id(args, "id")?;
                let path = format!("{EVENTS}/{id}");
                self.gated(
                    ("DELETE", CALENDAR, path.as_str()),
                    None,
                    confirm,
                    json!({"delete": id}),
                )
                .map(|done| done.unwrap_or_else(|_| ok(&json!({"deleted": id}))))
            }
        }
    }

    /// A gated call: its awaiting-confirmation answer with `preview` as `Ok(Ok(output))`, or the
    /// 2xx response's JSON as `Ok(Err(json))` once it went through.
    fn gated(
        &self,
        call: (&str, &str, &str),
        body: Option<Map<String, Value>>,
        confirm: Option<&str>,
        preview: Value,
    ) -> Result<Result<Output, Value>, String> {
        let mut session = self.broker.open()?;
        match session.call(call, body, confirm)? {
            Answer::Gated { token, message } => {
                let Some(token) = token else {
                    return Err(format!(
                        "the call needs the owner's confirmation, but the runner gave no token: \
                         {message}"
                    ));
                };
                let mut answer = json!({
                    "success": false,
                    "status": "awaiting_confirmation",
                    "sent": false,
                    "confirm": token,
                    "preview": preview,
                    "note": GATE_NOTE,
                });
                if confirm.is_some() {
                    answer["why_again"] = json!(
                        "the token was not taken: it was used, expired, given in the same turn, \
                         or the arguments differ from the confirmed ones; ask the owner again \
                         with this new token"
                    );
                }
                Ok(Ok(Output::ok(answer.to_string())))
            }
            Answer::Response { status, body } => success(call, status, &body).map(Err),
        }
    }

    fn mail_search(&self, args: &Args<'_>, ctx: &Context<'_>) -> Result<Output, String> {
        let query = args.str("query")?.trim();
        if query.is_empty() {
            return Err("query must not be empty".to_owned());
        }
        let n = limit(args, DEFAULT_SEARCH, MAX_SEARCH)?;
        let mut session = self.broker.open()?;
        let path = format!("{MESSAGES}?maxResults={n}&q={}", quote(query));
        let listed = session.json(("GET", GMAIL, path.as_str()), None)?;
        let ids: Vec<&str> = (listed.get("messages").and_then(Value::as_array))
            .map_or_else(Vec::new, |m| {
                m.iter().filter_map(|m| m.get("id")?.as_str()).collect()
            });
        let mut messages = Vec::new();
        for id in ids.into_iter().filter(|id| is_id(id)).take(n) {
            if ctx.interrupt.is_interrupted() {
                return Err("interrupted".to_owned());
            }
            let path = format!(
                "{MESSAGES}/{id}?format=metadata&metadataHeaders=From&metadataHeaders=To\
                 &metadataHeaders=Subject&metadataHeaders=Date"
            );
            let message = session.json(("GET", GMAIL, path.as_str()), None)?;
            messages.push(summary(&message));
        }
        Ok(ok(&json!({
            "query": query,
            "count": messages.len(),
            "messages": messages,
        })))
    }

    fn mail_read(&self, args: &Args<'_>) -> Result<Output, String> {
        let id = id(args, "id")?;
        let mut session = self.broker.open()?;
        let path = format!("{MESSAGES}/{id}?format=full");
        let message = session.json(("GET", GMAIL, path.as_str()), None)?;
        let payload = message.get("payload").unwrap_or(&Value::Null);
        let field = |name: &str| header(payload, name);
        let text = plain_text(payload)
            .or_else(|| html_text(payload))
            .or_else(|| {
                message
                    .get("snippet")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let mut attachments = Vec::new();
        attachments_of(payload, &mut attachments);
        Ok(ok(&json!({
            "id": id,
            "thread_id": message.get("threadId"),
            "from": field("From"),
            "to": field("To"),
            "cc": field("Cc"),
            "subject": field("Subject"),
            "date": field("Date"),
            "labels": message.get("labelIds"),
            "text": cut(&text, MAX_TEXT_CHARS),
            "attachments": attachments,
        })))
    }

    /// The raw message of a letter tool's arguments, with the letter itself for a preview.
    fn letter(args: &Args<'_>) -> Result<(String, Value), String> {
        let to = strings(args, "to")?;
        let cc = strings(args, "cc")?;
        let subject = args.str("subject")?;
        let text = args.str("text")?;
        let raw = base64url(&message(&to, &cc, subject, text)?);
        let preview = json!({"to": to, "cc": cc, "subject": subject, "text": text});
        Ok((raw, preview))
    }

    fn mail_draft(&self, args: &Args<'_>) -> Result<Output, String> {
        let (raw, preview) = Self::letter(args)?;
        let body = object(json!({"message": {"raw": raw}}));
        let draft = self
            .broker
            .open()?
            .json(("POST", GMAIL, DRAFTS), Some(body))?;
        Ok(ok(&json!({
            "success": true,
            "sent": false,
            "draft_id": draft.get("id"),
            "message_id": draft.pointer("/message/id"),
            "draft": preview,
            "note": "saved among the owner's Gmail drafts; nothing was sent",
        })))
    }

    fn mail_send(&self, args: &Args<'_>, confirm: Option<&str>) -> Result<Output, String> {
        let (raw, preview) = Self::letter(args)?;
        let body = object(json!({"raw": raw}));
        let path = format!("{MESSAGES}/send");
        match self.gated(
            ("POST", GMAIL, path.as_str()),
            Some(body),
            confirm,
            preview.clone(),
        )? {
            Ok(awaiting) => Ok(awaiting),
            Err(sent) => Ok(ok(&json!({
                "success": true,
                "sent": true,
                "message_id": sent.get("id"),
                "thread_id": sent.get("threadId"),
                "letter": preview,
            }))),
        }
    }

    fn mail_label(&self, args: &Args<'_>) -> Result<Output, String> {
        let id = id(args, "id")?;
        let add = strings(args, "add")?;
        let remove = strings(args, "remove")?;
        if add.is_empty() && remove.is_empty() {
            return Err("give at least one label to add or remove".to_owned());
        }
        if let Some(label) = add
            .iter()
            .find(|l| l.eq_ignore_ascii_case("TRASH") || l.eq_ignore_ascii_case("SPAM"))
        {
            return Err(format!(
                "{label} is not a label to add here: move a message to the trash with mail_trash"
            ));
        }
        let mut session = self.broker.open()?;
        let listed = session.json(("GET", GMAIL, LABELS), None)?;
        let mut known: Vec<(String, String)> = (listed.get("labels").and_then(Value::as_array))
            .map_or_else(Vec::new, |labels| {
                labels
                    .iter()
                    .filter_map(|l| {
                        let id = l.get("id")?.as_str()?.to_owned();
                        Some((id, l.get("name")?.as_str()?.to_owned()))
                    })
                    .collect()
            });
        let find = |known: &[(String, String)], label: &str| {
            known
                .iter()
                .find(|(id, name)| id == label || name.eq_ignore_ascii_case(label))
                .map(|(id, _)| id.clone())
        };
        let mut add_ids = Vec::new();
        let mut created = Vec::new();
        for label in &add {
            let label = label.trim();
            if label.is_empty() {
                return Err("a label name must not be empty".to_owned());
            }
            let id = match find(&known, label) {
                Some(id) => id,
                None => {
                    let body = object(json!({"name": label}));
                    let made = session.json(("POST", GMAIL, LABELS), Some(body))?;
                    let id = made
                        .get("id")
                        .and_then(Value::as_str)
                        .ok_or("Gmail created the label without an id")?
                        .to_owned();
                    known.push((id.clone(), label.to_owned()));
                    created.push(label.to_owned());
                    id
                }
            };
            add_ids.push(id);
        }
        let mut remove_ids = Vec::new();
        for label in &remove {
            let id = find(&known, label.trim())
                .ok_or_else(|| format!("the owner's Gmail has no label {label:?}"))?;
            remove_ids.push(id);
        }
        let body = object(json!({"addLabelIds": add_ids, "removeLabelIds": remove_ids}));
        let path = format!("{MESSAGES}/{id}/modify");
        let modified = session.json(("POST", GMAIL, path.as_str()), Some(body))?;
        Ok(ok(&json!({
            "success": true,
            "id": id,
            "added": add,
            "removed": remove,
            "created": created,
            "labels": modified.get("labelIds"),
        })))
    }

    fn calendar_events(&self, args: &Args<'_>) -> Result<Output, String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let from = args.opt_utc("from", false)?.unwrap_or(now);
        let to = args.opt_utc("to", true)?.unwrap_or(from + 7 * 86_400);
        if to <= from {
            return Err("to must be after from".to_owned());
        }
        let n = limit(args, DEFAULT_EVENTS, MAX_EVENTS)?;
        let mut path = format!(
            "{EVENTS}?timeMin={}&timeMax={}&singleEvents=true&orderBy=startTime&maxResults={n}",
            quote(&rfc3339(from)),
            quote(&rfc3339(to))
        );
        if let Some(query) = args
            .opt_str("query")?
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let _ = write!(path, "&q={}", quote(query));
        }
        let listed = self
            .broker
            .open()?
            .json(("GET", CALENDAR, path.as_str()), None)?;
        let events: Vec<Value> = (listed.get("items").and_then(Value::as_array))
            .map_or_else(Vec::new, |items| items.iter().map(event).collect());
        Ok(ok(&json!({
            "from": rfc3339(from),
            "to": rfc3339(to),
            "count": events.len(),
            "events": events,
        })))
    }

    fn calendar_add(&self, args: &Args<'_>) -> Result<Output, String> {
        let summary = args.str("summary")?.trim();
        if summary.is_empty() {
            return Err("summary must not be empty".to_owned());
        }
        let (start, end) = (args.str("start")?.trim(), args.str("end")?.trim());
        let when = |text: &str, name: &str| -> Result<(Value, i64), String> {
            let at = parse_utc(text, false).ok_or_else(|| {
                format!("{name} must be an RFC 3339 time with its offset or YYYY-MM-DD, not {text}")
            })?;
            let key = if text.len() == 10 { "date" } else { "dateTime" };
            let mut when = Map::new();
            when.insert(key.to_owned(), json!(text));
            Ok((Value::Object(when), at))
        };
        let ((start_at, from), (end_at, to)) = (when(start, "start")?, when(end, "end")?);
        if (start.len() == 10) != (end.len() == 10) {
            return Err("start and end must both be dates or both be times".to_owned());
        }
        if to <= from {
            return Err("end must be after start".to_owned());
        }
        let mut body = json!({"summary": summary, "start": start_at, "end": end_at});
        for field in ["location", "description"] {
            if let Some(text) = args.opt_str(field)?.filter(|t| !t.trim().is_empty()) {
                body[field] = json!(text);
            }
        }
        let path = format!("{EVENTS}?sendUpdates=none");
        let made = self
            .broker
            .open()?
            .json(("POST", CALENDAR, path.as_str()), Some(object(body)))?;
        Ok(ok(&json!({
            "success": true,
            "id": made.get("id"),
            "summary": summary,
            "start": start,
            "end": end,
            "note": "on the owner's calendar only; nobody was invited or notified",
        })))
    }
}

impl super::Tool for ConnectorTool {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: self.kind.name().into(),
            description: self.kind.description().into(),
            input_schema: self.kind.schema(),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, ctx: Context<'_>) -> Output {
        self.call(&Args(input), &ctx).unwrap_or_else(Output::error)
    }
}

/// A successful output of `value`.
fn ok(value: &Value) -> Output {
    Output::ok(value.to_string())
}

/// The object `value`, empty for any other JSON.
fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The value of the header `name` of a Gmail `payload`.
fn header(payload: &Value, name: &str) -> Option<String> {
    payload
        .get("headers")?
        .as_array()?
        .iter()
        .find(|h| {
            h.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })?
        .get("value")?
        .as_str()
        .map(str::to_owned)
}

/// What `mail_search` shows of a message of `format=metadata`.
fn summary(message: &Value) -> Value {
    let payload = message.get("payload").unwrap_or(&Value::Null);
    json!({
        "id": message.get("id"),
        "thread_id": message.get("threadId"),
        "from": header(payload, "From"),
        "to": header(payload, "To"),
        "subject": header(payload, "Subject"),
        "date": header(payload, "Date"),
        "labels": message.get("labelIds"),
        "snippet": message.get("snippet"),
    })
}

/// The decoded `body.data` of the first part of `mime` that is not an attachment.
fn first_part(part: &Value, mime: &str) -> Option<String> {
    let is_attachment = part
        .get("filename")
        .and_then(Value::as_str)
        .is_some_and(|f| !f.is_empty());
    let ty = part.get("mimeType").and_then(Value::as_str).unwrap_or("");
    if ty.eq_ignore_ascii_case(mime) && !is_attachment {
        let data = part.pointer("/body/data").and_then(Value::as_str)?;
        let bytes = decode_base64url(data)?;
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    part.get("parts")?
        .as_array()?
        .iter()
        .find_map(|p| first_part(p, mime))
}

/// The plain text of a Gmail `payload`.
fn plain_text(payload: &Value) -> Option<String> {
    first_part(payload, "text/plain").map(|t| t.replace("\r\n", "\n"))
}

/// The text of the first HTML part of a Gmail `payload`, its tags dropped.
fn html_text(payload: &Value) -> Option<String> {
    let html = first_part(payload, "text/html")?;
    let without =
        super::re(r"(?is)<(script|style)[^>]*>.*?</(script|style)>").replace_all(&html, "");
    let breaks = super::re(r"(?i)<(br|/p|/div|/tr|/li)[^>]*>").replace_all(&without, "\n");
    let text = super::re(r"<[^>]*>").replace_all(&breaks, "");
    let text = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    Some(
        super::re(r"\n{3,}")
            .replace_all(&lines.join("\n"), "\n\n")
            .trim()
            .to_owned(),
    )
}

/// The attachments of a Gmail `payload`: name, type and size each.
fn attachments_of(part: &Value, out: &mut Vec<Value>) {
    if let Some(name) = part
        .get("filename")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty())
    {
        out.push(json!({
            "name": name,
            "type": part.get("mimeType"),
            "size": part.pointer("/body/size"),
        }));
    }
    if let Some(parts) = part.get("parts").and_then(Value::as_array) {
        for p in parts {
            attachments_of(p, out);
        }
    }
}

/// What `calendar_events` shows of an event.
fn event(item: &Value) -> Value {
    let when = |key: &str| {
        item.get(key)
            .and_then(|w| w.get("dateTime").or_else(|| w.get("date")))
            .cloned()
    };
    let attendees: Vec<Value> =
        (item.get("attendees").and_then(Value::as_array)).map_or_else(Vec::new, |a| {
            a.iter()
                .map(|p| json!({"email": p.get("email"), "response": p.get("responseStatus")}))
                .collect()
        });
    json!({
        "id": item.get("id"),
        "summary": item.get("summary"),
        "start": when("start"),
        "end": when("end"),
        "location": item.get("location"),
        "status": item.get("status"),
        "organizer": item.pointer("/organizer/email"),
        "attendees": attendees,
        "description": item
            .get("description")
            .and_then(Value::as_str)
            .map(|d| cut(d, MAX_DESCRIPTION_CHARS)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_the_same_bytes_for_the_same_arguments_and_encodes_what_is_not_ascii() {
        // A name, a subject and a text outside ASCII.
        let to = vec!["\u{0418}\u{0432}\u{0430}\u{043d} <ivan@example.invalid>".to_owned()];
        let (subject, text) = ("\u{041f}\u{0440}\u{0438}", "\u{0421}\u{0442}\nsecond");
        let one = message(&to, &[], subject, text).unwrap();
        let two = message(&to, &[], subject, text).unwrap();
        assert_eq!(one, two);
        let text = String::from_utf8(one).unwrap();
        assert!(text.starts_with("To: =?UTF-8?B?"), "{text}");
        assert!(
            text.contains(" <ivan@example.invalid>\r\nSubject: =?UTF-8?B?"),
            "{text}"
        );
        assert!(
            !text.contains("Date:") && !text.contains("Message-ID:"),
            "{text}"
        );
    }

    #[test]
    fn a_header_break_or_a_bad_address_is_refused() {
        let to = vec!["a@example.invalid".to_owned()];
        assert!(message(&to, &[], "a\r\nBcc: x@y.z", "t").is_err());
        for bad in [
            "nobody",
            "a@b",
            "a@example.invalid\r\nBcc: x@y.z",
            "a@x.y, b@x.y",
        ] {
            assert!(message(&[bad.to_owned()], &[], "s", "t").is_err(), "{bad}");
        }
        assert!(message(&[], &[], "s", "t").is_err());
    }

    #[test]
    fn a_long_subject_is_folded_into_encoded_words_within_their_length() {
        let subject = "\u{0416}".repeat(100);
        let encoded = header_text(&subject);
        for word in encoded.split("\r\n ") {
            assert!(word.len() <= 75, "{word}");
        }
        assert_eq!(encoded.split("\r\n ").count(), 5);
    }

    #[test]
    fn base64url_round_trips() {
        for bytes in [&b""[..], b"a", b"ab", b"abc", b"\xff\xfe\xfd>?"] {
            assert_eq!(decode_base64url(&base64url(bytes)).unwrap(), bytes);
        }
        assert_eq!(base64url(b"\xfb\xff"), "-_8");
    }
}
