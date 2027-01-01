//! The check of whole cards (C7 `card_take`, `card_done`, `card_question` and `card_answer`,
//! ADR-0202): who is offered with which facts, what a finding changes and how it is undone, and the
//! questions the owner is asked one at a time. All people are fictional.

#![allow(missing_docs, clippy::unwrap_used, clippy::cast_precision_loss)]

mod support;

use paseka_garden::api::{ApiError, Garden};
use paseka_garden::model::{Fact, SourceKind};
use paseka_garden::people::set_important;
use paseka_garden::store::OWNER;
use paseka_garden::wire::c7;
use support::{
    T0, all_rows, attributed, cand, card, current, entity_id, fact, lexical, people_store,
};

const DAY: i64 = 86_400;

/// A fact `id` about `e` said and valid from `at`.
fn said(id: &str, e: &str, text: &str, at: i64) -> Fact {
    fact(id, e, text, at, at)
}

/// The owner Ada with two home cities and a boat, Bob, who is important, and Pia, who is not.
fn garden() -> Garden {
    let mut store = people_store(&[("p-bob", "Bob"), ("p-pia", "Pia")]);
    store.keep_owner("Ada Example", &[]).unwrap();
    set_important(&mut store, &entity_id("p-bob"), true, T0).unwrap();
    store
        .insert_facts(&[
            attributed("home_city", said("f-riga", OWNER, "Ada lives in Riga.", T0)),
            said("f-porto", OWNER, "Ada moved to Porto.", T0 + DAY),
            said("f-boat", OWNER, "Ada owns a boat.", T0),
            said("f-chess", "p-bob", "Bob plays chess.", T0),
            said("f-cook", "p-bob", "Bob is a cook in Oslo.", T0),
            said("f-tea", "p-pia", "Pia drinks tea.", T0),
            said("f-milk", "p-pia", "Pia never drinks tea.", T0),
        ])
        .unwrap();
    lexical(store)
}

const NOW: i64 = T0 + 10 * DAY;

fn take(g: &Garden, limit: u64, skip: &[&str]) -> Option<c7::PersonCard> {
    let req = c7::CardTakeRequest {
        min_facts: 2,
        limit: Some(limit),
        skip: Some(skip.iter().map(|&s| s.to_owned()).collect()),
    };
    g.garden_card_take(&req, NOW).unwrap().card
}

/// The ids of a card's facts, those an earlier check has read in brackets.
fn read(card: &c7::PersonCard) -> Vec<String> {
    card.facts
        .iter()
        .map(|f| {
            let id = f.fact.fact_id.clone().unwrap();
            if f.checked { format!("({id})") } else { id }
        })
        .collect()
}

fn found(fact: &str, other: Option<&str>, relation: c7::CardRelation) -> c7::CardFinding {
    c7::CardFinding {
        fact: fact.into(),
        other: other.map(str::to_owned),
        relation,
        note: "both cannot hold".into(),
    }
}

fn request(entity: &str, checked: &[&str], findings: Vec<c7::CardFinding>) -> c7::CardDoneRequest {
    c7::CardDoneRequest {
        entity: entity.into(),
        judge: "scripted card-v1".into(),
        checked: checked.iter().map(|&s| s.to_owned()).collect(),
        findings,
        homes: None,
    }
}

fn hand(
    g: &mut Garden,
    entity: &str,
    checked: &[&str],
    findings: Vec<c7::CardFinding>,
) -> Vec<c7::CardOutcome> {
    g.garden_card_done(&request(entity, checked, findings), NOW)
        .unwrap()
        .outcomes
}

fn answer(
    g: &mut Garden,
    question_id: u64,
    answer: c7::CardAnswerKind,
    into: Option<&str>,
) -> Result<c7::CardAnswerResponse, ApiError> {
    let into = into.map(|name| c7::SplitInto {
        entity: None,
        name: Some(name.into()),
        aliases: None,
    });
    let req = c7::CardAnswerRequest {
        question_id,
        answer,
        into,
    };
    g.garden_card_answer(&req, NOW + 1)
}

