//! The C10 `sources` and `list` of a fake archive over one shared store of entries, and the
//! builders of its entries and of the text of an event, for the engine's tests. A test crate uses
//! it with `mod fake_gateway; mod fake_archive;` and adds the archive's other methods it needs.

#![allow(dead_code, reason = "each test crate uses its own part of the fake")]

use std::sync::{Arc, Mutex};

use paseka_engine::images::base64;
use paseka_engine::serve::EVENT_RESULT;
use paseka_engine::wire::c10;
use serde_json::json;

use crate::fake_gateway::{FakeGateway, json_bytes};

/// The archive's entries with their source, in the order stored.
pub(crate) type Entries = Arc<Mutex<Vec<(String, c10::Listed)>>>;

/// `entries` with each of `listed` stored under `source`.
pub(crate) fn entries(source: &str, listed: Vec<c10::Listed>) -> Entries {
    Arc::new(Mutex::new(
        listed.into_iter().map(|e| (source.to_owned(), e)).collect(),
    ))
}

/// `entries` with each `(source, entry)` of `listed` stored in order.
pub(crate) fn of_sources(listed: Vec<(&str, c10::Listed)>) -> Entries {
    Arc::new(Mutex::new(
        listed
            .into_iter()
            .map(|(source, e)| (source.to_owned(), e))
            .collect(),
    ))
}

/// A fake archive answering C10 `sources` and `list` from `entries`.
pub(crate) fn start(entries: &Entries) -> FakeGateway {
    let fake = FakeGateway::start(vec![]);
    serve(&fake, entries);
    fake
}

/// Answers C10 `sources` and `list` on `fake` from `entries`, by `seq`.
pub(crate) fn serve(fake: &FakeGateway, entries: &Entries) {
    let named = Arc::clone(entries);
    fake.respond(
        "POST /v1/sources",
        Box::new(move |_| {
            let entries = named.lock().unwrap();
            let mut sources: Vec<c10::SourceStats> = Vec::new();
            for (source, e) in entries.iter() {
                match sources.iter_mut().find(|s| s.source == *source) {
                    Some(s) => {
                        s.entries += 1;
                        s.last_seq = s.last_seq.max(e.seq);
                    }
                    None => sources.push(c10::SourceStats {
                        source: source.clone(),
                        entries: 1,
                        last_seq: e.seq,
                    }),
                }
            }
            sources.sort_by(|a, b| a.source.cmp(&b.source));
            let answer = c10::SourcesResponse { sources };
            json_bytes(200, &serde_json::to_vec(&answer).unwrap())
        }),
    );
    let listed = Arc::clone(entries);
    fake.respond(
        "POST /v1/list",
        Box::new(move |request| list(&listed, &request.body)),
    );
}

/// The answer of C10 `list` from `entries` to the request `body`.
pub(crate) fn list(entries: &Entries, body: &[u8]) -> Vec<u8> {
    let list: c10::ListRequest = serde_json::from_slice(body).unwrap();
    let after = list.after.unwrap_or(0);
    let limit = usize::try_from(list.limit.unwrap_or(100)).unwrap();
    let entries = entries.lock().unwrap();
    let rest: Vec<&c10::Listed> = entries
        .iter()
        .filter(|(source, e)| list.source == *source && e.seq > after)
        .map(|(_, e)| e)
        .collect();
    let page: Vec<c10::Listed> = rest.iter().take(limit).map(|e| cut(e, &list)).collect();
    let answer = json!({"entries": page, "more": rest.len() > limit});
    json_bytes(200, &serde_json::to_vec(&answer).unwrap())
}

/// `entry` as a page of `list` carries it: the head of its text `text_chars` asks for, the whole
/// text without it, and the text's length for `lengths`.
fn cut(entry: &c10::Listed, list: &c10::ListRequest) -> c10::Listed {
    let len = entry.text.chars().count();
    let most = list.text_chars.map_or(len, |n| usize::try_from(n).unwrap());
    c10::Listed {
        text: entry.text.chars().take(most).collect(),
        text_truncated: (len > most).then_some(true),
        text_len: (list.lengths == Some(true)).then_some(len as u64),
        ..entry.clone()
    }
}

