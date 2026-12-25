//! `paseka-api`'s routes of the people (ADR-0130 section 4) over a fake garden's C7 socket: each
//! request as the garden receives it, its answer passed through with the wall times and the topics
//! this daemon adds, its refusal passed through, and the requests refused before it is asked.

#![allow(clippy::unwrap_used)]

mod common;

use std::path::PathBuf;

use common::bed::{
    Bed, Received, asked, bed_of, bed_with, body, fake_daemon, request, send, sign_in,
    silent_daemon,
};
use serde_json::{Value, json};

/// Every route: method, target and a body the garden is asked for.
const ROUTES: [(&str, &str, &str); 5] = [
    ("GET", "/api/people", ""),
    ("GET", "/api/people/bob-sample", ""),
    ("GET", "/api/people/bob-sample/facts?part=current", ""),
    ("GET", "/api/people/bob-sample/goals", ""),
    (
        "POST",
        "/api/people/bob-sample/important",
        r#"{"important": true}"#,
    ),
];

/// A page with whole and fractional times and people after it.
fn list() -> Value {
    json!({"people": [
        {"entity": "owner", "name": "Ada Example", "aliases": ["Ada"], "facts": 12,
         "last_fact_at": 1_700_300_000, "important": false, "owner": true},
        {"entity": "bob-sample", "name": "Bob Sample", "aliases": [], "facts": 3,
         "last_fact_at": 1_700_200_000.123_456, "important": true, "owner": false},
    ], "total": 7, "more": true})
}

fn fact(entity: &str) -> Value {
    json!({"fact": "A synthetic person lives in Sampleton.", "entity": entity,
        "valid_from": 1_600_000_000, "source_ref": "msg:42", "score": 0, "fact_id": "f7",
        "kind": "person", "source_kind": "raw", "proof_count": 2})
}

/// The card of `entity`, each list cut.
fn card(entity: &str) -> Value {
    json!({"entity": entity, "name": "A Synthetic Person", "aliases": ["Synth"],
        "aliases_cut": true, "owner": entity == "owner", "important": true,
        "current": 3, "past": 1, "upcoming": 2,
        "attributes": [{"attribute": "city", "fact": fact(entity), "stated_at": 1_610_000_000,
            "unconfirmed": true, "others": ["f3"], "others_cut": true}],
        "attributes_cut": true,
        "contradictions": [{"proposal_id": "p3", "reason": "contradiction",
            "candidate": {"fact": "A synthetic person lives in Exampleville.",
                "entity": "A Synthetic Person", "source_ref": "msg:51", "attribute": "city",
                "source_kind": "agent"},
            "conflicts_with": "f7", "conflicting_fact": "A synthetic person lives in Sampleton.",
            "queued_at": 1_700_000_200}],
        "contradictions_cut": true})
}

fn facts(entity: &str) -> Value {
    json!({"facts": [fact(entity)], "total": 3, "more": true})
}

fn shown_list() -> Value {
    let mut page = list();
    page["people"][0]["last_fact_local"] = json!("2023-11-18 09:33");
    page["people"][1]["last_fact_local"] = json!("2023-11-17 05:46");
    page
}

fn shown_card(entity: &str) -> Value {
    let mut whole = card(entity);
    let city = &mut whole["attributes"][0];
    city["fact"]["valid_from_local"] = json!("2020-09-13 12:26");
    city["stated_local"] = json!("2021-01-07 06:13");
    city["topic"] = json!("main");
    whole["contradictions"][0]["queued_local"] = json!("2023-11-14 22:16");
    whole
}

fn shown_facts(entity: &str) -> Value {
    let mut page = facts(entity);
    page["facts"][0]["valid_from_local"] = json!("2020-09-13 12:26");
    page
}

/// The garden's C7 answer to a request about people.
fn answers(line: &str, input: &Value) -> (&'static str, Value) {
    let entity = || input["entity"].as_str().unwrap();
    let answer = match line {
        "POST /v1/people HTTP/1.1" => list(),
        "POST /v1/person HTTP/1.1" => card(entity()),
        "POST /v1/person_facts HTTP/1.1" => facts(entity()),
        "POST /v1/person_important HTTP/1.1" => {
            json!({"entity": entity(), "important": input["important"]})
        }
        line => panic!("unexpected request {line}"),
    };
    ("200 OK", answer)
}

/// A signed-in bed of the zone UTC whose garden's socket is the second value, with nothing
/// listening there.
fn bed_without_a_garden() -> (Bed, PathBuf, String) {
    let bed = bed_with(None, |settings| {
        settings.garden = Some(settings.state.with_file_name("garden.sock"));
        settings.timezone = Some("UTC".to_owned());
    });
    let socket = bed.dir.0.join("garden.sock");
    let cookie = sign_in(&bed);
    (bed, socket, cookie)
}

