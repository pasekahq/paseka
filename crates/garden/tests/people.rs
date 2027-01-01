//! C7 `people`, `people_named`, `people_now` and `person_important` (ADR-0178 section 10): the page
//! of people, its order, search and bounds, which facts it counts, who a name is and whom an id
//! stands for over merges, splits and their undo, and the owner's mark over merges, their undo and
//! a garden rebuilt from the archive. All people are fictional.

#![allow(missing_docs, clippy::unwrap_used, clippy::cast_precision_loss)]

mod support;

use paseka_garden::api::{ApiError, Garden};
use paseka_garden::decisions::{Decision, DecisionKind};
use paseka_garden::model::{EntityKind, Fact, Sensitivity};
use paseka_garden::people::{MAX_IDS, MAX_NAMES, MAX_PAGE_BYTES};
use paseka_garden::store::{MergeOrigin, OWNER, Store, StoreError};
use paseka_garden::wire::c7;
use serde_json::json;
use support::{
    DECIDED, accept, all_rows, apply, archive_decisions, archive_records, attributed, bulk_import,
    cand, entity, entity_id, entity_named, fact, fed, lexical, lexical_garden, merge, people_page,
    settle, unresolved_garden,
};

/// When the tests read and mark, after every fact but those a test writes later.
const NOW: i64 = DECIDED;

/// When a rebuilt garden takes the old journal.
const APPLIED: i64 = DECIDED + 100;

/// Everyone in pages of at most `limit`, each page starting where the last one ended.
fn walk(g: &Garden, limit: u64) -> Vec<c7::PeopleResponse> {
    let (mut pages, mut offset) = (Vec::new(), 0);
    loop {
        let next = people_page(g, None, limit, offset, NOW);
        assert_ne!(next.people, [], "a page before the end has people");
        offset += u64::try_from(next.people.len()).unwrap();
        let more = next.more;
        pages.push(next);
        if !more {
            return pages;
        }
    }
}

fn ids(people: &[c7::Person]) -> Vec<&str> {
    people.iter().map(|p| p.entity.as_str()).collect()
}

/// Sets or clears the mark of `id` at `at`; the answer's entity.
fn mark(g: &mut Garden, id: &str, important: bool, at: i64) -> String {
    let req = c7::PersonImportantRequest {
        entity: id.into(),
        important,
    };
    let answer = g.garden_person_important(&req, at).unwrap();
    assert_eq!(answer.important, important);
    answer.entity
}

/// The names of the people that are important.
fn important(g: &Garden) -> Vec<String> {
    let everyone = people_page(g, None, 200, 0, NOW).people;
    everyone
        .into_iter()
        .filter(|p| p.important)
        .map(|p| p.name)
        .collect()
}

/// Ada, Bob and Cy, without facts.
fn three() -> Garden {
    lexical_garden(&[("p-ada", "Ada"), ("p-bob", "Bob"), ("p-cy", "Cy")], &[])
}

#[test]
fn people_come_important_first_then_by_facts_last_fact_name_and_id_page_by_page() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .keep_owner("Ada Example", &["Ada".to_owned()])
        .unwrap();
    for (id, kind, name) in [
        ("p-gil", EntityKind::Person, "Gil"),
        ("p-eve-2", EntityKind::Person, "Eve"),
        ("p-eve-1", EntityKind::Person, "Eve"),
        ("p-dee", EntityKind::Person, "Dee"),
        ("p-cy", EntityKind::Person, "Cy"),
        ("p-bob", EntityKind::Person, "Bob"),
        ("p-fay", EntityKind::Person, "Fay"),
        ("p-hal", EntityKind::Person, "Hal"),
        ("i-boat", EntityKind::Item, "Boat"),
    ] {
        store
            .upsert_entity_unresolved(&entity(id, kind, name, &[]))
            .unwrap();
    }
    let said = |id: &str, e: &str, at: i64| fact(id, e, &format!("Said in {id}."), at, at);
    store
        .insert_facts(&[
            said("f-1", "p-bob", NOW - 90),
            said("f-2", "p-bob", NOW - 80),
            said("f-3", "p-cy", NOW - 20),
            said("f-4", "p-dee", NOW - 50),
            said("f-5", "p-eve-1", NOW - 50),
            said("f-6", "p-eve-2", NOW - 50),
            said("f-7", "p-hal", NOW - 95),
            said("f-8", "i-boat", NOW - 10),
        ])
        .unwrap();
    let mut g = lexical(store);
    mark(&mut g, "p-gil", true, NOW);
    mark(&mut g, "p-hal", true, NOW);

    let everyone = people_page(&g, None, 200, 0, NOW);
    assert_eq!(
        ids(&everyone.people),
        [
            "p-hal", "p-gil", "p-bob", "p-cy", "p-dee", "p-eve-1", "p-eve-2", OWNER, "p-fay"
        ]
    );
    assert_eq!((everyone.total, everyone.more), (9, false));
    let bob = c7::Person {
        entity: "p-bob".into(),
        name: "Bob".into(),
        aliases: Vec::new(),
        facts: 2,
        last_fact_at: Some((NOW - 80) as f64),
        important: false,
        owner: false,
        summary: None,
    };
    assert_eq!(everyone.people[2], bob);
    let owner = c7::Person {
        entity: OWNER.into(),
        name: "Ada Example".into(),
        aliases: vec!["Ada".into()],
        facts: 0,
        last_fact_at: None,
        important: false,
        owner: true,
        summary: None,
    };
    assert_eq!(everyone.people[7], owner);

    let pages = walk(&g, 2);
    assert_eq!(pages.len(), 5);
    assert!(pages.iter().all(|p| p.total == 9));
    let walked: Vec<c7::Person> = pages.into_iter().flat_map(|p| p.people).collect();
    assert_eq!(walked, everyone.people);
    let past = people_page(&g, None, 2, 9, NOW);
    assert_eq!((past.people, past.total, past.more), (vec![], 9, false));
}

