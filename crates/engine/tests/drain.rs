//! The drain of `paseka-engine serve` at a stop (ADR-0170). Through the built binary and its C6
//! socket, its turns on the fake gateway: SIGTERM during a turn lets it end, keeps its outcome
//! and exits 0 within the bound, SIGTERM or SIGINT while idle exits at once, and an inbox event
//! offered during the drain is refused, so it stays with the inbox, and runs once after the
//! restart. Through `paseka_engine::serve::Server` on socketpairs: the bound interrupts an
//! attached turn, and the drain waits for an ended turn's last event to be read and for an
//! inbox turn's delivery to be read by `status`.

#![allow(missing_docs, clippy::unwrap_used)]

mod c6_wire;
mod fake_gateway;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use c6_wire::{
    OWNER, config, connect, ended, events_request, hold_inbox, inject, is_idle, open_inbox, parse,
    post, prompt, read_inbox, read_page, report, report_delivery, request, setup, start,
    turn_events, until_ended,
};
use fake_gateway::{Answer, FakeGateway, Scratch, route, stop, text, text_step, turns, usage};
use paseka_contracts::generated::c4g::StopReason;
use paseka_contracts::generated::c6::{
    Ack, Delivery, Error as WireError, ErrorCode, InboxTurns, InjectResponse, SessionStatus,
    SubmitTurnResponse, TurnEventType, TurnEventsPage, TurnOutcome, TurnReport, TurnState,
};
use paseka_engine::journal::{Journal, Writer};
use paseka_engine::serve::{
    Detach, Drain, Drained, Ending, Input, READ_TIMEOUT, RETRY_AFTER_S, Runner, STOPPING, Server,
};
use paseka_engine::tools::Interrupt;
use rustix::process::Signal;
use serde_json::{Value, json};

/// How long the binary may take to exit once nothing holds its drain: far below the 150 s of
/// the deployed drain.
const EXIT: Duration = Duration::from_secs(10);

/// A turn the fake answers with `reply` once released.
fn held(reply: &str) -> Answer {
    Answer::Held(vec![route(), text(reply), usage(3), stop(StopReason::End)])
}

