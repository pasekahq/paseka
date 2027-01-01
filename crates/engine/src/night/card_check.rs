//! The card of stage h (ADR-0202), rendered as JSON lines under the system prompt
//! `card_check.txt`, the findings of the model's answer, their check against the sources under
//! `card_verify.txt`, the places where the person lives now under `card_homes.txt`, and what of all
//! that `card_done` takes. What a finding changes is the garden's decision.

use std::collections::HashSet;

use serde_json::{Map, Value};

use crate::night::extract::{MAX_FACT_CHARS, Malformed, only};
use crate::night::judge::{MAX_NOTE_CHARS, answer_object, cut, date, object_of, text};
use crate::night::person_summary::{MAX_ALIASES, MAX_NAME_CHARS};
use crate::night::spend::{WEIGHT_PER_TOKEN, weight};
use crate::wire::c7::{CardFact, CardFinding, CardRelation, PersonCard, SourceKind};

/// The system prompt of the check.
pub const CARD_SYSTEM: &str = include_str!("card_check.txt");
/// The system prompt of the check of its findings against the sources.
pub const VERIFY_SYSTEM: &str = include_str!("card_verify.txt");
/// The system prompt of the comparison of the places where a person lives now.
pub const HOMES_SYSTEM: &str = include_str!("card_homes.txt");
/// The version of the three prompts, kept with every change and question.
pub const CARD_PROMPT_VERSION: &str = "card-v3";
/// Findings of one call against the sources at most.
pub const VERIFY_BATCH: usize = 8;

/// A card as a call shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown<'a> {
    /// The facts shown; the prompt names the one at `i` `n<i>`.
    pub facts: Vec<&'a CardFact>,
    /// The prompt.
    pub prompt: String,
}

impl<'a> Shown<'a> {
    /// `card` on the date `today` within `budget` estimated tokens. The facts no check has read
    /// come first, those with an attribute before the others, then as much of the read core as
    /// fits. `None` when no new fact fits.
    #[must_use]
    pub fn new(today: &str, card: &'a PersonCard, budget: u64) -> Option<Self> {
        let mut prompt = object_of(&[("today", text(today))]);
        prompt.push('\n');
        prompt.push_str(&person_line(card));
        let mut used = weight(&prompt);
        // A third stays for the read core, which the new facts are compared with.
        let whole = budget.saturating_mul(WEIGHT_PER_TOKEN);
        let (new, core): (Vec<_>, Vec<_>) = card.facts.iter().partition(|f| !f.checked);
        let core_weight: u64 = core.iter().map(|f| weight(&fact_line(0, f))).sum();
        let for_new = whole.saturating_sub(core_weight.min(whole / 3));
        let mut facts: Vec<&CardFact> = Vec::new();
        for (list, limit) in [(new, for_new), (core, whole)] {
            for fact in list {
                let line = fact_line(facts.len(), fact);
                if used + weight(&line) <= limit {
                    used += weight(&line);
                    prompt.push_str(&line);
                    facts.push(fact);
                }
            }
        }
        facts
            .iter()
            .any(|f| !f.checked)
            .then_some(Self { facts, prompt })
    }

    /// The ids of the shown facts no check had read.
    #[must_use]
    pub fn read(&self) -> Vec<String> {
        self.facts
            .iter()
            .filter(|f| !f.checked)
            .map(|f| id(f).to_owned())
            .collect()
    }

    fn at(&self, name: &Value) -> Option<&'a CardFact> {
        let place = name.as_str()?.strip_prefix('n')?.parse::<usize>().ok()?;
        self.facts.get(place).copied()
    }
}

/// The garden's id of `fact`.
fn id(fact: &CardFact) -> &str {
    fact.fact.fact_id.as_deref().unwrap_or_default()
}