#[test]
fn q_matches_part_of_a_name_or_an_alias_as_plain_text() {
    let mut store = Store::open_in_memory().unwrap();
    let people: [(&str, &str, &[&str]); 4] = [
        ("p-ada", "100% Ada", &[]),
        ("p-bo", "Ada_Bo", &["Boat Keeper"]),
        ("p-cy", "Cy", &["Five% Cy", "Old  Cy"]),
        ("p-kit", "O\"Neil 'Kit'", &[]),
    ];
    for (id, name, aliases) in people {
        store
            .upsert_entity(&entity(id, EntityKind::Person, name, aliases))
            .unwrap();
    }
    let g = lexical(store);
    let cases: [(&str, &[&str]); 9] = [
        ("%", &["p-ada", "p-cy"]),
        ("0%", &["p-ada"]),
        ("_", &["p-bo"]),
        ("NEIL 'k", &["p-kit"]),
        ("l\" OR", &[]),
        (" ada ", &["p-ada", "p-bo"]),
        ("oat  keep", &["p-bo"]),
        ("old cy", &["p-cy"]),
        ("  ", &["p-ada", "p-bo", "p-cy", "p-kit"]),
    ];
    for (q, found) in cases {
        let answer = people_page(&g, Some(q), 200, 0, NOW);
        assert_eq!(ids(&answer.people), found, "{q:?}");
        assert_eq!(usize::try_from(answer.total).unwrap(), found.len(), "{q:?}");
    }
    let second = people_page(&g, Some("ada"), 1, 1, NOW);
    assert_eq!(ids(&second.people), ["p-bo"]);
    assert_eq!((second.total, second.more), (2, false));
}

#[test]
fn a_crowd_with_long_names_is_paged_whole_within_the_bound_of_bytes() {
    let mut store = Store::open_in_memory().unwrap();
    let long = "x".repeat(3_000);
    store
        .atomically(|s| -> Result<(), StoreError> {
            for i in 0..2_000 {
                let name = format!("Person {i:04} {long}");
                let id = format!("p-{i:04}");
                s.upsert_entity_unresolved(&entity(&id, EntityKind::Person, &name, &[]))?;
            }
            s.upsert_entity_unresolved(&entity("p-zed", EntityKind::Person, "Zed", &[]))
        })
        .unwrap();
    let said: Vec<Fact> = (0..3_000)
        .map(|i| {
            let at = NOW - 3_000 + i;
            fact(&format!("f-{i}"), "p-zed", &format!("Remark {i}."), at, at)
        })
        .collect();
    store.insert_facts(&said).unwrap();
    let g = lexical(store);

    let pages = walk(&g, 200);
    assert!(pages[0].people.len() < 200, "the bytes end the page");
    let zed = &pages[0].people[0];
    assert_eq!((zed.entity.as_str(), zed.facts), ("p-zed", 3_000));
    assert!(pages.iter().all(|p| p.total == 2_001));
    let walked: Vec<&str> = pages.iter().flat_map(|p| ids(&p.people)).collect();
    let mut want = vec!["p-zed".to_owned()];
    want.extend((0..2_000).map(|i| format!("p-{i:04}")));
    assert_eq!(walked, want);
}

