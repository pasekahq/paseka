//! The owner's records a stage a answer leaves without a candidate and without a reason (ADR-0078
//! section 3): each is asked once more, alone, and what brings nothing again goes to the edge in the
//! record's own words, for the owner's digest. Records of other sources are done as answered.

use serde_json::{Value, json};

use super::{Extracted, Fail, Night, OWNER_ENTITY, Stop, fact_text};
use crate::night::client::Garden;
use crate::night::extract::{self, SEED_SYSTEM, Seed, SeedAnswer};
use crate::wire::c7::{EntityKind, ProposeRequest, SeedRecord, SeedbedDoneItem, SourceKind};

/// Why a record is asked again, as the prompt tells the model.
const SILENT: &str = "the owner's record has no valid candidate and no valid none";

/// The confidence of a record's own words, under any threshold of the edge above 0.
const UNSURE: f64 = 0.0;

/// Whether `answer` leaves `record`, one of the owner's, without a candidate and without a reason.
pub(super) fn unanswered(record: &SeedRecord, answer: &SeedAnswer) -> bool {
    owners(record) && answer.silent()
}

fn owners(record: &SeedRecord) -> bool {
    record.candidate.source_kind == Some(SourceKind::Owner)
}

/// The ref and reason of every record of the owner whose list `answers` leave empty for a reason,
/// for the report.
pub(super) fn reasons<'a>(
    answered: impl IntoIterator<Item = (&'a SeedRecord, &'a SeedAnswer)>,
) -> Vec<Value> {
    answered
        .into_iter()
        .filter(|(record, _)| owners(record))
        .filter_map(|(record, answer)| {
            let none = answer.none?;
            Some(json!({"ref": record.r#ref, "none": none}))
        })
        .collect()
}

/// The proposal of `record` in its own words, too unsure for the garden: on its entity, else on
/// the owner's.
fn own_words(record: &SeedRecord) -> ProposeRequest {
    let own = &record.candidate;
    let (entity, kind) = match &own.entity {
        Some(entity) => (entity.clone(), own.kind),
        None => (OWNER_ENTITY.to_owned(), Some(EntityKind::Person)),
    };
    ProposeRequest {
        fact: fact_text(&own.fact),
        entity: Some(entity),
        kind,
        confidence: Some(UNSURE),
        ..own.clone()
    }
}

impl Night<'_> {
    /// Asks the model about `record` alone, once more, and hands the garden what it answers, else
    /// the record's own words; `Some` stops the run with the record left for the next night.
    #[cold]
    pub(super) fn ask_alone(
        &mut self,
        garden: &Garden,
        record: &SeedRecord,
    ) -> Result<Option<Stop>, Fail> {
        let refs = [record.r#ref.clone()];
        let prompt = extract::retry_prompt(&extract::seed_line(record), SILENT);
        let (answer, attempts, usage) = self.extract(SEED_SYSTEM, &prompt, true, |text| {
            Ok(extract::parse_seed(text, &refs).ok())
        })?;
        let seed = match answer {
            Extracted::OverBudget => return Ok(Some(Stop::SpendLimit)),
            Extracted::Answer(seed) => seed,
            Extracted::Failed(_) => None,
        };
        self.totals.asked_again += 1;
        self.totals.taken += 1;
        let Seed {
            mut records,
            dropped,
        } = seed.unwrap_or_default();
        let answer = records.pop().unwrap_or_default();
        let (item, outcome) = if answer.silent() {
            self.totals.own_words += 1;
            let item = SeedbedDoneItem {
                r#ref: record.r#ref.clone(),
                candidates: Some(vec![own_words(record)]),
            };
            (item, "own_words")
        } else {
            (self.seed_item(record, &answer.candidates), "done")
        };
        let count = item.candidates.as_ref().map_or(0, Vec::len);
        let stats = self.done(garden, &[item])?;
        let mut line = json!({"type": "seedbed", "records": 1, "first": record.r#ref,
            "last": record.r#ref, "asked_again": 1, "outcome": outcome, "candidates": count,
            "outcomes": stats, "none": reasons([(record, &answer)]),
            "attempts": attempts, "tokens_in": usage.0, "tokens_out": usage.1, "usd": usage.2});
        self.drops(&mut line, &dropped);
        self.line(&line)?;
        Ok(None)
    }
}
