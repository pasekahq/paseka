//! The night's ledger of people (ADR-0186 section 8): stage c gives a
//! person a card in the garden only when a fact plainly shows the person matters to the owner or
//! when enough facts about the person gathered; until then their facts wait here, in
//! `people.json` of the state directory, without a card, and every run counts them again at its
//! end. A person's held facts are kept once by their words, from the source that ranks highest, so
//! a retelling of the same fact does not count twice, unless their identifiers differ: one name may
//! be two people, or only one of them takes something back. An old statement of a changing state is
//! dated into the past here: a person's by [`age`], the owner's by [`age_owner`].

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use paseka_lasting::{Nature, STALE_SECONDS, nature};
use serde_json::{Map, Value, json};

use crate::night::extract::{About, Candidate};
use crate::wire::c7::{ProposeRequest, SourceKind};

/// The ledger's file in the state directory.
pub const FILE: &str = "people.json";

/// Years in which the confidence of a person's preference or state halves with its age, down to
/// the garden's least accepted confidence, [`LEAST_CONFIDENCE`].
pub const HALF_LIFE_YEARS: f64 = 3.0;
/// The garden edge's default `min_confidence`: an aged fact keeps at least this much, so it is
/// weighed down but not sent to the owner's digest.
pub const LEAST_CONFIDENCE: f64 = 0.6;
/// The least share of word stems two held facts of a person share (of the stems of either), and
/// the least count of them, to be held once: a retelling in other documents of the same fact.
pub const SAME_STEMS: f64 = 0.6;
/// See [`SAME_STEMS`].
pub const SAME_STEMS_LEAST: usize = 4;
/// Characters of a word's stem.
const STEM_CHARS: usize = 5;
/// Seconds of a year.
const YEAR: f64 = 365.25 * 86_400.0;

/// Every person stage c met.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ledger {
    /// By [`key`] of the name.
    pub people: BTreeMap<String, Person>,
}

/// One person of the ledger.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Person {
    /// The name as the first fact gave it.
    pub name: String,
    /// Whether the person has a card in the garden: their facts go straight to it.
    pub card: bool,
    /// Why the person gets a card, `close` or `facts`; set before the card while the garden has
    /// taken none of a close person's facts.
    pub why: Option<String>,
    /// Facts proposed to the garden, by type.
    pub proposed: BTreeMap<String, u64>,
    /// Facts waiting for the card.
    pub held: Vec<Held>,
}

/// A fact waiting for its person's card.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// What the fact is (a type of [`crate::night::extract::TYPES`]).
    pub topic: String,
    /// Its proposal.
    pub request: ProposeRequest,
}

/// What became of a fact about a person.
#[derive(Debug, Clone, PartialEq)]
pub enum Admitted {
    /// The person has a card: propose the fact now.
    Propose(Box<ProposeRequest>),
    /// The person gets a card for this fact, held last: propose their held facts now.
    Due,
    /// Held until the person gets a card.
    Held,
    /// The person's held facts already state it in nearly the same words with the same
    /// identifiers, from a source of the same or a higher rank.
    Repeated,
    /// As [`Admitted::Repeated`], and the person gets a card for it: propose their held facts now.
    RepeatedDue,
}

/// The ledger's key of a person's name: lower case, letters and digits, one space between words.
#[must_use]
pub fn key(name: &str) -> String {
    words(name)
}

