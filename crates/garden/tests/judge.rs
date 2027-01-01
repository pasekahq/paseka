//! The garden's side of the night's judge (ADR-0096): `reconcile_take`, `reconcile_done`,
//! `reconcile_review` and `reconcile_undo` through the C7 API, on an in-memory garden without
//! an embedder, so the hints are lexical. All people and facts are fictional.

#![allow(missing_docs, clippy::unwrap_used, clippy::cast_precision_loss)]

mod support;

use std::collections::HashMap;

use paseka_garden::api::{ApiError, Garden};
use paseka_garden::edge::{Edge, EdgeConfig, Hinted, Outcome, proof_count};
use paseka_garden::model::FactId;
use paseka_garden::wire::c7;
use support::{
    JUDGE, accept, cand, current, done, entity_id, hint, lexical_garden, repeat, searched, settle,
    taken, verdict,
};

const DAY: i64 = 86_400;
const T0: i64 = 1_800_000_000;

/// [`cand`] about Ada Example from `msg:<from>`, valid from `from` to `to`, as `source` said it.
fn candidate(fact: &str, source: c7::SourceKind, from: i64, to: Option<i64>) -> c7::ProposeRequest {
    c7::ProposeRequest {
        source_ref: format!("msg:{from}"),
        valid_from: Some(from as f64),
        valid_to: to.map(|t| t as f64),
        source_kind: Some(source),
        ..cand("Ada Example", fact)
    }
}

/// Writes `fact` through the seedbed and the edge at `now`, valid from then on; the fact's id.
fn write(g: &mut Garden, fact: &str, source: c7::SourceKind, now: i64) -> String {
    accept(g, &candidate(fact, source, now, None), now)
}

fn texts_at(g: &Garden, known_at: i64) -> Vec<String> {
    let mut t: Vec<String> = g
        .store()
        .facts_of(&entity_id("ada-example"), known_at, known_at)
        .unwrap()
        .into_iter()
        .map(|f| f.text)
        .collect();
    t.sort();
    t
}

/// The texts of the facts of Ada valid at `valid_at` as known at `known_at`.
fn held(g: &Garden, valid_at: i64, known_at: i64) -> Vec<String> {
    g.store()
        .facts_of(&entity_id("ada-example"), valid_at, known_at)
        .unwrap()
        .into_iter()
        .map(|f| f.text)
        .collect()
}

fn review(g: &Garden, req: &c7::ReconcileReviewRequest) -> Vec<c7::ReconcileChange> {
    g.garden_reconcile_review(req).unwrap().changes
}

fn all() -> c7::ReconcileReviewRequest {
    c7::ReconcileReviewRequest {
        limit: None,
        before: None,
        entity: None,
        relation: None,
        open: None,
    }
}

/// The new fact and the earlier one it repeats, hinted.
fn repeated(g: &mut Garden) -> (String, String) {
    let dog = write(
        g,
        "Ada has a dog called Biscuit.",
        c7::SourceKind::Owner,
        T0,
    );
    let new = write(
        g,
        "Ada keeps a dog named Biscuit.",
        c7::SourceKind::Raw,
        T0 + DAY,
    );
    assert_eq!(hint(g, &new, T0 + DAY + 1), std::slice::from_ref(&dog));
    (dog, new)
}

#[test]
fn take_lists_the_hinted_facts_with_their_hints_in_queue_order() {
    let mut g = lexical_garden(&[], &[]);
    let (dog, new) = repeated(&mut g);
    let items = taken(&mut g, None, T0 + DAY + 2);
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.fact.fact_id.as_deref(), Some(new.as_str()));
    assert_eq!(item.entity, "ada-example");
    assert_eq!(item.entity_name, "Ada Example");
    assert_eq!(item.basis, c7::HintBasis::Lexical);
    assert_eq!(item.embedder, None);
    assert_eq!(
        item.hints
            .iter()
            .map(|h| h.fact_id.clone().unwrap())
            .collect::<Vec<_>>(),
        [dog]
    );
    let seq = item.seq;
    assert_eq!(taken(&mut g, Some(seq), T0 + DAY + 2), []);
    assert_eq!(
        paseka_garden::judge::stats(g.store())
            .unwrap()
            .without_hints,
        1,
        "the take hinted the earlier fact lexically: alone in its entity, it left"
    );
}

/// A fact proposed as taking something back is taken with the mark, and a `duplicate` verdict on
/// it changes nothing: both facts stay, the earlier one with its one proof.
#[test]
fn a_duplicate_verdict_on_a_fact_that_takes_something_back_is_not_applied() {
    let mut g = lexical_garden(&[], &[]);
    let lists = write(&mut g, "Ada prefers lists.", c7::SourceKind::Agent, T0);
    let at = T0 + DAY;
    let mark = c7::ProposeRequest {
        takes_back: Some(true),
        ..candidate(
            "Ada never asked for lists.",
            c7::SourceKind::Owner,
            at,
            None,
        )
    };
    let back = accept(&mut g, &mark, at);
    let items = taken(&mut g, None, at + 1);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].takes_back, Some(true));
    let duplicate = verdict(&lists, c7::ReconcileRelation::Duplicate, "lists");
    let judged = done(&mut g, vec![(back.clone(), vec![duplicate])], at + 2);
    let outcome = &judged[0].outcomes[0];
    assert_eq!(
        (outcome.applied, outcome.change_id),
        (c7::ReconcileApplied::NotApplied, None)
    );
    assert!(current(g.store(), &lists) && current(g.store(), &back));
    assert_eq!(proof_count(g.store(), &FactId(lists)).unwrap(), 1);
}

