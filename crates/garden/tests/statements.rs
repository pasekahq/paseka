//! Who stated a fact and how often, as C7 `search` counts it (ADR-0046 section 5): the kind of the
//! first source and the observations of the owner, of agents, of other sources and of an unknown
//! one. All people and facts are fictional.

#![allow(missing_docs, clippy::unwrap_used, clippy::cast_precision_loss)]

mod support;

use paseka_garden::api::Garden;
use paseka_garden::edge::proof_count;
use paseka_garden::model::FactId;
use paseka_garden::wire::c7::{self, SourceKind::Agent, SourceKind::Owner, SourceKind::Raw};
use support::{
    T0, accept, bulk_import, by_kind, corrected, current, fact_saying, judged, let_in,
    lexical_garden, merge, observed, repeat, resolved, said_by, searched, stated,
};

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

/// A fact and another wording of it, which share words enough for a lexical hint.
const DOG: &str = "Ada has a dog called Biscuit.";
const DOG_TOO: &str = "Ada keeps a dog named Biscuit.";

/// Ada's dog, let in at `T0`, as an agent guessed it in `s1-t1`.
fn guessed() -> Garden {
    let mut g = lexical_garden(&[], &[]);
    let_in(&mut g, &said_by(Agent, "s1-t1", DOG), T0);
    g
}

/// The judge finds at `now` that the waiting fact `new` repeats the one that says [`DOG`]; the id of
/// the change.
fn merged(g: &mut Garden, new: &str, now: i64) -> u64 {
    let dog = fact_saying(g, DOG);
    let duplicate = c7::ReconcileRelation::Duplicate;
    judged(g, new, &dog, duplicate, c7::ReconcileApplied::Merged, now)
}

/// Proposes `c` at `now` with a confidence that leaves it to the owner; the proposal that waits.
fn unsure(g: &mut Garden, c: c7::ProposeRequest, now: i64) -> String {
    let c = c7::ProposeRequest {
        confidence: Some(0.1),
        ..c
    };
    let outcome = bulk_import(g, &[c], now).remove(0);
    assert_eq!(outcome.status, c7::ProposalStatus::Queued, "{outcome:?}");
    outcome.proposal_id
}

/// The owner replaces the waiting `proposal` by `replacement` at `now`; what became of it.
fn replaced(
    g: &mut Garden,
    proposal: String,
    replacement: c7::ProposeRequest,
    now: i64,
) -> c7::ProposalStatus {
    let replace = c7::ResolveRequest {
        proposal_id: proposal,
        action: c7::ResolveAction::Replace,
        replacement: Some(replacement),
        entity: None,
    };
    g.garden_resolve(&replace, now).unwrap().status
}

/// A guess that agents retell, by the same text, by another wording the judge merges and by its
/// echo to the first of them, stays a guess of agents, while its proof count rises.
#[test]
fn a_guess_agents_retell_is_never_the_owners() {
    let mut g = guessed();
    assert_eq!(stated(&mut g, DOG, T0 + 1), by_kind(Agent, [0, 1, 0, 0]));
    repeat(&mut g, &said_by(Agent, "s2-t4", DOG), T0 + HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Agent, [0, 2, 0, 0])
    );
    let other = accept(&mut g, &said_by(Agent, "s3-t2", DOG_TOO), T0 + 3 * HOUR);
    merged(&mut g, &other, T0 + 4 * HOUR);
    repeat(&mut g, &said_by(Agent, "s1-t9", DOG), T0 + 5 * HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 6 * HOUR),
        by_kind(Agent, [0, 4, 0, 0])
    );
    let dog = FactId(fact_saying(&g, DOG));
    assert_eq!(proof_count(g.store(), &dog).unwrap(), 4);
}

