//! Which processed records C7 `search` still answers as passages: those of curated documents, until
//! every fact taken from them is refuted. All people, places and texts are fictional.

#![allow(missing_docs, clippy::unwrap_used, clippy::cast_precision_loss)]

mod support;

use paseka_garden::api::Garden;
use paseka_garden::model::FactId;
use paseka_garden::store::{Indexed, Store};
use paseka_garden::wire::c7;
use support::{
    Scratch, accept, ask_forget, before_the_journal, cand, cand_from, clear_forgotten, corrected,
    fact_saying, hits, is_passage, judged, lexical, lexical_garden, lifted, merge, owner_garden,
    process_into, searched, settle,
};

/// Refs in free text about a message or a conversation, one per line, in English and Russian.
const MESSAGE_REFS: &str = include_str!("fixtures/message-refs.txt");

/// A fact in Russian and the same fact with other case and spacing, one per line.
const RESTATED: &str = include_str!("fixtures/restated-fact.txt");

const LIKES: &str = "The owner likes green tea.";
const DISLIKES: &str = "The owner does not drink green tea.";

const DOC: &str = "notes/clinic.md";
/// The text of the record from [`DOC`], found by [`CODE`], which no fact holds.
const SECTION: &str = "The clinic is at 5 Elm Street, its door code is 4417.";
const CODE: &str = "4417";
const STREET: &str = "The clinic is on Elm Street.";
const HOURS: &str = "The clinic opens at nine.";

/// The texts C7 `search` finds for `q` at `now`.
fn texts(g: &mut Garden, q: &str, now: i64) -> Vec<String> {
    hits(g, q, now).into_iter().map(|(_, _, t)| t).collect()
}

#[test]
fn a_corrected_text_leaves_search_and_stays_found_as_of_before_the_correction() {
    for source in MESSAGE_REFS.lines().chain(["msg:10", DOC]) {
        let mut g = owner_garden();
        let old = accept(&mut g, &cand_from(source, LIKES), 100);
        settle(&mut g.store_mut(), 100);
        corrected(&mut g, &old, DISLIKES, 300);

        assert_eq!(texts(&mut g, "green tea", 400), [DISLIKES], "{source}");
        let then = searched(&mut g, None, "green tea", Some(200), None, None, 400);
        assert!(
            then.iter()
                .any(|f| f.fact_id.as_ref() == Some(&old) && f.fact == LIKES),
            "{source}: {then:?}"
        );
    }
}

#[test]
fn a_record_in_force_is_a_passage_only_when_its_source_ref_is_the_path_of_a_file() {
    let documents = [
        DOC,
        "notes/servers.md#Admin",
        "README.md",
        "notes/my clinic.md",
        "/srv/notes.d/clinic.txt",
        "journal/queue.md#2026-10-19 11:00 \"scouting\"",
    ];
    let others = [
        "msg:10",
        "archive:notes.md",
        "import:notes/places.md",
        "https://example.org/clinic.html",
        "owner",
        "notes/clinic",
        "notes/.md",
        "notes.d/clinic",
    ];
    let refs = documents
        .iter()
        .map(|r| (*r, true))
        .chain(others.iter().map(|r| (*r, false)))
        .chain(MESSAGE_REFS.lines().map(|r| (r, false)));
    for (source, passage) in refs {
        let mut g = owner_garden();
        let fact = cand_from(source, STREET);
        let (record, _) = lifted(&mut g, &cand_from(source, SECTION), vec![fact], 100);
        assert_eq!(
            is_passage(&mut g, &record, CODE, None, 200),
            passage,
            "{source}"
        );
    }
}

#[test]
fn a_document_is_a_passage_until_its_last_fact_is_refuted_or_when_it_gave_none() {
    let mut g = owner_garden();
    let facts = vec![cand_from(DOC, STREET), cand_from(DOC, HOURS)];
    let (record, ids) = lifted(&mut g, &cand_from(DOC, SECTION), facts, 100);
    corrected(&mut g, &ids[0], "The clinic is on Oak Street.", 200);
    assert!(is_passage(&mut g, &record, CODE, None, 250));
    corrected(&mut g, &ids[1], "The clinic opens at ten.", 300);
    assert!(!is_passage(&mut g, &record, CODE, None, 400));
    assert!(is_passage(&mut g, &record, CODE, Some(250), 400));

    let mut g = owner_garden();
    let (record, ids) = lifted(&mut g, &cand_from(DOC, SECTION), Vec::new(), 100);
    assert_eq!(ids, [""; 0]);
    assert!(is_passage(&mut g, &record, CODE, None, 200));
}

#[test]
fn a_fact_an_entity_merge_or_its_undo_moved_counts_through_its_copy() {
    for undone in [false, true] {
        let mut g = lexical_garden(&[("p-ada", "Ada Example"), ("p-bob", "Bob Sample")], &[]);
        let fact = vec![cand_from(DOC, STREET)];
        let (record, _) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 100);
        let id = merge(&mut g, "p-ada", "p-bob", 200);
        assert!(is_passage(&mut g, &record, CODE, None, 210));
        if undone {
            g.store_mut().unmerge(id, "owner", 300).unwrap();
            assert!(is_passage(&mut g, &record, CODE, None, 310));
        }
        let moved = fact_saying(&g, STREET);
        corrected(&mut g, &moved, "The clinic is on Oak Street.", 400);
        assert!(
            !is_passage(&mut g, &record, CODE, None, 500),
            "merge undone: {undone}"
        );
    }
}

