//! `paseka-api`'s route of the day's meetings (ADR-0194 section 3) over a fake engine's C6 socket:
//! each state passed through as the engine answers it, each refusal with its code, and a slow
//! calendar beside the other requests.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use common::bed::{
    Bed, asked, bed_of, bed_with, body, fake_daemon, request, send, sign_in, silent_daemon,
};
use paseka_api::engine::Engine;
use paseka_api::host::Refusal;
use paseka_api::server::MAX_MEETING_READS;
use serde_json::{Value, json};

const DAY: &str = "2030-01-15";
const TARGET: &str = "/api/days/2030-01-15/meetings";

/// A signed-in bed whose engine's socket is `engine.sock` of its directory, with nothing there.
fn bed_of_engine() -> (Bed, String) {
    let bed = bed_with(None, |settings| {
        settings.engine = Some(settings.state.with_file_name("engine.sock"));
    });
    let cookie = sign_in(&bed);
    (bed, cookie)
}

/// The status and body of the route when the engine answers `status` with `answer`.
fn route_over(status: &'static str, answer: Value) -> (u16, Value) {
    let (bed, cookie) = bed_of_engine();
    fake_daemon(&bed.dir.0.join("engine.sock"), move |_, _| {
        (status, answer.clone())
    });
    let response = send(&bed, &cookie, "GET", TARGET, "");
    (response.status, body(&response))
}

/// The answer of a connected calendar with `meetings`.
fn connected(meetings: &Value) -> Value {
    json!({"date": DAY, "state": "connected", "meetings": meetings, "more": false})
}

/// The meeting from `start` to `end` within the day.
fn timed(start: &str, end: &str) -> Value {
    json!({"title": "Review", "all_day": false, "start": start, "end": end,
        "starts_before": false, "ends_after": false})
}

#[test]
fn each_state_passes_through_unchanged_and_the_engine_is_asked_for_the_day() {
    let meetings = json!([
        {"title": "Fair", "all_day": true, "starts_before": true, "ends_after": true},
        {"title": "<b>Night shift</b>", "all_day": false, "start": "2030-01-14 22:00",
         "end": "2030-01-15 06:00", "place": "Dock 4", "starts_before": true, "ends_after": false},
        {"all_day": false, "start": "2030-01-15 09:00", "end": "2030-01-15 09:15",
         "starts_before": false, "ends_after": false},
    ]);
    let states = [
        json!({"date": DAY, "state": "not_connected"}),
        json!({"date": DAY, "state": "failed", "reason": "the connectors runner is not running"}),
        connected(&json!([])),
        json!({"date": DAY, "state": "connected", "meetings": meetings, "more": true}),
    ];
    for state in states {
        let (bed, cookie) = bed_of_engine();
        let answer = state.clone();
        let seen = fake_daemon(&bed.dir.0.join("engine.sock"), move |_, _| {
            ("200 OK", answer.clone())
        });
        let response = send(&bed, &cookie, "GET", TARGET, "");
        assert_eq!((response.status, body(&response)), (200, state));
        assert_eq!(
            asked(&seen),
            [(
                "POST /v1/day_meetings HTTP/1.1".to_owned(),
                json!({"date": DAY})
            )]
        );
    }
}

#[test]
fn an_answer_out_of_contract_is_internal() {
    let mut whole_day_with_times = timed("2030-01-15 09:00", "2030-01-15 10:00");
    whole_day_with_times["all_day"] = json!(true);
    let mut without_end = timed("2030-01-15 09:00", "2030-01-15 10:00");
    without_end.as_object_mut().unwrap().remove("end");
    let mut with_guests = timed("2030-01-15 09:00", "2030-01-15 10:00");
    with_guests["guests"] = json!(["ada@example.invalid"]);
    let answers = [
        json!({"date": DAY, "state": "connected"}),
        json!({"date": DAY, "state": "connected", "meetings": []}),
        json!({"date": DAY, "state": "connected", "more": false}),
        json!({"date": DAY, "state": "failed"}),
        json!({"date": DAY, "state": "failed", "reason": ""}),
        json!({"date": DAY, "state": "not_connected", "meetings": [], "more": false}),
        json!({"date": DAY, "state": "paused"}),
        json!({"date": "2030-01-16", "state": "not_connected"}),
        connected(&json!([whole_day_with_times])),
        connected(&json!([without_end])),
        connected(&json!([with_guests])),
        connected(&json!([timed("2030-01-15 24:00", "2030-01-15 24:30")])),
        connected(&json!([timed("2030-01-15T09:00", "2030-01-15T10:00")])),
        connected(&json!([timed("09:00", "10:00")])),
    ];
    for answer in answers {
        let (status, given) = route_over("200 OK", answer.clone());
        assert_eq!(status, 502, "{answer}");
        assert_eq!(given["refusal"]["code"], "internal", "{answer}");
    }
}