fn asked(g: &Garden) -> (Option<c7::CardQuestion>, u64) {
    let next = g.garden_card_question().unwrap();
    (next.question, next.open)
}

#[test]
fn a_card_is_read_in_windows_with_its_core_the_owner_first_and_each_fact_once() {
    let mut g = garden();
    let before = all_rows(g.store());
    let first = take(&g, 1, &[]).unwrap();
    assert_eq!((first.entity.as_str(), first.owner), (OWNER, true));
    assert_eq!(read(&first), ["f-riga", "f-porto"]);
    assert_eq!(first.facts[0].attribute.as_deref(), Some("home_city"));
    assert_eq!(first.left, 1);
    assert_eq!(all_rows(g.store()), before, "a take only reads");

    hand(&mut g, OWNER, &["f-riga", "f-porto"], Vec::new());
    let second = take(&g, 1, &[]).unwrap();
    assert_eq!(read(&second), ["(f-riga)", "f-boat"]);
    assert_eq!(second.left, 0);

    hand(&mut g, OWNER, &["f-boat"], Vec::new());
    let bob = take(&g, 9, &[]).unwrap();
    assert_eq!((bob.entity.as_str(), bob.important), ("p-bob", true));
    assert_eq!(take(&g, 9, &["p-bob"]).unwrap().entity, "p-pia");
    assert_eq!(take(&g, 9, &["p-bob", "p-pia"]), None);
}

#[test]
fn a_fact_that_waits_for_the_judge_is_not_on_the_card_until_it_is_judged() {
    let mut g = garden();
    let id = support::accept(&mut g, &cand("Bob", "Bob keeps bees."), NOW - 2);
    let bob = take(&g, 9, &[OWNER]).unwrap();
    assert!(!read(&bob).contains(&id), "{id} waits");
}

#[test]
fn a_superseded_fact_goes_to_history_and_the_change_is_reviewed_and_undone() {
    let mut g = garden();
    let outcomes = hand(
        &mut g,
        OWNER,
        &["f-riga", "f-porto"],
        vec![found(
            "f-porto",
            Some("f-riga"),
            c7::CardRelation::Supersedes,
        )],
    );
    assert_eq!(outcomes[0].applied, c7::ReconcileApplied::Superseded);
    assert_eq!(outcomes[0].question_id, None);
    assert!(!current(g.store(), "f-riga"));
    assert_eq!(card(&g, OWNER, NOW).past, 1, "Riga is history, not gone");
    assert_eq!(asked(&g).1, 0);

    let review = c7::ReconcileReviewRequest {
        limit: None,
        before: None,
        entity: None,
        relation: None,
        open: None,
    };
    let changes = g.garden_reconcile_review(&review).unwrap().changes;
    assert_eq!(Some(changes[0].change_id), outcomes[0].change_id);
    let undo = c7::ReconcileUndoRequest {
        change_id: changes[0].change_id,
    };
    let undone = g.garden_reconcile_undo(&undo, NOW + 5).unwrap().change;
    let restored = undone.restored.unwrap();
    assert!(current(g.store(), &restored));
    assert_eq!(card(&g, OWNER, NOW + 6).past, 0);

    let again = hand(
        &mut g,
        OWNER,
        &[],
        vec![found(
            "f-porto",
            Some(&restored),
            c7::CardRelation::Supersedes,
        )],
    );
    assert_eq!(again[0].applied, c7::ReconcileApplied::NotApplied);
    assert!(current(g.store(), &restored), "a pair undone is kept apart");
}

