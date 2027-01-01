//! The identifiers of people (ADR-0178 section 11) through the C7 API: whom a proposal with one
//! reaches, what it teaches the garden, what is refused, when the id of a known person is written
//! without a proposal, and where identifiers go over merges, splits and their undo. All people, ids, phones and addresses are fictional.

#![allow(missing_docs, clippy::unwrap_used)]

mod support;

use paseka_garden::api::{ApiError, Garden};
use paseka_garden::model::{EntityKind, FactId};
use paseka_garden::store::OWNER;
use paseka_garden::wire::c7;
use support::{
    OWNER_NAME, about, accept, account, all_rows, bulk_import, cand_of, done, entity, entity_id,
    fact_saying, hint, identifier, identifiers, lexical_garden, merge, new, order, owner_garden,
    repeat, resolved, telling, undo, verdict,
};

const NOW: i64 = 1_800_000_000;

/// Telegram user ids.
const A: &str = "1000000001";
const B: &str = "1000000002";
const C: &str = "1000000003";
const D: &str = "1000000004";
const E: &str = "1000000005";

/// The answer to `req`, proposed at `at` and processed the second after.
fn answered(g: &mut Garden, req: &c7::ProposeRequest, at: i64) -> c7::ProposeResponse {
    bulk_import(g, std::slice::from_ref(req), at).remove(0)
}

/// Processes `record` at `at` with `candidates`, else its own.
fn processed(
    g: &mut Garden,
    record: &str,
    candidates: Option<Vec<c7::ProposeRequest>>,
    at: i64,
) -> Vec<c7::ProposeResponse> {
    let done = c7::SeedbedDoneRequest {
        items: vec![c7::SeedbedDoneItem {
            r#ref: record.into(),
            candidates,
        }],
    };
    let mut items = g.garden_seedbed_done(&done, at).unwrap().items;
    items.remove(0).outcomes
}

/// Whom a proposal with each of the Telegram `ids`, under a name nobody has, reaches at `at`, or
/// `nobody`. The records are dropped, so the garden learns nothing; ask once per `at`.
fn reached(g: &mut Garden, ids: &[&str], at: i64) -> Vec<String> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let probe = c7::ProposeRequest {
            attribute: Some("probe".into()),
            source_ref: format!("probe:{id}:{at}"),
            ..telling("Unheard Caller", "Says hello.", 0, &[account(id)])
        };
        let record = g.garden_propose(&probe, at).unwrap().proposal_id;
        let seq = record.strip_prefix("seed:").unwrap().parse().unwrap();
        let person = g.store().seed(seq).unwrap().unwrap().entity;
        processed(g, &record, Some(Vec::new()), at);
        out.push(person.map_or_else(|| "nobody".to_owned(), |e| e.0));
    }
    out
}

fn aliases(g: &Garden, id: &str) -> Vec<String> {
    g.store().entity(&entity_id(id)).unwrap().unwrap().aliases
}

#[test]
fn an_account_finds_its_person_under_any_name_and_a_free_name_becomes_an_alias() {
    let mut g = lexical_garden(&[("p-boris", "Boris Vale")], &[]);
    let ana = about(
        &mut g,
        &telling("Ana Sample", "Ana paints.", 1, &[account(A)]),
        NOW,
    );
    for (n, (name, says)) in [
        ("Kestrel", "Ana swims."),
        ("Boris Vale", "Ana rows."),
        ("p-boris", "Ana sews."),
    ]
    .into_iter()
    .enumerate()
    {
        let req = telling(name, says, n + 2, &[account(A)]);
        assert_eq!(about(&mut g, &req, NOW + 1), ana, "{name}");
    }
    assert_eq!(aliases(&g, &ana), ["Kestrel"]);
    let unsigned = cand_of("Kestrel", c7::EntityKind::Person, "Ana bakes.", 5);
    assert_eq!(about(&mut g, &unsigned, NOW + 2), ana);
}

#[test]
fn the_owners_names_win_over_an_account_and_teach_the_owner_nothing() {
    let mut g = owner_garden();
    let cleo = about(
        &mut g,
        &telling("Cleo Moss", "Cleo sings.", 1, &[account(A)]),
        NOW,
    );
    let waiting = telling("Mirabel", "Mirabel dances.", 2, &[account(A), account(B)]);
    let record = g.garden_propose(&waiting, NOW + 1).unwrap().proposal_id;
    g.store_mut()
        .keep_owner(OWNER_NAME, &["Mirabel".to_owned()])
        .unwrap();
    let outcome = processed(&mut g, &record, None, NOW + 2).remove(0);
    let written = FactId(outcome.fact_id.unwrap());
    assert_eq!(g.store().fact(&written).unwrap().unwrap().entity.0, OWNER);
    assert_eq!(identifiers(&g), [format!("{cleo} telegram_user {A} msg:1")]);
    assert_eq!(aliases(&g, &cleo), [] as [&str; 0]);
}

