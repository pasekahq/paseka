//! The night gardener (ADR-0078) through `night::run` on a scripted gateway, a fake C7 garden
//! that keeps a seedbed and a forget queue in memory, and a fake C10 archive of synthetic
//! history: the seedbed into `seedbed_done`, a malformed answer leaving its batch, the screen
//! dropping candidates about the assistant or an outsider in stages a and c, a batch whose
//! answer hits `max_tokens` split in halves down to one record, the forget
//! queue cleared, three sessions into candidates and forest records with a rerun sending nothing
//! and a rerun of a session replacing its record, a failed session not stopping the walk and
//! retried on later runs until given up, the
//! spend limit stopping a run that the next run resumes, a dry run sending and writing
//! nothing, and the judge of stage d (ADR-0096): hinted facts in calls of whole entities into
//! `reconcile_done` with its counts, a malformed answer leaving its facts, and its own budget;
//! and the merge judge of stage e (ADR-0178): pairs of entities from `merge_take` in calls of
//! `MERGE_BATCH` into `merge_done`, the garden's outcomes counted, a malformed answer leaving its
//! pairs, a budget of its own, its own model label and timeouts, and its dry run; and the merge
//! pass over stage e's walk with its report of every pair, judging only or applying.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;

use std::collections::VecDeque;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fake_gateway::{
    Answer, FakeGateway, Request, STREAM_HEAD, Scratch, chunk, json_bytes, line, route, stop, text,
    usage_of,
};
use paseka_engine::gateway::Client;
use paseka_engine::night::extract::{self, About, Gateway};
use paseka_engine::night::spend::Prices;
use paseka_engine::night::{self, GIVE_UP_AFTER, Options, Pass, PassTotals, Settings, Stage, Stop};
use paseka_engine::wire::c4g::StopReason;
use paseka_engine::wire::{c7, c10};
use serde_json::{Value, json};

/// One seedbed record of the fake garden.
#[derive(Clone)]
struct Seed {
    seq: u64,
    candidate: c7::ProposeRequest,
    done: Option<Vec<c7::ProposeRequest>>,
}

#[derive(Default)]
struct GardenState {
    seeds: Vec<Seed>,
    /// Forget rows: id, fact id, taken.
    queue: Vec<(u64, String, bool)>,
    /// Facts the forget queue closed.
    closed: Vec<String>,
    /// Every `propose` request.
    proposed: Vec<c7::ProposeRequest>,
    /// The facts waiting with their hints for the judge.
    hinted: Vec<c7::ReconcileItem>,
    /// Every `reconcile_done` request.
    judged: Vec<c7::ReconcileDoneRequest>,
    /// The pairs of entities `merge_take` offers until judged.
    pairs: Vec<c7::MergeItem>,
    /// The outcomes `merge_done` gives its items in turn; past them, `merged` for `same` and
    /// `recorded` otherwise.
    merge_outcomes: VecDeque<&'static str>,
    /// Every `merge_done` request.
    merges: Vec<c7::MergeDoneRequest>,
}

fn candidate(fact: &str, source_ref: &str) -> c7::ProposeRequest {
    serde_json::from_value(json!({"fact": fact, "source_ref": source_ref, "source_kind": "owner"}))
        .unwrap()
}

/// A garden whose edge accepts a candidate of confidence 0.6 or more and queues the others.
#[allow(
    clippy::too_many_lines,
    reason = "one responder per C7 method of the fake"
)]
fn fake_garden(state: &Arc<Mutex<GardenState>>) -> FakeGateway {
    let fake = FakeGateway::start(vec![]);
    let edge = |c: &c7::ProposeRequest, n: usize| {
        let accepted = c.confidence.unwrap_or(1.0) >= 0.6;
        json!({"proposal_id": format!("p-{n}"),
            "status": if accepted { "accepted" } else { "queued" },
            "reason": if accepted { Value::Null } else { "low_confidence".into() }})
    };
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/seedbed_take",
        Box::new(move |request| {
            let take: c7::SeedbedTakeRequest = serde_json::from_slice(&request.body).unwrap();
            let after = take
                .after
                .map_or(0, |r| r["seed:".len()..].parse::<u64>().unwrap());
            let state = s.lock().unwrap();
            let records: Vec<Value> = state
                .seeds
                .iter()
                .filter(|r| r.done.is_none() && r.seq > after)
                .take(usize::try_from(take.limit.unwrap_or(50)).unwrap())
                .map(|r| {
                    json!({"ref": format!("seed:{}", r.seq), "candidate": r.candidate,
                        "written_at": 1_700_000_000})
                })
                .collect();
            json_bytes(
                200,
                &serde_json::to_vec(&json!({"records": records})).unwrap(),
            )
        }),
    );
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/seedbed_done",
        Box::new(move |request| {
            let done: c7::SeedbedDoneRequest = serde_json::from_slice(&request.body).unwrap();
            let mut state = s.lock().unwrap();
            let mut items = Vec::new();
            for item in done.items {
                let seq: u64 = item.r#ref["seed:".len()..].parse().unwrap();
                let seed = state.seeds.iter_mut().find(|r| r.seq == seq).unwrap();
                let candidates = item
                    .candidates
                    .clone()
                    .unwrap_or_else(|| vec![seed.candidate.clone()]);
                let outcomes: Vec<Value> = candidates
                    .iter()
                    .enumerate()
                    .map(|(n, c)| edge(c, n))
                    .collect();
                seed.done.get_or_insert(candidates);
                items.push(json!({"ref": item.r#ref, "outcomes": outcomes}));
            }
            json_bytes(200, &serde_json::to_vec(&json!({"items": items})).unwrap())
        }),
    );
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/propose",
        Box::new(move |request| {
            let propose: c7::ProposeRequest = serde_json::from_slice(&request.body).unwrap();
            let mut state = s.lock().unwrap();
            state.proposed.push(propose.clone());
            let existing = state
                .seeds
                .iter()
                .find(|r| r.candidate == propose)
                .map(|r| r.seq);
            let seq = existing.unwrap_or_else(|| {
                let seq = state.seeds.len() as u64 + 1;
                state.seeds.push(Seed {
                    seq,
                    candidate: propose,
                    done: None,
                });
                seq
            });
            let answer = json!({"proposal_id": format!("seed:{seq}"), "status": "seeded"});
            json_bytes(200, &serde_json::to_vec(&answer).unwrap())
        }),
    );
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/reconcile_take",
        Box::new(move |request| {
            let take: c7::ReconcileTakeRequest = serde_json::from_slice(&request.body).unwrap();
            let state = s.lock().unwrap();
            let items: Vec<&c7::ReconcileItem> = state
                .hinted
                .iter()
                .filter(|i| i.seq > take.after.unwrap_or(0))
                .take(usize::try_from(take.limit.unwrap_or(50)).unwrap())
                .collect();
            json_bytes(200, &serde_json::to_vec(&json!({"items": items})).unwrap())
        }),
    );
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/reconcile_done",
        Box::new(move |request| {
            let done: c7::ReconcileDoneRequest = serde_json::from_slice(&request.body).unwrap();
            let mut state = s.lock().unwrap();
            let mut items = Vec::new();
            for item in &done.items {
                state
                    .hinted
                    .retain(|h| h.fact.fact_id.as_deref() != Some(item.fact_id.as_str()));
                let outcomes: Vec<Value> = item
                    .verdicts
                    .iter()
                    .map(|v| {
                        let applied = match v.relation {
                            c7::ReconcileRelation::Duplicate => "merged",
                            c7::ReconcileRelation::Supersedes => "superseded",
                            c7::ReconcileRelation::Contradiction => "contradiction",
                        };
                        json!({"hint": v.hint, "relation": v.relation, "applied": applied,
                            "change_id": 1})
                    })
                    .collect();
                items.push(json!({"fact_id": item.fact_id, "outcomes": outcomes}));
            }
            state.judged.push(done);
            json_bytes(200, &serde_json::to_vec(&json!({"items": items})).unwrap())
        }),
    );
    merge_responders(&fake, state);
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/forget_take",
        Box::new(move |request| {
            let take: c7::ForgetTakeRequest = serde_json::from_slice(&request.body).unwrap();
            let state = s.lock().unwrap();
            let rows: Vec<Value> = state
                .queue
                .iter()
                .filter(|(id, _, taken)| !taken && *id > take.after.unwrap_or(0))
                .map(|(id, fact, _)| {
                    json!({"id": id, "fact_id": fact, "ref": "seed:1", "marked_at": 1,
                        "reason": "wrong", "queued_at": 1})
                })
                .collect();
            json_bytes(200, &serde_json::to_vec(&json!({"rows": rows})).unwrap())
        }),
    );
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/forget_done",
        Box::new(move |request| {
            let done: c7::ForgetDoneRequest = serde_json::from_slice(&request.body).unwrap();
            let mut state = s.lock().unwrap();
            let mut items = Vec::new();
            for id in done.ids {
                let row = state.queue.iter_mut().find(|r| r.0 == id).unwrap();
                let closed = !row.2;
                row.2 = true;
                let fact = row.1.clone();
                if closed {
                    state.closed.push(fact.clone());
                }
                items.push(json!({"id": id, "fact_id": fact, "closed": closed}));
            }
            json_bytes(200, &serde_json::to_vec(&json!({"items": items})).unwrap())
        }),
    );
    fake
}

