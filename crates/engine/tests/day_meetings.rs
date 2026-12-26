//! The owner's meetings of one date (C6 `day_meetings`, ADR-0194) over the fake assistant socket of
//! the connectors runner: through `paseka-engine serve` the call it makes, the three states and
//! another request served while the runner is slow; through `day_meetings::answer` the edges of a
//! day in the owner's zone, the text of others, the bound and every way to fail. Synthetic events
//! only.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_assistant;
mod fake_gateway;
mod zone_files;

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use c6_wire::{Engine, connect, is_idle, ok, parse, post, request, start};
use fake_assistant::FakeAssistant;
use fake_gateway::{Answer, FakeGateway, LIVENESS, Scratch, turns};
use paseka_civil::Zone;
use paseka_engine::day_meetings::{self, MAX_MEETINGS, Settings, TEXT_CHARS};
use paseka_engine::wire::c6::{DayMeetings, DayMeetingsRequest, DayMeetingsState, Meeting};
use serde_json::{Value, json};
use zone_files::{central_european_zone, zone_file};

/// The date most tests ask for.
const DATE: &str = "2026-12-16";

/// An event as the runner lists it, with the guests, notes and id no answer may carry.
fn event(title: &str, start: &str, end: &str) -> Value {
    json!({
        "id": "evt0001",
        "summary": title,
        "start": start,
        "end": end,
        "location": null,
        "status": "confirmed",
        "organizer": "ann@example.invalid",
        "attendees": [{"email": "bob@example.invalid", "response": "accepted"}],
        "description": "Bring the notes",
    })
}

/// The connectors runner's fake in `dir/run`.
fn runner(dir: &Scratch) -> FakeAssistant {
    fs::create_dir(dir.path("run")).unwrap();
    FakeAssistant::start(&dir.path("run"))
}

/// `serve` in `dir` on `model` in UTC with the connectors `enabled` and their sockets in `dir/run`.
fn serve(dir: &Scratch, model: &FakeGateway, enabled: &str) -> Engine {
    let config = c6_wire::config(&dir.0, model.socket(), &dir.path("c6.sock"));
    let mut text = fs::read_to_string(&config).unwrap();
    writeln!(
        text,
        "timezone = \"UTC\"\n\n[connectors]\nrun_dir = \"{}\"\nenabled = \"{enabled}\"",
        dir.path("run").display()
    )
    .unwrap();
    fs::write(&config, text).unwrap();
    start(&dir.0, &config)
}

/// The JSON `serve` answers `day_meetings` of [`DATE`] with.
fn served(engine: &Engine) -> Value {
    let answer = post(&engine.socket, "day_meetings", &json!({"date": DATE}));
    serde_json::from_slice(ok(&answer)).unwrap()
}

/// The answer for `date` in `zone` from the runner on `socket`, which may take `deadline`.
fn ask(socket: &Path, zone: &Zone, date: &str, deadline: Duration) -> DayMeetings {
    let settings = Settings {
        socket: Some(socket.to_path_buf()),
        zone: zone.clone(),
        deadline,
    };
    let request = DayMeetingsRequest {
        date: date.to_owned(),
    };
    day_meetings::answer(Ok(settings), &request).unwrap()
}

/// The meetings of `date` in `zone` when the calendar lists `events`.
fn listed(fake: &FakeAssistant, zone: &Zone, date: &str, events: &[Value]) -> Vec<Meeting> {
    fake.events(events, false);
    let answer = ask(&fake.socket, zone, date, LIVENESS);
    assert_eq!(answer.state, DayMeetingsState::Connected, "{answer:?}");
    assert_eq!(answer.more, Some(false));
    answer.meetings.unwrap()
}

/// Each meeting on one line: `<` when it began before the day, its title and times, `>` when it
/// goes on after it.
fn lines(meetings: &[Meeting]) -> Vec<String> {
    meetings
        .iter()
        .map(|m| {
            let when = match (&m.start, &m.end) {
                (Some(start), Some(end)) => format!("{start} - {end}"),
                _ => "no times".to_owned(),
            };
            format!(
                "{}{}{}: {when}{}",
                if m.starts_before { "<" } else { "" },
                m.title.as_deref().unwrap_or("untitled"),
                if m.all_day { ", all day" } else { "" },
                if m.ends_after { " >" } else { "" },
            )
        })
        .collect()
}

/// UTC+1, UTC+2 in summer.
fn central_europe(dir: &Scratch) -> Zone {
    central_european_zone(&dir.0, "Fixture/Capital");
    Zone::named("Fixture/Capital", &[dir.0.as_path()]).unwrap()
}

