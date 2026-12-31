//! The night's entity merges through the C7 API: `merge_take` offers candidate pairs with both
//! sides and a refused pair again, which `health` counts, `merge_done` merges, records, settles
//! clashing facts by the supersede rule, refuses and answers stale pairs; a pair of two kinds
//! merges into the kind the judge names, is undone and taken by a rebuilt garden, or is refused;
//! a page of pairs with long facts stays under the night client's body limit. All people
//! and facts are fictional.

#![allow(missing_docs, clippy::unwrap_used)]

mod support;

use std::collections::HashSet;
use std::sync::Arc;

use paseka_garden::api::{ApiError, Garden, MAX_MERGE_ITEM_BYTES};
use paseka_garden::decisions::DecisionKind;
use paseka_garden::merge::{CandidateOptions, candidates};
use paseka_garden::model::{
    Entity, EntityId, EntityKind, Fact, FactId, Sensitivity, Source, SourceKind,
};
use paseka_garden::serve::{Server, TIMEOUT, open};
use paseka_garden::store::{ForgetRef, MergeOrigin, MergeRecord, MergeVerdict, Sameness};
use paseka_garden::wire::c7;
use paseka_garden::worker::Wake;
use serde_json::json;
use support::{
    Fake, MERGE_JUDGE, OWNER_ALIASES, OWNER_NAME, Scratch, all_rows, apply, attributed, call, cand,
    entity, entity_id, fact, hits, lexical_garden, merge_take, merge_verdict, observed,
    owner_garden, pair_ids, place, preference, seed_record, unresolved_garden, visit_with,
};

const T: i64 = 1_800_000_000;
const NOW: i64 = T + 1_000;
const UNDO: i64 = NOW + 100;
/// When a rebuilt garden takes the old journal.
const APPLIED: i64 = UNDO + 100;
/// Facts of each person of [`crowd`].
const CROWD_FACTS: usize = 200;

fn judged(a: &str, b: &str, decision: c7::MergeDecision) -> c7::MergeJudged {
    c7::MergeJudged {
        a: a.into(),
        b: b.into(),
        decision,
        reason: "scripted reason".into(),
        into_kind: None,
    }
}

/// The verdict that `a` and `b` are one entity of the kind `into_kind`.
fn same_into(a: &str, b: &str, into_kind: c7::EntityKind) -> c7::MergeJudged {
    c7::MergeJudged {
        into_kind: Some(into_kind),
        ..judged(a, b, c7::MergeDecision::Same)
    }
}

fn request(items: Vec<c7::MergeJudged>) -> c7::MergeDoneRequest {
    c7::MergeDoneRequest {
        judge: MERGE_JUDGE.into(),
        items,
    }
}

fn done(g: &mut Garden, items: Vec<c7::MergeJudged>) -> Vec<c7::MergeDoneItem> {
    let answer = g.garden_merge_done(&request(items), NOW).unwrap();
    assert!(answer.failed.is_none(), "{:?}", answer.failed);
    answer.items
}

fn live(g: &Garden, key: &str) -> bool {
    g.store().survivor(&entity_id(key)).unwrap().unwrap().id == entity_id(key)
}

fn current(g: &Garden, key: &str) -> Option<Fact> {
    g.store()
        .fact(&FactId(key.into()))
        .unwrap()
        .filter(|f| f.superseded_at.is_none())
}

/// The changes of the judge C7 `reconcile_review` lists, newest first.
fn changes(g: &Garden) -> Vec<c7::ReconcileChange> {
    let all = c7::ReconcileReviewRequest {
        limit: None,
        before: None,
        entity: None,
        relation: None,
        open: None,
    };
    g.garden_reconcile_review(&all).unwrap().changes
}

/// Undoes the change `change_id` and gives the fact written back, which is current.
fn undone(g: &mut Garden, change_id: u64) -> Fact {
    let request = c7::ReconcileUndoRequest { change_id };
    let change = g.garden_reconcile_undo(&request, UNDO).unwrap().change;
    assert_eq!(change.state, c7::ChangeState::Undone);
    current(g, &change.restored.unwrap()).unwrap()
}

/// Alexander Kern with two facts and a secret, Sasha with one, Alexander Tamm with none, and
/// Misha and Mikhail Holm, a pair already judged.
fn people() -> Garden {
    let mut g = lexical_garden(
        &[
            ("p-alex", "Alexander Kern"),
            ("p-sasha", "Sasha"),
            ("p-tamm", "Alexander Tamm"),
            ("p-misha", "Misha"),
            ("p-mikhail", "Mikhail Holm"),
        ],
        &[
            fact("f-mill", "p-alex", "Works at the mill.", T + 10, T + 10),
            fact("f-boat", "p-alex", "Owns a small boat.", T + 20, T + 20),
            Fact {
                sensitivity: Sensitivity::Secret {
                    vault_ref: "vault:entry-3".into(),
                },
                ..fact(
                    "f-code",
                    "p-alex",
                    "The gate code is kept in the vault.",
                    T,
                    T,
                )
            },
            fact("f-cello", "p-sasha", "Plays the cello.", T + 30, T + 30),
        ],
    );
    g.store_mut()
        .record_merge_verdict(&MergeVerdict {
            a: entity_id("p-mikhail"),
            b: entity_id("p-misha"),
            verdict: Sameness::Different,
            reason: None,
            judge: "owner".into(),
            prompt_version: None,
            by: "owner".into(),
            at: T,
            merge: None,
        })
        .unwrap();
    g
}

#[test]
fn take_offers_a_diminutive_pair_with_both_sides_but_no_namesake_or_judged_pair() {
    let g = people();
    let items = merge_take(&g, NOW);
    assert_eq!(
        pair_ids(&items),
        [
            ("p-alex".to_owned(), "p-sasha".to_owned()),
            ("p-sasha".to_owned(), "p-tamm".to_owned()),
        ]
    );
    let first = &items[0];
    assert_eq!(first.kind, c7::EntityKind::Person);
    assert_eq!(first.signals, [c7::MergeSignal::Diminutive]);
    assert_eq!(first.cosine, None);
    assert_eq!(first.a.name, "Alexander Kern");
    let facts = |side: &c7::MergeSide| -> Vec<String> {
        side.facts
            .iter()
            .map(|f| f.fact_id.clone().unwrap())
            .collect()
    };
    assert_eq!(facts(&first.a), ["f-boat", "f-mill"]);
    assert_eq!(facts(&first.b), ["f-cello"]);
}