#[test]
fn a_supersede_the_dates_forbid_is_a_question_and_marks_both_facts_disputed() {
    let mut g = garden();
    let outcomes = hand(
        &mut g,
        OWNER,
        &["f-riga", "f-porto"],
        vec![found(
            "f-riga",
            Some("f-porto"),
            c7::CardRelation::Supersedes,
        )],
    );
    assert_eq!(outcomes[0].applied, c7::ReconcileApplied::Contradiction);
    let (question, open) = asked(&g);
    let question = question.unwrap();
    assert_eq!(
        (question.relation, open),
        (c7::CardRelation::Contradiction, 1)
    );
    assert_eq!(question.first.fact.disputed, Some(true));
    assert_eq!(question.second.unwrap().fact.disputed, Some(true));
    let again = hand(
        &mut g,
        OWNER,
        &[],
        vec![found(
            "f-porto",
            Some("f-riga"),
            c7::CardRelation::Contradiction,
        )],
    );
    assert_eq!(
        again[0].question_id,
        Some(question.question_id),
        "asked once"
    );
    assert_eq!(asked(&g).1, 1);
}

#[test]
fn questions_come_one_at_a_time_and_each_answer_closes_its_own() {
    let mut g = garden();
    hand(
        &mut g,
        "p-pia",
        &[],
        vec![found(
            "f-tea",
            Some("f-milk"),
            c7::CardRelation::Contradiction,
        )],
    );
    assert_eq!(asked(&g), (None, 0), "nobody is asked about a stranger");
    assert_eq!(card(&g, "p-pia", NOW).contradictions.len(), 1);
    let bob = hand(
        &mut g,
        "p-bob",
        &[],
        vec![
            found("f-cook", None, c7::CardRelation::OtherPerson),
            found("f-chess", Some("f-cook"), c7::CardRelation::Contradiction),
        ],
    );
    let ada = hand(
        &mut g,
        OWNER,
        &[],
        vec![found(
            "f-porto",
            Some("f-riga"),
            c7::CardRelation::Contradiction,
        )],
    );
    let (question, open) = asked(&g);
    assert_eq!((question.unwrap().entity.as_str(), open), (OWNER, 3));

    let id = ada[0].question_id.unwrap();
    answer(&mut g, id, c7::CardAnswerKind::First, None).unwrap();
    assert!(!current(g.store(), "f-riga") && current(g.store(), "f-porto"));
    assert!(matches!(
        answer(&mut g, id, c7::CardAnswerKind::Both, None),
        Err(ApiError::Unknown(_))
    ));

    let (whose, pair) = (bob[0].question_id.unwrap(), bob[1].question_id.unwrap());
    assert_eq!(asked(&g).0.unwrap().question_id, whose);
    answer(&mut g, pair, c7::CardAnswerKind::Both, None).unwrap();
    assert!(current(g.store(), "f-chess") && current(g.store(), "f-cook"));
    assert_eq!(card(&g, "p-bob", NOW + 2).contradictions.len(), 0);
    for (kind, into) in [
        (c7::CardAnswerKind::First, None),
        (c7::CardAnswerKind::Move, None),
        (c7::CardAnswerKind::Both, Some("Bob Other")),
    ] {
        let refused = answer(&mut g, whose, kind, into);
        assert!(matches!(refused, Err(ApiError::Invalid(_))), "{kind:?}");
    }
    let moved = answer(&mut g, whose, c7::CardAnswerKind::Move, Some("Bob Other")).unwrap();
    assert!(!current(g.store(), "f-cook"));
    let undo = c7::SplitUndoRequest {
        split_id: moved.split_id.unwrap(),
    };
    assert_eq!(g.garden_split_undo(&undo, NOW + 9).unwrap().entity, "p-bob");
    assert_eq!(asked(&g), (None, 0));
}

#[test]
fn the_second_fact_may_hold_and_a_duplicate_keeps_the_other() {
    let mut g = garden();
    let outcomes = hand(
        &mut g,
        OWNER,
        &[],
        vec![found(
            "f-porto",
            Some("f-riga"),
            c7::CardRelation::Contradiction,
        )],
    );
    let id = outcomes[0].question_id.unwrap();
    answer(&mut g, id, c7::CardAnswerKind::Second, None).unwrap();
    assert!(current(g.store(), "f-riga") && !current(g.store(), "f-porto"));

    let merged = hand(
        &mut g,
        "p-bob",
        &[],
        vec![found(
            "f-cook",
            Some("f-chess"),
            c7::CardRelation::Duplicate,
        )],
    );
    assert_eq!(merged[0].applied, c7::ReconcileApplied::Merged);
    assert!(current(g.store(), "f-chess") && !current(g.store(), "f-cook"));
}