#[test]
fn a_name_alone_does_not_find_a_person_with_another_account() {
    let mut g = lexical_garden(&[], &[]);
    // The third name is also the id of the first person.
    let people: Vec<String> = [("Ana", A), ("Ana", B), ("ana", C)]
        .into_iter()
        .enumerate()
        .map(|(n, (name, id))| {
            let req = telling(name, &format!("Said by {id}."), n + 1, &[account(id)]);
            about(&mut g, &req, NOW)
        })
        .collect();
    assert_eq!(people, ["ana", "ana-2", "ana-3"]);
    assert_eq!(reached(&mut g, &[A, B, C], NOW + 1), people);
    let unsigned = cand_of("Ana", c7::EntityKind::Person, "Ana skis.", 4);
    assert_eq!(
        answered(&mut g, &unsigned, NOW + 2).reason,
        Some(c7::ProposalReason::AmbiguousEntity)
    );
}

#[test]
fn a_person_without_an_account_is_found_by_name_and_takes_every_one_told() {
    let mut g = lexical_garden(&[("p-ana", "Ana Sample")], &[]);
    let req = telling("Ana Sample", "Ana paints.", 1, &[account(A), account(B)]);
    assert_eq!(about(&mut g, &req, NOW), "p-ana");
    assert_eq!(
        reached(&mut g, &[A, B, C], NOW + 1),
        ["p-ana", "p-ana", "nobody"]
    );
}

#[test]
fn a_phone_and_an_email_are_kept_in_one_form_once_and_find_nobody() {
    let mut g = lexical_garden(&[("p-ana", "Ana Sample"), ("p-boris", "Boris Vale")], &[]);
    let shared = [
        identifier(c7::IdentifierType::Phone, "+1 (202) 555-0143"),
        identifier(c7::IdentifierType::Email, " Team@Example.com"),
    ];
    let ana = telling("Ana Sample", "Ana paints.", 1, &shared);
    let boris = telling("Boris Vale", "Boris sails.", 2, &shared);
    assert_eq!(about(&mut g, &ana, NOW), "p-ana");
    assert_eq!(about(&mut g, &boris, NOW), "p-boris");
    let again = telling(
        "Ana Sample",
        "Ana paints.",
        3,
        &[
            identifier(c7::IdentifierType::Phone, "+12025550143"),
            account(A),
        ],
    );
    assert_eq!(
        answered(&mut g, &again, NOW + 1).status,
        c7::ProposalStatus::Duplicate
    );
    assert_eq!(
        identifiers(&g),
        [
            "p-ana phone +12025550143 msg:1".to_owned(),
            "p-ana email team@example.com msg:1".to_owned(),
            "p-boris phone +12025550143 msg:2".to_owned(),
            "p-boris email team@example.com msg:2".to_owned(),
            format!("p-ana telegram_user {A} msg:3"),
        ]
    );
}

#[test]
fn a_value_that_does_not_fit_its_type_is_refused_unnamed_and_writes_nothing() {
    use c7::IdentifierType::{Email, Phone, TelegramUser};
    let mut g = lexical_garden(&[], &[]);
    let before = all_rows(g.store());
    for (of_type, value) in [
        (TelegramUser, "id1000000001"),
        (TelegramUser, "-1000000001"),
        (TelegramUser, "+1000000001"),
        (TelegramUser, "0"),
        (Phone, "2025550143"),
        (Phone, "+0 202 555 0143"),
        (Phone, "+1 202"),
        (Phone, "+1 202 555 O143"),
        (Email, "ana.example.com"),
        (Email, "ana@example"),
        (Email, "ana@@example.com"),
        (Email, "an a@example.com"),
    ] {
        let req = telling(
            "Ana Sample",
            "Ana paints.",
            1,
            &[identifier(of_type, value)],
        );
        let refused = g.garden_propose(&req, NOW).unwrap_err();
        assert!(matches!(refused, ApiError::Invalid(_)), "{refused:?}");
        assert!(!refused.to_string().contains(value), "{refused}");
    }
    assert_eq!(all_rows(g.store()), before);
}