/// The `from` and `to` of the last call `fake` read.
fn window(fake: &FakeAssistant) -> (String, String) {
    let calls = fake.calls();
    let args = &calls.last().unwrap()["args"];
    let time = |key: &str| args[key].as_str().unwrap().to_owned();
    (time("from"), time("to"))
}

#[test]
fn a_connected_calendar_is_read_with_one_fixed_call_and_no_turn() {
    let model = FakeGateway::start(Vec::<Answer>::new());
    let dir = Scratch::new();
    let fake = runner(&dir);
    let engine = serve(&dir, &model, "gmail, calendar");
    let mut review = event("Review", "2026-12-16T09:30:00Z", "2026-12-16T10:00:00Z");
    review["location"] = json!("Room 4");
    fake.events(&[review, event("Fair", "2026-12-16", "2026-12-17")], false);

    assert_eq!(
        served(&engine),
        json!({"date": DATE, "state": "connected", "more": false, "meetings": [
            {"title": "Fair", "all_day": true, "starts_before": false, "ends_after": false},
            {"title": "Review", "all_day": false, "start": "2026-12-16 09:30",
             "end": "2026-12-16 10:00", "place": "Room 4", "starts_before": false,
             "ends_after": false},
        ]})
    );
    assert_eq!(
        fake.calls(),
        [json!({"tool": "calendar_events", "turn": "0:0", "args": {
            "from": "2026-12-15T23:59:59Z", "to": "2026-12-17T00:00:00Z", "limit": 100}})]
    );

    for refused in [
        json!({"date": "16.12.2026"}),
        json!({"date": "2026-02-30"}),
        json!({"date": DATE, "query": "review"}),
        json!({}),
    ] {
        let answer = post(&engine.socket, "day_meetings", &refused);
        assert_eq!(answer.status, 400, "{refused}");
    }
    assert_eq!(fake.calls().len(), 1, "a refused request reaches no runner");
    assert_eq!(turns(&model).len(), 0, "no model turn");
    let journal = post(&engine.socket, "raw_sessions", &json!({}));
    let journal: Value = serde_json::from_slice(ok(&journal)).unwrap();
    assert_eq!(journal["messages"], json!([]));
}

#[test]
fn no_events_is_connected_and_no_calendar_or_no_grant_is_not() {
    let model = FakeGateway::start(Vec::<Answer>::new());
    let dir = Scratch::new();
    let fake = runner(&dir);
    let engine = serve(&dir, &model, "calendar");
    assert_eq!(
        served(&engine),
        json!({"date": DATE, "state": "connected", "meetings": [], "more": false})
    );
    let not_connected = json!({"date": DATE, "state": "not_connected"});
    fake.calendar_line("{\"error\": \"the grant cannot be used\", \"no_grant\": true}\n");
    assert_eq!(served(&engine), not_connected);

    let other = Scratch::new();
    let unasked = runner(&other);
    let engine = serve(&other, &model, "gmail");
    assert_eq!(served(&engine), not_connected);
    assert_eq!(unasked.calls(), [] as [Value; 0]);
}

#[test]
fn an_enabled_calendar_whose_runner_is_down_is_failed() {
    let model = FakeGateway::start(Vec::<Answer>::new());
    let dir = Scratch::new();
    let engine = serve(&dir, &model, "calendar");
    assert_eq!(
        served(&engine),
        json!({"date": DATE, "state": "failed", "reason": "the connectors runner is not running"})
    );
}

#[test]
fn a_slow_runner_holds_up_no_other_request() {
    let model = FakeGateway::start(Vec::<Answer>::new());
    let dir = Scratch::new();
    let fake = runner(&dir);
    let engine = serve(&dir, &model, "calendar");
    let release = fake.hold();
    let body = json!({"date": DATE}).to_string();
    let waiting = connect(&engine.socket, &request("day_meetings", body.as_bytes()));
    let deadline = Instant::now() + LIVENESS;
    while fake.calls().is_empty() {
        assert!(Instant::now() < deadline, "the runner got no call");
        std::thread::sleep(Duration::from_millis(5));
    }

    // Answered while the runner still holds the other request.
    is_idle(&engine.socket);

    drop(release);
    let answer = std::io::read_to_string(waiting).unwrap();
    let answer: Value = serde_json::from_slice(ok(&parse(answer.as_bytes()))).unwrap();
    assert_eq!(answer["state"], "connected");
}