/// The line of the person of `card`, its keys sorted.
fn person_line(card: &PersonCard) -> String {
    let aliases: Vec<String> = card
        .aliases
        .iter()
        .take(MAX_ALIASES)
        .map(|alias| cut(alias, MAX_NAME_CHARS))
        .collect();
    let mut pairs = vec![
        ("aliases", Value::from(aliases).to_string()),
        ("name", text(&cut(&card.name, MAX_NAME_CHARS))),
    ];
    if card.owner {
        pairs.push(("owner", "true".to_owned()));
    }
    let mut line = object_of(&[("person", object_of(&pairs))]);
    line.push('\n');
    line
}

/// The day `fact` holds from, unless that is after the day it was said: the interval a successor
/// left of a fact would only mislead a reader, and a future start stands in the text.
fn from(fact: &CardFact) -> Option<String> {
    (fact.fact.valid_from <= fact.said_at).then(|| text(&date(fact.fact.valid_from)))
}

/// Whether the owner stated `fact` themselves.
fn by_owner(fact: &CardFact) -> bool {
    fact.fact.source_kind == Some(SourceKind::Owner)
}

/// The line of `fact` under the name `n<at>`, its keys sorted.
#[cold]
fn fact_line(at: usize, fact: &CardFact) -> String {
    let mut pairs = Vec::with_capacity(8);
    if let Some(attribute) = &fact.attribute {
        pairs.push(("attribute", text(attribute)));
    }
    if by_owner(fact) {
        pairs.push(("by_owner", "true".to_owned()));
    }
    if fact.fact.disputed == Some(true) {
        pairs.push(("disputed", "true".to_owned()));
    }
    if let Some(from) = from(fact) {
        pairs.push(("from", from));
    }
    pairs.push(("id", text(&format!("n{at}"))));
    if !fact.checked {
        pairs.push(("new", "true".to_owned()));
    }
    pairs.push(("said", text(&date(fact.said_at))));
    pairs.push(("text", text(&cut(&fact.fact.fact, MAX_FACT_CHARS))));
    if let Some(until) = fact.fact.valid_to {
        pairs.push(("until", text(&date(until))));
    }
    let mut line = object_of(&[("fact", object_of(&pairs))]);
    line.push('\n');
    line
}

/// A finding with the facts it names.
#[derive(Debug, Clone, PartialEq)]
pub struct Found<'a> {
    /// The fact the finding is about.
    pub fact: &'a CardFact,
    /// The other one; `None` only for `other_person`.
    pub other: Option<&'a CardFact>,
    /// What was found.
    pub relation: CardRelation,
    /// Why.
    pub note: String,
}

impl Found<'_> {
    /// The finding as `card_done` takes it.
    #[must_use]
    pub fn wire(&self) -> CardFinding {
        CardFinding {
            fact: id(self.fact).to_owned(),
            other: self.other.map(|f| id(f).to_owned()),
            relation: self.relation,
            note: self.note.clone(),
        }
    }
}

/// The findings of an answer about `shown`. The answer is one JSON object `{"findings": [...]}`,
/// alone, in a code fence or within prose. An item with an unknown key, relation or fact, without
/// a note, of one fact twice, of a pair named before or without a new fact is left out.
///
/// # Errors
///
/// [`Malformed`] when the answer holds no such object.
pub fn parse<'a>(answer: &str, shown: &Shown<'a>) -> Result<Vec<Found<'a>>, Malformed> {
    let root = answer_object(answer)?;
    only(&root, &["findings"], "answer has keys other than findings")?;
    let Some(Value::Array(items)) = root.get("findings") else {
        return Err("answer lacks the findings list");
    };
    let mut named = HashSet::new();
    let found = items.iter().filter_map(|value| {
        let found = finding(value.as_object()?, shown)?;
        let (a, b) = (id(found.fact), found.other.map_or("", id));
        let new = !found.fact.checked || found.other.is_some_and(|f| !f.checked);
        let pair = (a.min(b).to_owned(), a.max(b).to_owned());
        (a != b && new && named.insert(pair)).then_some(found)
    });
    Ok(found.collect())
}