#[test]
fn a_list_for_no_person_or_for_the_owner_or_too_long_is_refused_and_writes_nothing() {
    let mut g = owner_garden();
    g.store_mut()
        .upsert_entity(&entity("pl-cafe", EntityKind::Place, "Cafe Lumen", &[]))
        .unwrap();
    let before = all_rows(g.store());
    let named = |name: &str| telling(name, "Paints.", 1, &[account(A)]);
    let many: Vec<c7::PersonIdentifier> = (1..=21).map(|n| account(&n.to_string())).collect();
    for req in [
        c7::ProposeRequest {
            kind: Some(c7::EntityKind::Place),
            ..named("Ana Sample")
        },
        c7::ProposeRequest {
            kind: None,
            ..named("Ana Sample")
        },
        c7::ProposeRequest {
            entity: None,
            ..named("Ana Sample")
        },
        named("pl-cafe"),
        named("Ada"),
        named(OWNER),
        telling("Ana Sample", "Paints.", 1, &many),
    ] {
        let refused = g.garden_propose(&req, NOW).unwrap_err();
        assert!(
            matches!(refused, ApiError::Invalid(_)),
            "{:?}: {refused:?}",
            req.entity
        );
    }
    assert_eq!(all_rows(g.store()), before);
}

#[test]
fn a_waiting_proposal_teaches_its_identifiers_only_once_accepted() {
    let mut g = lexical_garden(&[], &[]);
    let doubted = |name: &str, n: usize, id: &str| c7::ProposeRequest {
        confidence: Some(0.1),
        ..telling(name, "Paints.", n, &[account(id)])
    };
    let ana = answered(&mut g, &doubted("Ana Sample", 1, A), NOW);
    let cleo = answered(&mut g, &doubted("Cleo Moss", 2, B), NOW);
    assert_eq!(
        [ana.status, cleo.status],
        [c7::ProposalStatus::Queued, c7::ProposalStatus::Queued]
    );
    assert_eq!(identifiers(&g), [] as [&str; 0]);
    let (accept, reject) = (c7::ResolveAction::Accept, c7::ResolveAction::Reject);
    resolved(&mut g, &ana.proposal_id, accept, None, NOW + 2);
    resolved(&mut g, &cleo.proposal_id, reject, None, NOW + 2);
    assert_eq!(
        identifiers(&g),
        [format!("ana-sample telegram_user {A} msg:1")]
    );
}

#[test]
fn accounts_of_two_people_wait_for_the_owner_and_each_keeps_their_own() {
    let mut g = lexical_garden(&[("p-ana", "Ana Sample"), ("p-boris", "Boris Vale")], &[]);
    about(
        &mut g,
        &telling("Ana Sample", "Ana paints.", 1, &[account(A)]),
        NOW,
    );
    about(
        &mut g,
        &telling("Boris Vale", "Boris sails.", 2, &[account(B)]),
        NOW,
    );
    let ids = [account(A), account(B), account(C)];
    let queued = answered(&mut g, &telling("Kestrel", "Kestrel hums.", 3, &ids), NOW);
    assert_eq!(queued.reason, Some(c7::ProposalReason::AmbiguousEntity));
    let status = resolved(
        &mut g,
        &queued.proposal_id,
        c7::ResolveAction::Accept,
        Some("p-boris"),
        NOW + 2,
    );
    assert_eq!(status, c7::ProposalStatus::Accepted);
    assert_eq!(
        reached(&mut g, &[A, B, C], NOW + 3),
        ["p-ana", "p-boris", "p-boris"]
    );
}

/// Ana Sample, Boris Vale and Cleo Moss, who told of the accounts `A`, `B` and `C`.
fn three() -> Garden {
    let people = [
        ("p-ana", "Ana Sample"),
        ("p-boris", "Boris Vale"),
        ("p-cleo", "Cleo Moss"),
    ];
    let mut g = lexical_garden(&people, &[]);
    for (n, ((id, name), told)) in people.into_iter().zip([A, B, C]).enumerate() {
        let req = telling(name, &format!("{name} paints."), n + 1, &[account(told)]);
        assert_eq!(about(&mut g, &req, NOW), id);
    }
    g
}

#[test]
fn a_merge_either_way_carries_the_accounts_and_its_undo_gives_each_side_its_own() {
    for (from, into) in [("p-ana", "p-boris"), ("p-boris", "p-ana")] {
        let mut g = three();
        let stored = identifiers(&g);
        let id = merge(&mut g, from, into, NOW + 1);
        assert_eq!(reached(&mut g, &[A, B], NOW + 2), [into, into]);
        let known = telling("Ana Sample", "Ana swims.", 4, &[account(A), account(B)]);
        assert_eq!(about(&mut g, &known, NOW + 3), into);
        assert_eq!(identifiers(&g), stored, "known to {into} through {from}");
        g.store_mut().unmerge(id, "owner", NOW + 4).unwrap();
        assert_eq!(
            reached(&mut g, &[A, B], NOW + 5),
            ["p-ana", "p-boris"],
            "after the undo of {from} into {into}"
        );
    }
}

