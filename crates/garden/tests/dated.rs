//! C7 `dated` (ADR-0190): the facts that fall on the days of a range, the owner's important days.
//! An event counts on the day its source gave ahead of it (`valid_from` at 00:00 UTC, after the
//! source was observed), once per entity and day; a birthday given as a date on each anniversary;
//! nothing superseded, expired, told on its own day or without a given date. All people and
//! events are fictional.

#![allow(missing_docs, clippy::unwrap_used)]

mod support;

use paseka_garden::api::{ApiError, Garden};
use paseka_garden::model::{EntityId, EntityKind, Fact, FactId};
use paseka_garden::wire::c7;
use support::{attributed, entity, fact, lexical_garden, midnight, settle};

/// When the facts were written: 2026-12-01, before every day the tests ask for.
fn recorded() -> i64 {
    midnight("2026-12-01") + 3_600
}

/// When the tests ask: 2026-12-20.
fn now() -> i64 {
    midnight("2026-12-20")
}

/// Adds the event entity `id` named `name` and answers its id.
fn event(g: &mut Garden, id: &str, name: &str) -> String {
    g.store_mut()
        .upsert_entity(&entity(id, EntityKind::Event, name, &[]))
        .unwrap()
        .0
}

/// The birthdays of the people of [`garden`].
fn birthdays() -> Vec<Fact> {
    let r = recorded();
    vec![
        attributed(
            "birthday",
            fact(
                "f-ada-born",
                "p-ada",
                "Ada Example was born on 14 December 1990.",
                midnight("1990-12-14"),
                r,
            ),
        ),
        attributed(
            "birthday",
            fact(
                "f-bob-born",
                "p-bob",
                "Bob Sample has his birthday in mid-December.",
                midnight("2026-12-14") + 7_200,
                r,
            ),
        ),
        attributed(
            "birthday",
            fact(
                "f-cleo-born",
                "p-cleo",
                "Cleo Sample was born on 29 February 2000.",
                midnight("2000-02-29"),
                r,
            ),
        ),
        // Imported from a journal section of 22 November: no date of its own, so it starts
        // when it was observed, 00:00 UTC of the section's day.
        attributed(
            "birthday",
            fact(
                "f-dana-born",
                "p-dana",
                "Dana Sample has a birthday soon.",
                midnight("2026-11-22"),
                midnight("2026-11-22"),
            ),
        ),
    ]
}

/// The synthetic garden: Ada Example born 14 December 1990, Bob Sample whose birthday has no
/// given date, Cleo Sample born 29 February 2000; the example app's launch on 16 December with
/// two facts, a team dinner that day, a meeting written at the moment it was heard of (no given
/// date), a fair superseded, a sale expired, a report dated the day it was told of and a trip in
/// January, all but the report told of on 1 December.
fn garden() -> (Garden, Vec<String>) {
    let r = recorded();
    let mut g = lexical_garden(
        &[
            ("p-ada", "Ada Example"),
            ("p-bob", "Bob Sample"),
            ("p-cleo", "Cleo Sample"),
            ("p-dana", "Dana Sample"),
        ],
        &birthdays(),
    );
    let launch = event(&mut g, "e-launch", "Launch of the example app");
    let dinner = event(&mut g, "e-dinner", "Team dinner");
    let meeting = event(&mut g, "e-meeting", "Meeting with the printer");
    let fair = event(&mut g, "e-fair", "Winter fair");
    let sale = event(&mut g, "e-sale", "Bakery sale");
    let trip = event(&mut g, "e-trip", "Trip to the coast");
    let report = event(&mut g, "e-report", "Quarterly report written");
    let day = midnight("2026-12-16");
    let mut expiring = fact(
        "f-sale",
        &sale,
        "The bakery sale is on 13 December.",
        midnight("2026-12-13"),
        r,
    );
    expiring.expires_at = Some(r + 60);
    let facts = [
        fact(
            "f-launch",
            &launch,
            "The example app launches on 16 December.",
            day,
            r,
        ),
        fact(
            "f-launch-2",
            &launch,
            "The launch of the example app is on 16 December.",
            day,
            r + 10,
        ),
        fact(
            "f-dinner",
            &dinner,
            "The team dinner is on 16 December.",
            day,
            r,
        ),
        fact(
            "f-meeting",
            &meeting,
            "A meeting with the printer was mentioned.",
            midnight("2026-12-15") + 3_600,
            r,
        ),
        fact(
            "f-fair",
            &fair,
            "The winter fair is on 12 December.",
            midnight("2026-12-12"),
            r,
        ),
        expiring,
        // Told on its own day: the day's log, not an important day.
        fact(
            "f-report",
            &report,
            "The quarterly report was written on 15 December.",
            midnight("2026-12-15"),
            midnight("2026-12-15") + 36_000,
        ),
        fact(
            "f-trip",
            &trip,
            "The trip to the coast starts on 5 January.",
            midnight("2027-01-05"),
            r,
        ),
    ];
    let ids = [launch, dinner, meeting, fair, sale, trip, report].to_vec();
    {
        let mut store = g.store_mut();
        store.insert_facts(&facts).unwrap();
        store.supersede(&FactId("f-fair".into()), r + 100).unwrap();
    }
    (g, ids)
}