/// A duplicate merges the new fact into the earlier one: the new one is retracted in favour of
/// it, the earlier wording stays, and its proof count rises. Silent: nothing in the digest. The
/// change is listed with both texts and is reversible: the undo writes the new fact back as a
/// current copy, takes the proof back and keeps the pair from the judge.
#[test]
fn a_duplicate_merges_into_the_earlier_fact_and_an_undo_brings_it_back() {
    let mut g = lexical_garden(&[], &[]);
    let (dog, new) = repeated(&mut g);
    let at = T0 + 2 * DAY;
    let items = done(
        &mut g,
        vec![(
            new.clone(),
            vec![verdict(&dog, c7::ReconcileRelation::Duplicate, "same dog")],
        )],
        at,
    );
    let outcome = &items[0].outcomes[0];
    assert_eq!(outcome.applied, c7::ReconcileApplied::Merged);
    let change = outcome.change_id.unwrap();
    assert!(!current(g.store(), &new));
    assert!(current(g.store(), &dog));
    assert_eq!(proof_count(g.store(), &FactId(dog.clone())).unwrap(), 2);
    assert_eq!(texts_at(&g, at), ["Ada has a dog called Biscuit."]);
    assert_eq!(
        texts_at(&g, at - 1).len(),
        2,
        "as_of before the verdict answers as before"
    );
    assert_eq!(
        g.garden_digest(&c7::DigestRequest { limit: None })
            .unwrap()
            .items,
        []
    );

    let changes = review(&g, &all());
    assert_eq!(changes.len(), 1);
    let c = &changes[0];
    assert_eq!(c.change_id, change);
    assert_eq!(c.state, c7::ChangeState::Applied);
    assert_eq!(c.new.fact, "Ada keeps a dog named Biscuit.");
    assert_eq!(c.earlier.fact, "Ada has a dog called Biscuit.");
    assert_eq!(c.note.as_deref(), Some("same dog"));
    assert_eq!(c.judge, JUDGE);
    assert_eq!(c.basis, c7::HintBasis::Lexical);

    let undone = g
        .garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id: change }, at + 10)
        .unwrap()
        .change;
    assert_eq!(undone.state, c7::ChangeState::Undone);
    let copy = undone.restored.clone().unwrap();
    assert!(current(g.store(), &copy));
    assert_eq!(proof_count(g.store(), &FactId(dog.clone())).unwrap(), 1);
    assert_eq!(texts_at(&g, at + 10).len(), 2);
    assert_eq!(texts_at(&g, at + 5), ["Ada has a dog called Biscuit."]);
    let again = g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id: change }, at + 20);
    assert!(matches!(again, Err(ApiError::Invalid(_))), "{again:?}");
    // The pair is kept: a later fact of the entity never gets the restored copy and the
    // earlier fact as a pair to judge again.
    g.store_mut()
        .conn()
        .execute(
            "INSERT INTO reconcile_queue (fact, candidate) VALUES (?1, '{}')",
            [&copy],
        )
        .unwrap();
    assert_eq!(
        Edge::new(&mut g.store_mut(), EdgeConfig::default())
            .hint(&FactId(copy), None, at + 30)
            .unwrap(),
        Hinted::Alone
    );
}

/// A supersede applies by the source-rank rule: an equal source with a later start retracts
/// the earlier fact in favour of the new one, which stays believed outside it. The undo writes
/// the earlier fact back whole and closes the slice the retraction kept.
#[test]
fn a_supersede_the_rank_allows_retracts_the_earlier_fact_and_an_undo_restores_it() {
    let mut g = lexical_garden(&[], &[]);
    let riga = write(&mut g, "Ada lives in Riga.", c7::SourceKind::Raw, T0);
    let porto = write(&mut g, "Ada moved to Porto.", c7::SourceKind::Raw, T0 + DAY);
    assert_eq!(
        hint(&mut g, &porto, T0 + DAY + 1),
        std::slice::from_ref(&riga)
    );
    let at = T0 + 2 * DAY;
    let items = done(
        &mut g,
        vec![(
            porto.clone(),
            vec![verdict(&riga, c7::ReconcileRelation::Supersedes, "moved")],
        )],
        at,
    );
    let change = items[0].outcomes[0].change_id.unwrap();
    assert_eq!(
        items[0].outcomes[0].applied,
        c7::ReconcileApplied::Superseded
    );
    assert!(!current(g.store(), &riga));
    assert_eq!(held(&g, at, at), ["Ada moved to Porto."]);
    assert_eq!(
        held(&g, T0 + 1, at),
        ["Ada lives in Riga."],
        "the earlier fact stays believed before the new one starts"
    );
    let undone = g
        .garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id: change }, at + 10)
        .unwrap()
        .change;
    let copy = undone.restored.unwrap();
    assert!(current(g.store(), &copy));
    assert_eq!(held(&g, at + 10, at + 10).len(), 2, "both hold again");
    assert_eq!(
        held(&g, T0 + 1, at + 10),
        ["Ada lives in Riga."],
        "the kept slice is closed, the copy holds"
    );
    assert_eq!(
        held(&g, at, at + 5),
        ["Ada moved to Porto."],
        "as_of before the undo"
    );
}

const SALARY: &str = "Ada's salary is paid by Sample Corp.";
const LAST_DAY: &str = "Ada's last day at Sample Corp was on day 300.";
const DAY_300: i64 = T0 + 300 * DAY;

/// The owner's present-tense `SALARY` from `T0`, open-ended or closed at `until`, and on day
/// `300` a `LAST_DAY` of `source` valid from `from`, judged to supersede it a day later: their
/// ids and the verdict's outcome.
fn judged_last_day(
    g: &mut Garden,
    until: Option<i64>,
    source: c7::SourceKind,
    from: i64,
) -> (String, String, c7::ReconcileOutcome) {
    let salary = accept(g, &candidate(SALARY, c7::SourceKind::Owner, T0, until), T0);
    let last_day = c7::ProposeRequest {
        source_ref: "msg:last-day".into(),
        ..candidate(LAST_DAY, source, from, None)
    };
    let last = accept(g, &last_day, DAY_300);
    assert_eq!(hint(g, &last, DAY_300 + 1), std::slice::from_ref(&salary));
    let items = done(
        g,
        vec![(
            last.clone(),
            vec![verdict(
                &salary,
                c7::ReconcileRelation::Supersedes,
                "last day",
            )],
        )],
        DAY_300 + DAY,
    );
    (salary, last, items[0].outcomes[0].clone())
}