/// Reads the events of `turn` of `session` with `turn_events` as a channel does, up to its
/// `end`; the types of all its events.
fn read_to_end(socket: &Path, session: &str, turn: &str) -> Vec<TurnEventType> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut types = Vec::new();
    loop {
        let page = turn_events(socket, session, turn, types.len() as u64);
        types.extend(page.events.iter().map(|e| e.r#type));
        if types.last() == Some(&TurnEventType::End) {
            return types;
        }
        assert!(Instant::now() < deadline, "{turn} did not end: {types:?}");
    }
}

/// `role: text` of each journaled message of session `session` in `dir`.
fn journaled(dir: &Scratch, session: u64) -> Vec<String> {
    Journal::open(&dir.path("journal.sqlite3"))
        .unwrap()
        .records(session)
        .unwrap()
        .into_iter()
        .map(|m| {
            format!(
                "{}: {}",
                m.message["role"].as_str().unwrap(),
                m.message["content"][0]["text"].as_str().unwrap_or("-")
            )
        })
        .collect()
}

/// The C6 error of a refused call.
fn refusal(response: &c6_wire::Response) -> WireError {
    assert_eq!(response.status, 500, "{}", response.head);
    serde_json::from_slice(&response.body).unwrap()
}

#[test]
fn sigterm_during_a_turn_lets_it_end_keeps_its_outcome_and_exits_0_within_the_bound() {
    let (fake, dir, mut engine) = setup(vec![held("the answer")]);
    let s = engine.socket.clone();
    let turn = prompt(&s, "chat", "the question");
    assert!(fake.wait_hanging("s1-t1-"));
    // The channel follows the turn past its `start`.
    let follow = connect(&s, &events_request("chat", &turn, 1));

    engine.signal(Signal::TERM);
    assert_eq!(
        engine.stderr_starting("paseka-engine: stopping: "),
        "paseka-engine: stopping: 1 attached and 0 detached turns may run to their end within \
         120 s; 0 queued turns do not start\n"
    );
    let refused = refusal(&post(
        &s,
        "submit_turn",
        &json!({"session": "other", "prompt": "a new turn"}),
    ));
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (ErrorCode::Internal, STOPPING)
    );
    assert_eq!(
        engine.exit_within(Duration::from_millis(300)),
        None,
        "the turn still runs"
    );

    fake.release();
    let page = read_page(follow);
    let events: Vec<(TurnEventType, Option<&str>)> = page
        .events
        .iter()
        .map(|e| (e.r#type, e.text.as_deref()))
        .collect();
    assert_eq!(
        events,
        [
            (TurnEventType::Final, Some("the answer")),
            (TurnEventType::End, None)
        ]
    );
    assert_eq!(page.events[1].outcome, Some(TurnOutcome::Completed));
    let status = engine
        .exit_within(EXIT)
        .expect("exits once the turn was read");
    assert_eq!(status.code(), Some(0));
    assert_eq!(
        engine.stderr_starting("paseka-engine: stopped"),
        "paseka-engine: stopped\n"
    );
    assert_eq!(turns(&fake).len(), 1, "the refused turn never ran");
    assert_eq!(
        journaled(&dir, 1),
        ["user: the question", "assistant: the answer"]
    );
}

#[test]
fn sigterm_or_sigint_while_idle_exits_0_at_once() {
    for signal in [Signal::TERM, Signal::INT] {
        let (_fake, _dir, mut engine) = setup(vec![text_step("hi")]);
        let s = engine.socket.clone();
        let turn = prompt(&s, "chat", "hello");
        // A turn the channel read to its end leaves nothing to wait for.
        assert_eq!(
            read_to_end(&s, "chat", &turn),
            [
                TurnEventType::Start,
                TurnEventType::Final,
                TurnEventType::End
            ]
        );

        let signalled = Instant::now();
        engine.signal(signal);
        let status = engine.exit_within(EXIT).expect("exits");
        let took = signalled.elapsed();
        assert_eq!(status.code(), Some(0), "{signal:?}");
        assert!(took < Duration::from_secs(2), "{signal:?}: {took:?}");
        assert_eq!(
            engine.stderr_starting("paseka-engine: stopping: "),
            "paseka-engine: stopping: 0 attached and 0 detached turns may run to their end \
             within 120 s; 0 queued turns do not start\n"
        );
        assert_eq!(
            engine.stderr_starting("paseka-engine: stopped"),
            "paseka-engine: stopped\n"
        );
    }
}

#[test]
fn an_event_offered_during_the_drain_stays_with_the_inbox_and_runs_once_after_the_restart() {
    let fake = FakeGateway::start(vec![held("done"), text_step("noted")]);
    let dir = Scratch::new();
    let settings = config(&dir.0, fake.socket(), &dir.path("c6.sock"));
    let mut engine = start(&dir.0, &settings);
    let s = engine.socket.clone();
    // The owner session (journal session 1) is free; another session runs a turn.
    let hold = open_inbox(&s);
    let turn = prompt(&s, "chat", "a long task");
    assert!(fake.wait_hanging("s2-t1-"));
    assert!(is_idle(&s).idle);

    engine.signal(Signal::TERM);
    engine.stderr_starting("paseka-engine: stopping: ");
    assert!(!is_idle(&s).idle, "a draining engine is busy for the inbox");
    assert_eq!(
        inject(&s, "e1", 1),
        InjectResponse {
            accepted: false,
            session_id: None,
            retry_after_s: Some(RETRY_AFTER_S),
            turn: None,
        },
        "refused as by a busy owner session, so the inbox retries it later"
    );
    fake.release();
    read_to_end(&s, "chat", &turn);
    assert_eq!(engine.exit_within(EXIT).unwrap().code(), Some(0));
    drop(hold);
    let journal = Journal::open(&dir.path("journal.sqlite3")).unwrap();
    assert_eq!(
        journal.delivery("e1", Duration::from_secs(1)).unwrap(),
        None,
        "the refused offer left no delivery record"
    );
    assert_eq!(journaled(&dir, 1), Vec::<String>::new());
    drop(journal);

    // The inbox claims the event again after its retry delay, with the next attempt.
    let engine = start(&dir.0, &settings);
    let s = engine.socket.clone();
    let hold = hold_inbox(&s, OWNER);
    let accepted = inject(&s, "e1", 2);
    assert!(accepted.accepted, "{accepted:?}");
    let turn = accepted.turn.unwrap();
    assert_eq!(read_inbox(hold).turn.as_ref(), Some(&turn));
    assert_eq!(
        read_to_end(&s, OWNER, &turn),
        [
            TurnEventType::Start,
            TurnEventType::Final,
            TurnEventType::End
        ]
    );
    assert_eq!(
        ended(&s, OWNER, &turn).outcome,
        Some(TurnOutcome::Completed)
    );
    assert!(report_delivery(&s, OWNER, &turn, "sent").ok);
    assert_eq!(report(&s, OWNER, &turn).delivery, Some(Delivery::Sent));
    assert_eq!(turns(&fake).len(), 2);
    assert_eq!(
        journaled(&dir, 1),
        ["user: RESULT of e1.", "assistant: noted"]
    );
}

/// Runs every turn until its interrupt fires, then ends it `interrupted`.
struct Endless;

impl Runner for Endless {
    fn run(&self, _: &Input, interrupt: &Interrupt, _: &Detach, _: &mut dyn FnMut(&str)) -> Ending {
        while !interrupt.is_interrupted() {
            std::thread::sleep(Duration::from_millis(5));
        }
        ending(TurnOutcome::Interrupted)
    }
}

/// Answers every turn at once as completed.
struct Instantly;

impl Runner for Instantly {
    fn run(&self, _: &Input, _: &Interrupt, _: &Detach, _: &mut dyn FnMut(&str)) -> Ending {
        ending(TurnOutcome::Completed)
    }
}

fn ending(outcome: TurnOutcome) -> Ending {
    Ending {
        outcome,
        line: None,
        answer: None,
        reactions: Vec::new(),
        resets_at: None,
        tools_ran: None,
    }
}

/// A server whose turns `runner` runs over a journal in `dir`, for this process's uid.
fn server_with(dir: &Scratch, runner: Arc<dyn Runner>) -> Server {
    let path = dir.path("journal.sqlite3");
    Server::new(
        (
            Writer::open(&path).unwrap(),
            Journal::open_read_only(&path).unwrap(),
        ),
        runner,
        (OWNER.to_owned(), "main".to_owned()),
        rustix::process::geteuid().as_raw(),
        READ_TIMEOUT,
    )
}

/// Sends `sent` on one end of a socketpair that `server` serves; the raw answer.
fn serve_pair(server: &Server, sent: &[u8]) -> Vec<u8> {
    let (mut client, end) = UnixStream::pair().unwrap();
    client.write_all(sent).unwrap();
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut answer = Vec::new();
            client.read_to_end(&mut answer).unwrap();
            answer
        });
        server.serve(&end);
        drop(end);
        reader.join().unwrap()
    })
}