#[test]
fn a_person_larger_than_a_page_is_cut_and_the_walk_goes_on() {
    let mut store = Store::open_in_memory().unwrap();
    let huge = |c: &str| c.repeat(200 * 1024);
    let (first, second, third) = (huge("a"), huge("b"), huge("c"));
    let named = "z".repeat(600 * 1024);
    let people: [(&str, &str, &[&str]); 3] = [
        ("p-many", "Many", &[&first, &second, &third]),
        ("p-next", "Next", &["Nex"]),
        ("p-named", &named, &["Zed"]),
    ];
    for (id, name, aliases) in people {
        store
            .upsert_entity(&entity(id, EntityKind::Person, name, aliases))
            .unwrap();
    }
    let pages = walk(&lexical(store), 200);
    let shown: Vec<Vec<&str>> = pages.iter().map(|p| ids(&p.people)).collect();
    assert_eq!(shown, [vec!["p-many"], vec!["p-next", "p-named"]]);
    assert_eq!(pages[0].people[0].aliases, [first, second]);
    let cut = &pages[1].people[1];
    assert_eq!(cut.name.chars().count(), 240);
    assert_eq!(cut.aliases, ["Zed"]);
}

#[test]
fn only_the_facts_the_owners_readers_see_are_counted_and_a_merged_away_person_is_not_listed() {
    let said = |id: &str, at: i64| fact(id, "p-ada", &format!("Said in {id}."), at, at);
    let mut g = lexical_garden(
        &[("p-ada", "Ada Example"), ("p-bob", "Bob")],
        &[
            said("f-plain", NOW - 900),
            attributed("city", said("f-old-city", NOW - 800)),
            attributed("city", said("f-new-city", NOW - 500)),
            Fact {
                sensitivity: Sensitivity::Private,
                ..said("f-private", NOW - 400)
            },
            Fact {
                sensitivity: Sensitivity::Secret {
                    vault_ref: "vault:ada-passport".into(),
                },
                ..said("f-secret", NOW - 300)
            },
            Fact {
                expires_at: Some(NOW - 10),
                ..said("f-expired", NOW - 200)
            },
        ],
    );
    let counted = |g: &Garden, n: u64, last: i64, now: i64| {
        let ada = &people_page(g, Some("ada example"), 50, 0, now).people[0];
        assert_eq!((ada.facts, ada.last_fact_at), (n, Some(last as f64)));
    };
    counted(&g, 3, NOW - 400, NOW);

    accept(&mut g, &cand("Ada Example", "Ada Example keeps bees."), NOW);
    counted(&g, 3, NOW - 400, NOW + 1);
    settle(&mut g.store_mut(), NOW + 1);
    counted(&g, 4, NOW, NOW + 1);

    merge(&mut g, "p-ada", "p-bob", NOW + 10);
    let everyone = people_page(&g, None, 50, 0, NOW + 10);
    assert_eq!(ids(&everyone.people), ["p-bob"]);
    assert_eq!(everyone.total, 1);
    assert_eq!(everyone.people[0].aliases, ["Ada Example"]);
    counted(&g, 4, NOW, NOW + 10);
}

#[test]
fn a_mark_follows_a_merge_either_way_and_an_undo_gives_it_back_to_its_side() {
    let mut g = three();
    assert_eq!(mark(&mut g, "p-ada", true, NOW), "p-ada");
    for (from, into, merged) in [("p-ada", "p-bob", "Bob"), ("p-bob", "p-ada", "Ada")] {
        let id = merge(&mut g, from, into, NOW);
        assert_eq!(important(&g), [merged]);
        g.store_mut().unmerge(id, "owner", NOW).unwrap();
        assert_eq!(
            important(&g),
            ["Ada"],
            "after the undo of {from} into {into}"
        );
    }
}

#[test]
fn a_mark_follows_a_merge_of_a_merge_and_each_undo() {
    let mut g = three();
    mark(&mut g, "p-ada", true, NOW);
    let first = merge(&mut g, "p-ada", "p-bob", NOW);
    let second = merge(&mut g, "p-bob", "p-cy", NOW + 1);
    assert_eq!(important(&g), ["Cy"]);
    g.store_mut().unmerge(second, "owner", NOW + 2).unwrap();
    assert_eq!(important(&g), ["Bob"]);
    g.store_mut().unmerge(first, "owner", NOW + 3).unwrap();
    assert_eq!(important(&g), ["Ada"]);
}

