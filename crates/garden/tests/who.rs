//! The questions of who a person is (C7 `who_question`, `who_answer` and `who_undo`, ADR-0202
//! section 4): whom the owner is asked about and in what order, what a question tells, what each
//! answer changes and how it is undone, what is refused, and a garden rebuilt from the archive that
//! takes the answers again. All people are fictional.

#![allow(missing_docs, clippy::unwrap_used, clippy::cast_precision_loss)]

mod support;

use paseka_garden::api::{ApiError, Garden};
use paseka_garden::decisions::DecisionKind;
use paseka_garden::model::{EntityKind, Fact, Sensitivity};
use paseka_garden::store::{MergeOrigin, OWNER, Sameness};
use paseka_garden::wire::c7;
use support::{
    DECIDED, MERGE_JUDGE, T0, accept, account, all_rows, apply, attributed, cand_of, entity,
    entity_id, entity_named, fact, fed, lexical, lexical_garden, merge, merge_take, merge_verdict,
    new, order, pair_ids, payloads, people_store, posted, settle, space, takes_nothing_more,
    telling, undo, unresolved_garden,
};

const DAY: i64 = 86_400;
const NOW: i64 = T0 + 100 * DAY;
/// When a question is read: after every answer and undo of a test.
const SEEN: i64 = NOW + 1_000;

/// `n` facts about `e`, `<e>-0` said at [`T0`] and each next one a day later.
fn facts(e: &str, n: i64) -> Vec<Fact> {
    (0..n)
        .map(|i| {
            let at = T0 + i * DAY;
            fact(&format!("{e}-{i}"), e, &format!("Note {i}."), at, at)
        })
        .collect()
}

/// A garden of the people `(id, name, facts)`.
fn garden(people: &[(&str, &str, i64)]) -> Garden {
    let named: Vec<(&str, &str)> = people.iter().map(|(id, name, _)| (*id, *name)).collect();
    let held: Vec<Fact> = people.iter().flat_map(|(id, _, n)| facts(id, *n)).collect();
    lexical_garden(&named, &held)
}

/// Records the judge's `verdict` on the pair of `a` and `b`, which no merge followed.
fn judge(g: &mut Garden, a: &str, b: &str, verdict: Sameness) {
    g.store_mut()
        .record_merge_verdict(&merge_verdict(a, b, verdict))
        .unwrap();
}

fn asked(g: &Garden) -> c7::WhoQuestionResponse {
    g.garden_who_question(SEEN).unwrap()
}

/// The ids of the people of the next question, none without one, and the number open.
fn next(g: &Garden) -> (Vec<String>, u64) {
    let asked = asked(g);
    let people = asked.question.map_or_else(Vec::new, |q| q.people);
    (people.into_iter().map(|p| p.entity).collect(), asked.open)
}

fn said(people: &[&str], answer: c7::WhoAnswerKind) -> c7::WhoAnswerRequest {
    c7::WhoAnswerRequest {
        people: people.iter().map(|&p| p.to_owned()).collect(),
        answer,
        person: None,
        name: None,
    }
}

/// The answer that the unnamed `one` is the person `person`.
fn is_person(one: &str, person: &str) -> c7::WhoAnswerRequest {
    c7::WhoAnswerRequest {
        person: Some(person.into()),
        ..said(&[one], c7::WhoAnswerKind::Person)
    }
}

/// The answer that the unnamed `one` is called `name`.
fn is_named(one: &str, name: &str) -> c7::WhoAnswerRequest {
    c7::WhoAnswerRequest {
        name: Some(name.into()),
        ..said(&[one], c7::WhoAnswerKind::Name)
    }
}

fn answered(g: &mut Garden, req: &c7::WhoAnswerRequest, at: i64) -> c7::WhoAnswerResponse {
    g.garden_who_answer(req, at).unwrap()
}

fn undone(g: &mut Garden, answer_id: u64, at: i64) -> Result<Vec<String>, ApiError> {
    let answer = g.garden_who_undo(&c7::WhoUndoRequest { answer_id }, at)?;
    assert_eq!(answer.answer_id, answer_id);
    Ok(answer.people)
}

