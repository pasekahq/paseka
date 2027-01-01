//! C7 `dated` (ADR-0190): the facts that fall on the days of a range, the owner's important days.
//! An event counts on the day its source gave ahead of it (`valid_from` at 00:00 UTC, after the
//! source was observed), once per entity and day; a birthday given as a date on each anniversary;
//! nothing superseded, expired, told on its own day or without a given date. All people and
//! events are fictional.

#![allow(missing_docs, clippy::unwrap_used)]

mod support;

use paseka_garden::api::{ApiError, Garden};
use paseka_garden::model::{EntityId, EntityKind, Fact, FactId};
use paseka_garden::store::MergeOrigin;
use paseka_garden::wire::c7;
use support::{
    accept, attributed, bulk_import, done, entity, fact, hint, lexical_garden, midnight, settle,
    verdict,
};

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

/// `text` about the event `e-fair`, which starts at `from`, told at `observed`.
#[allow(clippy::cast_precision_loss)]
fn about_fair(text: &str, from: i64, observed: i64) -> c7::ProposeRequest {
    c7::ProposeRequest {
        source_ref: format!("msg:{observed}"),
        kind: Some(c7::EntityKind::Event),
        source_kind: Some(c7::SourceKind::Raw),
        valid_from: Some(from as f64),
        observed_at: Some(observed as f64),
        ..support::cand("e-fair", text)
    }
}

/// A garden that heard on 1 December of a fair on `day`.
fn fair_on(day: &str) -> (Garden, String) {
    let mut g = lexical_garden(&[], &[]);
    event(&mut g, "e-fair", "Winter fair");
    let said = about_fair("The winter fair is on its day.", midnight(day), recorded());
    let old = accept(&mut g, &said, recorded());
    settle(&mut g.store_mut(), recorded());
    (g, old)
}

/// Writes `new` at `at`, for which the judge finds `relation` to its hint `old`; what came of it.
fn judged(
    g: &mut Garden,
    old: &str,
    new: &c7::ProposeRequest,
    relation: c7::ReconcileRelation,
    at: i64,
) -> c7::ReconcileOutcome {
    let id = accept(g, new, at);
    assert!(hint(g, &id, at + 1).iter().any(|h| h == old));
    let verdicts = vec![verdict(old, relation, "one event")];
    done(g, vec![(id, verdicts)], at + 2)
        .remove(0)
        .outcomes
        .remove(0)
}

/// Writes `new` at `at`, which the judge finds to supersede its hint `old`; the id of the change.
fn supersedes(g: &mut Garden, old: &str, new: &c7::ProposeRequest, at: i64) -> u64 {
    let outcome = judged(g, old, new, c7::ReconcileRelation::Supersedes, at);
    assert_eq!(outcome.applied, c7::ReconcileApplied::Superseded);
    outcome.change_id.unwrap()
}