#[test]
fn a_clear_after_a_merge_clears_both_sides_for_good() {
    let mut g = three();
    mark(&mut g, "p-ada", true, NOW);
    mark(&mut g, "p-bob", true, NOW);
    let id = merge(&mut g, "p-ada", "p-bob", NOW);
    assert_eq!(mark(&mut g, "p-ada", false, NOW + 1), "p-bob");
    assert_eq!(important(&g), Vec::<String>::new());
    g.store_mut().unmerge(id, "owner", NOW + 2).unwrap();
    assert_eq!(important(&g), Vec::<String>::new());
}

#[test]
fn a_change_of_a_mark_is_one_journal_entry_and_a_repeat_or_a_refusal_writes_nothing() {
    let mut g = three();
    g.store_mut()
        .upsert_entity(&entity("i-boat", EntityKind::Item, "Boat", &[]))
        .unwrap();
    mark(&mut g, "p-ada", true, NOW);
    let set = Decision {
        id: 1,
        at: NOW,
        by: "owner".into(),
        kind: DecisionKind::PersonImportant,
        payload: json!({
            "person": {"kind": "person", "name": "Ada", "aliases": []},
            "important": true,
        }),
    };
    assert_eq!(g.store().decisions().unwrap(), [set]);

    let before = g.store().revision().unwrap();
    mark(&mut g, "p-ada", true, NOW + 1);
    mark(&mut g, "p-bob", false, NOW + 1);
    let asked = |entity: &str| c7::PersonImportantRequest {
        entity: entity.into(),
        important: true,
    };
    let unknown = g.garden_person_important(&asked("p-nobody"), NOW + 1);
    assert!(matches!(unknown, Err(ApiError::Unknown(_))), "{unknown:?}");
    let item = g.garden_person_important(&asked("i-boat"), NOW + 1);
    assert!(matches!(item, Err(ApiError::Invalid(_))), "{item:?}");
    assert_eq!(g.store().revision().unwrap(), before);
    assert_eq!(important(&g), ["Ada"]);
}

#[test]
fn a_rebuilt_garden_takes_each_set_and_clear_of_the_old_journal_once() {
    let mut old = fed(false, &archive_records());
    let ada = entity_named(old.store(), "Ada Example").0;
    for set in [true, false, true] {
        mark(&mut old, &ada, set, DECIDED);
    }
    archive_decisions(&mut old.store_mut());
    mark(&mut old, &ada, false, DECIDED + 10);
    let bobby = entity_named(old.store(), "Bobby").0;
    for set in [true, false, true] {
        mark(&mut old, &bobby, set, DECIDED + 11);
    }
    assert_eq!(important(&old), ["Bobby"]);

    let mut new = fed(false, &archive_records());
    assert_eq!(
        apply(&mut new, &mut old, APPLIED),
        ["applied 13 present 0 pending 0 refused 0"]
    );
    assert_eq!(important(&new), ["Bobby"]);
    assert_eq!(
        apply(&mut new, &mut old, APPLIED + 1),
        ["applied 0 present 13 pending 0 refused 0"]
    );
    assert_eq!(important(&new), ["Bobby"]);
}

/// The night of the new garden merged the pair before the owner's decisions are applied.
#[test]
fn a_mark_applied_after_the_nights_merge_stays_on_its_side_when_the_merge_is_undone() {
    let (mut old, mut new) = (three(), three());
    mark(&mut old, "p-ada", true, DECIDED);
    let id = merge(&mut old, "p-ada", "p-bob", DECIDED + 1);
    old.store_mut().unmerge(id, "owner", DECIDED + 2).unwrap();
    assert_eq!(important(&old), ["Ada"]);

    merge(&mut new, "p-ada", "p-bob", DECIDED + 1);
    assert_eq!(
        apply(&mut new, &mut old, APPLIED),
        ["applied 2 present 0 pending 0 refused 0"]
    );
    assert_eq!(important(&new), ["Ada"]);
    assert_eq!(
        apply(&mut new, &mut old, APPLIED + 1),
        ["applied 0 present 2 pending 0 refused 0"]
    );
    assert_eq!(important(&new), ["Ada"]);
}