/// Every question of `g`, each answered `unknown` in turn, with the number open before the answer.
fn walk(g: &mut Garden) -> Vec<(Vec<String>, u64)> {
    let mut out = Vec::new();
    loop {
        let (people, open) = next(g);
        if people.is_empty() {
            assert_eq!(open, 0);
            return out;
        }
        let ids: Vec<&str> = people.iter().map(String::as_str).collect();
        answered(g, &said(&ids, c7::WhoAnswerKind::Unknown), NOW);
        out.push((people, open));
    }
}

/// The name, the aliases and the texts of the current facts, sorted, of the live person `id` at
/// `at`; none for one merged away.
fn state(g: &Garden, id: &str, at: i64) -> Option<(String, Vec<String>, Vec<String>)> {
    let store = g.store();
    let e = store.survivor(&entity_id(id)).unwrap().unwrap();
    if e.id.0 != id {
        return None;
    }
    let mut texts: Vec<String> = store
        .facts_of(&e.id, at, at)
        .unwrap()
        .into_iter()
        .map(|f| f.text)
        .collect();
    texts.sort();
    Some((e.name, e.aliases, texts))
}

/// The kinds of the entries of the decision journal of `g`.
fn journal(g: &Garden) -> Vec<DecisionKind> {
    let decisions = g.store().decisions().unwrap();
    decisions.into_iter().map(|d| d.kind).collect()
}

/// Whether `merge_done` leaves the pair of `a` and `b` alone when the judge calls it one.
fn is_stale(g: &mut Garden, a: &str, b: &str) -> bool {
    let req = c7::MergeDoneRequest {
        judge: MERGE_JUDGE.into(),
        items: vec![c7::MergeJudged {
            a: a.into(),
            b: b.into(),
            decision: c7::MergeDecision::Same,
            reason: "scripted reason".into(),
            into_kind: None,
        }],
    };
    let done = g.garden_merge_done(&req, NOW + 10).unwrap();
    done.items[0].outcome == c7::MergeOutcome::Stale
}

#[test]
fn unnamed_people_of_five_facts_or_more_are_asked_about_by_the_size_of_their_card() {
    let mut store = people_store(&[
        ("p-sis", "Sis"),
        ("p-number", "4217"),
        ("p-boat", "Boat"),
        ("p-emoji", "\u{1f6a4}"),
        ("p-handle", "@cool_cat"),
        ("p-gull", "Gull"),
        ("p-anna", "Anna"),
        ("p-quill", "Rowan Quill"),
    ]);
    store
        .upsert_entity(&entity("p-cap", EntityKind::Person, "Cap", &["Oscar Reed"]))
        .unwrap();
    store.keep_owner("Skipper", &[]).unwrap();
    for (id, n) in [
        ("p-sis", 5),
        ("p-number", 5),
        ("p-boat", 7),
        ("p-emoji", 5),
        ("p-handle", 6),
        ("p-gull", 4),
        ("p-anna", 9),
        ("p-quill", 9),
        ("p-cap", 9),
        (OWNER, 9),
    ] {
        store.insert_facts(&facts(id, n)).unwrap();
    }
    let code = Fact {
        sensitivity: Sensitivity::Secret {
            vault_ref: "vault:entry-3".into(),
        },
        ..fact("f-code", "p-gull", "A code is kept.", T0, T0)
    };
    store.insert_fact(&code).unwrap();
    let mut g = lexical(store);
    assert_eq!(
        asked(&g).question.unwrap().kind,
        c7::WhoQuestionKind::Unnamed
    );
    let one = |id: &str, open: u64| (vec![id.to_owned()], open);
    assert_eq!(
        walk(&mut g),
        [
            one("p-boat", 5),
            one("p-handle", 4),
            one("p-emoji", 3),
            one("p-number", 2),
            one("p-sis", 1),
        ]
    );
}

