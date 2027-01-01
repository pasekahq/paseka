//! The garden's side of the night's judge (ADR-0096): the facts waiting with their hints for
//! `reconcile_take`, the verdicts `reconcile_done` applies silently and records, the changes
//! `reconcile_review` lists and `reconcile_undo` reverses, the open judged contradictions a
//! `search` marks, and the anonymous counters of `health`. The garden calls no model: the judge
//! runs in `paseka-engine night`.

use std::collections::{HashMap, HashSet};
use std::fmt;

use rusqlite::{Connection, OptionalExtension, params};

use crate::edge::{Edge, EdgeConfig, EdgeError, bump, source_rank, stated_at};
use crate::model::{Entity, EntityId, Fact, FactId, SourceKind, UnixTime};
use crate::search::Basis;
use crate::statements;
use crate::store::{
    LinkReason, Store, StoreError, add_sources, both_births, link, overlap, source_kind_str, unlink,
};
use crate::wire::c7;

/// Upper bounds in seconds of the buckets of the time from a fact's recording to its judgement;
/// a last bucket holds the rest (ADR-0096 section 5).
pub const LATENCY_BUCKETS: [UnixTime; 5] = [3_600, 21_600, 86_400, 259_200, 604_800];

const DAY: UnixTime = 86_400;

/// A fact waiting for the judge with its hints, as [`waiting`] reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    /// Its place in the queue.
    pub seq: i64,
    /// The new fact.
    pub fact: Fact,
    /// Its entity.
    pub entity: Entity,
    /// Its hints, nearest first; a hint no longer current is left out.
    pub hints: Vec<Fact>,
    /// How they were ranked.
    pub basis: Basis,
    /// The embedder's model of dense hints.
    pub model: Option<String>,
    /// Whether it was proposed as taking back something held or said before.
    pub takes_back: bool,
}

/// The other fact of an open judged contradiction and the judge's reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The other fact.
    pub other: FactId,
    /// The judge's one-line reason.
    pub note: Option<String>,
}

/// Why `reconcile_done` or `reconcile_undo` refused a request before changing anything.
#[derive(Debug)]
pub enum Refused {
    /// A fact that neither waits with hints nor was judged, or an unknown change, entity or merge.
    NotFound(String),
    /// The request breaks a rule; the text says which.
    Invalid(String),
    /// The store or the edge failed.
    Edge(EdgeError),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(s) | Self::Invalid(s) => f.write_str(s),
            Self::Edge(e) => write!(f, "{e}"),
        }
    }
}

impl From<EdgeError> for Refused {
    fn from(e: EdgeError) -> Self {
        Self::Edge(e)
    }
}

impl From<StoreError> for Refused {
    fn from(e: StoreError) -> Self {
        Self::Edge(e.into())
    }
}

impl From<rusqlite::Error> for Refused {
    fn from(e: rusqlite::Error) -> Self {
        Self::Edge(e.into())
    }
}

/// Most facts [`hint_lexically`] hints in one `reconcile_take`; the night's next page takes
/// the rest.
pub const LEXICAL_PER_TAKE: usize = 500;

/// Gives lexical hints ([`Edge::hint`] without a model) to the waiting facts that get them at
/// `now` ([`Edge::lexical_waiting`] under `all` and `ready`), at most [`LEXICAL_PER_TAKE`], each
/// in its own unit of work; how many. The night's take runs it, so the daemon's worker does no
/// work for facts the dense side cannot hint, and a garden without an embedder idles as before
/// (ADR-0096 section 1).
///
/// # Errors
///
/// Failures of the store or the edge tables; the facts hinted before stay hinted.
pub fn hint_lexically(
    store: &mut Store,
    config: EdgeConfig,
    all: bool,
    ready: Option<&str>,
    now: UnixTime,
) -> Result<usize, EdgeError> {
    for n in 0..LEXICAL_PER_TAKE {
        let mut edge = Edge::new(store, config);
        let Some(fact) = edge.lexical_waiting(all, ready, now)? else {
            return Ok(n);
        };
        edge.hint(&fact, None, now)?;
    }
    Ok(LEXICAL_PER_TAKE)
}

/// Hints again, dense under the ready helper's model `ready` when the fact has a vector of it,
/// the hinted facts the judge has nothing left to compare with, at most [`LEXICAL_PER_TAKE`]:
/// those none of whose hints is current any more, which get new ones or leave the queue, and
/// those no longer current, which leave it. No reader sees a fact while it waits, so one the
/// judge is never offered would stay hidden.
///
/// # Errors
///
/// Failures of the store or the edge tables; the facts hinted before stay hinted.
pub fn hint_again(
    store: &mut Store,
    config: EdgeConfig,
    ready: Option<&str>,
    now: UnixTime,
) -> Result<(), EdgeError> {
    let stale: Vec<FactId> = store
        .conn()
        .prepare(
            "SELECT q.fact FROM reconcile_queue q JOIN facts f ON f.id = q.fact
             WHERE q.state = 'hinted' AND (f.superseded_at IS NOT NULL OR NOT EXISTS (
                SELECT 1 FROM reconcile_hint h JOIN facts e ON e.id = h.hint
                WHERE h.fact = q.fact AND e.superseded_at IS NULL))
             ORDER BY q.rowid LIMIT ?1",
        )?
        .query_map([i64::try_from(LEXICAL_PER_TAKE).unwrap_or(i64::MAX)], |r| {
            r.get(0).map(FactId)
        })?
        .collect::<Result<_, _>>()?;
    for fact in &stale {
        store.atomically(|store| {
            let c = store.conn();
            c.execute("DELETE FROM reconcile_hint WHERE fact = ?1", [&fact.0])?;
            c.execute(
                "UPDATE reconcile_queue SET state = 'waiting' WHERE fact = ?1",
                [&fact.0],
            )?;
            Ok::<_, EdgeError>(())
        })?;
        Edge::new(store, config).hint(fact, ready, now)?;
    }
    Ok(())
}