/// Two marked people of the old garden are the one owner of the new one, under another name.
#[test]
fn a_second_apply_keeps_a_cleared_mark_cleared_where_two_people_became_one() {
    let mut old = fed(false, &archive_records());
    let ada = entity_named(old.store(), "Ada").0;
    let ada_example = entity_named(old.store(), "Ada Example").0;
    mark(&mut old, &ada, true, DECIDED);
    mark(&mut old, &ada_example, true, DECIDED);
    old.store_mut()
        .merge_entities(
            &entity_id(&ada_example),
            &entity_id(&ada),
            &MergeOrigin::new("owner"),
            DECIDED + 1,
        )
        .unwrap();
    mark(&mut old, &ada, false, DECIDED + 2);

    let mut new = fed(true, &archive_records());
    assert_eq!(
        apply(&mut new, &mut old, APPLIED),
        ["applied 3 present 1 pending 0 refused 0"]
    );
    assert_eq!(
        apply(&mut new, &mut old, APPLIED + 1),
        ["applied 0 present 4 pending 0 refused 0"]
    );
    assert_eq!(important(&new), Vec::<String>::new());
}

#[test]
fn a_mark_waits_for_its_person_and_its_clear_waits_for_the_mark() {
    let mut old = fed(false, &archive_records());
    let bobby = entity_named(old.store(), "Bobby");
    let bob = entity_named(old.store(), "Bob");
    mark(&mut old, &bobby.0, true, DECIDED);
    old.store_mut()
        .merge_entities(&bobby, &bob, &MergeOrigin::new("owner"), DECIDED + 1)
        .unwrap();
    mark(&mut old, &bob.0, false, DECIDED + 2);

    let (late, others): (Vec<_>, Vec<_>) = archive_records()
        .into_iter()
        .partition(|r| r.entity.as_deref() == Some("Bobby"));
    let mut new = fed(false, &others);
    assert_eq!(
        apply(&mut new, &mut old, APPLIED),
        [
            "applied 0 present 0 pending 3 refused 0",
            "1 person_important pending: person: no match",
            "2 merge pending: from: no match",
            "3 person_important pending: no mark to clear",
        ]
    );
    bulk_import(&mut new, &late, APPLIED + 10);
    assert_eq!(
        apply(&mut new, &mut old, APPLIED + 20),
        ["applied 3 present 0 pending 0 refused 0"]
    );
    assert_eq!(important(&new), Vec::<String>::new());
}

#[test]
fn a_mark_whose_key_names_two_people_is_refused() {
    let mut old = three();
    mark(&mut old, "p-bob", true, DECIDED);
    let mut new = unresolved_garden(&[("p-1", "Bob"), ("p-2", "Bob")], &[]);
    assert_eq!(
        apply(&mut new, &mut old, APPLIED),
        [
            "applied 0 present 0 pending 0 refused 1",
            "1 person_important refused: person: 2 matches",
        ]
    );
    assert_eq!(important(&new), Vec::<String>::new());
}

/// What C7 `people_named` answers for `names`, within its bound of bytes.
fn answers(g: &Garden, names: &[&str]) -> Vec<c7::NamedPerson> {
    let req = c7::PeopleNamedRequest {
        names: names.iter().map(|n| (*n).to_owned()).collect(),
    };
    let answer = g.garden_people_named(&req).unwrap();
    assert!(serde_json::to_vec(&answer).unwrap().len() <= MAX_PAGE_BYTES);
    answer.answers
}

/// Per name the id of the person it names, else the status of its answer.
fn named(g: &Garden, names: &[&str]) -> Vec<String> {
    answers(g, names)
        .into_iter()
        .map(|a| {
            a.person
                .map_or_else(|| a.status.as_str().to_owned(), |p| p.entity)
        })
        .collect()
}

/// What C7 `people_now` answers for `ids`.
fn asked_now(g: &Garden, ids: &[&str]) -> Result<c7::PeopleNowResponse, ApiError> {
    g.garden_people_now(&c7::PeopleNowRequest {
        entities: ids.iter().map(|id| (*id).to_owned()).collect(),
    })
}

/// A person's id and the ids merged into them.
type WithMerged = (String, Vec<String>);

/// Per id the live person it stands for, else the status of its answer; and each of those people
/// with the ids merged into them.
fn standing(g: &Garden, ids: &[&str]) -> (Vec<String>, Vec<WithMerged>) {
    let answer = asked_now(g, ids).unwrap();
    let answers = answer
        .answers
        .into_iter()
        .map(|a| a.entity.unwrap_or_else(|| a.status.as_str().to_owned()))
        .collect();
    let people = answer.people.into_iter().map(|p| (p.entity, p.merged));
    (answers, people.collect())
}