/// `merge_take` offering the pairs not yet judged, and `merge_done` recording its request and
/// answering each item from the script of outcomes.
fn merge_responders(fake: &FakeGateway, state: &Arc<Mutex<GardenState>>) {
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/merge_take",
        Box::new(move |request| {
            let take: c7::MergeTakeRequest = serde_json::from_slice(&request.body).unwrap();
            let state = s.lock().unwrap();
            let limit = usize::try_from(take.limit.unwrap_or(20)).unwrap();
            let items: Vec<&c7::MergeItem> = state.pairs.iter().take(limit).collect();
            json_bytes(200, &serde_json::to_vec(&json!({"items": items})).unwrap())
        }),
    );
    let s = Arc::clone(state);
    fake.respond(
        "POST /v1/merge_done",
        Box::new(move |request| {
            let done: c7::MergeDoneRequest = serde_json::from_slice(&request.body).unwrap();
            let mut state = s.lock().unwrap();
            let mut items = Vec::new();
            for item in &done.items {
                state
                    .pairs
                    .retain(|p| p.a.entity != item.a || p.b.entity != item.b);
                let outcome = state.merge_outcomes.pop_front().unwrap_or(
                    if item.decision == c7::MergeDecision::Same {
                        "merged"
                    } else {
                        "recorded"
                    },
                );
                let mut answer = json!({"a": item.a, "b": item.b, "outcome": outcome,
                    "superseded": []});
                match outcome {
                    "merged" => {
                        answer["merge_id"] = 1.into();
                        answer["into"] = item.a.clone().into();
                        answer["superseded"] = json!(["f-old"]);
                    }
                    "refused" => answer["why"] = "two birthdays".into(),
                    _ => {}
                }
                items.push(answer);
            }
            state.merges.push(done);
            json_bytes(200, &serde_json::to_vec(&json!({"items": items})).unwrap())
        }),
    );
}

/// An archive serving `entries` of the source `old-runtime` by `seq`, whose forest keeps every
/// `forest_put` and replaces a current record of the same session sharing a link, as the archive
/// does.
fn fake_archive(entries: Vec<c10::Listed>) -> FakeGateway {
    let fake = FakeGateway::start(vec![]);
    let forest: Mutex<Vec<(c10::ForestPutRequest, bool)>> = Mutex::default();
    fake.respond(
        "POST /v1/forest_put",
        Box::new(move |request| {
            let put: c10::ForestPutRequest = serde_json::from_slice(&request.body).unwrap();
            let mut forest = forest.lock().unwrap();
            let mut replaced = Vec::new();
            for (n, (old, current)) in forest.iter_mut().enumerate() {
                let shares = old.links.iter().any(|l| put.links.contains(l));
                if *current && old.session == put.session && shares {
                    *current = false;
                    replaced.push(n as u64 + 1);
                }
            }
            forest.push((put, true));
            let answer = c10::ForestPutResponse {
                id: forest.len() as u64,
                status: c10::PutStatus::Stored,
                replaced: (!replaced.is_empty()).then_some(replaced),
            };
            json_bytes(200, &serde_json::to_vec(&answer).unwrap())
        }),
    );
    fake.respond(
        "POST /v1/list",
        Box::new(move |request| {
            let list: c10::ListRequest = serde_json::from_slice(&request.body).unwrap();
            let after = list.after.unwrap_or(0);
            let limit = usize::try_from(list.limit.unwrap_or(100)).unwrap();
            let rest: Vec<&c10::Listed> = entries
                .iter()
                .filter(|e| list.source == "old-runtime" && e.seq > after)
                .collect();
            let page: Vec<&c10::Listed> = rest.iter().take(limit).copied().collect();
            let answer = json!({"entries": page, "more": rest.len() > limit});
            json_bytes(200, &serde_json::to_vec(&answer).unwrap())
        }),
    );
    fake
}

fn entry(seq: u64, external_id: &str, who: &str, at: f64, text: &str) -> c10::Listed {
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
    }
}

/// Three sessions of two kept messages each, a session row and a tool message.
fn history() -> Vec<c10::Listed> {
    let mut entries = Vec::new();
    let mut seq = 0;
    for s in 1..=3 {
        seq += 1;
        entries.push(entry(seq, &format!("s-{s}"), "system", 0.0, "session row"));
        for (m, who) in [(1, "user"), (2, "tool"), (3, "assistant")] {
            seq += 1;
            let at = f64::from(1_700_000_000 + s * 1_000 + m);
            let text = format!("session {s} message {m}: Ada Example lives in Town {s}.");
            entries.push(entry(seq, &format!("s-{s}/m-{m}"), who, at, &text));
        }
    }
    entries
}

/// A turn answering `answer` with `input` and `output` tokens.
fn turn(answer: &str, input: u64, output: u64) -> Answer {
    Answer::Events(vec![
        route(),
        text(answer),
        usage_of(input, output),
        stop(StopReason::End),
    ])
}

fn history_answer(n: u32) -> String {
    json!({"summary": format!("Session {n}: Ada's town."),
        "candidates": [{"entity": "Ada Example", "kind": "person",
            "fact": format!("Ada Example lives in Town {n}."), "message": 1,
            "attribute": "home_city", "confidence": 0.9, "about": "person"}]})
    .to_string()
}

struct Rig {
    gateway: FakeGateway,
    garden: FakeGateway,
    archive: FakeGateway,
    state: Arc<Mutex<GardenState>>,
    dir: Scratch,
}

impl Rig {
    fn new(script: Vec<Answer>, entries: Vec<c10::Listed>) -> Self {
        let state = Arc::new(Mutex::new(GardenState::default()));
        Self {
            gateway: FakeGateway::start(script),
            garden: fake_garden(&state),
            archive: fake_archive(entries),
            state,
            dir: Scratch::new(),
        }
    }

    fn settings(&self) -> Settings {
        Settings {
            gateway: Some(self.gateway.socket().to_owned()),
            garden: Some(self.garden.socket().to_owned()),
            archive: Some(self.archive.socket().to_owned()),
            state: Some(self.dir.path("night")),
            route: "small".to_owned(),
            max_usd: 1.0,
            prices: Prices::DEFAULT,
            max_prompt_tokens: 60_000,
            max_tokens: 8_192,
            timeout: Duration::from_secs(10),
            seed_batch: 50,
            judge_max_usd: 1.0,
            judge_batch: 25,
            sources: vec!["old-runtime".to_owned()],
            separator: "/".to_owned(),
            roles: vec!["user".to_owned(), "assistant".to_owned()],
            message_chars: 3_000,
        }
    }

    fn run(
        &self,
        settings: &Settings,
        stages: &[Stage],
        limit: Option<u64>,
    ) -> (Stop, night::Totals, Option<PathBuf>) {
        let options = Options {
            dry_run: false,
            stages: stages.to_vec(),
            limit_sessions: limit,
        };
        let mut model = self.model(settings);
        let mut out = Vec::new();
        night::run(settings, &options, Some(&mut model), &mut out)
    }

    fn model(&self, settings: &Settings) -> Gateway {
        Gateway::new(
            Client::new(
                self.gateway.socket(),
                Duration::from_secs(5),
                Duration::from_secs(10),
            ),
            settings.route.clone(),
            settings.max_tokens,
            settings.timeout,
            "test".to_owned(),
        )
    }

    /// A merge pass writing its report to `out`, with what it printed.
    fn pass(
        &self,
        settings: &Settings,
        out: &Path,
        apply: bool,
    ) -> (Result<(Stop, PassTotals), String>, String) {
        let pass = Pass {
            out: out.to_owned(),
            apply,
        };
        let mut model = self.model(settings);
        let mut printed = Vec::new();
        let result = night::merge_pass(settings, &pass, Some(&mut model), &mut printed);
        (result, String::from_utf8(printed).unwrap())
    }

    fn turns(&self) -> usize {
        self.gateway
            .requests()
            .iter()
            .filter(|r| r.target() == "POST /v1/model/turn")
            .count()
    }
}

/// The `forest_put` requests a fake archive received, in order.
fn forest_puts(archive: &FakeGateway) -> Vec<c10::ForestPutRequest> {
    archive
        .requests()
        .iter()
        .filter(|r| r.target() == "POST /v1/forest_put")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

fn report(path: &PathBuf) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn seed(state: &Arc<Mutex<GardenState>>, text: &str, source_ref: &str) {
    let mut state = state.lock().unwrap();
    let seq = state.seeds.len() as u64 + 1;
    state.seeds.push(Seed {
        seq,
        candidate: candidate(text, source_ref),
        done: None,
    });
}

#[test]
fn seedbed_records_go_through_the_model_to_seedbed_done_with_their_evidence() {
    let answer = json!({"records": [
        {"ref": "seed:1", "candidates": [{"entity": "Ada Example", "kind": "person",
            "fact": "Ada Example lives at 9 Sample Road.", "attribute": "address",
            "confidence": 0.9, "about": "person"}]},
        {"ref": "seed:2", "candidates": [{"entity": "Cafe Moss", "kind": "place",
            "fact": "Cafe Moss closes at 18:00.", "confidence": 0.3, "about": "world"}]},
        {"ref": "seed:3", "candidates": []}]})
    .to_string();
    let rig = Rig::new(vec![turn(&answer, 2_000, 300)], Vec::new());
    seed(&rig.state, "Ada lives at 9 Sample Road now.", "c8:11");
    seed(&rig.state, "Cafe Moss closes early.", "c8:12");
    seed(&rig.state, "hello", "c8:13");
    {
        let mut state = rig.state.lock().unwrap();
        let mut secret = candidate("The router password is in the vault.", "c8:14");
        secret.secret_ref = Some("vault:home/router".to_owned());
        secret.entity = Some("Router".to_owned());
        state.seeds.push(Seed {
            seq: 4,
            candidate: secret,
            done: None,
        });
    }
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 1);
    let turn: Value = serde_json::from_slice(&rig.gateway.requests()[0].body).unwrap();
    let prompt = turn["messages"][0]["content"][0]["text"].as_str().unwrap();
    assert!(prompt.contains("seed:1") && prompt.contains("seed:3"));
    assert!(
        !prompt.contains("vault"),
        "a secret pointer never reaches the model"
    );
    assert!(
        turn["system"]
            .as_str()
            .unwrap()
            .contains("other contacts are ordinary facts")
    );
    let state = rig.state.lock().unwrap();
    let first = &state.seeds[0].done.as_ref().unwrap()[0];
    assert_eq!(first.source_ref, "c8:11");
    assert_eq!(first.source_kind, Some(c7::SourceKind::Owner));
    assert_eq!(first.entity.as_deref(), Some("Ada Example"));
    assert_eq!(first.attribute.as_deref(), Some("address"));
    assert_eq!(state.seeds[2].done.as_ref().unwrap().len(), 0);
    assert_eq!(
        state.seeds[3].done.as_ref().unwrap()[0]
            .secret_ref
            .as_deref(),
        Some("vault:home/router")
    );
    assert_eq!(
        (
            totals.taken,
            totals.proposed,
            totals.accepted,
            totals.digest
        ),
        (4, 3, 2, 1)
    );
    assert_eq!((totals.tokens_in, totals.tokens_out), (2_000, 300));
    assert!((totals.usd - (2_000.0 * 1.0 + 300.0 * 5.0) / 1e6).abs() < 1e-12);
    let lines = report(path.as_ref().unwrap());
    assert_eq!(lines.last().unwrap()["type"], "total");
    assert_eq!(lines.last().unwrap()["stop"], "done");
}

