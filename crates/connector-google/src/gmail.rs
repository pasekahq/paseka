//! `paseka-connector-gmail` (ADR-0191): the owner's Gmail messages newer than the cursor, each
//! put as one C11 item, oldest first and at most the request's `limit` a run, read with the
//! registry's operations `gmail.messages.list` and `gmail.messages.get` through the broker. A
//! message whose answer is over the broker's cap is a `too_large` line, dated by its metadata; an
//! unsent draft is no message, and one gone since it was listed is passed over.

use std::io::{BufRead, Write};
use std::process::ExitCode;

use paseka_contracts::generated::c11::{BrokerCallError, Error, ErrorCode, Item, Request};
use paseka_stash::oauth::form;
use serde_json::Value;

use crate::broker::{Broker, Refused, Response, json, unusable};
use crate::stdio::{self, Out, fail};
use crate::{b64, mime};

/// The Gmail API's host.
pub const HOST: &str = "gmail.googleapis.com";
/// The path of the owner's messages: their list, and one message below it by its id.
pub const MESSAGES: &str = "/gmail/v1/users/me/messages";
/// The search of a first run: the messages of the last 30 days.
const FIRST_RUN: &str = "newer_than:30d";
/// What every search leaves out: Gmail lists the owner's unsent drafts among the messages.
const NO_DRAFTS: &str = "-in:drafts";
/// Ids a list page asks for, Gmail's most.
const LIST_PAGE: &str = "500";
/// Most bytes of a message id.
const MAX_ID: usize = 64;
/// The media type of an item's bytes.
const KIND: &str = "message/rfc822";

/// Whether `id` is a Gmail message id: lowercase hex, at most 64 characters.
pub fn is_message_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One run on `input` and `output` with `args`, the arguments after the program: the run's last
/// line is `done`, exit 0, or `error`, exit 1.
pub fn main(args: &[String], input: &mut impl BufRead, output: impl Write) -> ExitCode {
    stdio::main("paseka-connector-gmail", args, input, output, run)
}

/// The run of `request`: the cursor it ends at when it put an item.
fn run(request: &Request, out: &mut Out<impl Write>) -> Result<Option<String>, Error> {
    let cursor = request.cursor.as_deref().map(Cursor::parse).transpose()?;
    let mut broker = Broker::take()?;
    let limit = usize::try_from(request.limit).unwrap_or(usize::MAX);
    let ids = newer(&mut broker, cursor.as_ref())?;
    let (mut last, mut put) = (None, 0);
    for id in &ids {
        if put == limit {
            break;
        }
        let cursor = match message(&mut broker, id)? {
            Fetched::Item(item, ms) => {
                let cursor = Cursor { ms, id: id.clone() }.text();
                out.item(item, cursor.clone())?;
                cursor
            }
            Fetched::TooLarge(ms) => {
                let cursor = Cursor { ms, id: id.clone() }.text();
                out.too_large(id.clone(), cursor.clone())?;
                cursor
            }
            Fetched::Gone => continue,
        };
        last = Some(cursor);
        put += 1;
    }
    eprintln!(
        "paseka-connector-gmail: {} messages newer than the cursor, {} read",
        ids.len(),
        put
    );
    Ok(last)
}

/// A run's position: the internal date in milliseconds and the id of the last message put, as
/// `<ms>:<id>`.
struct Cursor {
    ms: u64,
    id: String,
}

impl Cursor {
    /// The cursor of the stored `text`.
    fn parse(text: &str) -> Result<Self, Error> {
        let bad = || fail(ErrorCode::BadCursor, "the cursor is not <ms>:<message id>");
        let (ms, id) = text.split_once(':').ok_or_else(bad)?;
        if !is_message_id(id) {
            return Err(bad());
        }
        Ok(Self {
            ms: ms.parse().map_err(|_| bad())?,
            id: id.to_owned(),
        })
    }

    fn text(&self) -> String {
        format!("{}:{}", self.ms, self.id)
    }
}

