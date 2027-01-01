//! Who stated a fact and how often (ADR-0046 section 5): the statements counted together with it,
//! read by key per fact, their numbers by kind of source for C7, and whether one of them takes
//! something back.

use crate::edge::{EdgeError, normalise};
use crate::model::{Fact, SourceKind, UnixTime};
use crate::store::{HISTORY_REF_PREFIX, Store, parse_source_kind};
use crate::wire::c7;

/// The versions that gave way to `?1`, each with its text, the proof row of the merge by a judge
/// that stands, and whether a change of the judge between the two was undone.
const GAVE_WAY: &str = "
SELECT f.id, f.text,
    (SELECT j.proposal FROM reconcile_judgement j
     WHERE j.fact = f.id AND j.hint = ?1 AND j.applied = 'merged' AND j.undone_at IS NULL),
    EXISTS (SELECT 1 FROM reconcile_judgement j
     WHERE j.fact IN (f.id, ?1) AND j.hint IN (f.id, ?1) AND j.undone_at IS NOT NULL)
FROM facts f WHERE f.superseded_by = ?1";

/// The statements stored with the version `?1`: its own, unless it is a copy, whose own is that of
/// its original; its repetitions; and the owner's decisions for it. Each with its kind, source,
/// the times it was said and recorded, its proposal row and its mark. The indexes are named
/// because SQLite prefers the one on `status`, as for `edge::PROOFS`.
const STATED: &str = "
SELECT f.source_kind, f.source_ref, coalesce(p.said_at, f.observed_at), f.recorded_at,
    coalesce(p.id, 0), coalesce(p.takes_back, 0)
FROM facts f LEFT JOIN edge_proposal p
    ON p.id = CAST(substr(f.id, 2) AS INTEGER) AND p.fact_id = f.id AND p.status = 'accepted'
WHERE f.id = ?1 AND instr(f.id, '~') = 0
UNION ALL
SELECT source_kind, coalesce(source_ref, 'p' || id), coalesce(said_at, created_at), resolved_at,
    id, takes_back
FROM edge_proposal INDEXED BY edge_proposal_duplicates
WHERE status = 'duplicate' AND fact_id = ?1
UNION ALL
SELECT 'owner', 'resolve:' || id, resolved_at, resolved_at, id, 0
FROM edge_proposal INDEXED BY edge_proposal_decided WHERE owner_decided = 1 AND fact_id = ?1";

const DAY: UnixTime = 86_400;

/// One stored statement of a fact.
struct Statement {
    /// None for a repetition kept without one.
    kind: Option<SourceKind>,
    source: String,
    said: UnixTime,
    recorded: UnixTime,
    row: i64,
    takes_back: bool,
}

impl Statement {
    /// What makes two statements one observation: their kind and source, and the UTC day unless the
    /// source is an item of the archive, since a model writes any other ref freely.
    fn observation(&self) -> (Option<SourceKind>, &str, Option<UnixTime>) {
        let day = (!self.source.starts_with(HISTORY_REF_PREFIX)).then(|| self.said.div_euclid(DAY));
        (self.kind, self.source.as_str(), day)
    }
}

/// Every statement counted together with `fact`: its own and those of the versions it is a copy of
/// and of each version that gave way to one of these with the same text or by a judge's merge,
/// unless that change was undone.
fn all(store: &Store, fact: &Fact) -> Result<Vec<Statement>, EdgeError> {
    let mut gave_way = store.conn().prepare(GAVE_WAY)?;
    let mut stated = store.conn().prepare(STATED)?;
    let mut versions = vec![(fact.id.0.clone(), normalise(&fact.text))];
    let mut out = Vec::new();
    let mut next = 0;
    while let Some((id, text)) = versions.get(next).cloned() {
        next += 1;
        let mut found = Vec::new();
        if let Some((original, _)) = id.rsplit_once('~') {
            found.push((original.to_owned(), text.clone()));
        }
        // A merged fact brings its own statements, of which its proof row is one more record.
        let mut proofs: Vec<i64> = Vec::new();
        let mut rows = gave_way.query([&id])?;
        while let Some(r) = rows.next()? {
            let words = normalise(&r.get::<_, String>(1)?);
            let proof: Option<i64> = r.get(2)?;
            let undone: bool = r.get(3)?;
            if !undone && (proof.is_some() || words == text) {
                found.push((r.get(0)?, words));
            }
            proofs.extend(proof);
        }
        for version in found {
            if !versions.iter().any(|(known, _)| *known == version.0) {
                versions.push(version);
            }
        }
        let mut rows = stated.query([&id])?;
        while let Some(r) = rows.next()? {
            let row = r.get(4)?;
            if proofs.contains(&row) {
                continue;
            }
            let kind = r
                .get::<_, Option<String>>(0)?
                .map(|k| parse_source_kind(&k).ok_or_else(|| EdgeError::Corrupt(id.clone())))
                .transpose()?;
            out.push(Statement {
                kind,
                source: r.get(1)?,
                said: r.get(2)?,
                recorded: r.get(3)?,
                row,
                takes_back: r.get(5)?,
            });
        }
    }
    Ok(out)
}

/// Whether a statement of `fact` takes back something held or said before, so that it is no proof of
/// another fact nor another fact one of it.
///
/// # Errors
///
/// Failures of the edge table.
pub(crate) fn takes_back(store: &Store, fact: &Fact) -> Result<bool, EdgeError> {
    Ok(all(store, fact)?.iter().any(|s| s.takes_back))
}

/// The C7 counts of the observations of `fact` by kind of source. The same candidate proposed again
/// is a retried call (ADR-0055 section 2) and no second statement on any day.
///
/// # Errors
///
/// Failures of the edge table.
pub(crate) fn counted(store: &Store, fact: &Fact) -> Result<c7::FactStatements, EdgeError> {
    let all = all(store, fact)?;
    let first = all
        .iter()
        .min_by_key(|s| (s.said, s.recorded, s.row))
        .and_then(|s| s.kind);
    let mut out = c7::FactStatements {
        first: first.map(crate::api::wire_source),
        owner: 0,
        agents: 0,
        other: 0,
        unknown: 0,
    };
    let mut seen = Vec::with_capacity(all.len());
    for statement in &all {
        let observation = statement.observation();
        if seen.contains(&observation) {
            continue;
        }
        seen.push(observation);
        *match statement.kind {
            Some(SourceKind::Owner) => &mut out.owner,
            Some(SourceKind::Agent) => &mut out.agents,
            Some(SourceKind::Raw | SourceKind::Internet) => &mut out.other,
            None => &mut out.unknown,
        } += 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both queries run for every fact of an answer, so each table is searched by a stored index or
    /// its key.
    #[test]
    fn statements_plans_search_every_table_by_key() {
        let store = Store::open_in_memory().unwrap();
        for sql in [GAVE_WAY, STATED] {
            let mut stmt = store
                .conn()
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let plan: Vec<String> = stmt
                .query_map(["f1"], |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let plan = plan.join("\n");
            assert!(
                plan.contains("SEARCH") && !plan.contains("SCAN") && !plan.contains("AUTOMATIC"),
                "a table is read whole: {plan}"
            );
        }
    }
}