/// The regression of seed 9436 of the owner's garden (issue 08445638bb5e8030e296): a line of a
/// 2026-10-19 log section about a contractor vacancy, imported with its file's date 2026-11-22,
/// became an `employer` fact about the owner dated 2026-11-22. The model now sees the record's
/// `source_ref` and its section date and not the file's date, and a fact it leaves undated starts
/// on the section's date.
#[test]
fn a_record_of_a_dated_log_section_keeps_its_section_date_and_the_subject_rule() {
    let section = 1_792_368_000.0; // 2026-10-19
    let file_date = 1_795_305_600.0; // 2026-11-22
    let fixture: c7::ProposeRequest =
        serde_json::from_str(include_str!("fixtures/night/seed-9436.json")).unwrap();
    assert_eq!(fixture.valid_from, Some(file_date));
    let answer = json!({"records": [
        {"ref": "seed:1", "candidates": [{"entity": "Bellingcat", "kind": "event",
            "fact": "Bellingcat offers an AI Engineer contract of 20 or 40 h/week.",
            "confidence": 0.7, "about": "world"}]}]})
    .to_string();
    let rig = Rig::new(vec![turn(&answer, 500, 100)], Vec::new());
    rig.state.lock().unwrap().seeds.push(Seed {
        seq: 1,
        candidate: fixture.clone(),
        done: None,
    });
    let (stop, _, _) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    let turn: Value = serde_json::from_slice(&rig.gateway.requests()[0].body).unwrap();
    let prompt = turn["messages"][0]["content"][0]["text"].as_str().unwrap();
    let line: Value = serde_json::from_str(prompt.lines().next().unwrap()).unwrap();
    assert_eq!(
        line["source_ref"].as_str(),
        Some(fixture.source_ref.as_str())
    );
    assert_eq!(line["section_date"], "2026-10-19");
    assert!(
        line.get("valid_from").is_none(),
        "the file's date never reaches the model as the fact's start: {prompt}"
    );
    let system = turn["system"].as_str().unwrap();
    assert!(system.contains("Keep the subject of the clause each fact comes from"));
    assert!(system.contains("never a current-state fact or an attribute such as employer"));
    let state = rig.state.lock().unwrap();
    let done = &state.seeds[0].done.as_ref().unwrap()[0];
    assert_eq!(done.entity.as_deref(), Some("Bellingcat"));
    assert_eq!(done.source_ref, fixture.source_ref);
    assert_eq!(done.valid_from, Some(section));
    assert_eq!(done.observed_at, Some(section));
}

/// Stage a on one record whose first two answers are `first` and `second`, both malformed: the
/// batch is asked once more, then waits, and the next night's valid answer takes it.
fn a_malformed_pair_leaves_its_batch_for_the_next_night(first: &str, second: &str) {
    let rig = Rig::new(
        vec![
            turn(first, 100, 10),
            turn(second, 100, 10),
            turn(
                &json!({"records": [{"ref": "seed:1", "candidates": []}]}).to_string(),
                100,
                10,
            ),
        ],
        Vec::new(),
    );
    seed(&rig.state, "Ada likes tea.", "c8:1");
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 2);
    assert_eq!((totals.malformed, totals.left, totals.taken), (1, 1, 0));
    assert!(rig.state.lock().unwrap().seeds[0].done.is_none());
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 3);
    assert_eq!((totals.malformed, totals.taken), (0, 1));
    assert!(rig.state.lock().unwrap().seeds[0].done.is_some());
}

#[test]
fn a_malformed_answer_is_asked_once_more_then_its_batch_waits_for_the_next_night() {
    a_malformed_pair_leaves_its_batch_for_the_next_night("not json", "{\"records\": []}");
}

#[test]
fn a_candidate_without_about_or_with_an_unknown_about_is_malformed() {
    let answer = |about: Option<&str>| {
        let mut candidate = json!({"entity": "Ada Example", "kind": "person",
            "fact": "Ada Example likes tea.", "confidence": 0.9});
        if let Some(about) = about {
            candidate["about"] = about.into();
        }
        json!({"records": [{"ref": "seed:1", "candidates": [candidate]}]}).to_string()
    };
    a_malformed_pair_leaves_its_batch_for_the_next_night(&answer(None), &answer(Some("colleague")));
}

/// The rows of `stage` (`seedbed` or `history`) of the synthetic screen fixture: the text a
/// candidate comes from and the candidate the model gives for it, with `about` `owner`, `person`,
/// `world`, `assistant` and `outsider` in this order.
fn about_screen(stage: &str) -> Vec<(String, Value)> {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/night/about-screen.json")).unwrap();
    fixture[stage]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["text"].as_str().unwrap().to_owned(),
                row["candidate"].clone(),
            )
        })
        .collect()
}

/// The example answer of the system prompt of the first turn `gateway` received, the text after
/// its last `using no other keys:` line, once the prompt is checked to define `about`.
fn about_example(gateway: &FakeGateway) -> String {
    let turn: Value = serde_json::from_slice(&gateway.requests()[0].body).unwrap();
    let system = turn["system"].as_str().unwrap();
    assert!(system.contains("about: one of owner, person, world, assistant, outsider"));
    assert!(system.contains("outsider for a person or family the owner only discussed"));
    assert!(system.contains("relatives, age or plans is written on that person's entity"));
    assert!(system.contains("never on the owner's entity"));
    system
        .rsplit_once("using no other keys:\n")
        .unwrap()
        .1
        .to_owned()
}

/// The screen's two counts in `totals` and in the report's `total` line at `path`.
fn assert_screened(totals: &night::Totals, path: Option<&PathBuf>) {
    assert_eq!(
        (totals.screened_assistant, totals.screened_outsider),
        (1, 1)
    );
    let lines = report(path.unwrap());
    let total = lines.last().unwrap();
    assert_eq!(total["type"], "total");
    assert_eq!(total["screened_assistant"], 1);
    assert_eq!(total["screened_outsider"], 1);
}

#[test]
fn stage_a_drops_candidates_about_the_assistant_or_an_outsider_before_the_garden() {
    let rows = about_screen("seedbed");
    let records: Vec<Value> = rows
        .iter()
        .zip(1u32..)
        .map(|((_, c), n)| json!({"ref": format!("seed:{n}"), "candidates": [c]}))
        .collect();
    let answer = json!({ "records": records }).to_string();
    let rig = Rig::new(vec![turn(&answer, 500, 100)], Vec::new());
    for ((text, _), n) in rows.iter().zip(1u32..) {
        seed(&rig.state, text, &format!("c8:{n}"));
    }
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    let example = about_example(&rig.gateway);
    let example = extract::parse_seed(&example, &["seed:1".to_owned()]).unwrap();
    assert_eq!(example[0][0].about, About::Person);
    let state = rig.state.lock().unwrap();
    let done: Vec<Vec<&str>> = state
        .seeds
        .iter()
        .map(|s| {
            s.done
                .as_ref()
                .unwrap()
                .iter()
                .map(|c| c.fact.as_str())
                .collect()
        })
        .collect();
    assert_eq!(
        done,
        vec![
            vec!["The owner runs every Sunday morning."],
            vec!["Ada Example lives in Sample Town."],
            vec!["Cafe Moss serves oat milk."],
            vec![],
            vec![],
        ]
    );
    assert_eq!((totals.taken, totals.proposed), (5, 3));
    assert_screened(&totals, path.as_ref());
}