#[test]
fn a_merge_of_a_merge_carries_every_account_and_each_undo_gives_its_own_back() {
    let mut g = three();
    let first = merge(&mut g, "p-ana", "p-boris", NOW + 1);
    let second = merge(&mut g, "p-boris", "p-cleo", NOW + 2);
    let all = [A, B, C];
    assert_eq!(reached(&mut g, &all, NOW + 3), ["p-cleo"; 3]);
    g.store_mut().unmerge(second, "owner", NOW + 4).unwrap();
    assert_eq!(
        reached(&mut g, &all, NOW + 5),
        ["p-boris", "p-boris", "p-cleo"]
    );
    g.store_mut().unmerge(first, "owner", NOW + 6).unwrap();
    assert_eq!(
        reached(&mut g, &all, NOW + 7),
        ["p-ana", "p-boris", "p-cleo"]
    );
}

const SASHA: &str = "p-sasha";

/// Sasha Reed, who has the facts of two people: the boat with the account `A` from `msg:1`, the
/// bread with `B` from `msg:2`, the bass and the rowing with `C` from `msg:3`.
fn mixed() -> Garden {
    let mut g = lexical_garden(&[(SASHA, "Sasha Reed")], &[]);
    for (says, n, ids) in [
        ("Owns a boat.", 1, vec![A]),
        ("Bakes bread.", 2, vec![A, B]),
        ("Sings bass.", 3, vec![A, C]),
        ("Rows daily.", 3, vec![A]),
    ] {
        let ids: Vec<c7::PersonIdentifier> = ids.into_iter().map(account).collect();
        let req = telling("Sasha Reed", says, n, &ids);
        assert_eq!(about(&mut g, &req, NOW), SASHA);
    }
    g
}

/// Moves the facts of `from` that say `texts` to the new person `name` at `at`; the split's id and
/// the person.
fn split(g: &mut Garden, from: &str, texts: &[&str], name: &str, at: i64) -> (u64, String) {
    let ids: Vec<String> = texts.iter().map(|t| fact_saying(g, t)).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let split = g.garden_split(&order(from, &ids, new(name)), at).unwrap();
    (split.split_id, split.into)
}

#[test]
fn a_split_of_a_whole_source_takes_its_account_along_and_the_undo_gives_it_back() {
    let all = [A, B, C];
    for (texts, own) in [
        (vec!["Bakes bread."], B),
        (vec!["Sings bass.", "Rows daily."], C),
    ] {
        let mut g = mixed();
        let stored = identifiers(&g);
        let (id, moss) = split(&mut g, SASHA, &texts, "Alexander Moss", NOW + 1);
        let expected = all.map(|a| if a == own { moss.as_str() } else { SASHA });
        assert_eq!(reached(&mut g, &all, NOW + 2), expected);
        assert!(undo(&mut g, id, NOW + 3).unwrap().gone);
        assert_eq!(reached(&mut g, &all, NOW + 4), [SASHA; 3]);
        assert_eq!(identifiers(&g), stored);
    }
}

#[test]
fn a_split_of_a_part_of_a_source_leaves_its_account_also_when_the_rest_follows() {
    let mut g = mixed();
    let (first, _) = split(&mut g, SASHA, &["Sings bass."], "Alexander Moss", NOW + 1);
    assert_eq!(reached(&mut g, &[C], NOW + 2), [SASHA]);
    let (second, _) = split(&mut g, SASHA, &["Rows daily."], "Robin Hale", NOW + 3);
    assert_eq!(reached(&mut g, &[C], NOW + 4), [SASHA]);
    for (n, id) in (0..).zip([second, first]) {
        undo(&mut g, id, NOW + 5 + 2 * n).unwrap();
        assert_eq!(reached(&mut g, &[C], NOW + 6 + 2 * n), [SASHA]);
    }
}

#[test]
fn an_account_told_by_a_repeated_statement_moves_with_the_fact_it_repeats() {
    let mut g = mixed();
    let again = telling("Sasha Reed", "Bakes bread.", 4, &[account(A), account(D)]);
    assert_eq!(
        answered(&mut g, &again, NOW + 1).status,
        c7::ProposalStatus::Duplicate
    );
    let (id, moss) = split(&mut g, SASHA, &["Bakes bread."], "Alexander Moss", NOW + 3);
    assert_eq!(reached(&mut g, &[A, D], NOW + 4), [SASHA, moss.as_str()]);
    undo(&mut g, id, NOW + 5).unwrap();
    assert_eq!(reached(&mut g, &[A, D], NOW + 6), [SASHA; 2]);
}