#[test]
fn a_request_that_breaks_a_rule_changes_nothing() {
    let mut g = garden();
    let before = all_rows(g.store());
    let both = c7::CardRelation::Contradiction;
    for (entity, checked, findings) in [
        ("p-bob", vec!["f-boat"], vec![]),
        ("p-bob", vec!["f-none"], vec![]),
        ("p-bob", vec![], vec![found("f-chess", None, both)]),
        (
            "p-bob",
            vec![],
            vec![found("f-chess", Some("f-chess"), both)],
        ),
        (
            "p-bob",
            vec!["f-chess"],
            vec![
                found("f-chess", Some("f-cook"), both),
                found("f-chess", Some("f-riga"), both),
            ],
        ),
    ] {
        let refused = g.garden_card_done(&request(entity, &checked, findings), NOW);
        assert!(matches!(refused, Err(ApiError::Invalid(_))), "{refused:?}");
    }
    let unknown = g.garden_card_done(&request("p-none", &[], Vec::new()), NOW);
    assert!(matches!(unknown, Err(ApiError::Unknown(_))));
    assert_eq!(all_rows(g.store()), before);
}

/// Nobody has to be marked: a person with many facts is close to the owner, so the check reads them
/// before the others and what it leaves open about them is asked.
#[test]
fn a_person_with_many_facts_is_close_without_a_mark() {
    let mut store = people_store(&[("p-mia", "Mia"), ("p-kim", "Kim")]);
    store.keep_owner("Ada Example", &[]).unwrap();
    let mut facts = Vec::new();
    for n in 0..50 {
        let id = format!("f-mia-{n}");
        facts.push(said(
            &id,
            "p-mia",
            &format!("Mia read book number {n}."),
            T0,
        ));
    }
    for n in 0..49 {
        let id = format!("f-kim-{n}");
        facts.push(said(&id, "p-kim", &format!("Kim saw film number {n}."), T0));
    }
    store.insert_facts(&facts).unwrap();
    let mut g = lexical(store);
    let first = take(&g, 10, &[]).unwrap();
    assert_eq!((first.entity.as_str(), first.important), ("p-mia", false));

    for (who, a, b) in [
        ("p-kim", "f-kim-0", "f-kim-1"),
        ("p-mia", "f-mia-0", "f-mia-1"),
    ] {
        let finding = found(a, Some(b), c7::CardRelation::Contradiction);
        g.garden_card_done(&request(who, &[a, b], vec![finding]), NOW)
            .unwrap();
    }
    let asked = g.garden_card_question().unwrap();
    assert_eq!(asked.open, 1);
    assert_eq!(asked.question.unwrap().entity, "p-mia");
}

/// A fact that takes something back is no proof of the one it refutes, whichever of the two the check
/// calls the repeat, also after the judge has let it in.
#[test]
fn a_retraction_and_the_fact_it_refutes_are_never_merged() {
    let mut g = garden();
    let retraction = c7::ProposeRequest {
        takes_back: Some(true),
        ..cand("Bob", "Bob never played chess.")
    };
    let back = support::let_in(&mut g, &retraction, NOW - DAY);
    for (fact, other) in [(back.as_str(), "f-chess"), ("f-chess", back.as_str())] {
        let duplicate = found(fact, Some(other), c7::CardRelation::Duplicate);
        let outcomes = hand(&mut g, "p-bob", &[], vec![duplicate]);
        assert_eq!(outcomes[0].applied, c7::ReconcileApplied::NotApplied);
    }
    assert!(current(g.store(), &back) && current(g.store(), "f-chess"));
    let owner = support::by_kind(c7::SourceKind::Owner, [1, 0, 0, 0]);
    for text in ["Bob plays chess.", "Bob never played chess."] {
        assert_eq!(support::stated(&mut g, text, NOW), owner, "{text}");
    }
}