#[test]
fn stage_c_drops_candidates_about_the_assistant_or_an_outsider_before_propose() {
    let rows = about_screen("history");
    let mut entries = vec![entry(1, "s-1", "system", 0.0, "session row")];
    let mut candidates = Vec::new();
    for ((text, candidate), m) in rows.iter().zip(1u32..) {
        let at = f64::from(1_700_000_000 + m);
        entries.push(entry(
            u64::from(m) + 1,
            &format!("s-1/m-{m}"),
            "user",
            at,
            text,
        ));
        let mut candidate = candidate.clone();
        candidate["message"] = m.into();
        candidates.push(candidate);
    }
    let answer = json!({"summary": "The owner spoke of trains, a colleague's dog and a library.",
        "candidates": candidates})
    .to_string();
    let rig = Rig::new(vec![turn(&answer, 500, 100)], entries);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::History], None);
    assert_eq!(stop, Stop::Done);
    let example = about_example(&rig.gateway);
    let example = extract::parse_history(&example, 3).unwrap();
    assert_eq!(example.candidates[0].about, About::Person);
    let state = rig.state.lock().unwrap();
    let proposed: Vec<&str> = state.proposed.iter().map(|p| p.fact.as_str()).collect();
    assert_eq!(
        proposed,
        [
            "The owner prefers window seats on trains.",
            "Tobin Marsh has a dog called Biscuit.",
            "The Linden Town library opens at 9:00.",
        ]
    );
    assert_eq!((totals.sessions, totals.proposed), (1, 3));
    assert_screened(&totals, path.as_ref());
}

/// The seedbed refs of a turn request's prompt, in order.
fn prompt_refs(request: &Request) -> Vec<String> {
    let turn: Value = serde_json::from_slice(&request.body).unwrap();
    let prompt = turn["messages"][0]["content"][0]["text"].as_str().unwrap();
    prompt
        .split("\"ref\":\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .collect()
}

/// Answers every turn as a model whose answer fits `max_tokens` only when `fits` holds for the
/// refs of its prompt: a `max_tokens` stop with a cut answer otherwise, else one candidate per
/// record. Each call reports `input` input tokens and 10 output tokens.
fn overflow_model(gateway: &FakeGateway, input: u64, fits: fn(&[String]) -> bool) {
    gateway.respond(
        "POST /v1/model/turn",
        Box::new(move |request| {
            let refs = prompt_refs(request);
            let events = if fits(&refs) {
                let records: Vec<Value> = refs
                    .iter()
                    .map(|r| {
                        json!({"ref": r, "candidates": [{"entity": "Ada Example",
                            "kind": "person", "fact": format!("Ada Example noted {r}."),
                            "confidence": 0.9, "about": "person"}]})
                    })
                    .collect();
                vec![
                    route(),
                    text(&json!({ "records": records }).to_string()),
                    usage_of(input, 10),
                    stop(StopReason::End),
                ]
            } else {
                vec![
                    route(),
                    text("{\"records\": [{\"ref\": "),
                    usage_of(input, 10),
                    stop(StopReason::MaxTokens),
                ]
            };
            let mut bytes = STREAM_HEAD.to_vec();
            for event in &events {
                bytes.extend(chunk(&line(event)));
            }
            bytes.extend_from_slice(b"0\r\n\r\n");
            bytes
        }),
    );
}

fn seed_n(rig: &Rig, n: u64) {
    for i in 1..=n {
        seed(
            &rig.state,
            &format!("Note {i} about Ada."),
            &format!("c8:{i}"),
        );
    }
}

/// The `records` of each turn the gateway received, in order.
fn turn_sizes(gateway: &FakeGateway) -> Vec<usize> {
    gateway
        .requests()
        .iter()
        .filter(|r| r.target() == "POST /v1/model/turn")
        .map(|r| prompt_refs(r).len())
        .collect()
}

#[test]
fn a_batch_whose_answer_hits_max_tokens_is_split_in_halves_until_each_fits() {
    let rig = Rig::new(Vec::new(), Vec::new());
    overflow_model(&rig.gateway, 100, |refs| refs.len() <= 2);
    seed_n(&rig, 7);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    // 7 overflows, then 3 (overflows: 1, 2) and 4 (overflows: 2, 2); never the same prompt twice.
    assert_eq!(turn_sizes(&rig.gateway), vec![7, 3, 1, 2, 4, 2, 2]);
    assert_eq!(
        (totals.taken, totals.left, totals.split, totals.malformed),
        (7, 0, 3, 0)
    );
    assert_eq!((totals.proposed, totals.accepted), (7, 7));
    let state = rig.state.lock().unwrap();
    for seed in &state.seeds {
        let done = seed.done.as_ref().unwrap();
        assert_eq!(done.len(), 1);
        assert_eq!(
            done[0].fact,
            format!("Ada Example noted seed:{}.", seed.seq)
        );
    }
    let lines = report(path.as_ref().unwrap());
    let outcomes: Vec<(&str, u64)> = lines
        .iter()
        .filter(|l| l["type"] == "seedbed")
        .map(|l| {
            (
                l["outcome"].as_str().unwrap(),
                l["records"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        outcomes,
        vec![
            ("split", 7),
            ("split", 3),
            ("done", 1),
            ("done", 2),
            ("split", 4),
            ("done", 2),
            ("done", 2)
        ]
    );
    assert_eq!(lines[0]["why"], "the answer hit max_tokens");
    assert_eq!(lines[0]["attempts"], 1);
    assert_eq!(lines.last().unwrap()["split"], 3);
}

#[test]
fn a_single_record_whose_answer_always_hits_max_tokens_is_left() {
    let rig = Rig::new(Vec::new(), Vec::new());
    overflow_model(&rig.gateway, 100, |refs| {
        refs.len() <= 2 && !refs.iter().any(|r| r == "seed:2")
    });
    seed_n(&rig, 3);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    // 3 overflows, then 1 and 2 (with seed:2: overflows, then seed:2 alone once and seed:3).
    assert_eq!(turn_sizes(&rig.gateway), vec![3, 1, 2, 1, 1]);
    assert_eq!(
        (totals.taken, totals.left, totals.split, totals.malformed),
        (2, 1, 2, 1)
    );
    let state = rig.state.lock().unwrap();
    assert!(state.seeds[0].done.is_some());
    assert!(state.seeds[1].done.is_none());
    assert!(state.seeds[2].done.is_some());
    let left: Vec<Value> = report(path.as_ref().unwrap())
        .into_iter()
        .filter(|l| l["outcome"] == "left")
        .collect();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["first"], "seed:2");
    assert_eq!(left[0]["why"], "the answer hit max_tokens");
    assert_eq!(left[0]["attempts"], 1);
    drop(state);
    // The next night sends the left record again, alone.
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!((totals.taken, totals.left), (0, 1));
    assert_eq!(turn_sizes(&rig.gateway).last(), Some(&1));
}

#[test]
fn the_spend_limit_stops_a_split_between_its_halves_and_the_next_run_resumes() {
    let rig = Rig::new(Vec::new(), Vec::new());
    // Each call costs 0.1 USD of input: the whole batch and its first half fit under 0.15, the
    // second half does not start.
    overflow_model(&rig.gateway, 100_000, |refs| refs.len() <= 2);
    seed_n(&rig, 4);
    let mut settings = rig.settings();
    settings.max_usd = 0.15;
    let (stop, totals, path) = rig.run(&settings, &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::SpendLimit);
    assert_eq!(turn_sizes(&rig.gateway), vec![4, 2]);
    assert_eq!((totals.taken, totals.left, totals.split), (2, 0, 1));
    {
        let state = rig.state.lock().unwrap();
        let done: Vec<bool> = state.seeds.iter().map(|s| s.done.is_some()).collect();
        assert_eq!(done, vec![true, true, false, false]);
    }
    assert_eq!(
        report(path.as_ref().unwrap()).last().unwrap()["stop"],
        "spend_limit"
    );
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::Seedbed], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(turn_sizes(&rig.gateway), vec![4, 2, 2]);
    assert_eq!((totals.taken, totals.left), (2, 0));
    assert!(
        rig.state
            .lock()
            .unwrap()
            .seeds
            .iter()
            .all(|s| s.done.is_some())
    );
}

#[test]
fn the_forget_queue_is_cleared_without_a_model() {
    let rig = Rig::new(Vec::new(), Vec::new());
    rig.state.lock().unwrap().queue = vec![
        (1, "f-1".to_owned(), false),
        (2, "f-2".to_owned(), false),
        (3, "f-3".to_owned(), true),
    ];
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::Forget], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!((totals.forget_rows, totals.cleared), (2, 2));
    assert_eq!(rig.state.lock().unwrap().closed, ["f-1", "f-2"]);
    assert_eq!(rig.turns(), 0);
}

#[test]
fn three_sessions_become_candidates_and_summaries_and_a_rerun_sends_nothing() {
    let rig = Rig::new(
        (1..=3).map(|n| turn(&history_answer(n), 500, 80)).collect(),
        history(),
    );
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::History], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 3);
    assert_eq!((totals.sessions, totals.messages), (3, 6));
    let requests = rig.gateway.requests();
    let first: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let transcript = first["messages"][0]["content"][0]["text"].as_str().unwrap();
    assert!(transcript.contains("[1] 2023-11-14 22:30 user: session 1 message 1"));
    assert!(transcript.contains("[2] 2023-11-14 22:30 assistant: session 1 message 3"));
    assert!(!transcript.contains("message 2"), "tool output is left out");
    let state = rig.state.lock().unwrap();
    assert_eq!(state.proposed.len(), 3);
    assert_eq!(state.proposed[0].source_ref, format!("archive:{:064x}", 2));
    assert_eq!(state.proposed[0].source_kind, Some(c7::SourceKind::Raw));
    assert_eq!(state.proposed[0].observed_at, Some(1_700_001_001.0));
    assert!(
        state.seeds.iter().all(|s| s.done.is_some()),
        "the edge decided them"
    );
    drop(state);
    assert_eq!(totals.accepted, 3);
    let sessions: Vec<Value> = report(path.as_ref().unwrap())
        .into_iter()
        .filter(|l| l["type"] == "session")
        .collect();
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0]["forest"], 1);
    assert_eq!(sessions[0]["forest_status"], "stored");
    assert_eq!(sessions[0]["from"], "2023-11-14T22:30:01Z");
    assert_eq!(sessions[0]["to"], "2023-11-14T22:30:03Z");
    let puts = forest_puts(&rig.archive);
    assert_eq!(puts.len(), 3);
    let run = path
        .as_ref()
        .unwrap()
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        puts[0],
        c10::ForestPutRequest {
            source: "old-runtime".to_owned(),
            session: "s-1".to_owned(),
            text: "Session 1: Ada's town.".to_owned(),
            from: Some(1_700_001_001.0),
            to: Some(1_700_001_003.0),
            links: [2, 4]
                .iter()
                .map(|&seq| c10::ForestLink {
                    seq,
                    id: format!("{seq:064x}"),
                })
                .collect(),
            producer: c10::Producer {
                run,
                route: "small".to_owned(),
            },
        }
    );
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::History], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 3, "a rerun sends nothing new");
    assert_eq!(totals.sessions, 0);
}