#[test]
fn same_merges_into_the_entity_with_more_facts_and_is_not_offered_again() {
    let mut g = people();
    let answer = done(
        &mut g,
        vec![judged("p-sasha", "p-alex", c7::MergeDecision::Same)],
    );
    assert_eq!(answer.len(), 1);
    assert_eq!(answer[0].outcome, c7::MergeOutcome::Merged);
    assert_eq!(answer[0].into.as_deref(), Some("p-alex"));
    assert_eq!(answer[0].superseded, Vec::<String>::new());
    assert!(!live(&g, "p-sasha"));

    let merges = g.store().merges(None, 10).unwrap();
    assert_eq!(merges.len(), 1);
    assert_eq!(answer[0].merge_id, Some(merges[0].id.unsigned_abs()));
    assert_eq!(
        (merges[0].from.clone(), merges[0].into.clone()),
        (entity_id("p-sasha"), entity_id("p-alex"))
    );
    assert_eq!(merges[0].origin.by, "night");
    assert_eq!(merges[0].origin.judge.as_deref(), Some(MERGE_JUDGE));
    assert_eq!(merges[0].origin.reason.as_deref(), Some("scripted reason"));
    let offered = pair_ids(&merge_take(&g, NOW));
    assert!(
        offered
            .iter()
            .all(|(a, b)| a != "p-sasha" && b != "p-sasha"),
        "{offered:?}"
    );
}

#[test]
fn same_keeps_the_owner_as_the_survivor_even_with_fewer_current_facts() {
    let mut g = owner_garden();
    let mut s = g.store_mut();
    s.upsert_entity(&entity("p-bob", EntityKind::Person, "Bob", &[]))
        .unwrap();
    s.insert_facts(&[
        fact("f-sail", "owner", "Sails on weekends.", T, T),
        fact("f-mill", "p-bob", "Works at the mill.", T + 10, T + 10),
        fact("f-boat", "p-bob", "Owns a small boat.", T + 20, T + 20),
    ])
    .unwrap();
    drop(s);
    let answer = done(
        &mut g,
        vec![judged("p-bob", "owner", c7::MergeDecision::Same)],
    );
    assert_eq!(answer[0].outcome, c7::MergeOutcome::Merged);
    assert_eq!(answer[0].into.as_deref(), Some("owner"));
    assert!(live(&g, "owner"));
    assert!(!live(&g, "p-bob"));
    let held: Vec<String> = g
        .store()
        .facts_of(&entity_id("owner"), NOW, NOW)
        .unwrap()
        .into_iter()
        .map(|f| f.text)
        .collect();
    assert_eq!(
        held,
        [
            "Sails on weekends.",
            "Works at the mill.",
            "Owns a small boat."
        ]
    );
    g.store_mut()
        .keep_owner(OWNER_NAME, &OWNER_ALIASES.map(String::from))
        .unwrap();
}

#[test]
fn different_and_unsure_are_recorded_and_not_offered_again() {
    let mut g = people();
    let answer = done(
        &mut g,
        vec![
            judged("p-alex", "p-sasha", c7::MergeDecision::Different),
            judged("p-tamm", "p-sasha", c7::MergeDecision::Unsure),
        ],
    );
    let outcomes: Vec<c7::MergeOutcome> = answer.iter().map(|i| i.outcome).collect();
    assert_eq!(
        outcomes,
        [c7::MergeOutcome::Recorded, c7::MergeOutcome::Recorded]
    );
    assert!(live(&g, "p-sasha") && live(&g, "p-alex") && live(&g, "p-tamm"));
    assert_eq!(
        g.store().merges(None, 10).unwrap(),
        Vec::<MergeRecord>::new()
    );
    assert_eq!(
        pair_ids(&merge_take(&g, NOW)),
        Vec::<(String, String)>::new()
    );
}

/// Kern lives at one address, Sasha, said by an agent, at another over overlapping validity.
fn two_addresses() -> Garden {
    let mut said = attributed(
        "address",
        fact(
            "f-home-s",
            "p-sasha",
            "Lives at 9 Birch Road.",
            T + 50,
            T + 50,
        ),
    );
    said.provenance.kind = SourceKind::Agent;
    lexical_garden(
        &[("p-alex", "Alexander Kern"), ("p-sasha", "Sasha")],
        &[
            fact("f-mill", "p-alex", "Works at the mill.", T, T),
            attributed(
                "address",
                fact("f-home-a", "p-alex", "Lives at 3 Linden Lane.", T, T),
            ),
            said,
        ],
    )
}

#[test]
fn a_clashing_fact_is_superseded_by_rank_before_the_merge_and_can_be_undone() {
    let mut g = two_addresses();
    let answer = done(
        &mut g,
        vec![judged("p-alex", "p-sasha", c7::MergeDecision::Same)],
    );
    assert_eq!(answer[0].outcome, c7::MergeOutcome::Merged);
    assert_eq!(answer[0].into.as_deref(), Some("p-alex"));
    assert_eq!(answer[0].superseded, ["f-home-s"]);
    assert!(!live(&g, "p-sasha"));
    assert_eq!(current(&g, "f-home-s"), None);
    assert!(current(&g, "f-home-a").is_some());

    let changes = changes(&g);
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert_eq!(change.relation, c7::ReconcileRelation::Supersedes);
    assert_eq!(change.applied, c7::ReconcileApplied::Superseded);
    assert_eq!(change.state, c7::ChangeState::Applied);
    assert_eq!(change.new.fact_id, "f-home-a");
    assert_eq!(change.earlier.fact_id, "f-home-s");
    assert_eq!(change.judge, MERGE_JUDGE);

    let restored = undone(&mut g, change.change_id);
    assert_eq!(restored.text, "Lives at 9 Birch Road.");
    assert_eq!(restored.entity, entity_id("p-alex"));
}