/// Agents that read one item of the archive are one observation on any day, by the same text and by
/// another wording.
#[test]
fn agents_that_read_one_archive_item_are_one_observation() {
    let mut g = lexical_garden(&[], &[]);
    let read = said_by(Agent, "archive:7", DOG);
    let_in(&mut g, &read, T0);
    let later = T0 + 2 * DAY;
    repeat(&mut g, &observed(read, later), later);
    let other = accept(&mut g, &said_by(Agent, "archive:7", DOG_TOO), T0 + 3 * DAY);
    merged(&mut g, &other, T0 + 3 * DAY + 1);
    assert_eq!(
        stated(&mut g, DOG, T0 + 4 * DAY),
        by_kind(Agent, [0, 1, 0, 0])
    );
}

/// A message of the owner is one observation on one day however often it is proposed, and the same
/// ref on another day is one more.
#[test]
fn a_message_of_the_owner_counts_once_a_day() {
    let mut g = lexical_garden(&[], &[]);
    let said = said_by(Owner, "msg:1", DOG);
    let_in(&mut g, &said, T0);
    assert_eq!(stated(&mut g, DOG, T0 + 1), by_kind(Owner, [1, 0, 0, 0]));
    repeat(&mut g, &observed(said.clone(), T0 + HOUR), T0 + HOUR);
    let other = accept(&mut g, &said_by(Owner, "msg:1", DOG_TOO), T0 + 2 * HOUR);
    merged(&mut g, &other, T0 + 2 * HOUR + 1);
    assert_eq!(
        stated(&mut g, DOG, T0 + 3 * HOUR),
        by_kind(Owner, [1, 0, 0, 0])
    );
    repeat(&mut g, &observed(said, T0 + DAY), T0 + DAY);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * DAY),
        by_kind(Owner, [2, 0, 0, 0])
    );
}

/// The owner who says what an agent guessed confirms it, by the same text and by a wording the judge
/// merges; the guess stays the first.
#[test]
fn the_owner_confirms_a_guess_of_an_agent() {
    let mut g = guessed();
    repeat(&mut g, &said_by(Owner, "msg:2", DOG), T0 + HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Agent, [1, 1, 0, 0])
    );
    let mut g = guessed();
    let own = accept(&mut g, &said_by(Owner, "msg:2", DOG_TOO), T0 + HOUR);
    merged(&mut g, &own, T0 + 2 * HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 3 * HOUR),
        by_kind(Agent, [1, 1, 0, 0])
    );
}

/// What the owner said stays theirs when an agent repeats it and a document holds it too, and they
/// are the first when they said it before the agent, though it was recorded after.
#[test]
fn the_first_source_is_the_one_that_said_it_first() {
    let mut g = lexical_garden(&[], &[]);
    let_in(&mut g, &said_by(Owner, "msg:1", DOG), T0);
    repeat(&mut g, &said_by(Agent, "s1-t1", DOG), T0 + HOUR);
    repeat(&mut g, &said_by(Raw, "mail:9", DOG), T0 + 2 * HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 3 * HOUR),
        by_kind(Owner, [1, 1, 1, 0])
    );
    let mut g = guessed();
    let earlier = observed(said_by(Owner, "msg:1", DOG), T0 - DAY);
    accept(&mut g, &earlier, T0 + HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Owner, [1, 1, 0, 0])
    );
}

/// A digest item the owner accepts counts as stated once by them, whether its candidate is written
/// or repeats a fact, and stays the agent's fact.
#[test]
fn an_accepted_item_of_an_agent_is_confirmed_by_the_owner() {
    let accept = c7::ResolveAction::Accept;
    let mut g = lexical_garden(&[], &[]);
    let item = unsure(&mut g, said_by(Agent, "s1-t1", DOG), T0);
    let status = resolved(&mut g, &item, accept, None, T0 + HOUR);
    assert_eq!(status, c7::ProposalStatus::Accepted);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Agent, [1, 1, 0, 0])
    );
    let found = searched(&mut g, None, DOG, None, Some(true), None, T0 + 2 * HOUR);
    assert_eq!(found[0].source_kind, Some(Agent));

    let mut g = lexical_garden(&[], &[]);
    let item = unsure(&mut g, said_by(Agent, "s1-t1", DOG), T0);
    let_in(&mut g, &said_by(Agent, "s2-t1", DOG), T0);
    let status = resolved(&mut g, &item, accept, None, T0 + HOUR);
    assert_eq!(status, c7::ProposalStatus::Duplicate);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Agent, [1, 2, 0, 0])
    );
}