/// Up to `limit` facts waiting for the judge with their hints after queue place `after`, in
/// queue order. A fact no longer current, or with no hint current any more, is skipped: the next
/// take hints it again ([`hint_again`]), and a `reconcile_done` before that settles it as stale.
/// Reads only.
///
/// # Errors
///
/// Failures of the store.
pub fn waiting(store: &Store, after: i64, limit: usize) -> Result<Vec<Waiting>, EdgeError> {
    let rows: Vec<(i64, String)> = store
        .conn()
        .prepare(
            "SELECT rowid, fact FROM reconcile_queue
             WHERE state = 'hinted' AND rowid > ?1
             ORDER BY rowid LIMIT ?2",
        )?
        .query_map(
            params![after, i64::try_from(limit).unwrap_or(i64::MAX)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (seq, id) in rows {
        let fact = store
            .fact(&FactId(id.clone()))?
            .ok_or_else(|| EdgeError::Corrupt(id.clone()))?;
        let entity = store
            .entity(&fact.entity)?
            .ok_or_else(|| EdgeError::Corrupt(id.clone()))?;
        let (hints, basis, model) = hints_of(store.conn(), &fact.id)?;
        let mut current = Vec::with_capacity(hints.len());
        for h in hints {
            if let Some(f) = store.fact(&h)?.filter(|f| f.superseded_at.is_none()) {
                current.push(f);
            }
        }
        if fact.superseded_at.is_some() || current.is_empty() {
            continue;
        }
        let takes_back = statements::takes_back(store, &fact)?;
        out.push(Waiting {
            seq,
            fact,
            entity,
            hints: current,
            basis,
            model,
            takes_back,
        });
    }
    Ok(out)
}

/// The hints of `fact`, best first, with their basis and model.
fn hints_of(
    c: &Connection,
    fact: &FactId,
) -> Result<(Vec<FactId>, Basis, Option<String>), EdgeError> {
    let rows: Vec<(String, String, Option<String>)> = c
        .prepare("SELECT hint, basis, model FROM reconcile_hint WHERE fact = ?1 ORDER BY rank")?
        .query_map([&fact.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let basis = match rows.first().map(|r| r.1.as_str()) {
        Some("dense") => Basis::Dense,
        _ => Basis::Lexical,
    };
    let model = rows.first().and_then(|r| r.2.clone());
    Ok((
        rows.into_iter().map(|r| FactId(r.0)).collect(),
        basis,
        model,
    ))
}

/// Checks a `reconcile_done` request before any item is applied: every fact waits with hints
/// or was judged, no fact is named twice, and every verdict of a waiting fact names one of its
/// hints, at most once.
///
/// # Errors
///
/// [`Refused`].
pub fn check(store: &Store, items: &[c7::ReconcileJudged]) -> Result<(), Refused> {
    let mut seen = HashSet::new();
    for item in items {
        if !seen.insert(item.fact_id.as_str()) {
            return Err(Refused::Invalid(format!(
                "fact {:?} is named twice",
                item.fact_id
            )));
        }
        let id = FactId(item.fact_id.clone());
        if judged(store.conn(), &id)? {
            continue;
        }
        let hinted: bool = store
            .conn()
            .prepare("SELECT 1 FROM reconcile_queue WHERE fact = ?1 AND state = 'hinted'")?
            .exists([&id.0])?;
        if !hinted {
            return Err(Refused::NotFound(format!(
                "fact {:?} neither waits with hints nor was judged",
                item.fact_id
            )));
        }
        let (hints, ..) = hints_of(store.conn(), &id)?;
        let mut named = HashSet::new();
        for v in &item.verdicts {
            if !hints.iter().any(|h| h.0 == v.hint) || !named.insert(v.hint.as_str()) {
                return Err(Refused::Invalid(format!(
                    "{:?} is not a hint of fact {:?}, or has two verdicts",
                    v.hint, item.fact_id
                )));
            }
        }
    }
    Ok(())
}

fn judged(c: &Connection, id: &FactId) -> Result<bool, rusqlite::Error> {
    c.prepare("SELECT 1 FROM reconcile_judged WHERE fact = ?1")?
        .exists([&id.0])
}

/// The note of a `duplicate` or `supersedes` verdict on a pair of different visibility, which
/// links the two instead of applying (ADR-0181 section 6).
pub const LINKED: &str = "different visibility: linked";

/// The outcomes stored for the judged fact `id`, in the order they were applied.
fn stored(c: &Connection, id: &FactId) -> Result<c7::ReconcileDoneItem, EdgeError> {
    let rows: Vec<(String, String, String, i64, Option<String>)> = c
        .prepare(
            "SELECT hint, relation, applied, id, note FROM reconcile_judgement WHERE fact = ?1
             ORDER BY id",
        )?
        .query_map([&id.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut outcomes = Vec::with_capacity(rows.len());
    for (hint, relation, applied, change, note) in rows {
        let relation = relation_of(&relation).ok_or_else(|| EdgeError::Corrupt(id.0.clone()))?;
        let applied = applied_of(&applied).ok_or_else(|| EdgeError::Corrupt(id.0.clone()))?;
        let linked = applied == c7::ReconcileApplied::NotApplied && note.as_deref() == Some(LINKED);
        outcomes.push(c7::ReconcileOutcome {
            hint,
            relation,
            applied,
            change_id: is_change(applied, linked).then(|| change.unsigned_abs()),
        });
    }
    Ok(c7::ReconcileDoneItem {
        fact_id: id.0.clone(),
        outcomes,
    })
}

fn relation_of(s: &str) -> Option<c7::ReconcileRelation> {
    [
        c7::ReconcileRelation::Duplicate,
        c7::ReconcileRelation::Supersedes,
        c7::ReconcileRelation::Contradiction,
    ]
    .into_iter()
    .find(|r| r.as_str() == s)
}

fn applied_of(s: &str) -> Option<c7::ReconcileApplied> {
    [
        c7::ReconcileApplied::Merged,
        c7::ReconcileApplied::Superseded,
        c7::ReconcileApplied::Contradiction,
        c7::ReconcileApplied::NotApplied,
        c7::ReconcileApplied::Stale,
    ]
    .into_iter()
    .find(|r| r.as_str() == s)
}

/// Whether a verdict that applied `a`, or `linked` its pair, is a change `reconcile_undo`
/// reverses.
fn is_change(a: c7::ReconcileApplied, linked: bool) -> bool {
    linked
        || matches!(
            a,
            c7::ReconcileApplied::Merged
                | c7::ReconcileApplied::Superseded
                | c7::ReconcileApplied::Contradiction
        )
}

/// Precedence of a relation inside one item: contradictions, then supersedes, then duplicates.
fn precedence(r: c7::ReconcileRelation) -> u8 {
    match r {
        c7::ReconcileRelation::Contradiction => 0,
        c7::ReconcileRelation::Supersedes => 1,
        c7::ReconcileRelation::Duplicate => 2,
    }
}

/// Applies the judge `judge`'s verdicts on one fact at `now` in one unit of work (ADR-0096
/// section 2), after [`check`]: every contradiction is recorded as an open digest item; only
/// without one are the supersedes applied, by source rank, for a later dated `raw` or `owner`
/// fact over an open-ended earlier one, or for a fact told later over one that was still ahead
/// (one the rule forbids is recorded as a contradiction); only without either is the first
/// duplicate, by hint rank, applied, which retracts the new fact in favour of the earlier one,
/// adds its sources and a proof to it, unless the new fact names a day that was still ahead and
/// the earlier one names another day. A supersede or duplicate of a pair of different visibility
/// ([`Store::same_visibility`]) links the two instead and is `not_applied` with the note [`LINKED`], a change. A verdict whose hint or new
/// fact is no longer current is `stale`, and one another verdict took precedence over
/// `not_applied`.
/// Every verdict is a row of `reconcile_judgement`, the fact leaves the queue, and the counters
/// move. A fact judged before answers its stored outcomes and changes nothing.
///
/// # Errors
///
/// Failures of the store or the edge tables; the item then changes nothing.
pub fn apply(
    store: &mut Store,
    config: EdgeConfig,
    item: &c7::ReconcileJudged,
    judge: &str,
    now: UnixTime,
) -> Result<c7::ReconcileDoneItem, EdgeError> {
    let id = FactId(item.fact_id.clone());
    store.atomically(|store| {
        if judged(store.conn(), &id)? {
            return stored(store.conn(), &id);
        }
        let (hints, basis, model) = hints_of(store.conn(), &id)?;
        let candidate: String = store.conn().query_row(
            "SELECT candidate FROM reconcile_queue WHERE fact = ?1",
            [&id.0],
            |r| r.get(0),
        )?;
        let fact = store
            .fact(&id)?
            .ok_or_else(|| EdgeError::Corrupt(id.0.clone()))?;
        let rank = |h: &str| hints.iter().position(|x| x.0 == h).unwrap_or(usize::MAX);
        let mut verdicts: Vec<&c7::ReconcileVerdict> = item.verdicts.iter().collect();
        let order = |v: &c7::ReconcileVerdict| (precedence(v.relation), rank(&v.hint));
        crate::sort::sort_by(&mut verdicts, |a, b| order(a).cmp(&order(b)));
        let mut kept: HashSet<String> = HashSet::new();
        for v in &verdicts {
            if kept_pair(store.conn(), &id, &FactId(v.hint.clone()))? {
                kept.insert(v.hint.clone());
            }
        }
        let mut edge = Edge::new(store, config);
        let mut done = Applied::default();
        let mut outcomes = Vec::with_capacity(verdicts.len());
        for v in verdicts {
            let did = if kept.contains(&v.hint) {
                Did::of(c7::ReconcileApplied::NotApplied, None)
            } else {
                done.apply(&mut edge, &fact, &candidate, v, now)?
            };
            let linked_verdict;
            let v = if did.linked {
                linked_verdict = c7::ReconcileVerdict {
                    note: Some(LINKED.to_owned()),
                    ..v.clone()
                };
                &linked_verdict
            } else {
                v
            };
            let change = record(
                edge.store().conn(),
                &Judged {
                    fact: &fact,
                    judge,
                    basis,
                    model: model.as_deref(),
                    now,
                },
                v,
                &did,
            )?;
            let applied = did.applied;
            outcomes.push(c7::ReconcileOutcome {
                hint: v.hint.clone(),
                relation: v.relation,
                applied,
                change_id: is_change(applied, did.linked).then(|| change.unsigned_abs()),
            });
        }
        settle(
            edge.store().conn(),
            &fact,
            judge,
            basis,
            hints.len().saturating_sub(item.verdicts.len()),
            now,
        )?;
        Ok(c7::ReconcileDoneItem {
            fact_id: id.0.clone(),
            outcomes,
        })
    })
}

/// What one verdict did.
struct Did {
    applied: c7::ReconcileApplied,
    /// The digest item of a contradiction, the proof of a merge.
    proposal: Option<i64>,
    /// The fact that stands took the pin of the retracted one.
    pinned: bool,
    /// The pair is linked instead, for its different visibility.
    linked: bool,
}

impl Did {
    fn of(applied: c7::ReconcileApplied, proposal: Option<i64>) -> Self {
        Self {
            applied,
            proposal,
            pinned: false,
            linked: false,
        }
    }

    fn pinned(self, pinned: bool) -> Self {
        Self { pinned, ..self }
    }

    fn linked() -> Self {
        Self {
            applied: c7::ReconcileApplied::NotApplied,
            proposal: None,
            pinned: false,
            linked: true,
        }
    }
}

/// What [`apply_pair`] did with one verdict.
pub(crate) struct Paired {
    /// The outcome.
    pub(crate) applied: c7::ReconcileApplied,
    /// The change [`undo`] reverses, if there is one.
    pub(crate) change: Option<i64>,
    /// The open digest item of the pair when it stays disputed.
    pub(crate) disputed: Option<i64>,
}

/// Applies the verdict `v` of `judge` on two current facts that need not wait for the judge
/// (ADR-0202 section 3), by the rules of [`apply`] and with the same record. A pair kept apart is
/// `not_applied`, and one already in an open digest item gets no second one.
///
/// # Errors
///
/// Failures of the store or the edge tables.
pub(crate) fn apply_pair(
    edge: &mut Edge<'_>,
    fact: &Fact,
    candidate: &str,
    v: &c7::ReconcileVerdict,
    judge: &str,
    now: UnixTime,
) -> Result<Paired, EdgeError> {
    let hint = FactId(v.hint.clone());
    let conn = edge.store().conn();
    let nothing = |disputed| Paired {
        applied: c7::ReconcileApplied::NotApplied,
        change: None,
        disputed,
    };
    if kept_pair(conn, &fact.id, &hint)? {
        return Ok(nothing(None));
    }
    let open: Option<i64> = conn
        .query_row(
            "SELECT p.id FROM edge_proposal p JOIN reconcile_judgement j ON j.proposal = p.id
             WHERE p.status = 'queued' AND p.reason = 'contradiction'
               AND ((p.fact_id = ?1 AND p.conflicts_with = ?2)
                 OR (p.fact_id = ?2 AND p.conflicts_with = ?1)) LIMIT 1",
            [&fact.id.0, &hint.0],
            |r| r.get(0),
        )
        .optional()?;
    if open.is_some() {
        return Ok(nothing(open));
    }
    let mut applied = Applied {
        rests: Rests::Sources,
        ..Applied::default()
    };
    let did = applied.apply(edge, fact, candidate, v, now)?;
    let linked = c7::ReconcileVerdict {
        note: Some(LINKED.to_owned()),
        ..v.clone()
    };
    let judged = Judged {
        fact,
        judge,
        basis: Basis::Lexical,
        model: None,
        now,
    };
    let v = if did.linked { &linked } else { v };
    let change = record(edge.store().conn(), &judged, v, &did)?;
    Ok(Paired {
        applied: did.applied,
        change: is_change(did.applied, did.linked).then_some(change),
        disputed: (did.applied == c7::ReconcileApplied::Contradiction)
            .then_some(did.proposal)
            .flatten(),
    })
}

/// What the verdicts of one fact applied so far.
#[derive(Default)]
struct Applied {
    disputed: bool,
    superseded: bool,
    merged: bool,
    /// What a supersede rests on.
    rests: Rests,
}

/// What lets a supersede stand.
#[derive(Default, Clone, Copy, PartialEq)]
enum Rests {
    /// The rank and the dates of the facts ([`supersedes`]).
    #[default]
    Rank,
    /// Their sources, which were read, so [`said_later`] is enough too.
    Sources,
}

impl Applied {
    /// Applies verdict `v` on the new `fact` (queued with `candidate`) at `now` after the ones
    /// before it, by the precedence of [`apply`]. Neither of the two is a proof of the other when one
    /// takes something back, nor when the new fact names a day that was still ahead and the hint
    /// another one ([`other_day`]): a merge would lose the new fact's day.
    fn apply(
        &mut self,
        edge: &mut Edge<'_>,
        fact: &Fact,
        candidate: &str,
        v: &c7::ReconcileVerdict,
        now: UnixTime,
    ) -> Result<Did, EdgeError> {
        let id = &fact.id;
        let hint_id = FactId(v.hint.clone());
        let hint = edge
            .store()
            .fact(&hint_id)?
            .filter(|h| h.superseded_at.is_none());
        let new_current = edge
            .store()
            .fact(id)?
            .is_some_and(|f| f.superseded_at.is_none());
        let Some(hint) = hint.filter(|_| new_current) else {
            return Ok(Did::of(c7::ReconcileApplied::Stale, None));
        };
        if v.relation == c7::ReconcileRelation::Duplicate
            && (statements::takes_back(edge.store(), fact)?
                || statements::takes_back(edge.store(), &hint)?
                || other_day(
                    edge.store(),
                    began(edge.store(), fact)?,
                    fact.provenance.observed_at,
                    &hint,
                )?)
        {
            return Ok(Did::of(c7::ReconcileApplied::NotApplied, None));
        }
        let apart = match v.relation {
            c7::ReconcileRelation::Contradiction => false,
            c7::ReconcileRelation::Supersedes => !self.disputed,
            c7::ReconcileRelation::Duplicate => !(self.disputed || self.superseded || self.merged),
        } && !edge.store().same_visibility(id, &hint_id)?;
        if apart {
            let reason = match v.relation {
                c7::ReconcileRelation::Supersedes => LinkReason::Supersedes,
                _ => LinkReason::Duplicate,
            };
            link(edge.store().conn(), id, &hint_id, reason, now)?;
            return Ok(Did::linked());
        }
        Ok(match v.relation {
            c7::ReconcileRelation::Contradiction => {
                self.disputed = true;
                let row = dispute(edge, candidate, id, &hint_id, now)?;
                Did::of(c7::ReconcileApplied::Contradiction, Some(row))
            }
            c7::ReconcileRelation::Supersedes if self.disputed => {
                Did::of(c7::ReconcileApplied::NotApplied, None)
            }
            c7::ReconcileRelation::Supersedes => {
                self.supersede(edge, fact, candidate, &hint, now)?
            }
            c7::ReconcileRelation::Duplicate if self.disputed || self.superseded || self.merged => {
                Did::of(c7::ReconcileApplied::NotApplied, None)
            }
            c7::ReconcileRelation::Duplicate => {
                edge.retract(id, &hint_id, false, now)?;
                let pinned = edge.carry_pin(id, &hint_id)?;
                add_sources(edge.store().conn(), &hint_id, id)?;
                self.merged = true;
                let row = proof(edge, &hint_id, fact, now)?;
                Did::of(c7::ReconcileApplied::Merged, Some(row)).pinned(pinned)
            }
        })
    }

    /// Applies the verdict that the new `fact` supersedes `hint`, or records it as a contradiction
    /// where no rule lets it. A part an earlier supersede kept is weighed by the start of its
    /// statement, and one that begins once `fact` is over stays as it is.
    fn supersede(
        &mut self,
        edge: &mut Edge<'_>,
        fact: &Fact,
        candidate: &str,
        hint: &Fact,
        now: UnixTime,
    ) -> Result<Did, EdgeError> {
        let since = began(edge.store(), hint)?;
        let ahead = ahead(edge.store(), fact, hint)?;
        let after = fact.valid_to.is_some_and(|end| end <= hint.valid_from);
        if after && since < hint.valid_from && !ahead {
            return Ok(Did::of(c7::ReconcileApplied::NotApplied, None));
        }
        let stated = Fact {
            valid_from: since,
            ..hint.clone()
        };
        if supersedes(fact, &stated)
            || (ahead && replans(edge.store(), fact, hint)?)
            || (self.rests == Rests::Sources && said_later(fact, &stated))
        {
            // Nothing a plan says ever held, so no part of it stays believed.
            edge.retract(&hint.id, &fact.id, !ahead, now)?;
            let pinned = edge.carry_pin(&hint.id, &fact.id)?;
            self.superseded = true;
            Ok(Did::of(c7::ReconcileApplied::Superseded, None).pinned(pinned))
        } else {
            self.disputed = true;
            let row = dispute(edge, candidate, &fact.id, &hint.id, now)?;
            Ok(Did::of(c7::ReconcileApplied::Contradiction, Some(row)))
        }
    }
}

/// The supersede rule of a judge's verdict (ADR-0096 section 2): `new` wins over an `old` it
/// [`outranks`], and a later dated `new` from a trusted source (rank at least `raw`) wins over an
/// open-ended `old` whatever its rank, since a present-tense statement goes stale; a birth date
/// does not.
fn supersedes(new: &Fact, old: &Fact) -> bool {
    outranks(new, old)
        || (source_rank(new.provenance.kind) >= source_rank(SourceKind::Raw)
            && new.valid_from > old.valid_from
            && old.valid_to.is_none()
            && !both_births(new, old))
}

/// When the statement that `f` or the version it was copied from first made began: before `f` does
/// when an earlier supersede kept only a later part of it.
fn began(store: &Store, f: &Fact) -> Result<UnixTime, StoreError> {
    let line = store.lineage(&f.id)?;
    Ok(line.last().map_or(f.valid_from, |first| first.valid_from))
}

/// Whether a statement that holds from `from` names a day that was still ahead when it was `told`,
/// and `old` names another one: an event that was moved or happens again. A fact without a day of
/// its own begins when it was told, or at 00:00 UTC of that day, so the new one loses no day then;
/// `old` names none when it begins at the moment it was told, and may name one at 00:00 UTC before
/// it.
pub(crate) fn other_day(
    store: &Store,
    from: UnixTime,
    told: UnixTime,
    old: &Fact,
) -> Result<bool, StoreError> {
    let (began, old_told) = (began(store, old)?, old.provenance.observed_at);
    let named = began > old_told || (began < old_told && began % DAY == 0);
    Ok(from > told && named && from.div_euclid(DAY) != began.div_euclid(DAY))
}

/// Whether the statement of `old` [`began`] after `new` does and was still ahead when `new` was
/// told: a plan that `new` moves to an earlier day or cancels.
pub(crate) fn ahead(store: &Store, new: &Fact, old: &Fact) -> Result<bool, StoreError> {
    Ok(began(store, old)? > new.valid_from.max(new.provenance.observed_at))
}

/// Whether `new` replaces the plan `old` ([`ahead`]), although the earlier `valid_from` loses by
/// the rank order: its source ranks no lower, and none has stated `old` since `new` was told.
fn replans(store: &Store, new: &Fact, old: &Fact) -> Result<bool, EdgeError> {
    let trusted = source_rank(new.provenance.kind) >= source_rank(old.provenance.kind);
    Ok(trusted && stated_at(store, &old.id)? <= new.provenance.observed_at)
}

/// Whether `new` may supersede `old` by its date alone, once the check of a card has read what the
/// sources of both say (ADR-0202 section 3): it was observed later and holds from no earlier, and
/// `old` is not the owner's own word, which only their later word replaces.
fn said_later(new: &Fact, old: &Fact) -> bool {
    source_rank(old.provenance.kind) < source_rank(SourceKind::Owner)
        && new.provenance.observed_at > old.provenance.observed_at
        && new.valid_from >= old.valid_from
}

/// The rank order of facts (ADR-0046 section 2): whether `new` wins over `old` by the higher
/// [`source_rank`], then the later `valid_from`, of two birth dates the one observed later, then
/// the later `recorded_at`; a full tie goes to `new`.
pub(crate) fn outranks(new: &Fact, old: &Fact) -> bool {
    let births = both_births(new, old);
    let key = |f: &Fact| {
        let since = if births {
            f.provenance.observed_at
        } else {
            f.valid_from
        };
        (source_rank(f.provenance.kind), since, f.recorded_at)
    };
    key(new) >= key(old)
}

/// Retracts `loser` in favour of `winner` at `now` as an applied supersede, kept outside the
/// valid interval of `winner`, with a `reconcile_judgement` row of `judge` and `note`, so
/// [`review`] lists it and [`undo`] reverses it.
///
/// # Errors
///
/// Failures of the store or the edge tables.
pub(crate) fn supersede_for_merge(
    edge: &mut Edge<'_>,
    winner: &Fact,
    loser: &Fact,
    judge: &str,
    note: &str,
    now: UnixTime,
) -> Result<(), EdgeError> {
    edge.retract(&loser.id, &winner.id, true, now)?;
    let pinned = edge.carry_pin(&loser.id, &winner.id)?;
    record(
        edge.store().conn(),
        &Judged {
            fact: winner,
            judge,
            basis: Basis::Lexical,
            model: None,
            now,
        },
        &c7::ReconcileVerdict {
            hint: loser.id.0.clone(),
            relation: c7::ReconcileRelation::Supersedes,
            note: Some(note.to_owned()),
        },
        &Did::of(c7::ReconcileApplied::Superseded, None).pinned(pinned),
    )?;
    Ok(())
}

/// What one judged fact's records share.
struct Judged<'a> {
    fact: &'a Fact,
    judge: &'a str,
    basis: Basis,
    model: Option<&'a str>,
    now: UnixTime,
}

/// Records verdict `v` of `j` with what it `did` as an audit row and in the counters; the row's
/// id.
fn record(
    conn: &Connection,
    j: &Judged<'_>,
    v: &c7::ReconcileVerdict,
    did: &Did,
) -> Result<i64, rusqlite::Error> {
    conn.execute(
        "INSERT INTO reconcile_judgement (fact, hint, entity, relation, applied, note,
             judge, basis, embedder, at, proposal, pinned)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            j.fact.id.0,
            v.hint,
            j.fact.entity.0,
            v.relation.as_str(),
            did.applied.as_str(),
            v.note.as_deref().map(|n| clip(n, MAX_NOTE)),
            j.judge,
            j.basis.as_str(),
            j.model,
            j.now,
            did.proposal,
            did.pinned
        ],
    )?;
    let change = conn.last_insert_rowid();
    bump(conn, &format!("verdict_{}", v.relation.as_str()), 1)?;
    let counter = match did.applied {
        c7::ReconcileApplied::Merged => "applied_duplicate",
        c7::ReconcileApplied::Superseded => "applied_supersedes",
        c7::ReconcileApplied::Contradiction => "applied_contradiction",
        c7::ReconcileApplied::Stale => "stale",
        c7::ReconcileApplied::NotApplied => "not_applied",
    };
    bump(conn, counter, 1)?;
    Ok(change)
}

/// Marks `fact` judged by `judge` at `now`, takes it and its hints out of the queue, and counts
/// it with its `compatible` hints and the time it waited.
fn settle(
    conn: &Connection,
    fact: &Fact,
    judge: &str,
    basis: Basis,
    compatible: usize,
    now: UnixTime,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO reconcile_judged (fact, judged_at, judge) VALUES (?1, ?2, ?3)",
        params![fact.id.0, now, judge],
    )?;
    conn.execute("DELETE FROM reconcile_hint WHERE fact = ?1", [&fact.id.0])?;
    conn.execute("DELETE FROM reconcile_queue WHERE fact = ?1", [&fact.id.0])?;
    bump(conn, "judged", 1)?;
    if basis == Basis::Lexical {
        bump(conn, "judged_lexical", 1)?;
    }
    bump(conn, "compatible", compatible)?;
    let waited = now.saturating_sub(fact.recorded_at);
    let bucket = LATENCY_BUCKETS
        .iter()
        .find(|&&le| waited <= le)
        .map_or_else(
            || "latency_more".to_owned(),
            |le| format!("latency_le_{le}"),
        );
    bump(conn, &bucket, 1)
}

/// Characters of a judge's note kept at most.
const MAX_NOTE: usize = 500;

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => s[..at].to_owned(),
        None => s.to_owned(),
    }
}