fn dated(g: &Garden, from: &str, to: &str) -> Result<c7::DatedResponse, ApiError> {
    g.garden_dated(
        &c7::DatedRequest {
            from: from.into(),
            to: to.into(),
        },
        now(),
    )
}

/// An item as `(day, kind, entity name, fact id, year)`.
type Listed = (String, c7::DatedKind, String, String, Option<i64>);

/// Each item as [`Listed`].
fn listed(answer: &c7::DatedResponse) -> Vec<Listed> {
    answer
        .items
        .iter()
        .map(|i| {
            (
                i.day.clone(),
                i.kind,
                i.name.clone(),
                i.fact.clone(),
                i.year,
            )
        })
        .collect()
}

#[test]
fn a_week_lists_the_birthday_and_the_dated_events_once_each() {
    let (g, ids) = garden();
    let answer = dated(&g, "2026-12-11", "2026-12-17").unwrap();
    assert_eq!(
        listed(&answer),
        vec![
            (
                "2026-12-14".into(),
                c7::DatedKind::Birthday,
                "Ada Example".into(),
                "f-ada-born".into(),
                Some(1990)
            ),
            (
                "2026-12-16".into(),
                c7::DatedKind::Event,
                "Launch of the example app".into(),
                "f-launch".into(),
                None
            ),
            (
                "2026-12-16".into(),
                c7::DatedKind::Event,
                "Team dinner".into(),
                "f-dinner".into(),
                None
            ),
        ],
        "no undated birthday or meeting, no superseded fair, no expired sale, no report told on its day"
    );
    assert_eq!(answer.items[1].entity, ids[0]);
    assert_eq!(
        answer.items[1].text,
        "The example app launches on 16 December."
    );
    assert_eq!(answer.truncated, None);
}

#[test]
fn a_range_across_the_new_year_holds_the_january_event_and_no_other_day() {
    let (g, _) = garden();
    let answer = dated(&g, "2026-12-30", "2027-01-30").unwrap();
    assert_eq!(
        listed(&answer),
        vec![(
            "2027-01-05".into(),
            c7::DatedKind::Event,
            "Trip to the coast".into(),
            "f-trip".into(),
            None
        )]
    );
}

#[test]
fn a_leap_day_birthday_falls_on_the_28th_of_a_common_year_and_never_before_birth() {
    let (g, _) = garden();
    let common = dated(&g, "2027-02-20", "2027-03-05").unwrap();
    assert_eq!(
        listed(&common),
        vec![(
            "2027-02-28".into(),
            c7::DatedKind::Birthday,
            "Cleo Sample".into(),
            "f-cleo-born".into(),
            Some(2000)
        )]
    );
    let leap = dated(&g, "2028-02-20", "2028-03-05").unwrap();
    assert_eq!(leap.items.len(), 1);
    assert_eq!(leap.items[0].day, "2028-02-29");
    let before_birth = dated(&g, "1989-12-01", "1989-12-31").unwrap();
    assert!(before_birth.items.is_empty(), "{before_birth:?}");
}

#[test]
fn a_bad_day_a_reversed_range_and_more_than_62_days_are_invalid() {
    let (g, _) = garden();
    for (from, to) in [
        ("16.12.2026", "2026-12-17"),
        ("2026-12-11", "2026-02-30"),
        ("2026-12-17", "2026-12-11"),
        ("2026-12-01", "2027-02-01"),
    ] {
        let refused = dated(&g, from, to).unwrap_err();
        assert!(
            matches!(refused, ApiError::Invalid(_)),
            "{from} {to}: {refused}"
        );
    }
    assert!(dated(&g, "2026-12-01", "2027-01-31").is_ok(), "62 days");
}

#[test]
fn a_birthday_that_starts_when_it_was_told_is_no_date() {
    let (g, _) = garden();
    let answer = dated(&g, "2026-11-15", "2026-11-30").unwrap();
    assert!(answer.items.is_empty(), "{answer:?}");
}