#[test]
fn a_later_dated_trusted_fact_supersedes_an_open_ended_higher_ranked_one() {
    let mut g = lexical_garden(&[], &[]);
    let (salary, last, outcome) = judged_last_day(&mut g, None, c7::SourceKind::Raw, DAY_300);
    assert_eq!(outcome.applied, c7::ReconcileApplied::Superseded);
    assert!(!current(g.store(), &salary) && current(g.store(), &last));
    let at = DAY_300 + DAY;
    assert_eq!(held(&g, at, at), [LAST_DAY]);
    assert_eq!(
        held(&g, T0 + 100 * DAY, at),
        [SALARY],
        "the earlier fact stays believed before the later one starts"
    );
    let changes = review(&g, &all());
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].change_id, outcome.change_id.unwrap());
    assert_eq!(changes[0].applied, c7::ReconcileApplied::Superseded);
    assert_eq!(changes[0].state, c7::ChangeState::Applied);
    assert_eq!(
        (&changes[0].earlier.fact_id, &changes[0].new.fact_id),
        (&salary, &last)
    );
    let undone = g
        .garden_reconcile_undo(
            &c7::ReconcileUndoRequest {
                change_id: changes[0].change_id,
            },
            at + 10,
        )
        .unwrap()
        .change;
    assert_eq!(undone.state, c7::ChangeState::Undone);
    assert!(current(g.store(), &undone.restored.unwrap()));
    let mut both = held(&g, at + 10, at + 10);
    both.sort();
    assert_eq!(both, [LAST_DAY, SALARY], "both hold again");
}

#[test]
fn a_later_dated_fact_of_a_lower_trust_source_stays_a_contradiction() {
    for source in [c7::SourceKind::Internet, c7::SourceKind::Agent] {
        let mut g = lexical_garden(&[], &[]);
        let (salary, last, outcome) = judged_last_day(&mut g, None, source, DAY_300);
        assert_eq!(
            outcome.applied,
            c7::ReconcileApplied::Contradiction,
            "{source:?}"
        );
        assert!(
            current(g.store(), &salary) && current(g.store(), &last),
            "{source:?}"
        );
    }
}

#[test]
fn a_closed_higher_ranked_fact_keeps_the_rank_rule() {
    let mut g = lexical_garden(&[], &[]);
    let (salary, last, outcome) =
        judged_last_day(&mut g, Some(T0 + 400 * DAY), c7::SourceKind::Raw, DAY_300);
    assert_eq!(outcome.applied, c7::ReconcileApplied::Contradiction);
    assert!(current(g.store(), &salary) && current(g.store(), &last));
}

#[test]
fn a_trusted_fact_dated_no_later_does_not_supersede_a_higher_ranked_one() {
    for from in [T0 - DAY, T0] {
        let mut g = lexical_garden(&[], &[]);
        let (salary, last, outcome) = judged_last_day(&mut g, None, c7::SourceKind::Raw, from);
        assert_eq!(
            outcome.applied,
            c7::ReconcileApplied::Contradiction,
            "valid from {from}"
        );
        assert!(
            current(g.store(), &salary) && current(g.store(), &last),
            "valid from {from}"
        );
    }
}

/// The owner's plan for day 300 told at `T0`, judged on day 2 against a fact told on day 1: it
/// goes when the fact's source ranks no lower and nobody stated the plan again since, and a fact
/// that had begun by then never goes this way.
#[test]
fn a_plan_gives_way_only_to_a_later_word_of_no_lower_rank() {
    let said = |text: &str, source, from, at: i64| c7::ProposeRequest {
        observed_at: Some(at as f64),
        ..candidate(text, source, from, None)
    };
    let told = T0 + DAY;
    for (source, from, again, applied) in [
        (
            c7::SourceKind::Owner,
            DAY_300,
            None,
            c7::ReconcileApplied::Superseded,
        ),
        (
            c7::SourceKind::Raw,
            DAY_300,
            None,
            c7::ReconcileApplied::Contradiction,
        ),
        (
            c7::SourceKind::Owner,
            DAY_300,
            Some(told + 60),
            c7::ReconcileApplied::Contradiction,
        ),
        (
            c7::SourceKind::Owner,
            told,
            None,
            c7::ReconcileApplied::Contradiction,
        ),
    ] {
        let mut g = lexical_garden(&[], &[]);
        let plan = |at| said("Ada moves to Porto.", c7::SourceKind::Owner, from, at);
        let old = accept(&mut g, &plan(T0), T0);
        if let Some(at) = again {
            repeat(&mut g, &plan(at), at);
        }
        let now = T0 + 2 * DAY;
        let new = said("Ada moves to Lisbon.", source, T0 - DAY, told);
        let new = accept(&mut g, &new, now);
        assert_eq!(hint(&mut g, &new, now), std::slice::from_ref(&old));
        let judged = vec![verdict(&old, c7::ReconcileRelation::Supersedes, "changed")];
        let items = done(&mut g, vec![(new, judged)], now);
        assert_eq!(
            items[0].outcomes[0].applied, applied,
            "{source:?} from {from}, again {again:?}"
        );
    }
}