/// Once the sources were read, a later word replaces an earlier one of a better ranked source, but
/// not what the owner stated.
#[test]
fn a_later_fact_of_a_lesser_source_replaces_all_but_the_owners_word() {
    let mut store = people_store(&[]);
    store.keep_owner("Ada Example", &[]).unwrap();
    let of = |kind, mut f: Fact| {
        f.provenance.kind = kind;
        f
    };
    let goal = |id, text, at| said(id, OWNER, text, at);
    store
        .insert_facts(&[
            of(SourceKind::Raw, goal("f-raw", "Ada eats 2000 kcal.", T0)),
            of(SourceKind::Owner, goal("f-word", "Ada walks 9 km.", T0)),
            of(
                SourceKind::Agent,
                goal("f-new", "Ada eats 1900 kcal.", T0 + DAY),
            ),
            of(
                SourceKind::Agent,
                goal("f-walk", "Ada walks 5 km.", T0 + DAY),
            ),
        ])
        .unwrap();
    let mut g = lexical(store);
    let supersedes = |a, b| found(a, Some(b), c7::CardRelation::Supersedes);
    let outcomes = hand(
        &mut g,
        OWNER,
        &[],
        vec![supersedes("f-new", "f-raw"), supersedes("f-walk", "f-word")],
    );
    let applied: Vec<_> = outcomes.iter().map(|o| o.applied).collect();
    assert_eq!(
        applied,
        [
            c7::ReconcileApplied::Superseded,
            c7::ReconcileApplied::Contradiction
        ]
    );
    assert!(!current(g.store(), "f-raw") && current(g.store(), "f-word"));
}

/// A card that mixes several people asks about three of their facts and keeps the other findings.
#[test]
fn a_mixed_card_asks_about_three_facts_at_most() {
    let mut store = people_store(&[]);
    store.keep_owner("Ada Example", &[]).unwrap();
    let ids: Vec<String> = (0..5).map(|n| format!("f-{n}")).collect();
    let facts: Vec<Fact> = ids
        .iter()
        .map(|id| said(id, OWNER, &format!("Bea said {id}."), T0))
        .collect();
    store.insert_facts(&facts).unwrap();
    let mut g = lexical(store);
    let findings = ids
        .iter()
        .map(|id| found(id, None, c7::CardRelation::OtherPerson))
        .collect();
    let outcomes = hand(&mut g, OWNER, &[], findings);
    assert!(outcomes.iter().all(|o| o.question_id.is_some()));
    assert_eq!(asked(&g).1, 3);
    let first = outcomes[0].question_id.unwrap();
    answer(&mut g, first, c7::CardAnswerKind::Both, None).unwrap();
    assert_eq!(asked(&g).1, 2, "an answer brings no fourth question");
}

/// Bob with three open places of residence, as a correction of the dates of imported chats left
/// them: Antalya told twice in 2023 and Tbilisi in 2024. The store itself ends a value when the
/// next one of its attribute is written, so the rows are opened again by hand.
fn three_homes() -> Garden {
    let mut store = people_store(&[("p-bob", "Bob"), ("p-pia", "Pia")]);
    store.keep_owner("Ada Example", &[]).unwrap();
    let home = |id: &str, text: &str, at| attributed("home_city", said(id, "p-bob", text, at));
    store
        .insert_facts(&[
            home("f-ant1", "Bob lives in Antalya.", T0),
            home("f-ant2", "Bob has lived in Antalya since the spring.", T0),
            home("f-tbi", "Bob was in Tbilisi.", T0 + 300 * DAY),
        ])
        .unwrap();
    store
        .conn()
        .execute_batch(
            "UPDATE facts SET superseded_at = NULL, superseded_by = NULL;
             DELETE FROM fact_sources WHERE fact LIKE '%~%';
             DELETE FROM facts WHERE id LIKE '%~%';",
        )
        .unwrap();
    lexical(store)
}