/// Records the contradiction between the written fact `new` and `earlier` as an open digest
/// item with the fact's candidate; its proposal row.
fn dispute(
    edge: &mut Edge<'_>,
    candidate: &str,
    new: &FactId,
    earlier: &FactId,
    now: UnixTime,
) -> Result<i64, EdgeError> {
    edge.record(
        "queued",
        Some(c7::DigestReason::Contradiction.as_str()),
        Some(candidate),
        Some(&earlier.0),
        now,
    )?;
    let conn = edge.store().conn();
    let row = conn.last_insert_rowid();
    conn.execute(
        "UPDATE edge_proposal SET fact_id = ?2 WHERE id = ?1",
        params![row, new.0],
    )?;
    Ok(row)
}

/// A proof of `earlier` from the evidence of its repeat `new`: a decided `duplicate` proposal row
/// naming it, of the kind of `new` and said when `new` last was, which [`crate::edge::proof_count`]
/// counts; its row.
fn proof(edge: &Edge<'_>, earlier: &FactId, new: &Fact, now: UnixTime) -> Result<i64, EdgeError> {
    let said_at = stated_at(edge.store(), &new.id)?;
    let conn = edge.store().conn();
    conn.execute(
        "INSERT INTO edge_proposal (status, fact_id, source_ref, created_at, resolved_at, said_at,
             source_kind)
         VALUES ('duplicate', ?1, ?2, ?3, ?3, ?4, ?5)",
        params![
            earlier.0,
            new.provenance.source_ref,
            now,
            said_at,
            source_kind_str(new.provenance.kind)
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn kept_pair(c: &Connection, a: &FactId, b: &FactId) -> Result<bool, rusqlite::Error> {
    c.prepare("SELECT 1 FROM reconcile_kept WHERE a = ?1 AND b = ?2")?
        .exists(params![a.0.as_str().min(&b.0), a.0.as_str().max(&b.0)])
}

fn keep(c: &Connection, a: &FactId, b: &FactId, now: UnixTime) -> Result<(), rusqlite::Error> {
    if a == b {
        return Ok(());
    }
    c.execute(
        "INSERT OR IGNORE INTO reconcile_kept (a, b, kept_at) VALUES (?1, ?2, ?3)",
        params![a.0.as_str().min(&b.0), a.0.as_str().max(&b.0), now],
    )?;
    Ok(())
}

/// Adds the judge's own counts to the counters.
///
/// # Errors
///
/// SQLite errors.
pub fn add_stats(store: &mut Store, stats: &c7::JudgeStats) -> Result<(), StoreError> {
    let as_usize = |n: Option<u64>| n.map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX));
    store.atomically(|store| {
        let c = store.conn();
        for (name, n) in [
            ("judge_calls", stats.calls),
            ("judge_failures", stats.failures),
            ("judge_timeouts", stats.timeouts),
            ("judge_tokens_in", stats.tokens_in),
            ("judge_tokens_out", stats.tokens_out),
        ] {
            bump(c, name, as_usize(n))?;
        }
        Ok(())
    })
}

