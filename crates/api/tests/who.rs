//! Who the people of the goals and of the day summaries are (ADR-0130 section 4), over a fake
//! plugin host, engine and garden: the ids and names the garden is asked for, the people each
//! answer gives, a person's goals, and the answers without the garden.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::bed::{
    Bed, Received, asked, bed_with, body, endless_daemon, fake_daemon, send, sign_in, silent_daemon,
};
use serde_json::{Value, json};

const SUMMARY: &str = "/api/days/2026-12-16/summary";

/// What starts a garden at its socket, or none configured.
type Start<'a> = Option<&'a dyn Fn(&Path)>;

/// Each id merged away, with the person it was merged into.
type Merges = Arc<Mutex<Vec<(String, String)>>>;

/// The goal `id` of the list, linked to the ids `people` when they were looked for.
fn goal(id: i64, people: Option<&[&str]>) -> Value {
    let mut goal = json!({"id": id, "state": "open", "gist": "a synthetic goal",
        "done_when": "it is done", "created_at": 1_799_000_000,
        "last": {"id": id, "aim": id, "at": 0, "text": "it began", "source": "chat:turn:synthetic"}});
    if let Some(people) = people {
        goal["people"] = json!(people);
    }
    goal
}

/// The goals the host keeps, newest first.
fn kept() -> Vec<Value> {
    vec![
        goal(9, Some(&["bob-old", "bob-sample", "cy-example"])),
        goal(8, Some(&["acme", "ghost", "owner"])),
        goal(7, Some(&[])),
        goal(6, None),
        goal(5, Some(&["bob-old"])),
        goal(4, Some(&["old-000", "old-249"])),
        goal(3, Some(&["old-249"])),
    ]
}

/// Draft goals linked to 201 ids in all, one of them in every goal.
fn crowd() -> Vec<Value> {
    (0..20)
        .map(|n| {
            let ids: Vec<String> = (n * 10..n * 10 + 10)
                .map(|i| format!("crowd-{i:03}"))
                .collect();
            let mut linked: Vec<&str> = ids.iter().map(String::as_str).collect();
            linked.push("cy-example");
            goal(120 - n, Some(&linked))
        })
        .collect()
}

fn refused(code: &str) -> Value {
    let message = format!("a synthetic {code}");
    json!({"ok": false, "refusal": {"code": code, "message": message}})
}

/// The host's answer about goals; it refuses the state `someday` and more than 200 ids.
fn host(request: &Value) -> Value {
    if request["op"] == "aim_get" {
        let found = kept().into_iter().find(|goal| goal["id"] == request["aim"]);
        return found.map_or_else(
            || refused("not_found"),
            |mut goal| {
                let last = goal.as_object_mut().unwrap().remove("last").unwrap();
                goal["journal"] = json!([last]);
                json!({"ok": true, "result": goal})
            },
        );
    }
    let mut goals = match request["state"].as_str() {
        None => kept(),
        Some("draft") => crowd(),
        Some(_) => return refused("invalid"),
    };
    if let Some(ids) = request["people"].as_array() {
        if ids.len() > 200 {
            return refused("invalid");
        }
        goals.retain(|goal| {
            let linked = goal["people"].as_array();
            linked.is_some_and(|linked| linked.iter().any(|id| ids.contains(id)))
        });
    }
    json!({"ok": true, "result": {"aims": goals, "cut": false}})
}

/// The name of the live person `id`.
fn name_of(id: &str) -> Option<&str> {
    match id {
        "bob-sample" => Some("Bob Sample"),
        "cy-example" => Some("Cy Example"),
        "owner" => Some("Ada Example"),
        _ => id.starts_with("crowd-").then_some(id),
    }
}

/// C7 `people_now` for `ids` while `merges` stand.
fn people_now(ids: &[Value], merges: &[(String, String)]) -> Value {
    let mut people = Vec::<Value>::new();
    let mut answers = Vec::new();
    for id in ids {
        let id = id.as_str().unwrap();
        let into = merges.iter().find(|(from, _)| from == id);
        let live = into.map_or(id, |(_, into)| into.as_str());
        let Some(name) = name_of(live) else {
            let status = if live == "acme" {
                "not_person"
            } else {
                "unknown"
            };
            answers.push(json!({"status": status}));
            continue;
        };
        answers.push(json!({"status": "person", "entity": live}));
        if people.iter().all(|person| person["entity"] != live) {
            let of_them = merges.iter().filter(|(_, into)| into == live);
            let from: Vec<&String> = of_them.map(|(from, _)| from).collect();
            people.push(
                json!({"entity": live, "name": name, "owner": live == "owner", "merged": from}),
            );
        }
    }
    json!({"answers": answers, "people": people})
}