const LATER: i64 = T0 + 400 * DAY;

/// The card of Bob at [`LATER`], where a person needs a hundred facts to be read for them alone.
fn homes_of(g: &Garden) -> Option<Vec<String>> {
    let req = c7::CardTakeRequest {
        min_facts: 100,
        limit: None,
        skip: None,
    };
    let card = g.garden_card_take(&req, LATER).unwrap().card?;
    assert_eq!(card.entity, "p-bob");
    let mut homes = card.homes.unwrap();
    homes.sort();
    Some(homes)
}

fn compare(g: &mut Garden, homes: &[String], findings: Vec<c7::CardFinding>) {
    let req = c7::CardDoneRequest {
        homes: Some(homes.to_vec()),
        ..request("p-bob", &[], findings)
    };
    g.garden_card_done(&req, LATER).unwrap();
}

#[test]
fn open_places_of_residence_are_offered_until_compared_though_each_was_read() {
    let mut g = three_homes();
    let all = ["f-ant1", "f-ant2", "f-tbi"];
    // A check of an earlier build read every fact and found nothing.
    g.garden_card_done(&request("p-bob", &all, Vec::new()), LATER)
        .unwrap();
    assert_eq!(homes_of(&g).unwrap(), all, "they do not pass in silence");

    let homes = homes_of(&g).unwrap();
    compare(
        &mut g,
        &homes,
        vec![
            found("f-ant1", Some("f-ant2"), c7::CardRelation::Duplicate),
            found("f-tbi", Some("f-ant2"), c7::CardRelation::Supersedes),
        ],
    );
    assert_eq!(homes_of(&g), None, "one place is left");
    let bob = card(&g, "p-bob", LATER);
    let home = &bob.attributes[0];
    assert_eq!(home.fact.fact_id.as_deref(), Some("f-tbi"));
    assert_eq!(home.others, Vec::<String>::new());
    assert_eq!(bob.past, 1, "Antalya is history until Tbilisi");
}

#[test]
fn places_that_agree_are_compared_once_and_again_when_another_one_comes() {
    let mut g = three_homes();
    let homes = homes_of(&g).unwrap();
    compare(&mut g, &homes, Vec::new());
    assert_eq!(homes_of(&g), None);

    let new = attributed(
        "home_address",
        said("f-new", "p-bob", "Bob rents in Riga.", LATER - DAY),
    );
    g.store_mut().insert_facts(&[new]).unwrap();
    assert_eq!(
        homes_of(&g).unwrap(),
        ["f-ant1", "f-ant2", "f-new", "f-tbi"]
    );
}

#[test]
fn a_place_whose_dispute_lost_its_other_side_is_compared_again() {
    let mut g = three_homes();
    let homes = homes_of(&g).unwrap();
    compare(
        &mut g,
        &homes,
        vec![
            found("f-ant1", Some("f-ant2"), c7::CardRelation::Contradiction),
            found("f-tbi", Some("f-ant2"), c7::CardRelation::Supersedes),
        ],
    );
    assert_eq!(homes_of(&g).unwrap(), ["f-ant1", "f-tbi"]);
}

#[test]
fn a_birthplace_or_a_legal_address_is_no_place_of_residence() {
    let mut store = people_store(&[("p-bob", "Bob")]);
    store.keep_owner("Ada Example", &[]).unwrap();
    let of = |attribute, id| attributed(attribute, said(id, "p-bob", "Bob is known there.", T0));
    store
        .insert_facts(&[
            of("home_city", "f-1"),
            of("birth_city", "f-2"),
            of("legal_address", "f-3"),
            of("residence_permit", "f-4"),
        ])
        .unwrap();
    assert_eq!(homes_of(&lexical(store)), None);
}