/// The open contradictions the judge recorded, by each fact they are about, the oldest of each.
///
/// One request reads them once ([`OpenConflicts::read`]) and marks every fact it answers from
/// here: the read costs a scan of the judge's journal, so one per fact made a page of
/// `reconcile_take`, some 600 facts, hold the garden for seconds.
#[derive(Clone, Debug, Default)]
pub struct OpenConflicts(HashMap<String, Conflict>);

impl OpenConflicts {
    /// The open contradictions of `store` now.
    ///
    /// # Errors
    ///
    /// SQLite errors.
    pub fn read(store: &Store) -> Result<Self, StoreError> {
        let mut open = HashMap::new();
        let mut rows = store.conn().prepare(
            "SELECT p.fact_id, p.conflicts_with, j.note
             FROM reconcile_judgement j CROSS JOIN edge_proposal p ON p.id = j.proposal
             WHERE p.status = 'queued' AND p.reason = 'contradiction'
               AND p.fact_id IS NOT NULL AND p.conflicts_with IS NOT NULL
             ORDER BY p.id, j.id",
        )?;
        let mut rows = rows.query([])?;
        while let Some(r) = rows.next()? {
            let (fact, other): (String, String) = (r.get(0)?, r.get(1)?);
            let note: Option<String> = r.get(2)?;
            for (id, other) in [(&fact, &other), (&other, &fact)] {
                open.entry(id.clone()).or_insert_with(|| Conflict {
                    other: FactId(other.clone()),
                    note: note.clone(),
                });
            }
        }
        Ok(Self(open))
    }