#[test]
fn a_pair_no_verdict_settled_is_asked_about_by_its_bigger_card_and_before_its_unnamed_side() {
    let mut g = garden(&[
        ("p-boat", "Boat", 6),
        ("p-bob", "Bob Quill", 2),
        ("p-sis", "Sis", 8),
        ("p-ash", "Ash Ferry", 0),
        ("p-olga", "Olga Dune", 7),
        ("p-lark", "Lark Elm", 4),
        ("p-oak", "Oak Vale", 3),
        ("p-reed", "Reed Holm", 9),
        ("p-kern", "Kern Moss", 9),
    ]);
    g.store_mut().keep_owner("Skipper", &[]).unwrap();
    judge(&mut g, "p-boat", "p-bob", Sameness::Unsure);
    judge(&mut g, "p-olga", "p-ash", Sameness::Same);
    judge(&mut g, "p-lark", "p-oak", Sameness::Unsure);
    judge(&mut g, "p-reed", "p-kern", Sameness::Unsure);
    judge(&mut g, "p-reed", "p-kern", Sameness::Different);
    judge(&mut g, "p-reed", OWNER, Sameness::Unsure);
    let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|&id| id.to_owned()).collect() };
    assert_eq!(
        walk(&mut g),
        [
            (ids(&["p-sis"]), 3),
            (ids(&["p-ash", "p-olga"]), 2),
            (ids(&["p-boat", "p-bob"]), 1),
            (ids(&["p-boat"]), 1),
        ]
    );
}

/// Boat, whose identifiers are told by an alias, by facts and by the reason of the judge, with a
/// friend, a job and two notes; Bob Quill without a fact.
fn told() -> Garden {
    let mut store = people_store(&[("p-bob", "Bob Quill")]);
    let aliases = ["@boat_sample", "+1 555 0100 200"];
    store
        .upsert_entity(&entity("p-boat", EntityKind::Person, "Boat", &aliases))
        .unwrap();
    let boat = |id: &str, text: &str, day: i64| {
        let at = T0 + day * DAY;
        fact(id, "p-boat", text, at, at)
    };
    let job = attributed("employer", boat("f-mill", "Paid by the sample mill.", 1));
    let source = posted("msg:f-mill", &space("group"), T0 + DAY);
    store.insert_sourced_fact(&job, &[source]).unwrap();
    store
        .insert_facts(&[
            boat("f-old", "Likes rye bread.", 0),
            boat("f-friend", "A friend of Rowan Quill.", 2),
            boat("f-tea", "Drinks green tea.", 3),
            boat("f-phone", "A friend answers at +1 555 0100 200.", 4),
            boat("f-mail", "Works as boat@example.org.", 5),
        ])
        .unwrap();
    let mut g = lexical(store);
    let known = telling("Boat", "Boat sings bass.", 9, &[account("1000000001")]);
    accept(&mut g, &known, T0 + 6 * DAY);
    settle(&mut g.store_mut(), T0 + 6 * DAY);
    let account = fact(
        "f-account",
        "p-boat",
        "A friend is 1000000001 there.",
        T0 + 7 * DAY,
        T0 + 7 * DAY,
    );
    g.store_mut().insert_fact(&account).unwrap();
    g
}

#[test]
fn a_question_tells_the_card_its_span_channel_and_telling_facts_but_no_identifier() {
    let mut g = told();
    judge(&mut g, "p-boat", "p-bob", Sameness::Unsure);
    let question = asked(&g).question.unwrap();
    assert_eq!(question.kind, c7::WhoQuestionKind::Pair);
    assert_eq!(question.reason.as_deref(), Some("scripted reason"));
    let [boat, bob] = question.people.as_slice() else {
        panic!("{:?}", question.people);
    };
    assert_eq!(
        (boat.entity.as_str(), boat.name.as_str()),
        ("p-boat", "Boat")
    );
    assert_eq!(boat.aliases, ["@boat_sample"]);
    assert_eq!(boat.facts, 8);
    assert_eq!(boat.first_said_at, Some(T0 as f64));
    assert_eq!(boat.last_said_at, Some((T0 + 7 * DAY) as f64));
    assert_eq!(boat.channel.as_deref(), Some("telegram"));
    let known: Vec<(&str, f64)> = boat
        .known
        .iter()
        .map(|f| (f.fact.as_str(), f.said_at))
        .collect();
    assert_eq!(
        known,
        [
            ("Paid by the sample mill.", (T0 + DAY) as f64),
            ("A friend of Rowan Quill.", (T0 + 2 * DAY) as f64),
            ("Boat sings bass.", (T0 + 6 * DAY) as f64),
        ]
    );
    let nothing = c7::WhoPerson {
        entity: "p-bob".into(),
        name: "Bob Quill".into(),
        aliases: Vec::new(),
        facts: 0,
        first_said_at: None,
        last_said_at: None,
        channel: None,
        known: Vec::new(),
    };
    assert_eq!(*bob, nothing);

    let mut telling = merge_verdict("p-boat", "p-bob", Sameness::Unsure);
    telling.reason = Some("both answer to 1000000001".into());
    g.store_mut().record_merge_verdict(&telling).unwrap();
    assert_eq!(asked(&g).question.unwrap().reason, None);
}