#[test]
fn a_long_text_is_cut_to_240_characters() {
    let (mut g, _) = garden();
    let party = event(&mut g, "e-party", "Long party");
    let text = "word ".repeat(100);
    g.store_mut()
        .insert_fact(&fact(
            "f-party",
            &party,
            &text,
            midnight("2026-12-12"),
            recorded(),
        ))
        .unwrap();
    let answer = dated(&g, "2026-12-12", "2026-12-12").unwrap();
    assert_eq!(answer.items.len(), 1);
    let cut = &answer.items[0].text;
    assert_eq!(cut.chars().count(), 240);
    assert!(cut.ends_with('…'), "{cut}");
}

/// A birthday of Ada Example, `id`, given as `day` and observed at `observed`.
fn ada_born(id: &str, day: &str, observed: i64) -> Fact {
    let text = format!("Ada Example was born on {day}.");
    attributed(
        "birthday",
        fact(id, "p-ada", &text, midnight(day), observed),
    )
}

/// The days of December 2026 on which `g` lists a birthday, with their facts' ids.
fn december(g: &Garden) -> Vec<(String, String)> {
    dated(g, "2026-12-01", "2026-12-31")
        .unwrap()
        .items
        .into_iter()
        .filter(|i| i.kind == c7::DatedKind::Birthday)
        .map(|i| (i.day, i.fact))
        .collect()
}

/// The current birthdays of Ada Example as (id, `valid_from`, `valid_to`).
fn current_spans(g: &Garden) -> Vec<(String, i64, Option<i64>)> {
    g.store()
        .history(&EntityId("p-ada".into()))
        .unwrap()
        .into_iter()
        .filter(|f| f.superseded_at.is_none())
        .map(|f| (f.id.0, f.valid_from, f.valid_to))
        .collect()
}

/// Ada Example born on `born`, from `source` observed at `observed`.
fn says_born(born: &str, source: c7::SourceKind, observed: i64) -> c7::ProposeRequest {
    serde_json::from_value(serde_json::json!({
        "fact": format!("Ada Example was born on {born}."), "entity": "Ada Example",
        "kind": "person", "attribute": "birthday", "source_kind": source,
        "source_ref": format!("msg:{born}:{observed}"), "valid_from": midnight(born),
        "observed_at": observed,
    }))
    .unwrap()
}

/// The outcome of `request` said at `at`, processed on the night path at once.
fn decided(g: &mut Garden, request: &c7::ProposeRequest, at: i64) -> c7::ProposeResponse {
    let written = g.garden_propose(request, at).unwrap();
    assert_eq!(written.status, c7::ProposalStatus::Seeded, "{written:?}");
    let done = c7::SeedbedDoneRequest {
        items: vec![c7::SeedbedDoneItem {
            r#ref: written.proposal_id,
            candidates: None,
        }],
    };
    let mut items = g.garden_seedbed_done(&done, at).unwrap().items;
    settle(&mut g.store_mut(), at);
    items.remove(0).outcomes.remove(0)
}

/// A garden where the owner said on 1 December that Ada Example was born on 14 December 1990.
fn born_on_the_14th() -> Garden {
    let mut g = lexical_garden(&[("p-ada", "Ada Example")], &[]);
    let said = says_born("1990-12-14", c7::SourceKind::Owner, recorded());
    let answer = decided(&mut g, &said, recorded());
    assert_eq!(answer.status, c7::ProposalStatus::Accepted, "{answer:?}");
    g
}

/// Checks that `day` is Ada Example's one birthday, open-ended, and the one the calendar lists.
fn assert_born_on(g: &Garden, day: &str) {
    let listed: Vec<String> = december(g).into_iter().map(|(day, _)| day).collect();
    assert_eq!(listed, [day.replace("1990", "2026")]);
    let current = current_spans(g);
    assert_eq!(current.len(), 1);
    assert_eq!((current[0].1, current[0].2), (midnight(day), None));
}

#[test]
fn a_birthday_corrected_in_either_direction_is_listed_on_the_new_day_alone() {
    let corrected = recorded() + 86_400;
    for day in ["1990-12-15", "1990-12-13"] {
        let mut g = born_on_the_14th();
        let said = says_born(day, c7::SourceKind::Owner, corrected);
        decided(&mut g, &said, corrected);
        assert_born_on(&g, day);
        // What was believed before the correction is still known.
        let ada = EntityId("p-ada".into());
        let before = g.store().facts_of(&ada, now(), corrected - 1).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].valid_from, midnight("1990-12-14"));
    }
}