/// A clash the merge settles closes the losing address without a copy, and a forget of the record
/// that wrote it queues nothing: the winning address, on the other entity, stays current and
/// unqueued, by a `seed:` ref and by a `c8:` ref.
#[test]
fn a_forget_of_the_record_that_lost_a_clash_queues_nothing_of_the_winner() {
    for by_seed in [true, false] {
        let mut g = lexical_garden(&[("p-alex", "Alexander Kern"), ("p-sasha", "Sasha")], &[]);
        let (source_ref, forget) = if by_seed {
            let said = observed(cand("Sasha", "Lives at 9 Birch Road."), T + 50);
            let seq = seed_record(&mut g.store_mut(), &said, T + 50);
            (format!("seed:{seq}"), ForgetRef::Seed(seq))
        } else {
            ("c8:41".to_owned(), ForgetRef::Journal("c8:41".to_owned()))
        };
        let mut lost = attributed(
            "address",
            fact(
                "f-home-s",
                "p-sasha",
                "Lives at 9 Birch Road.",
                T + 50,
                T + 50,
            ),
        );
        lost.provenance.kind = SourceKind::Agent;
        lost.provenance.source_ref = source_ref;
        g.store_mut()
            .insert_facts(&[
                fact("f-mill", "p-alex", "Works at the mill.", T, T),
                attributed(
                    "address",
                    fact("f-home-a", "p-alex", "Lives at 3 Linden Lane.", T, T),
                ),
                lost,
            ])
            .unwrap();
        let answer = done(
            &mut g,
            vec![judged("p-alex", "p-sasha", c7::MergeDecision::Same)],
        );
        assert_eq!(answer[0].superseded, ["f-home-s"], "by_seed={by_seed}");
        let changed = g
            .store_mut()
            .forget(&[forget], "The owner asked.", "s-forget", UNDO)
            .unwrap();
        assert_eq!(changed[0].queue, 0, "by_seed={by_seed}");
        let queued = g.store().forget_queue().unwrap().len();
        assert_eq!(queued, 0, "by_seed={by_seed}");
        assert!(current(&g, "f-home-a").is_some(), "by_seed={by_seed}");
    }
}

#[test]
fn a_merge_keeps_one_birth_date_whole_the_one_observed_later() {
    const DAY: i64 = 86_400;
    // Days since 1970 of the two births; the earlier one was observed later.
    for (kept, lost) in [(7_652, 7_653), (7_653, 7_652)] {
        let born = |id: &str, who: &str, day: i64, observed| {
            let text = format!("Was born on day {day}.");
            attributed("birthday", fact(id, who, &text, day * DAY, observed))
        };
        let mut g = lexical_garden(
            &[("p-alex", "Alexander Kern"), ("p-sasha", "Sasha")],
            &[
                fact("f-mill", "p-alex", "Works at the mill.", T, T),
                born("f-born-a", "p-alex", lost, T),
                born("f-born-s", "p-sasha", kept, T + 50),
            ],
        );
        let same = vec![judged("p-alex", "p-sasha", c7::MergeDecision::Same)];
        let answer = done(&mut g, same);
        assert_eq!(answer[0].outcome, c7::MergeOutcome::Merged);
        assert_eq!(answer[0].superseded, ["f-born-a"]);
        let births: Vec<(i64, Option<i64>)> = g
            .store()
            .history(&entity_id("p-alex"))
            .unwrap()
            .into_iter()
            .filter(|f| f.superseded_at.is_none() && f.attribute.is_some())
            .map(|f| (f.valid_from, f.valid_to))
            .collect();
        assert_eq!(births, [(kept * DAY, None)]);
    }
}

#[test]
fn a_pair_still_clashing_after_a_round_is_settled_until_it_merges() {
    let mut g = tenants([
        address("f-flat", "p-mikhail", FLAT, (0, None)),
        address("f-dorm", "p-misha", DORM, (50, Some(100))),
        address("f-house", "p-misha", HOUSE, (100, None)),
    ]);
    let answer = done(
        &mut g,
        vec![judged("p-misha", "p-mikhail", c7::MergeDecision::Same)],
    );
    assert_eq!(
        answer[0].outcome,
        c7::MergeOutcome::Merged,
        "{:?}",
        answer[0].why
    );
    assert_eq!(answer[0].into.as_deref(), Some("p-mikhail"));
    assert_eq!(
        answer[0].superseded,
        ["f-flat".to_owned(), format!("f-flat~{NOW}.2")]
    );
    assert_eq!(addresses(&g, "p-mikhail"), flat_until(Some(50)));
    assert_eq!(
        pair_ids(&merge_take(&g, NOW)),
        Vec::<(String, String)>::new()
    );
}

const FLAT: &str = "Lives in a flat downtown.";
const DORM: &str = "Lived in the dorm.";
const HOUSE: &str = "Lives in a house.";

/// Mikhail Holm, who has a fact more than the addresses and so survives a merge, and Misha, with
/// the three `addresses` between them.
fn tenants(addresses: [Fact; 3]) -> Garden {
    let mut facts = vec![fact("f-tea", "p-mikhail", "Drinks green tea.", T, T)];
    facts.extend(addresses);
    lexical_garden(
        &[("p-mikhail", "Mikhail Holm"), ("p-misha", "Misha")],
        &facts,
    )
}

/// The addresses of [`tenants`] once merged, with the flat held from its start until `end`.
fn flat_until(end: Option<i64>) -> [(Span, String); 3] {
    [
        stay(FLAT, (0, end)),
        stay(DORM, (50, Some(100))),
        stay(HOUSE, (100, None)),
    ]
}

#[test]
fn a_pair_an_earlier_night_cut_and_refused_merges_with_the_latest_address_current() {
    let mut g = tenants([
        address("f-flat", "p-mikhail", FLAT, (0, None)),
        address("f-dorm", "p-misha", DORM, (50, Some(100))),
        address("f-house", "p-misha", HOUSE, (100, None)),
    ]);
    g.store_mut()
        .supersede_by(
            &FactId("f-flat".into()),
            NOW - 500,
            &FactId("f-dorm".into()),
            &[(T, Some(T + 50)), (T + 100, None)],
        )
        .unwrap();
    g.store_mut()
        .record_merge_verdict(&merge_verdict("p-mikhail", "p-misha", Sameness::Same))
        .unwrap();
    assert_eq!(
        pair_ids(&merge_take(&g, NOW)),
        [offer("p-mikhail", "p-misha")]
    );

    let answer = done(
        &mut g,
        vec![judged("p-misha", "p-mikhail", c7::MergeDecision::Same)],
    );
    assert_eq!(
        answer[0].outcome,
        c7::MergeOutcome::Merged,
        "{:?}",
        answer[0].why
    );
    assert_eq!(addresses(&g, "p-mikhail"), flat_until(Some(50)));
}