#[test]
fn same_merges_a_pair_through_a_clash_and_its_undo_gives_both_back_to_be_asked_about() {
    let mut g = garden(&[("p-boat", "Boat", 5), ("p-bob", "Bob Quill", 1)]);
    let address =
        |id: &str, e: &str, text: &str, at: i64| attributed("address", fact(id, e, text, at, at));
    g.store_mut()
        .insert_facts(&[
            address("f-elm", "p-boat", "Lives at 1 Elm Street.", T0 + DAY),
            address("f-oak", "p-bob", "Lives at 2 Oak Street.", T0),
        ])
        .unwrap();
    judge(&mut g, "p-boat", "p-bob", Sameness::Unsure);
    let before = (state(&g, "p-boat", NOW), state(&g, "p-bob", NOW), asked(&g));

    let one_person = said(&["p-bob", "p-boat"], c7::WhoAnswerKind::Same);
    let answer = answered(&mut g, &one_person, NOW);
    assert_eq!(answer.entity.as_deref(), Some("p-boat"));
    let merges = g.store().merges(None, 10).unwrap();
    assert_eq!(answer.merge_id, Some(merges[0].id.unsigned_abs()));
    let (name, aliases, texts) = state(&g, "p-boat", NOW + 1).unwrap();
    assert_eq!(
        (name.as_str(), aliases),
        ("Boat", vec!["Bob Quill".to_owned()])
    );
    assert_eq!(texts.len(), 7, "one address gave way: {texts:?}");
    assert_eq!(state(&g, "p-bob", NOW + 1), None);
    assert_eq!(next(&g), (Vec::new(), 0));

    let people = undone(&mut g, answer.answer_id, NOW + 2).unwrap();
    assert_eq!(people, ["p-boat", "p-bob"]);
    let after = NOW + 3;
    assert_eq!(state(&g, "p-boat", after), before.0);
    assert_eq!(state(&g, "p-bob", after), before.1);
    assert_eq!(next(&g), (people, before.2.open));
    assert_eq!(journal(&g), [DecisionKind::Answer, DecisionKind::Answer]);
    assert!(matches!(
        undone(&mut g, answer.answer_id, after),
        Err(ApiError::Invalid(_))
    ));
}

#[test]
fn different_keeps_a_pair_from_the_owner_and_the_judge_until_it_is_undone() {
    let mut g = garden(&[
        ("p-ash", "Ash Ferry", 6),
        ("p-rowan", "Rowan Quill", 1),
        ("p-olga", "Olga Dune", 1),
    ]);
    judge(&mut g, "p-ash", "p-rowan", Sameness::Same);
    let pair = [("p-ash".to_owned(), "p-rowan".to_owned())];
    let ids = vec!["p-ash".to_owned(), "p-rowan".to_owned()];
    assert_eq!(pair_ids(&merge_take(&g, SEEN)), pair);
    assert_eq!(next(&g), (ids.clone(), 1));

    let different = said(&["p-ash", "p-rowan"], c7::WhoAnswerKind::Different);
    let answer = answered(&mut g, &different, NOW);
    assert_eq!((answer.entity, answer.merge_id), (None, None));
    assert_eq!(next(&g), (Vec::new(), 0));
    assert_eq!(pair_ids(&merge_take(&g, SEEN)), [] as [(String, String); 0]);
    assert!(is_stale(&mut g, "p-ash", "p-rowan"));

    let merged = merge(&mut g, "p-rowan", "p-olga", NOW + 20);
    assert!(
        is_stale(&mut g, "p-ash", "p-olga"),
        "the pair follows the merge"
    );
    g.store_mut().unmerge(merged, OWNER, NOW + 30).unwrap();

    assert_eq!(undone(&mut g, answer.answer_id, NOW + 40).unwrap(), ids);
    assert_eq!(next(&g), (ids, 1));
    assert_eq!(pair_ids(&merge_take(&g, SEEN)), pair);
}