/// The body of the answer `server` gives to `method` with `body`.
fn call(server: &Server, method: &str, body: &Value) -> Vec<u8> {
    parse(&serve_pair(
        server,
        &request(method, body.to_string().as_bytes()),
    ))
    .body
}

/// The report of `turn` of `session` that `server` gives.
fn report_of(server: &Server, session: &str, turn: &str) -> TurnReport {
    let status: SessionStatus = serde_json::from_slice(&call(
        server,
        "status",
        &json!({"session": session, "turn": turn}),
    ))
    .unwrap();
    status.turn.unwrap()
}

/// A turn of `session` with `prompt` submitted to `server`.
fn submitted(server: &Server, session: &str, prompt: &str) -> String {
    let answer: SubmitTurnResponse = serde_json::from_slice(&call(
        server,
        "submit_turn",
        &json!({"session": session, "prompt": prompt}),
    ))
    .unwrap();
    answer.turn.unwrap()
}

#[test]
fn an_attached_turn_still_running_at_the_bound_is_interrupted_and_ends_before_the_drain() {
    let dir = Scratch::new();
    let server = server_with(&dir, Arc::new(Endless));
    let turn = submitted(&server, "chat", "forever");
    let drain = Drain {
        bound: Duration::from_millis(200),
        unwind: Duration::from_secs(5),
        handoff: Duration::ZERO,
        linger: Duration::ZERO,
    };
    let started = Instant::now();
    let drained = server.stopper().drain(&drain);
    let took = started.elapsed();

    assert_eq!(
        drained,
        Drained {
            interrupted: 1,
            cut: 0
        }
    );
    assert!(
        took >= drain.bound && took < drain.bound + drain.unwind,
        "{took:?}"
    );
    let report = report_of(&server, "chat", &turn);
    assert_eq!(
        (report.state, report.outcome),
        (TurnState::Ended, Some(TurnOutcome::Interrupted))
    );
    let refused: WireError = serde_json::from_slice(&call(
        &server,
        "submit_turn",
        &json!({"session": "chat", "prompt": "after the stop"}),
    ))
    .unwrap();
    assert_eq!(refused.message, STOPPING);
}