#[test]
fn the_spend_limit_stops_a_run_mid_way_and_the_next_run_resumes() {
    let rig = Rig::new(
        (1..=3)
            .map(|n| turn(&history_answer(n), 100_000, 10_000))
            .collect(),
        history(),
    );
    let mut settings = rig.settings();
    // One call costs 0.1 + 0.05 USD: the second call's estimated input still fits under 0.2,
    // the third does not start once 0.3 is spent.
    settings.max_usd = 0.2;
    let (stop, totals, path) = rig.run(&settings, &[Stage::History], None);
    assert_eq!(stop, Stop::SpendLimit);
    assert_eq!(rig.turns(), 2);
    assert_eq!(totals.sessions, 2);
    assert!(totals.usd >= 0.2);
    assert_eq!(
        report(path.as_ref().unwrap()).last().unwrap()["stop"],
        "spend_limit"
    );
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::History], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 3);
    assert_eq!(totals.sessions, 1);
    let last: Value = serde_json::from_slice(&rig.gateway.requests()[2].body).unwrap();
    assert!(
        last["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Session: s-3")
    );
}

#[test]
fn limit_sessions_ends_the_history_after_n_sessions() {
    let rig = Rig::new(
        (1..=3).map(|n| turn(&history_answer(n), 100, 10)).collect(),
        history(),
    );
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::History], Some(1));
    assert_eq!(stop, Stop::SessionLimit);
    assert_eq!(totals.sessions, 1);
    assert_eq!(rig.turns(), 1);
}

#[test]
fn a_dry_run_sends_nothing_and_writes_nothing() {
    let rig = Rig::new(Vec::new(), history());
    seed(&rig.state, "Ada likes tea.", "c8:1");
    rig.state.lock().unwrap().queue = vec![(1, "f-1".to_owned(), false)];
    let settings = rig.settings();
    let options = Options {
        dry_run: true,
        stages: vec![Stage::Seedbed, Stage::Forget, Stage::History],
        limit_sessions: None,
    };
    let mut out = Vec::new();
    let (stop, totals, path) = night::run(&settings, &options, None, &mut out);
    assert_eq!(stop, Stop::Done);
    assert_eq!(path, None);
    assert_eq!(totals, night::Totals::default());
    assert!(!settings.state.as_ref().unwrap().exists());
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(
        (lines[0]["stage"].as_str(), lines[0]["items"].as_u64()),
        (Some("b"), Some(1))
    );
    assert_eq!(
        (lines[1]["stage"].as_str(), lines[1]["calls"].as_u64()),
        (Some("a"), Some(1))
    );
    assert_eq!(lines[2]["stage"], "c");
    assert_eq!(lines[2]["sessions"], 3);
    assert_eq!(lines[2]["messages"], 6);
    assert_eq!(lines[2]["calls"], 3);
    assert!(lines[2]["tokens_in"].as_u64().unwrap() > 0);
    assert!(lines[2]["usd"].as_f64().unwrap() > 0.0);
    let state = rig.state.lock().unwrap();
    assert!(state.seeds[0].done.is_none() && !state.queue[0].2 && state.proposed.is_empty());
    drop(state);
    assert_eq!(rig.gateway.requests().len(), 0);
}

#[test]
fn a_session_sent_again_after_a_cursor_reset_replaces_its_forest_record() {
    let rig = Rig::new(
        (1..=4)
            .map(|n| turn(&history_answer(n.min(3)), 100, 10))
            .collect(),
        history(),
    );
    let (stop, _, _) = rig.run(&rig.settings(), &[Stage::History], None);
    assert_eq!(stop, Stop::Done);
    // The owner resets the cursor: the first session is sent again.
    std::fs::remove_file(rig.dir.path("night").join("cursor.json")).unwrap();
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::History], Some(1));
    assert_eq!(stop, Stop::SessionLimit);
    assert_eq!(totals.sessions, 1);
    let puts = forest_puts(&rig.archive);
    assert_eq!(puts.len(), 4);
    assert_eq!(puts[3].session, "s-1");
    assert_eq!(puts[3].links, puts[0].links);
    let line = report(path.as_ref().unwrap())
        .into_iter()
        .find(|l| l["type"] == "session")
        .unwrap();
    assert_eq!(line["forest"], 4);
    assert_eq!(line["forest_replaced"], json!([1]));
}

/// Five sessions of one kept message pair each.
fn five_sessions() -> Vec<c10::Listed> {
    let mut entries = Vec::new();
    let mut seq = 0;
    for s in 1..=5u32 {
        for (m, who) in [(1, "user"), (2, "assistant")] {
            seq += 1;
            let at = f64::from(1_700_000_000 + s * 1_000 + m);
            let text = format!("session {s} message {m}: Ada Example lives in Town {s}.");
            entries.push(entry(seq, &format!("s-{s}/m-{m}"), who, at, &text));
        }
    }
    entries
}

#[test]
fn a_failed_session_does_not_stop_the_walk_and_is_retried_until_given_up() {
    let malformed = || turn("not json", 100, 10);
    let mut script = vec![turn(&history_answer(1), 100, 10), malformed(), malformed()];
    script.extend((3..=5).map(|n| turn(&history_answer(n), 100, 10)));
    for _ in 1..GIVE_UP_AFTER {
        script.extend([malformed(), malformed()]);
    }
    let rig = Rig::new(script, five_sessions());
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::History], None);
    assert_eq!(stop, Stop::DoneWithFailures);
    assert_eq!(rig.turns(), 6);
    assert_eq!(
        (
            totals.sessions,
            totals.malformed,
            totals.waiting,
            totals.given_up
        ),
        (4, 1, 1, 0)
    );
    let sessions: Vec<String> = forest_puts(&rig.archive)
        .into_iter()
        .map(|p| p.session)
        .collect();
    assert_eq!(sessions, ["s-1", "s-3", "s-4", "s-5"]);
    let total = report(path.as_ref().unwrap()).pop().unwrap();
    assert_eq!(
        (&total["stop"], &total["waiting"]),
        (&json!("done_with_failures"), &json!(1))
    );
    let line = totals.line(&stop, 1.0);
    assert!(line.starts_with("paseka-engine night: done_with_failures "));
    assert!(line.contains(" malformed 1 ") && line.contains(" waiting 1 "));

    // The dry run counts the waiting session as one to send again.
    let options = Options {
        dry_run: true,
        stages: vec![Stage::History],
        limit_sessions: None,
    };
    let mut out = Vec::new();
    night::run(&rig.settings(), &options, None, &mut out);
    let dry: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!((&dry["sessions"], &dry["waiting"]), (&json!(1), &json!(1)));

    for run in 2..=GIVE_UP_AFTER {
        let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::History], None);
        assert_eq!(rig.turns(), 6 + 2 * (run as usize - 1));
        assert_eq!((totals.sessions, totals.malformed), (0, 1));
        let session = report(path.as_ref().unwrap())
            .into_iter()
            .find(|l| l["type"] == "session")
            .unwrap();
        assert_eq!(session["session"], "s-2");
        if run < GIVE_UP_AFTER {
            assert_eq!(stop, Stop::DoneWithFailures);
            assert_eq!((totals.waiting, totals.given_up), (1, 0));
            assert_eq!(session["outcome"], "left");
        } else {
            assert_eq!(stop, Stop::Done);
            assert_eq!((totals.waiting, totals.given_up), (0, 1));
            assert_eq!(session["outcome"], "given_up");
        }
    }
    let turns = rig.turns();
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::History], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(
        rig.turns(),
        turns,
        "a rerun after the give-up sends nothing"
    );
    assert_eq!(
        (totals.sessions, totals.malformed, totals.waiting),
        (0, 0, 0)
    );
    assert_eq!(forest_puts(&rig.archive).len(), 4);
}

/// A garden fact as `reconcile_take` gives it.
fn garden_fact(id: &str, text: &str) -> c7::Fact {
    serde_json::from_value(json!({"fact": text, "entity": "ada-example",
        "valid_from": 1_764_115_200, "source_ref": "msg:1", "score": 0, "fact_id": id,
        "source_kind": "owner"}))
    .unwrap()
}

/// Queues `new` with its `hints` (id and text each) for the judge.
fn hinted(
    state: &Arc<Mutex<GardenState>>,
    entity: &str,
    new: (&str, &str),
    hints: &[(&str, &str)],
) {
    let mut state = state.lock().unwrap();
    let seq = state.hinted.len() as u64 + 1;
    state.hinted.push(c7::ReconcileItem {
        seq,
        entity: entity.to_owned(),
        entity_name: format!("{entity} name"),
        fact: garden_fact(new.0, new.1),
        hints: hints.iter().map(|(i, t)| garden_fact(i, t)).collect(),
        basis: c7::HintBasis::Dense,
        embedder: Some("e5".to_owned()),
    });
}

