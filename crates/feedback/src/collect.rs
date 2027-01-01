//! `paseka-feedback collect` (ADR-0127 sections 2 to 5): the engine's event journal from its
//! cursor and the spool of marks into turns, signals, cases and the day aggregates, in one
//! transaction, so a rerun over the same input changes nothing.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;

use rusqlite::{OptionalExtension as _, Transaction, params};
use serde_json::{Map, Value, json};

use crate::config::Settings;
use crate::journal::{self, Cursor};
use crate::outward::{self, ToolCall, Turn};
use crate::spool;
use crate::store::{Store, sql};
use crate::time::{self, DAY_MS};

/// The cursor's name in table `cursor`.
const JOURNAL: &str = "journal";
/// How long a mark that names a turn identity no journal line carries yet waits for it.
pub const MARK_WAIT_MS: i64 = 10 * 60 * 1000;
/// How long a mark waits for any turn at all before it is dropped.
pub const MARK_GIVE_UP_MS: i64 = DAY_MS;
/// Cases, turns, answered or expired reports and replaced documents are kept this many days;
/// aggregates, answered or expired batches and the sent log [`KEEP_DAYS`].
pub const KEEP_TURN_DAYS: u64 = 90;
/// See [`KEEP_TURN_DAYS`].
pub const KEEP_TURNS_MS: i64 = KEEP_TURN_DAYS as i64 * DAY_MS;
/// See [`KEEP_TURN_DAYS`].
pub const KEEP_DAYS: i64 = 400;

/// What one run read and made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Journal lines read.
    pub lines: u64,
    /// Marks taken from the spool.
    pub marks: u64,
    /// New cases.
    pub cases: u64,
}

/// The implicit signals the journal alone gives a finished turn: `turn_failed`, `stopped` (a turn
/// that ended `interrupted`), `tools_failed` and `slow`.
pub fn turn_signals(turn: &Turn, settings: &Settings) -> Vec<&'static str> {
    let mut out = Vec::new();
    let interrupted = turn.error.as_deref() == Some("interrupted");
    match turn.end.as_deref() {
        Some("error") if interrupted => out.push("stopped"),
        Some("error" | "max_steps" | "halted") => out.push("turn_failed"),
        _ => {}
    }
    let calls = turn.tools.len();
    let failed = turn.tools.iter().filter(|t| t.is_error).count();
    let repeated = turn.tools.iter().filter(|t| t.is_error).any(|t| {
        turn.tools
            .iter()
            .filter(|o| o.is_error && o.name == t.name)
            .count()
            >= 3
    });
    if calls > 0 && (failed * 2 >= calls || repeated) {
        out.push("tools_failed");
    }
    if turn
        .first_visible_ms
        .is_some_and(|ms| ms > settings.slow_first_ms)
        || turn.total_ms.is_some_and(|ms| ms > settings.slow_total_ms)
    {
        out.push("slow");
    }
    out
}

/// What the commands that need new marks say when nothing is collected.
pub const OFF: &str = "feedback.collect is off";