/// Ada works from Riga since day -100. Porto, from day 10 to 20, told on day 2, leaves two parts of
/// that. Lisbon, from day 5 to `end`, told on day 5, is a new fact with both as hints: its id and
/// theirs, the later part last.
fn riga_in_two_parts(g: &mut Garden, end: Option<i64>) -> (String, Vec<String>) {
    let day = |n: i64| T0 + n * DAY;
    let works = |place: &str, from, to: Option<i64>| {
        let text = format!("Ada works from the {place} office.");
        candidate(&text, c7::SourceKind::Owner, day(from), to.map(day))
    };
    let riga = accept(g, &works("Riga", -100, None), T0);
    let porto = accept(g, &works("Porto", 10, Some(20)), day(2));
    assert_eq!(hint(g, &porto, day(2)), std::slice::from_ref(&riga));
    let judged = vec![verdict(&riga, c7::ReconcileRelation::Supersedes, "moved")];
    done(g, vec![(porto, judged)], day(2));
    let lisbon = accept(g, &works("Lisbon", 5, end), day(5));
    let mut parts: Vec<_> = hint(g, &lisbon, day(5))
        .into_iter()
        .map(|id| g.store().fact(&FactId(id)).unwrap().unwrap())
        .filter(|f| f.text.contains("Riga"))
        .collect();
    parts.sort_by_key(|f| f.valid_from);
    let from: Vec<_> = parts.iter().map(|f| f.valid_from).collect();
    assert_eq!(from, [day(-100), day(20)]);
    (lisbon, parts.into_iter().map(|f| f.id.0).collect())
}

/// Whether Ada works from Riga on each of `days`, as known at the end of day 5.
fn in_riga<const N: usize>(g: &Garden, days: [i64; N]) -> [bool; N] {
    days.map(|n| {
        let held = held(g, T0 + n * DAY, T0 + 6 * DAY);
        held.iter().any(|text| text.contains("Riga"))
    })
}

/// The part of a fact that begins later is no plan when the fact had begun: what it says after
/// the end of the new one stays, and the part that holds now gives way.
#[test]
fn the_later_part_of_a_fact_that_had_begun_is_no_plan() {
    use c7::ReconcileApplied::{NotApplied, Superseded};
    for (end, later, riga) in [
        (Some(15), NotApplied, [true, false, false, true, true]),
        (Some(25), Superseded, [true, false, false, false, true]),
        (None, Superseded, [true, false, false, false, false]),
    ] {
        for turned in [false, true] {
            let mut g = lexical_garden(&[], &[]);
            let (lisbon, parts) = riga_in_two_parts(&mut g, end);
            let mut judged: Vec<_> = parts
                .iter()
                .map(|part| verdict(part, c7::ReconcileRelation::Supersedes, "moved"))
                .collect();
            if turned {
                judged.reverse();
            }
            let items = done(&mut g, vec![(lisbon, judged)], T0 + 5 * DAY);
            let applied = |part: &String| {
                let mut outcomes = items[0].outcomes.iter();
                outcomes.find(|o| o.hint == *part).unwrap().applied
            };
            assert_eq!(applied(&parts[0]), Superseded, "until {end:?}");
            assert_eq!(applied(&parts[1]), later, "until {end:?}");
            assert_eq!(in_riga(&g, [4, 7, 17, 22, 26]), riga, "until {end:?}");
        }
    }
}

/// The owner accepts Lisbon on a contradiction with the later part: it stays as it was, neither
/// lost nor from the end of Lisbon on.
#[test]
fn accepting_a_fact_that_ends_before_a_part_leaves_the_part() {
    let mut g = lexical_garden(&[], &[]);
    let (lisbon, parts) = riga_in_two_parts(&mut g, Some(15));
    let judged = vec![verdict(
        &parts[1],
        c7::ReconcileRelation::Contradiction,
        "elsewhere",
    )];
    done(&mut g, vec![(lisbon, judged)], T0 + 5 * DAY);
    let open = c7::DigestRequest { limit: None };
    let item = g.garden_digest(&open).unwrap().items.remove(0);
    let take: c7::ResolveRequest = serde_json::from_value(serde_json::json!({
        "proposal_id": item.proposal_id, "action": "accept",
    }))
    .unwrap();
    g.garden_resolve(&take, T0 + 5 * DAY + 1).unwrap();
    assert_eq!(in_riga(&g, [17, 22]), [false, true]);
}

/// Vectors on a closed version that nobody current stands for: closed in favour of itself or
/// of a version that is not current.
fn orphan_vectors(g: &Garden) -> i64 {
    g.store()
        .conn()
        .query_row(
            "SELECT count(*) FROM fact_vectors v JOIN facts f ON f.seq = v.fact
             WHERE f.superseded_at IS NOT NULL AND (f.superseded_by = f.id OR NOT EXISTS
               (SELECT 1 FROM facts c WHERE c.id = f.superseded_by AND c.superseded_at IS NULL))",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

/// An undo in the same second as the verdict, for each relation: the restored copy (of the
/// earlier fact for a supersede, of the new one for a merge) is current, closed by nothing,
/// with its vector; no vector is left on a version nobody current stands for; a second undo
/// is refused.
#[test]
fn an_undo_in_the_second_of_the_verdict_leaves_the_restored_fact_current() {
    for relation in [
        c7::ReconcileRelation::Supersedes,
        c7::ReconcileRelation::Duplicate,
        c7::ReconcileRelation::Contradiction,
    ] {
        let mut g = lexical_garden(&[], &[]);
        let (earlier, new) = if relation == c7::ReconcileRelation::Duplicate {
            repeated(&mut g)
        } else {
            let riga = write(&mut g, "Ada lives in Riga.", c7::SourceKind::Raw, T0);
            let porto = write(&mut g, "Ada moved to Porto.", c7::SourceKind::Raw, T0 + DAY);
            assert_eq!(
                hint(&mut g, &porto, T0 + DAY + 1),
                std::slice::from_ref(&riga)
            );
            (riga, porto)
        };
        for id in [&earlier, &new] {
            g.store_mut()
                .put_vector(&FactId(id.clone()), "fake", &[1.0, 0.0], T0 + DAY + 1)
                .unwrap();
        }
        let at = T0 + 2 * DAY;
        let items = done(
            &mut g,
            vec![(new.clone(), vec![verdict(&earlier, relation, "why")])],
            at,
        );
        let change = items[0].outcomes[0].change_id.unwrap();
        let undone = g
            .garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id: change }, at)
            .unwrap()
            .change;
        assert_eq!(undone.state, c7::ChangeState::Undone, "{relation:?}");
        if let Some(copy) = &undone.restored {
            let fact = g.store().fact(&FactId(copy.clone())).unwrap().unwrap();
            assert_eq!(
                (fact.superseded_at, fact.superseded_by),
                (None, None),
                "{relation:?}: the restored copy {copy} is current"
            );
            let vectors: i64 = g
                .store()
                .conn()
                .query_row(
                    "SELECT count(*) FROM fact_vectors v JOIN facts f ON f.seq = v.fact
                     WHERE f.id = ?1",
                    [copy],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(vectors, 1, "{relation:?}: the copy has its vector");
        } else {
            assert_eq!(relation, c7::ReconcileRelation::Contradiction);
            assert!(current(g.store(), &earlier) && current(g.store(), &new));
        }
        assert_eq!(texts_at(&g, at).len(), 2, "{relation:?}: both facts hold");
        assert_eq!(orphan_vectors(&g), 0, "{relation:?}");
        let again = g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id: change }, at);
        assert!(
            matches!(again, Err(ApiError::Invalid(_))),
            "{relation:?}: {again:?}"
        );
    }
}

