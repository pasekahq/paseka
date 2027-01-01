//! The questions of who a person is (C7 `who_question`, `who_answer` and `who_undo`, ADR-0202
//! section 4): two people the merge judge could not settle or is not offered because of their
//! Telegram accounts, or one person without a name. The open questions are derived at every read
//! from the verdicts, the names, the identifiers and the owner's answers; an answer is a row of
//! `who_answers`, applied and undone in one unit of work with its entry of the decision journal.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use paseka_lasting::residence;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::api::{ApiError, as_f64};
use crate::dated::clip;
use crate::decisions::{self, ANSWERED, DecisionKind, answer_payload};
use crate::edge::{EdgeConfig, Names, stated_between};
use crate::identifiers::{self, Ties};
use crate::judge::{self, Refused};
use crate::merge::{is_given_name, merge_settled, survivor_last};
use crate::model::{Entity, EntityId, EntityKind, FactId, UnixTime};
use crate::morph;
use crate::people::live_person;
use crate::person::{self, NEWEST};
use crate::store::{
    self, HOLDS, JUDGED, MergeOrigin, Sameness, Store, StoreError, merge_keys, norm,
};
use crate::translit;
use crate::wire::c7;

/// The least current facts of the bigger card of a question.
const MIN_FACTS: u64 = 5;
/// Facts told of a person.
const KNOWN: usize = 3;
/// Characters of a given name at most.
const MAX_NAME: usize = 200;
/// The bytes of which a quarter is for the aliases of one person.
const ROOM: usize = 64 * 1024;
/// Digits in a row that are a number of an account or a phone.
const NUMBER: usize = 7;
/// Digits with separators between them that are a phone; a date has eight.
const SPACED_NUMBER: usize = 10;
/// Stands for a name that holds an identifier.
const UNTOLD: &str = "\u{2026}";

/// Words by which a fact or its attribute tells a tie, work or a place, in this order, each group in
/// English, then in Russian. A Russian word stands for every word of its stem.
const TELLING: &str = include_str!("telling_words.txt");

/// An answer of the owner to a question about one person or a pair.
#[derive(Clone, Copy)]
pub(crate) enum Answer<'a> {
    /// The pair is one person.
    Same,
    /// The pair is two people.
    Different,
    /// The unnamed person is this one.
    Person(&'a EntityId),
    /// The unnamed person has this name.
    Name(&'a str),
    /// The owner does not know.
    Unknown,
}

impl Answer<'_> {
    fn kind(self) -> c7::WhoAnswerKind {
        match self {
            Self::Same => c7::WhoAnswerKind::Same,
            Self::Different => c7::WhoAnswerKind::Different,
            Self::Person(_) => c7::WhoAnswerKind::Person,
            Self::Name(_) => c7::WhoAnswerKind::Name,
            Self::Unknown => c7::WhoAnswerKind::Unknown,
        }
    }
}

/// An open question.
struct Open {
    /// The pair by id, or the unnamed person.
    people: Vec<String>,
    /// The current facts of the bigger card.
    facts: u64,
    /// Why the judge could not settle the pair.
    reason: Option<String>,
}

/// Every open question at `now`, in no order.
fn questions(store: &Store, now: UnixTime) -> Result<Vec<Open>, StoreError> {
    let facts = cards(store.conn(), now)?;
    let closed = closed(store.conn())?;
    let mut called = store.entity_names()?;
    called.retain(|(_, kind, _)| *kind == EntityKind::Person);
    let mut pairs: Vec<(EntityId, EntityId, Option<String>)> = Vec::new();
    for newest in [Sameness::Unsure, Sameness::Same] {
        let unsettled = store.unsettled_pairs(newest)?.into_iter();
        pairs.extend(unsettled.map(|p| (p.a, p.b, p.reason)));
    }
    let alike = namesakes(store, &called, now)?.into_iter();
    pairs.extend(alike.map(|(one, other)| (one, other, None)));
    let mut open = Vec::new();
    let mut paired: HashSet<String> = HashSet::new();
    let mut seen: HashSet<Vec<String>> = HashSet::new();
    for (one, other, reason) in pairs {
        let (Some(first), Some(second)) = (facts.get(&one.0), facts.get(&other.0)) else {
            continue;
        };
        let bigger = *first.max(second);
        let people = vec![one.0, other.0];
        if bigger >= MIN_FACTS && !closed.contains(&people) && seen.insert(people.clone()) {
            paired.extend(people.iter().cloned());
            open.push(Open {
                people,
                facts: bigger,
                reason,
            });
        }
    }
    let named: HashSet<String> = called
        .into_iter()
        .filter(|(.., name)| names_someone(name))
        .map(|(id, ..)| id.0)
        .collect();
    for (id, count) in facts {
        if count < MIN_FACTS || named.contains(&id) || paired.contains(&id) {
            continue;
        }
        let people = vec![id];
        if !closed.contains(&people) {
            open.push(Open {
                people,
                facts: count,
                reason: None,
            });
        }
    }
    Ok(open)
}