/// Runs `collect` at `now_ms`.
pub fn collect(store: &mut Store, settings: &Settings, now_ms: i64) -> Result<Outcome, String> {
    let mut outcome = Outcome::default();
    if !settings.collect {
        return Ok(outcome);
    }
    let files = spool::list(&settings.spool());
    let tx = store.conn.transaction().map_err(sql)?;
    let mut touched: BTreeSet<i64> = BTreeSet::new();
    if let Some(events) = &settings.events {
        let cursor = tx
            .query_row(
                "SELECT inode, offset, head, rotated FROM cursor WHERE source = ?1",
                [JOURNAL],
                |r| {
                    Ok(Cursor {
                        inode: r.get::<_, i64>(0)?.unsigned_abs(),
                        offset: r.get::<_, i64>(1)?.unsigned_abs(),
                        head: r.get(2)?,
                        rotated: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(sql)?;
        let next = journal::read_new(events, cursor, |bytes| {
            outcome.lines += 1;
            if let Ok(Value::Object(line)) = serde_json::from_slice::<Value>(bytes) {
                apply_line(&tx, &line, settings, &mut touched)?;
            }
            Ok(())
        })?;
        if let Some(next) = next.filter(|n| Some(*n) != cursor) {
            tx.execute(
                "INSERT INTO cursor(source, inode, offset, head, rotated)
                 VALUES(?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(source) DO UPDATE SET inode = excluded.inode,
                     offset = excluded.offset, head = excluded.head,
                     rotated = excluded.rotated",
                params![
                    JOURNAL,
                    next.inode as i64,
                    next.offset as i64,
                    next.head,
                    next.rotated
                ],
            )
            .map_err(sql)?;
        }
    }
    for mark in files.iter().filter_map(|(_, m)| m.as_ref()) {
        // The answer's turn began before it, so the lines read above hold that turn. One of no kept
        // turn is dropped: the newest turn is not the one the owner means.
        let turn = match mark.answer_ms {
            Some(sent) => match answered_turn(&tx, sent)? {
                None => continue,
                found => found,
            },
            None => None,
        };
        outcome.marks += tx
            .execute(
                "INSERT OR IGNORE INTO mark(id, at_ms, kind, turn_ref, comment)
                 VALUES(?1, ?2, ?3, ?4, ?5)",
                params![mark.id, mark.at_ms, mark.kind, mark.turn, mark.comment],
            )
            .map_err(sql)? as u64;
        if let Some(turn) = turn {
            attach(&tx, &mark.id, &mark.kind, mark.at_ms, turn)?;
            touched.insert(turn);
        }
    }
    match_marks(&tx, now_ms, &mut touched)?;
    let mut dates = BTreeSet::new();
    for id in &touched {
        outcome.cases += refresh_case(&tx, *id, now_ms)?;
        if let Some(date) = tx
            .query_row("SELECT date FROM turn WHERE id = ?1", [id], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .map_err(sql)?
        {
            dates.insert(date);
        }
    }
    for date in &dates {
        refresh_day(&tx, date)?;
    }
    retention(&tx, now_ms)?;
    crate::batch::expire(&tx, now_ms)?;
    tx.commit().map_err(sql)?;
    for (path, mark) in &files {
        if mark.is_none() {
            let _ = writeln!(
                std::io::stderr(),
                "paseka-feedback: {}: not a mark; removed",
                path.display()
            );
        }
        let _ = fs::remove_file(path);
    }
    Ok(outcome)
}

fn number(line: &Map<String, Value>, key: &str) -> Option<u64> {
    let n = line.get(key)?.as_f64()?;
    (n.is_finite() && n >= 0.0).then(|| n.round() as u64)
}

fn upsert_turn(tx: &Transaction<'_>, session: u64, number: u64, at_ms: i64) -> Result<i64, String> {
    tx.execute(
        "INSERT INTO turn(session, number, at_ms, date) VALUES(?1, ?2, ?3, ?4)
         ON CONFLICT(session, number) DO NOTHING",
        params![session as i64, number as i64, at_ms, time::date_of(at_ms)],
    )
    .map_err(sql)?;
    tx.query_row(
        "SELECT id FROM turn WHERE session = ?1 AND number = ?2",
        params![session as i64, number as i64],
        |r| r.get(0),
    )
    .map_err(sql)
}

fn add_signal(tx: &Transaction<'_>, turn: i64, name: &str, at_ms: i64) -> Result<(), String> {
    tx.execute(
        "INSERT OR IGNORE INTO signal(turn, name, at_ms) VALUES(?1, ?2, ?3)",
        params![turn, name, at_ms],
    )
    .map(drop)
    .map_err(sql)
}

/// The newest turn of the owner that started before `at_ms`, other than `except`. Only the turn of
/// an owner's message has a queue time (ADR-0134); a turn between them is mostly one of the
/// background, whose answer the owner never saw.
fn turn_before(tx: &Transaction<'_>, at_ms: i64, except: i64) -> Result<Option<i64>, String> {
    tx.query_row(
        "SELECT id FROM turn WHERE at_ms <= ?1 AND id != ?2 AND queue_ms IS NOT NULL
         ORDER BY at_ms DESC, id DESC LIMIT 1",
        params![at_ms, except],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)
}

/// How long before its answer went out a turn has mostly ended.
const ANSWER_SOON_MS: i64 = 5_000;
/// How long before it a turn may have ended: the sending with its retries.
const ANSWER_DELAY_MS: i64 = 60_000;
/// How long after the time of its answer a turn's end may lie: Telegram gives the time in whole
/// seconds and by its own clock.
const ANSWER_SLACK_MS: i64 = 3_000;

/// The turn whose answer was sent at `sent_ms`: the one that ended nearest to it, of any kind,
/// since the bot answers events too. With none within seconds, the message came from the turn of
/// the owner that was running then (one handed to the background, or one that never ended, as in a
/// crash), else from one that ended within the minute before, else from the owner's newest.
fn answered_turn(tx: &Transaction<'_>, sent_ms: i64) -> Result<Option<i64>, String> {
    let ended = |delay: i64| {
        tx.query_row(
            "SELECT id FROM turn WHERE ended_ms BETWEEN ?1 - ?2 AND ?1 + ?3
             ORDER BY abs(ended_ms - ?1), id DESC LIMIT 1",
            params![sent_ms, delay, ANSWER_SLACK_MS],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(sql)
    };
    if let Some(turn) = ended(ANSWER_SOON_MS)? {
        return Ok(Some(turn));
    }
    let Some(newest) = turn_before(tx, sent_ms, -1)? else {
        return ended(ANSWER_DELAY_MS);
    };
    let running: bool = tx
        .query_row(
            "SELECT ended_ms IS NULL OR ended_ms > ?2 FROM turn WHERE id = ?1",
            params![newest, sent_ms],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if running {
        return Ok(Some(newest));
    }
    Ok(ended(ANSWER_DELAY_MS)?.or(Some(newest)))
}

/// Applies one journal line to the store and adds the turns it changed to `touched`.
fn apply_line(
    tx: &Transaction<'_>,
    line: &Map<String, Value>,
    settings: &Settings,
    touched: &mut BTreeSet<i64>,
) -> Result<(), String> {
    let Some(kind) = line.get("kind").and_then(Value::as_str) else {
        return Ok(());
    };
    let at_ms = line
        .get("at")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map_or(0, |s| (s * 1000.0).round() as i64);
    let ids = number(line, "session").zip(number(line, "turn"));
    match kind {
        "turn" | "request" | "tool" | "compaction" | "turn_end" | "timing" => {
            let Some((session, n)) = ids else {
                return Ok(());
            };
            let id = upsert_turn(tx, session, n, at_ms)?;
            match kind {
                "turn" => {
                    begin(tx, id, line, at_ms)?;
                    touched.extend(rephrased(tx, id, line, at_ms, settings)?);
                }
                "request" => request(tx, id, line)?,
                "tool" => tool(tx, id, line)?,
                "compaction" => compaction(tx, id)?,
                "turn_end" => {
                    end(tx, id, line, at_ms)?;
                    signal_shape(tx, id, at_ms, settings)?;
                }
                _ => {
                    timing(tx, id, line)?;
                    signal_shape(tx, id, at_ms, settings)?;
                }
            }
            touched.insert(id);
        }
        "interrupt" => touched.extend(interrupted(tx, ids, at_ms)?),
        "reset" => touched.extend(reset(tx, line, at_ms, settings)?),
        _ => {}
    }
    Ok(())
}

/// The `turn` line: what turn `id` began with.
fn begin(
    tx: &Transaction<'_>,
    id: i64,
    line: &Map<String, Value>,
    at_ms: i64,
) -> Result<(), String> {
    let text = |key: &str| line.get(key).and_then(Value::as_str);
    tx.execute(
        "UPDATE turn SET at_ms = ?2, date = ?3, route = ?4, input_chars = ?5,
         images = ?6, queue_ms = ?7, stt_ms = ?8,
         c6_turn = COALESCE(?9, c6_turn) WHERE id = ?1",
        params![
            id,
            at_ms,
            time::date_of(at_ms),
            outward::token(text("route")),
            number(line, "input_chars").map(|n| n as i64),
            number(line, "images").unwrap_or(0) as i64,
            number(line, "queue_ms").map(|n| n as i64),
            number(line, "stt_ms").map(|n| n as i64),
            text("c6_turn").filter(|t| spool::is_turn_id(t)),
        ],
    )
    .map_err(sql)?;
    Ok(())
}

/// The turn before `id`, marked `rephrased` when the `turn` line says that the owner soon asked
/// much the same again.
fn rephrased(
    tx: &Transaction<'_>,
    id: i64,
    line: &Map<String, Value>,
    at_ms: i64,
    settings: &Settings,
) -> Result<Option<i64>, String> {
    let similar = line.get("similar_to_previous").and_then(Value::as_bool) == Some(true);
    if !similar || !soon(line, settings) {
        return Ok(None);
    }
    let previous = turn_before(tx, at_ms, id)?;
    if let Some(previous) = previous {
        add_signal(tx, previous, "rephrased", at_ms)?;
    }
    Ok(previous)
}

/// Whether the `gap_s` of `line` is within the retry window.
fn soon(line: &Map<String, Value>, settings: &Settings) -> bool {
    number(line, "gap_s").is_some_and(|gap| gap <= settings.retry_window_s)
}

/// A `request` line of turn `id`: its tokens, model and error class.
fn request(tx: &Transaction<'_>, id: i64, line: &Map<String, Value>) -> Result<(), String> {
    let usage = line.get("usage").and_then(Value::as_object);
    let tokens = |keys: &[&str]| {
        usage.map_or(0, |u| keys.iter().filter_map(|k| number(u, k)).sum::<u64>()) as i64
    };
    let route = line.get("route").and_then(Value::as_object);
    let part = |key: &str| outward::token(route.and_then(|r| r.get(key)).and_then(Value::as_str));
    tx.execute(
        "UPDATE turn SET requests = requests + 1, tokens_in = tokens_in + ?2,
         tokens_out = tokens_out + ?3, vendor = COALESCE(?4, vendor),
         model = COALESCE(?5, model) WHERE id = ?1",
        params![
            id,
            tokens(&["input", "cache_read", "cache_write"]),
            tokens(&["output"]),
            part("vendor"),
            part("model"),
        ],
    )
    .map_err(sql)?;
    if let Some(class) = line
        .get("error")
        .and_then(Value::as_str)
        .filter(|c| outward::error_class(c).is_some())
    {
        push_json(tx, id, "request_errors", json!(class))?;
    }
    Ok(())
}

/// A `tool` line of turn `id`.
fn tool(tx: &Transaction<'_>, id: i64, line: &Map<String, Value>) -> Result<(), String> {
    let name = line
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| outward::is_token(n))
        .unwrap_or("other");
    let call = json!({
        "name": name,
        "ms": number(line, "ms").unwrap_or(0),
        "is_error": line.get("is_error").and_then(Value::as_bool).unwrap_or(false),
    });
    push_json(tx, id, "tools", call)
}

/// A `compaction` line of turn `id`.
fn compaction(tx: &Transaction<'_>, id: i64) -> Result<(), String> {
    tx.execute(
        "UPDATE turn SET compactions = compactions + 1 WHERE id = ?1",
        [id],
    )
    .map_err(sql)?;
    Ok(())
}

/// The `turn_end` line of turn `id`.
fn end(tx: &Transaction<'_>, id: i64, line: &Map<String, Value>, at_ms: i64) -> Result<(), String> {
    let one_of = |key: &str, set: &[&str]| {
        line.get(key)
            .and_then(Value::as_str)
            .filter(|v| set.contains(v))
            .map(str::to_owned)
    };
    tx.execute(
        "UPDATE turn SET steps = ?2, end_kind = ?3, error = ?4, ended_ms = ?5,
         first_visible_ms = ?6, total_ms = ?7, reply_chars = ?8 WHERE id = ?1",
        params![
            id,
            number(line, "steps").unwrap_or(0) as i64,
            one_of("end", &["stopped", "max_steps", "halted", "error"]),
            line.get("error")
                .and_then(Value::as_str)
                .filter(|c| outward::error_class(c).is_some()),
            at_ms,
            number(line, "first_visible_ms").map(|n| n as i64),
            number(line, "total_ms").map(|n| n as i64),
            number(line, "reply_chars").map(|n| n as i64),
        ],
    )
    .map_err(sql)?;
    Ok(())
}

/// The `timing` line of turn `id`, whose reply was seen after its end.
fn timing(tx: &Transaction<'_>, id: i64, line: &Map<String, Value>) -> Result<(), String> {
    tx.execute(
        "UPDATE turn SET first_visible_ms = ?2, total_ms = ?3, reply_chars = ?4 WHERE id = ?1",
        params![
            id,
            number(line, "first_visible_ms").map(|n| n as i64),
            number(line, "total_ms").map(|n| n as i64),
            number(line, "reply_chars").map(|n| n as i64),
        ],
    )
    .map_err(sql)?;
    Ok(())
}

/// Adds the signals the shape of turn `id` gives.
fn signal_shape(
    tx: &Transaction<'_>,
    id: i64,
    at_ms: i64,
    settings: &Settings,
) -> Result<(), String> {
    let shape = load_turn(tx, id)?;
    for name in turn_signals(&shape, settings) {
        add_signal(tx, id, name, at_ms)?;
    }
    Ok(())
}

/// The turn an `interrupt` line stopped: the one it names by session and number, else the
/// owner's last one.
fn interrupted(
    tx: &Transaction<'_>,
    ids: Option<(u64, u64)>,
    at_ms: i64,
) -> Result<Option<i64>, String> {
    let named = match ids {
        Some((session, n)) => tx
            .query_row(
                "SELECT id FROM turn WHERE session = ?1 AND number = ?2",
                params![session as i64, n as i64],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?,
        None => None,
    };
    let stopped = match named {
        Some(id) => Some(id),
        None => turn_before(tx, at_ms, -1)?,
    };
    if let Some(id) = stopped {
        add_signal(tx, id, "stopped", at_ms)?;
    }
    Ok(stopped)
}

/// The turn of the owner whose reply a `reset` line soon followed.
fn reset(
    tx: &Transaction<'_>,
    line: &Map<String, Value>,
    at_ms: i64,
    settings: &Settings,
) -> Result<Option<i64>, String> {
    if !soon(line, settings) {
        return Ok(None);
    }
    let answered: Option<i64> = tx
        .query_row(
            "SELECT id FROM turn WHERE ended_ms <= ?1 AND queue_ms IS NOT NULL
             ORDER BY ended_ms DESC, id DESC LIMIT 1",
            [at_ms],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    if let Some(id) = answered {
        add_signal(tx, id, "reset_after_reply", at_ms)?;
    }
    Ok(answered)
}

/// Appends `value` to the JSON array in column `column` of turn `id`.
fn push_json(tx: &Transaction<'_>, id: i64, column: &str, value: Value) -> Result<(), String> {
    let query = format!("SELECT {column} FROM turn WHERE id = ?1");
    let text: String = tx.query_row(&query, [id], |r| r.get(0)).map_err(sql)?;
    let mut list: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
    if list.len() < 512 {
        list.push(value);
    }
    let update = format!("UPDATE turn SET {column} = ?2 WHERE id = ?1");
    tx.execute(&update, params![id, Value::Array(list).to_string()])
        .map(drop)
        .map_err(sql)
}

/// The shape of turn `id`.
pub fn load_turn(conn: &rusqlite::Connection, id: i64) -> Result<Turn, String> {
    conn.query_row(
        "SELECT at_ms, route, vendor, model, input_chars, images, steps, requests, tokens_in,
         tokens_out, compactions, end_kind, error, request_errors, tools, queue_ms, stt_ms,
         first_visible_ms, total_ms, reply_chars, positive FROM turn WHERE id = ?1",
        [id],
        |r| {
            let u = |i: usize| -> rusqlite::Result<u64> { Ok(r.get::<_, i64>(i)?.unsigned_abs()) };
            let o = |i: usize| -> rusqlite::Result<Option<u64>> {
                Ok(r.get::<_, Option<i64>>(i)?.map(i64::unsigned_abs))
            };
            let errors: String = r.get(13)?;
            let tools: String = r.get(14)?;
            Ok(Turn {
                at_ms: r.get(0)?,
                route: r.get(1)?,
                vendor: r.get(2)?,
                model: r.get(3)?,
                input_chars: o(4)?,
                images: u(5)?,
                steps: u(6)?,
                requests: u(7)?,
                tokens_in: u(8)?,
                tokens_out: u(9)?,
                compactions: u(10)?,
                end: r.get(11)?,
                error: r.get(12)?,
                request_errors: serde_json::from_str(&errors).unwrap_or_default(),
                tools: tool_calls(&tools),
                queue_ms: o(15)?,
                stt_ms: o(16)?,
                first_visible_ms: o(17)?,
                total_ms: o(18)?,
                reply_chars: o(19)?,
                positive: r.get::<_, i64>(20)? != 0,
            })
        },
    )
    .map_err(sql)
}

fn tool_calls(text: &str) -> Vec<ToolCall> {
    serde_json::from_str::<Vec<Value>>(text)
        .unwrap_or_default()
        .iter()
        .filter_map(|v| {
            Some(ToolCall {
                name: v["name"].as_str()?.to_owned(),
                ms: v["ms"].as_u64().unwrap_or(0),
                is_error: v["is_error"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// The raw signal names of turn `id`.
pub fn signals_of(conn: &rusqlite::Connection, id: i64) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("SELECT name FROM signal WHERE turn = ?1 ORDER BY name")
        .map_err(sql)?;
    let rows = stmt
        .query_map([id], |r| r.get::<_, String>(0))
        .map_err(sql)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql)?;
    Ok(rows)
}

/// Makes the mark `id` one of turn `turn`.
fn attach(tx: &Transaction<'_>, id: &str, kind: &str, at_ms: i64, turn: i64) -> Result<(), String> {
    tx.execute("UPDATE mark SET turn = ?2 WHERE id = ?1", params![id, turn])
        .map_err(sql)?;
    if kind == "reaction_positive" {
        tx.execute("UPDATE turn SET positive = 1 WHERE id = ?1", [turn])
            .map(drop)
            .map_err(sql)
    } else {
        add_signal(tx, turn, kind, at_ms)
    }
}

fn match_marks(
    tx: &Transaction<'_>,
    now_ms: i64,
    touched: &mut BTreeSet<i64>,
) -> Result<(), String> {
    type Pending = (String, i64, String, Option<String>);
    let pending: Vec<Pending> = {
        let mut stmt = tx
            .prepare(
                "SELECT id, at_ms, kind, turn_ref FROM mark WHERE turn IS NULL ORDER BY at_ms, id",
            )
            .map_err(sql)?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?
    };
    for (id, at_ms, kind, turn_ref) in pending {
        let exact: Option<i64> = match &turn_ref {
            Some(t) => tx
                .query_row("SELECT id FROM turn WHERE c6_turn = ?1", [t], |r| r.get(0))
                .optional()
                .map_err(sql)?,
            None => None,
        };
        let target = match exact {
            Some(t) => Some(t),
            None if turn_ref.is_some() && now_ms - at_ms < MARK_WAIT_MS => None,
            None => turn_before(tx, at_ms, -1)?,
        };
        let Some(turn) = target else {
            if now_ms - at_ms > MARK_GIVE_UP_MS {
                tx.execute("DELETE FROM mark WHERE id = ?1", [&id])
                    .map_err(sql)?;
                let _ = writeln!(
                    std::io::stderr(),
                    "paseka-feedback: mark {id} names no turn after a day; dropped"
                );
            }
            continue;
        };
        attach(tx, &id, &kind, at_ms, turn)?;
        touched.insert(turn);
    }
    Ok(())
}

/// Makes or drops the case of turn `id` by its effective signals; returns 1 for a new case.
fn refresh_case(tx: &Transaction<'_>, id: i64, now_ms: i64) -> Result<u64, String> {
    let signals = signals_of(tx, id)?;
    let positive: bool = tx
        .query_row("SELECT positive FROM turn WHERE id = ?1", [id], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(sql)?
        != 0;
    if outward::effective(&signals, positive).is_empty() {
        tx.execute(
            "DELETE FROM \"case\" WHERE turn = ?1 AND offered IS NULL AND report IS NULL",
            [id],
        )
        .map_err(sql)?;
        return Ok(0);
    }
    let new = tx
        .execute(
            "INSERT OR IGNORE INTO \"case\"(turn, created_ms) VALUES(?1, ?2)",
            params![id, now_ms],
        )
        .map_err(sql)?;
    let comment: Option<String> = tx
        .query_row(
            "SELECT comment FROM mark WHERE turn = ?1 AND kind = 'bug' AND comment IS NOT NULL
             ORDER BY at_ms DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    tx.execute(
        "UPDATE \"case\" SET comment = ?2 WHERE turn = ?1",
        params![id, comment],
    )
    .map_err(sql)?;
    Ok(new as u64)
}

/// The turns of one UTC day with their raw signals.
pub fn turns_of_date(
    conn: &rusqlite::Connection,
    date: &str,
) -> Result<Vec<(Turn, Vec<String>)>, String> {
    let ids: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT id FROM turn WHERE date = ?1 ORDER BY at_ms, id")
            .map_err(sql)?;
        stmt.query_map([date], |r| r.get(0))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?
    };
    ids.into_iter()
        .map(|id| Ok((load_turn(conn, id)?, signals_of(conn, id)?)))
        .collect()
}

fn refresh_day(tx: &Transaction<'_>, date: &str) -> Result<(), String> {
    let turns = turns_of_date(tx, date)?;
    tx.execute("DELETE FROM day WHERE date = ?1", [date])
        .map_err(sql)?;
    for day in outward::days(date, &turns) {
        let json = serde_json::to_string(&day).map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO day(date, route, data) VALUES(?1, ?2, ?3)",
            params![date, day.route.as_str(), json],
        )
        .map_err(sql)?;
    }
    Ok(())
}

fn retention(tx: &Transaction<'_>, now_ms: i64) -> Result<(), String> {
    let cutoff = now_ms - KEEP_TURNS_MS;
    let old_day = time::date_of_day(time::day_of(now_ms) - KEEP_DAYS);
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS old(id INTEGER PRIMARY KEY); DELETE FROM old;",
    )
    .map_err(sql)?;
    tx.execute(
        "INSERT INTO old SELECT id FROM turn WHERE at_ms < ?1",
        [cutoff],
    )
    .map_err(sql)?;
    tx.execute_batch(
        "DELETE FROM signal WHERE turn IN (SELECT id FROM old);
         DELETE FROM \"case\" WHERE turn IN (SELECT id FROM old);
         DELETE FROM mark WHERE turn IN (SELECT id FROM old);
         DELETE FROM turn WHERE id IN (SELECT id FROM old);
         DELETE FROM old;",
    )
    .map_err(sql)?;
    tx.execute("DELETE FROM day WHERE date < ?1", [&old_day])
        .map_err(sql)?;
    tx.execute(
        "DELETE FROM sent WHERE at_ms < ?1",
        [now_ms - KEEP_DAYS * DAY_MS],
    )
    .map_err(sql)?;
    // A batch stays as long as the days it covers: the next one starts after the last answered.
    // An approved document waits for its delivery, however long that takes.
    tx.execute(
        "DELETE FROM doc WHERE state IN ('sent', 'rejected', 'expired', 'replaced')
         AND coalesce(decided_ms, created_ms) <
             CASE WHEN kind = 'batch' AND state <> 'replaced' THEN ?1 ELSE ?2 END",
        [now_ms - KEEP_DAYS * DAY_MS, cutoff],
    )
    .map_err(sql)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn settings() -> Settings {
        Settings::defaults(PathBuf::from("/nonexistent"))
    }

    fn call(name: &str, is_error: bool) -> ToolCall {
        ToolCall {
            name: name.to_owned(),
            ms: 1,
            is_error,
        }
    }

    #[test]
    fn the_journal_rules_of_a_finished_turn() {
        let s = settings();
        let failed = Turn {
            end: Some("error".to_owned()),
            error: Some("timeout".to_owned()),
            ..Turn::default()
        };
        assert_eq!(turn_signals(&failed, &s), ["turn_failed"]);
        let stopped = Turn {
            end: Some("error".to_owned()),
            error: Some("interrupted".to_owned()),
            ..Turn::default()
        };
        assert_eq!(turn_signals(&stopped, &s), ["stopped"]);
        for end in ["max_steps", "halted"] {
            let t = Turn {
                end: Some(end.to_owned()),
                ..Turn::default()
            };
            assert_eq!(turn_signals(&t, &s), ["turn_failed"]);
        }
        let half = Turn {
            end: Some("stopped".to_owned()),
            tools: vec![call("terminal", true), call("read_file", false)],
            ..Turn::default()
        };
        assert_eq!(turn_signals(&half, &s), ["tools_failed"]);
        let mut thrice = Turn {
            end: Some("stopped".to_owned()),
            tools: vec![call("web_search", false); 7],
            ..Turn::default()
        };
        thrice
            .tools
            .extend([call("terminal", true), call("terminal", true)]);
        assert_eq!(turn_signals(&thrice, &s).len(), 0);
        thrice.tools.push(call("terminal", true));
        assert_eq!(turn_signals(&thrice, &s), ["tools_failed"]);
        let slow_first = Turn {
            end: Some("stopped".to_owned()),
            first_visible_ms: Some(30_001),
            total_ms: Some(31_000),
            ..Turn::default()
        };
        assert_eq!(turn_signals(&slow_first, &s), ["slow"]);
        let slow_total = Turn {
            end: Some("stopped".to_owned()),
            first_visible_ms: Some(1_000),
            total_ms: Some(180_001),
            ..Turn::default()
        };
        assert_eq!(turn_signals(&slow_total, &s), ["slow"]);
        let fine = Turn {
            end: Some("stopped".to_owned()),
            first_visible_ms: Some(30_000),
            total_ms: Some(180_000),
            tools: vec![call("terminal", false)],
            ..Turn::default()
        };
        assert_eq!(turn_signals(&fine, &s).len(), 0);
    }
}