/// C7 `people_named` for `names`.
fn people_named(names: &[Value]) -> Value {
    let answers: Vec<Value> = names
        .iter()
        .map(|name| match name.as_str().unwrap() {
            "Bob" | "Bob Sample" => known("bob-sample"),
            "Ada" => known("owner"),
            "Sam" => json!({"status": "ambiguous"}),
            _ => json!({"status": "unknown"}),
        })
        .collect();
    json!({"answers": answers})
}

fn known(id: &str) -> Value {
    let person = json!({"entity": id, "name": name_of(id), "owner": id == "owner"});
    json!({"status": "known", "person": person})
}

/// The summary the engine keeps, with a name of each kind and one person under two names.
fn summary() -> Value {
    let named = ["Bob", "Sam", "Nobody", "Ada", "Bob Sample", "Bob"]
        .map(|name| json!({"name": name, "note": "met"}));
    json!({"day": "2026-12-16", "state": "ready", "summary": {
        "text": "A synthetic day.", "events": [], "people": named, "sources": ["mail"],
        "generated_at": 1_799_990_000, "model": "qb/small"}})
}

/// A signed-in bed of the zone UTC with a host and an engine that answer, and what `garden` starts
/// at the garden's socket; without `garden` none is configured.
fn bed(garden: Start<'_>) -> (Bed, String) {
    let bed = bed_with(Some(host), |settings| {
        settings.timezone = Some("UTC".to_owned());
        settings.engine = Some(settings.state.with_file_name("engine.sock"));
        settings.garden = garden.map(|_| settings.state.with_file_name("garden.sock"));
    });
    fake_daemon(&bed.dir.0.join("engine.sock"), |line, _| match line {
        "POST /v1/day_summary HTTP/1.1" => ("200 OK", summary()),
        line => panic!("unexpected request {line}"),
    });
    if let Some(garden) = garden {
        garden(&bed.dir.0.join("garden.sock"));
    }
    let cookie = sign_in(&bed);
    (bed, cookie)
}

/// A bed whose garden knows the people of [`name_of`], what it received, and its merges.
fn bed_of_people() -> (Bed, String, Received, Merges) {
    let merges = Merges::default();
    let seen = Mutex::new(None);
    let (bed, cookie) = bed(Some(&|socket: &Path| {
        let standing = Arc::clone(&merges);
        let received = fake_daemon(socket, move |line, input| match line {
            "POST /v1/people_now HTTP/1.1" => {
                let ids = input["entities"].as_array().unwrap();
                ("200 OK", people_now(ids, &standing.lock().unwrap()))
            }
            "POST /v1/people_named HTTP/1.1" => {
                ("200 OK", people_named(input["names"].as_array().unwrap()))
            }
            line => panic!("unexpected request {line}"),
        });
        *seen.lock().unwrap() = Some(received);
    }));
    let received = seen.into_inner().unwrap().unwrap();
    (bed, cookie, received, merges)
}

/// The `200` body of `target`.
fn get(bed: &Bed, cookie: &str, target: &str) -> Value {
    let answer = send(bed, cookie, "GET", target, "");
    let given = body(&answer);
    assert_eq!(answer.status, 200, "{target}: {given}");
    given
}

fn merge(from: &str, into: &str) -> (String, String) {
    (from.to_owned(), into.to_owned())
}

fn bob() -> Value {
    json!({"entity": "bob-sample", "name": "Bob Sample"})
}

fn cy() -> Value {
    json!({"entity": "cy-example", "name": "Cy Example"})
}

/// The ids of the goals of a list.
fn ids(list: &Value) -> Vec<i64> {
    let goals = list["aims"].as_array().unwrap();
    goals
        .iter()
        .map(|goal| goal["id"].as_i64().unwrap())
        .collect()
}

/// The goals of [`kept`] as the list gives them, without `people_now`.
fn kept_with_times() -> Value {
    let mut goals = kept();
    for goal in &mut goals {
        goal["last"]["at_local"] = json!("1970-01-01 00:00");
    }
    json!({"aims": goals, "cut": false})
}