/// [`tenants`] merged in two rounds, the flat being of `tenant`: the house takes the flat from
/// its own start on, then the dorm cuts the part kept until then. With the two changes in the
/// order they were made.
fn cut_twice(tenant: &str) -> (Garden, u64, u64) {
    let other = if tenant == "p-misha" {
        "p-mikhail"
    } else {
        "p-misha"
    };
    let mut g = tenants([
        address("f-flat", tenant, FLAT, (0, None)),
        address("f-house", other, HOUSE, (100, None)),
        address("f-dorm", other, DORM, (50, Some(100))),
    ]);
    let answer = done(
        &mut g,
        vec![judged("p-misha", "p-mikhail", c7::MergeDecision::Same)],
    );
    assert_eq!(
        answer[0].superseded,
        ["f-flat".to_owned(), format!("f-flat~{NOW}")]
    );
    assert_eq!(addresses(&g, "p-mikhail"), flat_until(Some(50)));
    let changes = changes(&g);
    (g, changes[1].change_id, changes[0].change_id)
}

#[test]
fn an_undo_closes_the_part_a_later_round_cut_again() {
    for tenant in ["p-mikhail", "p-misha"] {
        let (mut g, first, _) = cut_twice(tenant);
        undone(&mut g, first);
        assert_eq!(addresses(&g, "p-mikhail"), flat_until(None), "{tenant}");
    }
}

#[test]
fn both_cuts_of_a_fact_undone_newest_first_leave_it_whole_once() {
    for tenant in ["p-mikhail", "p-misha"] {
        let (mut g, first, second) = cut_twice(tenant);
        undone(&mut g, second);
        assert_eq!(
            addresses(&g, "p-mikhail"),
            flat_until(Some(100)),
            "{tenant}"
        );
        undone(&mut g, first);
        assert_eq!(addresses(&g, "p-mikhail"), flat_until(None), "{tenant}");
    }
}

#[test]
fn both_cuts_of_a_fact_undone_oldest_first_name_the_whole_fact_and_write_no_second() {
    for tenant in ["p-mikhail", "p-misha"] {
        let (mut g, first, second) = cut_twice(tenant);
        let whole = undone(&mut g, first);
        assert_eq!(undone(&mut g, second).id, whole.id, "{tenant}");
        assert_eq!(addresses(&g, "p-mikhail"), flat_until(None), "{tenant}");
    }
}

#[test]
fn an_undo_of_a_part_is_refused_once_the_whole_fact_written_back_was_cut_again() {
    let (mut g, first, second) = cut_twice("p-mikhail");
    let whole = undone(&mut g, first);
    g.store_mut()
        .supersede_by(
            &whole.id,
            UNDO,
            &FactId("f-tea".into()),
            &[(T, Some(T + 20))],
        )
        .unwrap();
    let request = c7::ReconcileUndoRequest { change_id: second };
    let refused = g.garden_reconcile_undo(&request, UNDO).unwrap_err();
    assert!(matches!(refused, ApiError::Invalid(_)), "{refused:?}");
    assert_eq!(addresses(&g, "p-mikhail"), flat_until(Some(20)));
}

/// A valid interval in seconds after [`T`].
type Span = (i64, Option<i64>);

/// The address `text` of `e` over `span`, stated when it began.
fn address(id: &str, e: &str, text: &str, span: Span) -> Fact {
    let from = T + span.0;
    Fact {
        valid_to: span.1.map(|end| T + end),
        ..attributed("address", fact(id, e, text, from, from))
    }
}

/// An address of [`addresses`].
fn stay(text: &str, span: Span) -> (Span, String) {
    (span, text.to_owned())
}

/// The addresses the garden holds of `key` now, over all of valid time, by their start.
fn addresses(g: &Garden, key: &str) -> Vec<(Span, String)> {
    let mut held: Vec<(Span, String)> = g
        .store()
        .history(&entity_id(key))
        .unwrap()
        .into_iter()
        .filter(|f| f.superseded_at.is_none() && f.attribute.is_some())
        .map(|f| ((f.valid_from - T, f.valid_to.map(|end| end - T)), f.text))
        .collect();
    held.sort();
    held
}

#[test]
fn a_pair_with_three_dated_addresses_on_each_side_merges_at_once_and_each_retraction_is_undone() {
    let (arden, birch, cole) = ("Lives in Arden.", "Lives in Birch.", "Lives in Cole.");
    let mut g = lexical_garden(
        &[("p-mikhail", "Mikhail Holm"), ("p-misha", "Misha")],
        &[
            fact("f-tea", "p-mikhail", "Drinks green tea.", T, T),
            address("f-m1", "p-mikhail", arden, (0, Some(300))),
            address("f-m2", "p-mikhail", birch, (300, Some(400))),
            address("f-m3", "p-mikhail", cole, (400, None)),
            address("f-s1", "p-misha", arden, (50, Some(100))),
            address("f-s2", "p-misha", birch, (150, Some(200))),
            address("f-s3", "p-misha", cole, (250, None)),
        ],
    );
    let answer = done(
        &mut g,
        vec![judged("p-misha", "p-mikhail", c7::MergeDecision::Same)],
    );
    assert_eq!(
        answer[0].outcome,
        c7::MergeOutcome::Merged,
        "{:?}",
        answer[0].why
    );
    assert_eq!(answer[0].into.as_deref(), Some("p-mikhail"));
    assert_eq!(g.store().merges(None, 10).unwrap().len(), 1);
    assert_eq!(
        addresses(&g, "p-mikhail"),
        [
            stay(arden, (0, Some(50))),
            stay(arden, (50, Some(100))),
            stay(arden, (100, Some(150))),
            stay(birch, (150, Some(200))),
            stay(arden, (200, Some(250))),
            stay(cole, (250, Some(300))),
            stay(birch, (300, Some(400))),
            stay(cole, (400, None)),
        ]
    );

    let listed = changes(&g);
    let retracted: Vec<&str> = listed
        .iter()
        .rev()
        .map(|c| c.earlier.fact_id.as_str())
        .collect();
    assert_eq!(retracted.len(), 5);
    assert_eq!(answer[0].superseded, retracted);
    for change in &listed {
        let earlier = FactId(change.earlier.fact_id.clone());
        let was = g.store().fact(&earlier).unwrap().unwrap();
        let back = undone(&mut g, change.change_id);
        assert_eq!(back.entity, entity_id("p-mikhail"));
        assert_eq!(
            (back.text, back.valid_from, back.valid_to),
            (was.text, was.valid_from, was.valid_to)
        );
    }
}