/// Answers C10 `read` on `fake` with a range of the text of `originals` stored as the item of its
/// entry `seq`, of the media type of that entry, and what `entries` holds of that item; any other
/// item is not found.
pub(crate) fn serve_originals(
    fake: &FakeGateway,
    entries: &Entries,
    originals: Vec<(u64, String)>,
) {
    let stored = Arc::clone(entries);
    fake.respond(
        "POST /v1/read",
        Box::new(move |request| {
            let read: c10::ReadRequest = serde_json::from_slice(&request.body).unwrap();
            let item = originals
                .iter()
                .find(|(seq, _)| format!("{seq:064x}") == read.id);
            let Some((_, original)) = item else {
                let error = json!({"code": "not_found", "message": "no such item"});
                return json_bytes(404, error.to_string().as_bytes());
            };
            let at =
                |n: Option<u64>, unset: usize| n.map_or(unset, |n| usize::try_from(n).unwrap());
            let from = at(read.offset, 0);
            let to = original.len().min(from + at(read.length, original.len()));
            let of_item = entries_of(&stored, &read.id);
            let answer = json!({"bytes_b64": base64(&original.as_bytes()[from..to]),
                "len": original.len(), "kind": of_item[0].kind, "offset": from,
                "entries": of_item});
            json_bytes(200, answer.to_string().as_bytes())
        }),
    );
}

/// What `entries` holds of the item `id`, as C10 `read` tells it.
fn entries_of(entries: &Entries, id: &str) -> Vec<c10::Entry> {
    let stored = entries.lock().unwrap();
    stored
        .iter()
        .filter(|(_, listed)| listed.id == id)
        .map(|(source, listed)| c10::Entry {
            source: source.clone(),
            external_id: listed.external_id.clone(),
            who: listed.who.clone(),
            at: listed.at,
            kind: listed.kind.clone(),
            put_at: listed.put_at,
        })
        .collect()
}

/// An entry `seq` of `external_id` by `who` made at `at`, stored at `1.0`.
pub(crate) fn entry(seq: u64, external_id: &str, who: &str, at: f64, text: &str) -> c10::Listed {
    c10::Listed {
        seq,
        id: format!("{seq:064x}"),
        external_id: external_id.to_owned(),
        who: Some(who.to_owned()),
        at: Some(at),
        kind: "application/json".to_owned(),
        put_at: 1.0,
        text: text.to_owned(),
        text_truncated: None,
        text_len: None,
    }
}

/// An [`entry`] of media type `kind`, without an author when `who` is `None`.
pub(crate) fn of_kind(
    kind: &str,
    seq: u64,
    external_id: &str,
    who: Option<&str>,
    at: f64,
    text: &str,
) -> c10::Listed {
    c10::Listed {
        who: who.map(str::to_owned),
        kind: kind.to_owned(),
        ..entry(seq, external_id, "", at, text)
    }
}

/// An [`entry`] stored at `put_at` and made a second before it.
pub(crate) fn stored(
    seq: u64,
    external_id: &str,
    who: &str,
    put_at: f64,
    text: &str,
) -> c10::Listed {
    c10::Listed {
        put_at,
        ..entry(seq, external_id, who, put_at - 1.0, text)
    }
}

/// The input of an event's turn: the engine's own text of a background result that says `said`.
pub(crate) fn event_text(said: &str) -> String {
    let data = json!({"kind": "background_result", "event_id": "hive:h_00000007:done",
        "outcome": "completed", "source_text": said});
    format!("{EVENT_RESULT}{data}")
}

/// A session of three messages: a question of the owner, the assistant's `answer` and the owner's
/// confirmation of it.
pub(crate) fn confirmed_answer(answer: &str) -> Vec<c10::Listed> {
    [
        ("user", "What do you make of it?"),
        ("assistant", answer),
        ("user", "Yes, that is right."),
    ]
    .into_iter()
    .zip(1u32..)
    .map(|((who, text), n)| {
        let at = f64::from(1_700_000_000 + n);
        entry(u64::from(n), &format!("s-1/m-{n}"), who, at, text)
    })
    .collect()
}
