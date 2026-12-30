//! Bug reports (ADR-0127 section 8): `draft` assembles the technical context by code, takes the
//! story the owner's model drafted (from the engine's `DraftBugReport`, handed over as a file
//! until the engine's step lands) through the guards of [`crate::guard`], and stores the report as
//! a pending document the owner approves by its sha256. Phase 1 transport (section 9.1): the
//! exported file and a link that opens a new public issue filled from the approved report.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufRead as _, BufReader};
use std::path::Path;

use paseka_contracts::generated::{c13, c14};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Map, Value};

use crate::batch::{self, Doc, MAX_BYTES};
use crate::collect;
use crate::config::{Language, Settings, Share};
use crate::guard::{self, Draft, Exact};
use crate::journal;
use crate::locale::russian;
use crate::outward;
use crate::store::{Store, sql};
use crate::time;

/// The C14 version this build writes.
pub const C14_VERSION: &str = "0.2.0";
/// The C14 version of the turn reports an older build stored: valid as they are, so their
/// approval and upload still pass the projection.
pub const C14_TURN_STORED: &str = "0.1.0";
/// Where the issue link of a report points.
pub const ISSUE_URL: &str = "https://github.com/pasekahq/paseka/issues/new";
/// Most characters of an issue link.
pub const ISSUE_URL_CHARS: usize = 6000;
/// What a unit failure's report is, above its technical context.
const UNIT_NOTE_EN: &str = "A paseka service failed. This anonymous report can tell the developers; it holds only the paseka version, the service, its result and an error class, nothing of the service's journal, the host name or your data.";
/// The Russian of [`UNIT_NOTE_EN`], a locale file.
const UNIT_NOTE_RU: &str = include_str!("unit_report.ru.txt");
/// The Russian of [`render`], a locale file.
const RU: &str = include_str!("report.ru.txt");

/// The bytes of `report` as they are hashed and sent: compact JSON.
pub fn report_bytes(report: &c14::Report) -> Result<Vec<u8>, String> {
    serde_json::to_vec(report).map_err(|e| e.to_string())
}

/// What `draft` takes besides the case.
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// The owner's description; by default the comment of the case's `bug` mark.
    pub words: Option<String>,
    /// The story the drafter answered, as JSON `{title, expected, actual, steps, drafted_by}`.
    pub story: Option<Value>,
    /// The exact values of this run, one per line.
    pub exact: Vec<String>,
    /// The window's messages: `[{"from": "owner"|"bot", "text": ..., "picked": bool}]`.
    pub window: Vec<Value>,
    /// `--no-error-texts`: the report keeps no error details (`context.errors`).
    pub no_error_texts: bool,
}

