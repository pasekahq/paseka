//! Phones, emails and Telegram accounts in the pairs C7 `merge_take` offers (ADR-0178 section 11):
//! which values two people have in common, the order and the signals of such a pair, and which
//! namesakes their accounts keep from the judge. All people, ids, phones and addresses are
//! fictional.

#![allow(missing_docs, clippy::unwrap_used)]

mod support;

use paseka_garden::api::Garden;
use paseka_garden::model::{EntityKind, Fact};
use paseka_garden::store::Sameness;
use paseka_garden::wire::c7::{self, MergeSignal};
use support::{
    T0, about, accept, account, attributed, cand_of, entity, fact, identifier, lexical_garden,
    merge, merge_take, merge_verdict, telling,
};

const DAY: i64 = 86_400;
const NOW: i64 = T0 + 100 * DAY;

/// A pair as `merge_take` offers it: both ids and the signals.
type Offer = (String, String, Vec<MergeSignal>);

/// The pairs offered at `at`.
fn offered(g: &Garden, at: i64) -> Vec<Offer> {
    let items = merge_take(g, at).into_iter();
    items.map(|i| (i.a.entity, i.b.entity, i.signals)).collect()
}

/// The offer of `one` and `other` in the order of their ids.
fn offer(one: &str, other: &str, signals: &[MergeSignal]) -> Offer {
    let (a, b) = (one.min(other), one.max(other));
    (a.to_owned(), b.to_owned(), signals.to_vec())
}

/// The fact `text` of `e` that sets `attribute`, said at [`T0`].
fn told(e: &str, attribute: &str, text: &str) -> Fact {
    attributed(
        attribute,
        fact(&format!("{e}-{attribute}"), e, text, T0, T0),
    )
}

#[test]
fn people_of_unlike_names_with_one_phone_or_email_are_a_pair() {
    let mut g = lexical_garden(
        &[
            ("p-ash", "Ash Ferry"),
            ("p-cook", "Harbour Cook"),
            ("p-olga", "Olga Dune"),
            ("p-rowan", "Rowan Quill"),
        ],
        &[
            told("p-cook", "work_email", "Write to <ash.ferry@EXAMPLE.org>."),
            told("p-olga", "phone", "Answers at +1 (555) 010-0200."),
            told(
                "p-rowan",
                "home_phone",
                "Home is +1 555 010 0200. 2019 was the first year there.",
            ),
        ],
    );
    let email = identifier(c7::IdentifierType::Email, "Ash.Ferry@Example.org");
    accept(&mut g, &telling("Ash Ferry", "Rows.", 1, &[email]), NOW);
    let shared = [MergeSignal::SharedIdentifier];
    assert_eq!(
        offered(&g, NOW),
        [
            offer("p-ash", "p-cook", &shared),
            offer("p-olga", "p-rowan", &shared),
        ]
    );
}

#[test]
fn a_number_without_its_country_code_or_of_another_attribute_makes_no_pair() {
    for held in [
        told("p-olga", "phone", "Answers at 1 555 010 0200."),
        told("p-olga", "address", "Behind the mill, +1 555 010 0200."),
    ] {
        let other = told("p-rowan", "phone", "Answers at +1 555 010 0200.");
        let people = [("p-olga", "Olga Dune"), ("p-rowan", "Rowan Quill")];
        let g = lexical_garden(&people, &[held.clone(), other]);
        assert_eq!(offered(&g, NOW), [] as [Offer; 0], "{held:?}");
    }
}

#[test]
fn a_phone_makes_a_pair_only_while_it_is_current() {
    let mut g = lexical_garden(
        &[("p-olga", "Olga Dune"), ("p-rowan", "Rowan Quill")],
        &[told("p-rowan", "phone", "Answers at +1 555 010 0200.")],
    );
    let phone = |text: &str, n: usize| c7::ProposeRequest {
        attribute: Some("phone".into()),
        ..cand_of("Olga Dune", c7::EntityKind::Person, text, n)
    };
    accept(&mut g, &phone("Olga answers at +1 555 010 0200.", 1), NOW);
    let shared = [MergeSignal::SharedIdentifier];
    assert_eq!(offered(&g, NOW), [offer("p-olga", "p-rowan", &shared)]);

    let later = NOW + DAY;
    accept(&mut g, &phone("Olga answers at +1 555 010 0300.", 2), later);
    assert_eq!(offered(&g, later), [] as [Offer; 0]);
}