fn three_hinted(rig: &Rig) {
    hinted(
        &rig.state,
        "ada",
        ("f9", "Ada keeps a dog named Biscuit."),
        &[
            ("f1", "Ada has a dog called Biscuit."),
            ("f2", "Ada drinks coffee."),
        ],
    );
    hinted(
        &rig.state,
        "bob",
        ("f10", "Bob drinks only tea."),
        &[("f3", "Bob drinks coffee every morning.")],
    );
    hinted(
        &rig.state,
        "ada",
        ("f11", "Ada plays chess."),
        &[("f2", "Ada drinks coffee.")],
    );
}

fn judge_answer() -> String {
    json!({"items": [
        {"ref": "f9", "verdicts": [{"hint": "f1", "relation": "duplicate"}]},
        {"ref": "f11", "verdicts": [{"hint": "f2", "relation": "compatible"}]},
        {"ref": "f10", "verdicts": [{"hint": "f3", "relation": "contradiction",
            "note": "tea only vs coffee every morning"}]}]})
    .to_string()
}

#[test]
fn the_judge_sends_hinted_facts_by_entity_and_hands_the_verdicts_and_its_counts_back() {
    let rig = Rig::new(vec![turn(&judge_answer(), 1_200, 90)], Vec::new());
    three_hinted(&rig);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Judge], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 1, "one call for the three facts");
    let turn: Value = serde_json::from_slice(&rig.gateway.requests()[0].body).unwrap();
    assert!(
        turn["system"]
            .as_str()
            .unwrap()
            .starts_with("You check new facts")
    );
    let prompt = turn["messages"][0]["content"][0]["text"].as_str().unwrap();
    let firsts: Vec<String> = prompt
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            v.as_object().unwrap().keys().next().unwrap().clone()
        })
        .collect();
    assert_eq!(
        firsts,
        [
            "entity", "earlier", "earlier", "new", "new", "entity", "earlier", "new"
        ],
        "ada's facts together, each earlier fact once"
    );
    let state = rig.state.lock().unwrap();
    assert_eq!(state.judged.len(), 1);
    let done = &state.judged[0];
    assert_eq!(done.judge, "model-a judge-v3");
    let verdicts: Vec<(&str, usize)> = done
        .items
        .iter()
        .map(|i| (i.fact_id.as_str(), i.verdicts.len()))
        .collect();
    assert_eq!(verdicts, [("f9", 1), ("f11", 0), ("f10", 1)], "by entity");
    assert_eq!(
        done.items[2].verdicts[0].note.as_deref(),
        Some("tea only vs coffee every morning")
    );
    let counts = done.stats.as_ref().unwrap();
    assert_eq!(
        (counts.calls, counts.tokens_in, counts.tokens_out),
        (Some(1), Some(1_200), Some(90))
    );
    assert_eq!(state.hinted.len(), 0);
    assert_eq!(
        (totals.judged, totals.merged, totals.contradictions),
        (3, 1, 1)
    );
    assert!(totals.judge_usd > 0.0);
    assert!((totals.judge_usd - totals.usd).abs() < 1e-12);
    let lines = report(path.as_ref().unwrap());
    let judge = lines.iter().find(|l| l["type"] == "judge").unwrap();
    assert_eq!(judge["outcome"], "done");
    assert_eq!(judge["facts"], 3);
    assert!(
        !lines.iter().any(|l| l.to_string().contains("Biscuit")),
        "the report holds counts, no fact text"
    );
}

#[test]
fn a_malformed_judge_answer_leaves_its_facts_and_counts_the_failure() {
    let rig = Rig::new(
        vec![turn("no json", 100, 10), turn("{\"items\": []}", 100, 10)],
        Vec::new(),
    );
    three_hinted(&rig);
    let (stop, totals, _) = rig.run(&rig.settings(), &[Stage::Judge], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 2);
    assert_eq!((totals.judged, totals.judge_failures), (0, 1));
    let state = rig.state.lock().unwrap();
    assert_eq!(state.hinted.len(), 3, "the facts wait for the next night");
    assert_eq!(state.judged.len(), 1, "only the counts were sent");
    assert_eq!(state.judged[0].items, []);
    let counts = state.judged[0].stats.as_ref().unwrap();
    assert_eq!((counts.calls, counts.failures), (Some(2), Some(1)));
}

/// One verdict naming a hint that is not its fact's own (here another entity's, shown in the
/// same call) leaves only that fact waiting, with none of its verdicts sent; the answer is not
/// asked again and the other facts are judged. The object is read out of the prose around it.
#[test]
fn a_stray_verdict_leaves_only_its_fact_waiting_and_is_counted() {
    let answer = json!({"items": [
        {"ref": "f9", "verdicts": [{"hint": "f1", "relation": "duplicate"}]},
        {"ref": "f11", "verdicts": [{"hint": "f2", "relation": "compatible"},
            {"hint": "f3", "relation": "supersedes"}]},
        {"ref": "f10", "verdicts": [{"hint": "f3", "relation": "contradiction",
            "note": "tea only vs coffee every morning"}]}]});
    let text = format!("Here is the result:\n```json\n{answer}\n```");
    let rig = Rig::new(vec![turn(&text, 1_200, 90)], Vec::new());
    three_hinted(&rig);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Judge], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 1, "a partly decided answer is not asked again");
    assert_eq!(
        (totals.judged, totals.judge_dropped, totals.judge_failures),
        (2, 1, 0)
    );
    let state = rig.state.lock().unwrap();
    let sent: Vec<&str> = state.judged[0]
        .items
        .iter()
        .map(|i| i.fact_id.as_str())
        .collect();
    assert_eq!(sent, ["f9", "f10"], "nothing of f11 is applied");
    let waiting: Vec<_> = state
        .hinted
        .iter()
        .map(|h| h.fact.fact_id.clone())
        .collect();
    assert_eq!(
        waiting,
        [Some("f11".to_owned())],
        "f11 waits for the next night"
    );
    let lines = report(path.as_ref().unwrap());
    let judge = lines.iter().find(|l| l["type"] == "judge").unwrap();
    assert_eq!(
        (judge["outcome"].as_str(), judge["dropped"].as_u64()),
        (Some("done"), Some(1))
    );
    let total = lines.iter().find(|l| l["type"] == "total").unwrap();
    assert_eq!(total["judge_dropped"], 1);
}

/// The judge spends from its own budget: an extraction budget of 0 does not stop it, and a
/// judge budget of 0 leaves every hinted fact for the next night without a call.
#[test]
fn the_judge_has_a_budget_of_its_own() {
    let rig = Rig::new(vec![turn(&judge_answer(), 1_200, 90)], Vec::new());
    three_hinted(&rig);
    seed(&rig.state, "Ada likes tea.", "c8:1");
    let starved = Settings {
        max_usd: 0.0,
        ..rig.settings()
    };
    let (stop, totals, _) = rig.run(&starved, &[Stage::Seedbed, Stage::Judge], None);
    assert_eq!(stop, Stop::SpendLimit, "stage a met its limit");
    assert_eq!(totals.taken, 0);
    assert_eq!(totals.judged, 3, "the judge ran on its own budget");

    let rig = Rig::new(vec![], Vec::new());
    three_hinted(&rig);
    let none = Settings {
        judge_max_usd: 0.0,
        ..rig.settings()
    };
    let (stop, totals, _) = rig.run(&none, &[Stage::Judge], None);
    assert_eq!(stop, Stop::SpendLimit);
    assert_eq!((rig.turns(), totals.judged), (0, 0));
    assert_eq!(rig.state.lock().unwrap().hinted.len(), 3);
}

#[test]
fn a_dry_run_estimates_the_judge_and_sends_nothing() {
    let rig = Rig::new(vec![], Vec::new());
    three_hinted(&rig);
    let options = Options {
        dry_run: true,
        stages: vec![Stage::Judge],
        limit_sessions: None,
    };
    let mut out = Vec::new();
    let (stop, _, path) = night::run(&rig.settings(), &options, None, &mut out);
    assert_eq!(stop, Stop::Done);
    assert_eq!(path, None);
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(line["stage"], "d");
    assert_eq!(
        (line["items"].as_u64(), line["calls"].as_u64()),
        (Some(3), Some(1))
    );
    assert_eq!(rig.turns(), 0);
    assert_eq!(rig.state.lock().unwrap().judged.len(), 0);
}