#[test]
fn a_goal_gives_its_people_as_they_are_now_each_once_and_keeps_every_field() {
    let (bed, cookie, received, merges) = bed_of_people();
    merges.lock().unwrap().push(merge("bob-old", "bob-sample"));

    let mut shown = kept_with_times();
    let now = [
        (0_usize, json!([bob(), cy()])),
        (1, json!([])),
        (2, json!([])),
        (4, json!([bob()])),
        (5, json!([])),
        (6, json!([])),
    ];
    for (at, people) in now {
        shown["aims"][at]["people_now"] = people;
    }
    assert_eq!(get(&bed, &cookie, "/api/goals"), shown);
    let once = json!({"entities":
        ["acme", "bob-old", "bob-sample", "cy-example", "ghost", "old-000", "old-249", "owner"]});
    let line = "POST /v1/people_now HTTP/1.1".to_owned();
    assert_eq!(asked(&received), [(line, once)]);

    let mut whole = goal(9, Some(&["bob-old", "bob-sample", "cy-example"]));
    let mut entry = whole.as_object_mut().unwrap().remove("last").unwrap();
    entry["at_local"] = json!("1970-01-01 00:00");
    whole["journal"] = json!([entry]);
    whole["people_now"] = json!([bob(), cy()]);
    assert_eq!(get(&bed, &cookie, "/api/goals/9"), whole);
    let never = get(&bed, &cookie, "/api/goals/6");
    assert_eq!(never.get("people_now"), None, "never looked for");
    assert_eq!(get(&bed, &cookie, "/api/goals/7")["people_now"], json!([]));
}