    /// The open contradiction `id` is part of, the oldest first.
    #[must_use]
    pub fn of(&self, id: &FactId) -> Option<&Conflict> {
        self.0.get(&id.0)
    }
}

/// One row of `reconcile_judgement` that is a change.
struct Row {
    id: i64,
    fact: FactId,
    hint: FactId,
    entity: EntityId,
    relation: c7::ReconcileRelation,
    applied: c7::ReconcileApplied,
    note: Option<String>,
    judge: String,
    basis: String,
    embedder: Option<String>,
    at: UnixTime,
    proposal: Option<i64>,
    restored: Option<String>,
    undone_at: Option<UnixTime>,
}

const ROW_COLS: &str = "id, fact, hint, entity, relation, applied, note, judge, basis, embedder, \
    at, proposal, restored, undone_at";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Row, String, String)> {
    let relation: String = r.get(4)?;
    let applied: String = r.get(5)?;
    Ok((
        Row {
            id: r.get(0)?,
            fact: FactId(r.get(1)?),
            hint: FactId(r.get(2)?),
            entity: EntityId(r.get(3)?),
            relation: c7::ReconcileRelation::Duplicate,
            applied: c7::ReconcileApplied::Stale,
            note: r.get(6)?,
            judge: r.get(7)?,
            basis: r.get(8)?,
            embedder: r.get(9)?,
            at: r.get(10)?,
            proposal: r.get(11)?,
            restored: r.get(12)?,
            undone_at: r.get(13)?,
        },
        relation,
        applied,
    ))
}