/// Alexander Kern and Sasha, a pair by name, and Ilse Varga, Bram Holt and Oskar Lind, whom no
/// signal pairs. Bram has a fact recorded after [`NOW`], which no merge at [`NOW`] can move.
fn strangers() -> Garden {
    lexical_garden(
        &[
            ("p-alex", "Alexander Kern"),
            ("p-sasha", "Sasha"),
            ("p-ilse", "Ilse Varga"),
            ("p-bram", "Bram Holt"),
            ("p-oskar", "Oskar Lind"),
        ],
        &[
            fact("f-nets", "p-ilse", "Mends nets.", T, T),
            fact("f-late", "p-bram", "Repairs clocks.", NOW + 1, NOW + 1),
        ],
    )
}

/// The pair of `a` and `b` as [`ids`] lists it.
fn offer(a: &str, b: &str) -> (String, String) {
    (a.to_owned(), b.to_owned())
}

#[test]
fn a_refused_pair_is_offered_after_the_new_pairs_until_another_verdict() {
    let mut g = strangers();
    let new = offer("p-alex", "p-sasha");
    assert_eq!(pair_ids(&merge_take(&g, NOW)), std::slice::from_ref(&new));

    let same = judged("p-ilse", "p-bram", c7::MergeDecision::Same);
    let answer = done(&mut g, vec![same.clone()]);
    assert_eq!(answer[0].outcome, c7::MergeOutcome::Refused);
    assert_eq!(answer[0].superseded, Vec::<String>::new());
    let items = merge_take(&g, NOW);
    assert_eq!(pair_ids(&items), [new.clone(), offer("p-bram", "p-ilse")]);
    assert_eq!(items[1].signals, [c7::MergeSignal::JudgedSame]);
    assert_eq!(items[1].cosine, None);
    let one = c7::MergeTakeRequest { limit: Some(1) };
    let first = g.garden_merge_take(&one, NOW).unwrap().items;
    assert_eq!(pair_ids(&first), std::slice::from_ref(&new));

    g.store_mut()
        .record_merge_verdict(&merge_verdict("p-ilse", "p-oskar", Sameness::Same))
        .unwrap();
    done(&mut g, vec![same]);
    assert_eq!(
        pair_ids(&merge_take(&g, NOW)),
        [
            new.clone(),
            offer("p-ilse", "p-oskar"),
            offer("p-bram", "p-ilse"),
        ],
        "the pair judged longest ago comes first"
    );

    done(
        &mut g,
        vec![
            judged("p-bram", "p-ilse", c7::MergeDecision::Different),
            judged("p-ilse", "p-oskar", c7::MergeDecision::Unsure),
        ],
    );
    assert_eq!(pair_ids(&merge_take(&g, NOW)), [new]);
}

#[test]
fn a_refused_pair_split_merged_or_of_two_kinds_is_not_offered() {
    let mut g = lexical_garden(
        &[("p-ilse", "Ilse Varga"), ("p-bram", "Bram Holt")],
        &[fact("f-nets", "p-ilse", "Mends nets.", T, T)],
    );
    let mut s = g.store_mut();
    s.upsert_entity(&entity("i-tent", EntityKind::Item, "Tent", &[]))
        .unwrap();
    for (a, b) in [("i-tent", "p-ilse"), ("p-bram", "p-ilse")] {
        s.record_merge_verdict(&merge_verdict(a, b, Sameness::Same))
            .unwrap();
    }
    drop(s);
    let refused = [offer("p-bram", "p-ilse")];
    let none = Vec::<(String, String)>::new();
    assert_eq!(
        pair_ids(&merge_take(&g, NOW)),
        refused,
        "a pair of two kinds is left out"
    );

    let order = c7::SplitRequest {
        entity: "p-ilse".into(),
        facts: vec!["f-nets".into()],
        into: c7::SplitInto {
            entity: Some("p-bram".into()),
            name: None,
            aliases: None,
        },
        asked_by: "owner".into(),
        reason: None,
    };
    let split_id = g.garden_split(&order, NOW).unwrap().split_id;
    assert_eq!(pair_ids(&merge_take(&g, NOW)), none);
    g.garden_split_undo(&c7::SplitUndoRequest { split_id }, NOW)
        .unwrap();
    assert_eq!(pair_ids(&merge_take(&g, NOW)), refused);

    let (bram, ilse) = (entity_id("p-bram"), entity_id("p-ilse"));
    let merged = g
        .store_mut()
        .merge_entities(&bram, &ilse, &MergeOrigin::new("owner"), NOW)
        .unwrap();
    assert_eq!(pair_ids(&merge_take(&g, NOW)), none);
    let undo = c7::MergeUndoRequest {
        merge_id: merged.id.unsigned_abs(),
    };
    g.garden_merge_undo(&undo, UNDO).unwrap();
    assert_eq!(pair_ids(&merge_take(&g, NOW)), none);
}