#[test]
fn an_account_of_a_repeat_the_owner_confirmed_moves_with_the_fact_it_repeats() {
    let mut g = mixed();
    let doubted = c7::ProposeRequest {
        confidence: Some(0.1),
        ..telling("Sasha Reed", "Plays chess.", 4, &[account(A), account(D)])
    };
    let queued = answered(&mut g, &doubted, NOW + 1);
    assert_eq!(queued.status, c7::ProposalStatus::Queued);
    let sure = cand_of("Sasha Reed", c7::EntityKind::Person, "Plays chess.", 5);
    assert_eq!(about(&mut g, &sure, NOW + 2), SASHA);
    let (id, action) = (&queued.proposal_id, c7::ResolveAction::Accept);
    assert_eq!(
        resolved(&mut g, id, action, None, NOW + 3),
        c7::ProposalStatus::Duplicate
    );
    let (_, moss) = split(&mut g, SASHA, &["Plays chess."], "Alexander Moss", NOW + 4);
    assert_eq!(reached(&mut g, &[A, D], NOW + 5), [SASHA, moss.as_str()]);
}

/// Sasha Reed of [`mixed`], whose city `msg:1` told and `msg:4` repeated with the account `D`,
/// until `msg:5` told a new one.
fn relocated() -> Garden {
    let mut g = mixed();
    let city = |says: &str, n: usize, ids: &[c7::PersonIdentifier]| c7::ProposeRequest {
        attribute: Some("city".into()),
        ..telling("Sasha Reed", says, n, ids)
    };
    let oslo = "Lives in Oslo.";
    about(&mut g, &city(oslo, 1, &[account(A)]), NOW);
    repeat(&mut g, &city(oslo, 4, &[account(A), account(D)]), NOW + 1);
    about(
        &mut g,
        &city("Lives in Bergen.", 5, &[account(A)]),
        NOW + 100,
    );
    g
}

#[test]
fn an_account_stays_with_a_repeated_fact_that_a_new_value_cut() {
    let mut g = relocated();
    let climbs = telling("Sasha Reed", "Climbs rocks.", 4, &[account(A)]);
    about(&mut g, &climbs, NOW + 101);
    split(
        &mut g,
        SASHA,
        &["Climbs rocks."],
        "Alexander Moss",
        NOW + 102,
    );
    assert_eq!(reached(&mut g, &[D], NOW + 103), [SASHA]);
}

#[test]
fn an_account_moves_with_the_rest_of_a_repeated_fact_that_a_new_value_cut() {
    let mut g = relocated();
    let (id, moss) = split(
        &mut g,
        SASHA,
        &["Lives in Oslo."],
        "Alexander Moss",
        NOW + 101,
    );
    assert_eq!(reached(&mut g, &[A, D], NOW + 102), [SASHA, moss.as_str()]);
    undo(&mut g, id, NOW + 103).unwrap();
    assert_eq!(reached(&mut g, &[A, D], NOW + 104), [SASHA; 2]);
}

/// Judges the waiting fact `id` as `relation` to `earlier`, one of its hints, at `at`; what it did.
fn judged(
    g: &mut Garden,
    id: &str,
    earlier: &str,
    relation: c7::ReconcileRelation,
    at: i64,
) -> c7::ReconcileOutcome {
    assert!(hint(g, id, at).contains(&earlier.to_owned()));
    let verdicts = vec![verdict(earlier, relation, "one game")];
    let mut items = done(g, vec![(id.to_owned(), verdicts)], at);
    items.remove(0).outcomes.remove(0)
}

/// Sasha Reed of [`mixed`], who is fond of chess by `msg:6` and loves it by `msg:7` with the
/// account `E`, which `msg:4` repeated with the account `D`; the judge merged the second wording
/// into the first. The garden and the merge.
fn reworded() -> (Garden, u64) {
    let mut g = mixed();
    let fond = telling("Sasha Reed", "Is fond of chess.", 6, &[account(A)]);
    let fond = accept(&mut g, &fond, NOW + 1);
    let loves =
        |n: usize, id: &str| telling("Sasha Reed", "Loves chess.", n, &[account(A), account(id)]);
    let merged = accept(&mut g, &loves(7, E), NOW + 2);
    repeat(&mut g, &loves(4, D), NOW + 3);
    let duplicate = c7::ReconcileRelation::Duplicate;
    let outcome = judged(&mut g, &merged, &fond, duplicate, NOW + 5);
    assert_eq!(outcome.applied, c7::ReconcileApplied::Merged);
    (g, outcome.change_id.unwrap())
}

/// Undoes the judge's `change` at `at`; the fact it gave back.
fn unjudged(g: &mut Garden, change: u64, at: i64) -> String {
    let undo = c7::ReconcileUndoRequest { change_id: change };
    let undone = g.garden_reconcile_undo(&undo, at).unwrap().change;
    undone.restored.unwrap()
}