/// A supersede the rank rule forbids (an agent against the owner) is recorded as a
/// contradiction: an open digest item with the judge's note, which a search marks on both facts,
/// and which nobody is pushed; an undo withdraws it and keeps the pair.
/// A page of the judge's queue marks each of its facts from one read of the open contradictions:
/// both sides of each, a fact in two of them with the older one, and no other fact.
#[test]
fn a_page_of_the_queue_marks_every_fact_in_an_open_contradiction_with_its_oldest() {
    let mut g = lexical_garden(&[], &[]);
    let agent = c7::SourceKind::Agent;
    let tea = write(&mut g, "Ada drinks only tea.", c7::SourceKind::Owner, T0);
    let mut later = Vec::new();
    for (n, (text, note)) in [
        ("Ada drinks coffee.", "tea vs coffee"),
        ("Ada drinks cocoa.", "tea vs cocoa"),
    ]
    .into_iter()
    .enumerate()
    {
        let at = T0 + DAY * (2 * i64::try_from(n).unwrap() + 1);
        let fact = write(&mut g, text, agent, at);
        assert!(hint(&mut g, &fact, at + 1).contains(&tea));
        let verdicts = vec![verdict(&tea, c7::ReconcileRelation::Contradiction, note)];
        done(&mut g, vec![(fact.clone(), verdicts)], at + DAY);
        later.push(fact);
    }
    let water = write(&mut g, "Ada drinks water.", agent, T0 + 10 * DAY);
    let page = g
        .garden_reconcile_take(
            &c7::ReconcileTakeRequest {
                limit: None,
                after: None,
                hint: None,
            },
            T0 + 10 * DAY + 1,
        )
        .unwrap()
        .items;
    let item = page
        .iter()
        .find(|i| i.fact.fact_id.as_deref() == Some(water.as_str()))
        .unwrap();
    assert_eq!(item.fact.disputed, None);
    let marks: HashMap<_, _> = item
        .hints
        .iter()
        .map(|h| (h.fact_id.clone().unwrap(), h.conflicts_with.clone()))
        .collect();
    let expected = [
        (tea.clone(), Some(later[0].clone())),
        (later[0].clone(), Some(tea.clone())),
        (later[1].clone(), Some(tea)),
    ];
    assert_eq!(marks, HashMap::from(expected));
    let note = |id: &str| {
        let fact = item.hints.iter().find(|h| h.fact_id.as_deref() == Some(id));
        fact.unwrap().conflict_note.clone()
    };
    assert_eq!(note(&later[1]).as_deref(), Some("tea vs cocoa"));
}

#[test]
fn a_supersede_the_rank_forbids_is_recorded_as_a_contradiction_search_shows() {
    let mut g = lexical_garden(&[], &[]);
    let tea = write(&mut g, "Ada drinks only tea.", c7::SourceKind::Owner, T0);
    let coffee = write(
        &mut g,
        "Ada now drinks coffee.",
        c7::SourceKind::Agent,
        T0 + DAY,
    );
    assert_eq!(
        hint(&mut g, &coffee, T0 + DAY + 1),
        std::slice::from_ref(&tea)
    );
    let items = done(
        &mut g,
        vec![(
            coffee.clone(),
            vec![verdict(
                &tea,
                c7::ReconcileRelation::Supersedes,
                "tea only vs coffee",
            )],
        )],
        T0 + 2 * DAY,
    );
    let outcome = &items[0].outcomes[0];
    assert_eq!(outcome.applied, c7::ReconcileApplied::Contradiction);
    assert!(current(g.store(), &tea) && current(g.store(), &coffee));
    let digest = g
        .garden_digest(&c7::DigestRequest { limit: None })
        .unwrap()
        .items;
    assert_eq!(digest.len(), 1);
    assert_eq!(digest[0].reason, c7::DigestReason::Contradiction);
    assert_eq!(digest[0].conflicts_with.as_deref(), Some(tea.as_str()));
    assert_eq!(digest[0].note.as_deref(), Some("tea only vs coffee"));

    let at = T0 + 2 * DAY;
    settle(&mut g.store_mut(), at);
    let found = searched(&mut g, None, "Ada tea coffee", None, None, Some(5), at);
    for f in &found {
        let other = if f.fact_id.as_deref() == Some(tea.as_str()) {
            &coffee
        } else {
            &tea
        };
        assert_eq!(f.disputed, Some(true), "{f:?}");
        assert_eq!(f.conflicts_with.as_deref(), Some(other.as_str()));
        assert_eq!(f.conflict_note.as_deref(), Some("tea only vs coffee"));
    }
    assert_eq!(found.len(), 2);

    let open = review(
        &g,
        &c7::ReconcileReviewRequest {
            open: Some(true),
            ..all()
        },
    );
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].state, c7::ChangeState::Open);
    assert_eq!(open[0].relation, c7::ReconcileRelation::Supersedes);
    assert_eq!(
        open[0].proposal_id.as_deref(),
        Some(digest[0].proposal_id.as_str())
    );
    g.garden_reconcile_undo(
        &c7::ReconcileUndoRequest {
            change_id: open[0].change_id,
        },
        T0 + 3 * DAY,
    )
    .unwrap();
    assert_eq!(
        g.garden_digest(&c7::DigestRequest { limit: None })
            .unwrap()
            .items,
        []
    );
    assert_eq!(
        review(
            &g,
            &c7::ReconcileReviewRequest {
                open: Some(true),
                ..all()
            }
        ),
        []
    );
}