/// The pairs, the smaller id first, that the merge judge is not offered because each of the two has
/// a Telegram id, though they bear one whole name of two words or more: one [`translit::key`], as
/// [`Names::equal`] compares names. Pairs told apart ([`Store::parted_pairs`]) are left out.
fn namesakes(
    store: &Store,
    names: &[(EntityId, EntityKind, String)],
    now: UnixTime,
) -> Result<Vec<(EntityId, EntityId)>, StoreError> {
    let ties = Ties::read(store, now)?;
    let parted = store.parted_pairs()?;
    let mut whole: Vec<(String, &EntityId)> = names
        .iter()
        .filter(|(.., name)| words(name).len() > 1)
        .map(|(id, _, name)| (translit::key(name), id))
        .collect();
    crate::sort::sort(&mut whole);
    whole.dedup();
    let mut out = Vec::new();
    for bearers in whole.chunk_by(|a, b| a.0 == b.0) {
        for (i, (_, one)) in bearers.iter().enumerate() {
            for (_, other) in &bearers[i + 1..] {
                let pair = ((*one).clone(), (*other).clone());
                if ties.apart(one, other) && !parted.contains(&pair) {
                    out.push(pair);
                }
            }
        }
    }
    Ok(out)
}

/// The live people but the owner, each with the number of current facts C7 `people` counts.
fn cards(c: &Connection, now: UnixTime) -> Result<HashMap<String, u64>, StoreError> {
    let sql = format!(
        "SELECT e.id, count(f.id) FROM entities e LEFT JOIN facts f
             ON f.entity = e.id AND f.sensitivity <> 'secret' AND {HOLDS} AND {JUDGED}
         WHERE e.kind = 'person' AND e.merged_into IS NULL AND e.id <> ?3 GROUP BY e.id"
    );
    let mut st = c.prepare(&sql)?;
    let rows = st.query_map(params![now, now, store::OWNER], |r| {
        Ok((r.get(0)?, r.get::<_, i64>(1)?.unsigned_abs()))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The people, or the pairs by id, whom a standing answer leaves as they are: an `unknown`, a `name`,
/// or a `name` a rebuilt garden took by a merge that stands, which closes the question about the
/// bearer. An entity merged away counts as the one it was merged into. The pairs of a `different`
/// are no open pairs already ([`Store::unsettled_pairs`], [`Store::parted_pairs`]).
fn closed(c: &Connection) -> Result<HashSet<Vec<String>>, StoreError> {
    let mut st = c.prepare(
        "SELECT coalesce(x.merged_into, x.id), coalesce(y.merged_into, y.id), w.id,
             CASE WHEN w.answer = 'person' THEN w.payload END
         FROM who_answers w JOIN entities x ON x.id = w.entity
         LEFT JOIN entities y ON y.id = w.other
         LEFT JOIN merge_journal j ON j.id = w.merge
         WHERE w.undone_at IS NULL AND j.undone_at IS NULL
             AND w.answer IN ('unknown', 'name', 'person')",
    )?;
    let mut rows = st.query([])?;
    let mut out = HashSet::new();
    while let Some(r) = rows.next()? {
        let mut people: Vec<String> = vec![r.get(0)?];
        if let Some(payload) = r.get::<_, Option<String>>(3)? {
            if name_given(&read_payload(r.get(2)?, &payload)?).is_none() {
                continue;
            }
        } else {
            people.extend(r.get::<_, Option<String>>(1)?);
        }
        crate::sort::sort(&mut people);
        out.insert(people);
    }
    Ok(out)
}

/// The payload of the answer `id`, stored as `payload`.
fn read_payload(id: i64, payload: &str) -> Result<Value, StoreError> {
    serde_json::from_slice(payload.as_bytes())
        .map_err(|_| StoreError::Corrupt(format!("answer {id}: payload")))
}

/// The name the owner gave in the answer of `payload`.
fn name_given(payload: &Value) -> Option<&str> {
    payload["name"].as_str()
}

/// Whether `name` is a name of one's own: a word of it is a given name the garden knows, or two of
/// its [`words`] are of letters.
fn names_someone(name: &str) -> bool {
    let words = words(name);
    words.len() > 1
        || words
            .iter()
            .flat_map(|word| word.split('-'))
            .any(|part| is_given_name(&part.to_lowercase()))
}

/// The words of `name` that are of letters. A word with a digit, an `@`, a `_` or a `#` is a handle,
/// not a name.
fn words(name: &str) -> Vec<&str> {
    let letter = |c: char| c.is_alphabetic() || ('\u{300}'..='\u{36f}').contains(&c);
    name.split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !letter(c) && !c.is_numeric() && !"@_#".contains(c))
        })
        .filter(|word| {
            !word.is_empty()
                && word
                    .chars()
                    .all(|c| letter(c) || matches!(c, '-' | '\'' | '\u{2019}'))
        })
        .collect()
}