#[test]
fn a_stored_refused_pair_is_offered_and_counted_by_health_once_the_store_is_opened() {
    let scratch = Scratch::new();
    let mut garden = open(&scratch.settings(), None).unwrap();
    let mut s = garden.store_mut();
    for (id, name) in [("p-ilse", "Ilse Varga"), ("p-bram", "Bram Holt")] {
        s.upsert_entity(&entity(id, EntityKind::Person, name, &[]))
            .unwrap();
    }
    s.record_merge_verdict(&merge_verdict("p-bram", "p-ilse", Sameness::Same))
        .unwrap();
    drop(s);
    drop(garden);

    let mut server = Server::new(
        open(&scratch.settings(), None).unwrap(),
        rustix::process::geteuid().as_raw(),
        TIMEOUT,
        Arc::new(Wake::default()),
        Fake::at(NOW),
    );
    let refused = |server: &mut Server<Fake>| {
        let body = call(server, "health", &json!({}));
        serde_json::from_slice::<c7::Health>(&body)
            .unwrap()
            .merges_refused
    };
    assert_eq!(refused(&mut server), Some(1));
    let page = call(&mut server, "merge_take", &json!({}));
    let page: c7::MergeTakeResponse = serde_json::from_slice(&page).unwrap();
    assert_eq!(pair_ids(&page.items), [offer("p-bram", "p-ilse")]);

    let settled = request(vec![judged(
        "p-bram",
        "p-ilse",
        c7::MergeDecision::Different,
    )]);
    let settled = serde_json::to_value(settled).unwrap();
    call(&mut server, "merge_done", &settled);
    assert_eq!(refused(&mut server), Some(0));
}

#[test]
fn a_pair_with_an_entity_merged_away_is_stale_and_records_nothing() {
    let mut g = lexical_garden(
        &[
            ("p-alex", "Alexander Kern"),
            ("p-sasha", "Sasha"),
            ("p-shura", "Shura"),
        ],
        &[],
    );
    g.store_mut()
        .merge_entities(
            &entity_id("p-shura"),
            &entity_id("p-alex"),
            &MergeOrigin::new("owner"),
            T,
        )
        .unwrap();
    let answer = done(
        &mut g,
        vec![judged("p-shura", "p-sasha", c7::MergeDecision::Same)],
    );
    assert_eq!(answer[0].outcome, c7::MergeOutcome::Stale);
    assert_eq!(g.store().merges(None, 10).unwrap().len(), 1);
    assert_eq!(g.store().judged_pairs().unwrap(), HashSet::new());
    assert!(live(&g, "p-sasha"));
}

#[test]
fn an_unknown_entity_or_a_pair_of_two_kinds_refuses_the_whole_request() {
    let mut g = people();
    g.store_mut()
        .upsert_entity(&entity("pl-mill", EntityKind::Place, "Kern Mill", &[]))
        .unwrap();
    let before = g.store().judged_pairs().unwrap();

    let unknown = g.garden_merge_done(
        &request(vec![
            judged("p-alex", "p-sasha", c7::MergeDecision::Same),
            judged("p-alex", "p-nobody", c7::MergeDecision::Different),
        ]),
        NOW,
    );
    assert!(matches!(unknown, Err(ApiError::Unknown(_))), "{unknown:?}");

    let kinds = g.garden_merge_done(
        &request(vec![
            judged("p-alex", "p-sasha", c7::MergeDecision::Same),
            judged("p-alex", "pl-mill", c7::MergeDecision::Different),
        ]),
        NOW,
    );
    assert!(matches!(kinds, Err(ApiError::Invalid(_))), "{kinds:?}");

    assert!(live(&g, "p-sasha"));
    assert_eq!(
        g.store().merges(None, 10).unwrap(),
        Vec::<MergeRecord>::new()
    );
    assert_eq!(g.store().judged_pairs().unwrap(), before);
}

/// The entities of [`two_kinds`].
const TWO_KINDS: [&str; 4] = ["i-flat", "pl-house", "p-mira", "pr-1"];

/// The item Linden Flat (`i-flat`) with an alias and three facts, one with a vector; the place
/// Linden House (`pl-house`) with one; Mira (`p-mira`) with one, and her preference `pr-1` for
/// the item with one.
fn two_kinds() -> Garden {
    let mut g = lexical_garden(&[("p-mira", "Mira")], &[]);
    let mut s = g.store_mut();
    for e in [
        entity("i-flat", EntityKind::Item, "Linden Flat", &["The loft"]),
        entity("pl-house", EntityKind::Place, "Linden House", &[]),
        preference("p-mira", "i-flat", 0.5),
    ] {
        s.upsert_entity(&e).unwrap();
    }
    s.insert_facts(&[
        fact("f-boiler", "i-flat", "The boiler was replaced.", T, T),
        fact("f-keys", "i-flat", "Oskar holds the spare keys.", T, T),
        fact("f-lease", "i-flat", "The lease ends in spring.", T, T),
        fact("f-yard", "pl-house", "Has a shared yard.", T, T),
        fact("f-rain", "p-mira", "Likes rain.", T, T),
        fact("f-cake", "pr-1", "Orders the lemon cake there.", T, T),
    ])
    .unwrap();
    s.put_vector(&FactId("f-boiler".into()), "m", &[1.0, 0.0], T)
        .unwrap();
    drop(s);
    g
}

/// A current fact as compared across an undo and a rebuild: its text, its sources and whether it
/// has a vector.
type Held = (String, Vec<Source>, bool);

/// The entity `key` stands for and its current facts at `now` by text.
fn standing(g: &Garden, key: &str, now: i64) -> (Entity, Vec<Held>) {
    let store = g.store();
    let e = store.survivor(&entity_id(key)).unwrap().unwrap();
    let vectors: Vec<FactId> = store
        .vectors_of(&e.id, "m", now, now)
        .unwrap()
        .into_iter()
        .map(|(f, _)| f)
        .collect();
    let mut facts: Vec<Held> = store
        .facts_of(&e.id, now, now)
        .unwrap()
        .into_iter()
        .map(|f| {
            let sources = store.sources(&f.id).unwrap();
            (f.text, sources, vectors.contains(&f.id))
        })
        .collect();
    facts.sort_by_key(|f| f.0.clone());
    (e, facts)
}