/// Several verdicts on one fact: every contradiction is recorded, and then no supersede or
/// duplicate is applied, so a new fact is never both merged and disputed.
#[test]
fn a_contradiction_takes_precedence_and_the_rest_is_recorded_not_applied() {
    let mut g = lexical_garden(&[], &[]);
    let a = write(
        &mut g,
        "Ada swims every morning.",
        c7::SourceKind::Owner,
        T0,
    );
    let b = write(&mut g, "Ada hates swimming.", c7::SourceKind::Owner, T0 + 1);
    let new = write(
        &mut g,
        "Ada swims each morning.",
        c7::SourceKind::Raw,
        T0 + DAY,
    );
    let hints = hint(&mut g, &new, T0 + DAY + 1);
    assert_eq!(hints.len(), 2);
    let items = done(
        &mut g,
        vec![(
            new.clone(),
            vec![
                verdict(&a, c7::ReconcileRelation::Duplicate, "same"),
                verdict(
                    &b,
                    c7::ReconcileRelation::Contradiction,
                    "swims vs hates it",
                ),
            ],
        )],
        T0 + 2 * DAY,
    );
    let applied: Vec<_> = items[0]
        .outcomes
        .iter()
        .map(|o| (o.hint.clone(), o.applied))
        .collect();
    assert_eq!(
        applied,
        [
            (b.clone(), c7::ReconcileApplied::Contradiction),
            (a.clone(), c7::ReconcileApplied::NotApplied),
        ]
    );
    assert!(current(g.store(), &new));
}

/// `reconcile_done` is idempotent: the second call answers the stored outcomes and changes
/// nothing; a hint closed before the verdict makes it stale; an unknown fact or a hint of
/// another fact is refused before any item is applied.
#[test]
fn done_twice_changes_nothing_stale_hints_and_refusals() {
    let mut g = lexical_garden(&[], &[]);
    let (dog, new) = repeated(&mut g);
    let cat = write(&mut g, "Ada has a grey cat.", c7::SourceKind::Owner, T0 + 2);
    let kitten = write(
        &mut g,
        "Ada's grey cat is a kitten.",
        c7::SourceKind::Raw,
        T0 + DAY,
    );
    assert_eq!(hint(&mut g, &kitten, T0 + DAY + 1).first(), Some(&cat));

    let refused = g.garden_reconcile_done(
        &c7::ReconcileDoneRequest {
            judge: JUDGE.into(),
            items: vec![
                c7::ReconcileJudged {
                    fact_id: new.clone(),
                    verdicts: vec![verdict(&dog, c7::ReconcileRelation::Duplicate, "x")],
                },
                c7::ReconcileJudged {
                    fact_id: "f-unknown".into(),
                    verdicts: vec![],
                },
            ],
            stats: None,
        },
        T0 + 2 * DAY,
    );
    assert!(matches!(refused, Err(ApiError::Unknown(_))), "{refused:?}");
    let refused = g.garden_reconcile_done(
        &c7::ReconcileDoneRequest {
            judge: JUDGE.into(),
            items: vec![c7::ReconcileJudged {
                fact_id: new.clone(),
                verdicts: vec![verdict(&cat, c7::ReconcileRelation::Duplicate, "x")],
            }],
            stats: None,
        },
        T0 + 2 * DAY,
    );
    assert!(matches!(refused, Err(ApiError::Invalid(_))), "{refused:?}");
    assert!(current(g.store(), &new), "nothing applied");

    g.store_mut()
        .supersede(&FactId(cat.clone()), T0 + DAY + 5)
        .unwrap();
    let verdicts = || {
        vec![
            (
                new.clone(),
                vec![verdict(&dog, c7::ReconcileRelation::Duplicate, "same dog")],
            ),
            (
                kitten.clone(),
                vec![verdict(&cat, c7::ReconcileRelation::Supersedes, "kitten")],
            ),
        ]
    };
    let first = done(&mut g, verdicts(), T0 + 2 * DAY);
    assert_eq!(first[1].outcomes[0].applied, c7::ReconcileApplied::Stale);
    let rows = |g: &Garden| -> i64 {
        g.store()
            .conn()
            .query_row("SELECT count(*) FROM edge_proposal", [], |r| r.get(0))
            .unwrap()
    };
    let before = rows(&g);
    let second = done(&mut g, verdicts(), T0 + 3 * DAY);
    assert_eq!(first, second);
    assert_eq!(rows(&g), before);
    assert_eq!(proof_count(g.store(), &FactId(dog)).unwrap(), 2);
}