/// The open question about the biggest card at `now`, and how many are open.
///
/// # Errors
///
/// Failures of the store.
pub(crate) fn question(store: &Store, now: UnixTime) -> Result<c7::WhoQuestionResponse, ApiError> {
    let open = questions(store, now)?;
    let count = open.len() as u64;
    let next = open.into_iter().min_by(|left, right| {
        let bigger = right.facts.cmp(&left.facts);
        bigger.then_with(|| left.people.cmp(&right.people))
    });
    let Some(next) = next else {
        return Ok(c7::WhoQuestionResponse {
            question: None,
            open: 0,
        });
    };
    let (mut people, mut untold) = (Vec::with_capacity(2), Vec::new());
    for id in next.people {
        let id = EntityId(id);
        let held = identifiers(store.conn(), &id)?;
        people.push(person(store, &id, &held, now)?);
        untold.extend(held);
    }
    Ok(c7::WhoQuestionResponse {
        question: Some(c7::WhoQuestion {
            kind: if people.len() > 1 {
                c7::WhoQuestionKind::Pair
            } else {
                c7::WhoQuestionKind::Unnamed
            },
            people,
            reason: next.reason.filter(|why| !identifies(why, &untold)),
        }),
        open: count,
    })
}

/// The person `id` of a question at `now`, whose identifiers are `held`.
fn person(
    store: &Store,
    id: &EntityId,
    held: &[String],
    now: UnixTime,
) -> Result<c7::WhoPerson, ApiError> {
    let e = store
        .entity(id)?
        .ok_or_else(|| StoreError::NotFound(format!("entity {}", id.0)))?;
    let current = format!("f.entity = ?3 AND f.sensitivity <> 'secret' AND {HOLDS} AND {JUDGED}");
    let facts: Vec<(FactId, String, Option<String>)> = store
        .conn()
        .prepare(&format!(
            "SELECT f.id, f.text, f.attribute FROM facts f WHERE {current} ORDER BY {NEWEST}"
        ))?
        .query_map(params![now, now, id.0], |r| {
            Ok((r.get(0).map(FactId)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    let count = facts.len() as u64;
    let mut span: Option<(UnixTime, UnixTime)> = None;
    let mut told: [Vec<c7::WhoFact>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for (fact, text, attribute) in facts {
        let (first, last) = stated_between(store, &fact)?;
        span = Some(span.map_or((first, last), |(from, to)| (from.min(first), to.max(last))));
        let attribute = attribute.as_deref().unwrap_or("");
        let alike = &mut told[rank(attribute, &text)];
        if alike.len() < KNOWN && !names_contact(attribute) && !identifies(&text, held) {
            alike.push(c7::WhoFact {
                fact_id: fact.0,
                fact: clip(&text),
                said_at: as_f64(last),
            });
        }
    }
    let channel = store
        .conn()
        .query_row(
            &format!(
                "SELECT o.channel FROM facts f JOIN fact_sources o ON o.fact = f.id
                 WHERE {current} AND o.channel IS NOT NULL GROUP BY o.channel
                 ORDER BY count(DISTINCT o.source_ref) DESC, o.channel LIMIT 1"
            ),
            params![now, now, id.0],
            |r| r.get(0),
        )
        .optional()?;
    let mut aliases = e.aliases;
    aliases.retain(|alias| !identifies(alias, held));
    let mut room = ROOM;
    Ok(c7::WhoPerson {
        entity: e.id.0,
        name: if identifies(&e.name, held) {
            UNTOLD.to_owned()
        } else {
            clip(&e.name)
        },
        aliases: person::aliases(&mut room, aliases)?.0,
        facts: count,
        first_said_at: span.map(|(first, _)| as_f64(first)),
        last_said_at: span.map(|(_, last)| as_f64(last)),
        channel,
        known: told.into_iter().flatten().take(KNOWN).collect(),
    })
}

/// How little a fact says of who a person is: 0 when its attribute tells a tie, work or a place, 1
/// when its text does, else 2.
fn rank(attribute: &str, text: &str) -> usize {
    let telling = |said: &str| {
        let mut tokens = translit::tokens(said).into_iter();
        tokens.any(|token| telling_keys().contains(&telling_key(token)))
    };
    if residence(attribute) || telling(attribute) {
        0
    } else if telling(text) {
        1
    } else {
        2
    }
}

/// The words of [`TELLING`] as [`telling_key`] compares them.
fn telling_keys() -> &'static HashSet<String> {
    static KEYS: OnceLock<HashSet<String>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let tokens = translit::tokens(TELLING).into_iter();
        tokens.map(telling_key).collect()
    })
}

/// A Russian token as its stem, another one as it is.
fn telling_key(token: String) -> String {
    if morph::is_russian(&token) {
        morph::stem(&token)
    } else {
        token
    }
}

/// Whether the value of `attribute` is a way to reach a person.
fn names_contact(attribute: &str) -> bool {
    ["phone", "email", "telegram"]
        .iter()
        .any(|contact| attribute.contains(contact))
}

/// The values of the identifiers of the live person `id` and of everyone merged into them.
fn identifiers(c: &Connection, id: &EntityId) -> Result<Vec<String>, StoreError> {
    let mut st = c.prepare(
        "SELECT DISTINCT i.value FROM person_identifiers i JOIN entities e ON e.id = i.entity
         WHERE coalesce(e.merged_into, e.id) = ?1",
    )?;
    let rows = st.query_map([&id.0], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether `text` holds one of the identifiers `held`, an email or a number that may be a phone or
/// an account.
fn identifies(text: &str, held: &[String]) -> bool {
    let digits = |s: &str| -> String { s.chars().filter(char::is_ascii_digit).collect() };
    let (lower, numbers) = (text.to_lowercase(), digits(text));
    let known = held.iter().any(|value| {
        if value.contains('@') {
            lower.contains(value.as_str())
        } else {
            numbers.contains(&digits(value))
        }
    });
    let email = text.split_whitespace().any(|word| {
        word.split_once('@')
            .is_some_and(|(user, host)| !user.is_empty() && host.contains('.'))
    });
    known || email || has_number(text)
}

/// Whether `text` holds [`NUMBER`] digits in a row or after a `+`, or [`SPACED_NUMBER`] with
/// nothing but separators between them.
fn has_number(text: &str) -> bool {
    let (mut run, mut spaced, mut dialled) = (0, 0, false);
    for c in text.chars() {
        if c.is_ascii_digit() {
            run += 1;
            spaced += 1;
            if run >= NUMBER || spaced >= SPACED_NUMBER || (dialled && spaced >= NUMBER) {
                return true;
            }
            continue;
        }
        run = 0;
        if c == '+' {
            (spaced, dialled) = (0, true);
        } else if !matches!(c, ' ' | '-' | '(' | ')' | '.' | '\u{a0}') {
            (spaced, dialled) = (0, false);
        }
    }
    false
}

/// Applies the owner's answer `req` to an open question at `now`.
///
/// # Errors
///
/// [`ApiError::Unknown`] for a question that is not open or an unknown person, [`ApiError::Invalid`]
/// for an answer the question does not take or a name of another live person; failures of the store.
/// Nothing changes then.
pub(crate) fn answer(
    store: &mut Store,
    config: EdgeConfig,
    req: &c7::WhoAnswerRequest,
    now: UnixTime,
) -> Result<c7::WhoAnswerResponse, ApiError> {
    let person = req.person.clone().map(EntityId);
    let given = match (req.answer, &person, req.name.as_deref().map(str::trim)) {
        (c7::WhoAnswerKind::Same, None, None) => Answer::Same,
        (c7::WhoAnswerKind::Different, None, None) => Answer::Different,
        (c7::WhoAnswerKind::Unknown, None, None) => Answer::Unknown,
        (c7::WhoAnswerKind::Person, Some(person), None) => Answer::Person(person),
        (c7::WhoAnswerKind::Name, None, Some(name)) => {
            if name.is_empty() || name.chars().count() > MAX_NAME {
                let why = format!("`name` holds 1 to {MAX_NAME} characters");
                return Err(ApiError::Invalid(why));
            }
            Answer::Name(name)
        }
        _ => {
            let why = "`person` goes with the answer `person` alone, `name` with `name`";
            return Err(ApiError::Invalid(why.into()));
        }
    };
    let mut asked = req.people.clone();
    crate::sort::sort(&mut asked);
    store.atomically(|store| {
        if questions(store, now)?.iter().all(|q| q.people != asked) {
            let who = asked.join(" and ");
            return Err(ApiError::Unknown(format!("no open question about {who}")));
        }
        let people: Vec<EntityId> = asked.into_iter().map(EntityId).collect();
        Ok(settle(store, config, &people, given, None, now)?)
    })
}

/// What an answer changed, as its row keeps it.
#[derive(Default)]
struct Change {
    /// The person who stands after a merge or a new name.
    stands: Option<EntityId>,
    merge: Option<i64>,
    /// The changes of the judge the merge needed.
    retractions: Vec<i64>,
}

/// Applies `answer` about `people`, one person or a pair of live ones, at `now` with its entry of the
/// decision journal, whose payload is `kept` when a rebuilt garden takes it. A `person` whose `kept`
/// holds the name the owner gave gets it as an alias, unless they bear it.
///
/// # Errors
///
/// [`Refused::NotFound`] for an unknown entity; [`Refused::Invalid`] for one that is no person, an
/// answer that does not fit, a merge the store refuses and a name of another live person; failures
/// of the store. Nothing changes then.
pub(crate) fn settle(
    store: &mut Store,
    config: EdgeConfig,
    people: &[EntityId],
    answer: Answer<'_>,
    kept: Option<&Value>,
    now: UnixTime,
) -> Result<c7::WhoAnswerResponse, Refused> {
    store.atomically(|store| {
        let live = |id: &EntityId| live_person(store, id).map_err(refusal);
        let about = people.iter().map(live).collect::<Result<Vec<_>, _>>()?;
        let mut other = about.get(1).map(|e| e.id.clone());
        let (person, name) = match answer {
            Answer::Person(id) => (Some(live(id)?), None),
            Answer::Name(name) => (None, Some(name)),
            _ => (None, None),
        };
        let word = answer.kind().as_str();
        let payload = match kept {
            Some(kept) => kept.clone(),
            None => answer_payload(word, &about, person.as_ref(), name).map_err(refusal)?,
        };
        let change = match (answer, about.as_slice()) {
            (Answer::Same, [one, two]) => {
                let (from, into) = survivor_last(store, one.id.clone(), two.id.clone(), now)?;
                join(store, config, &from, into, now)?
            }
            (Answer::Person(_), [one]) => {
                let into = person.map_or_else(|| one.id.clone(), |e| e.id);
                if into == one.id {
                    let why = format!("entity {} is the one asked about", into.0);
                    return Err(Refused::Invalid(why));
                }
                other = Some(into.clone());
                let joined = join(store, config, &one.id, into.clone(), now)?;
                if let Some(name) = name_given(&payload) {
                    let bearer = live_person(store, &into).map_err(refusal)?;
                    identifiers::call_also(store, bearer, name).map_err(refusal)?;
                }
                joined
            }
            (Answer::Name(name), [one]) => {
                rename(store, one, name)?;
                Change {
                    stands: Some(one.id.clone()),
                    ..Change::default()
                }
            }
            (Answer::Different, [_, _]) | (Answer::Unknown, [_] | [_, _]) => Change::default(),
            _ => {
                let whom = if other.is_some() {
                    "a pair"
                } else {
                    "one person"
                };
                let why = format!("a question about {whom} does not take `{word}`");
                return Err(Refused::Invalid(why));
            }
        };
        let old = about.first().filter(|_| name.is_some());
        let c = store.conn();
        c.execute(
            "INSERT INTO who_answers (entity, other, answer, merge, retractions, given, old_name,
                 old_aliases, payload, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                about.first().map(|e| e.id.0.as_str()),
                other.map(|e| e.0),
                word,
                change.merge,
                json!(change.retractions).to_string(),
                name,
                old.map(|e| e.name.as_str()),
                old.map(|e| json!(e.aliases).to_string()),
                payload.to_string(),
                now
            ],
        )?;
        let id = c.last_insert_rowid();
        decisions::record(c, now, decisions::OWNER, DecisionKind::Answer, &payload)?;
        Ok(c7::WhoAnswerResponse {
            answer_id: id.unsigned_abs(),
            entity: change.stands.map(|e| e.0),
            merge_id: change.merge.map(i64::unsigned_abs),
        })
    })
}

/// Merges the person `from` into `into` at `now`, settling every clash.
fn join(
    store: &mut Store,
    config: EdgeConfig,
    from: &EntityId,
    into: EntityId,
    now: UnixTime,
) -> Result<Change, Refused> {
    let earlier: i64 = store.conn().query_row(
        "SELECT coalesce(max(id), 0) FROM reconcile_judgement",
        [],
        |r| r.get(0),
    )?;
    let origin = MergeOrigin {
        judge: Some(ANSWERED.to_owned()),
        ..MergeOrigin::new(ANSWERED)
    };
    let (merged, _) = merge_settled(store, config, from, &into, &origin, now)?;
    let merge = merged.map_err(refusal)?.id;
    let retractions = store
        .conn()
        .prepare("SELECT id FROM reconcile_judgement WHERE id > ?1 ORDER BY id")?
        .query_map([earlier], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(Change {
        stands: Some(into),
        merge: Some(merge),
        retractions,
    })
}

/// The live people other than `one` who bear `name` ([`Names::equal`]), by id.
pub(crate) fn bearers(
    store: &Store,
    one: &EntityId,
    name: &str,
) -> Result<Vec<Entity>, StoreError> {
    let mut found = Names::new(store, Some(EntityKind::Person)).equal(name)?;
    found.retain(|e| e.id != *one);
    Ok(found)
}

/// Gives the person `one` the name `name`; the old one becomes an alias.
fn rename(store: &mut Store, one: &Entity, name: &str) -> Result<(), Refused> {
    if let Some(bearer) = bearers(store, &one.id, name)?.first() {
        return Err(Refused::Invalid(format!(
            "{name} is a person of the garden, {} (entity {}): answer `person` if it is them",
            bearer.name, bearer.id.0
        )));
    }
    let mut aliases = one.aliases.clone();
    aliases.push(one.name.clone());
    aliases.retain(|alias| norm(alias) != norm(name));
    let renamed = Entity {
        name: name.to_owned(),
        aliases,
        ..one.clone()
    };
    store.upsert_entity_unresolved(&renamed).map_err(refusal)
}

/// The answers not undone whose payload is `payload` and whose merge, if any, stands.
pub(crate) fn standing(c: &Connection, payload: &Value) -> Result<Vec<i64>, StoreError> {
    let mut st = c.prepare(
        "SELECT w.id FROM who_answers w LEFT JOIN merge_journal j ON j.id = w.merge
         WHERE w.payload = ?1 AND w.undone_at IS NULL AND j.undone_at IS NULL",
    )?;
    let rows = st.query_map([payload.to_string()], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A row of `who_answers` as its undo reads it.
struct Answered {
    entity: EntityId,
    other: Option<String>,
    answer: String,
    merge: Option<i64>,
    retractions: String,
    /// The name given, the one before it and the aliases before it.
    names: Option<[String; 3]>,
    payload: String,
    undone_at: Option<UnixTime>,
}

fn load(c: &Connection, id: i64) -> Result<Answered, Refused> {
    c.query_row(
        "SELECT entity, other, answer, merge, retractions, given, old_name, old_aliases, payload,
             undone_at
         FROM who_answers WHERE id = ?1",
        [id],
        |r| {
            let names = match r.get(5)? {
                Some(given) => Some([given, r.get(6)?, r.get(7)?]),
                None => None,
            };
            Ok(Answered {
                entity: EntityId(r.get(0)?),
                other: r.get(1)?,
                answer: r.get(2)?,
                merge: r.get(3)?,
                retractions: r.get(4)?,
                names,
                payload: r.get(8)?,
                undone_at: r.get(9)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Refused::NotFound(format!("no answer {id}")))
}

/// Reverses the answer `id` at `now` with an entry of the decision journal; the ids of the people it
/// was about.
///
/// # Errors
///
/// [`Refused::NotFound`] for an unknown answer; [`Refused::Invalid`] for one undone already, one
/// whose person was merged or renamed since and one whose merge or retraction cannot be reversed;
/// failures of the store. Nothing changes then.
pub(crate) fn take_back(store: &mut Store, id: i64, now: UnixTime) -> Result<Vec<String>, Refused> {
    store.atomically(|store| {
        let row = load(store.conn(), id)?;
        if row.undone_at.is_some() {
            return Err(Refused::Invalid(format!("answer {id} is undone already")));
        }
        let corrupt = |what: &str| StoreError::Corrupt(format!("answer {id}: {what}"));
        let mut payload = read_payload(id, &row.payload)?;
        if let Some(merge) = row.merge {
            store.unmerge_answered(merge, now).map_err(refusal)?;
            let retractions: Vec<i64> = serde_json::from_slice(row.retractions.as_bytes())
                .map_err(|_| corrupt("retractions"))?;
            for change in retractions.into_iter().rev() {
                let stands = store
                    .conn()
                    .prepare(
                        "SELECT 1 FROM reconcile_judgement WHERE id = ?1 AND undone_at IS NULL",
                    )?
                    .exists([change])?;
                if stands {
                    judge::undo(store, change.unsigned_abs(), now)?;
                }
            }
            if let (Some(name), Some(bearer)) = (name_given(&payload), &row.other) {
                call_no_more(store, merge, bearer, name).map_err(refusal)?;
            }
        }
        if let Some([given, old, aliases]) = row.names {
            let aliases =
                serde_json::from_slice(aliases.as_bytes()).map_err(|_| corrupt("aliases"))?;
            name_back(store, &row.entity, &given, old, aliases)?;
        }
        store.conn().execute(
            "UPDATE who_answers SET undone_at = max(?2, at) WHERE id = ?1",
            params![id, now],
        )?;
        payload["undo"] = json!(true);
        decisions::record(
            store.conn(),
            now,
            decisions::OWNER,
            DecisionKind::Answer,
            &payload,
        )?;
        let mut people = vec![row.entity.0];
        people.extend(
            row.other
                .filter(|_| row.answer != c7::WhoAnswerKind::Person.as_str()),
        );
        Ok(people)
    })
}

/// Takes the alias `name` that the answer of the merge `merge`, undone by now, gave the person
/// `bearer` off them; one they bore before the merge stays.
fn call_no_more(store: &mut Store, merge: i64, bearer: &str, name: &str) -> Result<(), StoreError> {
    let given = norm(name);
    let before = merge_keys(store.conn(), merge)?;
    let mut borne = before["into"]["aliases"].as_array().into_iter().flatten();
    if borne.any(|alias| alias.as_str() == Some(given.as_str())) {
        return Ok(());
    }
    let mut person = live_person(store, &EntityId(bearer.to_owned()))?;
    person.aliases.retain(|alias| norm(alias) != given);
    store.upsert_entity_unresolved(&person)
}

/// Gives the person `id` back the name `old` and `aliases`, those added since kept; refused when they
/// no longer stand under the name `given`.
fn name_back(
    store: &mut Store,
    id: &EntityId,
    given: &str,
    old: String,
    mut aliases: Vec<String>,
) -> Result<(), Refused> {
    let live = live_person(store, id).map_err(refusal)?;
    if live.id != *id || live.name != given {
        return Err(Refused::Invalid(format!(
            "entity {} was merged or renamed since: it is {} (entity {}) now",
            id.0, live.name, live.id.0
        )));
    }
    let before: Vec<String> = aliases.iter().chain([&old]).map(|n| norm(n)).collect();
    let since = live.aliases.iter();
    aliases.extend(since.filter(|a| !before.contains(&norm(a))).cloned());
    let renamed = Entity {
        name: old,
        aliases,
        ..live
    };
    store.upsert_entity_unresolved(&renamed).map_err(refusal)
}

/// What the store refuses, as a refusal of the request.
fn refusal(e: StoreError) -> Refused {
    match e {
        StoreError::NotFound(why) => Refused::NotFound(why),
        StoreError::Invalid(why) => Refused::Invalid(why),
        e => e.into(),
    }
}