/// `people`, each with the ids merged into them, as [`standing`] answers them.
fn with_merged(people: &[(&str, &[&str])]) -> Vec<WithMerged> {
    people
        .iter()
        .map(|(id, merged)| {
            let merged = merged.iter().map(|m| (*m).to_owned()).collect();
            ((*id).to_owned(), merged)
        })
        .collect()
}

#[test]
fn a_name_or_an_alias_names_its_person_and_a_likeness_or_an_id_names_nobody() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .keep_owner("Ada Example", &["Addie".to_owned()])
        .unwrap();
    let people: [(&str, &str, &[&str]); 2] = [
        ("p-mira", "Mira Velde", &["Mimi"]),
        ("p-marina", "Marina", &[]),
    ];
    for (id, name, aliases) in people {
        store
            .upsert_entity(&entity(id, EntityKind::Person, name, aliases))
            .unwrap();
    }
    let g = lexical(store);
    let cyrillic = "\u{41c}\u{438}\u{440}\u{430} \u{412}\u{435}\u{43b}\u{44c}\u{434}\u{435}";
    for (name, want) in [
        ("Mira Velde", "p-mira"),
        ("  mira   VELDE ", "p-mira"),
        ("mimi", "p-mira"),
        (cyrillic, "p-mira"),
        ("ada example", OWNER),
        ("ADDIE", OWNER),
        ("Martina", "unknown"),
        ("Ada Exampla", "unknown"),
        ("p-mira", "unknown"),
        (OWNER, "unknown"),
        ("Nobody", "unknown"),
        ("  ", "unknown"),
    ] {
        assert_eq!(named(&g, &[name]), [want], "{name:?}");
    }
    let known = |entity: &str, name: &str, owner: bool| c7::NamedPerson {
        status: c7::NameStatus::Known,
        person: Some(c7::PersonRef {
            entity: entity.into(),
            name: name.into(),
            owner,
            has_account: Some(false),
        }),
    };
    let nobody = c7::NamedPerson {
        status: c7::NameStatus::Unknown,
        person: None,
    };
    assert_eq!(
        answers(&g, &["Mimi", "Nobody", "Addie"]),
        [
            known("p-mira", "Mira Velde", false),
            nobody,
            known(OWNER, "Ada Example", true),
        ]
    );
}

#[test]
fn two_people_of_one_name_are_ambiguous_until_one_is_merged_away() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .keep_owner("Ada Example", &["Ada".to_owned()])
        .unwrap();
    let cyrillic_mira = "\u{41c}\u{438}\u{440}\u{430}";
    let people: [(&str, &str, &[&str]); 5] = [
        ("p-ada", "Ada", &[]),
        ("p-sasha", "Sasha Reed", &[]),
        ("p-reed", "Alex Reed", &["sasha  reed"]),
        ("p-mira", cyrillic_mira, &[]),
        ("p-accent", "M\u{ed}ra", &[]),
    ];
    for (id, name, aliases) in people {
        store
            .upsert_entity_unresolved(&entity(id, EntityKind::Person, name, aliases))
            .unwrap();
    }
    let mut g = lexical(store);
    assert_eq!(named(&g, &["Ada", "Ada Example"]), ["ambiguous", OWNER]);
    assert_eq!(
        named(&g, &["Mira", "M\u{ed}ra"]),
        ["ambiguous", "p-accent"],
        "an equal name comes before an equal transliteration"
    );

    let sashas = ["Sasha Reed", "Alex Reed"];
    assert_eq!(named(&g, &sashas), ["ambiguous", "p-reed"]);
    let id = merge(&mut g, "p-reed", "p-sasha", NOW);
    assert_eq!(named(&g, &sashas), ["p-sasha", "p-sasha"]);
    g.store_mut().unmerge(id, "owner", NOW + 1).unwrap();
    assert_eq!(named(&g, &sashas), ["ambiguous", "p-reed"]);
}

#[test]
fn an_entity_of_another_kind_neither_answers_nor_makes_a_name_ambiguous() {
    let mut store = Store::open_in_memory().unwrap();
    for (id, kind, name) in [
        ("p-linden", EntityKind::Person, "Linden"),
        ("i-linden", EntityKind::Item, "Linden"),
        ("i-boat", EntityKind::Item, "Boat"),
    ] {
        store.upsert_entity(&entity(id, kind, name, &[])).unwrap();
    }
    assert_eq!(
        named(&lexical(store), &["Linden", "Boat"]),
        ["p-linden", "unknown"]
    );
}