#[test]
fn an_engines_error_is_a_refusal_and_one_without_the_method_is_unavailable() {
    for (line, code, status, refused) in [
        ("404 Not Found", "not_found", 503, "unavailable"),
        ("400 Bad Request", "bad_request", 400, "invalid"),
        ("500 Internal Server Error", "internal", 502, "internal"),
    ] {
        let (given, answer) = route_over(line, json!({"code": code, "message": "no"}));
        assert_eq!(given, status, "{code}");
        assert_eq!(answer["refusal"]["code"], refused, "{code}");
    }
}

#[test]
fn an_engine_that_does_not_answer_is_unavailable() {
    let (bed, cookie) = bed_of_engine();
    let refused = || {
        let response = send(&bed, &cookie, "GET", TARGET, "");
        assert_eq!(response.status, 503);
        assert_eq!(body(&response)["refusal"]["code"], "unavailable");
    };
    refused();
    silent_daemon(&bed.dir.0.join("engine.sock"));
    refused();
}

#[test]
fn without_an_engine_the_meetings_are_not_configured() {
    let bed = bed_of(None, None);
    let cookie = sign_in(&bed);
    let response = send(&bed, &cookie, "GET", TARGET, "");
    assert_eq!(response.status, 404);
    assert_eq!(body(&response)["refusal"]["code"], "not_configured");
}

#[test]
fn a_malformed_day_and_a_missing_session_do_not_reach_the_engine() {
    let (bed, cookie) = bed_of_engine();
    let seen = fake_daemon(&bed.dir.0.join("engine.sock"), |_, _| {
        ("200 OK", connected(&json!([])))
    });
    let response = send(&bed, &cookie, "GET", "/api/days/15.01.2030/meetings", "");
    assert_eq!(response.status, 400);
    assert_eq!(body(&response)["refusal"]["code"], "invalid");
    let response = bed.server.handle(&request("GET", TARGET, &[], ""));
    assert_eq!(response.status, 401);
    assert_eq!(asked(&seen), Vec::<(String, Value)>::new());
}

/// An engine whose calendar answers only when `release` says so; its other methods answer at once.
struct Slow {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

/// The longest a test waits for another thread.
const PATIENCE: Duration = Duration::from_secs(10);

impl Engine for Slow {
    fn call(&self, method: &str, _body: &Value) -> Result<Value, Refusal> {
        if method != "day_meetings" {
            return Ok(json!({"prompts": []}));
        }
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv_timeout(PATIENCE).unwrap();
        Ok(connected(&json!([])))
    }
}

#[test]
fn a_slow_calendar_holds_up_no_other_request_and_only_so_many_connections() {
    let (entered, waiting) = mpsc::channel();
    let (answer_now, release) = mpsc::channel();
    let mut bed = bed_of(None, None);
    bed.server = bed.server.with_engine(Some(Box::new(Slow {
        entered,
        release: Mutex::new(release),
    })));
    let cookie = sign_in(&bed);
    let get = |target: &str| send(&bed, &cookie, "GET", target, "");
    thread::scope(|scope| {
        let pending: Vec<_> = (0..MAX_MEETING_READS)
            .map(|_| scope.spawn(|| get(TARGET).status))
            .collect();
        for _ in 0..MAX_MEETING_READS {
            waiting.recv_timeout(PATIENCE).unwrap();
        }
        assert_eq!(get("/api/session").status, 200);
        let home = body(&get("/api/home"));
        assert_eq!(home["prompt_proposals"], json!([]));
        let over = get(TARGET);
        assert_eq!(over.status, 503);
        assert_eq!(body(&over)["refusal"]["code"], "busy");
        for _ in 0..MAX_MEETING_READS {
            answer_now.send(()).unwrap();
        }
        for held in pending {
            assert_eq!(held.join().unwrap(), 200);
        }
    });
    answer_now.send(()).unwrap();
    assert_eq!(get(TARGET).status, 200, "the calendar is read again");
}
