//! Which processed records of curated documents are refuted, so that no search returns them as a
//! passage (ADR-0055).

use rusqlite::{Connection, OptionalExtension, Row, Statement, params};

use super::StoreError;
use super::facts::stem;
use super::seedbed::document_record;
use crate::edge::{normalise, row_id};
use crate::model::{FactId, UnixTime};
use crate::wire::c7;

/// The end and the expiry of the fact version `id` as it was recorded.
struct Said {
    id: FactId,
    valid_to: Option<UnixTime>,
    expires_at: Option<UnixTime>,
}

impl Said {
    /// Reads the columns `id`, `valid_to` and `expires_at` from `at` on.
    fn read(r: &Row<'_>, at: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            id: FactId(r.get(at)?),
            valid_to: r.get(at + 1)?,
            expires_at: r.get(at + 2)?,
        })
    }
}

/// A version of a statement: the fact itself or a copy of it.
struct Version {
    text: String,
    valid_from: UnixTime,
    valid_to: Option<UnixTime>,
    expires_at: Option<UnixTime>,
    superseded_at: Option<UnixTime>,
    by: Option<Successor>,
}

/// The fact a version gave way to, and whether the judge merged the version into it.
struct Successor {
    said: Said,
    text: String,
    merged: bool,
}

/// Decides whether records are refuted at one `valid_at` as known at one `known_at`. Its
/// statements look rows up by key and are prepared once for all records of a search.
pub(super) struct Refutation<'c> {
    outcome: Statement<'c>,
    given: Statement<'c>,
    versions: Statement<'c>,
    valid_at: UnixTime,
    known_at: UnixTime,
}

impl<'c> Refutation<'c> {
    pub(super) fn new(
        conn: &'c Connection,
        valid_at: UnixTime,
        known_at: UnixTime,
    ) -> Result<Self, StoreError> {
        let document = document_record();
        Ok(Self {
            outcome: conn.prepare(&format!(
                "SELECT s.outcome FROM seedbed s
                 WHERE s.seq = ?1 AND s.processed_at <= ?2 AND {document}"
            ))?,
            given: conn.prepare(
                "SELECT f.id, f.valid_to, f.expires_at FROM edge_proposal p
                 CROSS JOIN facts f ON f.id = p.fact_id
                 WHERE p.id = ?1 AND p.seed = ?2 AND p.status IN ('accepted', 'duplicate')
                   AND p.resolved_at <= ?3",
            )?,
            versions: conn.prepare(
                "SELECT v.text, v.valid_from, v.valid_to, v.expires_at, v.superseded_at,
                     g.id, g.valid_to, g.expires_at, g.text,
                     EXISTS (SELECT 1 FROM reconcile_judgement j
                         WHERE j.fact = v.id AND j.hint = g.id AND j.applied = 'merged'
                           AND (j.undone_at IS NULL OR ?2 < j.undone_at))
                 FROM facts v LEFT JOIN facts g ON g.id = v.superseded_by
                 WHERE (v.id = ?1 OR (v.id > ?1 || '~' AND v.id < ?1 || char(127)))
                   AND v.recorded_at <= ?2",
            )?,
            valid_at,
            known_at,
        })
    }

    /// Whether the record `seq` is a processed one of a curated document whose processing gave
    /// facts, none of which stands. A fact also stands through the one it gave way to when that
    /// one says the same text or is the one the judge merged it into.
    pub(super) fn refuted(&mut self, seq: i64) -> Result<bool, StoreError> {
        let mut said = self.given(seq)?;
        let given = !said.is_empty();
        let mut next = 0;
        while let Some(s) = said.get(next) {
            let versions = self.versions(stem(&s.id))?;
            if versions.iter().any(|v| self.stands(v, s)) {
                return Ok(false);
            }
            let of = stem(&s.id).to_owned();
            for v in versions {
                if self.closed(&v)
                    && let Some(by) = v.by
                    && stem(&by.said.id) != of
                    && said.iter().all(|s| s.id != by.said.id)
                    && (by.merged || normalise(&by.text) == normalise(&v.text))
                {
                    said.push(by.said);
                }
            }
            next += 1;
        }
        Ok(given)
    }

    /// The facts the processing of the record `seq` gave by `known_at`, one of a proposal settled
    /// later left out; none for a record that is no processed one of a curated document.
    fn given(&mut self, seq: i64) -> Result<Vec<Said>, StoreError> {
        let outcome: Option<String> = self
            .outcome
            .query_row(params![seq, self.known_at], |r| r.get(0))
            .optional()?;
        let Some(outcome) = outcome else {
            return Ok(Vec::new());
        };
        // `edge_proposal` has no index on `seed`; the outcome names every proposal of the record.
        let answers: Vec<c7::ProposeResponse> = serde_json::from_slice(outcome.as_bytes())
            .map_err(|_| StoreError::Corrupt(format!("record {seq}: outcome")))?;
        let mut given = Vec::with_capacity(answers.len());
        for a in &answers {
            let key = params![row_id(&a.proposal_id), seq, self.known_at];
            given.extend(self.given.query_row(key, |r| Said::read(r, 0)).optional()?);
        }
        Ok(given)
    }

    /// The version `stem` and its copies recorded by `known_at`.
    fn versions(&mut self, stem: &str) -> Result<Vec<Version>, StoreError> {
        let rows = self.versions.query_map(params![stem, self.known_at], |r| {
            let by: Option<String> = r.get(5)?;
            Ok(Version {
                text: r.get(0)?,
                valid_from: r.get(1)?,
                valid_to: r.get(2)?,
                expires_at: r.get(3)?,
                superseded_at: r.get(4)?,
                by: match by {
                    Some(_) => Some(Successor {
                        said: Said::read(r, 5)?,
                        text: r.get(8)?,
                        merged: r.get(9)?,
                    }),
                    None => None,
                },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn closed(&self, v: &Version) -> bool {
        v.superseded_at.is_some_and(|at| at <= self.known_at)
    }

    /// Whether `v` carries the statement `said` on: it is believed and ends where the statement
    /// was recorded to end, where its TTL ended it or after `valid_at`. The part a correction left
    /// ends earlier. A statement that expired before it started has no copy.
    fn stands(&self, v: &Version, said: &Said) -> bool {
        match v.superseded_at {
            Some(at) if at <= self.known_at => {
                v.by.is_none() && v.expires_at.is_some_and(|x| x <= at.min(v.valid_from))
            }
            _ => {
                v.valid_to == said.valid_to
                    || v.valid_to
                        .is_some_and(|end| said.expires_at == Some(end) || self.valid_at < end)
            }
        }
    }
}
