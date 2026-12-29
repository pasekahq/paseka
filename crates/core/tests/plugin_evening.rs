//! The core's evening summary from the plugins' `evening = true` schedules (ADR-0139, ADR-0177
//! section 1) with the real inbox store and socket: each block is the first `notify` of the
//! evening run, that notify is never published alone and does not count against the plugin's
//! hourly limit, and a `notify` of any other run is published alone. Fixture packages run by the
//! scripted `paseka-plugin-fake`. Fictional data only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};

use common::Scratch;
use common::inbox::{inbox_event, serve_inbox};
use common::packages::{audit, head, settings, stage, tool, write_package};
use paseka_contracts::generated::c12::Face;
use paseka_core::plugins::Host;
use paseka_core::plugins::host::evening::EVENT_PREFIX;
use paseka_core::plugins::host::notify::LIMIT;
use paseka_core::plugins::host::now;
use serde_json::{Map, Value, json};

/// The evening schedule naming the read tool `fake_data`.
const EVENING: &str =
    "\n[[schedule]]\nid = \"day_line\"\nevening = true\ntool = \"fake_data\"\nquiet_hours = true\n";

/// A product `name` whose read tool `fake_data` answers the events of its store's `events.json`,
/// with the evening schedule when `evening`.
fn product(name: &str, evening: bool) -> String {
    let toml = head(name, "product") + &tool("fake_data", "read");
    if evening { toml + EVENING } else { toml }
}

/// A host over `packages` (name, evening) in `scratch`, all enabled, publishing to an inbox
/// served there; answers the host and the inbox's root.
fn host(scratch: &Scratch, packages: &[(&str, bool)]) -> (Host, PathBuf) {
    let mut settings = settings(scratch);
    for (name, evening) in packages {
        write_package(&settings.dir, name, &product(name, *evening));
    }
    let (root, socket) = serve_inbox(&scratch.0);
    settings.inbox = Some((root.clone(), socket));
    let host = Host::open(settings).unwrap();
    for (name, _) in packages {
        host.enable(name, "en").unwrap();
    }
    (host, root)
}

fn notify(text: &str) -> Value {
    json!({"name": "notify", "payload": {"text": text}})
}

/// The `notify` events the inbox holds, of every plugin.
fn published_notifies(root: &Path) -> i64 {
    let conn = rusqlite::Connection::open(root.join("events.sqlite3")).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM events WHERE id LIKE 'plugin:%:notify:%'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

/// The events in the outbox of the registry in `scratch`.
fn outbox(scratch: &Scratch) -> i64 {
    let conn = rusqlite::Connection::open(scratch.0.join("state/host.sqlite")).unwrap();
    conn.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))
        .unwrap()
}

/// Runs the summary of the logical day of now at `21:45`; answers that day.
fn run_summary(host: &Host) -> String {
    host.set_core_setting("summary_time", "21:45", "en")
        .unwrap();
    let at = host.summary_at(now()).unwrap();
    host.evening(at + 60);
    host.day_of(at)
}

/// The audit lines about an evening summary.
fn summary_lines(host: &Host) -> Vec<String> {
    let mut lines = audit(host, "core");
    lines.retain(|line| line.contains("evening summary of"));
    lines
}