/// A replacement of the kind `agent` counts as the owner's decision for the fact it writes, and a
/// rejected item counts for nothing.
#[test]
fn a_replacement_is_confirmed_by_the_owner_and_a_rejected_item_is_not() {
    let mut g = lexical_garden(&[], &[]);
    let item = unsure(&mut g, said_by(Agent, "s1-t1", DOG_TOO), T0);
    let status = replaced(&mut g, item, said_by(Agent, "s1-t2", DOG), T0 + HOUR);
    assert_eq!(status, c7::ProposalStatus::Accepted);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Agent, [1, 1, 0, 0])
    );

    let mut g = lexical_garden(&[], &[]);
    let item = unsure(&mut g, said_by(Agent, "s1-t1", DOG), T0);
    let_in(&mut g, &said_by(Agent, "s2-t1", DOG), T0);
    resolved(&mut g, &item, c7::ResolveAction::Reject, None, T0 + HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Agent, [0, 1, 0, 0])
    );
}

/// A replacement in the owner's own words is one act and one observation of theirs, whether it writes
/// a fact or repeats a current one.
#[test]
fn a_replacement_of_the_owners_own_is_one_observation() {
    let own = said_by(Owner, "msg:42", DOG);
    let mut g = lexical_garden(&[], &[]);
    let item = unsure(&mut g, said_by(Agent, "s1-t1", DOG_TOO), T0);
    let status = replaced(&mut g, item, own.clone(), T0 + HOUR);
    assert_eq!(status, c7::ProposalStatus::Accepted);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Owner, [1, 0, 0, 0])
    );

    let mut g = lexical_garden(&[], &[]);
    let item = unsure(&mut g, said_by(Agent, "s1-t1", DOG_TOO), T0);
    let_in(&mut g, &said_by(Agent, "s2-t1", DOG), T0);
    let status = replaced(&mut g, item, own, T0 + HOUR);
    assert_eq!(status, c7::ProposalStatus::Duplicate);
    assert_eq!(
        stated(&mut g, DOG, T0 + 2 * HOUR),
        by_kind(Agent, [1, 1, 0, 0])
    );
}

/// The owner who accepts the later of two facts the judge found contradictory confirms that one.
#[test]
fn the_side_the_owner_takes_in_a_contradiction_is_confirmed() {
    let mut g = guessed();
    let cat = "Ada has a cat called Biscuit.";
    let other = accept(&mut g, &said_by(Agent, "s2-t1", cat), T0 + HOUR);
    let dog = fact_saying(&g, DOG);
    let (relation, applied) = (
        c7::ReconcileRelation::Contradiction,
        c7::ReconcileApplied::Contradiction,
    );
    judged(&mut g, &other, &dog, relation, applied, T0 + 2 * HOUR);
    let digest = c7::DigestRequest { limit: None };
    let item = g.garden_digest(&digest).unwrap().items.remove(0);
    let accept = c7::ResolveAction::Accept;
    resolved(&mut g, &item.proposal_id, accept, None, T0 + 3 * HOUR);
    assert!(!current(g.store(), &dog));
    assert_eq!(
        stated(&mut g, cat, T0 + 4 * HOUR),
        by_kind(Agent, [1, 1, 0, 0])
    );
}