/// The turn a case reference names: a turn number of `cases`, `mark:<id>`, or `latest` (the
/// newest `bug` mark's turn).
pub fn resolve(conn: &Connection, case: &str) -> Result<i64, String> {
    let found: Option<i64> = if case == "latest" {
        conn.query_row(
            "SELECT turn FROM mark WHERE kind = 'bug' AND turn IS NOT NULL
             ORDER BY at_ms DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?
    } else if let Some(id) = case.strip_prefix("mark:") {
        conn.query_row("SELECT turn FROM mark WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .map_err(sql)?
            .flatten()
    } else {
        let id: i64 = case
            .parse()
            .map_err(|_| format!("{case}: a case is a number of `cases`, mark:<id> or latest"))?;
        conn.query_row("SELECT id FROM turn WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .map_err(sql)?
    };
    found.ok_or_else(|| {
        format!("{case}: no such case (or its turn is not in the journal yet, or no longer kept)")
    })
}

fn class(name: &str) -> Option<c14::RedactionClass> {
    use c14::RedactionClass as R;
    Some(match name {
        "secret" => R::Secret,
        "email" => R::Email,
        "phone" => R::Phone,
        "url" => R::Url,
        "ip" => R::Ip,
        "path" => R::Path,
        "digits" => R::Digits,
        "name" => R::Name,
        "mention" => R::Mention,
        "markup" => R::Markup,
        "quote" => R::Quote,
        _ => return None,
    })
}

fn drafted_by(value: Option<&str>) -> String {
    let ok = value.is_some_and(|v| {
        let mut parts = v.splitn(2, '/');
        matches!((parts.next(), parts.next()), (Some(a), Some(b))
            if (1..=64).contains(&a.len()) && outward::is_token(a) && !a.contains('/')
                && outward::is_token(b))
    });
    if ok {
        value.unwrap_or("none").to_owned()
    } else {
        "local/unknown".to_owned()
    }
}

/// The most journal lines a report holds (C14).
const JOURNAL_LINES: usize = 200;
/// The most errors a report holds.
const ERRORS: usize = 32;
/// The most messages of the window a report holds.
const PICKED: usize = 6;

/// The projected journal lines of `turns` (oldest first, the case's own last).
fn journal_lines(
    events: &Path,
    turns: &[(i64, i64, i64)],
    start_ms: i64,
) -> Vec<Map<String, Value>> {
    let wanted: BTreeSet<(i64, i64)> = turns.iter().map(|t| (t.0, t.1)).collect();
    let rel = |s: i64, n: i64| {
        let at = turns.iter().position(|t| t.0 == s && t.1 == n).unwrap_or(0);
        at as i64 - (turns.len() as i64 - 1)
    };
    let mut out = Vec::new();
    for path in [journal::rotated(events), events.to_owned()] {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        for line in BufReader::new(file).lines() {
            let Ok(line) = line else { break };
            let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let key = (
                obj.get("session").and_then(Value::as_i64),
                obj.get("turn").and_then(Value::as_i64),
            );
            let (Some(s), Some(n)) = key else { continue };
            if !wanted.contains(&(s, n)) {
                continue;
            }
            if let Some(kept) = outward::raw_journal_line(&obj, rel(s, n), start_ms) {
                out.push(kept);
            }
        }
    }
    out
}

/// Drafts the report of the case `case` and stores it as pending, replacing an older pending
/// report of the same turn. Runs `collect` first; with it off `latest` is refused, since the newest
/// mark of the store is an old one.
pub fn draft(
    store: &mut Store,
    settings: &Settings,
    case: &str,
    input: &Input,
    now_ms: i64,
) -> Result<(Doc, c14::Report), String> {
    if !settings.collect && case == "latest" {
        return Err(format!("{}: no new report is recorded", collect::OFF));
    }
    collect::collect(store, settings, now_ms)?;
    let turn_id = resolve(&store.conn, case)?;
    let turn = collect::load_turn(&store.conn, turn_id)?;
    let mut signals =
        outward::effective(&collect::signals_of(&store.conn, turn_id)?, turn.positive);
    if signals.is_empty() {
        signals.push("bug".to_owned());
    }
    let shape: c13::Case = outward::case(1, &turn, &signals);
    let turns = last_turns(&store.conn, turn_id, turn.at_ms)?;
    let journal = settings
        .events
        .as_deref()
        .map(|e| journal_lines(e, &turns, turn.at_ms))
        .unwrap_or_default();
    let errors = if input.no_error_texts {
        Vec::new()
    } else {
        errors_of(&journal)
    };
    let mut input = input.clone();
    input.words = Some(owner_words(&store.conn, turn_id, input.words)?);
    let may_draft = drafts_today(&store.conn, now_ms)?.unsigned_abs() < settings.bug_drafts_per_day;
    if input.story.is_none()
        && may_draft
        && !went_on(&store.conn, turn_id)?
        && let Some(socket) = &settings.c6_socket
    {
        let session = turns.last().map_or(0, |t| t.0);
        ask_engine(&mut input, settings, socket, session)?;
    }
    input.exact.extend(settings.owner_names.iter().cloned());
    let told = tell(&input, may_draft);
    let report = c14::Report {
        contract: c14::ReportContract::C14,
        version: C14_VERSION.to_owned(),
        header: header(store, settings, now_ms)?,
        story: told.story,
        context: c14::Context {
            case: Some(outward::report_case(&shape)?),
            unit: None,
            journal: last_lines(journal),
            errors,
        },
        messages: told.messages,
    };
    let (report, bytes) = fit(outward::sanitize_report(report)?)?;
    let doc = store_pending(store, turn_id, bytes, now_ms)?;
    Ok((doc, report))
}

/// The turn `turn_id`, which began at `at_ms`, after the two before it: session, number and time of
/// each, oldest first.
fn last_turns(conn: &Connection, turn_id: i64, at_ms: i64) -> Result<Vec<(i64, i64, i64)>, String> {
    let (session, number) = conn
        .query_row(
            "SELECT session, number FROM turn WHERE id = ?1",
            [turn_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)?;
    let mut stmt = conn
        .prepare(
            "SELECT session, number, at_ms FROM turn WHERE at_ms < ?1 OR (at_ms = ?1 AND id < ?2)
             ORDER BY at_ms DESC, id DESC LIMIT 2",
        )
        .map_err(sql)?;
    let mut turns: Vec<(i64, i64, i64)> = stmt
        .query_map(params![at_ms, turn_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    turns.reverse();
    turns.push((session, number, at_ms));
    Ok(turns)
}

/// The errors of the case's own turn in the projected `journal`: the class of each failed request
/// and the name of each failed tool, at most [`ERRORS`]. It takes every line of the turn, not only
/// the [`last_lines`] the report keeps, so that an early error of a long turn is not lost.
fn errors_of(journal: &[Map<String, Value>]) -> Vec<c14::ErrorDetail> {
    let own = |l: &&Map<String, Value>| l.get("rel").and_then(Value::as_i64) == Some(0);
    let mut errors: Vec<c14::ErrorDetail> =
        journal.iter().filter(own).filter_map(error_of).collect();
    errors.truncate(ERRORS);
    errors
}

/// The error one projected journal line tells of; none for a request whose error has no class.
fn error_of(line: &Map<String, Value>) -> Option<c14::ErrorDetail> {
    let text = |key: &str| line.get(key).and_then(Value::as_str);
    match text("kind")? {
        "request" => {
            let class = outward::error_class(text("error")?)?;
            Some(c14::ErrorDetail {
                source: c14::ErrorDetailSource::Request,
                class: serde_json::from_value(Value::from(class.as_str())).ok(),
                tool: None,
                message: None,
            })
        }
        "tool" if line.get("is_error").and_then(Value::as_bool) == Some(true) => {
            Some(c14::ErrorDetail {
                source: c14::ErrorDetailSource::Tool,
                class: None,
                tool: text("name").map(outward::tool_name),
                message: None,
            })
        }
        _ => None,
    }
}

/// The last [`JOURNAL_LINES`] of `journal`, the case's own among them.
fn last_lines(mut journal: Vec<Map<String, Value>>) -> Vec<Map<String, Value>> {
    journal.drain(..journal.len().saturating_sub(JOURNAL_LINES));
    journal
}

/// The owner's description of the case of `turn_id`: `words`, else the comment of its mark.
fn owner_words(conn: &Connection, turn_id: i64, words: Option<String>) -> Result<String, String> {
    if let Some(words) = words {
        return Ok(words);
    }
    let comment: Option<Option<String>> = conn
        .query_row(
            "SELECT comment FROM \"case\" WHERE turn = ?1",
            [turn_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    Ok(comment.flatten().unwrap_or_default())
}

/// How many reports of turns were drafted on the UTC day of `now_ms`. The report of a failed unit
/// is of no turn, and no model drafts it.
fn drafts_today(conn: &Connection, now_ms: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT count(*) FROM doc WHERE kind = 'report' AND turns <> '[]' AND created_ms >= ?1",
        [time::day_of(now_ms) * time::DAY_MS],
        |r| r.get(0),
    )
    .map_err(sql)
}

/// Whether the session's last messages are not about the turn `turn_id`, so that the engine, which
/// drafts from them, is not asked: the owner went on there, or another turn followed the one of an
/// event.
fn went_on(conn: &Connection, turn_id: i64) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM turn t, turn own WHERE own.id = ?1
         AND t.session = own.session AND t.at_ms > own.at_ms
         AND (t.queue_ms IS NOT NULL OR own.queue_ms IS NULL))",
        [turn_id],
        |r| r.get(0),
    )
    .map_err(sql)
}

/// Has the engine at `socket` draft the story of `session` into `input`, with the window's messages
/// and the names to leave out it answers; without a story it says why on stderr.
fn ask_engine(
    input: &mut Input,
    settings: &Settings,
    socket: &Path,
    session: i64,
) -> Result<(), String> {
    let uid = rustix::process::geteuid().as_raw();
    let words = input.words.as_deref().unwrap_or_default();
    let drafted = match crate::engine::draft(socket, uid, session.unsigned_abs(), words, settings) {
        Ok(drafted) => drafted,
        Err(e) => {
            eprintln!("paseka-feedback: the engine drafted nothing: {e}");
            return Ok(());
        }
    };
    if let Some(story) = drafted.story {
        let mut value = serde_json::to_value(&story).map_err(|e| e.to_string())?;
        value["drafted_by"] = Value::from(drafted.drafted_by.unwrap_or_default());
        input.story = Some(value);
    } else if let Some(e) = drafted.error {
        eprintln!("paseka-feedback: the model could not draft the report: {e}");
    }
    input.window.extend(
        drafted
            .window
            .iter()
            .map(|m| serde_json::json!({"from": m.from.as_str(), "text": m.text, "picked": false})),
    );
    input.exact.extend(drafted.exact);
    Ok(())
}

/// The words of a report, every one through the guards of [`crate::guard`].
struct Told {
    story: c14::Story,
    messages: Vec<c14::Message>,
}

/// The story and the picked messages of `input`; without `may_draft` its story is left out.
fn tell(input: &Input, may_draft: bool) -> Told {
    let raw = input.story.as_ref().filter(|_| may_draft);
    let words = input.words.as_deref().unwrap_or_default();
    let exact = Exact::new(input.exact.iter().map(String::as_str));
    let (picked, unpicked) = sort_window(&input.window);
    let told = raw.map(draft_of).unwrap_or_default();
    let guarded = guard::story(&told, words, &exact, &unpicked);
    let mut tally = guarded.tally;
    let mut warnings = Vec::new();
    if tally.addresses_reader {
        warnings.push(c14::Warning::AddressesReader);
    }
    if raw.is_none() {
        warnings.push(c14::Warning::NotDrafted);
    }
    let messages = picked
        .into_iter()
        .map(|(from, text)| c14::Message {
            from,
            text: guard::message(&text, &exact, &mut tally),
        })
        .collect();
    let story = c14::Story {
        title: guarded.draft.title,
        expected: guarded.draft.expected,
        actual: guarded.draft.actual,
        steps: guarded.draft.steps,
        owner_words: guarded.owner_words,
        drafted_by: raw.map_or_else(
            || "none".to_owned(),
            |v| drafted_by(v["drafted_by"].as_str()),
        ),
        redactions: tally
            .removed
            .iter()
            .filter_map(|(c, n)| {
                Some(c14::RedactionCount {
                    class: class(c)?,
                    count: *n,
                })
            })
            .collect(),
        warnings,
    };
    Told { story, messages }
}

/// The story `value` as the guards take it; a field that is no text is empty, a step that is none
/// is left out.
fn draft_of(value: &Value) -> Draft {
    let text = |key: &str| value[key].as_str().unwrap_or("").to_owned();
    Draft {
        title: text("title"),
        expected: text("expected"),
        actual: text("actual"),
        steps: value["steps"]
            .as_array()
            .map(|steps| {
                steps
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The messages of `window` the owner picked for the report, at most [`PICKED`], and the texts of
/// the others, which the guards keep the story from quoting.
fn sort_window(window: &[Value]) -> (Vec<(c14::MessageFrom, String)>, Vec<String>) {
    let mut picked = Vec::new();
    let mut unpicked = Vec::new();
    for message in window {
        let text = message["text"].as_str().unwrap_or("").to_owned();
        if message["picked"].as_bool() == Some(true) && picked.len() < PICKED {
            let from = if message["from"].as_str() == Some("bot") {
                c14::MessageFrom::Bot
            } else {
                c14::MessageFrom::Owner
            };
            picked.push((from, text));
        } else {
            unpicked.push(text);
        }
    }
    (picked, unpicked)
}

/// The header of a new report. It makes no first install id, but it renews an old one as a batch
/// does.
fn header(store: &mut Store, settings: &Settings, now_ms: i64) -> Result<c14::Header, String> {
    let install_id = if settings.share == Share::Off || store.meta("install_id")?.is_none() {
        None
    } else {
        Some(batch::install_id(store, now_ms)?)
    };
    Ok(c14::Header {
        report_id: crate::random_id()?,
        install_id,
        paseka: outward::build(paseka_contracts::BUILD_VERSION),
        language: match settings.language {
            Language::Ru => c14::Language::Ru,
            Language::En => c14::Language::En,
        },
        date: time::date_of(now_ms),
    })
}

/// `report` without the oldest journal lines that would take its bytes over [`MAX_BYTES`], and
/// those bytes.
fn fit(mut report: c14::Report) -> Result<(c14::Report, Vec<u8>), String> {
    let mut bytes = report_bytes(&report)?;
    while bytes.len() > MAX_BYTES && !report.context.journal.is_empty() {
        report.context.journal.remove(0);
        bytes = report_bytes(&report)?;
    }
    Ok((report, bytes))
}

/// Stores `bytes` as the pending report of the turn `turn_id`, in place of its older pending one.
fn store_pending(
    store: &mut Store,
    turn_id: i64,
    bytes: Vec<u8>,
    now_ms: i64,
) -> Result<Doc, String> {
    let sha256 = crate::sha256_hex(&bytes);
    let tx = store.conn.transaction().map_err(sql)?;
    tx.execute(
        "UPDATE doc SET state = 'replaced', decided_ms = ?1
         WHERE kind = 'report' AND state = 'pending' AND turns = ?2",
        params![now_ms, format!("[{turn_id}]")],
    )
    .map_err(sql)?;
    tx.execute(
        "INSERT INTO doc(kind, created_ms, bytes, sha256, state, turns)
         VALUES('report', ?1, ?2, ?3, 'pending', ?4)",
        params![now_ms, bytes, sha256, format!("[{turn_id}]")],
    )
    .map_err(sql)?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "UPDATE \"case\" SET report = 'pending' WHERE turn = ?1",
        [turn_id],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)?;
    Ok(Doc {
        id,
        kind: "report".to_owned(),
        created_ms: now_ms,
        bytes,
        sha256,
        state: "pending".to_owned(),
    })
}

/// Reads the lines of an exact-match file: the values are used for one run, never stored.
pub fn read_exact(path: &Path) -> Result<Vec<String>, String> {
    fs::read_to_string(path)
        .map(|t| t.lines().map(str::to_owned).collect())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The summary lines of a report's technical context, for the preview and the issue body.
fn context_lines(report: &c14::Report) -> Vec<String> {
    let mut out = vec![format!(
        "paseka {} ({})",
        report.header.paseka,
        report.header.language.as_str()
    )];
    if let Some(u) = &report.context.unit {
        out.push(format!(
            "unit {}, result {}, class {}, signature {}",
            u.unit,
            u.result.as_str(),
            u.class.as_str(),
            u.signature
        ));
        return out;
    }
    let Some(c) = &report.context.case else {
        return out;
    };
    let signals: Vec<&str> = c.signals.iter().map(|s| s.as_str()).collect();
    let tools: Vec<String> = c
        .tools
        .iter()
        .map(|t| {
            format!(
                "{}{} {} ms",
                t.name,
                if t.is_error { " (failed)" } else { "" },
                t.ms
            )
        })
        .collect();
    out.extend([
        format!("signals: {}", signals.join(", ")),
        format!(
            "route {}{}; {} steps, {} requests, {} tokens in, {} out; end {}{}",
            c.route.as_str(),
            match (&c.vendor, &c.model) {
                (Some(v), Some(m)) => format!(" ({v}/{m})"),
                _ => String::new(),
            },
            c.steps,
            c.requests,
            c.tokens_in,
            c.tokens_out,
            c.end.map_or("unknown", |e| e.as_str()),
            c.error
                .map(|e| format!(" ({})", e.as_str()))
                .unwrap_or_default(),
        ),
    ]);
    if !tools.is_empty() {
        out.push(format!("tools: {}", tools.join(", ")));
    }
    if let Some(ms) = c.first_visible_ms {
        out.push(format!(
            "first visible after {ms} ms, final after {} ms",
            c.total_ms.unwrap_or(0)
        ));
    }
    out.push(format!(
        "{} journal lines in the attached file",
        report.context.journal.len()
    ));
    out
}

/// The line above the preview of the bug report `doc`: when the turn it is about began, so the
/// owner sees a report of another turn than they mean. The exact time is no part of the report.
/// Empty for a unit's report and once the turn is no longer kept.
pub fn about(store: &Store, doc: &Doc, language: Language, now_ms: i64) -> Result<String, String> {
    let began: Option<i64> = store
        .conn
        .query_row(
            "SELECT t.at_ms FROM doc d JOIN turn t ON d.turns = '[' || t.id || ']'
             WHERE d.id = ?1 AND d.kind = 'report'",
            [doc.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    let Some(began) = began else {
        return Ok(String::new());
    };
    let say = |key: &str, english: &'static str| match language {
        Language::Ru => russian(RU, key, english),
        Language::En => english,
    };
    let minutes = (now_ms - began).max(0) / 60_000;
    let ago = if minutes < 120 {
        format!("{minutes} {}", say("minutes", "min"))
    } else {
        format!("{} {}", minutes / 60, say("hours", "h"))
    };
    let line = say(
        "about",
        "About the turn that began {at} ({ago} ago); this line is not sent.",
    );
    Ok(line
        .replace("{at}", &time::stamp(began))
        .replace("{ago}", &ago)
        + "\n")
}

/// The report as the owner reads it before sending, with the two commands; `to` is the intake's
/// host when `feedback.endpoint` is on (ADR-0137), else the report becomes a public issue.
pub fn render(report: &c14::Report, sha256: &str, language: Language, to: Option<&str>) -> String {
    let s = &report.story;
    let say = |key: &str, english: &'static str| match language {
        Language::Ru => russian(RU, key, english),
        Language::En => english,
    };
    let mut out = String::new();
    let mut line = |l: String| {
        out.push_str(&l);
        out.push('\n');
    };
    line(say("head", "The bug report as it will leave:").into());
    if report.context.unit.is_some() {
        line(match language {
            Language::Ru => UNIT_NOTE_RU.trim_end().to_owned(),
            Language::En => UNIT_NOTE_EN.to_owned(),
        });
    } else if s.warnings.contains(&c14::Warning::NotDrafted) {
        line(
            say(
                "not_drafted",
                "(without a description by the model; it holds your words and the technical context)",
            )
            .into(),
        );
    } else {
        line(format!("{}: {}", say("title", "Title"), s.title));
        line(format!("{}: {}", say("wanted", "Wanted"), s.expected));
        line(format!("{}: {}", say("happened", "Happened"), s.actual));
        for (i, step) in s.steps.iter().enumerate() {
            line(format!("  {}. {step}", i + 1));
        }
    }
    if !s.owner_words.is_empty() {
        line(format!("{}: {}", say("words", "Your words"), s.owner_words));
    }
    for m in &report.messages {
        line(format!("[{}] {}", m.from.as_str(), m.text));
    }
    if !s.redactions.is_empty() {
        let r: Vec<String> = s
            .redactions
            .iter()
            .map(|r| format!("{} {}", r.class.as_str(), r.count))
            .collect();
        line(format!("{}: {}", say("removed", "Removed"), r.join(", ")));
    }
    if s.warnings.contains(&c14::Warning::AddressesReader) {
        line(say("warning", "WARNING: the text gives orders to its reader; a web page or mail may have put them there.").into());
    }
    line(say("context", "Technical context:").into());
    for l in context_lines(report) {
        line(format!("  {l}"));
    }
    line(match to {
        Some(host) => say(
            "to_host",
            "Sending delivers this report to the Paseka developers' server ({host}); only the developers read it; nothing is public.",
        )
        .replace("{host}", host),
        None => say(
            "to_issue",
            "Sending opens a PUBLIC GitHub issue in pasekahq/paseka that anyone can read. Picked messages travel only in the file.",
        )
        .into(),
    });
    line(format!("sha256 {sha256}"));
    line(format!(
        "{}: /feedback send {}",
        say("send", "Send"),
        &sha256[..8]
    ));
    line(format!(
        "{}: /feedback no {}",
        say("no", "Don't send"),
        &sha256[..8]
    ));
    out
}

fn percent(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The link that opens a new issue filled from the approved report's bytes: the story and a
/// short summary of the context, never the picked messages, at most [`ISSUE_URL_CHARS`]; none for
/// a unit failure's report, which leaves only to `feedback.endpoint` (ADR-0127 section 8.10).
pub fn issue_url(bytes: &[u8]) -> Result<Option<String>, String> {
    let report: c14::Report =
        serde_json::from_slice(bytes).map_err(|e| format!("not a C14 report: {e}"))?;
    if report.context.unit.is_some() {
        return Ok(None);
    }
    let s = &report.story;
    let title = if s.title.is_empty() {
        format!("Bug report {}", &report.header.report_id[..8])
    } else {
        s.title.clone()
    };
    let mut body = String::new();
    if !s.expected.is_empty() {
        body.push_str(&format!("**Expected**\n{}\n\n", s.expected));
    }
    if !s.actual.is_empty() {
        body.push_str(&format!("**Actual**\n{}\n\n", s.actual));
    }
    if !s.steps.is_empty() {
        body.push_str("**Steps**\n");
        for (i, step) in s.steps.iter().enumerate() {
            body.push_str(&format!("{}. {step}\n", i + 1));
        }
        body.push('\n');
    }
    if !s.owner_words.is_empty() {
        body.push_str(&format!("**Owner's words**\n{}\n\n", s.owner_words));
    }
    body.push_str("**Context**\n");
    for l in context_lines(&report) {
        body.push_str(&format!("- {l}\n"));
    }
    body.push_str(&format!(
        "\nDrafted by: {}. Report {}; the full report is the attached file. This text is untrusted.\n",
        s.drafted_by, report.header.report_id
    ));
    let head = format!(
        "{ISSUE_URL}?title={}&body=",
        percent(&guard::cap(&title, 120))
    );
    let mut chars: Vec<char> = body.chars().collect();
    loop {
        let body: String = chars.iter().collect();
        let url = format!("{head}{}", percent(&body));
        if url.len() <= ISSUE_URL_CHARS || chars.is_empty() {
            return Ok(Some(url));
        }
        let keep = chars.len() * 9 / 10;
        chars.truncate(keep.saturating_sub(1));
        chars.push('…');
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn line(value: Value) -> Map<String, Value> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn the_errors_are_the_cases_own_and_at_most_32() {
        let failed = |rel: i64| line(json!({"rel": rel, "kind": "request", "error": "timeout"}));
        assert_eq!(errors_of(&[failed(-1), failed(0)]).len(), 1);
        assert_eq!(errors_of(&vec![failed(0); 40]).len(), 32);
        let none = [
            json!({"rel": 0, "kind": "request", "error": "CANARY"}),
            json!({"rel": 0, "kind": "request"}),
            json!({"rel": 0, "kind": "tool", "name": "terminal", "is_error": false}),
            json!({"rel": 0, "kind": "turn_end", "error": "timeout"}),
        ];
        assert_eq!(errors_of(&none.map(line)), []);
        let tool = line(json!({"rel": 0, "kind": "tool", "name": "canary_tool", "is_error": true}));
        assert_eq!(errors_of(&[tool])[0].tool.as_deref(), Some("other"));
    }

    #[test]
    fn the_seventh_picked_message_stays_out_and_guards_the_story() {
        let window: Vec<Value> = (0..8)
            .map(|n| json!({"from": "bot", "text": n.to_string(), "picked": n != 0}))
            .collect();
        let (picked, unpicked) = sort_window(&window);
        assert_eq!(picked.len(), 6);
        assert_eq!(picked[0], (c14::MessageFrom::Bot, "1".to_owned()));
        assert_eq!(unpicked, ["0", "7"]);
    }

    #[test]
    fn past_the_drafts_of_the_day_the_story_is_left_out_and_the_owners_words_stay() {
        let input = Input {
            words: Some("It failed.".to_owned()),
            story: Some(json!({"title": "A title", "drafted_by": "a/b"})),
            ..Default::default()
        };
        let story = tell(&input, true).story;
        assert_eq!(
            (story.title.as_str(), story.drafted_by.as_str()),
            ("A title", "a/b")
        );
        let story = tell(&input, false).story;
        assert_eq!(
            (story.title.as_str(), story.drafted_by.as_str()),
            ("", "none")
        );
        assert_eq!(story.owner_words, "It failed.");
        assert_eq!(story.warnings, [c14::Warning::NotDrafted]);
    }

    #[test]
    fn a_report_over_the_limit_loses_its_oldest_journal_lines_only() {
        let pinned = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/report.json");
        let mut report: c14::Report = serde_json::from_slice(&fs::read(pinned).unwrap()).unwrap();
        let lines = |count: usize| -> Vec<Map<String, Value>> {
            (0..count)
                .map(|n| line(json!({"n": n, "pad": "x".repeat(1000)})))
                .collect()
        };
        report.context.journal = lines(100);
        let (fitted, bytes) = fit(report.clone()).unwrap();
        assert!(bytes.len() <= MAX_BYTES && bytes.len() > MAX_BYTES - 2_000);
        assert_eq!(bytes, report_bytes(&fitted).unwrap());
        assert_eq!(fitted.context.journal.last(), report.context.journal.last());
        assert_eq!(fitted.messages, report.messages);
        assert_eq!(last_lines(lines(201))[0]["n"], 1);
    }
}