fn decode(raw: (Row, String, String)) -> Result<Row, EdgeError> {
    let (mut row, relation, applied) = raw;
    row.relation = relation_of(&relation).ok_or_else(|| EdgeError::Corrupt(row.fact.0.clone()))?;
    row.applied = applied_of(&applied).ok_or_else(|| EdgeError::Corrupt(row.fact.0.clone()))?;
    Ok(row)
}

/// The change `row` as C7 answers it.
fn change(store: &Store, row: Row) -> Result<c7::ReconcileChange, EdgeError> {
    let text = |id: &FactId| -> Result<c7::ChangeFact, EdgeError> {
        Ok(c7::ChangeFact {
            fact_id: id.0.clone(),
            fact: store.fact(id)?.map(|f| f.text).unwrap_or_default(),
        })
    };
    let status: Option<String> = match row.proposal {
        Some(p) => store
            .conn()
            .query_row("SELECT status FROM edge_proposal WHERE id = ?1", [p], |r| {
                r.get(0)
            })
            .optional()?,
        None => None,
    };
    // A link's judgement keeps no `undone_at` (the table allows it only on applied rows): it is
    // undone once its link is gone.
    let unlinked = row.applied == c7::ReconcileApplied::NotApplied
        && !store.links(&row.fact)?.iter().any(|l| l.other == row.hint);
    let state = if row.undone_at.is_some() || unlinked {
        c7::ChangeState::Undone
    } else if row.applied == c7::ReconcileApplied::Contradiction {
        if status.as_deref() == Some("queued") {
            c7::ChangeState::Open
        } else {
            c7::ChangeState::Resolved
        }
    } else {
        c7::ChangeState::Applied
    };
    #[allow(clippy::cast_precision_loss)]
    let time = |t: UnixTime| t as f64;
    Ok(c7::ReconcileChange {
        change_id: row.id.unsigned_abs(),
        at: time(row.at),
        entity_name: store.entity(&row.entity)?.map(|e| e.name),
        entity: row.entity.0,
        relation: row.relation,
        applied: row.applied,
        state,
        new: text(&row.fact)?,
        earlier: text(&row.hint)?,
        note: row.note,
        judge: row.judge,
        embedder: row.embedder,
        basis: if row.basis == "dense" {
            c7::HintBasis::Dense
        } else {
            c7::HintBasis::Lexical
        },
        proposal_id: (row.applied == c7::ReconcileApplied::Contradiction)
            .then(|| row.proposal.map(|p| format!("p{p}")))
            .flatten(),
        restored: row.restored,
        undone_at: row.undone_at.map(time),
    })
}