/// Issue 1235: the three hours after `summary_time` may pass the end of the logical day.
#[test]
fn a_summary_missed_before_midnight_is_sent_after_it_or_skipped_with_an_audit_line() {
    for (minutes_late, sent) in [(65, true), (210, false)] {
        let scratch = Scratch::new();
        let (host, root) = host(&scratch, &[("diary", true)]);
        stage(&scratch, "diary", &json!([notify("Two pages written.")]));
        // The summary is due an hour before the day ends.
        let end = host.next_boundary(now());
        let start = i64::from(host.settings().day_start);
        let time = (start + 23 * 60) % 1_440;
        host.set_core_setting(
            "summary_time",
            &format!("{:02}:{:02}", time / 60, time % 60),
            "en",
        )
        .unwrap();
        let at = host.summary_at(end - 60).unwrap();
        assert_eq!(at, end - 3_600);
        let day = host.day_of(at);
        // The summary was off the day before, so that day is not missed.
        assert_eq!(host.evening(at - 60), Some(at));
        assert_eq!(summary_lines(&host), Vec::<String>::new());

        let after = at + minutes_late * 60;
        let next = host.evening(after).unwrap();
        assert_eq!(next, host.summary_at(end + 60).unwrap(), "{minutes_late}");
        let (_, events) = inbox_event(&root, &format!("{EVENT_PREFIX}{day}"));
        assert_eq!(events, i64::from(sent), "{minutes_late}");
        let lines = summary_lines(&host);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].contains("skipped: missed its time"), !sent);
        host.evening(after + 60);
        assert_eq!(summary_lines(&host).len(), 1);
    }
}

/// Berlin, 2026-10-25 and 2026-03-29: a day of 25 and one of 23 hours.
#[test]
fn a_day_of_a_clock_change_gets_its_summary_in_the_evening_and_not_before() {
    // Midnight UTC of the day, the UTC hour of its 21:00 and the day before.
    for (midnight, hour, before) in [
        (1_792_886_400, 20, "2026-10-24"),
        (1_774_742_400, 19, "2026-03-28"),
    ] {
        let scratch = Scratch::new();
        let mut settings = settings(&scratch);
        write_package(&settings.dir, "diary", &product("diary", true));
        let (root, socket) = serve_inbox(&scratch.0);
        settings.inbox = Some((root.clone(), socket));
        settings.timezone = Some("Europe/Berlin".to_owned());
        settings.day_start = 0;
        let host = Host::open(settings).unwrap();
        host.enable("diary", "en").unwrap();
        stage(&scratch, "diary", &json!([notify("Two pages written.")]));
        host.set_core_setting("summary_time", "21:00", "en")
            .unwrap();
        let state = rusqlite::Connection::open(scratch.0.join("state/host.sqlite")).unwrap();
        let handled = "UPDATE core_state SET value = ?1 WHERE key = 'last_summary_day'";
        assert_eq!(state.execute(handled, [before]).unwrap(), 1);

        let day = host.day_of(midnight + 12 * 3_600);
        let id = format!("{EVENT_PREFIX}{day}");
        for early in 0..hour {
            host.evening(midnight + early * 3_600 + 300);
            assert_eq!(inbox_event(&root, &id).1, 0, "{day}, {early} h UTC");
        }
        host.evening(midnight + hour * 3_600 + 60);
        assert_eq!(inbox_event(&root, &id).1, 1, "{day}");
        assert_eq!(summary_lines(&host).len(), 1, "{day}");
    }
}

