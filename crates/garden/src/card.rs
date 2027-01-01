//! The check of whole cards of people (C7 `card_take`, `card_done`, `card_question` and
//! `card_answer`, ADR-0202): the next person with facts no check has read, the findings of the
//! night's model applied by the rules of [`judge`], and the questions they leave for the owner. The
//! places where a person lives now are offered as a group until they were compared with each other,
//! whether or not an earlier check read each of them.

use std::collections::HashSet;

use paseka_lasting::residence;
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::{ApiError, as_f64, json_len, wire_source};
use crate::decisions::OWNER as BY_OWNER;
use crate::edge::{Edge, EdgeConfig, proposal_name, stated_at};
use crate::judge::{self, OpenConflicts};
use crate::model::{Entity, EntityId, EntityKind, Fact, FactId, UnixTime};
use crate::people::{CLOSE, ENVELOPE, IMPORTANT, MAX_PAGE_BYTES};
use crate::person::{self, NEWEST, takes};
use crate::statements;
use crate::store::{self, SplitInto, SplitOrder, Store, StoreError};
use crate::summary::usable;
use crate::wire::c7;

/// Facts of a window without `limit`.
const WINDOW: usize = 100;
/// Most facts of a window.
const MAX_WINDOW: usize = 500;
/// Most facts one `card_done` marks checked.
const MAX_CHECKED: usize = 2_000;
/// Most findings of one `card_done`.
const MAX_FINDINGS: usize = 500;
/// Most places where a person lives of one card, and of one `card_done`.
const HOMES: usize = 12;
const MAX_HOMES: usize = 500;
/// Characters of a judge's label and of its note at most.
const MAX_JUDGE: usize = 200;
const MAX_NOTE: usize = 500;

/// Whether an earlier check read the fact over alias `f`.
const CHECKED: &str = "EXISTS (SELECT 1 FROM card_checked c WHERE c.fact = f.id)";

/// Whether the fact over alias `f` was compared with the person's other places of residence.
const COMPARED: &str = "EXISTS (SELECT 1 FROM home_checked h WHERE h.fact = f.id)";

/// Whether the question over alias `q` is asked at all: a card that mixes several people holds
/// dozens of facts about others, and the first three questions tell the owner as much.
const ASKED: &str = "(q.relation <> 'other_person' OR (SELECT count(*) FROM card_question o
    WHERE o.entity = q.entity AND o.relation = 'other_person' AND o.id <= q.id) <= 3)";

/// A question over alias `q` that still waits for the owner: not closed, its facts current and its
/// digest item, if it has one, open.
const OPEN: &str = "q.closed_at IS NULL
    AND NOT EXISTS (SELECT 1 FROM facts f
        WHERE f.id IN (q.fact, q.other) AND f.superseded_at IS NOT NULL)
    AND (q.proposal IS NULL OR EXISTS (SELECT 1 FROM edge_proposal p
        WHERE p.id = q.proposal AND p.status = 'queued'))";

/// A fact over alias `f` the check reads at `?1` = `?2`: one a summary may rest on or of an
/// attribute the card labels `unconfirmed`, but no rule of the assistant's work, whose attributes
/// are bound as `?3`.
fn readable() -> String {
    format!("{} AND {}", usable(), person::SHOWN)
}

/// The attributes of the garden that tell where somebody lives ([`residence`]), each between unit
/// separators, as [`person::hidden`] writes its own.
fn dwellings(store: &Store) -> Result<String, StoreError> {
    let mut out = String::from("\u{1f}");
    let mut st = store
        .conn()
        .prepare("SELECT DISTINCT attribute FROM facts WHERE attribute IS NOT NULL")?;
    let mut rows = st.query([])?;
    while let Some(row) = rows.next()? {
        let attribute: String = row.get(0)?;
        if residence(&attribute) {
            out.push_str(&attribute);
            out.push('\u{1f}');
        }
    }
    Ok(out)
}