/// The judge's prompt lines are the ones `ci/judge_eval.py` renders for the judge eval: both
/// sides are checked against the same golden file, so the eval scores the prompt the night
/// sends (ADR-0096).
#[test]
fn the_judge_prompt_matches_the_eval_runners_golden_file() {
    let at = |date: &str| match date {
        "earlier" => 1_740_787_200.0,
        _ => 1_795_132_800.0,
    };
    let fact = |id: &str, text: &str, side: &str, entity: &str| -> c7::Fact {
        serde_json::from_value(
            json!({"fact": text, "entity": entity, "valid_from": at(side),
            "source_ref": "msg:1", "score": 0, "fact_id": id,
            "source_kind": if side == "earlier" { "owner" } else { "raw" }}),
        )
        .unwrap()
    };
    let item = |seq: u64, entity: &str, name: &str, new: (&str, &str), hints: &[(&str, &str)]| {
        c7::ReconcileItem {
            seq,
            entity: entity.to_owned(),
            entity_name: name.to_owned(),
            fact: fact(new.0, new.1, "new", entity),
            hints: hints
                .iter()
                .map(|(i, t)| fact(i, t, "earlier", entity))
                .collect(),
            basis: c7::HintBasis::Dense,
            embedder: None,
        }
    };
    let mut items = [
        item(
            1,
            "ada",
            "Ada Example",
            ("f9", "Ada keeps a dog named Biscuit."),
            &[
                ("f1", "Ada has a dog called Biscuit."),
                ("f2", "Ада пьёт кофе."),
            ],
        ),
        item(
            2,
            "bob",
            "Bob Example",
            ("f10", "Bob drinks only tea."),
            &[("f3", "Bob drinks coffee every morning.")],
        ),
        item(
            3,
            "ada",
            "Ada Example",
            ("f11", "Ada plays chess."),
            &[("f2", "Ада пьёт кофе.")],
        ),
    ];
    let namesake = &mut items[0].hints[0];
    namesake.entity = "a-example".to_owned();
    namesake.source_ref = "chat:7".to_owned();
    namesake.quote = Some("Ada: my dog Biscuit hates the rain.".to_owned());
    let golden = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/judge-prompt.txt"),
    )
    .unwrap();
    let batch: Vec<&c7::ReconcileItem> = items.iter().collect();
    assert_eq!(night::judge::render(&batch), golden);
}

/// One side of a pair: a synthetic person with one fact.
fn merge_side(entity: &str, name: &str, fact: &str) -> Value {
    json!({"entity": entity, "name": name, "aliases": [],
        "facts": [{"fact": fact, "entity": entity, "valid_from": 1_764_115_200,
            "source_ref": "msg:1", "score": 0}]})
}

/// Queues `n` pairs of synthetic people for `merge_take`.
fn pairs(state: &Arc<Mutex<GardenState>>, n: usize) {
    let mut state = state.lock().unwrap();
    for k in 0..n {
        let item = json!({"kind": "person", "signals": ["same_name"],
            "a": merge_side(&format!("pa{k}"), "Ada Example", "Ada Example keeps a dog."),
            "b": merge_side(&format!("pb{k}"), "Ada Exampel", "Ada Exampel walks a dog.")});
        state.pairs.push(serde_json::from_value(item).unwrap());
    }
}

/// An answer deciding the pairs `ids` of a call as `decision`.
fn merge_answer(ids: std::ops::Range<usize>, decision: &str) -> String {
    let items: Vec<Value> = ids
        .map(|id| json!({"pair": id.to_string(), "decision": decision, "reason": "one dog"}))
        .collect();
    json!({"items": items}).to_string()
}