/// Merges `from` of [`two_kinds`] into `into` of `into_kind`, finds the one fact of `from` that
/// `q` names under `into`, then undoes the merge and finds everything as before.
fn merges_and_comes_back(from: &str, into: &str, into_kind: c7::EntityKind, q: &str) {
    let mut g = two_kinds();
    let before = TWO_KINDS.map(|e| standing(&g, e, NOW));
    let hit = hits(&mut g, q, NOW);
    let [(entity, Some(kind), text)] = hit.as_slice() else {
        panic!("{hit:?}");
    };
    assert_eq!(entity, from);

    let item = done(&mut g, vec![same_into(from, into, into_kind)]).remove(0);
    assert_eq!(item.outcome, c7::MergeOutcome::Merged, "{:?}", item.why);
    assert_eq!(item.into.as_deref(), Some(into));
    assert!(!live(&g, from));
    assert_eq!(
        hits(&mut g, q, NOW),
        [(into.to_owned(), Some(into_kind), text.clone())]
    );
    let listed = g
        .garden_merge_review(&c7::MergeReviewRequest {
            limit: None,
            before: None,
        })
        .unwrap()
        .merges;
    assert_eq!(
        (listed[0].kind, listed[0].into_kind),
        (*kind, Some(into_kind))
    );

    let undo = c7::MergeUndoRequest {
        merge_id: item.merge_id.unwrap(),
    };
    let change = g.garden_merge_undo(&undo, UNDO).unwrap().change;
    assert_eq!(change.state, c7::MergeState::Undone);
    assert_eq!(TWO_KINDS.map(|e| standing(&g, e, UNDO)), before);
    assert_eq!(hits(&mut g, q, UNDO), hit);
}

#[test]
fn an_item_with_more_facts_merges_into_the_place_of_into_kind_and_comes_back_on_undo() {
    merges_and_comes_back("i-flat", "pl-house", c7::EntityKind::Place, "boiler");
}

#[test]
fn a_preference_merges_into_the_person_of_into_kind_and_comes_back_on_undo() {
    merges_and_comes_back("pr-1", "p-mira", c7::EntityKind::Person, "lemon");
}

#[test]
fn an_into_kind_of_neither_entity_or_that_ends_the_owner_refuses_the_whole_request() {
    let mut g = owner_garden();
    let mut s = g.store_mut();
    for e in [
        entity("p-bob", EntityKind::Person, "Bob", &[]),
        entity("p-carl", EntityKind::Person, "Carl", &[]),
        entity("i-boat", EntityKind::Item, "Boat", &[]),
        entity("pl-mill", EntityKind::Place, "Mill", &[]),
    ] {
        s.upsert_entity(&e).unwrap();
    }
    drop(s);
    let rows = all_rows(g.store());
    for refused in [
        same_into("i-boat", "pl-mill", c7::EntityKind::Person),
        same_into("p-bob", "p-carl", c7::EntityKind::Item),
        same_into("i-boat", "owner", c7::EntityKind::Item),
        same_into("owner", "i-boat", c7::EntityKind::Item),
    ] {
        let valid = same_into("i-boat", "pl-mill", c7::EntityKind::Place);
        let answer = g.garden_merge_done(&request(vec![valid, refused]), NOW);
        assert!(matches!(answer, Err(ApiError::Invalid(_))), "{answer:?}");
        assert_eq!(all_rows(g.store()), rows);
    }
}

#[test]
fn the_into_kind_of_a_pair_of_one_kind_leaves_the_survivor_to_the_fact_counts() {
    let mut g = people();
    let answer = done(
        &mut g,
        vec![same_into("p-sasha", "p-alex", c7::EntityKind::Person)],
    );
    assert_eq!(answer[0].outcome, c7::MergeOutcome::Merged);
    assert_eq!(answer[0].into.as_deref(), Some("p-alex"));
}

/// The rows of the store of `g` but the verdicts on pairs.
fn rows_but_verdicts(g: &Garden) -> Vec<String> {
    let mut rows = all_rows(g.store());
    rows.retain(|r| !r.starts_with("merge_verdicts:"));
    rows
}

#[test]
fn a_merge_that_breaks_a_reference_or_the_bed_is_refused_and_settles_no_clash() {
    let mut g = two_kinds();
    let mut s = g.store_mut();
    for e in [
        entity("p-oskar", EntityKind::Person, "Oskar", &[]),
        entity("pl-cafe", EntityKind::Place, "Cafe Lumen", &[]),
        entity("pl-pier", EntityKind::Place, "Old Pier", &[]),
        entity("i-tent", EntityKind::Item, "Tent", &[]),
        visit_with("pl-cafe", &["p-oskar"]),
    ] {
        s.upsert_entity(&e).unwrap();
    }
    let bakery = place(&mut s, "Sample Bakery", T);
    let kiosk = place(&mut s, "Sample Kiosk", T);
    s.merge_entities(
        &kiosk,
        &entity_id("pl-pier"),
        &MergeOrigin::new("owner"),
        T + 1,
    )
    .unwrap();
    let refusals = [
        ("p-mira", "holder p-mira"),
        ("p-oskar", "with p-oskar"),
        ("pl-cafe", "place pl-cafe"),
        (bakery.0.as_str(), "a place of the bed"),
        ("pl-pier", "a place of the bed"),
    ];
    for key in refusals.iter().map(|r| r.0).chain(["i-tent"]) {
        let home = fact(&format!("f-{key}"), key, "Is on Birch Road.", T, T);
        s.insert_fact(&attributed("address", home)).unwrap();
    }
    drop(s);

    let rows = rows_but_verdicts(&g);
    for (from, why) in refusals {
        let item = done(
            &mut g,
            vec![same_into(from, "i-tent", c7::EntityKind::Item)],
        )
        .remove(0);
        assert_eq!(item.outcome, c7::MergeOutcome::Refused, "{from}");
        assert!(item.why.as_deref().unwrap().contains(why), "{:?}", item.why);
        assert_eq!(item.superseded, Vec::<String>::new());
        assert_eq!(rows_but_verdicts(&g), rows, "{from}");
    }
}

/// [`two_kinds`] with an address of the item later than that of the place.
fn two_kinds_with_addresses() -> Garden {
    let mut g = two_kinds();
    let set =
        |id: &str, e: &str, text: &str, at: i64| attributed("address", fact(id, e, text, at, at));
    g.store_mut()
        .insert_facts(&[
            set("f-old", "pl-house", "Is on Mill Road.", T),
            set("f-new", "i-flat", "Is on Birch Road.", T + 50),
        ])
        .unwrap();
    g
}