/// The first author and the owner's confirmation follow a fact to its restatement with an end, to
/// the copy an entity merge makes, and through a merge by the judge and its undo, which takes only
/// the statements of the fact it gives back.
#[test]
fn the_counts_follow_a_fact_through_a_restatement_an_entity_merge_and_an_undone_merge() {
    let mut g = guessed();
    repeat(&mut g, &said_by(Owner, "msg:2", DOG), T0 + DAY);
    let ended = c7::ProposeRequest {
        valid_to: Some((T0 + 300 * DAY) as f64),
        ..said_by(Agent, "s2-t1", DOG)
    };
    let old = fact_saying(&g, DOG);
    accept(&mut g, &ended, T0 + 2 * DAY);
    assert!(!current(g.store(), &old));
    let carried = by_kind(Agent, [1, 2, 0, 0]);
    assert_eq!(stated(&mut g, DOG, T0 + 3 * DAY), carried);

    let boat = c7::ProposeRequest {
        entity: Some("Bo Sample".into()),
        ..said_by(Raw, "mail:8", "Bo Sample owns a boat.")
    };
    let_in(&mut g, &boat, T0 + 3 * DAY);
    merge(&mut g, "ada-example", "bo-sample", T0 + 4 * DAY);
    assert_eq!(stated(&mut g, DOG, T0 + 5 * DAY), carried);

    let reworded = c7::ProposeRequest {
        entity: Some("Bo Sample".into()),
        ..said_by(Owner, "msg:3", DOG_TOO)
    };
    let own = accept(&mut g, &reworded, T0 + 6 * DAY);
    let change_id = merged(&mut g, &own, T0 + 7 * DAY);
    assert_eq!(
        stated(&mut g, DOG, T0 + 8 * DAY),
        by_kind(Agent, [2, 2, 0, 0])
    );
    let undo = c7::ReconcileUndoRequest { change_id };
    g.garden_reconcile_undo(&undo, T0 + 9 * DAY).unwrap();
    assert_eq!(stated(&mut g, DOG, T0 + 10 * DAY), carried);
    assert_eq!(
        stated(&mut g, DOG_TOO, T0 + 10 * DAY),
        by_kind(Owner, [1, 0, 0, 0])
    );
}

/// A merged fact brings the repetitions it had of its own, each once.
#[test]
fn a_merged_fact_brings_its_own_repetitions() {
    let mut g = guessed();
    let other = accept(&mut g, &said_by(Agent, "s2-t1", DOG_TOO), T0 + HOUR);
    repeat(&mut g, &said_by(Owner, "msg:2", DOG_TOO), T0 + 2 * HOUR);
    repeat(&mut g, &said_by(Raw, "mail:9", DOG_TOO), T0 + 3 * HOUR);
    merged(&mut g, &other, T0 + 4 * HOUR);
    assert_eq!(
        stated(&mut g, DOG, T0 + 5 * HOUR),
        by_kind(Agent, [1, 2, 1, 0])
    );
}

/// A fact that says something else than the one it superseded takes over none of its statements.
#[test]
fn a_superseded_fact_is_not_counted_with_the_one_that_replaced_it() {
    let mut g = lexical_garden(&[], &[]);
    let riga = "Ada works as a baker in Riga.";
    let old = let_in(&mut g, &said_by(Agent, "s1-t1", riga), T0);
    repeat(&mut g, &said_by(Agent, "s2-t1", riga), T0 + HOUR);
    let porto = "Ada works as a baker in Porto.";
    corrected(&mut g, &old, porto, T0 + DAY);
    assert!(!current(g.store(), &old));
    assert_eq!(
        stated(&mut g, porto, T0 + 2 * DAY),
        by_kind(Owner, [1, 0, 0, 0])
    );
}

/// A record that was not processed yet carries neither count.
#[test]
fn an_unprocessed_record_carries_no_statements() {
    let mut g = lexical_garden(&[], &[]);
    g.garden_propose(&said_by(Agent, "s1-t1", DOG), T0).unwrap();
    let found = searched(&mut g, None, DOG, None, Some(true), None, T0 + 1);
    assert_eq!(found[0].unprocessed, Some(true));
    assert_eq!((found[0].proof_count, &found[0].statements), (None, &None));
}