#[test]
fn ids_follow_a_chain_of_merges_and_each_undo() {
    let mut g = three();
    g.store_mut()
        .upsert_entity(&entity("i-boat", EntityKind::Item, "Boat", &[]))
        .unwrap();
    let all = ["p-cy", "p-nobody", "p-ada", "i-boat", "p-bob"];
    let apart = (
        ["p-cy", "unknown", "p-ada", "not_person", "p-bob"]
            .map(String::from)
            .to_vec(),
        with_merged(&[("p-cy", &[]), ("p-ada", &[]), ("p-bob", &[])]),
    );
    let paired = (
        ["p-cy", "unknown", "p-bob", "not_person", "p-bob"]
            .map(String::from)
            .to_vec(),
        with_merged(&[("p-cy", &[]), ("p-bob", &["p-ada"])]),
    );
    let one = (
        ["p-cy", "unknown", "p-cy", "not_person", "p-cy"]
            .map(String::from)
            .to_vec(),
        with_merged(&[("p-cy", &["p-ada", "p-bob"])]),
    );
    assert_eq!(standing(&g, &all), apart);
    let first = merge(&mut g, "p-ada", "p-bob", NOW);
    assert_eq!(standing(&g, &all), paired);
    let second = merge(&mut g, "p-bob", "p-cy", NOW + 1);
    assert_eq!(standing(&g, &all), one);
    g.store_mut().unmerge(second, "owner", NOW + 2).unwrap();
    assert_eq!(standing(&g, &all), paired);
    g.store_mut().unmerge(first, "owner", NOW + 3).unwrap();
    assert_eq!(standing(&g, &all), apart);
}

#[test]
fn a_merge_across_kinds_carries_the_id_and_the_name_to_the_survivors_kind_until_its_undo() {
    let mut g = three();
    g.store_mut()
        .upsert_entity(&entity("i-boat", EntityKind::Item, "Boat", &[]))
        .unwrap();
    let ids = ["i-boat", "p-ada"];
    let names = ["Boat", "Ada"];
    let origin = MergeOrigin::new("night");
    let (item, ada) = (entity_id("i-boat"), entity_id("p-ada"));
    for (from, into, answers, people, who) in [
        (
            &item,
            &ada,
            ["p-ada", "p-ada"],
            with_merged(&[("p-ada", &["i-boat"])]),
            ["p-ada", "p-ada"],
        ),
        (
            &ada,
            &item,
            ["not_person", "not_person"],
            Vec::new(),
            ["unknown", "unknown"],
        ),
    ] {
        let merged = g
            .store_mut()
            .merge_across_kinds(from, into, &origin, NOW)
            .unwrap();
        assert_eq!(
            standing(&g, &ids),
            (answers.map(String::from).to_vec(), people)
        );
        assert_eq!(named(&g, &names), who);
        g.store_mut().unmerge(merged.id, "owner", NOW).unwrap();
        assert_eq!(
            standing(&g, &ids),
            (
                vec!["not_person".to_owned(), "p-ada".to_owned()],
                with_merged(&[("p-ada", &[])])
            )
        );
        assert_eq!(named(&g, &names), ["unknown", "p-ada"]);
    }
}

#[test]
fn a_split_leaves_the_id_with_the_person_who_kept_it() {
    let said = |id: &str| fact(id, "p-ada", &format!("Said in {id}."), NOW - 9, NOW - 9);
    let mut g = lexical_garden(&[("p-ada", "Ada")], &[said("f-1"), said("f-2")]);
    let order = c7::SplitRequest {
        entity: "p-ada".into(),
        facts: vec!["f-2".into()],
        into: c7::SplitInto {
            entity: None,
            name: Some("Ada".into()),
            aliases: None,
        },
        asked_by: "owner".into(),
        reason: None,
    };
    let split = g.garden_split(&order, NOW).unwrap();
    let other = split.into.as_str();
    let ids = ["p-ada", other];
    assert_eq!(
        standing(&g, &ids),
        (
            ids.map(String::from).to_vec(),
            with_merged(&[("p-ada", &[]), (other, &[])])
        )
    );
    assert_eq!(named(&g, &["Ada"]), ["ambiguous"]);

    let undo = c7::SplitUndoRequest {
        split_id: split.split_id,
    };
    g.garden_split_undo(&undo, NOW + 1).unwrap();
    assert_eq!(
        standing(&g, &ids),
        (
            vec!["p-ada".to_owned(); 2],
            with_merged(&[("p-ada", &[other])])
        )
    );
    assert_eq!(named(&g, &["Ada"]), ["p-ada"]);
}