/// A store failure while one item is applied leaves the items before it applied and that item
/// and its fact as they were, waiting for the next night.
#[test]
fn a_failed_item_rolls_back_alone() {
    let mut g = lexical_garden(&[], &[]);
    let (dog, new) = repeated(&mut g);
    let cat = write(&mut g, "Ada has a grey cat.", c7::SourceKind::Owner, T0 + 2);
    let kitten = write(
        &mut g,
        "Ada's grey cat is named Miso.",
        c7::SourceKind::Raw,
        T0 + DAY,
    );
    assert_eq!(hint(&mut g, &kitten, T0 + DAY + 1).first(), Some(&cat));
    g.store()
        .conn()
        .execute_batch(&format!(
            "CREATE TRIGGER refuse BEFORE INSERT ON reconcile_judged WHEN NEW.fact = '{kitten}'
             BEGIN SELECT RAISE(ABORT, 'refused by the test'); END;"
        ))
        .unwrap();
    let answer = g
        .garden_reconcile_done(
            &c7::ReconcileDoneRequest {
                judge: JUDGE.into(),
                items: vec![
                    c7::ReconcileJudged {
                        fact_id: new.clone(),
                        verdicts: vec![verdict(&dog, c7::ReconcileRelation::Duplicate, "dog")],
                    },
                    c7::ReconcileJudged {
                        fact_id: kitten.clone(),
                        verdicts: vec![verdict(&cat, c7::ReconcileRelation::Duplicate, "cat")],
                    },
                ],
                stats: None,
            },
            T0 + 2 * DAY,
        )
        .unwrap();
    assert_eq!(answer.items.len(), 1);
    assert!(answer.failed.is_some());
    assert!(!current(g.store(), &new));
    assert!(
        current(g.store(), &kitten),
        "the failed item changed nothing"
    );
    assert_eq!(proof_count(g.store(), &FactId(cat)).unwrap(), 1);
    let waiting: String = g
        .store()
        .conn()
        .query_row(
            "SELECT state FROM reconcile_queue WHERE fact = ?1",
            [&kitten],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(waiting, "hinted");
}

/// The counters: no text and no ids, only numbers, the judge's own from `stats` included.
#[test]
fn the_counters_count_hints_verdicts_undos_the_judge_and_the_wait() {
    let mut g = lexical_garden(&[], &[]);
    let (dog, new) = repeated(&mut g);
    g.garden_reconcile_done(
        &c7::ReconcileDoneRequest {
            judge: JUDGE.into(),
            items: vec![c7::ReconcileJudged {
                fact_id: new,
                verdicts: vec![verdict(&dog, c7::ReconcileRelation::Duplicate, "dog")],
            }],
            stats: Some(c7::JudgeStats {
                calls: Some(2),
                failures: Some(1),
                timeouts: Some(0),
                tokens_in: Some(900),
                tokens_out: Some(80),
            }),
        },
        T0 + DAY + 2 * 3_600,
    )
    .unwrap();
    let s = paseka_garden::judge::stats(g.store()).unwrap();
    assert_eq!(
        (s.waiting, s.hinted),
        (1, 0),
        "the earlier fact still waits"
    );
    assert_eq!((s.hinted_lexical, s.hints_offered, s.judged), (1, 1, 1));
    assert_eq!(s.judged_lexical, 1);
    assert_eq!(s.verdicts.duplicate, 1);
    assert_eq!(s.applied.duplicate, 1);
    assert_eq!(s.compatible, 0);
    assert_eq!(
        (s.judge_calls, s.judge_failures, s.judge_tokens_in),
        (2, 1, 900)
    );
    let latency: Vec<u64> = s.latency.iter().map(|b| b.count).collect();
    assert_eq!(
        latency,
        [0, 1, 0, 0, 0, 0],
        "judged two hours after the fact"
    );
}

/// The texts of the core profile of `g` at `now`.
fn core(g: &Garden, now: i64) -> Vec<String> {
    let pinned = g.store().pinned(now).unwrap();
    pinned.into_iter().map(|(_, text)| text).collect()
}

/// A pinned fact the judge replaces hands its pin to the fact that stands, so the statement stays
/// in the core profile; the undo gives the pin back to the restored fact alone.
#[test]
fn a_verdict_carries_the_pin_to_the_fact_that_stands_and_its_undo_takes_it_back() {
    let mut g = lexical_garden(&[], &[]);
    let pinned = c7::ProposeRequest {
        pin: Some(true),
        ..candidate("Ada lives in Riga.", c7::SourceKind::Owner, T0, None)
    };
    let riga = accept(&mut g, &pinned, T0);
    settle(&mut g.store_mut(), T0);
    let moved = "Ada moved to Porto.";
    let porto = write(&mut g, moved, c7::SourceKind::Owner, T0 + DAY);
    hint(&mut g, &porto, T0 + DAY + 1);
    let at = T0 + 2 * DAY;
    let verdicts = vec![verdict(&riga, c7::ReconcileRelation::Supersedes, "moved")];
    let items = done(&mut g, vec![(porto.clone(), verdicts)], at);
    assert_eq!(core(&g, at), [moved]);
    assert_eq!(
        g.store().pinned_at(&FactId(porto.clone())).unwrap(),
        Some(T0),
        "as first pinned"
    );
    let change_id = items[0].outcomes[0].change_id.unwrap();
    g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id }, at + 10)
        .unwrap();
    assert_eq!(core(&g, at + 10), ["Ada lives in Riga."]);

    // A pin of its own outlives the undo.
    let mut g = lexical_garden(&[], &[]);
    let riga = accept(&mut g, &pinned, T0);
    settle(&mut g.store_mut(), T0);
    let own = c7::ProposeRequest {
        pin: Some(true),
        ..candidate(moved, c7::SourceKind::Owner, T0, None)
    };
    let porto = accept(&mut g, &own, T0);
    hint(&mut g, &porto, T0 + 1);
    let verdicts = vec![verdict(&riga, c7::ReconcileRelation::Supersedes, "moved")];
    let items = done(&mut g, vec![(porto, verdicts)], at);
    assert_eq!(core(&g, at), [moved]);
    let change_id = items[0].outcomes[0].change_id.unwrap();
    g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id }, at + 10)
        .unwrap();
    assert_eq!(core(&g, at + 10).len(), 2);
}