/// Sasha Reed never played chess by `msg:8` with `ids`, which supersedes the fact `earlier` by the
/// eighth second.
fn never_played(g: &mut Garden, earlier: &str, ids: &[c7::PersonIdentifier]) {
    let quit = c7::ProposeRequest {
        valid_from: Some(1_800_000_002.0),
        ..telling("Sasha Reed", "Never played chess.", 8, ids)
    };
    let quit = accept(g, &quit, NOW + 7);
    let supersedes = c7::ReconcileRelation::Supersedes;
    let outcome = judged(g, &quit, earlier, supersedes, NOW + 8);
    assert_eq!(outcome.applied, c7::ReconcileApplied::Superseded);
}

#[test]
fn an_account_moves_with_the_wording_the_judge_merged_its_fact_into() {
    let (mut g, _) = reworded();
    let (id, moss) = split(
        &mut g,
        SASHA,
        &["Is fond of chess."],
        "Alexander Moss",
        NOW + 6,
    );
    assert_eq!(
        reached(&mut g, &[A, D, E], NOW + 7),
        [SASHA, moss.as_str(), moss.as_str()]
    );
    undo(&mut g, id, NOW + 8).unwrap();
    assert_eq!(reached(&mut g, &[A, D, E], NOW + 9), [SASHA; 3]);
}

#[test]
fn an_account_stays_with_the_wording_the_judge_merged_its_fact_into() {
    let (mut g, _) = reworded();
    let climbs = telling("Sasha Reed", "Climbs rocks.", 4, &[account(A)]);
    about(&mut g, &climbs, NOW + 6);
    split(&mut g, SASHA, &["Climbs rocks."], "Alexander Moss", NOW + 7);
    assert_eq!(reached(&mut g, &[D], NOW + 8), [SASHA]);
}

#[test]
fn a_fact_an_undone_merge_gave_back_takes_its_account_by_itself() {
    let (mut g, change) = reworded();
    unjudged(&mut g, change, NOW + 6);
    split(
        &mut g,
        SASHA,
        &["Is fond of chess."],
        "Alexander Moss",
        NOW + 7,
    );
    assert_eq!(reached(&mut g, &[D], NOW + 8), [SASHA]);
    let (_, robin) = split(&mut g, SASHA, &["Loves chess."], "Robin Hale", NOW + 9);
    assert_eq!(reached(&mut g, &[D], NOW + 10), [robin]);
}

#[test]
fn an_account_stays_when_only_an_undone_merge_ties_its_source_to_the_moved_fact() {
    let (mut g, change) = reworded();
    let restored = unjudged(&mut g, change, NOW + 6);
    never_played(&mut g, &restored, &[account(A)]);
    split(
        &mut g,
        SASHA,
        &["Is fond of chess."],
        "Alexander Moss",
        NOW + 9,
    );
    assert_eq!(reached(&mut g, &[E], NOW + 10), [SASHA]);
}

/// Stores of earlier versions kept no source of a repeat the owner confirmed.
#[test]
fn an_account_stays_while_a_fact_left_behind_has_a_repeat_of_an_unknown_source() {
    let mut g = mixed();
    let again = telling("Sasha Reed", "Bakes bread.", 3, &[account(A)]);
    repeat(&mut g, &again, NOW + 1);
    g.store_mut()
        .conn()
        .execute("UPDATE edge_proposal SET source_ref = NULL", [])
        .unwrap();
    let texts = ["Sings bass.", "Rows daily."];
    split(&mut g, SASHA, &texts, "Alexander Moss", NOW + 3);
    assert_eq!(reached(&mut g, &[C], NOW + 4), [SASHA]);
}

#[test]
fn a_new_person_who_got_an_account_of_their_own_outlives_the_undo_of_the_split() {
    let mut g = mixed();
    let (id, moss) = split(&mut g, SASHA, &["Bakes bread."], "Alexander Moss", NOW + 1);
    let own = telling(
        "Alexander Moss",
        "Bakes bread.",
        5,
        &[account(B), account(D)],
    );
    assert_eq!(
        answered(&mut g, &own, NOW + 2).status,
        c7::ProposalStatus::Duplicate
    );
    assert!(!undo(&mut g, id, NOW + 4).unwrap().gone);
    assert_eq!(reached(&mut g, &[B, D], NOW + 5), [SASHA, moss.as_str()]);
}

#[test]
fn an_account_of_a_merged_person_returns_to_them_after_the_undo_of_a_split_and_the_merge() {
    let mut g = three();
    let merged = merge(&mut g, "p-ana", "p-boris", NOW + 1);
    let (id, robin) = split(
        &mut g,
        "p-boris",
        &["Ana Sample paints."],
        "Robin Hale",
        NOW + 2,
    );
    assert_eq!(
        reached(&mut g, &[A, B], NOW + 3),
        [robin.as_str(), "p-boris"]
    );
    undo(&mut g, id, NOW + 4).unwrap();
    assert_eq!(reached(&mut g, &[A, B], NOW + 5), ["p-boris"; 2]);
    g.store_mut().unmerge(merged, "owner", NOW + 6).unwrap();
    assert_eq!(reached(&mut g, &[A, B], NOW + 7), ["p-ana", "p-boris"]);
}