/// Default and most changes of one `reconcile_review` page.
pub const REVIEW_PAGE: usize = 20;
/// Most changes of one `reconcile_review` page.
pub const MAX_REVIEW_PAGE: usize = 200;

/// The changes the judge made, newest first, filtered and paged by `req`. Reads only.
///
/// # Errors
///
/// Failures of the store.
pub fn review(
    store: &Store,
    req: &c7::ReconcileReviewRequest,
) -> Result<c7::ReconcileReviewResponse, EdgeError> {
    let limit = req
        .limit
        .map_or(REVIEW_PAGE, |l| {
            usize::try_from(l).unwrap_or(MAX_REVIEW_PAGE)
        })
        .clamp(1, MAX_REVIEW_PAGE);
    let before = req
        .before
        .map_or(i64::MAX, |b| i64::try_from(b).unwrap_or(i64::MAX));
    let sql = format!(
        "SELECT {ROW_COLS} FROM reconcile_judgement j
         WHERE j.applied IN ('merged', 'superseded', 'contradiction') AND j.id < ?1
           AND (?2 IS NULL OR j.entity = ?2) AND (?3 IS NULL OR j.relation = ?3)
           AND (NOT ?4 OR (j.applied = 'contradiction' AND j.undone_at IS NULL
                AND EXISTS (SELECT 1 FROM edge_proposal p
                            WHERE p.id = j.proposal AND p.status = 'queued')))
         ORDER BY j.id DESC LIMIT ?5"
    );
    let raw: Vec<(Row, String, String)> = store
        .conn()
        .prepare(&sql)?
        .query_map(
            params![
                before,
                req.entity,
                req.relation.map(c7::ReconcileRelation::as_str),
                req.open.unwrap_or(false),
                i64::try_from(limit + 1).unwrap_or(i64::MAX)
            ],
            row,
        )?
        .collect::<Result<_, _>>()?;
    let more = raw.len() > limit;
    let mut changes = Vec::with_capacity(limit);
    for r in raw.into_iter().take(limit) {
        changes.push(change(store, decode(r)?)?);
    }
    let next = if more {
        changes.last().map(|c| c.change_id)
    } else {
        None
    };
    Ok(c7::ReconcileReviewResponse { changes, next })
}

/// Writes the retracted version `closed` back at `now` and closes every current version that
/// carries it on; returns the version that stands for it. That is one an earlier undo wrote back
/// of what `closed` was cut from, and no second copy is written, or `None` when that one no longer
/// spans the valid interval of `closed`.
fn put_back(
    store: &mut Store,
    closed: &FactId,
    now: UnixTime,
) -> Result<Option<FactId>, StoreError> {
    let line = store.lineage(closed)?;
    let (Some(fact), Some(origin)) = (line.first(), line.last()) else {
        return Ok(None);
    };
    // Read before `restore` writes a copy, which carries `closed` on too and must stay current.
    let mut parts = Vec::new();
    let mut standing = Vec::new();
    for v in store.current_copies(&origin.id)? {
        if store.lineage(&v.id)?.iter().any(|f| f.id == *closed) {
            parts.push(v.id);
        } else if overlap(&v, fact) {
            standing.push(v);
        }
    }
    let end = |f: &Fact| f.valid_to.unwrap_or(UnixTime::MAX);
    let whole = standing
        .iter()
        .find(|v| v.valid_from <= fact.valid_from && end(v) >= end(fact));
    let back = match whole {
        Some(v) => v.id.clone(),
        None if standing.is_empty() => store.restore(closed, now)?,
        None => return Ok(None),
    };
    for part in parts {
        store.supersede_by(&part, now, &back, &[])?;
    }
    Ok(Some(back))
}

/// The rows of `reconcile_judgement` in force, but the change `?2`, that carry a pin to the
/// statement `?1` or to a copy of it ([`Edge::carry_pin`]).
const CARRIED: &str = "pinned = 1 AND undone_at IS NULL AND id <> ?2
    AND (CASE applied WHEN 'merged' THEN hint ELSE fact END = ?1
      OR (CASE applied WHEN 'merged' THEN hint ELSE fact END > ?1 || '~'
        AND CASE applied WHEN 'merged' THEN hint ELSE fact END < ?1 || char(127)))";

/// The id of the statement the version `id` carries on, whose copies are named after it.
fn first_id(id: &FactId) -> &str {
    id.0.split('~').next().unwrap_or(&id.0)
}

/// Whether a change in force but `except` carries a pin to the statement of `id`.
fn carried_but(store: &Store, id: &FactId, except: i64) -> Result<bool, StoreError> {
    let sql = format!("SELECT 1 FROM reconcile_judgement WHERE {CARRIED}");
    let mut found = store.conn().prepare(&sql)?;
    Ok(found.exists(params![first_id(id), except])?)
}

/// Whether the pin of `id` is one a change in force carried to it.
pub(crate) fn pin_is_carried(store: &Store, id: &FactId) -> Result<bool, StoreError> {
    carried_but(store, id, 0)
}

/// Makes the pin of `id` its own, which no undo takes back.
pub(crate) fn keep_pin(store: &Store, id: &FactId) -> Result<(), StoreError> {
    let sql = format!("UPDATE reconcile_judgement SET pinned = 0 WHERE {CARRIED}");
    store.conn().execute(&sql, params![first_id(id), 0])?;
    Ok(())
}

/// Takes the pin off the statement of `standing` when the change `change` carried it there and no
/// other in force did; a later statement that inherited it keeps it.
fn unpin_carried(store: &Store, change: i64, standing: &FactId) -> Result<(), StoreError> {
    let conn = store.conn();
    let carried = conn
        .prepare("SELECT 1 FROM reconcile_judgement WHERE id = ?1 AND pinned = 1")?
        .exists([change])?;
    if !carried || carried_but(store, standing, change)? {
        return Ok(());
    }
    let first = FactId(first_id(standing).to_owned());
    let mut unpin = conn.prepare("DELETE FROM pins WHERE fact = ?1")?;
    unpin.execute([&first.0])?;
    for copy in store.current_copies(&first)? {
        unpin.execute([&copy.id.0])?;
    }
    Ok(())
}