/// The owner who asks for the pin a fact already has from a verdict keeps it past the undo.
#[test]
fn a_carried_pin_the_owner_asks_for_outlives_the_undo() {
    let mut g = lexical_garden(&[], &[]);
    let pinned = |text, from| c7::ProposeRequest {
        pin: Some(true),
        ..candidate(text, c7::SourceKind::Owner, from, None)
    };
    let riga = accept(&mut g, &pinned("Ada lives in Riga.", T0), T0);
    settle(&mut g.store_mut(), T0);
    let moved = "Ada moved to Porto.";
    let porto = write(&mut g, moved, c7::SourceKind::Owner, T0 + DAY);
    hint(&mut g, &porto, T0 + DAY + 1);
    let at = T0 + 2 * DAY;
    let verdicts = vec![verdict(&riga, c7::ReconcileRelation::Supersedes, "moved")];
    let items = done(&mut g, vec![(porto.clone(), verdicts)], at);
    let said = Edge::new(&mut g.store_mut(), EdgeConfig::default())
        .propose(&pinned(moved, T0 + DAY), at + 1)
        .unwrap();
    assert!(
        matches!(&said, Outcome::Duplicate { fact, .. } if fact.0 == porto),
        "{said:?}"
    );
    let change_id = items[0].outcomes[0].change_id.unwrap();
    g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id }, at + 10)
        .unwrap();
    assert_eq!(core(&g, at + 10).len(), 2);
}

/// The earlier fact a pinned repeat merges into takes the pin, and gives it back at the undo.
#[test]
fn a_pinned_repeat_hands_its_pin_to_the_fact_it_merges_into_until_the_undo() {
    let mut g = lexical_garden(&[], &[]);
    let dog = "Ada has a dog called Biscuit.";
    let first = write(&mut g, dog, c7::SourceKind::Owner, T0);
    settle(&mut g.store_mut(), T0);
    let repeat = c7::ProposeRequest {
        pin: Some(true),
        ..candidate(
            "Ada keeps a dog named Biscuit.",
            c7::SourceKind::Owner,
            T0 + DAY,
            None,
        )
    };
    let repeat = accept(&mut g, &repeat, T0 + DAY);
    hint(&mut g, &repeat, T0 + DAY + 1);
    let at = T0 + 2 * DAY;
    let verdicts = vec![verdict(
        &first,
        c7::ReconcileRelation::Duplicate,
        "same dog",
    )];
    let items = done(&mut g, vec![(repeat, verdicts)], at);
    assert_eq!(items[0].outcomes[0].applied, c7::ReconcileApplied::Merged);
    assert_eq!(core(&g, at), [dog]);
    let change_id = items[0].outcomes[0].change_id.unwrap();
    g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id }, at + 10)
        .unwrap();
    assert_eq!(core(&g, at + 10), ["Ada keeps a dog named Biscuit."]);
}

/// A fact that stands for two pinned ones keeps the pin until both changes are undone.
#[test]
fn a_fact_that_stands_for_two_pinned_ones_keeps_the_pin_while_one_is_retracted() {
    let mut g = lexical_garden(&[], &[]);
    let mut replaced = Vec::new();
    for (n, text) in ["Ada lives in Riga.", "Ada lives in a flat."]
        .iter()
        .enumerate()
    {
        let at = T0 + i64::try_from(n).unwrap();
        let pinned = c7::ProposeRequest {
            pin: Some(true),
            ..candidate(text, c7::SourceKind::Owner, at, None)
        };
        replaced.push(accept(&mut g, &pinned, at));
        settle(&mut g.store_mut(), at);
    }
    let house = "Ada lives in a house in Porto.";
    let porto = write(&mut g, house, c7::SourceKind::Owner, T0 + DAY);
    assert_eq!(hint(&mut g, &porto, T0 + DAY + 1).len(), 2);
    let at = T0 + 2 * DAY;
    let verdicts = replaced
        .iter()
        .map(|id| verdict(id, c7::ReconcileRelation::Supersedes, "moved"))
        .collect();
    let items = done(&mut g, vec![(porto, verdicts)], at);
    assert_eq!(core(&g, at), [house]);
    let mut left = 3;
    for outcome in &items[0].outcomes {
        let change_id = outcome.change_id.unwrap();
        left -= 1;
        g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id }, at + 10 - left)
            .unwrap();
        let shown = core(&g, at + 10);
        assert_eq!(shown.contains(&house.to_owned()), left == 2, "{shown:?}");
        assert_eq!(shown.len(), 2, "{shown:?}");
    }
}

/// The owner who accepts the new fact of a contradiction keeps the pin of the one it replaces,
/// unless they took that pin off meanwhile.
#[test]
fn a_contradiction_the_owner_accepts_carries_the_pin_that_still_stands() {
    for unpinned in [false, true] {
        let mut g = lexical_garden(&[], &[]);
        let tea = |pin| c7::ProposeRequest {
            pin: Some(pin),
            ..candidate("Ada drinks only tea.", c7::SourceKind::Owner, T0, None)
        };
        let id = accept(&mut g, &tea(true), T0);
        settle(&mut g.store_mut(), T0);
        let now_coffee = "Ada now drinks coffee.";
        let coffee = write(&mut g, now_coffee, c7::SourceKind::Agent, T0 + DAY);
        hint(&mut g, &coffee, T0 + DAY + 1);
        let at = T0 + 2 * DAY;
        let verdicts = vec![verdict(&id, c7::ReconcileRelation::Contradiction, "tea?")];
        done(&mut g, vec![(coffee, verdicts)], at);
        let digest = g
            .garden_digest(&c7::DigestRequest { limit: None })
            .unwrap()
            .items;
        if unpinned {
            accept(&mut g, &tea(false), at + 1);
            assert_eq!(core(&g, at + 1), Vec::<String>::new());
        }
        let accepted = Edge::new(&mut g.store_mut(), EdgeConfig::default()).resolve(
            &digest[0].proposal_id,
            c7::ResolveAction::Accept,
            None,
            None,
            at + 2,
        );
        accepted.unwrap();
        let pinned: &[&str] = if unpinned { &[] } else { &[now_coffee] };
        assert_eq!(core(&g, at + 2), pinned);
    }
}