/// `text` in lower case with every run of other characters than letters and digits one space.
fn words(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The stems of the words of `text`: their first [`STEM_CHARS`] characters, so a word's
/// inflections meet.
fn stems(text: &str) -> std::collections::BTreeSet<String> {
    words(text)
        .split(' ')
        .filter(|w| w.chars().count() > 1)
        .map(|w| w.chars().take(STEM_CHARS).collect())
        .collect()
}

/// The share of the stems of `a` and `b` both hold, of those either holds.
#[allow(clippy::cast_precision_loss, reason = "counts of words")]
fn overlap(a: &std::collections::BTreeSet<String>, b: &std::collections::BTreeSet<String>) -> f64 {
    let both = a.intersection(b).count();
    let either = a.union(b).count();
    if both < SAME_STEMS_LEAST {
        0.0
    } else {
        both as f64 / either as f64
    }
}

/// The rank of the source of `request` in the garden's order, the owner highest; a request
/// without a source ranks as the agent's.
fn rank(request: &ProposeRequest) -> u8 {
    match request.source_kind {
        Some(SourceKind::Owner) => 3,
        Some(SourceKind::Raw) => 2,
        Some(SourceKind::Internet) => 1,
        Some(SourceKind::Agent) | None => 0,
    }
}

impl Ledger {
    /// The ledger of `dir`, empty when it has none.
    ///
    /// # Errors
    /// The file cannot be read or is not a ledger.
    #[cold]
    pub fn read(dir: &Path) -> io::Result<Self> {
        let bytes = match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| bad(&e.to_string()))?;
        let mut ledger = Self::default();
        let people = value
            .get("people")
            .and_then(Value::as_object)
            .ok_or_else(|| bad("people is not an object"))?;
        for (key, p) in people {
            let text = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
            let proposed = p
                .get("proposed")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .map(|(k, n)| (k.clone(), n.as_u64().unwrap_or(0)))
                        .collect()
                })
                .unwrap_or_default();
            let mut held = Vec::new();
            for h in p
                .get("held")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let request = h
                    .get("request")
                    .cloned()
                    .and_then(|r| serde_json::from_value(r).ok())
                    .ok_or_else(|| bad("a held fact is no proposal"))?;
                held.push(Held {
                    topic: h
                        .get("topic")
                        .and_then(Value::as_str)
                        .unwrap_or("other")
                        .to_owned(),
                    request,
                });
            }
            ledger.people.insert(
                key.clone(),
                Person {
                    name: text("name").unwrap_or_else(|| key.clone()),
                    card: p.get("card").and_then(Value::as_bool).unwrap_or(false),
                    why: text("why"),
                    proposed,
                    held,
                },
            );
        }
        Ok(ledger)
    }

    /// The ledger as JSON.
    #[must_use]
    pub fn json(&self) -> Value {
        let people: Map<String, Value> = self
            .people
            .iter()
            .map(|(key, p)| {
                let held: Vec<Value> = p
                    .held
                    .iter()
                    .map(|h| {
                        json!({"topic": h.topic,
                            "request": serde_json::to_value(&h.request).unwrap_or(Value::Null)})
                    })
                    .collect();
                (
                    key.clone(),
                    json!({"name": p.name, "card": p.card, "why": p.why,
                        "proposed": p.proposed, "held": held}),
                )
            })
            .collect();
        json!({"version": 1, "people": people})
    }

    /// Writes the ledger to `dir` through a file of its own renamed over the old one.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn write(&self, dir: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.json()).map_err(io::Error::other)?;
        let tmp = dir.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, dir.join(FILE))
    }

    /// Admits `request`, a fact of type `topic` about the person `name`; `close` when the unit
    /// shows the person matters to the owner. A person with a card takes it at once; the held facts
    /// of a close one are due now, this one among them; any other waits until [`Ledger::due`]
    /// finds `least` facts held. A repeat of held facts takes the place of the first of them when
    /// its source ranks above all of them, else it is dropped; of a close person it makes them due.
    #[cold]
    pub fn admit(
        &mut self,
        name: &str,
        topic: &str,
        close: bool,
        request: ProposeRequest,
    ) -> Admitted {
        let person = self.people.entry(key(name)).or_insert_with(|| Person {
            name: name.to_owned(),
            ..Person::default()
        });
        if person.card {
            *person.proposed.entry(topic.to_owned()).or_default() += 1;
            return Admitted::Propose(Box::new(request));
        }
        let (said, same) = (stems(&request.fact), words(&request.fact));
        let repeats: Vec<usize> = (0..person.held.len())
            .filter(|&n| {
                let held = &person.held[n].request;
                held.identifiers == request.identifiers
                    && held.takes_back == request.takes_back
                    // Too short to compare, but one message sent again states it once.
                    && (held.source_ref == request.source_ref && words(&held.fact) == same
                        || overlap(&stems(&held.fact), &said) >= SAME_STEMS)
            })
            .collect();
        let above = |&n: &usize| rank(&request) > rank(&person.held[n].request);
        if !repeats.iter().all(above) {
            if !close {
                return Admitted::Repeated;
            }
            person.why = Some("close".to_owned());
            return Admitted::RepeatedDue;
        }
        let fact = Held {
            topic: topic.to_owned(),
            request,
        };
        match repeats.first() {
            Some(&n) => person.held[n] = fact,
            None => person.held.push(fact),
        }
        if !close {
            return Admitted::Held;
        }
        person.why = Some("close".to_owned());
        Admitted::Due
    }

    /// The keys of the people whose held facts go to the garden now: those with `least` of them,
    /// and those with a card or a reason for one, whose facts an earlier try left behind.
    #[must_use]
    pub fn due(&self, least: usize) -> Vec<String> {
        let due = |p: &Person| p.card || p.why.is_some() || p.held.len() >= least.max(1);
        self.people
            .iter()
            .filter(|(_, p)| !p.held.is_empty() && due(p))
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// The held fact `n` of the person `key`.
    #[must_use]
    pub fn held(&self, key: &str, n: usize) -> Option<&Held> {
        self.people.get(key)?.held.get(n)
    }

    /// The garden took the held fact `n` of the person `key`: the fact leaves the ledger, counted
    /// as proposed, and the person has a card. Whether the card is new.
    pub fn took(&mut self, key: &str, n: usize) -> bool {
        let Some(person) = self.people.get_mut(key).filter(|p| n < p.held.len()) else {
            return false;
        };
        let fact = person.held.remove(n);
        *person.proposed.entry(fact.topic).or_default() += 1;
        person.why.get_or_insert_with(|| "facts".to_owned());
        !std::mem::replace(&mut person.card, true)
    }

    /// People with a card, and those without one with their held facts.
    #[must_use]
    pub fn counts(&self) -> (u64, u64, u64) {
        let cards = self.people.values().filter(|p| p.card).count() as u64;
        let waiting = self.people.values().filter(|p| !p.card).count() as u64;
        let held = self.people.values().map(|p| p.held.len() as u64).sum();
        (cards, waiting, held)
    }
}