/// The ids of the messages newer than `cursor`, oldest first: the list pages of the search
/// `after:` one second before the cursor's message (the last 30 days on a first run) without the
/// drafts, newest first, up to the cursor's message.
fn newer(broker: &mut Broker, cursor: Option<&Cursor>) -> Result<Vec<String>, Error> {
    let search = cursor.map_or_else(
        || FIRST_RUN.to_owned(),
        |c| format!("after:{}", (c.ms / 1000).saturating_sub(1)),
    );
    let search = format!("{search} {NO_DRAFTS}");
    let mut ids = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut query = vec![("maxResults", LIST_PAGE), ("q", search.as_str())];
        if let Some(token) = &page {
            query.push(("pageToken", token.as_str()));
        }
        let path = format!("{MESSAGES}?{}", String::from_utf8_lossy(&form(&query)));
        let answer = json(broker.call("GET", HOST, &path), "the message list")?;
        let listed = match answer.get("messages") {
            None => &[][..],
            Some(Value::Array(listed)) => listed.as_slice(),
            Some(_) => return Err(unusable("the message list", "messages is not a list")),
        };
        for entry in listed {
            let id = entry["id"]
                .as_str()
                .filter(|id| is_message_id(id))
                .ok_or_else(|| unusable("the message list", "an entry has no message id"))?;
            if cursor.is_some_and(|c| c.id == id) {
                ids.reverse();
                return Ok(ids);
            }
            ids.push(id.to_owned());
        }
        match answer["nextPageToken"].as_str() {
            Some(token) if !token.is_empty() => page = Some(token.to_owned()),
            _ => break,
        }
    }
    ids.reverse();
    Ok(ids)
}

/// A message as the run puts it.
enum Fetched {
    /// Its item and its internal date in milliseconds.
    Item(Item, u64),
    /// Its internal date in milliseconds: its answer is over the broker's cap.
    TooLarge(u64),
    /// Deleted since it was listed, as a draft that was changed or sent is: Gmail answers 404.
    Gone,
}

/// The message `id`: its item with its id, date, sender, subject, plain text and the original;
/// or, when its answer is over the broker's cap, only its date from its metadata.
fn message(broker: &mut Broker, id: &str) -> Result<Fetched, Error> {
    let what = format!("message {id}");
    let raw = broker.call("GET", HOST, &format!("{MESSAGES}/{id}?format=raw"));
    if let Err(Refused {
        code: BrokerCallError::TooLarge,
        ..
    }) = raw
    {
        let path = format!("{MESSAGES}/{id}?format=minimal");
        let minimal = broker.call("GET", HOST, &path);
        if is_gone(&minimal) {
            return Ok(Fetched::Gone);
        }
        let minimal = json(minimal, &what)?;
        return date(&minimal, &what).map(|(ms, _)| Fetched::TooLarge(ms));
    }
    if is_gone(&raw) {
        return Ok(Fetched::Gone);
    }
    let answer = json(raw, &what)?;
    let raw = answer["raw"]
        .as_str()
        .and_then(|raw| b64::decode(raw.as_bytes()))
        .ok_or_else(|| unusable(&what, "no raw message"))?;
    let (ms, at) = date(&answer, &what)?;
    let subject = mime::header(&raw, "Subject").unwrap_or_default();
    let body = mime::plain_text(&raw)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| answer["snippet"].as_str().map(unescaped))
        .unwrap_or_default();
    let body = body.trim_end();
    let text = match (subject.is_empty(), body.trim_start().is_empty()) {
        (true, _) => body.to_owned(),
        (false, true) => subject,
        (false, false) => format!("{subject}\n\n{body}"),
    };
    let item = Item {
        external_id: id.to_owned(),
        who: mime::header(&raw, "From"),
        at: Some(at / 1000.0),
        kind: KIND.to_owned(),
        text,
        bytes_b64: b64::encode(&raw),
    };
    Ok(Fetched::Item(item, ms))
}

/// Whether Gmail has no such message.
fn is_gone(response: &Result<Response, Refused>) -> bool {
    response.as_ref().is_ok_and(|r| r.status == 404)
}

/// The text of a Gmail `snippet`, which comes with the HTML entities of its special characters.
fn unescaped(snippet: &str) -> String {
    snippet
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// The `internalDate` of a message's `answer` in milliseconds, as an integer and as a float.
fn date(answer: &Value, what: &str) -> Result<(u64, f64), Error> {
    let text = answer["internalDate"]
        .as_str()
        .ok_or_else(|| unusable(what, "no internal date"))?;
    let (Ok(ms), Ok(at)) = (text.parse::<u64>(), text.parse::<f64>()) else {
        return Err(unusable(what, "the internal date is not a number"));
    };
    Ok((ms, at))
}