#[test]
fn each_failure_has_a_reason_that_quotes_neither_the_runner_nor_an_event() {
    let dir = Scratch::new();
    let fake = runner(&dir);
    let zone = Zone::utc();
    let failed = |socket: &Path, deadline: Duration| {
        let answer = ask(socket, &zone, DATE, deadline);
        assert_eq!(answer.state, DayMeetingsState::Failed, "{answer:?}");
        assert_eq!((answer.meetings, answer.more), (None, None));
        answer.reason.unwrap()
    };

    fake.calendar_line("{\"error\": \"HTTP 403: synthetic-token of Private party\"}\n");
    assert_eq!(
        failed(&fake.socket, LIVENESS),
        "the connectors runner could not read the calendar"
    );

    let result = |result: Value| format!("{}\n", json!({"untrusted": true, "result": result}));
    let private = event("Private party", "2026-12-16T09:30:00Z", "noon");
    let mut endless = event("Private party", "2026-12-16", "2026-12-17");
    endless["end"] = Value::Null;
    let mixed = event("Private party", "2026-12-16", "2026-12-16T10:00:00Z");
    for line in [
        "Private party\n".to_owned(),
        "{\"untrusted\": true}\n".to_owned(),
        "{\"result\": {\"events\": [], \"more\": false}}".to_owned(),
        String::new(),
        result(json!({"events": []})),
        result(json!({"events": "Private party", "more": false})),
        result(json!({"events": [private], "more": false})),
        result(json!({"events": [endless], "more": false})),
        result(json!({"events": [mixed], "more": false})),
    ] {
        fake.calendar_line(&line);
        assert_eq!(
            failed(&fake.socket, LIVENESS),
            "the connectors runner answered out of contract",
            "{line}"
        );
    }

    let _unanswered = fake.hold();
    assert_eq!(
        failed(&fake.socket, Duration::from_millis(200)),
        "the calendar did not answer in time"
    );

    let request = DayMeetingsRequest {
        date: DATE.to_owned(),
    };
    let answer = day_meetings::answer(Err("no such zone".to_owned()), &request).unwrap();
    assert_eq!(answer.state, DayMeetingsState::Failed);
    assert_eq!(
        answer.reason.as_deref(),
        Some("the engine's calendar or time zone settings are invalid")
    );
}

#[test]
fn a_day_holds_what_touches_it_the_all_day_events_first_then_by_start() {
    let dir = Scratch::new();
    let fake = runner(&dir);
    let zone = central_europe(&dir);
    let at = |time: &str| format!("{time}:00+01:00");
    let timed = |title: &str, start: &str, end: &str| event(title, &at(start), &at(end));
    let events = [
        timed("Party", "2026-12-16T23:00", "2026-12-17T02:00"),
        timed("Until midnight", "2026-12-16T22:30", "2026-12-17T00:00"),
        timed("Standup", "2026-12-16T15:00", "2026-12-16T15:15"),
        timed("Standup", "2026-12-16T12:00", "2026-12-16T12:15"),
        event("Call", "2026-12-16T07:00:00Z", "2026-12-16T07:30:00Z"),
        timed("Alarm", "2026-12-16T00:00", "2026-12-16T00:00"),
        timed("Night train", "2026-12-15T22:00", "2026-12-16T01:00"),
        timed("Trip", "2026-12-14T10:00", "2026-12-18T10:00"),
        timed("Ended at midnight", "2026-12-15T20:00", "2026-12-16T00:00"),
        timed("Next day", "2026-12-17T00:00", "2026-12-17T01:00"),
        event("Holiday", "2026-12-16", "2026-12-17"),
        event("Fair", "2026-12-15", "2026-12-18"),
        event("Holiday before", "2026-12-15", "2026-12-16"),
        event("Holiday after", "2026-12-17", "2026-12-18"),
    ];
    assert_eq!(
        lines(&listed(&fake, &zone, DATE, &events)),
        [
            "<Fair, all day: no times >",
            "Holiday, all day: no times",
            "<Trip: 2026-12-14 10:00 - 2026-12-18 10:00 >",
            "<Night train: 2026-12-15 22:00 - 2026-12-16 01:00",
            "Alarm: 2026-12-16 00:00 - 2026-12-16 00:00",
            "Call: 2026-12-16 08:00 - 2026-12-16 08:30",
            "Standup: 2026-12-16 12:00 - 2026-12-16 12:15",
            "Standup: 2026-12-16 15:00 - 2026-12-16 15:15",
            "Until midnight: 2026-12-16 22:30 - 2026-12-17 00:00",
            "Party: 2026-12-16 23:00 - 2026-12-17 02:00 >",
        ]
    );
}