#[test]
fn a_shared_email_stands_beside_the_name_and_before_a_name_pair_with_more_facts() {
    let mut facts: Vec<Fact> = (0..4)
        .map(|i| fact(&format!("f-{i}"), "p-tarn", &format!("Note {i}."), T0, T0))
        .collect();
    facts.push(told("p-lin", "email", "Reads lin@example.org."));
    facts.push(told("p-lin-2", "email", "Reads lin@example.org at noon."));
    let g = lexical_garden(
        &[
            ("p-lin", "Lin Moss"),
            ("p-lin-2", "Lin"),
            ("p-tarn", "Tarn"),
            ("p-tarn-2", "Tarn Holm"),
        ],
        &facts,
    );
    let both = [MergeSignal::SharedIdentifier, MergeSignal::SameName];
    assert_eq!(
        offered(&g, NOW),
        [
            offer("p-lin", "p-lin-2", &both),
            offer("p-tarn", "p-tarn-2", &both[1..]),
        ]
    );
}

#[test]
fn namesakes_with_an_account_each_are_offered_only_with_a_phone_in_common() {
    for (refused, signals) in [
        (
            false,
            vec![MergeSignal::SharedIdentifier, MergeSignal::SameName],
        ),
        (true, vec![MergeSignal::JudgedSame]),
    ] {
        let mut g = lexical_garden(&[], &[]);
        let first = telling("Nora Vale", "Rows.", 1, &[account("1000000001")]);
        let second = telling("Nora Vale", "Sews.", 2, &[account("1000000002")]);
        let (one, two) = (about(&mut g, &first, T0), about(&mut g, &second, T0));
        assert_ne!(one, two);
        if refused {
            let verdict = merge_verdict(&one, &two, Sameness::Same);
            g.store_mut().record_merge_verdict(&verdict).unwrap();
        }
        assert_eq!(offered(&g, NOW), [] as [Offer; 0]);
        assert_eq!(g.store().refused_pairs(NOW).unwrap().len(), 0);

        let phones = [&one, &two].map(|e| told(e, "phone", "Answers at +1 555 010 0200."));
        g.store_mut().insert_facts(&phones).unwrap();
        assert_eq!(offered(&g, NOW), [offer(&one, &two, &signals)]);
        let counted = g.store().refused_pairs(NOW).unwrap().len();
        assert_eq!(counted, usize::from(refused));
    }
}

#[test]
fn a_namesake_without_an_account_is_offered_until_a_merge_brings_one() {
    let mut g = lexical_garden(&[], &[]);
    let first = telling("Nora Vale", "Rows.", 1, &[account("1000000001")]);
    let one = about(&mut g, &first, T0);
    g.store_mut()
        .upsert_entity_unresolved(&entity("p-nora", EntityKind::Person, "Nora Vale", &[]))
        .unwrap();
    let named = [MergeSignal::SameName];
    assert_eq!(offered(&g, NOW), [offer(&one, "p-nora", &named)]);

    let skiff = telling("Skiff", "Sews.", 2, &[account("1000000002")]);
    let skiff = about(&mut g, &skiff, T0);
    merge(&mut g, &skiff, "p-nora", T0 + DAY);
    assert_eq!(offered(&g, NOW), [] as [Offer; 0]);
}

/// Whether a fact that tells the phone of one person as `text` makes a pair with another person
/// whose phone is `number`.
fn reads(text: &str, number: &str) -> bool {
    let people = [("p-olga", "Olga Dune"), ("p-rowan", "Rowan Quill")];
    let facts = [
        told("p-olga", "phone", text),
        told("p-rowan", "phone", &format!("Answers at {number}.")),
    ];
    !offered(&lexical_garden(&people, &facts), NOW).is_empty()
}

#[test]
fn a_whole_number_is_read_through_any_dash_and_up_to_the_end_of_its_statement() {
    for text in [
        "Answers at +1 555 010\u{2013}0200.",
        "Answers at +1\u{2011}555\u{2011}010\u{2011}0200.",
        "Answers at +1 (555) 010\u{2212}0200",
        "Answers at +1 555 010 0200. 2019 was the first year there.",
        "Answers at +1 555 010 0200 (2019).",
        "Answers at +1 555 010 0200, 2 rings.",
        "Is it +1 555 010 0200? 2019 was the first year there.",
        "Answers at +1 555 010 0200 \u{2013} call after noon.",
        "Answers at +1 555 010 0200 Xavier told.",
        "Answers at +1 555 010 0200 +1 555 010 0300.",
    ] {
        assert!(reads(text, "+15550100200"), "{text}");
    }
}

#[test]
fn a_number_that_goes_on_in_a_mask_or_past_an_unknown_sign_is_not_read_cut() {
    for (text, cut) in [
        ("Answers at +1 555 010 02xx.", "+155501002"),
        ("Answers at +1 555 010 \u{445}\u{445} 00.", "+1555010"),
        ("Answers at +1 555 010-**-**.", "+1555010"),
        ("Answers at +1 555 010/0200.", "+1555010"),
        ("Answers at +1 555 010 / 0200.", "+1555010"),
        ("Answers at +1 555 010'02'00.", "+1555010"),
        ("Answers at +1 555 010 \u{2013} 0200.", "+1555010"),
        ("Answers at +1 555 010 - xx.", "+1555010"),
    ] {
        assert!(!reads(text, cut), "{text}");
    }
}