/// The next person of [`c7::CardTakeRequest`] with their core and window of facts at `now`.
///
/// # Errors
///
/// Failures of the store or the edge table.
pub(crate) fn take(
    store: &Store,
    req: &c7::CardTakeRequest,
    now: UnixTime,
) -> Result<c7::CardTakeResponse, ApiError> {
    let limit = req
        .limit
        .map_or(WINDOW, |l| usize::try_from(l).unwrap_or(MAX_WINDOW))
        .clamp(1, MAX_WINDOW);
    let skip = req.skip.as_deref().unwrap_or_default();
    let next = due(store, req.min_facts, now)?;
    let Some((id, important)) = next.into_iter().find(|(id, _)| !skip.contains(&id.0)) else {
        return Ok(c7::CardTakeResponse { card: None });
    };
    let e = store
        .entity(&id)?
        .ok_or_else(|| StoreError::Corrupt(format!("entity {}: gone", id.0)))?;
    Ok(c7::CardTakeResponse {
        card: Some(card(store, e, important, limit, now)?),
    })
}

/// The live people with a readable fact no check has read who are the owner, close to them ([`CLOSE`])
/// or have at least `min_facts` readable ones, and anyone with two or more places where they live now
/// that were not all compared, in the order they are offered, each with whether they are important.
fn due(store: &Store, min_facts: u64, now: UnixTime) -> Result<Vec<(EntityId, bool)>, StoreError> {
    let sql = format!(
        "SELECT e.id, e.id IN ({IMPORTANT}) AS important, e.id IN ({CLOSE}) AS close,
                count(*) AS readable,
                sum(NOT {CHECKED}) AS fresh,
                sum(f.attribute IS NOT NULL AND instr(?6, char(31) || f.attribute || char(31)) > 0) AS homes,
                sum(f.attribute IS NOT NULL AND instr(?6, char(31) || f.attribute || char(31)) > 0
                    AND NOT {COMPARED}) AS apart
         FROM entities e JOIN facts f ON f.entity = e.id AND {}
         WHERE e.kind = 'person' AND e.merged_into IS NULL
           AND (e.id <> ?4 OR {})
         GROUP BY e.id
         HAVING fresh > 0 AND (e.id = ?4 OR close OR readable >= ?5) OR homes > 1 AND apart > 0
         ORDER BY e.id = ?4 DESC, important DESC, close DESC, fresh DESC, e.id",
        usable(),
        person::SHOWN
    );
    let hidden = person::hidden(store, store::OWNER)?;
    let least = i64::try_from(min_facts).unwrap_or(i64::MAX);
    let dwellings = dwellings(store)?;
    let mut st = store.conn().prepare(&sql)?;
    let rows = st.query_map(
        params![now, now, hidden, store::OWNER, least, dwellings],
        |r| Ok((EntityId(r.get(0)?), r.get(1)?)),
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The card of `e` at `now`: every readable fact with an attribute, the places where they live before
/// the others, then up to `limit` of the facts without one no check has read, as many as fit into a
/// page.
fn card(
    store: &Store,
    e: Entity,
    important: bool,
    limit: usize,
    now: UnixTime,
) -> Result<c7::PersonCard, ApiError> {
    let hidden = person::hidden(store, &e.id.0)?;
    let among = |more: &str| {
        let sql = format!(
            "SELECT f.id FROM facts f WHERE f.entity = ?4 AND {} AND {more} ORDER BY {NEWEST}",
            readable()
        );
        person::ids(store, &sql, params![now, now, hidden, e.id.0])
    };
    let mut core = among("f.attribute IS NOT NULL")?;
    let homes = homes(store, &core)?;
    core.retain(|f| !homes.contains(f));
    core.splice(0..0, homes.iter().cloned());
    let fresh: HashSet<String> = among(&format!("NOT {CHECKED}"))?
        .into_iter()
        .map(|f| f.0)
        .collect();
    let window = among(&format!("f.attribute IS NULL AND NOT {CHECKED}"))?;
    let conflicts = OpenConflicts::read(store)?;
    let mut out = c7::PersonCard {
        owner: e.id.0 == store::OWNER,
        entity: e.id.0,
        name: e.name,
        aliases: Vec::new(),
        important,
        facts: Vec::new(),
        left: 0,
        homes: None,
    };
    let mut room = MAX_PAGE_BYTES - ENVELOPE;
    room = room.saturating_sub(json_len(serde_json::to_vec(&out))?);
    (out.aliases, _) = person::aliases(&mut room, e.aliases)?;
    let mut read = 0;
    for id in core.iter().chain(window.iter().take(limit)) {
        let fact = wired(store, id, !fresh.contains(&id.0), &conflicts)?;
        if !takes(&mut room, serde_json::to_vec(&fact))? {
            break;
        }
        read += usize::from(!fact.checked);
        out.facts.push(fact);
    }
    out.left = fresh.len().saturating_sub(read) as u64;
    let shown = homes.len().min(out.facts.len()).min(HOMES);
    out.homes = (shown > 1).then(|| homes.into_iter().take(shown).map(|f| f.0).collect());
    Ok(out)
}

/// Those of `core`, the facts with an attribute, that tell where the person lives, the ones not
/// compared yet first; none when there are fewer than two or all were compared.
fn homes(store: &Store, core: &[FactId]) -> Result<Vec<FactId>, StoreError> {
    let mut st = store.conn().prepare(&format!(
        "SELECT f.attribute, {COMPARED} FROM facts f WHERE f.id = ?1"
    ))?;
    let (mut apart, mut compared) = (Vec::new(), Vec::new());
    for id in core {
        let (attribute, known): (String, bool) =
            st.query_row([&id.0], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if residence(&attribute) {
            if known { &mut compared } else { &mut apart }.push(id.clone());
        }
    }
    if apart.is_empty() || apart.len() + compared.len() < 2 {
        return Ok(Vec::new());
    }
    apart.extend(compared);
    Ok(apart)
}

/// The fact `id` as a card carries it.
fn wired(
    store: &Store,
    id: &FactId,
    checked: bool,
    conflicts: &OpenConflicts,
) -> Result<c7::CardFact, ApiError> {
    let fact = person::found(store, id)?;
    Ok(c7::CardFact {
        attribute: fact.attribute.clone(),
        said_at: as_f64(stated_at(store, id)?),
        fact: person::wired(store, fact, conflicts)?,
        checked,
    })
}

/// Applies what the check `req` of one card found and marks the facts it read, in one unit of work
/// at `now` (ADR-0202 section 3).
///
/// # Errors
///
/// [`ApiError::Unknown`] for an unknown person, [`ApiError::Invalid`] for a request that breaks a
/// rule of [`c7::CardDoneRequest`]; failures of the store or the edge. Nothing changes then.
pub(crate) fn done(
    store: &mut Store,
    config: EdgeConfig,
    req: &c7::CardDoneRequest,
    now: UnixTime,
) -> Result<c7::CardDoneResponse, ApiError> {
    well_formed(req)?;
    store.atomically(|store| {
        let asked = store.survivor(&EntityId(req.entity.clone()))?;
        let person = asked
            .filter(|e| e.kind == EntityKind::Person)
            .ok_or_else(|| ApiError::Unknown(format!("no person {:?}", req.entity)))?;
        for id in named(req) {
            own(store, &person.id, id)?;
        }
        let mut outcomes = Vec::with_capacity(req.findings.len());
        for finding in &req.findings {
            outcomes.push(settle(store, config, &person.id, finding, &req.judge, now)?);
        }
        let mut st = store
            .conn()
            .prepare("INSERT OR IGNORE INTO card_checked (fact, at, judge) VALUES (?1, ?2, ?3)")?;
        for id in &req.checked {
            st.execute(params![id, now, req.judge])?;
        }
        let mut st = store
            .conn()
            .prepare("INSERT OR IGNORE INTO home_checked (fact, at, judge) VALUES (?1, ?2, ?3)")?;
        for id in req.homes.iter().flatten() {
            if !unpaired(store, id, &outcomes)? {
                st.execute(params![id, now, req.judge])?;
            }
        }
        Ok(c7::CardDoneResponse { outcomes })
    })
}

/// Whether one of `outcomes` left the place of residence `id` open with nothing it was compared to:
/// it changed nothing for want of a current fact, or its dispute ended as the other fact was closed
/// after it. Such a place is compared again with those that stand.
fn unpaired(store: &Store, id: &str, outcomes: &[c7::CardOutcome]) -> Result<bool, StoreError> {
    for outcome in outcomes {
        let other = match &outcome.other {
            Some(other) if outcome.fact == id => other,
            Some(other) if other == id => &outcome.fact,
            _ => continue,
        };
        let gone = || -> Result<bool, StoreError> {
            let other = store.fact(&FactId(other.clone()))?;
            Ok(other.is_none_or(|f| f.superseded_at.is_some()))
        };
        if match outcome.applied {
            c7::ReconcileApplied::Stale => true,
            c7::ReconcileApplied::Contradiction | c7::ReconcileApplied::NotApplied => gone()?,
            c7::ReconcileApplied::Merged | c7::ReconcileApplied::Superseded => false,
        } {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every fact id of `req`.
fn named(req: &c7::CardDoneRequest) -> impl Iterator<Item = &String> {
    let findings = req.findings.iter();
    req.checked
        .iter()
        .chain(req.homes.iter().flatten())
        .chain(findings.flat_map(|f| std::iter::once(&f.fact).chain(f.other.as_ref())))
}

/// Refuses a request that breaks a rule its schema states and its type does not hold.
fn well_formed(req: &c7::CardDoneRequest) -> Result<(), ApiError> {
    let invalid = |why: &str| Err(ApiError::Invalid(why.to_owned()));
    if req.judge.trim().is_empty() || req.judge.chars().count() > MAX_JUDGE {
        return invalid("`judge` holds 1 to 200 characters");
    }
    if req.checked.len() > MAX_CHECKED || req.findings.len() > MAX_FINDINGS {
        return invalid("`checked` holds at most 2000 facts and `findings` at most 500");
    }
    if req.homes.as_ref().is_some_and(|h| h.len() > MAX_HOMES) {
        return invalid("`homes` holds at most 500 facts");
    }
    for f in &req.findings {
        if f.other.is_some() == (f.relation == c7::CardRelation::OtherPerson) {
            return invalid("a finding names `other` unless it is `other_person`");
        }
        if f.other.as_ref() == Some(&f.fact) {
            return invalid("a finding names one fact twice");
        }
        if f.note.trim().is_empty() || f.note.chars().count() > MAX_NOTE {
            return invalid("`note` holds 1 to 500 characters");
        }
    }
    Ok(())
}

/// The stored fact `id`, which must be about `person`.
fn own(store: &Store, person: &EntityId, id: &str) -> Result<Fact, ApiError> {
    store
        .fact(&FactId(id.to_owned()))?
        .filter(|f| f.entity == *person)
        .ok_or_else(|| ApiError::Invalid(format!("{id:?} is no fact of {:?}", person.0)))
}

/// Applies one finding about `person`: a pair as the judge's verdict, and a question when it stays
/// open.
fn settle(
    store: &mut Store,
    config: EdgeConfig,
    person: &EntityId,
    f: &c7::CardFinding,
    judge: &str,
    now: UnixTime,
) -> Result<c7::CardOutcome, ApiError> {
    let fact = own(store, person, &f.fact)?;
    let mut out = c7::CardOutcome {
        fact: f.fact.clone(),
        other: f.other.clone(),
        applied: c7::ReconcileApplied::NotApplied,
        change_id: None,
        question_id: None,
    };
    let relation = match f.relation {
        c7::CardRelation::Duplicate => c7::ReconcileRelation::Duplicate,
        c7::CardRelation::Supersedes => c7::ReconcileRelation::Supersedes,
        c7::CardRelation::Contradiction => c7::ReconcileRelation::Contradiction,
        c7::CardRelation::OtherPerson => {
            if fact.superseded_at.is_some() {
                out.applied = c7::ReconcileApplied::Stale;
            } else {
                out.question_id = Some(ask(store.conn(), person, f, None, now)?);
            }
            return Ok(out);
        }
    };
    let verdict = c7::ReconcileVerdict {
        hint: f.other.clone().unwrap_or_default(),
        relation,
        note: Some(f.note.clone()),
    };
    let takes_back = statements::takes_back(store, &fact)?;
    let candidate = serde_json::to_string(&candidate(&fact, takes_back))
        .map_err(|e| StoreError::Invalid(format!("candidate does not serialize: {e}")))?;
    let mut edge = Edge::new(store, config);
    let paired = judge::apply_pair(&mut edge, &fact, &candidate, &verdict, judge, now)?;
    out.applied = paired.applied;
    out.change_id = paired.change.map(i64::unsigned_abs);
    if let Some(proposal) = paired.disputed {
        out.question_id = Some(ask(store.conn(), person, f, Some(proposal), now)?);
    }
    Ok(out)
}

/// Keeps the finding `f` as a question about `person` with its digest item; the question's id, that
/// of the open one when the same is asked already.
fn ask(
    c: &Connection,
    person: &EntityId,
    f: &c7::CardFinding,
    proposal: Option<i64>,
    now: UnixTime,
) -> Result<u64, StoreError> {
    let relation = if proposal.is_some() {
        c7::CardRelation::Contradiction
    } else {
        f.relation
    };
    let sql = format!(
        "SELECT q.id FROM card_question q WHERE {OPEN} AND q.proposal IS ?1
           AND (q.proposal IS NOT NULL OR q.fact = ?2)"
    );
    let asked: Option<i64> = c
        .query_row(&sql, params![proposal, f.fact], |r| r.get(0))
        .optional()?;
    if let Some(id) = asked {
        return Ok(id.unsigned_abs());
    }
    c.execute(
        "INSERT INTO card_question (entity, fact, other, relation, note, proposal, asked_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            person.0,
            f.fact,
            f.other,
            relation.as_str(),
            f.note,
            proposal,
            now
        ],
    )?;
    Ok(c.last_insert_rowid().unsigned_abs())
}

/// The candidate a digest item of the stored `fact` carries, marked when it `takes_back` something. A
/// card holds no secret fact.
fn candidate(fact: &Fact, takes_back: bool) -> c7::ProposeRequest {
    c7::ProposeRequest {
        fact: fact.text.clone(),
        entity: Some(fact.entity.0.clone()),
        source_ref: fact.provenance.source_ref.clone(),
        valid_from: Some(as_f64(fact.valid_from)),
        kind: Some(c7::EntityKind::Person),
        domain: fact.domain.clone(),
        attribute: fact.attribute.clone(),
        valid_to: fact.valid_to.map(as_f64),
        source_kind: Some(wire_source(fact.provenance.kind)),
        observed_at: Some(as_f64(fact.provenance.observed_at)),
        confidence: None,
        ttl_kind: None,
        secret_ref: None,
        private: (fact.sensitivity == crate::model::Sensitivity::Private).then_some(true),
        pin: None,
        identifiers: None,
        takes_back: takes_back.then_some(true),
    }
}

/// A row of `card_question`.
struct Question {
    id: i64,
    entity: String,
    fact: FactId,
    other: Option<FactId>,
    relation: c7::CardRelation,
    note: String,
    proposal: Option<i64>,
    asked_at: UnixTime,
}

/// The open questions `more` selects, in its order; `?1` is the owner.
fn questions(c: &Connection, more: &str) -> Result<Vec<Question>, StoreError> {
    let sql = format!(
        "SELECT q.id, coalesce(e.merged_into, e.id) AS about, q.fact, q.other, q.relation, q.note,
                q.proposal, q.asked_at
         FROM card_question q JOIN entities e ON e.id = q.entity
         WHERE {OPEN} AND {more}"
    );
    let mut st = c.prepare(&sql)?;
    let rows = st.query_map([store::OWNER], |r| {
        let relation: String = r.get(4)?;
        Ok(Question {
            id: r.get(0)?,
            entity: r.get(1)?,
            fact: FactId(r.get(2)?),
            other: r.get::<_, Option<String>>(3)?.map(FactId),
            relation: if relation == c7::CardRelation::OtherPerson.as_str() {
                c7::CardRelation::OtherPerson
            } else {
                c7::CardRelation::Contradiction
            },
            note: r.get(5)?,
            proposal: r.get(6)?,
            asked_at: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The question to ask the owner next: the oldest about the owner, else about a close one ([`CLOSE`]).
///
/// # Errors
///
/// Failures of the store or the edge table.
pub(crate) fn question(store: &Store) -> Result<c7::CardQuestionResponse, ApiError> {
    let open = questions(
        store.conn(),
        &format!("(about = ?1 OR about IN ({CLOSE})) AND {ASKED} ORDER BY about = ?1 DESC, q.id"),
    )?;
    let count = open.len() as u64;
    let Some(q) = open.into_iter().next() else {
        return Ok(c7::CardQuestionResponse {
            question: None,
            open: 0,
        });
    };
    let name = store
        .entity(&EntityId(q.entity.clone()))?
        .map_or_else(|| q.entity.clone(), |e| e.name);
    let conflicts = OpenConflicts::read(store)?;
    let second = match &q.other {
        Some(id) => Some(wired(store, id, true, &conflicts)?),
        None => None,
    };
    Ok(c7::CardQuestionResponse {
        question: Some(c7::CardQuestion {
            question_id: q.id.unsigned_abs(),
            entity: q.entity,
            name,
            relation: q.relation,
            note: q.note,
            first: wired(store, &q.fact, true, &conflicts)?,
            second,
            asked_at: as_f64(q.asked_at),
        }),
        open: count,
    })
}

/// Closes a question by the owner's answer at `now` in one unit of work (ADR-0202 section 4).
///
/// # Errors
///
/// [`ApiError::Unknown`] for a question that is not open, [`ApiError::Invalid`] for an answer it
/// does not take or a move the split refuses; failures of the store or the edge. Nothing changes
/// then.
pub(crate) fn answer(
    store: &mut Store,
    config: EdgeConfig,
    req: &c7::CardAnswerRequest,
    into: Option<SplitInto>,
    now: UnixTime,
) -> Result<c7::CardAnswerResponse, ApiError> {
    let id = i64::try_from(req.question_id).unwrap_or(i64::MAX);
    if into.is_some() != (req.answer == c7::CardAnswerKind::Move) {
        return Err(ApiError::Invalid("`into` goes with `move` alone".into()));
    }
    store.atomically(|store| {
        let q = questions(store.conn(), &format!("?1 = ?1 AND q.id = {id}"))?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::Unknown(format!("no open question {}", req.question_id)))?;
        let mut split_id = None;
        match (req.answer, q.proposal) {
            (c7::CardAnswerKind::First | c7::CardAnswerKind::Second, Some(proposal)) => {
                let first = req.answer == c7::CardAnswerKind::First;
                let stands = if first {
                    Some(&q.fact)
                } else {
                    q.other.as_ref()
                };
                let written: String = store.conn().query_row(
                    "SELECT fact_id FROM edge_proposal WHERE id = ?1",
                    [proposal],
                    |r| r.get(0),
                )?;
                let action = if stands.is_some_and(|f| f.0 == written) {
                    c7::ResolveAction::Accept
                } else {
                    c7::ResolveAction::Reject
                };
                Edge::new(store, config).resolve(
                    &proposal_name(proposal),
                    action,
                    None,
                    None,
                    now,
                )?;
            }
            (c7::CardAnswerKind::First | c7::CardAnswerKind::Second, None) => {
                return Err(ApiError::Invalid(
                    "a question about whose fact it is takes `both` or `move`".into(),
                ));
            }
            (c7::CardAnswerKind::Both, proposal) => withdraw(store, proposal, now)?,
            (c7::CardAnswerKind::Move, proposal) => {
                withdraw(store, proposal, now)?;
                split_id = Some(split(store, &q, into, now)?);
            }
        }
        store.conn().execute(
            "UPDATE card_question SET closed_at = max(?2, asked_at), answer = ?3 WHERE id = ?1",
            params![q.id, now, req.answer.as_str()],
        )?;
        Ok(c7::CardAnswerResponse {
            question_id: req.question_id,
            split_id,
        })
    })
}

/// Moves the first fact of `q` to `into`, as the owner said; the split's id.
fn split(
    store: &mut Store,
    q: &Question,
    into: Option<SplitInto>,
    now: UnixTime,
) -> Result<u64, ApiError> {
    let into = into.ok_or_else(|| ApiError::Invalid("`move` needs `into`".into()))?;
    let fact = person::found(store, &q.fact)?;
    let order = SplitOrder {
        entity: fact.entity,
        facts: vec![q.fact.clone()],
        into,
        by: BY_OWNER.to_owned(),
        reason: Some(q.note.clone()),
    };
    let split = store
        .split(&order, now)
        .map_err(crate::api::store_refusal)?;
    Ok(split.id.unsigned_abs())
}

/// Undoes the change behind the digest item `proposal`, which keeps its pair apart from the judge.
fn withdraw(store: &mut Store, proposal: Option<i64>, now: UnixTime) -> Result<(), ApiError> {
    let Some(proposal) = proposal else {
        return Ok(());
    };
    let change: i64 = store.conn().query_row(
        "SELECT id FROM reconcile_judgement WHERE proposal = ?1 AND applied = 'contradiction'",
        [proposal],
        |r| r.get(0),
    )?;
    judge::undo(store, change.unsigned_abs(), now)?;
    Ok(())
}