#[test]
fn a_rebuilt_garden_takes_the_judges_merges_of_two_kinds_and_an_undo_once() {
    let (mut old, mut new) = (two_kinds_with_addresses(), two_kinds_with_addresses());
    let answer = done(
        &mut old,
        vec![
            same_into("i-flat", "pl-house", c7::EntityKind::Place),
            same_into("pr-1", "p-mira", c7::EntityKind::Person),
        ],
    );
    assert_eq!(answer[0].superseded, ["f-old"]);
    let undo = c7::MergeUndoRequest {
        merge_id: answer[1].merge_id.unwrap(),
    };
    old.garden_merge_undo(&undo, UNDO).unwrap();
    let kinds: Vec<DecisionKind> = old
        .store()
        .decisions()
        .unwrap()
        .into_iter()
        .map(|d| d.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            DecisionKind::Merge,
            DecisionKind::Merge,
            DecisionKind::Unmerge
        ]
    );

    assert_eq!(
        apply(&mut new, &mut old, APPLIED),
        ["applied 3 present 0 pending 0 refused 0"]
    );
    assert!(!live(&new, "i-flat") && live(&new, "pr-1"));
    let read = APPLIED + 10;
    for key in TWO_KINDS {
        assert_eq!(standing(&new, key, read), standing(&old, key, read));
    }
    let merges = |g: &Garden| -> Vec<(EntityId, EntityId, MergeOrigin, bool)> {
        g.store()
            .merges(None, 10)
            .unwrap()
            .into_iter()
            .map(|r| (r.from, r.into, r.origin, r.undone_at.is_some()))
            .collect()
    };
    assert_eq!(merges(&new), merges(&old));

    let rows = all_rows(new.store());
    assert_eq!(
        apply(&mut new, &mut old, read),
        ["applied 0 present 3 pending 0 refused 0"]
    );
    assert_eq!(all_rows(new.store()), rows);
}

/// The night of the new garden merged the two items before the old decisions are applied.
#[test]
fn a_merge_of_an_item_that_already_stands_for_the_place_is_present() {
    let two_items = || {
        let mut g = two_kinds();
        g.store_mut()
            .upsert_entity(&entity("i-attic", EntityKind::Item, "Garret", &[]))
            .unwrap();
        g
    };
    let (mut old, mut new) = (two_items(), two_items());
    done(
        &mut old,
        vec![
            same_into("i-flat", "pl-house", c7::EntityKind::Place),
            same_into("i-attic", "pl-house", c7::EntityKind::Place),
        ],
    );
    new.store_mut()
        .merge_entities(
            &entity_id("i-attic"),
            &entity_id("i-flat"),
            &MergeOrigin::new("night"),
            NOW,
        )
        .unwrap();
    assert_eq!(
        apply(&mut new, &mut old, APPLIED),
        ["applied 1 present 1 pending 0 refused 0"]
    );
    assert_eq!(
        apply(&mut new, &mut old, APPLIED + 1),
        ["applied 0 present 2 pending 0 refused 0"]
    );
}

/// Fifteen people of one name, every two of them a pair (105 in all), each with
/// [`CROWD_FACTS`] facts of long text and quote, one a minute up to `T`.
fn crowd() -> Garden {
    let ids: Vec<String> = (0..15).map(|p| format!("p-crowd-{p:02}")).collect();
    let people: Vec<(&str, &str)> = ids
        .iter()
        .map(|id| (id.as_str(), "Halvard Brennick"))
        .collect();
    let words = "Walks the long harbour road at dawn with a lantern. ";
    let mut facts = Vec::new();
    for id in &ids {
        for n in 0..CROWD_FACTS {
            let at = T - i64::try_from((CROWD_FACTS - n) * 60).unwrap();
            let text = format!("{n} {}", words.repeat(30));
            let mut f = fact(&format!("{id}-f{n:03}"), id, &text, at, at);
            f.provenance.quote = Some(words.repeat(60));
            facts.push(f);
        }
    }
    unresolved_garden(&people, &facts)
}

#[test]
fn a_full_page_of_long_facts_stays_under_the_night_body_limit_with_the_newest_facts() {
    let g = crowd();
    let page = g
        .garden_merge_take(&c7::MergeTakeRequest { limit: Some(100) }, NOW)
        .unwrap();
    let bytes = serde_json::to_vec(&page).unwrap().len();
    assert!(bytes < 1024 * 1024, "{bytes} bytes");
    let offered = pair_ids(&page.items);
    assert!((5..100).contains(&offered.len()), "{}", offered.len());
    let first: Vec<(String, String)> = (1..=offered.len())
        .map(|b| ("p-crowd-00".to_owned(), format!("p-crowd-{b:02}")))
        .collect();
    assert_eq!(offered, first, "the page ends early and skips no pair");
    for item in &page.items {
        assert!(serde_json::to_vec(item).unwrap().len() <= MAX_MERGE_ITEM_BYTES);
        let mut kept = Vec::new();
        for side in [&item.a, &item.b] {
            let facts: Vec<String> = side
                .facts
                .iter()
                .map(|f| f.fact_id.clone().unwrap())
                .collect();
            let newest: Vec<String> = (0..facts.len())
                .map(|k| format!("{}-f{:03}", side.entity, CROWD_FACTS - 1 - k))
                .collect();
            assert_eq!(facts, newest, "each side keeps its newest facts first");
            kept.push(facts.len());
        }
        assert!(kept[0] >= 10 && kept[0].abs_diff(kept[1]) <= 1, "{kept:?}");
    }
}

#[test]
fn a_pair_over_the_item_limit_without_facts_is_left_out_and_the_next_pair_is_offered() {
    let long = format!("Halvard Brennick {}", "Ab ".repeat(50_000));
    let g = unresolved_garden(
        &[
            ("p-halvard", "Halvard Brennick"),
            ("p-long", long.as_str()),
            ("p-ilse", "Ilse Varga"),
            ("p-varga", "Ilse Varga"),
        ],
        &[
            fact("f-nets", "p-halvard", "Mends nets.", T, T),
            fact("f-sails", "p-long", "Mends sails.", T, T),
        ],
    );
    let pairs: Vec<(EntityId, EntityId)> = candidates(g.store(), &CandidateOptions::new(20, NOW))
        .unwrap()
        .into_iter()
        .map(|c| (c.a, c.b))
        .collect();
    assert_eq!(
        pairs,
        [
            (entity_id("p-halvard"), entity_id("p-long")),
            (entity_id("p-ilse"), entity_id("p-varga")),
        ]
    );
    assert_eq!(
        pair_ids(&merge_take(&g, NOW)),
        [("p-ilse".to_owned(), "p-varga".to_owned())]
    );
}