/// The years from `from` to `now`, 0 for a later `from`.
fn years(from: f64, now: f64) -> f64 {
    ((now - from) / YEAR).max(0.0)
}

/// Halves the confidence of `request` every [`HALF_LIFE_YEARS`] of `age` in years, not below
/// [`LEAST_CONFIDENCE`].
fn weigh_down(request: &mut ProposeRequest, age: f64) {
    let confidence = request.confidence.unwrap_or(1.0);
    let aged = confidence * 0.5_f64.powf(age / HALF_LIFE_YEARS);
    request.confidence = Some(aged.max(LEAST_CONFIDENCE).min(confidence));
}

/// Ages `request`, a person's preference or state stated at `stated` (its `valid_from`, else the
/// time of its line), at `now`: it starts when it was stated; one older than [`STALE_SECONDS`]
/// with no end given ends [`STALE_SECONDS`] after it, so the garden keeps it as history; and its
/// confidence halves every [`HALF_LIFE_YEARS`] of age, not below [`LEAST_CONFIDENCE`]. Whether it
/// was dated into the past. A request that takes something back is no state and stays as it is.
pub fn age(request: &mut ProposeRequest, stated: Option<f64>, now: f64) -> bool {
    if request.takes_back == Some(true) {
        return false;
    }
    let Some(from) = request.valid_from.or(stated) else {
        return false;
    };
    request.valid_from = Some(from);
    weigh_down(request, years(from, now));
    let stale = f64::from(STALE_SECONDS);
    if request.valid_to.is_none() && now - from > stale {
        request.valid_to = Some(from + stale);
        return true;
    }
    false
}