#[test]
fn the_drain_waits_for_an_ended_turns_last_event_to_be_read() {
    let dir = Scratch::new();
    let server = server_with(&dir, Arc::new(Instantly));
    let turn = submitted(&server, "chat", "hi");
    until_ended(&turn, || report_of(&server, "chat", &turn));
    let drain = Drain {
        bound: Duration::from_secs(10),
        unwind: Duration::from_secs(1),
        handoff: Duration::from_secs(10),
        linger: Duration::ZERO,
    };
    let stopper = server.stopper();
    std::thread::scope(|scope| {
        let draining = scope.spawn(|| stopper.drain(&drain));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!draining.is_finished(), "the end of the turn is not read");

        let page: TurnEventsPage = serde_json::from_slice(&call(
            &server,
            "turn_events",
            &json!({"session": "chat", "turn": turn, "after": 0}),
        ))
        .unwrap();
        assert_eq!(
            page.events.last().map(|e| e.r#type),
            Some(TurnEventType::End)
        );
        let read = Instant::now();
        assert_eq!(
            draining.join().unwrap(),
            Drained {
                interrupted: 0,
                cut: 0
            }
        );
        assert!(
            read.elapsed() < Duration::from_secs(5),
            "{:?}",
            read.elapsed()
        );
    });
}

#[test]
fn the_drain_waits_for_an_inbox_turns_delivery_to_be_read_by_status() {
    let dir = Scratch::new();
    let server = server_with(&dir, Arc::new(Instantly));
    call(
        &server,
        "set_route",
        &json!({"session": OWNER, "route": "main"}),
    );
    let (mut channel, end) = UnixStream::pair().unwrap();
    channel
        .write_all(&request(
            "inbox_turns",
            json!({"session": OWNER}).to_string().as_bytes(),
        ))
        .unwrap();
    server.serve(&end);
    drop(end);
    let injected: InjectResponse = serde_json::from_slice(&call(
        &server,
        "inject",
        &json!({"event_id": "e1", "kind": "task_result", "prompt": "RESULT of e1.",
                "lease": "0123abcd", "attempt": 1}),
    ))
    .unwrap();
    let turn = injected.turn.unwrap();
    let mut handed = Vec::new();
    channel.read_to_end(&mut handed).unwrap();
    let handed: InboxTurns = serde_json::from_slice(&parse(&handed).body).unwrap();
    assert_eq!(handed.turn.as_ref(), Some(&turn));
    until_ended(&turn, || report_of(&server, OWNER, &turn));
    let page: TurnEventsPage = serde_json::from_slice(&call(
        &server,
        "turn_events",
        &json!({"session": OWNER, "turn": turn, "after": 0}),
    ))
    .unwrap();
    assert_eq!(
        page.events.last().map(|e| e.r#type),
        Some(TurnEventType::End)
    );
    let drain = Drain {
        bound: Duration::from_secs(10),
        unwind: Duration::from_secs(1),
        handoff: Duration::from_secs(10),
        linger: Duration::ZERO,
    };
    let stopper = server.stopper();
    std::thread::scope(|scope| {
        let draining = scope.spawn(|| stopper.drain(&drain));
        let ack: Ack = serde_json::from_slice(&call(
            &server,
            "report_delivery",
            &json!({"session": OWNER, "turn": turn, "delivery": "sent"}),
        ))
        .unwrap();
        assert!(ack.ok);
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !draining.is_finished(),
            "the channel read the turn, the inbox not yet its delivery"
        );

        assert_eq!(
            report_of(&server, OWNER, &turn).delivery,
            Some(Delivery::Sent)
        );
        let read = Instant::now();
        assert_eq!(
            draining.join().unwrap(),
            Drained {
                interrupted: 0,
                cut: 0
            }
        );
        assert!(
            read.elapsed() < Duration::from_secs(5),
            "{:?}",
            read.elapsed()
        );
    });
}