/// What C7 `person_identifier` answers at `at` for `identifier` of `person` from `msg:<n>`.
fn known(
    g: &mut Garden,
    person: &str,
    identifier: c7::PersonIdentifier,
    n: usize,
    at: i64,
) -> Result<c7::PersonIdentifierStatus, ApiError> {
    let req = c7::PersonIdentifierRequest {
        entity: person.into(),
        identifier,
        source_ref: format!("msg:{n}"),
    };
    g.garden_person_identifier(&req, at).map(|a| a.status)
}

/// Whether C7 `people_named` says that the person `name` names holds a Telegram id.
fn has_account(g: &Garden, name: &str) -> bool {
    let req = c7::PeopleNamedRequest {
        names: vec![name.into()],
    };
    let answer = g.garden_people_named(&req).unwrap().answers.remove(0);
    answer.person.unwrap().has_account.unwrap()
}

/// A garden of the people of `told`, each `(id, name)` with a fact from `msg:1` and on, in order,
/// and without identifiers.
fn unknown_accounts(told: &[(&str, &str)]) -> Garden {
    let mut g = lexical_garden(told, &[]);
    for (n, (id, name)) in told.iter().enumerate() {
        let req = telling(name, &format!("{name} paints."), n + 1, &[]);
        assert_eq!(about(&mut g, &req, NOW), *id);
    }
    g
}

#[test]
fn an_account_of_a_known_person_is_written_once_and_finds_them_under_another_name() {
    let mut g = unknown_accounts(&[("p-ana", "Ana Sample")]);
    let before = all_rows(g.store());
    assert!(!has_account(&g, "Ana Sample"));
    let written = known(&mut g, "p-ana", account(A), 1, NOW + 1).unwrap();
    assert_eq!(written, c7::PersonIdentifierStatus::Written);
    assert_eq!(identifiers(&g), [format!("p-ana telegram_user {A} msg:1")]);
    assert!(has_account(&g, "Ana Sample"));

    let after = all_rows(g.store());
    let mut others = after.clone();
    others.retain(|row| !row.starts_with("person_identifiers:"));
    assert_eq!(others, before, "written nowhere else");
    let again = known(&mut g, "p-ana", account(A), 1, NOW + 2).unwrap();
    assert_eq!(again, c7::PersonIdentifierStatus::HasAccount);
    assert_eq!(all_rows(g.store()), after);

    let req = telling("Kestrel", "Ana swims.", 2, &[account(A)]);
    assert_eq!(about(&mut g, &req, NOW + 3), "p-ana");
    assert_eq!(aliases(&g, "p-ana"), ["Kestrel"]);
}

#[test]
fn an_account_is_not_written_beside_another_nor_twice_nor_without_a_current_fact() {
    let mut g = unknown_accounts(&[("p-ana", "Ana Sample"), ("p-boris", "Boris Vale")]);
    known(&mut g, "p-ana", account(A), 1, NOW + 1).unwrap();
    let city = |says: &str, n: usize| c7::ProposeRequest {
        attribute: Some("city".into()),
        ..telling("Boris Vale", says, n, &[])
    };
    about(&mut g, &city("Lives in Oslo.", 3), NOW + 1);
    about(&mut g, &city("Lives in Bergen.", 4), NOW + 100);
    let before = all_rows(g.store());
    for (person, id, n, why) in [
        ("p-ana", B, 1, c7::PersonIdentifierStatus::HasAccount),
        ("p-boris", A, 2, c7::PersonIdentifierStatus::OtherHolder),
        ("p-boris", B, 1, c7::PersonIdentifierStatus::NoFact),
        ("p-boris", B, 3, c7::PersonIdentifierStatus::NoFact),
    ] {
        let status = known(&mut g, person, account(id), n, NOW + 101).unwrap();
        assert_eq!(status, why, "{person} by msg:{n}");
    }
    assert_eq!(all_rows(g.store()), before);
    let current = known(&mut g, "p-boris", account(B), 4, NOW + 102).unwrap();
    assert_eq!(current, c7::PersonIdentifierStatus::Written);
}