#[test]
fn a_day_ends_at_the_owners_midnight_when_the_clock_changes() {
    let dir = Scratch::new();
    let fake = runner(&dir);
    let zone = central_europe(&dir);
    let of = |from: &str, to: &str| (from.to_owned(), to.to_owned());

    // 23 hours: the last one of the day is 21:00 to 22:00 UTC.
    let last = event("Last", "2026-03-29T21:30:00Z", "2026-03-29T22:00:00Z");
    let next = event("Next", "2026-03-29T22:00:00Z", "2026-03-29T22:30:00Z");
    assert_eq!(
        lines(&listed(&fake, &zone, "2026-03-29", &[last, next])),
        ["Last: 2026-03-29 23:30 - 2026-03-30 00:00"]
    );
    assert_eq!(
        window(&fake),
        of("2026-03-28T22:59:59Z", "2026-03-29T22:00:00Z")
    );

    // 25 hours: 02:30 comes twice.
    let second = event("Second", "2026-10-25T01:30:00Z", "2026-10-25T01:45:00Z");
    let first = event("First", "2026-10-25T00:30:00Z", "2026-10-25T00:45:00Z");
    let last = event("Last", "2026-10-25T22:30:00Z", "2026-10-25T23:00:00Z");
    assert_eq!(
        lines(&listed(&fake, &zone, "2026-10-25", &[second, first, last])),
        [
            "First: 2026-10-25 02:30 - 2026-10-25 02:45",
            "Second: 2026-10-25 02:30 - 2026-10-25 02:45",
            "Last: 2026-10-25 23:30 - 2026-10-26 00:00",
        ]
    );
    assert_eq!(
        window(&fake),
        of("2026-10-24T21:59:59Z", "2026-10-25T23:00:00Z")
    );

    // A clock that goes from midnight to 01:00 starts the day at 01:00.
    zone_file(
        &dir.0,
        "Fixture/Island",
        -18_000,
        "CST",
        "CST5CDT,M3.2.0/0,M11.1.0/1",
    );
    let island = Zone::named("Fixture/Island", &[dir.0.as_path()]).unwrap();
    assert_eq!(
        listed(&fake, &island, "2026-03-08", &[]),
        [] as [Meeting; 0]
    );
    assert_eq!(
        window(&fake),
        of("2026-03-08T04:59:59Z", "2026-03-09T04:00:00Z")
    );
}

#[test]
fn titles_and_places_are_bounded_text_without_control_characters() {
    let dir = Scratch::new();
    let fake = runner(&dir);
    let titled = |title: Value, place: Value| {
        let mut event = event("", "2026-12-16", "2026-12-17");
        event["summary"] = title;
        event["location"] = place;
        event
    };
    let events = [
        titled(json!("<b>Lunch</b> & [link](x)"), json!("Hall\r\n\t 4")),
        titled(json!("Re\u{1b}[31mview\u{0}\u{202e}"), json!("\u{7}\u{85}")),
        titled(json!("x".repeat(TEXT_CHARS + 1)), Value::Null),
        titled(Value::Null, json!("y".repeat(TEXT_CHARS + 1))),
    ];
    let texts: Vec<(Option<String>, Option<String>)> = listed(&fake, &Zone::utc(), DATE, &events)
        .into_iter()
        .map(|m| (m.title, m.place))
        .collect();
    let some = |text: &str| Some(text.to_owned());
    assert_eq!(
        texts,
        [
            (some("<b>Lunch</b> & [link](x)"), some("Hall 4")),
            (some("Re[31mview"), None),
            (Some("x".repeat(TEXT_CHARS)), None),
            (None, Some("y".repeat(TEXT_CHARS))),
        ]
    );
}

#[test]
fn an_answer_says_when_the_calendar_holds_more_than_it_lists() {
    let dir = Scratch::new();
    let fake = runner(&dir);
    let events = vec![event("Holiday", "2026-12-16", "2026-12-17"); MAX_MEETINGS + 1];
    for (listed, more, said) in [
        (MAX_MEETINGS, false, false),
        (MAX_MEETINGS, true, true),
        (MAX_MEETINGS + 1, false, true),
    ] {
        fake.events(&events[..listed], more);
        let answer = ask(&fake.socket, &Zone::utc(), DATE, LIVENESS);
        assert_eq!(answer.meetings.unwrap().len(), MAX_MEETINGS);
        assert_eq!(answer.more, Some(said), "{listed} listed, more {more}");
    }
}