/// The days from 1 December to 31 January on which `g` lists an event.
fn event_days(g: &Garden) -> Vec<String> {
    let items = dated(g, "2026-12-01", "2027-01-31").unwrap().items;
    items.into_iter().map(|i| i.day).collect()
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn a_moved_event_is_listed_on_its_new_day_alone_until_the_move_is_undone() {
    let at = recorded() + 86_400;
    for (day, both) in [
        ("2027-01-27", ["2027-01-20", "2027-01-27"]),
        ("2027-01-13", ["2027-01-13", "2027-01-20"]),
    ] {
        for end in [None, Some((midnight(day) + 86_400) as f64)] {
            let (mut g, old) = fair_on("2027-01-20");
            let moved = c7::ProposeRequest {
                valid_to: end,
                ..about_fair("The winter fair was moved.", midnight(day), at)
            };
            let change = supersedes(&mut g, &old, &moved, at);
            assert_eq!(event_days(&g), [day], "until {end:?}");
            let undo = c7::ReconcileUndoRequest { change_id: change };
            g.garden_reconcile_undo(&undo, at + 60).unwrap();
            assert_eq!(event_days(&g), both, "until {end:?}");
        }
    }
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn an_event_with_an_end_moved_to_a_later_day_leaves_its_old_day_until_the_move_is_undone() {
    let at = recorded() + 86_400;
    let fair = EntityId("e-fair".into());
    // The fair is over before the new day, at its start and after it.
    for end in ["2027-01-21", "2027-01-27", "2027-01-29"] {
        let mut g = lexical_garden(&[], &[]);
        event(&mut g, "e-fair", "Winter fair");
        let said = c7::ProposeRequest {
            valid_to: Some(midnight(end) as f64),
            ..about_fair("The winter fair is on.", midnight("2027-01-20"), recorded())
        };
        let old = accept(&mut g, &said, recorded());
        settle(&mut g.store_mut(), recorded());
        let day = midnight("2027-01-27");
        let moved = about_fair("The winter fair was moved.", day, at);
        let change = supersedes(&mut g, &old, &moved, at);
        assert_eq!(event_days(&g), ["2027-01-27"], "until {end}");
        // What stays of the old fact is no longer than it was.
        let last = midnight(end).min(day);
        for (when, held) in [(last - 1, 1), (last, usize::from(last == day))] {
            let facts = g.store().facts_of(&fair, when, at + 2).unwrap();
            assert_eq!(facts.len(), held, "until {end}, at {when}");
        }
        let undo = c7::ReconcileUndoRequest { change_id: change };
        g.garden_reconcile_undo(&undo, at + 60).unwrap();
        assert_eq!(event_days(&g), ["2027-01-20", "2027-01-27"], "until {end}");
    }
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn a_cancelled_event_leaves_the_calendar_until_the_cancellation_is_undone() {
    let at = recorded() + 86_400;
    // The cancellation ends never, before the day and after it.
    for end in [None, Some("2027-01-01"), Some("2027-02-01")] {
        let (mut g, old) = fair_on("2027-01-20");
        let cancelled = c7::ProposeRequest {
            valid_to: end.map(|day| midnight(day) as f64),
            ..about_fair("The winter fair is cancelled.", at, at)
        };
        let change = supersedes(&mut g, &old, &cancelled, at);
        assert!(event_days(&g).is_empty(), "until {end:?}");
        let fair = EntityId("e-fair".into());
        assert_eq!(g.store().current_count(&fair).unwrap(), 1, "until {end:?}");
        let undo = c7::ReconcileUndoRequest { change_id: change };
        g.garden_reconcile_undo(&undo, at + 60).unwrap();
        assert_eq!(event_days(&g), ["2027-01-20"], "until {end:?}");
    }
}

/// A source the judge may not follow alone: the owner takes its word on the contradiction.
#[test]
#[allow(clippy::cast_precision_loss)]
fn an_event_whose_cancellation_the_owner_accepted_leaves_the_calendar() {
    let at = recorded() + 86_400;
    // The cancellation ends never, before the day and after it.
    for end in [None, Some("2027-01-01"), Some("2027-01-25")] {
        let (mut g, old) = fair_on("2027-01-20");
        let cancelled = c7::ProposeRequest {
            source_kind: Some(c7::SourceKind::Internet),
            valid_to: end.map(|day| midnight(day) as f64),
            ..about_fair("The winter fair is cancelled.", at, at)
        };
        let id = accept(&mut g, &cancelled, at);
        assert_eq!(hint(&mut g, &id, at + 1), std::slice::from_ref(&old));
        let judged = vec![verdict(&old, c7::ReconcileRelation::Supersedes, "off")];
        let outcome = done(&mut g, vec![(id, judged)], at + 2)
            .remove(0)
            .outcomes
            .remove(0);
        assert_eq!(outcome.applied, c7::ReconcileApplied::Contradiction);
        assert_eq!(event_days(&g), ["2027-01-20"], "until {end:?}");
        let open = c7::DigestRequest { limit: None };
        let item = g.garden_digest(&open).unwrap().items.remove(0);
        let take: c7::ResolveRequest = serde_json::from_value(serde_json::json!({
            "proposal_id": item.proposal_id, "action": "accept",
        }))
        .unwrap();
        g.garden_resolve(&take, at + 60).unwrap();
        assert!(event_days(&g).is_empty(), "until {end:?}");
    }
}

/// The judge takes two facts of one event for the same statement, although they name different days:
/// one of the days would be lost with the new fact.
#[test]
#[allow(clippy::cast_precision_loss)]
fn a_duplicate_verdict_on_another_day_leaves_both_days() {
    let at = recorded() + 86_400;
    let said = "The winter fair is in the Old Town.";
    for (day, end, new, told) in [
        // Told from an earlier day, moved to a later one, and the next date of one that happens again,
        // before the date before it and after it.
        ("2027-01-27", None, "2027-01-20", at),
        ("2027-01-20", Some("2027-01-21"), "2027-01-27", at),
        ("2026-12-16", None, "2027-01-20", at),
        ("2026-12-16", None, "2027-01-20", midnight("2026-12-18")),
    ] {
        let mut g = lexical_garden(&[], &[]);
        event(&mut g, "e-fair", "Winter fair");
        let first = c7::ProposeRequest {
            valid_to: end.map(|end| midnight(end) as f64),
            ..about_fair("The winter fair is on.", midnight(day), recorded())
        };
        let old = accept(&mut g, &first, recorded());
        settle(&mut g.store_mut(), recorded());
        let other = about_fair(said, midnight(new), told);
        let outcome = judged(&mut g, &old, &other, c7::ReconcileRelation::Duplicate, told);
        let mut both = [day, new];
        both.sort_unstable();
        assert_eq!(event_days(&g), both, "told at {told}");
        assert_eq!(
            (outcome.applied, outcome.change_id),
            (c7::ReconcileApplied::NotApplied, None),
            "{both:?}, told at {told}"
        );
    }
}

/// A fact that names no day begins when it was told, or on the date it was told: neither is another
/// day of the event.
#[test]
#[allow(clippy::cast_precision_loss)]
fn a_duplicate_verdict_on_the_same_day_on_none_or_on_days_gone_merges() {
    let at = midnight("2026-12-18") + 36_000;
    let day = Some("2027-01-20");
    for (old, new, days) in [
        (day, day, vec!["2027-01-20"]),
        (day, None, vec!["2027-01-20"]),
        (day, Some("2026-12-18"), vec!["2027-01-20"]),
        (None, day, vec![]),
        (Some("2026-12-12"), Some("2026-12-13"), vec!["2026-12-12"]),
    ] {
        let mut g = lexical_garden(&[], &[]);
        event(&mut g, "e-fair", "Winter fair");
        let said = |text: &str, day: Option<&str>, told: i64| c7::ProposeRequest {
            valid_from: day.map(|day| midnight(day) as f64),
            ..about_fair(text, told, told)
        };
        let first = said("The winter fair is on.", old, recorded());
        let id = accept(&mut g, &first, recorded());
        settle(&mut g.store_mut(), recorded());
        let again = said("The winter fair is in the Old Town.", new, at);
        let outcome = judged(&mut g, &id, &again, c7::ReconcileRelation::Duplicate, at);
        assert_eq!(
            outcome.applied,
            c7::ReconcileApplied::Merged,
            "{old:?}, {new:?}"
        );
        assert_eq!(event_days(&g), days, "{old:?}, {new:?}");
    }
}

#[test]
fn an_event_keeps_its_day_when_a_later_fact_tells_what_happened() {
    let (mut g, old) = fair_on("2026-12-12");
    let at = midnight("2026-12-13") + 36_000;
    let after = about_fair(
        "The winter fair is over, it was crowded on its day.",
        at,
        at,
    );
    supersedes(&mut g, &old, &after, at);
    assert_eq!(event_days(&g), ["2026-12-12"]);
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn an_event_that_happens_again_keeps_the_day_that_was_over() {
    let day = midnight("2026-12-16");
    for (told, days) in [
        (day + 86_400, vec!["2026-12-16", "2027-01-20"]),
        (day + 86_399, vec!["2027-01-20"]),
    ] {
        let again = midnight("2027-01-20");
        let (mut g, old) = fair_on("2026-12-16");
        let next = about_fair("The next winter fair is in January.", again, told);
        supersedes(&mut g, &old, &next, told);
        assert_eq!(event_days(&g), days, "judged, told at {told}");

        for end in [Some((again + 86_400) as f64), None] {
            let (mut g, _) = fair_on("2026-12-16");
            let same = c7::ProposeRequest {
                valid_to: end,
                ..about_fair("The winter fair is on its day.", again, told)
            };
            accept(&mut g, &same, told);
            settle(&mut g.store_mut(), told);
            assert_eq!(
                event_days(&g),
                days,
                "in the same words, told at {told}, {end:?}"
            );
        }
    }
}

/// ADR-0181 section 6: neither fact is retracted in favour of the other.
#[test]
fn a_new_day_in_the_words_of_a_fact_of_other_visibility_is_linked_and_both_days_stay() {
    let told = recorded() + 86_400;
    for (first, second) in [(Some(true), None), (None, Some(true))] {
        for source in [c7::SourceKind::Raw, c7::SourceKind::Internet] {
            let mut g = lexical_garden(&[], &[]);
            event(&mut g, "e-fair", "Winter fair");
            let said = |day: &str, at: i64, private: Option<bool>| c7::ProposeRequest {
                private,
                ..about_fair("The winter fair is on its day.", midnight(day), at)
            };
            let old = accept(&mut g, &said("2026-12-16", recorded(), first), recorded());
            settle(&mut g.store_mut(), recorded());
            let next = c7::ProposeRequest {
                source_kind: Some(source),
                ..said("2027-01-20", told, second)
            };
            let new = accept(&mut g, &next, told);
            settle(&mut g.store_mut(), told);
            let why = format!("private: {first:?}, then {second:?} from {source:?}");
            assert_eq!(event_days(&g), ["2026-12-16", "2027-01-20"], "{why}");
            let links = g.store().links(&FactId(old)).unwrap();
            let linked: Vec<_> = links.into_iter().map(|l| l.other.0).collect();
            assert_eq!(linked, [new], "{why}");
        }
    }
}

/// The part of an open-ended statement after one with an end begins on a day of its own.
#[test]
#[allow(clippy::cast_precision_loss)]
fn the_day_on_which_a_kept_part_begins_is_told_again_as_a_repetition() {
    let (mut g, _) = fair_on("2026-12-16");
    let words = "The winter fair is on its day.";
    let (first, second) = (midnight("2026-12-16"), midnight("2027-01-20"));
    let at = recorded() + 86_400;
    let until = c7::ProposeRequest {
        valid_to: Some(second as f64),
        ..about_fair(words, first, at)
    };
    accept(&mut g, &until, at);
    settle(&mut g.store_mut(), at);
    for (n, source) in [(2, c7::SourceKind::Raw), (3, c7::SourceKind::Internet)] {
        let at = recorded() + n * 86_400;
        let again = c7::ProposeRequest {
            source_kind: Some(source),
            ..about_fair(words, second, at)
        };
        let outcomes = bulk_import(&mut g, &[again], at);
        assert_eq!(
            outcomes[0].status,
            c7::ProposalStatus::Duplicate,
            "{source:?}: {outcomes:?}"
        );
    }
}

#[test]
fn an_event_moved_back_to_its_first_day_is_listed_on_it() {
    let at = recorded() + 86_400;
    let first = midnight("2027-01-20");
    let (mut g, old) = fair_on("2027-01-20");
    let later = about_fair(
        "The winter fair was moved to a later day.",
        midnight("2027-01-27"),
        at,
    );
    supersedes(&mut g, &old, &later, at);
    assert_eq!(event_days(&g), ["2027-01-27"]);

    let back = at + 86_400;
    let id = accept(
        &mut g,
        &about_fair("The winter fair is on the 20th after all.", first, back),
        back,
    );
    let part = hint(&mut g, &id, back + 1).remove(0);
    let same = vec![verdict(&part, c7::ReconcileRelation::Duplicate, "same day")];
    let applied = done(&mut g, vec![(id, same)], back + 2)
        .remove(0)
        .outcomes
        .remove(0)
        .applied;
    assert_eq!(applied, c7::ReconcileApplied::Merged);
    assert_eq!(event_days(&g), ["2027-01-20", "2027-01-27"]);

    let again = back + 86_400;
    let moved = about_fair(
        "The winter fair was moved once more.",
        midnight("2027-01-25"),
        again,
    );
    supersedes(&mut g, &part, &moved, again);
    assert_eq!(event_days(&g), ["2027-01-25", "2027-01-27"]);
}

#[test]
fn an_event_of_several_days_that_a_merge_moved_keeps_its_day() {
    let r = recorded();
    let mut g = lexical_garden(&[], &[]);
    let trip = event(&mut g, "e-trip", "Trip to the coast");
    let same = event(&mut g, "e-coast", "Days at the coast");
    let mut days = fact(
        "f-trip",
        &trip,
        "The trip to the coast is from 5 to 9 January.",
        midnight("2027-01-05"),
        r,
    );
    days.valid_to = Some(midnight("2027-01-10"));
    g.store_mut().insert_fact(&days).unwrap();
    assert_eq!(event_days(&g), ["2027-01-05"]);
    let origin = MergeOrigin::new("night");
    g.store_mut()
        .merge_entities(&EntityId(trip), &EntityId(same), &origin, r + 60)
        .unwrap();
    assert_eq!(event_days(&g), ["2027-01-05"]);
}