#[test]
fn asking_who_a_name_or_an_id_is_writes_nothing() {
    let mut g = three();
    merge(&mut g, "p-ada", "p-bob", NOW);
    let stored = |g: &Garden| (g.store().revision().unwrap(), all_rows(g.store()));
    let before = stored(&g);
    let names = ["Ada", "Cy", "Nobody"];
    let ids = ["p-ada", "p-cy", "p-nobody"];
    let first = (named(&g, &names), standing(&g, &ids));
    assert_eq!((named(&g, &names), standing(&g, &ids)), first);
    assert_eq!(stored(&g), before);
}

#[test]
fn a_call_takes_one_to_fifty_names_or_one_to_two_hundred_ids() {
    let g = three();
    let by_name = |n: usize| {
        g.garden_people_named(&c7::PeopleNamedRequest {
            names: vec!["Ada".into(); n],
        })
    };
    let by_id = |n: usize| asked_now(&g, &vec!["p-ada"; n]);
    for n in [0, MAX_NAMES + 1] {
        let refused = by_name(n);
        assert!(matches!(refused, Err(ApiError::Invalid(_))), "{refused:?}");
    }
    for n in [0, MAX_IDS + 1] {
        let refused = by_id(n);
        assert!(matches!(refused, Err(ApiError::Invalid(_))), "{refused:?}");
    }
    assert_eq!(by_name(MAX_NAMES).unwrap().answers.len(), MAX_NAMES);
    let full = by_id(MAX_IDS).unwrap();
    assert_eq!((full.answers.len(), full.people.len()), (MAX_IDS, 1));
}

#[test]
fn names_are_cut_only_when_the_answer_would_pass_its_bytes() {
    let long = "x".repeat(20 * 1024);
    let people: Vec<(String, String)> = (0..MAX_NAMES)
        .map(|i| (format!("p-{i:02}"), format!("Person {i:02} {long}")))
        .collect();
    let people: Vec<(&str, &str)> = people
        .iter()
        .map(|(id, name)| (id.as_str(), name.as_str()))
        .collect();
    let g = unresolved_garden(&people, &[]);
    let (ids, names): (Vec<&str>, Vec<&str>) = people.iter().copied().unzip();
    let lengths = |n: usize| {
        let by_name: Vec<usize> = answers(&g, &names[..n])
            .into_iter()
            .map(|a| a.person.unwrap().name.chars().count())
            .collect();
        let now = asked_now(&g, &ids[..n]).unwrap();
        assert!(serde_json::to_vec(&now).unwrap().len() <= MAX_PAGE_BYTES);
        let by_id: Vec<usize> = now.people.iter().map(|p| p.name.chars().count()).collect();
        (by_name, by_id)
    };
    let whole = names[0].chars().count();
    assert_eq!(lengths(2), (vec![whole; 2], vec![whole; 2]));
    assert_eq!(
        lengths(MAX_NAMES),
        (vec![240; MAX_NAMES], vec![240; MAX_NAMES])
    );
}

/// The rows a chain of merges leaves are written at once: thousands of merges take too long.
#[test]
fn every_merged_id_is_answered_once_and_an_answer_of_too_many_is_refused() {
    let mut store = Store::open_in_memory().unwrap();
    let pad = "x".repeat(193);
    let ids: Vec<String> = (0..2_700).map(|i| format!("m-{i:04}-{pad}")).collect();
    store
        .atomically(|s| -> Result<(), StoreError> {
            for id in ids.iter().map(String::as_str).chain(["p-crowd"]) {
                s.upsert_entity_unresolved(&entity(id, EntityKind::Person, "Crowd", &[]))?;
            }
            Ok(())
        })
        .unwrap();
    let mut g = lexical(store);
    let point = |g: &mut Garden, like: &str| {
        let sql = "UPDATE entities SET merged_into = 'p-crowd' WHERE id LIKE ?1";
        g.store_mut().conn().execute(sql, [like]).unwrap();
    };
    let asked: Vec<&str> = ids[..MAX_IDS].iter().map(String::as_str).collect();

    point(&mut g, "m-0%");
    let (stand_for, people) = standing(&g, &asked);
    assert_eq!(stand_for, ["p-crowd"; MAX_IDS]);
    assert_eq!(people, [("p-crowd".to_owned(), ids[..1_000].to_vec())]);

    point(&mut g, "m-%");
    let refused = asked_now(&g, &["p-crowd"]);
    assert!(matches!(refused, Err(ApiError::Invalid(_))), "{refused:?}");
}