#[test]
fn an_undone_correction_brings_the_passage_back() {
    let mut g = owner_garden();
    let fact = vec![cand_from(DOC, STREET)];
    let (record, ids) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 100);
    let change_id = corrected(&mut g, &ids[0], "The clinic is on Oak Street.", 200);
    assert!(!is_passage(&mut g, &record, CODE, None, 300));
    g.garden_reconcile_undo(&c7::ReconcileUndoRequest { change_id }, 400)
        .unwrap();
    assert!(is_passage(&mut g, &record, CODE, None, 500));
}

#[test]
fn a_fact_merged_as_a_duplicate_stands_as_long_as_the_fact_it_repeats() {
    let mut g = owner_garden();
    let earlier = accept(
        &mut g,
        &cand_from("msg:1", "The clinic stands on Elm Street."),
        100,
    );
    settle(&mut g.store_mut(), 100);
    let record = g
        .garden_propose(&cand_from(DOC, SECTION), 200)
        .unwrap()
        .proposal_id;
    let given = process_into(&mut g, &record, vec![cand_from(DOC, STREET)], 200);
    judged(
        &mut g,
        given[0].fact_id.as_deref().unwrap(),
        &earlier,
        c7::ReconcileRelation::Duplicate,
        c7::ReconcileApplied::Merged,
        250,
    );
    assert!(is_passage(&mut g, &record, CODE, None, 300));
    corrected(&mut g, &earlier, "The clinic is on Oak Street.", 400);
    assert!(!is_passage(&mut g, &record, CODE, None, 500));
}

#[test]
fn a_fact_said_again_with_an_end_is_not_refuted() {
    let pairs = [
        (STREET, STREET.trim_end_matches('.')),
        RESTATED.trim_end().split_once('\n').unwrap(),
    ];
    for (said, again) in pairs {
        let mut g = owner_garden();
        let fact = vec![cand_from(DOC, said)];
        let (record, ids) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 100);
        let ended = c7::ProposeRequest {
            valid_to: Some(1_000.0),
            ..cand_from("msg:2", again)
        };
        let new = accept(&mut g, &ended, 200);
        settle(&mut g.store_mut(), 200);
        let old = g.store().fact(&FactId(ids[0].clone())).unwrap().unwrap();
        assert_eq!(old.superseded_by, Some(FactId(new)), "{again}");
        assert!(is_passage(&mut g, &record, CODE, None, 300), "{again}");
        assert!(is_passage(&mut g, &record, CODE, None, 2_000), "{again}");
    }
}

#[test]
fn a_fact_the_owner_let_in_later_counts_from_the_decision_on() {
    for repeated in [false, true] {
        let people = [("p-velde", "Mira Velde"), ("p-valde", "Mira Valde")];
        let mut g = lexical_garden(&people, &[]);
        let about = |name: &str, source_ref: &str, fact: &str| c7::ProposeRequest {
            source_ref: source_ref.into(),
            ..cand(name, fact)
        };
        if repeated {
            accept(&mut g, &about("Mira Velde", "msg:1", STREET), 50);
            settle(&mut g.store_mut(), 50);
        }
        let record = g
            .garden_propose(&cand_from(DOC, SECTION), 100)
            .unwrap()
            .proposal_id;
        let ambiguous = vec![about("Mira Vilde", DOC, STREET)];
        let queued = process_into(&mut g, &record, ambiguous, 100).remove(0);
        assert_eq!(queued.status, c7::ProposalStatus::Queued);

        let decision = c7::ResolveRequest {
            proposal_id: queued.proposal_id,
            action: c7::ResolveAction::Accept,
            replacement: None,
            entity: Some("p-velde".into()),
        };
        let given = g.garden_resolve(&decision, 300).unwrap();
        let status = if repeated {
            c7::ProposalStatus::Duplicate
        } else {
            c7::ProposalStatus::Accepted
        };
        assert_eq!(given.status, status);
        settle(&mut g.store_mut(), 300);
        assert!(is_passage(&mut g, &record, CODE, Some(200), 400));
        assert!(is_passage(&mut g, &record, CODE, None, 400));

        let moved = about("Mira Velde", "msg:11", "The clinic is on Oak Street.");
        let new = accept(&mut g, &moved, 500);
        judged(
            &mut g,
            &new,
            given.fact_id.as_deref().unwrap(),
            c7::ReconcileRelation::Supersedes,
            c7::ReconcileApplied::Superseded,
            500,
        );
        assert!(!is_passage(&mut g, &record, CODE, None, 600));
        assert!(is_passage(&mut g, &record, CODE, Some(200), 600));
    }
}