/// A signed-in bed whose garden answers with `answer`.
fn bed_of_garden(
    answer: impl Fn(&str, &Value) -> (&'static str, Value) + Send + 'static,
) -> (Bed, Received, String) {
    let (bed, socket, cookie) = bed_without_a_garden();
    let seen = fake_daemon(&socket, answer);
    (bed, seen, cookie)
}

/// The request a fake garden receives for C7 `method` with `input`.
fn received(method: &str, input: Value) -> (String, Value) {
    (format!("POST /v1/{method} HTTP/1.1"), input)
}

/// Checks that every route answers `status` with only a refusal of `code`, and gives its messages.
fn refused_everywhere(bed: &Bed, cookie: &str, status: u16, code: &str) -> Vec<String> {
    ROUTES
        .iter()
        .map(|(method, target, text)| {
            let answer = send(bed, cookie, method, target, text);
            let given = body(&answer);
            assert_eq!(answer.status, status, "{method} {target}: {given}");
            let message = given["refusal"]["message"].as_str().unwrap().to_owned();
            let refusal = json!({"refusal": {"code": code, "message": message}});
            assert_eq!(given, refusal, "{method} {target}");
            message
        })
        .collect()
}

#[test]
fn the_list_passes_through_with_its_filter_and_page() {
    let (bed, seen, cookie) = bed_of_garden(answers);
    let filter = "/api/people?q=%D0%B0%D0%B4%D0%B0+100%25&limit=2&offset=4";
    let filtered = json!({"q": "\u{430}\u{434}\u{430} 100%", "limit": 2, "offset": 4});
    for (target, input) in [("/api/people", json!({})), (filter, filtered)] {
        let page = send(&bed, &cookie, "GET", target, "");
        assert_eq!((page.status, body(&page)), (200, shown_list()), "{target}");
        assert_eq!(asked(&seen), [received("people", input)]);
    }
}

#[test]
fn a_card_passes_through_for_an_id_of_any_script_and_for_the_owner() {
    let (bed, seen, cookie) = bed_of_garden(answers);
    for (segment, id) in [
        ("%D0%B0%D0%B4%D0%B0-1", "\u{430}\u{434}\u{430}-1"),
        ("a%2Fb+c%20d", "a/b+c d"),
        ("owner", "owner"),
    ] {
        let target = format!("/api/people/{segment}");
        let answer = send(&bed, &cookie, "GET", &target, "");
        assert_eq!(
            (answer.status, body(&answer)),
            (200, shown_card(id)),
            "{target}"
        );
        assert_eq!(asked(&seen), [received("person", json!({"entity": id}))]);
    }
}

#[test]
fn each_time_shown_has_its_wall_time_beside_it_and_an_absent_one_none() {
    let summary = json!({"statements": [{"text": "A synthetic person.", "facts": ["f1"]}],
        "written_at": 1_735_689_599.9, "model": "qb/small", "prompt_version": "1"});
    let mut whole = card("bob-sample");
    whole["summary"] = summary.clone();
    whole["attributes"][0]["stated_at"] = json!(-0.5);
    whole["contradictions"][0]["candidate"]["valid_from"] = json!(-86_400);
    let mut page = facts("bob-sample");
    let ended = &mut page["facts"][0];
    ended["valid_from"] = json!(-86_401);
    ended["valid_to"] = json!(-1.5);
    ended["expires_at"] = json!(0);
    let people = json!({"people": [
        {"entity": "bob-sample", "name": "Bob Sample", "aliases": [], "facts": 0,
         "important": false, "owner": false, "summary": summary},
    ], "total": 1, "more": false});

    let mut shown = [people.clone(), whole.clone(), page.clone()];
    shown[0]["people"][0]["summary"]["written_local"] = json!("2024-12-31 23:59");
    shown[1]["summary"]["written_local"] = json!("2024-12-31 23:59");
    let city = &mut shown[1]["attributes"][0];
    city["stated_local"] = json!("1969-12-31 23:59");
    city["fact"]["valid_from_local"] = json!("2020-09-13 12:26");
    city["topic"] = json!("main");
    let queued = &mut shown[1]["contradictions"][0];
    queued["candidate"]["valid_from_local"] = json!("1969-12-31 00:00");
    queued["queued_local"] = json!("2023-11-14 22:16");
    let ended = &mut shown[2]["facts"][0];
    ended["valid_from_local"] = json!("1969-12-30 23:59");
    ended["valid_to_local"] = json!("1969-12-31 23:59");
    ended["expires_local"] = json!("1970-01-01 00:00");

    let (bed, _, cookie) = bed_of_garden(move |line, _| {
        let answer = match line {
            "POST /v1/people HTTP/1.1" => &people,
            "POST /v1/person HTTP/1.1" => &whole,
            _ => &page,
        };
        ("200 OK", answer.clone())
    });
    let targets = [
        "/api/people",
        "/api/people/bob-sample",
        "/api/people/bob-sample/facts?part=past",
    ];
    for (target, expected) in targets.iter().zip(shown) {
        let answer = send(&bed, &cookie, "GET", target, "");
        assert_eq!((answer.status, body(&answer)), (200, expected), "{target}");
    }
}

#[test]
fn each_attribute_of_a_card_has_the_topic_of_its_domain_or_else_of_its_words() {
    let cases = [
        ("birth_date", None, "main"),
        ("Home-City", None, "main"),
        ("passport_number", None, "documents"),
        ("blood_type", None, "health"),
        ("monthly_salary", None, "money"),
        ("favorite_dish", None, "tastes"),
        ("eye_color", None, "other"),
        // `rent`, `city` and `id` stand inside other words.
        ("current_project", None, "other"),
        ("capacity", None, "other"),
        ("video_codec", None, "other"),
        ("insurance_policy", None, "documents"),
        ("national_id", None, "documents"),
        ("driving_licence", None, "documents"),
        ("shoe_size", None, "tastes"),
        ("chronic_condition", None, "health"),
        // A word of many meanings tells nothing by itself.
        ("code_tasks_policy", None, "other"),
        ("return_policy", None, "other"),
        ("policy", None, "other"),
        ("telegram_id", None, "main"),
        ("order_id", None, "other"),
        ("software_license", None, "other"),
        ("server_certificate", None, "other"),
        ("weather_condition", None, "other"),
        ("team_size", None, "other"),
        ("product_vision", None, "other"),
        // Two topics have a word of the name.
        ("doctor_name", None, "health"),
        ("tax_id", None, "documents"),
        ("note", Some("finance"), "money"),
        ("note", Some("transport"), "other"),
        ("passport_number", Some("restaurants"), "tastes"),
        // A domain the garden gained later.
        ("blood_type", Some("astronomy"), "health"),
        ("note", Some("astronomy"), "other"),
    ];
    let attributes = cases.map(|(attribute, domain, _)| {
        let mut item = card("bob-sample")["attributes"][0].clone();
        item["attribute"] = json!(attribute);
        if let Some(domain) = domain {
            item["fact"]["domain"] = json!(domain);
        }
        item
    });
    let (bed, _, cookie) = bed_of_garden(move |_, _| {
        let mut whole = card("bob-sample");
        whole["attributes"] = json!(attributes);
        ("200 OK", whole)
    });
    let answer = body(&send(&bed, &cookie, "GET", "/api/people/bob-sample", ""));
    let marked = answer["attributes"].as_array().unwrap();
    assert_eq!(marked.len(), cases.len());
    for (item, (attribute, domain, topic)) in marked.iter().zip(cases) {
        assert_eq!(item["topic"], topic, "{attribute} of {domain:?}");
    }
}

#[test]
fn each_part_of_the_facts_passes_through_with_its_page() {
    let (bed, seen, cookie) = bed_of_garden(answers);
    let id = "\u{430}\u{434}\u{430}";
    for part in ["current", "past", "upcoming"] {
        for (page, input) in [
            ("", json!({"entity": id, "part": part})),
            (
                "&limit=1&offset=2",
                json!({"entity": id, "part": part, "limit": 1, "offset": 2}),
            ),
        ] {
            let target = format!("/api/people/%D0%B0%D0%B4%D0%B0/facts?part={part}{page}");
            let answer = send(&bed, &cookie, "GET", &target, "");
            assert_eq!(
                (answer.status, body(&answer)),
                (200, shown_facts(id)),
                "{target}"
            );
            assert_eq!(asked(&seen), [received("person_facts", input)]);
        }
    }
}

#[test]
fn the_owner_sets_and_clears_the_important_mark() {
    let (bed, seen, cookie) = bed_of_garden(answers);
    let target = "/api/people/%D0%B0%D0%B4%D0%B0/important";
    for important in [true, false] {
        let mark = json!({"entity": "\u{430}\u{434}\u{430}", "important": important});
        let sent = json!({"important": important}).to_string();
        let answer = send(&bed, &cookie, "POST", target, &sent);
        assert_eq!((answer.status, body(&answer)), (200, mark.clone()));
        assert_eq!(asked(&seen), [received("person_important", mark)]);
    }
}

#[test]
fn a_refusal_of_the_garden_keeps_its_code_and_words_on_every_route() {
    for (line, code, status) in [
        ("404 Not Found", "not_found", 404),
        ("400 Bad Request", "invalid_request", 400),
        ("503 Service Unavailable", "busy", 503),
        ("500 Internal Server Error", "store_failed", 502),
        ("404 Not Found", "unknown_method", 502),
        ("403 Forbidden", "forbidden", 502),
    ] {
        let (bed, _, cookie) = bed_of_garden(move |_, _| {
            let error = json!({"code": code, "message": format!("a synthetic {code}")});
            (line, error)
        });
        let messages = refused_everywhere(&bed, &cookie, status, code);
        assert_eq!(messages, vec![format!("a synthetic {code}"); ROUTES.len()]);
    }
}

#[test]
fn an_answer_that_is_not_c7_is_502_on_every_route() {
    for line in ["200 OK", "500 Internal Server Error"] {
        let (bed, _, cookie) = bed_of_garden(move |_, _| (line, json!({"unknown": []})));
        refused_everywhere(&bed, &cookie, 502, "internal");
    }
}

#[test]
fn without_a_garden_every_route_is_not_configured() {
    let bed = bed_of(None, None);
    let cookie = sign_in(&bed);
    refused_everywhere(&bed, &cookie, 404, "not_configured");
}

#[test]
fn a_garden_that_does_not_answer_is_unavailable_on_every_route() {
    let (bed, socket, cookie) = bed_without_a_garden();
    refused_everywhere(&bed, &cookie, 503, "unavailable");

    silent_daemon(&socket);
    refused_everywhere(&bed, &cookie, 503, "unavailable");
}

#[test]
fn a_query_outside_the_route_is_400_without_the_garden() {
    let (bed, seen, cookie) = bed_of_garden(answers);
    let facts = "/api/people/bob-sample/facts";
    let mut targets = vec![
        "/api/people?q=%D0".to_owned(),
        "/api/people?q=%zz".to_owned(),
        facts.to_owned(),
        format!("{facts}?part="),
        format!("{facts}?part=someday"),
        format!("{facts}?part=Current"),
    ];
    for name in ["limit", "offset"] {
        for value in ["", "ten", "-1", "+1", "1.5", "99999999999999999999"] {
            targets.push(format!("/api/people?{name}={value}"));
            targets.push(format!("{facts}?part=past&{name}={value}"));
        }
    }
    for target in &targets {
        let answer = send(&bed, &cookie, "GET", target, "");
        assert_eq!(answer.status, 400, "{target}");
        assert_eq!(body(&answer)["refusal"]["code"], "invalid", "{target}");
    }
    assert_eq!(asked(&seen), Vec::<(String, Value)>::new());
}

#[test]
fn an_id_that_is_empty_or_does_not_decode_is_404_without_the_garden() {
    let (bed, seen, cookie) = bed_of_garden(answers);
    let mark = r#"{"important": true}"#;
    for id in ["", "%D0", "%zz", "%+5", "%4"] {
        for (method, action, text) in [
            ("GET", "", ""),
            ("GET", "/facts?part=current", ""),
            ("GET", "/goals", ""),
            ("POST", "/important", mark),
        ] {
            let target = format!("/api/people/{id}{action}");
            let answer = send(&bed, &cookie, method, &target, text);
            assert_eq!(answer.status, 404, "{method} {target}");
            assert_eq!(body(&answer)["refusal"]["code"], "not_found", "{target}");
        }
    }
    assert_eq!(asked(&seen), Vec::<(String, Value)>::new());
}

#[test]
fn a_refused_write_does_not_reach_the_garden() {
    let (bed, seen, cookie) = bed_of_garden(answers);
    let target = "/api/people/bob-sample/important";
    for text in [
        "",
        "{}",
        "[]",
        "true",
        r#"{"important": null}"#,
        r#"{"important": "true"}"#,
        r#"{"important": 1}"#,
        r#"{"important": true, "entity": "owner"}"#,
        r#"{"entity": "owner"}"#,
    ] {
        let answer = send(&bed, &cookie, "POST", target, text);
        assert_eq!(answer.status, 400, "{text}");
        assert_eq!(body(&answer)["refusal"]["code"], "invalid", "{text}");
    }
    let session = ("cookie", cookie.as_str());
    let mark = r#"{"important": true}"#;
    for (headers, status) in [
        (vec![], 401),
        (vec![session, ("origin", "https://example.invalid")], 403),
        (vec![session, ("content-type", "text/plain")], 415),
    ] {
        let answer = bed.server.handle(&request("POST", target, &headers, mark));
        assert_eq!(answer.status, status);
    }
    assert_eq!(asked(&seen), Vec::<(String, Value)>::new());
}