/// Sasha Reed, who is fond of chess by `msg:6` and loves it by `msg:7`; the judge merged the second
/// wording into the first. The garden and the merge.
fn twice_sourced() -> (Garden, u64) {
    let mut g = lexical_garden(&[(SASHA, "Sasha Reed")], &[]);
    let chess = |says: &str, n: usize| telling("Sasha Reed", says, n, &[]);
    let fond = accept(&mut g, &chess("Is fond of chess.", 6), NOW + 1);
    let loves = accept(&mut g, &chess("Loves chess.", 7), NOW + 2);
    let duplicate = c7::ReconcileRelation::Duplicate;
    let outcome = judged(&mut g, &loves, &fond, duplicate, NOW + 5);
    assert_eq!(outcome.applied, c7::ReconcileApplied::Merged);
    (g, outcome.change_id.unwrap())
}

#[test]
fn a_second_source_of_a_fact_shows_the_account_unless_an_undone_merge_left_it_there() {
    let (mut g, _) = twice_sourced();
    let second = known(&mut g, SASHA, account(A), 7, NOW + 6).unwrap();
    assert_eq!(second, c7::PersonIdentifierStatus::Written);

    let (mut g, change) = twice_sourced();
    let restored = unjudged(&mut g, change, NOW + 6);
    never_played(&mut g, &restored, &[]);
    let doubted = known(&mut g, SASHA, account(A), 7, NOW + 9).unwrap();
    assert_eq!(doubted, c7::PersonIdentifierStatus::NoFact);
    let first = known(&mut g, SASHA, account(A), 6, NOW + 9).unwrap();
    assert_eq!(first, c7::PersonIdentifierStatus::Written);
}

#[test]
fn an_account_for_nobody_the_owner_or_no_person_or_of_another_type_is_refused_unnamed() {
    use c7::IdentifierType::{Email, Phone, TelegramUser};
    let mut g = owner_garden();
    g.store_mut()
        .upsert_entity(&entity("pl-cafe", EntityKind::Place, "Cafe Lumen", &[]))
        .unwrap();
    let ana = about(&mut g, &telling("Ana Sample", "Paints.", 1, &[]), NOW);
    let (ana, before) = (ana.as_str(), all_rows(g.store()));
    for (person, of_type, value) in [
        ("p-nobody", TelegramUser, A),
        (OWNER, TelegramUser, A),
        ("pl-cafe", TelegramUser, A),
        (ana, Phone, "+12025550143"),
        (ana, Email, "ana@example.com"),
        (ana, TelegramUser, "id1000000001"),
    ] {
        let refused = known(&mut g, person, identifier(of_type, value), 1, NOW + 1).unwrap_err();
        assert!(!refused.to_string().contains(value), "{refused}");
        let unknown = matches!(refused, ApiError::Unknown(_));
        assert_eq!(unknown, person == "p-nobody", "{person}: {refused:?}");
        assert!(unknown || matches!(refused, ApiError::Invalid(_)));
    }
    assert_eq!(all_rows(g.store()), before);
}

#[test]
fn a_merge_carries_a_written_account_and_a_merged_id_stands_for_its_survivor() {
    let people = [("p-ana", "Ana Sample"), ("p-boris", "Boris Vale")];
    let mut g = unknown_accounts(&people);
    known(&mut g, "p-ana", account(A), 1, NOW + 1).unwrap();
    let id = merge(&mut g, "p-ana", "p-boris", NOW + 2);
    assert!(has_account(&g, "Boris Vale"));
    assert_eq!(reached(&mut g, &[A], NOW + 3), ["p-boris"]);
    let held = known(&mut g, "p-boris", account(B), 2, NOW + 4).unwrap();
    assert_eq!(held, c7::PersonIdentifierStatus::HasAccount);
    g.store_mut().unmerge(id, "owner", NOW + 5).unwrap();
    assert!(!has_account(&g, "Boris Vale"));
    assert_eq!(reached(&mut g, &[A], NOW + 6), ["p-ana"]);

    let mut g = unknown_accounts(&people);
    merge(&mut g, "p-ana", "p-boris", NOW + 1);
    let merged = known(&mut g, "p-ana", account(A), 1, NOW + 2).unwrap();
    assert_eq!(merged, c7::PersonIdentifierStatus::Written);
    assert_eq!(
        identifiers(&g),
        [format!("p-boris telegram_user {A} msg:1")]
    );
}

#[test]
fn a_split_of_the_facts_of_the_source_takes_a_written_account_and_the_undo_returns_it() {
    let mut g = unknown_accounts(&[(SASHA, "Sasha Reed")]);
    let bread = telling("Sasha Reed", "Bakes bread.", 2, &[]);
    about(&mut g, &bread, NOW);
    known(&mut g, SASHA, account(A), 2, NOW + 1).unwrap();
    let (id, moss) = split(&mut g, SASHA, &["Bakes bread."], "Alexander Moss", NOW + 2);
    assert_eq!(reached(&mut g, &[A], NOW + 3), [moss]);
    undo(&mut g, id, NOW + 4).unwrap();
    assert_eq!(reached(&mut g, &[A], NOW + 5), [SASHA]);
}