#[test]
fn a_weaker_or_older_source_of_another_birthday_waits_for_the_owner_who_may_take_it() {
    let at = recorded() + 86_400;
    for day in ["1990-12-15", "1990-12-13"] {
        for (source, observed) in [
            (c7::SourceKind::Internet, at),
            (c7::SourceKind::Owner, recorded() - 86_400),
        ] {
            let mut g = born_on_the_14th();
            let answer = decided(&mut g, &says_born(day, source, observed), at);
            assert_eq!(answer.status, c7::ProposalStatus::Queued, "{answer:?}");
            assert_born_on(&g, "1990-12-14");
            let accept: c7::ResolveRequest = serde_json::from_value(serde_json::json!({
                "proposal_id": answer.proposal_id, "action": "accept",
            }))
            .unwrap();
            g.garden_resolve(&accept, at + 60).unwrap();
            assert_born_on(&g, day);
        }
    }
}

#[test]
fn a_birthday_moved_in_the_same_words_is_no_duplicate() {
    let at = recorded() + 86_400;
    let words = |born: &str, observed| c7::ProposeRequest {
        fact: "Ada Example's birthday is 14 December.".into(),
        ..says_born(born, c7::SourceKind::Owner, observed)
    };
    for year in ["1991-12-14", "1989-12-14"] {
        let mut g = lexical_garden(&[("p-ada", "Ada Example")], &[]);
        decided(&mut g, &words("1990-12-14", recorded()), recorded());
        decided(&mut g, &words(year, at), at);
        let current = current_spans(&g);
        assert_eq!(current.len(), 1);
        assert_eq!((current[0].1, current[0].2), (midnight(year), None));
    }
}

#[test]
fn a_birthday_the_owner_accepted_is_not_undone_by_an_archive_message() {
    let at = recorded() + 86_400;
    let mut g = born_on_the_14th();
    let web = says_born("1990-12-15", c7::SourceKind::Internet, at);
    let queued = decided(&mut g, &web, at);
    let accept: c7::ResolveRequest = serde_json::from_value(serde_json::json!({
        "proposal_id": queued.proposal_id, "action": "accept",
    }))
    .unwrap();
    g.garden_resolve(&accept, at + 60).unwrap();
    for day in ["1990-12-14", "1990-12-16"] {
        let raw = says_born(day, c7::SourceKind::Raw, at + 120);
        let answer = decided(&mut g, &raw, at + 120);
        assert_eq!(answer.status, c7::ProposalStatus::Queued, "{answer:?}");
        assert_born_on(&g, "1990-12-15");
    }
}

#[test]
fn the_same_birthday_in_other_words_repeats_it_and_never_ends_it() {
    let at = recorded() + 86_400;
    let mut g = born_on_the_14th();
    let other = |source, observed, valid_to| c7::ProposeRequest {
        fact: "14 December 1990 is the day Ada Example was born.".into(),
        valid_to,
        ..says_born("1990-12-14", source, observed)
    };
    for (source, observed) in [
        (c7::SourceKind::Owner, recorded() - 86_400),
        (c7::SourceKind::Internet, at),
    ] {
        let answer = decided(&mut g, &other(source, observed, None), at);
        assert_eq!(answer.status, c7::ProposalStatus::Duplicate, "{answer:?}");
    }
    // 14 December 1992, 00:00 UTC.
    let end = Some(724_291_200.0);
    let answer = decided(&mut g, &other(c7::SourceKind::Owner, at, end), at);
    assert_eq!(answer.status, c7::ProposalStatus::Accepted, "{answer:?}");
    assert_born_on(&g, "1990-12-14");
}

#[test]
fn a_birthday_told_without_a_date_replaces_no_date() {
    let r = recorded();
    let mut g = lexical_garden(
        &[("p-ada", "Ada Example")],
        &[ada_born("f-born", "1990-12-15", r)],
    );
    let vague = attributed(
        "birthday",
        fact(
            "f-vague",
            "p-ada",
            "Ada Example has a birthday soon.",
            r + 200,
            r + 200,
        ),
    );
    g.store_mut().insert_fact(&vague).unwrap();
    let days: Vec<String> = december(&g).into_iter().map(|(day, _)| day).collect();
    assert_eq!(days, ["2026-12-15"]);
}

/// A build before corrected birthdays were replaced whole left the old date current beside the
/// new one, and written first.
#[test]
fn of_two_current_spans_the_one_observed_last_is_listed() {
    let r = recorded();
    let g = lexical_garden(
        &[("p-ada", "Ada Example")],
        &[
            ada_born("f-old", "1990-12-14", r),
            Fact {
                attribute: None,
                ..ada_born("f-new", "1990-12-15", r + 100)
            },
        ],
    );
    g.store()
        .conn()
        .execute(
            "UPDATE facts SET attribute = 'birthday' WHERE id = 'f-new'",
            [],
        )
        .unwrap();
    assert_eq!(current_spans(&g).len(), 2);
    assert_eq!(december(&g), [("2026-12-15".into(), "f-new".into())]);
}