/// One item of an answer about `shown`; `None` when it is not one.
fn finding<'a>(item: &Map<String, Value>, shown: &Shown<'a>) -> Option<Found<'a>> {
    only(item, &["fact", "other", "relation", "note"], "").ok()?;
    let relation = match item.get("relation")?.as_str()? {
        "duplicate" => CardRelation::Duplicate,
        "supersedes" => CardRelation::Supersedes,
        "contradiction" => CardRelation::Contradiction,
        "other_person" => CardRelation::OtherPerson,
        _ => return None,
    };
    let other = match item.get("other") {
        Some(_) | None if relation == CardRelation::OtherPerson => None,
        other => Some(shown.at(other?)?),
    };
    let fact = shown.at(item.get("fact")?)?;
    // The value of an attribute is what a card shows: it never yields to a fact without one.
    if relation == CardRelation::Duplicate
        && fact.attribute.is_some()
        && other.is_none_or(|o| o.attribute.is_none())
    {
        return None;
    }
    Some(Found {
        fact,
        other,
        relation,
        note: note(item.get("note"))?,
    })
}

/// A note that says something, cut at [`MAX_NOTE_CHARS`].
fn note(value: Option<&Value>) -> Option<String> {
    let note = value?.as_str()?.trim();
    (!note.is_empty()).then(|| cut(note, MAX_NOTE_CHARS))
}

/// The facts `homes` of `card` names, in that order.
#[must_use]
pub fn homes(card: &PersonCard) -> Vec<&CardFact> {
    let named = card.homes.iter().flatten();
    named
        .filter_map(|home| card.facts.iter().find(|f| id(f) == home))
        .collect()
}

/// The prompt that compares the places `homes` of `card` on the date `today`, each with the lines of
/// its source.
#[must_use]
#[cold]
pub fn render_homes(today: &str, card: &PersonCard, homes: &[(&CardFact, Vec<String>)]) -> String {
    let mut out = object_of(&[("today", text(today))]);
    out.push('\n');
    out.push_str(&person_line(card));
    for (at, (fact, source)) in homes.iter().enumerate() {
        let mut pairs = vec![(
            "attribute",
            text(fact.attribute.as_deref().unwrap_or_default()),
        )];
        if by_owner(fact) {
            pairs.push(("by_owner", "true".to_owned()));
        }
        if let Some(from) = from(fact) {
            pairs.push(("from", from));
        }
        pairs.extend([
            ("id", text(&format!("h{at}"))),
            ("said", text(&date(fact.said_at))),
            ("source", Value::from(source.clone()).to_string()),
            ("text", text(&cut(&fact.fact.fact, MAX_FACT_CHARS))),
        ]);
        out.push_str(&object_of(&[("home", object_of(&pairs))]));
        out.push('\n');
    }
    out
}

/// What an answer says of one place where a person lives, the other one by its position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Home {
    /// The person lives there, as far as is known.
    Now,
    /// The other one replaced it.
    Over(usize),
    /// It says what the other one says.
    Same(usize),
    /// Nothing tells which of the two holds, or the answer does not say.
    Open(Option<usize>),
}

impl Home {
    /// The place that stands for this one.
    fn by(self) -> Option<usize> {
        match self {
            Self::Over(other) | Self::Same(other) => Some(other),
            Self::Now | Self::Open(_) => None,
        }
    }
}