#[test]
fn the_ids_of_a_whole_list_are_asked_together_in_as_few_calls_as_fit() {
    let (bed, cookie, received, _) = bed_of_people();
    let list = get(&bed, &cookie, "/api/goals?state=draft");
    for goal in list["aims"].as_array().unwrap() {
        assert_eq!(goal["people_now"].as_array().unwrap().len(), 11);
    }
    let sizes: Vec<usize> = asked(&received)
        .iter()
        .map(|(_, input)| input["entities"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, [200, 1]);
}

#[test]
fn a_persons_goals_follow_a_merge_and_its_undo_without_a_write() {
    let (bed, cookie, _, merges) = bed_of_people();
    let goals_of = |id: &str| ids(&get(&bed, &cookie, &format!("/api/people/{id}/goals")));
    assert_eq!(goals_of("bob-sample"), [9]);

    merges.lock().unwrap().push(merge("bob-old", "bob-sample"));
    assert_eq!(goals_of("bob-sample"), [9, 5]);
    assert_eq!(
        goals_of("bob-old"),
        [9, 5],
        "asked for by the id merged away"
    );
    let list = get(&bed, &cookie, "/api/people/bob-sample/goals");
    let mut shown = kept_with_times();
    shown["aims"][0]["people_now"] = json!([bob(), cy()]);
    shown["aims"][4]["people_now"] = json!([bob()]);
    let expected = json!([shown["aims"][0], shown["aims"][4]]);
    assert_eq!(list, json!({"aims": expected, "cut": false}));

    merges.lock().unwrap().clear();
    assert_eq!(goals_of("bob-sample"), [9]);
    let ops: BTreeSet<String> = asked(&bed.seen)
        .iter()
        .map(|request| request["op"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ops, BTreeSet::from(["aims_heads".to_owned()]));
}

#[test]
fn a_person_of_more_than_200_ids_has_each_goal_once() {
    let (bed, cookie, received, merges) = bed_of_people();
    let mut old: Vec<_> = (0..250)
        .map(|n| merge(&format!("old-{n:03}"), "bob-sample"))
        .collect();
    // No goal can keep an id this long, and the host refuses a request that has one.
    old.push(merge(&"x".repeat(201), "bob-sample"));
    merges.lock().unwrap().extend(old);

    let list = get(&bed, &cookie, "/api/people/bob-sample/goals");
    assert_eq!(ids(&list), [9, 4, 3]);
    let requests = asked(&bed.seen);
    let sizes: Vec<usize> = requests
        .iter()
        .map(|request| request["people"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, [200, 51]);
    let second = json!({"entities": ["bob-old", "cy-example"]});
    assert_eq!(asked(&received)[1].1, second, "only the ids not known yet");
}

#[test]
fn a_persons_goals_are_refused_for_nobody_and_as_the_host_refuses() {
    let (bed, cookie, _, _) = bed_of_people();
    for (target, status, code) in [
        ("/api/people/ghost/goals", 404, "not_found"),
        ("/api/people/acme/goals", 404, "not_found"),
        ("/api/people/bob-sample/goals?state=someday", 400, "invalid"),
    ] {
        let answer = send(&bed, &cookie, "GET", target, "");
        assert_eq!(answer.status, status, "{target}");
        let given = body(&answer);
        assert_eq!(given["refusal"]["code"], code, "{target}");
        assert_eq!(given.as_object().unwrap().len(), 1, "{target}");
    }
    let draft = "/api/people/cy-example/goals?state=draft";
    assert_eq!(ids(&get(&bed, &cookie, draft)).len(), 20);
}

#[test]
fn only_a_name_of_one_known_person_has_an_id_in_a_day_summary() {
    let (bed, cookie, received, _) = bed_of_people();
    let mut shown = summary();
    shown["summary"]["generated_local"] = json!("2027-01-15 05:13");
    for at in [0_usize, 4, 5] {
        shown["summary"]["people"][at]["entity"] = json!("bob-sample");
    }
    assert_eq!(get(&bed, &cookie, SUMMARY), shown);
    let once = json!({"names": ["Ada", "Bob", "Bob Sample", "Nobody", "Sam"]});
    let line = "POST /v1/people_named HTTP/1.1".to_owned();
    assert_eq!(asked(&received), [(line, once)]);
}

/// Checks that the goals and the summary of `bed` are whole, without the people the garden would
/// tell of and with its refusal of `code`, and that a person's goals are refused with `status`.
fn whole_without_the_garden(bed: &Bed, cookie: &str, status: u16, code: &str) {
    let refusal_of = |given: &mut Value| {
        let refusal = given.as_object_mut().unwrap().remove("people_refusal");
        assert_eq!(refusal.unwrap()["code"], code);
    };
    let mut list = get(bed, cookie, "/api/goals");
    refusal_of(&mut list);
    let mut shown = kept_with_times();
    shown["aims"][2]["people_now"] = json!([]);
    assert_eq!(list, shown, "{code}");

    let mut one = get(bed, cookie, "/api/goals/9");
    refusal_of(&mut one);
    assert_eq!(one["people"], kept()[0]["people"], "{code}");
    assert_eq!(one.get("people_now"), None, "{code}");

    let mut day = get(bed, cookie, SUMMARY);
    refusal_of(&mut day);
    let mut stored = summary();
    stored["summary"]["generated_local"] = json!("2027-01-15 05:13");
    assert_eq!(day, stored, "{code}");

    asked(&bed.seen);
    let goals = send(bed, cookie, "GET", "/api/people/bob-sample/goals", "");
    let given = body(&goals);
    assert_eq!(goals.status, status, "{code}");
    assert_eq!(given["refusal"]["code"], code);
    assert_eq!(given.as_object().unwrap().len(), 1, "{code}");
    assert_eq!(asked(&bed.seen), Vec::<Value>::new(), "{code}");
}

#[test]
fn goals_and_summaries_are_whole_however_the_garden_fails() {
    let down = |_: &Path| {};
    let busy = |socket: &Path| {
        let error = json!({"code": "busy", "message": "a synthetic lock"});
        fake_daemon(socket, move |_, _| {
            ("503 Service Unavailable", error.clone())
        });
    };
    let foreign = |socket: &Path| {
        fake_daemon(socket, |_, _| ("200 OK", json!({"unknown": []})));
    };
    let short = |socket: &Path| {
        fake_daemon(socket, |line, _| match line {
            "POST /v1/people_now HTTP/1.1" => ("200 OK", json!({"answers": [], "people": []})),
            _ => ("200 OK", json!({"answers": []})),
        });
    };
    let ways: [(Start<'_>, u16, &str); 6] = [
        (None, 404, "not_configured"),
        (Some(&down), 503, "unavailable"),
        (Some(&silent_daemon), 503, "unavailable"),
        (Some(&busy), 503, "busy"),
        (Some(&foreign), 502, "internal"),
        (Some(&short), 502, "internal"),
    ];
    for (garden, status, code) in ways {
        let (bed, cookie) = bed(garden);
        whole_without_the_garden(&bed, &cookie, status, code);
    }
}

#[test]
fn a_garden_that_never_ends_its_answer_holds_a_page_up_for_a_few_seconds() {
    let (bed, cookie) = bed(Some(&endless_daemon));
    let started = Instant::now();
    thread::scope(|scope| {
        for target in ["/api/goals", "/api/goals/9", SUMMARY] {
            let (bed, cookie) = (&bed, &cookie);
            scope.spawn(move || {
                let given = get(bed, cookie, target);
                let code = &given["people_refusal"]["code"];
                assert_eq!(code, "unavailable", "{target}");
            });
        }
        let goals = send(&bed, &cookie, "GET", "/api/people/bob-sample/goals", "");
        assert_eq!(goals.status, 503);
    });
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn goals_without_people_to_name_do_not_ask_the_garden() {
    let (bed, cookie) = bed(None);
    for target in ["/api/goals/7", "/api/goals/6"] {
        let given = get(&bed, &cookie, target);
        assert_eq!(given.get("people_refusal"), None, "{target}");
    }
}