/// The `pair` lines of each model call's prompt.
fn pairs_per_call(gateway: &FakeGateway) -> Vec<usize> {
    gateway
        .requests()
        .iter()
        .filter(|r| r.target() == "POST /v1/model/turn")
        .map(|r| {
            let turn: Value = serde_json::from_slice(&r.body).unwrap();
            let prompt = turn["messages"][0]["content"][0]["text"].as_str().unwrap();
            prompt
                .lines()
                .filter(|l| l.starts_with(r#"{"pair""#))
                .count()
        })
        .collect()
}

#[test]
fn stage_e_sends_pairs_in_calls_of_the_batch_and_hands_every_verdict_to_merge_done() {
    let batch = night::merge_judge::MERGE_BATCH;
    let rig = Rig::new(
        vec![
            turn(&merge_answer(0..batch, "same"), 1_200, 90),
            turn(&merge_answer(batch..batch + 2, "different"), 300, 40),
        ],
        Vec::new(),
    );
    pairs(&rig.state, batch + 2);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Merge], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(pairs_per_call(&rig.gateway), [batch, 2]);
    let turn: Value = serde_json::from_slice(&rig.gateway.requests()[0].body).unwrap();
    assert_eq!(turn["system"], night::merge_judge::MERGE_SYSTEM);
    let targets: Vec<String> = rig.garden.requests().iter().map(Request::target).collect();
    assert!(
        targets
            .iter()
            .all(|t| t == "POST /v1/merge_take" || t == "POST /v1/merge_done"),
        "stage e alone runs no other stage: {targets:?}"
    );
    let state = rig.state.lock().unwrap();
    assert_eq!(state.pairs.len(), 0);
    let sent: Vec<(usize, &str)> = state
        .merges
        .iter()
        .map(|m| (m.items.len(), m.judge.as_str()))
        .collect();
    assert_eq!(sent, [(batch, "model-a merge-v1"), (2, "model-a merge-v1")]);
    let first = &state.merges[0].items[0];
    assert_eq!(
        (first.a.as_str(), first.b.as_str(), first.decision),
        ("pa0", "pb0", c7::MergeDecision::Same)
    );
    assert_eq!(first.reason, "one dog");
    assert_eq!(
        state.merges[1].items[1].decision,
        c7::MergeDecision::Different
    );
    assert_eq!(
        (
            totals.merge_judged,
            totals.merged_entities,
            totals.merge_refused
        ),
        (12, 10, 0)
    );
    assert!(totals.merge_usd > 0.0);
    assert!((totals.merge_usd - totals.usd).abs() < 1e-12);
    assert!(totals.judge_usd.abs() < 1e-12);
    let lines = report(path.as_ref().unwrap());
    let merges: Vec<&Value> = lines.iter().filter(|l| l["type"] == "merge").collect();
    let counts: Vec<(u64, u64, u64)> = merges
        .iter()
        .map(|l| {
            (
                l["pairs"].as_u64().unwrap(),
                l["merged"].as_u64().unwrap(),
                l["recorded"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(counts, [(10, 10, 0), (2, 0, 2)]);
    assert_eq!(merges[0]["tokens_in"], 1_200);
    let total = lines.iter().find(|l| l["type"] == "total").unwrap();
    assert_eq!(
        (
            total["merge_judged"].as_u64(),
            total["merged_entities"].as_u64()
        ),
        (Some(12), Some(10))
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.to_string().contains("Ada") || l.to_string().contains("pa0")),
        "the report holds counts, no names or ids"
    );
}

#[test]
fn stage_e_counts_each_outcome_of_the_garden() {
    let rig = Rig::new(vec![turn(&merge_answer(0..4, "same"), 500, 50)], Vec::new());
    pairs(&rig.state, 4);
    rig.state
        .lock()
        .unwrap()
        .merge_outcomes
        .extend(["merged", "refused", "recorded", "stale"]);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Merge], None);
    assert_eq!(stop, Stop::Done);
    let lines = report(path.as_ref().unwrap());
    let merge = lines.iter().find(|l| l["type"] == "merge").unwrap();
    let field = |key: &str| merge[key].as_u64().unwrap();
    assert_eq!(
        [
            field("merged"),
            field("refused"),
            field("recorded"),
            field("stale"),
            field("superseded"),
            field("dropped"),
        ],
        [1, 1, 1, 1, 1, 0]
    );
    assert_eq!(
        (
            totals.merge_judged,
            totals.merged_entities,
            totals.merge_refused
        ),
        (4, 1, 1)
    );
}

#[test]
fn a_malformed_merge_answer_twice_leaves_its_pairs_and_the_stage_ends() {
    let rig = Rig::new(
        vec![turn("no json", 100, 10), turn(r#"{"items": []}"#, 100, 10)],
        Vec::new(),
    );
    pairs(&rig.state, 2);
    let (stop, totals, path) = rig.run(&rig.settings(), &[Stage::Merge], None);
    assert_eq!(stop, Stop::Done);
    assert_eq!(rig.turns(), 2, "asked once more, then left");
    assert_eq!((totals.merge_judged, totals.merge_failures), (0, 1));
    let state = rig.state.lock().unwrap();
    assert_eq!(state.merges.len(), 0, "no merge_done for undecided pairs");
    assert_eq!(state.pairs.len(), 2, "the pairs wait for the next night");
    let lines = report(path.as_ref().unwrap());
    let merge = lines.iter().find(|l| l["type"] == "merge").unwrap();
    assert_eq!(merge["outcome"], "left");
    let total = lines.iter().find(|l| l["type"] == "total").unwrap();
    assert_eq!(total["merge_failures"], 1);
}

/// Stages d and e each spend from a budget of `night.judge_max_usd`: stage d spending all of
/// its own leaves stage e running, and stage e spending all of its own stops it with
/// `spend_limit` while stage d's spend stays its own.
#[test]
fn stage_e_has_a_budget_apart_from_stage_d() {
    const LIMIT: f64 = 0.01;
    let rig = Rig::new(
        vec![
            turn(&judge_answer(), 20_000, 90),
            turn(&merge_answer(0..2, "same"), 500, 50),
        ],
        Vec::new(),
    );
    three_hinted(&rig);
    pairs(&rig.state, 2);
    let settings = Settings {
        judge_max_usd: LIMIT,
        ..rig.settings()
    };
    let (stop, totals, _) = rig.run(&settings, &[Stage::Judge, Stage::Merge], None);
    assert_eq!(stop, Stop::SpendLimit, "stage d spent its budget");
    assert!(totals.judge_usd >= LIMIT);
    assert_eq!((totals.judged, totals.merge_judged), (3, 2));

    let batch = night::merge_judge::MERGE_BATCH;
    let rig = Rig::new(
        vec![
            turn(&judge_answer(), 1_200, 90),
            turn(&merge_answer(0..batch, "same"), 20_000, 90),
        ],
        Vec::new(),
    );
    three_hinted(&rig);
    pairs(&rig.state, batch + 2);
    let settings = Settings {
        judge_max_usd: LIMIT,
        ..rig.settings()
    };
    let (stop, totals, _) = rig.run(&settings, &[Stage::Judge, Stage::Merge], None);
    assert_eq!(stop, Stop::SpendLimit, "stage e spent its budget");
    assert_eq!(rig.turns(), 2, "the second merge call waits");
    assert_eq!((totals.judged, totals.merge_judged), (3, batch as u64));
    let judge_turn = Prices::DEFAULT.cost(&paseka_engine::wire::c4g::Usage {
        input: 1_200,
        output: 90,
        cache_read: 0,
        cache_write: 0,
    });
    assert!(
        (totals.judge_usd - judge_turn).abs() < 1e-12,
        "stage d's spend is its own"
    );
    assert!(totals.merge_usd >= LIMIT);
    assert_eq!(rig.state.lock().unwrap().pairs.len(), 2);
}

#[test]
fn a_dry_run_of_stage_e_estimates_one_take_and_sends_nothing() {
    let rig = Rig::new(vec![], Vec::new());
    pairs(&rig.state, night::merge_judge::MERGE_BATCH + 2);
    let options = Options {
        dry_run: true,
        stages: vec![Stage::Merge],
        limit_sessions: None,
    };
    let mut out = Vec::new();
    let (stop, _, path) = night::run(&rig.settings(), &options, None, &mut out);
    assert_eq!(stop, Stop::Done);
    assert_eq!(path, None);
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(line["stage"], "e");
    assert_eq!(
        (line["items"].as_u64(), line["calls"].as_u64()),
        (Some(12), Some(2))
    );
    assert!(line["usd"].as_f64().unwrap() > 0.0);
    assert_eq!(rig.turns(), 0);
    let targets: Vec<String> = rig.garden.requests().iter().map(Request::target).collect();
    assert_eq!(targets, ["POST /v1/merge_take"]);
    assert_eq!(rig.state.lock().unwrap().merges.len(), 0);
}

/// A turn answering `answer` whose events name no model.
fn unrouted_turn(answer: &str) -> Answer {
    Answer::Events(vec![text(answer), usage_of(500, 50), stop(StopReason::End)])
}

#[test]
fn stage_e_labels_its_verdicts_with_the_route_when_its_replies_name_no_model() {
    let rig = Rig::new(
        vec![
            turn(&judge_answer(), 1_200, 90),
            unrouted_turn(&merge_answer(0..2, "same")),
        ],
        Vec::new(),
    );
    three_hinted(&rig);
    pairs(&rig.state, 2);
    let (stop, _, _) = rig.run(&rig.settings(), &[Stage::Judge, Stage::Merge], None);
    assert_eq!(stop, Stop::Done);
    let state = rig.state.lock().unwrap();
    assert!(state.judged[0].judge.starts_with("model-a "));
    let labels: Vec<&str> = state.merges.iter().map(|m| m.judge.as_str()).collect();
    assert_eq!(
        labels,
        ["small merge-v1"],
        "stage d's model is not stage e's"
    );
}

#[test]
fn a_stage_e_timeout_counts_in_merge_timeouts() {
    let rig = Rig::new(vec![Answer::Hang(vec![route()])], Vec::new());
    pairs(&rig.state, 2);
    let settings = Settings {
        timeout: Duration::from_millis(200),
        ..rig.settings()
    };
    let (stop, totals, path) = rig.run(&settings, &[Stage::Merge], None);
    assert!(matches!(stop, Stop::Failed(_)), "{stop:?}");
    assert_eq!((totals.merge_timeouts, totals.judge_timeouts), (1, 0));
    let lines = report(path.as_ref().unwrap());
    let total = lines.iter().find(|l| l["type"] == "total").unwrap();
    assert_eq!(total["merge_timeouts"], 1);
    assert_eq!(rig.state.lock().unwrap().merges.len(), 0);
}

/// The pair lines and the totals line of a merge pass's report.
fn pass_report(path: &Path) -> (Vec<Value>, Value) {
    let mut lines = report(&path.to_owned());
    let total = lines.pop().unwrap();
    assert_eq!(total["type"], "total");
    (lines, total)
}

#[test]
fn a_merge_pass_dry_run_judges_every_pair_and_sends_no_merge_done() {
    let batch = night::merge_judge::MERGE_BATCH;
    let rig = Rig::new(
        vec![
            turn(&merge_answer(0..batch, "same"), 1_200, 90),
            turn(&merge_answer(batch..batch + 1, "different"), 300, 40),
        ],
        Vec::new(),
    );
    pairs(&rig.state, batch + 2);
    let out = rig.dir.path("pass.jsonl");
    let (result, printed) = rig.pass(&rig.settings(), &out, false);
    let (stop, totals) = result.unwrap();
    assert_eq!(stop, Stop::Done);
    assert_eq!(pairs_per_call(&rig.gateway), [batch, 2]);
    let targets: Vec<String> = rig.garden.requests().iter().map(Request::target).collect();
    assert!(
        targets.iter().all(|t| t == "POST /v1/merge_take"),
        "a dry run only takes: {targets:?}"
    );
    assert_eq!(rig.state.lock().unwrap().pairs.len(), batch + 2);
    let mode = std::fs::metadata(&out).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let (lines, total) = pass_report(&out);
    assert_eq!(lines.len(), batch + 2);
    let first = &lines[0];
    assert_eq!(
        (&first["a"]["entity"], &first["a"]["name"]),
        (&json!("pa0"), &json!("Ada Example"))
    );
    assert_eq!(
        (&first["b"]["entity"], &first["b"]["name"]),
        (&json!("pb0"), &json!("Ada Exampel"))
    );
    assert_eq!(
        (&first["kind"], &first["signals"]),
        (&json!("person"), &json!(["same_name"]))
    );
    assert_eq!(
        (&first["decision"], &first["reason"]),
        (&json!("same"), &json!("one dog"))
    );
    assert_eq!(
        first.get("outcome"),
        None,
        "no garden outcome without --apply"
    );
    assert_eq!(lines[batch]["decision"], "different");
    assert_eq!(lines[batch + 1]["decision"], "left");
    let field = |key: &str| total[key].as_u64().unwrap();
    assert_eq!(
        [
            field("pairs"),
            field("same"),
            field("different"),
            field("unsure"),
            field("left"),
            field("merged"),
        ],
        [12, 10, 1, 0, 1, 0]
    );
    assert_eq!(total["stop"], "done");
    assert!(total["usd"].as_f64().unwrap() > 0.0);
    assert_eq!((totals.pairs, totals.left), (12, 1));
    assert!(printed.starts_with("paseka-engine merge-pass: done pairs 12 same 10"));
    assert_eq!(printed.lines().count(), 1);
}

#[test]
fn a_merge_pass_with_apply_hands_the_verdicts_to_merge_done_and_reports_the_outcomes() {
    let rig = Rig::new(vec![turn(&merge_answer(0..4, "same"), 500, 50)], Vec::new());
    pairs(&rig.state, 4);
    rig.state
        .lock()
        .unwrap()
        .merge_outcomes
        .extend(["merged", "refused", "recorded", "stale"]);
    let out = rig.dir.path("pass.jsonl");
    let (result, _) = rig.pass(&rig.settings(), &out, true);
    assert_eq!(result.unwrap().0, Stop::Done);
    let state = rig.state.lock().unwrap();
    let sent: Vec<usize> = state.merges.iter().map(|m| m.items.len()).collect();
    assert_eq!(sent, [4]);
    assert_eq!(state.merges[0].judge, "model-a merge-v1");
    let (lines, total) = pass_report(&out);
    let outcomes: Vec<&str> = lines
        .iter()
        .map(|l| l["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["merged", "refused", "recorded", "stale"]);
    assert_eq!(
        (
            &lines[0]["into"],
            &lines[0]["merge_id"],
            &lines[0]["superseded"]
        ),
        (&json!("pa0"), &json!(1), &json!(["f-old"]))
    );
    assert_eq!(lines[1]["why"], "two birthdays");
    let field = |key: &str| total[key].as_u64().unwrap();
    assert_eq!(
        [
            field("pairs"),
            field("same"),
            field("merged"),
            field("refused"),
            field("recorded"),
            field("stale"),
        ],
        [4, 4, 1, 1, 1, 1]
    );
}

#[test]
fn a_merge_pass_refuses_an_existing_report_and_sends_nothing() {
    let rig = Rig::new(vec![turn(&merge_answer(0..2, "same"), 500, 50)], Vec::new());
    pairs(&rig.state, 2);
    let out = rig.dir.path("pass.jsonl");
    std::fs::write(&out, "kept\n").unwrap();
    let (result, printed) = rig.pass(&rig.settings(), &out, true);
    assert!(result.is_err());
    assert_eq!(printed, "");
    assert_eq!(rig.turns(), 0);
    assert_eq!(rig.garden.requests().len(), 0);
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "kept\n");
}

#[test]
fn a_merge_pass_ends_with_spend_limit_when_its_budget_is_spent() {
    let batch = night::merge_judge::MERGE_BATCH;
    let rig = Rig::new(
        vec![turn(&merge_answer(0..batch, "same"), 20_000, 90)],
        Vec::new(),
    );
    pairs(&rig.state, batch + 2);
    let settings = Settings {
        judge_max_usd: 0.01,
        ..rig.settings()
    };
    let out = rig.dir.path("pass.jsonl");
    let (result, printed) = rig.pass(&settings, &out, false);
    assert_eq!(result.unwrap().0, Stop::SpendLimit);
    assert_eq!(rig.turns(), 1, "the second call waits");
    let (lines, total) = pass_report(&out);
    assert_eq!(lines.len(), batch);
    assert_eq!(total["stop"], "spend_limit");
    assert!(printed.starts_with("paseka-engine merge-pass: spend_limit"));
}