/// Ends `request`, a state its message, written at `stated`, tells as over, at that time when it has
/// no end; one that would start no earlier starts a day before it. So "lived there" is history the
/// day it is said and never the present. Whether it was given an end.
pub fn end_past(request: &mut ProposeRequest, stated: Option<f64>) -> bool {
    let Some(stated) = stated.filter(|_| request.valid_to.is_none()) else {
        return false;
    };
    request.valid_to = Some(stated);
    if request.valid_from.is_none_or(|from| from >= stated) {
        request.valid_from = Some(stated - 86_400.0);
    }
    true
}

/// Whether a fact of the owner with `attribute` and type `topic` is a changing state: by the
/// [`nature`] of the attribute, else by the type `preference` or `state`.
fn changes(attribute: Option<&str>, topic: Option<&str>) -> bool {
    match attribute.map_or(Nature::Untold, nature) {
        Nature::Lasting => false,
        Nature::Changing => true,
        Nature::Untold => matches!(topic, Some("preference" | "state")),
    }
}

/// Ages `request`, the proposal of `candidate`, at `now` when it is a changing state of the owner
/// stated at `stated`, the date of the statement and not of the fact's start. One stated over
/// [`STALE_SECONDS`] ago with no end given ends [`STALE_SECONDS`] after the statement, or after its
/// start when that is later; its confidence falls as in [`age`]. Any other request stays as it
/// is. Whether it was given an end.
pub fn age_owner(
    candidate: &Candidate,
    request: &mut ProposeRequest,
    stated: Option<f64>,
    now: f64,
) -> bool {
    let changing =
        candidate.about == About::Owner && changes(candidate.attribute.as_deref(), candidate.topic);
    let Some(stated) = stated.filter(|_| changing) else {
        return false;
    };
    weigh_down(request, years(stated, now));
    let stale = f64::from(STALE_SECONDS);
    if request.valid_to.is_some() || now - stated <= stale {
        return false;
    }
    let from = request.valid_from.unwrap_or(stated);
    request.valid_from = Some(from);
    request.valid_to = Some(from.max(stated) + stale);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(fact: &str) -> ProposeRequest {
        serde_json::from_value(serde_json::json!({"fact": fact, "source_ref": "archive:1"}))
            .unwrap()
    }

    #[test]
    fn a_person_gets_a_card_when_close_or_when_enough_facts_gathered() {
        let mut ledger = Ledger::default();
        assert_eq!(
            ledger.admit("Ada Example", "work", false, request("Ada works at Acme.")),
            Admitted::Held
        );
        assert_eq!(
            ledger.admit("ada  example", "work", false, request("Ada works at ACME!")),
            Admitted::Repeated,
            "the same words are held once"
        );
        assert_eq!(
            ledger.admit(
                "Ada Example",
                "work",
                false,
                request("Ada works at Acme, says Bob.")
            ),
            Admitted::Repeated,
            "a retelling in nearly the same words is held once"
        );
        assert_eq!(
            ledger.admit(
                "Eve Example",
                "relation",
                false,
                request("Eve is Bob's sister.")
            ),
            Admitted::Held
        );
        assert_eq!(
            ledger.admit(
                "Eve Example",
                "relation",
                false,
                request("Eve is Cyd's sister.")
            ),
            Admitted::Held,
            "a short fact of another person is no repeat"
        );
        assert_eq!(ledger.due(3), Vec::<String>::new());
        ledger.admit(
            "Ada Example",
            "relation",
            false,
            request("Ada is Bo's sister."),
        );
        assert_eq!(ledger.due(3).len(), 0, "two facts each");
        assert_eq!(ledger.due(2), ["ada example", "eve example"]);
        assert!(ledger.took("ada example", 0), "the first gives the card");
        assert_eq!(ledger.due(3), ["ada example"], "the rest stays due");
        assert!(!ledger.took("ada example", 0));
        assert!(!ledger.took("ada example", 0), "nothing is left");
        assert_eq!(ledger.people["ada example"].why.as_deref(), Some("facts"));
        assert_eq!(
            ledger.admit("Ada Example", "work", false, request("Ada left Acme.")),
            Admitted::Propose(Box::new(request("Ada left Acme.")))
        );
        let close = request("Bo is the owner's brother.");
        assert_eq!(
            ledger.admit("Bo Example", "relation", true, close.clone()),
            Admitted::Due,
            "a close person gets a card at once"
        );
        assert_eq!(
            ledger.held("bo example", 0).map(|h| &h.request),
            Some(&close)
        );
        assert_eq!(ledger.counts(), (1, 2, 3), "no card before the garden took");
        assert_eq!(ledger.due(3), ["bo example"]);
        assert!(ledger.took("bo example", 0));
        assert_eq!(ledger.counts(), (2, 1, 2));
        assert_eq!(ledger.people["bo example"].why.as_deref(), Some("close"));
        assert_eq!(ledger.people["ada example"].proposed["work"], 2);
    }

    /// Three stems are too few to compare: such a fact repeats only itself, sent again.
    #[test]
    fn a_short_fact_is_held_once_for_each_message_that_states_it() {
        let mut ledger = Ledger::default();
        let mut admit = |fact: &str, source: &str| {
            let mut ill = request(fact);
            ill.source_ref = source.to_owned();
            ledger.admit("Eve Example", "state", false, ill)
        };
        assert_eq!(admit("Eve is ill.", "archive:1"), Admitted::Held);
        assert_eq!(admit("Eve is ill", "archive:1"), Admitted::Repeated);
        assert_eq!(admit("Eve is ill.", "archive:2"), Admitted::Held);
        assert_eq!(ledger.counts(), (0, 1, 2));
    }

    #[test]
    fn a_close_fact_that_repeats_a_held_one_makes_the_held_facts_due() {
        let mut ledger = Ledger::default();
        let fact = request("Bo is the owner's brother.");
        let mut admit = |close| ledger.admit("Bo Example", "relation", close, fact.clone());
        assert_eq!(admit(false), Admitted::Held);
        assert_eq!(admit(true), Admitted::RepeatedDue);
        assert_eq!(ledger.counts(), (0, 1, 1), "the fact is held once");
        assert_eq!(ledger.due(3), ["bo example"]);
        assert_eq!(ledger.people["bo example"].why.as_deref(), Some("close"));
    }

    #[test]
    fn the_ledger_reads_back_what_it_wrote() {
        let dir = std::env::temp_dir().join(format!("people-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Ledger::read(&dir).unwrap(), Ledger::default());
        let mut ledger = Ledger::default();
        ledger.admit("Ada Example", "work", false, request("Ada works at Acme."));
        ledger.admit(
            "Bo Example",
            "relation",
            true,
            request("Bo is the owner's brother."),
        );
        ledger.write(&dir).unwrap();
        assert_eq!(Ledger::read(&dir).unwrap(), ledger);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_state_told_as_over_ends_at_the_latest_when_it_was_told() {
        let (day, stated) = (86_400.0, 1_676_107_800.0);
        for (span, ended) in [
            ([None, None], [stated - day, stated]),
            ([Some(stated + day), None], [stated - day, stated]),
            ([Some(1e9), None], [1e9, stated]),
        ] {
            let mut lived = request("Ada lived in Sample Town.");
            [lived.valid_from, lived.valid_to] = span;
            assert!(end_past(&mut lived, Some(stated)));
            assert_eq!([lived.valid_from, lived.valid_to], ended.map(Some));
        }
        let mut dated = request("Ada lived in Sample Town until 2020.");
        dated.valid_to = Some(1.6e9);
        assert!(!end_past(&mut dated, Some(stated)));
        assert_eq!(dated.valid_to, Some(1.6e9));
        assert!(!end_past(&mut request("Ada lived in Sample Town."), None));
    }

    #[test]
    fn an_old_preference_is_dated_into_the_past_and_weighed_down() {
        let now = 1_800_000_000.0;
        let mut old = request("Ada loves eclairs.");
        old.confidence = Some(0.9);
        let stated = now - 14.0 * YEAR;
        assert!(age(&mut old, Some(stated), now));
        assert_eq!(old.valid_from, Some(stated));
        assert_eq!(old.valid_to, Some(stated + 2.0 * YEAR));
        assert_eq!(old.confidence, Some(LEAST_CONFIDENCE));
        let mut fresh = request("Ada loves tea.");
        fresh.confidence = Some(0.9);
        assert!(!age(&mut fresh, Some(now - 0.5 * YEAR), now));
        assert_eq!(fresh.valid_to, None);
        let c = fresh.confidence.unwrap();
        assert!(c < 0.9 && c > 0.8, "{c}");
    }

    #[test]
    fn the_type_tells_a_changing_state_of_the_owner_only_where_the_attribute_does_not() {
        for (attribute, topic, changing) in [
            (Some("birthday"), Some("state"), false),
            (Some("employer"), None, true),
            (Some("favourite_tea"), Some("preference"), true),
            (Some("partner"), Some("relation"), false),
            (None, Some("state"), true),
            (None, Some("milestone"), false),
            (None, None, false),
        ] {
            assert_eq!(
                changes(attribute, topic),
                changing,
                "{attribute:?} {topic:?}"
            );
        }
    }

    /// The first candidate of a stage c answer about `about` with `attribute`.
    fn candidate(about: &str, attribute: &str) -> Candidate {
        let answer = json!({"summary": "Work.", "candidates": [{"entity": "Ada Example",
            "kind": "person", "fact": "Works at Acme.", "message": 1, "attribute": attribute,
            "about": about}]});
        crate::night::extract::parse_history(&answer.to_string(), 1)
            .unwrap()
            .candidates
            .remove(0)
    }

    /// `[valid_from, valid_to]` that [`age_owner`] leaves an employer of the owner with, given
    /// `span` and stated at `stated`, and whether it gave the end; all in years from now.
    fn employed(span: [Option<f64>; 2], stated: f64) -> ([Option<f64>; 2], bool) {
        let now = 1_800_000_000.0;
        let mut work = request("The owner works at Acme.");
        [work.valid_from, work.valid_to] = span.map(|at| at.map(|years| now + years * YEAR));
        let aged = age_owner(
            &candidate("owner", "employer"),
            &mut work,
            Some(now + stated * YEAR),
            now,
        );
        let years = |at: Option<f64>| at.map(|at| ((at - now) / YEAR * 100.0).round() / 100.0);
        ([years(work.valid_from), years(work.valid_to)], aged)
    }

    #[test]
    fn a_changing_state_of_the_owner_ends_two_years_after_its_statement() {
        for (span, stated, left, aged) in [
            ([Some(-7.0), None], -0.1, [Some(-7.0), None], false),
            ([Some(-7.0), None], -4.0, [Some(-7.0), Some(-2.0)], true),
            ([None, None], -4.0, [Some(-4.0), Some(-2.0)], true),
            ([None, None], -1.0, [None, None], false),
            ([Some(-1.0), None], -4.0, [Some(-1.0), Some(1.0)], true),
            ([None, Some(-3.5)], -4.0, [None, Some(-3.5)], false),
            (
                [Some(-7.0), Some(3.0)],
                -4.0,
                [Some(-7.0), Some(3.0)],
                false,
            ),
        ] {
            assert_eq!(
                employed(span, stated),
                (left, aged),
                "{span:?} stated at {stated}"
            );
        }
    }

    #[test]
    fn only_a_changing_state_of_the_owner_with_a_known_statement_is_weighed_down() {
        let now = 1_800_000_000.0;
        let old = Some(now - 14.0 * YEAR);
        for (about, attribute, stated, confidence) in [
            ("owner", "employer", old, LEAST_CONFIDENCE),
            ("owner", "employer", None, 0.9),
            ("owner", "birthday", old, 0.9),
            ("person", "employer", old, 0.9),
        ] {
            let mut fact = request("Works at Acme.");
            fact.confidence = Some(0.9);
            let aged = age_owner(&candidate(about, attribute), &mut fact, stated, now);
            assert_eq!(aged, fact.valid_to.is_some());
            assert_eq!(
                fact.confidence,
                Some(confidence),
                "{about} {attribute} {stated:?}"
            );
        }
    }
}