#[test]
fn refuted_passages_ranked_first_take_no_place_among_the_k_hits() {
    let mut g = owner_garden();
    let short = [
        (
            "notes/a.md",
            "Gate 4417.",
            "Ada plays chess.",
            "Ada gave up chess.",
        ),
        (
            "notes/b.md",
            "Shed 4417.",
            "Ada keeps bees.",
            "Ada sold the bees.",
        ),
        (
            "notes/c.md",
            "Boat 4417.",
            "Ada paints fences.",
            "Ada stopped painting fences.",
        ),
    ];
    let mut refuted = Vec::new();
    for (at, (source, text, fact, _)) in (100..).step_by(10).zip(short) {
        let given = vec![cand_from(source, fact)];
        refuted.push(lifted(&mut g, &cand_from(source, text), given, at));
    }
    let mut standing = Vec::new();
    for (at, source) in (200..)
        .step_by(10)
        .zip(["notes/d.md", "notes/e.md", "notes/f.md"])
    {
        let text = format!(
            "The long section of {source} on the winter storage of the garden tools ends with \
             the number of the locker by the north wall, which is 4417."
        );
        standing.push(lifted(&mut g, &cand_from(source, &text), Vec::new(), at).0);
    }
    let found = |g: &Garden, k: usize, now: i64| -> Vec<String> {
        let hits = g.store().lexical(CODE, k, now, now, false).unwrap();
        let record = |hit: &Indexed| match hit {
            Indexed::Seed(seq) => format!("seed:{seq}"),
            Indexed::Fact(id) => id.0.clone(),
        };
        hits.iter().map(|(hit, _)| record(hit)).collect()
    };
    let mut first = found(&g, 3, 300);
    first.sort();
    assert!(first.iter().eq(refuted.iter().map(|(record, _)| record)));

    for (at, ((_, facts), (_, _, _, correction))) in
        (400..).step_by(10).zip(refuted.iter().zip(short))
    {
        corrected(&mut g, &facts[0], correction, at);
    }
    for k in [1, 2, 3, 9] {
        let left = found(&g, k, 500);
        assert_eq!(left.len(), k.min(standing.len()), "k {k}: {left:?}");
        assert!(left.iter().all(|r| standing.contains(r)), "k {k}: {left:?}");
    }
}

#[test]
fn a_document_goes_when_the_fact_it_repeated_is_forgotten() {
    let mut g = owner_garden();
    accept(&mut g, &cand_from("c8:41", STREET), 100);
    settle(&mut g.store_mut(), 100);
    let fact = vec![cand_from(DOC, STREET)];
    let (record, _) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 200);
    assert!(is_passage(&mut g, &record, CODE, None, 250));
    ask_forget(&mut g, "c8:41", false, 300);
    clear_forgotten(&mut g, 310);
    assert!(!is_passage(&mut g, &record, CODE, None, 400));
}

#[test]
fn a_fact_that_ended_when_it_was_recorded_to_or_expired_is_not_refuted() {
    let ended = c7::ProposeRequest {
        valid_to: Some(500.0),
        ..cand_from(DOC, STREET)
    };
    let expired = c7::ProposeRequest {
        ttl_kind: Some(c7::TtlKind::Weather),
        ..cand_from(DOC, STREET)
    };
    let expired_before_its_start = c7::ProposeRequest {
        valid_from: Some(50_000.0),
        ..expired.clone()
    };
    for (fact, closed) in [(ended, 0), (expired, 1), (expired_before_its_start, 1)] {
        let mut g = owner_garden();
        let (record, _) = lifted(&mut g, &cand_from(DOC, SECTION), vec![fact.clone()], 100);
        assert_eq!(g.store_mut().mark_expired(20_000).unwrap().len(), closed);
        assert!(is_passage(&mut g, &record, CODE, None, 20_100), "{fact:?}");
    }
}

#[test]
fn a_store_of_an_earlier_schema_answers_no_refuted_record_it_already_holds() {
    let scratch = Scratch::new();
    let path = scratch.store();
    let mut g = lexical(Store::open(&path).unwrap());
    let free_ref = MESSAGE_REFS.lines().next().unwrap();
    let likes = accept(&mut g, &cand_from(free_ref, LIKES), 100);
    settle(&mut g.store_mut(), 100);
    corrected(&mut g, &likes, DISLIKES, 200);
    let fact = vec![cand_from(DOC, STREET)];
    let (refuted, ids) = lifted(&mut g, &cand_from(DOC, SECTION), fact, 300);
    corrected(&mut g, &ids[0], "The clinic is on Oak Street.", 400);
    let section = cand_from("notes/pool.md", "The pool locker is 4417.");
    let fact = vec![cand_from("notes/pool.md", "Ada swims on Fridays.")];
    let (standing, _) = lifted(&mut g, &section, fact, 500);
    drop(g);
    before_the_journal(&path, "");

    let mut g = lexical(Store::open(&path).unwrap());
    assert_eq!(texts(&mut g, "green tea", 600), [DISLIKES]);
    assert!(!is_passage(&mut g, &refuted, CODE, None, 600));
    assert!(is_passage(&mut g, &standing, CODE, None, 600));
}