/// Issue 1307: Berlin around 2026-10-25 and 2026-03-29, a pass every ten minutes. Midnight UTC of
/// the Friday, then the UTC minutes from it to the three beginnings of a day after that morning.
#[test]
fn each_day_around_a_clock_change_ends_once_and_the_time_to_look_again_is_later_than_now() {
    const DAY: i64 = 24 * 60;
    for (friday, day_start, begins) in [
        (
            1_792_713_600,
            0,
            [22 * 60, DAY + 22 * 60, 2 * DAY + 23 * 60],
        ),
        (
            1_792_713_600,
            4 * 60,
            [DAY + 2 * 60, 2 * DAY + 3 * 60, 3 * DAY + 3 * 60],
        ),
        // 02:30 comes twice on that Sunday, at 00:30 and 01:30 UTC: the day begins at the first.
        (1_792_713_600, 150, [DAY + 30, 2 * DAY + 30, 3 * DAY + 90]),
        (
            1_774_569_600,
            0,
            [23 * 60, DAY + 23 * 60, 2 * DAY + 22 * 60],
        ),
        (
            1_774_569_600,
            4 * 60,
            [DAY + 3 * 60, 2 * DAY + 2 * 60, 3 * DAY + 2 * 60],
        ),
        // The clock skips 02:30 on that Sunday: the day begins with the change, at 01:00 UTC.
        (1_774_569_600, 150, [DAY + 90, 2 * DAY + 60, 3 * DAY + 30]),
    ] {
        let scratch = Scratch::new();
        let mut settings = settings(&scratch);
        settings.inbox = Some(serve_inbox(&scratch.0));
        settings.timezone = Some("Europe/Berlin".to_owned());
        settings.day_start = day_start;
        let host = Host::open(settings).unwrap();
        host.set_core_setting("summary_time", "09:00", "en")
            .unwrap();
        let state = rusqlite::Connection::open(scratch.0.join("state/host.sqlite")).unwrap();
        let closed = || -> String {
            state
                .query_row(
                    "SELECT value FROM core_state WHERE key = 'last_closed_day'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let begins = begins.map(|minute| friday + minute * 60);
        let ends = |t: i64| begins.into_iter().filter(|b| *b <= t).count();

        // Turned on now, it counts as handled up to yesterday.
        let forget = "DELETE FROM core_state WHERE key = 'last_summary_day'";
        assert_eq!(state.execute(forget, []).unwrap(), 1);

        let start = friday + 6 * 3_600;
        host.close_days(start).unwrap();
        let mut last = closed();
        let mut changes = Vec::new();
        for t in (start..begins[2] + 6 * 3_600).step_by(600) {
            let at = format!("day_start {day_start}, {t}");
            host.close_days(t).unwrap();
            if closed() != last {
                assert!(closed() > last, "{at}");
                last = closed();
                changes.push(t);
            }
            assert_eq!(ends(t), changes.len(), "{at}");
            assert!(host.next_boundary(t) > t, "{at}");
            // Between the two 02:30 the clock is back on the day before.
            let back = ends(t)
                .checked_sub(1)
                .is_some_and(|n| host.day_of(t) < host.day_of(begins[n]));
            if let Some(next) = begins.get(ends(t))
                && !back
            {
                assert_eq!(host.next_boundary(t), *next, "{at}");
            }
            // 09:00 by the clock, whatever its offset, and the next pass for it lies ahead.
            let nine = host.summary_at(t).unwrap();
            assert_eq!(host.moment(nine).minute, 9 * 60, "{at}");
            assert_eq!(host.day_of(nine), host.day_of(t), "{at}");
            assert!(host.evening(t).unwrap() > t, "{at}");
        }
        assert_eq!(changes, begins, "day_start {day_start}");
    }
}

/// Issue 1307: Berlin, a pass a minute from Saturday 2026-10-24 09:00 to Monday. The clock goes
/// back to the day before a minute after `day_start`, or between it and the messages' time.
#[test]
fn a_day_start_beside_the_clock_change_leaves_no_time_to_look_again_behind() {
    for (day_start, time) in [(2 * 60 + 59, "09:00"), (2 * 60 + 30, "02:45")] {
        let scratch = Scratch::new();
        let mut settings = settings(&scratch);
        settings.inbox = Some(serve_inbox(&scratch.0));
        settings.timezone = Some("Europe/Berlin".to_owned());
        settings.day_start = day_start;
        let host = Host::open(settings).unwrap();
        for key in ["summary_time", "morning_summary_time"] {
            host.set_core_setting(key, time, "en").unwrap();
        }
        let state = rusqlite::Connection::open(scratch.0.join("state/host.sqlite")).unwrap();
        let forget = "DELETE FROM core_state WHERE key = 'last_summary_day'";
        assert_eq!(state.execute(forget, []).unwrap(), 1);

        for t in (1_792_825_200..1_792_969_200).step_by(60) {
            for next in [
                host.evening(t),
                host.morning_summary(t),
                host.due_message(t),
            ] {
                assert!(next.unwrap() > t, "day_start {day_start}, {t}: {next:?}");
            }
        }
    }
}

#[test]
fn the_summary_holds_the_first_notify_of_each_evening_run_and_nothing_else() {
    let scratch = Scratch::new();
    let (host, root) = host(
        &scratch,
        &[
            ("diary", true),
            ("ledger", true),
            ("plain", false),
            ("silent", true),
        ],
    );
    stage(
        &scratch,
        "diary",
        &json!([
            notify("Two pages written."),
            notify("A second line, ignored.")
        ]),
    );
    stage(
        &scratch,
        "ledger",
        &json!([{"name": "notify", "payload": {"text": "Spent 12 EUR.", "ref": "day:2026-01-14"}}]),
    );
    stage(&scratch, "plain", &json!([notify("Not an evening run.")]));
    stage(&scratch, "silent", &json!([]));

    let day = run_summary(&host);
    let (packet, _) = inbox_event(&root, &format!("{EVENT_PREFIX}{day}"));
    let packet = packet.unwrap();
    assert_eq!(packet["kind"], json!("evening_summary"));
    let payload: Value = serde_json::from_str(packet["payload"].as_str().unwrap()).unwrap();
    assert_eq!(payload["day"], json!(day));
    assert_eq!(
        payload["blocks"],
        json!([
            {"plugin": "diary", "title": "diary", "text": "Two pages written."},
            {"plugin": "ledger", "title": "ledger", "text": "Spent 12 EUR.", "ref": "day:2026-01-14"},
        ])
    );
}

/// The payload of the evening summary of `day` in the inbox of `root`.
fn summary(root: &Path, day: &str) -> Value {
    let (packet, _) = inbox_event(root, &format!("{EVENT_PREFIX}{day}"));
    serde_json::from_str(packet.unwrap()["payload"].as_str().unwrap()).unwrap()
}

/// An evening line whose zero no record stands behind.
fn unlogged(text: &str, names: &Value) -> Value {
    json!({"name": "notify", "payload": {"text": text, "no_records": names}})
}

#[test]
fn the_short_summary_is_the_default_and_its_payload_is_as_before() {
    let scratch = Scratch::new();
    let (host, root) = host(&scratch, &[("diary", true)]);
    stage(
        &scratch,
        "diary",
        &json!([unlogged("Pages: 0", &json!(["Pages"]))]),
    );
    assert_eq!(host.core_value("summary_style"), "brief");
    let day = run_summary(&host);
    assert_eq!(
        summary(&root, &day),
        json!({"source": "core", "summary": "evening", "day": day, "lang": "en",
            "blocks": [{"plugin": "diary", "title": "diary", "text": "Pages: 0"}]})
    );
}

#[test]
fn the_assistants_summary_says_when_the_day_began_and_what_was_not_logged() {
    let scratch = Scratch::new();
    let (host, root) = host(
        &scratch,
        &[("diary", true), ("ledger", true), ("old", true)],
    );
    stage(
        &scratch,
        "diary",
        &json!([unlogged("Pages: 0", &json!(["Pages", 7, "x".repeat(80)]))]),
    );
    stage(
        &scratch,
        "ledger",
        &json!([unlogged("Spent 0 EUR", &json!([]))]),
    );
    stage(&scratch, "old", &json!([notify("Walks: 0")]));
    let saved = host
        .set_core_setting("summary_style", "assistant", "en")
        .unwrap();
    assert_eq!(saved.value, "assistant");
    let day = run_summary(&host);
    let payload = summary(&root, &day);
    assert_eq!(payload["style"], json!("assistant"));
    let from = payload["from"].as_str().unwrap();
    assert!(
        from.starts_with("20") && from.ends_with('Z') && from.len() == 20,
        "{from}"
    );
    assert_eq!(
        payload["blocks"],
        json!([
            {"plugin": "diary", "title": "diary", "text": "Pages: 0",
             "no_records": ["Pages", "x".repeat(64)]},
            // A real zero: every number has a record.
            {"plugin": "ledger", "title": "ledger", "text": "Spent 0 EUR", "no_records": []},
            // A plugin that does not tell the two apart.
            {"plugin": "old", "title": "old", "text": "Walks: 0"},
        ])
    );
}

#[test]
fn without_a_block_only_the_assistants_summary_goes_out_and_once() {
    for (style, sent) in [("brief", 0), ("assistant", 1)] {
        let scratch = Scratch::new();
        let (host, root) = host(&scratch, &[("plain", false)]);
        host.set_core_setting("summary_style", style, "en").unwrap();
        let day = run_summary(&host);
        run_summary(&host);
        let id = format!("{EVENT_PREFIX}{day}");
        assert_eq!(inbox_event(&root, &id).1, sent, "{style}");
        if sent == 1 {
            assert_eq!(summary(&root, &day)["blocks"], json!([]));
        }
    }
}

#[test]
fn the_summarys_style_is_one_of_its_two_values() {
    let scratch = Scratch::new();
    let (host, _) = host(&scratch, &[]);
    assert!(
        host.set_core_setting("summary_style", "poem", "en")
            .is_err()
    );
    let entry = |lang| {
        host.core_settings(lang)
            .into_iter()
            .find(|s| s.key == "summary_style")
            .unwrap()
    };
    let (en, ru) = (entry("en"), entry("ru"));
    assert_eq!(en.options, Some(vec!["brief".into(), "assistant".into()]));
    assert_ne!(en.label, ru.label);
    assert_ne!(en.option_labels, ru.option_labels);
}

#[test]
fn an_evening_notify_is_not_published_alone() {
    let scratch = Scratch::new();
    let (host, root) = host(&scratch, &[("diary", true)]);
    stage(&scratch, "diary", &json!([notify("Two pages written.")]));

    let day = run_summary(&host);
    let (summary, events) = inbox_event(&root, &format!("{EVENT_PREFIX}{day}"));
    assert!(summary.is_some());
    assert_eq!(events, 1);
    assert_eq!(outbox(&scratch), 0);
    assert_eq!(host.deliver_due(now()), 0);
    assert_eq!(published_notifies(&root), 0);
    assert!(
        audit(&host, "diary")
            .iter()
            .all(|line| !line.contains("notify")),
        "{:?}",
        audit(&host, "diary")
    );
}

#[test]
fn a_notify_of_another_run_is_published_alone() {
    let scratch = Scratch::new();
    let (host, root) = host(&scratch, &[("diary", true)]);
    let mut args = Map::new();
    args.insert("events".to_owned(), json!([notify("Two pages written.")]));
    host.call("diary", "fake_data", args, Face::Client, "en")
        .unwrap();
    assert_eq!(outbox(&scratch), 1);

    assert_eq!(host.deliver_due(now()), 1);
    assert_eq!(published_notifies(&root), 1);
    assert_eq!(inbox_event(&root, "").1, 1);
}

#[test]
fn an_evening_notify_does_not_count_against_the_hourly_limit() {
    let scratch = Scratch::new();
    let (host, root) = host(&scratch, &[("diary", true)]);
    let full: Vec<Value> = (1..=LIMIT).map(|i| notify(&format!("Page {i}."))).collect();
    let mut args = Map::new();
    args.insert("events".to_owned(), json!(full));
    host.call("diary", "fake_data", args, Face::Client, "en")
        .unwrap();
    let t = now();
    assert_eq!(host.deliver_due(t), LIMIT);
    stage(&scratch, "diary", &json!([notify("Two pages written.")]));

    // The window is full, yet the evening run gives its block, and nothing is folded.
    let day = run_summary(&host);
    let (summary, _) = inbox_event(&root, &format!("{EVENT_PREFIX}{day}"));
    let payload: Value =
        serde_json::from_str(summary.unwrap()["payload"].as_str().unwrap()).unwrap();
    assert_eq!(payload["blocks"][0]["text"], json!("Two pages written."));
    assert_eq!(host.notify_folds(t), None);
    assert_eq!(published_notifies(&root), i64::try_from(LIMIT).unwrap());
}