#[test]
fn person_merges_the_unnamed_one_into_the_person_given_whatever_the_size_of_the_cards() {
    let mut g = garden(&[("p-boat", "Boat", 6), ("p-bob", "Bob Quill", 1)]);
    let before = state(&g, "p-boat", NOW);
    let answer = answered(&mut g, &is_person("p-boat", "p-bob"), NOW);
    assert_eq!(answer.entity.as_deref(), Some("p-bob"));
    assert!(answer.merge_id.is_some());
    let (name, aliases, texts) = state(&g, "p-bob", NOW + 1).unwrap();
    assert_eq!(
        (name.as_str(), aliases),
        ("Bob Quill", vec!["Boat".to_owned()])
    );
    assert_eq!(texts.len(), 7);
    assert_eq!(next(&g), (Vec::new(), 0));

    let people = undone(&mut g, answer.answer_id, NOW + 2).unwrap();
    assert_eq!(people, ["p-boat"]);
    assert_eq!(state(&g, "p-boat", NOW + 3), before);
    assert_eq!(next(&g), (people, 1));
}

#[test]
fn name_renames_the_unnamed_one_and_its_undo_brings_the_old_name_back() {
    let mut g = garden(&[("p-boat", "Boat", 6)]);
    let before = state(&g, "p-boat", NOW);
    let answer = answered(&mut g, &is_named("p-boat", " Skerry "), NOW);
    assert_eq!(answer.entity.as_deref(), Some("p-boat"));
    let (name, aliases, _) = state(&g, "p-boat", NOW).unwrap();
    assert_eq!(
        (name.as_str(), aliases),
        ("Skerry", vec!["Boat".to_owned()])
    );
    assert_eq!(next(&g), (Vec::new(), 0), "a given name is not asked about");

    let people = undone(&mut g, answer.answer_id, NOW + 1).unwrap();
    assert_eq!(state(&g, "p-boat", NOW), before);
    assert_eq!(next(&g), (people, 1));
}

#[test]
fn unknown_closes_a_question_until_it_is_undone() {
    let mut g = garden(&[("p-boat", "Boat", 6)]);
    let answer = answered(&mut g, &said(&["p-boat"], c7::WhoAnswerKind::Unknown), NOW);
    assert_eq!((answer.entity, answer.merge_id), (None, None));
    assert_eq!(next(&g), (Vec::new(), 0));
    let people = undone(&mut g, answer.answer_id, NOW + 1).unwrap();
    assert_eq!(next(&g), (people, 1));
}