/// The findings an answer about the places `homes` comes to, in the order the garden applies them:
/// no two places stay side by side unless the answer calls both `now` under two attributes. A place
/// it leaves out, or names twice, wrongly or in a circle, is a contradiction for the owner, and so
/// are two of one attribute that are both `now`.
///
/// # Errors
///
/// [`Malformed`] when the answer holds no `{"homes": [...]}`.
#[cold]
pub fn parse_homes<'a>(answer: &str, homes: &[&'a CardFact]) -> Result<Vec<Found<'a>>, Malformed> {
    let root = answer_object(answer)?;
    only(&root, &["homes"], "answer has keys other than homes")?;
    let Some(Value::Array(items)) = root.get("homes") else {
        return Err("answer lacks the homes list");
    };
    let mut told: Vec<(Home, Option<String>)> = (0..homes.len())
        .map(|at| told_of(items, at, homes.len()))
        .collect();
    let answered: Vec<Home> = told.iter().map(|t| t.0).collect();
    for (at, told) in told.iter_mut().enumerate() {
        told.0 = fate(at, &answered, homes);
    }
    let states: Vec<Home> = told.iter().map(|t| t.0).collect();
    // The steps from a place to the one that stands for it, none in a circle.
    let steps = |from: usize| {
        let mut at = from;
        for steps in 0..=states.len() {
            match states[at].by() {
                Some(next) => at = next,
                None => return Some((steps, at)),
            }
        }
        None
    };
    let mut ends: Vec<(usize, usize)> = Vec::new();
    for (at, told) in told.iter_mut().enumerate() {
        ends.push(steps(at).unwrap_or_else(|| {
            told.0 = Home::Open(None);
            (0, at)
        }));
    }
    let finding = |fact: usize, other: usize, relation, note: &Option<String>| Found {
        fact: homes[fact],
        other: Some(homes[other]),
        relation,
        note: note
            .clone()
            .unwrap_or_else(|| "two open places of residence".to_owned()),
    };
    // A place another one leans on is closed after it, so that every finding meets current facts.
    let mut closed: Vec<usize> = (0..told.len()).filter(|&at| ends[at].0 > 0).collect();
    closed.sort_by_key(|&at| std::cmp::Reverse(ends[at].0));
    let mut found: Vec<Found<'a>> = Vec::new();
    for at in closed {
        match &told[at] {
            (Home::Over(by), note) => {
                found.push(finding(*by, at, CardRelation::Supersedes, note));
            }
            (Home::Same(by), note) => {
                found.push(finding(at, *by, CardRelation::Duplicate, note));
            }
            _ => {}
        }
    }
    let standing: Vec<usize> = (0..told.len()).filter(|&at| ends[at].0 == 0).collect();
    let mut paired = HashSet::new();
    for &at in &standing {
        let (state, note) = &told[at];
        let attribute = &homes[at].attribute;
        let mut others = standing.iter().copied().filter(|&other| other != at);
        let against = match state {
            Home::Open(other) => other
                .map(|other| ends[other].1)
                .filter(|&other| other != at)
                .or_else(|| {
                    let now = |&other: &usize| told[other].0 == Home::Now;
                    others.clone().find(now).or_else(|| others.next())
                }),
            _ => others.find(|&other| {
                other < at && told[other].0 == Home::Now && homes[other].attribute == *attribute
            }),
        };
        if let Some(other) = against
            && paired.insert((at.min(other), at.max(other)))
        {
            found.push(finding(at, other, CardRelation::Contradiction, note));
        }
    }
    Ok(found)
}

/// The state of the place `at` by the `answered` ones of `homes`. A repeat under another attribute
/// is no repeat, since the card shows a value for each: it shares the state of the place it repeats.
fn fate(at: usize, answered: &[Home], homes: &[&CardFact]) -> Home {
    let mut state = answered[at];
    for _ in answered {
        match state {
            Home::Same(other) if homes[other].attribute != homes[at].attribute => {
                state = answered[other];
            }
            Home::Over(other) | Home::Same(other) if other == at => break,
            _ => return state,
        }
    }
    Home::Open(None)
}