/// Reverses the change `change_id` at `now` in one unit of work (ADR-0096 section 4): a merge
/// writes the retracted new fact back as a current copy and withdraws its proof row; a
/// supersede writes the retracted earlier fact back as a current copy and closes the parts of
/// it the retraction kept, however often they were cut or moved since; neither writes a copy
/// beside the whole fact an earlier undo wrote back, and both take back the pin the other fact got
/// with the change; a contradiction withdraws its open digest
/// item; a link of a pair of different visibility is removed, which alone marks it undone. The
/// pair, and the version that stands with the other fact, are then kept apart from the judge.
/// Returns the change as it now stands.
///
/// # Errors
///
/// [`Refused::NotFound`] for an unknown change; [`Refused::Invalid`] for one already undone, a
/// contradiction the owner resolved, or a merge or supersede whose retracted fact, or the whole
/// an earlier undo wrote back for it, was closed again since by something else; failures of the
/// store. Nothing changes then.
pub fn undo(
    store: &mut Store,
    change_id: u64,
    now: UnixTime,
) -> Result<c7::ReconcileChange, Refused> {
    let id = i64::try_from(change_id).unwrap_or(i64::MAX);
    store.atomically(|store| {
        let sql = format!(
            "SELECT {ROW_COLS} FROM reconcile_judgement
             WHERE id = ?1 AND (applied IN ('merged', 'superseded', 'contradiction')
                OR (applied = 'not_applied' AND note = ?2))"
        );
        let raw = store
            .conn()
            .query_row(&sql, params![id, LINKED], row)
            .optional()?
            .ok_or_else(|| Refused::NotFound(format!("no change {change_id}")))?;
        let r = decode(raw)?;
        if r.undone_at.is_some() {
            return Err(Refused::Invalid(format!(
                "change {change_id} is undone already"
            )));
        }
        let cannot = || Refused::Invalid(format!("change {change_id} cannot be undone"));
        let closed_by = |store: &Store, closed: &FactId, by: &FactId| -> Result<bool, Refused> {
            Ok(store.fact(closed)?.is_some_and(|f| {
                f.superseded_at == Some(r.at) && f.superseded_by.as_ref() == Some(by)
            }))
        };
        let mut restored = None;
        match r.applied {
            c7::ReconcileApplied::Merged => {
                if !closed_by(store, &r.fact, &r.hint)? {
                    return Err(cannot());
                }
                let copy = put_back(store, &r.fact, now)?.ok_or_else(cannot)?;
                if let Some(p) = r.proposal {
                    store.conn().execute(
                        "UPDATE edge_proposal SET status = 'undone' WHERE id = ?1",
                        [p],
                    )?;
                }
                unpin_carried(store, r.id, &r.hint)?;
                keep(store.conn(), &copy, &r.hint, now)?;
                restored = Some(copy);
            }
            c7::ReconcileApplied::Superseded => {
                if !closed_by(store, &r.hint, &r.fact)? {
                    return Err(cannot());
                }
                let copy = put_back(store, &r.hint, now)?.ok_or_else(cannot)?;
                unpin_carried(store, r.id, &r.fact)?;
                keep(store.conn(), &copy, &r.fact, now)?;
                restored = Some(copy);
            }
            c7::ReconcileApplied::Contradiction => {
                let open = store.conn().execute(
                    "UPDATE edge_proposal SET status = 'withdrawn', candidate = NULL,
                     entity_candidates = NULL, resolved_at = ?2
                     WHERE id = ?1 AND status = 'queued'",
                    params![r.proposal, now],
                )?;
                if open == 0 {
                    return Err(cannot());
                }
            }
            c7::ReconcileApplied::NotApplied => {
                if !unlink(store.conn(), &r.fact, &r.hint)? {
                    return Err(cannot());
                }
            }
            c7::ReconcileApplied::Stale => return Err(cannot()),
        }
        keep(store.conn(), &r.fact, &r.hint, now)?;
        if r.applied != c7::ReconcileApplied::NotApplied {
            store.conn().execute(
                "UPDATE reconcile_judgement SET undone_at = ?2, restored = ?3 WHERE id = ?1",
                params![id, now, restored.as_ref().map(|f| f.0.as_str())],
            )?;
        }
        bump(store.conn(), &format!("undone_{}", r.relation.as_str()), 1)?;
        let raw = store.conn().query_row(&sql, params![id, LINKED], row)?;
        Ok(change(store, decode(raw)?)?)
    })
}

/// The anonymous counters of the hints and the judge for `health`.
///
/// # Errors
///
/// SQLite errors.
pub fn stats(store: &Store) -> Result<c7::ReconcileStats, StoreError> {
    let c = store.conn();
    let n: HashMap<String, i64> = c
        .prepare("SELECT name, n FROM reconcile_stats")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let get = |name: &str| n.get(name).copied().unwrap_or(0).unsigned_abs();
    let queued = |state: &str| -> Result<u64, StoreError> {
        let k: i64 = c.query_row(
            "SELECT count(*) FROM reconcile_queue WHERE state = ?1",
            [state],
            |r| r.get(0),
        )?;
        Ok(k.unsigned_abs())
    };
    let counts = |prefix: &str| c7::RelationCounts {
        duplicate: get(&format!("{prefix}_duplicate")),
        supersedes: get(&format!("{prefix}_supersedes")),
        contradiction: get(&format!("{prefix}_contradiction")),
    };
    let mut latency: Vec<c7::LatencyBucket> = LATENCY_BUCKETS
        .iter()
        .map(|&le| c7::LatencyBucket {
            le_seconds: Some(le.unsigned_abs()),
            count: get(&format!("latency_le_{le}")),
        })
        .collect();
    latency.push(c7::LatencyBucket {
        le_seconds: None,
        count: get("latency_more"),
    });
    Ok(c7::ReconcileStats {
        waiting: queued("waiting")?,
        hinted: queued("hinted")?,
        hinted_dense: get("hinted_dense"),
        hinted_lexical: get("hinted_lexical"),
        without_hints: get("without_hints"),
        hints_offered: get("hints_offered"),
        judged: get("judged"),
        judged_lexical: get("judged_lexical"),
        verdicts: counts("verdict"),
        compatible: get("compatible"),
        applied: counts("applied"),
        stale: get("stale"),
        not_applied: get("not_applied"),
        undone: counts("undone"),
        judge_calls: get("judge_calls"),
        judge_failures: get("judge_failures"),
        judge_timeouts: get("judge_timeouts"),
        judge_tokens_in: get("judge_tokens_in"),
        judge_tokens_out: get("judge_tokens_out"),
        latency,
    })
}