#[test]
fn a_refused_answer_says_why_and_changes_nothing() {
    let mut g = garden(&[
        ("p-boat", "Boat", 6),
        ("p-sis", "Sis", 5),
        ("p-bob", "Bob Quill", 1),
        ("p-ash", "Ash Ferry", 6),
    ]);
    g.store_mut()
        .upsert_entity(&entity("i-tent", EntityKind::Item, "Tent", &[]))
        .unwrap();
    judge(&mut g, "p-ash", "p-bob", Sameness::Unsure);
    let unknown = said(&["p-sis"], c7::WhoAnswerKind::Unknown);
    answered(&mut g, &unknown, NOW);
    let rows = all_rows(g.store());

    let pair = ["p-ash", "p-bob"];
    let both = c7::WhoAnswerRequest {
        person: Some("p-bob".into()),
        ..is_named("p-boat", "Nora Vale")
    };
    for req in [
        said(&["p-boat"], c7::WhoAnswerKind::Same),
        said(&["p-boat"], c7::WhoAnswerKind::Different),
        said(&["p-boat"], c7::WhoAnswerKind::Person),
        said(&["p-boat"], c7::WhoAnswerKind::Name),
        c7::WhoAnswerRequest {
            person: Some("p-boat".into()),
            ..said(&pair, c7::WhoAnswerKind::Person)
        },
        c7::WhoAnswerRequest {
            name: Some("Nora Vale".into()),
            ..said(&pair, c7::WhoAnswerKind::Name)
        },
        both,
        is_named("p-boat", "  "),
        is_person("p-boat", "p-boat"),
        is_person("p-boat", "i-tent"),
    ] {
        let refused = g.garden_who_answer(&req, NOW + 1);
        assert!(matches!(refused, Err(ApiError::Invalid(_))), "{req:?}");
    }
    for req in [
        unknown,
        said(&["p-bob"], c7::WhoAnswerKind::Unknown),
        said(&["p-boat", "p-bob"], c7::WhoAnswerKind::Same),
        is_person("p-boat", "p-nobody"),
    ] {
        let refused = g.garden_who_answer(&req, NOW + 1);
        assert!(matches!(refused, Err(ApiError::Unknown(_))), "{req:?}");
    }
    assert!(matches!(
        undone(&mut g, 99, NOW + 1),
        Err(ApiError::Unknown(_))
    ));
    match g.garden_who_answer(&is_named("p-boat", "bob  quill"), NOW + 1) {
        Err(ApiError::Invalid(why)) => assert!(why.contains("p-bob"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(all_rows(g.store()), rows);
}

#[test]
fn an_answer_about_a_person_merged_on_since_is_not_undone() {
    for req in [
        is_person("p-boat", "p-bob"),
        is_named("p-boat", "Nora Vale"),
    ] {
        let mut g = garden(&[
            ("p-boat", "Boat", 6),
            ("p-bob", "Bob Quill", 1),
            ("p-ash", "Ash Ferry", 8),
        ]);
        let answer = answered(&mut g, &req, NOW);
        let merged = merge(&mut g, &answer.entity.unwrap(), "p-ash", NOW + 1);
        let rows = all_rows(g.store());
        let refused = undone(&mut g, answer.answer_id, NOW + 2);
        assert!(matches!(refused, Err(ApiError::Invalid(_))), "{req:?}");
        assert_eq!(all_rows(g.store()), rows);

        g.store_mut().unmerge(merged, OWNER, NOW + 3).unwrap();
        let people = undone(&mut g, answer.answer_id, NOW + 4).unwrap();
        assert_eq!(next(&g), (people, 1));
    }
}

#[test]
fn a_person_with_an_answer_stays_when_the_split_that_made_them_is_undone() {
    let mut g = garden(&[("p-ash", "Ash Ferry", 6)]);
    let moved: Vec<String> = (0..5).map(|i| format!("p-ash-{i}")).collect();
    let moved: Vec<&str> = moved.iter().map(String::as_str).collect();
    let split = g
        .garden_split(&order("p-ash", &moved, new("Skerry")), NOW)
        .unwrap();
    let unknown = said(&[split.into.as_str()], c7::WhoAnswerKind::Unknown);
    answered(&mut g, &unknown, NOW);
    assert!(!undo(&mut g, split.split_id, NOW + 1).unwrap().gone);
}

/// The records of an archive about the unnamed Boat, Sis and Gull, five of each, and about Bob
/// Quill, Skiff, Ash Ferry, Rowan Elm and Olga Dune.
fn records() -> Vec<c7::ProposeRequest> {
    let of_five = |name: &str, first: usize| {
        let texts = [
            "mends nets on the pier",
            "bakes rye bread",
            "teaches chess to beginners",
            "owns a red bicycle",
            "sings bass in a choir",
        ];
        let said = texts.iter().enumerate().map(|(i, text)| {
            let fact = format!("{name} {text}.");
            cand_of(name, c7::EntityKind::Person, &fact, first + i)
        });
        said.collect::<Vec<_>>()
    };
    let mut out = of_five("Boat", 10);
    out.extend(of_five("Sis", 20));
    out.extend(of_five("Gull", 30));
    out.extend(of_five("Ash Ferry", 40));
    for (n, name) in [
        (50, "Bob Quill"),
        (51, "Skiff"),
        (52, "Rowan Elm"),
        (53, "Olga Dune"),
    ] {
        let fact = format!("{name} keeps bees.");
        out.push(cand_of(name, c7::EntityKind::Person, &fact, n));
    }
    out
}

/// The id of the one live entity named `name`.
fn id_of(g: &Garden, name: &str) -> String {
    entity_named(g.store(), name).0
}

/// A garden fed [`records`] where the owner merged Skiff into Boat, then answered that Boat is Bob
/// Quill, took it back and named them Nora Vale, that Sis is Olga Dune, that Gull is unknown and
/// that Ash Ferry and Rowan Elm are two; and how many decisions that is.
fn decided() -> (Garden, usize) {
    let mut g = fed(false, &records());
    settle(&mut g.store_mut(), DECIDED);
    let [boat, sis, gull, ash, rowan] =
        ["Boat", "Sis", "Gull", "Ash Ferry", "Rowan Elm"].map(|name| id_of(&g, name));
    let owner = MergeOrigin::new(OWNER);
    let (skiff, into) = (entity_named(g.store(), "Skiff"), entity_id(&boat));
    g.store_mut()
        .merge_entities(&skiff, &into, &owner, DECIDED)
        .unwrap();
    let bob = is_person(&boat, &id_of(&g, "Bob Quill"));
    let wrong = answered(&mut g, &bob, DECIDED + 1).answer_id;
    undone(&mut g, wrong, DECIDED + 2).unwrap();
    answered(&mut g, &is_named(&boat, "Nora Vale"), DECIDED + 3);
    let olga = is_person(&sis, &id_of(&g, "Olga Dune"));
    answered(&mut g, &olga, DECIDED + 4);
    let unknown = said(&[gull.as_str()], c7::WhoAnswerKind::Unknown);
    answered(&mut g, &unknown, DECIDED + 5);
    judge(&mut g, &ash, &rowan, Sameness::Unsure);
    let two = said(
        &[ash.as_str(), rowan.as_str()],
        c7::WhoAnswerKind::Different,
    );
    answered(&mut g, &two, DECIDED + 6);
    (g, 7)
}

#[test]
fn a_rebuilt_garden_takes_each_answer_and_each_undo_once() {
    let (mut old, entries) = decided();
    let mut rebuilt = fed(false, &records());
    let at = DECIDED + 100;
    settle(&mut rebuilt.store_mut(), at - 1);
    assert_eq!(
        apply(&mut rebuilt, &mut old, at),
        [format!("applied {entries} present 0 pending 0 refused 0")]
    );
    let seen = at + 1_000;
    for name in ["Nora Vale", "Olga Dune", "Gull", "Bob Quill", "Ash Ferry"] {
        let id = id_of(&rebuilt, name);
        assert_eq!(state(&rebuilt, &id, seen), state(&old, &id, seen), "{name}");
    }
    assert_eq!(id_of(&rebuilt, "Boat"), id_of(&rebuilt, "Nora Vale"));
    assert_eq!(id_of(&rebuilt, "Sis"), id_of(&rebuilt, "Olga Dune"));
    let (ash, rowan) = (id_of(&rebuilt, "Ash Ferry"), id_of(&rebuilt, "Rowan Elm"));
    assert!(is_stale(&mut rebuilt, &ash, &rowan));
    let open = rebuilt.garden_who_question(seen).unwrap();
    assert_eq!((open.question, open.open), (None, 0));
    assert_eq!(
        payloads(&rebuilt.store().decisions().unwrap()),
        payloads(&old.store().decisions().unwrap())
    );
    takes_nothing_more(&mut rebuilt, &mut old, entries, seen);
}

#[test]
fn a_rebuilt_garden_makes_two_namesakes_one_again() {
    let twins = [("p-boat", "Boat"), ("p-boat-2", "Boat")];
    let mut old = unresolved_garden(&twins, &facts("p-boat", 5));
    judge(&mut old, "p-boat", "p-boat-2", Sameness::Unsure);
    let same = said(&["p-boat", "p-boat-2"], c7::WhoAnswerKind::Same);
    answered(&mut old, &same, NOW);

    let mut rebuilt = unresolved_garden(&twins, &facts("p-boat", 5));
    assert_eq!(
        apply(&mut rebuilt, &mut old, NOW + 1),
        ["applied 1 present 0 pending 0 refused 0"]
    );
    assert_eq!(state(&rebuilt, "p-boat-2", NOW + 2), None);
    takes_nothing_more(&mut rebuilt, &mut old, 1, NOW + 2);
}