/// What the items of an answer say of the place `at` of `count`, with the note.
fn told_of(items: &[Value], at: usize, count: usize) -> (Home, Option<String>) {
    let name = format!("h{at}");
    let mut named = items
        .iter()
        .filter_map(Value::as_object)
        .filter(|item| item.get("id").and_then(Value::as_str) == Some(name.as_str()));
    let (Some(item), None) = (named.next(), named.next()) else {
        return (Home::Open(None), None);
    };
    let other = item
        .get("other")
        .and_then(Value::as_str)
        .and_then(|other| other.strip_prefix('h')?.parse::<usize>().ok())
        .filter(|&other| other < count && other != at);
    let state = match (item.get("state").and_then(Value::as_str), other) {
        (Some("now"), _) => Home::Now,
        (Some("over"), Some(other)) => Home::Over(other),
        (Some("same"), Some(other)) => Home::Same(other),
        (_, other) => Home::Open(other),
    };
    (state, note(item.get("note")))
}

/// The lines of the sources of a finding's facts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evidence {
    /// Those of its fact.
    pub first: Vec<String>,
    /// Those of the other one.
    pub second: Vec<String>,
}

/// The prompt that checks `batch` of the findings on `card` against their sources.
#[must_use]
#[cold]
pub fn render_verify(card: &PersonCard, batch: &[(Found<'_>, Evidence)]) -> String {
    let side = |fact: &CardFact, source: &[String]| {
        let mut pairs = Vec::with_capacity(5);
        if by_owner(fact) {
            pairs.push(("by_owner", "true".to_owned()));
        }
        if let Some(from) = from(fact) {
            pairs.push(("from", from));
        }
        pairs.extend([
            ("said", text(&date(fact.said_at))),
            ("source", Value::from(source.to_vec()).to_string()),
            ("text", text(&cut(&fact.fact.fact, MAX_FACT_CHARS))),
        ]);
        object_of(&pairs)
    };
    let mut out = person_line(card);
    for (at, (found, evidence)) in batch.iter().enumerate() {
        let mut pairs = vec![
            ("first", side(found.fact, &evidence.first)),
            ("id", text(&format!("v{at}"))),
            ("note", text(&found.note)),
            ("relation", text(found.relation.as_str())),
        ];
        if let Some(other) = found.other {
            pairs.push(("second", side(other, &evidence.second)));
        }
        out.push_str(&object_of(&[("finding", object_of(&pairs))]));
        out.push('\n');
    }
    out
}

/// What the sources say about a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// It holds.
    Confirmed,
    /// Of the two facts the first holds now and the second is over.
    First,
    /// Of the two facts the second holds now and the first is over.
    Second,
    /// They do not settle it.
    Unsure,
    /// It is wrong.
    Refuted,
}

/// The verdicts of an answer to `count` findings, each with its note. A finding named twice, by a
/// defective item or not at all is `unsure`.
///
/// # Errors
///
/// [`Malformed`] when the answer holds no `{"verdicts": [...]}`.
pub fn parse_verify(
    answer: &str,
    count: usize,
) -> Result<Vec<(Verdict, Option<String>)>, Malformed> {
    let root = answer_object(answer)?;
    only(&root, &["verdicts"], "answer has keys other than verdicts")?;
    let Some(Value::Array(items)) = root.get("verdicts") else {
        return Err("answer lacks the verdicts list");
    };
    let verdict = |at: usize| {
        let name = format!("v{at}");
        let mut named = items
            .iter()
            .filter_map(Value::as_object)
            .filter(|item| item.get("id").and_then(Value::as_str) == Some(name.as_str()));
        let (Some(item), None) = (named.next(), named.next()) else {
            return (Verdict::Unsure, None);
        };
        let verdict = match item.get("verdict").and_then(Value::as_str) {
            Some("confirmed") => Verdict::Confirmed,
            Some("first") => Verdict::First,
            Some("second") => Verdict::Second,
            Some("refuted") => Verdict::Refuted,
            _ => Verdict::Unsure,
        };
        (verdict, note(item.get("note")))
    };
    Ok((0..count).map(verdict).collect())
}

/// `found` after `verdict`: dropped when refuted, a supersede when the sources show which fact of a
/// pair holds, a contradiction for the owner when they do not settle it, else as it is, under the
/// note of the check against the sources when there is one.
#[must_use]
pub fn settled(mut found: Found<'_>, verdict: Verdict, note: Option<String>) -> Option<Found<'_>> {
    match (verdict, found.other) {
        (Verdict::Refuted, _) => return None,
        (Verdict::Unsure, Some(_)) => found.relation = CardRelation::Contradiction,
        (Verdict::First, Some(_)) => found.relation = CardRelation::Supersedes,
        (Verdict::Second, Some(other)) => {
            found.other = Some(found.fact);
            found.fact = other;
            found.relation = CardRelation::Supersedes;
        }
        (Verdict::Confirmed, _) | (_, None) => {}
    }
    if let Some(note) = note {
        found.note = note;
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fact(id: &str, checked: bool) -> Value {
        json!({"fact": {"fact": format!("Said in {id}."), "entity": "p-ada", "valid_from": 0,
                "source_ref": "msg:1", "score": 0, "fact_id": id},
            "said_at": 86_400, "checked": checked})
    }

    fn card(facts: &[Value]) -> PersonCard {
        serde_json::from_value(json!({"entity": "p-ada", "name": "Ada", "aliases": [],
            "owner": true, "important": false, "facts": facts, "left": 0}))
        .unwrap()
    }

    #[test]
    fn an_attribute_never_yields_to_a_duplicate_without_one() {
        let mut home = fact("f1", false);
        home["attribute"] = json!("home_city");
        let card = card(&[home, fact("f2", false)]);
        let shown = Shown::new("2026-01-02", &card, 1_000).unwrap();
        let kept = |fact: &str, other: &str| {
            let answer = json!({"findings": [{"fact": fact, "other": other,
                "relation": "duplicate", "note": "the same"}]});
            parse(&answer.to_string(), &shown).unwrap().len()
        };
        let home = shown.facts.iter().position(|f| f.attribute.is_some());
        let (home, plain) = if home == Some(0) {
            ("n0", "n1")
        } else {
            ("n1", "n0")
        };
        assert_eq!((kept(home, plain), kept(plain, home)), (0, 1));
    }

    /// The owner's own word is marked, and a start after the day a fact was said is left out.
    #[test]
    fn a_line_names_the_owners_word_and_no_start_after_the_day_it_was_said() {
        let mut one = fact("f1", false);
        let line = |one: &Value| {
            let card = card(std::slice::from_ref(one));
            let shown = Shown::new("2026-01-02", &card, 1_000).unwrap();
            shown.prompt.lines().last().unwrap().to_owned()
        };
        let plain = line(&one);
        assert!(plain.contains("\"from\"") && !plain.contains("by_owner"));
        one["fact"]["valid_from"] = json!(864_000);
        one["fact"]["source_kind"] = json!("owner");
        let owned = line(&one);
        assert!(!owned.contains("\"from\"") && owned.contains("\"by_owner\""));
    }

    #[test]
    fn the_new_facts_come_first_and_the_core_fills_what_is_left() {
        let mut facts = vec![fact("f1", true)];
        facts[0]["attribute"] = "home_city".into();
        facts.push(fact("f2", false));
        let card = card(&facts);
        let shown = Shown::new("2026-01-02", &card, 1_000).unwrap();
        assert_eq!(shown.read(), ["f2"]);
        let lines: Vec<Value> = shown
            .prompt
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0], json!({"today": "2026-01-02"}));
        assert_eq!(lines[1]["person"]["owner"], true);
        assert_eq!(
            lines[2]["fact"],
            json!({"id": "n0", "new": true, "from": "1970-01-01", "said": "1970-01-02",
                "text": "Said in f2."})
        );
        assert_eq!(lines[3]["fact"]["attribute"], "home_city");
        assert_eq!(lines[3]["fact"].get("new"), None);
        assert_eq!(Shown::new("2026-01-02", &card, 20), None);
    }

    #[test]
    fn an_answer_keeps_only_whole_findings_about_a_new_fact() {
        let card = card(&[fact("f1", true), fact("f2", true), fact("f3", false)]);
        let shown = Shown::new("2026-01-02", &card, 1_000).unwrap();
        // The prompt names f3 n0, f1 n1 and f2 n2.
        let answer = json!({"findings": [
            {"fact": "n0", "other": "n1", "relation": "supersedes", "note": "moved"},
            {"fact": "n1", "other": "n0", "relation": "contradiction", "note": "named before"},
            {"fact": "n1", "other": "n2", "relation": "contradiction", "note": "no new fact"},
            {"fact": "n0", "relation": "contradiction", "note": "no other"},
            {"fact": "n0", "other": "n9", "relation": "duplicate", "note": "unknown fact"},
            {"fact": "n0", "other": "n0", "relation": "duplicate", "note": "itself"},
            {"fact": "n0", "other": "n2", "relation": "duplicate", "note": " "},
            {"fact": "n0", "relation": "other_person", "note": "a namesake"},
        ]});
        let found = parse(&answer.to_string(), &shown).unwrap();
        let wire: Vec<CardFinding> = found.iter().map(Found::wire).collect();
        assert_eq!(wire.len(), 2);
        assert_eq!(
            (wire[0].fact.as_str(), wire[0].other.as_deref()),
            ("f3", Some("f1"))
        );
        assert_eq!(
            (wire[1].relation, wire[1].other.as_deref()),
            (CardRelation::OtherPerson, None)
        );
        assert!(parse("nothing found", &shown).is_err());
        assert_eq!(parse("{\"findings\": []}", &shown), Ok(Vec::new()));
    }

    #[test]
    fn the_sources_confirm_refute_or_leave_a_finding_to_the_owner() {
        let card = card(&[fact("f1", false), fact("f2", false)]);
        let shown = Shown::new("2026-01-02", &card, 1_000).unwrap();
        let answer = "{\"findings\":[{\"fact\":\"n0\",\"other\":\"n1\",\
             \"relation\":\"supersedes\",\"note\":\"moved\"}]}";
        let found = parse(answer, &shown).unwrap().remove(0);
        let after = |verdict| settled(found.clone(), verdict, None).map(|f| f.relation);
        assert_eq!(after(Verdict::Confirmed), Some(CardRelation::Supersedes));
        assert_eq!(after(Verdict::Unsure), Some(CardRelation::Contradiction));
        assert_eq!(after(Verdict::Refuted), None);
        let ids = |verdict| {
            let held = settled(found.clone(), verdict, None).unwrap().wire();
            (held.fact, held.other.unwrap(), held.relation)
        };
        let (f1, f2) = ("f1".to_owned(), "f2".to_owned());
        assert_eq!(
            ids(Verdict::First),
            (f1.clone(), f2.clone(), CardRelation::Supersedes)
        );
        assert_eq!(ids(Verdict::Second), (f2, f1, CardRelation::Supersedes));

        let answer = json!({"verdicts": [{"id": "v0", "verdict": "refuted", "note": "two trips"},
            {"id": "v1", "verdict": "confirmed"}, {"id": "v1", "verdict": "refuted"}]});
        let verdicts = parse_verify(&answer.to_string(), 3).unwrap();
        assert_eq!(
            verdicts[0],
            (Verdict::Refuted, Some("two trips".to_owned()))
        );
        assert_eq!(
            verdicts[1..],
            [(Verdict::Unsure, None), (Verdict::Unsure, None)]
        );
    }

    /// What `parse_homes` makes of `answer` about places of these attributes, as id, relation and id.
    fn settled_homes(attributes: &[&str], answer: &Value) -> Vec<String> {
        let mut facts = Vec::new();
        for (at, attribute) in attributes.iter().enumerate() {
            facts.push(fact(&format!("f{at}"), true));
            facts[at]["attribute"] = json!(attribute);
        }
        let card = card(&facts);
        let homes: Vec<&CardFact> = card.facts.iter().collect();
        let found = parse_homes(&json!({ "homes": answer }).to_string(), &homes).unwrap();
        let line =
            |f: CardFinding| format!("{} {} {}", f.fact, f.relation.as_str(), f.other.unwrap());
        found.iter().map(|f| line(f.wire())).collect()
    }

    #[test]
    fn a_place_is_closed_before_the_one_that_replaced_it() {
        let three = ["home_city"; 3];
        let answer = json!([
            {"id": "h0", "state": "same", "other": "h1", "note": "Antalya twice"},
            {"id": "h1", "state": "over", "other": "h2", "note": "in Tbilisi a year later"},
            {"id": "h2", "state": "now"},
        ]);
        assert_eq!(
            settled_homes(&three, &answer),
            ["f0 duplicate f1", "f2 supersedes f1"]
        );
        // An address, its city and its country are one place.
        let one = ["address", "home_city", "home_country"];
        let now = json!([{"id": "h0", "state": "now"}, {"id": "h1", "state": "now"},
            {"id": "h2", "state": "now"}]);
        assert_eq!(settled_homes(&one, &now), Vec::<String>::new());
    }

    #[test]
    fn a_repeat_under_another_attribute_shares_the_fate_of_the_place_it_repeats() {
        let two = ["address", "home_country"];
        let agrees = json!([{"id": "h0", "state": "now"},
            {"id": "h1", "state": "same", "other": "h0"}]);
        assert_eq!(settled_homes(&two, &agrees), Vec::<String>::new());
        let three = ["address", "home_country", "home_city"];
        let left = json!([{"id": "h0", "state": "over", "other": "h2"},
            {"id": "h1", "state": "same", "other": "h0"}, {"id": "h2", "state": "now"}]);
        assert_eq!(
            settled_homes(&three, &left),
            ["f2 supersedes f0", "f2 supersedes f1"]
        );
        let circle = json!([{"id": "h0", "state": "over", "other": "h1"},
            {"id": "h1", "state": "same", "other": "h0"}]);
        assert_eq!(settled_homes(&two, &circle), ["f1 supersedes f0"]);
    }

    #[test]
    fn no_place_stays_open_in_silence() {
        let three = ["home_city"; 3];
        let asked = ["f1 contradiction f0", "f2 contradiction f0"];
        // Two values of one attribute cannot both be the place, whatever the answer says.
        let now = json!([{"id": "h0", "state": "now"}, {"id": "h1", "state": "now"},
            {"id": "h2", "state": "now"}]);
        assert_eq!(settled_homes(&three, &now), asked);
        // Places left out, named twice, without the other one or in a circle.
        let broken = json!([{"id": "h0", "state": "now"}, {"id": "h1", "state": "over"},
            {"id": "h2", "state": "now"}, {"id": "h2", "state": "now"}]);
        assert_eq!(settled_homes(&three, &broken), asked);
        assert_eq!(
            settled_homes(&three, &json!([])),
            ["f0 contradiction f1", "f2 contradiction f0"]
        );
        let circle = json!([{"id": "h0", "state": "now"}, {"id": "h1", "state": "over", "other": "h2"},
            {"id": "h2", "state": "over", "other": "h1"}]);
        assert_eq!(settled_homes(&three, &circle), asked);
        // A dispute with a place that is closed meets the one that stands for it.
        let open = json!([{"id": "h0", "state": "open", "other": "h1", "note": "both in May"},
            {"id": "h1", "state": "same", "other": "h2"}, {"id": "h2", "state": "now"}]);
        assert_eq!(
            settled_homes(&three, &open),
            ["f1 duplicate f2", "f0 contradiction f2"]
        );
    }
}
