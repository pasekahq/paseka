//! Stage e: the merge judge (ADR-0178). It takes the pairs of entities that may be one from
//! `merge_take`, asks the "same entity?" judge in calls of [`MERGE_BATCH`] pairs and hands its
//! verdicts to `merge_done`, from a budget of its own.

use std::collections::HashSet;

use serde_json::json;

use super::{Estimate, Extracted, Fail, Night, Spender, Stage, Stop, daemon};
use crate::night::client::Garden;
use crate::night::merge_judge::{
    self, Decision, MERGE_BATCH, MERGE_PROMPT_VERSION, MERGE_SYSTEM, Pair, Side, SideFact,
};
use crate::night::spend::estimate_tokens;
use crate::wire::c7::{
    MergeDecision, MergeDoneRequest, MergeItem, MergeJudged, MergeOutcome, MergeSide,
    MergeTakeRequest,
};

/// Most pairs of one `merge_take`.
const MERGE_PAGE: u64 = 100;

/// A pair by both entity ids, in either order.
type PairKey = (String, String);

fn key(item: &MergeItem) -> PairKey {
    let (a, b) = (item.a.entity.clone(), item.b.entity.clone());
    if a <= b { (a, b) } else { (b, a) }
}

fn side(side: &MergeSide) -> Side {
    Side {
        entity: side.entity.clone(),
        name: side.name.clone(),
        aliases: side.aliases.clone(),
        facts: side
            .facts
            .iter()
            .map(|f| SideFact {
                text: f.fact.clone(),
                valid_from: f.valid_from,
            })
            .collect(),
    }
}

/// The judge's pair of `item`, named by its index `at` in the page.
fn pair(at: usize, item: &MergeItem) -> Pair {
    Pair {
        id: at.to_string(),
        kind: item.kind.as_str().to_owned(),
        a: side(&item.a),
        b: side(&item.b),
    }
}

fn wire(decision: Decision) -> MergeDecision {
    match decision {
        Decision::Same => MergeDecision::Same,
        Decision::Different => MergeDecision::Different,
        Decision::Unsure => MergeDecision::Unsure,
    }
}

impl Night<'_> {
    /// Estimated prompt tokens of one merge call, the system prompt aside.
    fn merge_prompt_budget(&self) -> u64 {
        self.settings
            .max_prompt_tokens
            .saturating_sub(estimate_tokens(MERGE_SYSTEM))
    }

    /// The merge judge. A call whose answer is malformed twice is left, and so is a pair an
    /// answer leaves undecided: the garden offers them again on the next night, and this run
    /// sends no pair twice. Pairs left when the budget is spent wait too.
    pub(super) fn merge(&mut self) -> Result<Stop, Fail> {
        let garden = self.garden()?;
        self.spender = Spender::Merge;
        let stop = self.merge_walk(&garden);
        self.spender = Spender::Extraction;
        stop
    }

    fn merge_walk(&mut self, garden: &Garden) -> Result<Stop, Fail> {
        let budget = self.merge_prompt_budget();
        let mut sent: HashSet<PairKey> = HashSet::new();
        loop {
            if self.merge_budget.exhausted() {
                return Ok(Stop::SpendLimit);
            }
            let page = garden
                .merge_take(&MergeTakeRequest {
                    limit: Some(MERGE_PAGE),
                })
                .map_err(|e| daemon(&e))?
                .items;
            let fresh: Vec<Pair> = page
                .iter()
                .enumerate()
                .filter(|(_, item)| sent.insert(key(item)))
                .map(|(at, item)| pair(at, item))
                .collect();
            if fresh.is_empty() {
                return Ok(Stop::Done);
            }
            for batch in merge_judge::batches(&fresh, MERGE_BATCH, budget) {
                if let Some(stop) = self.merge_batch(garden, &batch)? {
                    return Ok(stop);
                }
            }
        }
    }

    /// Sends one merge call and hands its verdicts to `merge_done`; `Some` stops the stage.
    fn merge_batch(&mut self, garden: &Garden, batch: &[&Pair]) -> Result<Option<Stop>, Fail> {
        let prompt = merge_judge::render(batch);
        let (answer, attempts, usage) = self.extract(MERGE_SYSTEM, &prompt, false, |text| {
            merge_judge::parse(text, batch)
        })?;
        let mut line = json!({"type": "merge", "pairs": batch.len(), "attempts": attempts,
            "tokens_in": usage.0, "tokens_out": usage.1, "usd": usage.2});
        let answer = match answer {
            Extracted::OverBudget => return Ok(Some(Stop::SpendLimit)),
            Extracted::Failed(why) => {
                self.totals.merge_failures += 1;
                line["outcome"] = "left".into();
                line["why"] = why.into();
                self.line(&line)?;
                return Ok(None);
            }
            Extracted::Answer(answer) => answer,
        };
        let items: Vec<MergeJudged> = batch
            .iter()
            .filter_map(|pair| {
                let verdict = answer.verdicts.iter().find(|v| v.pair == pair.id)?;
                Some(MergeJudged {
                    a: pair.a.entity.clone(),
                    b: pair.b.entity.clone(),
                    decision: wire(verdict.decision),
                    reason: verdict.reason.clone(),
                })
            })
            .collect();
        let done = garden
            .merge_done(&MergeDoneRequest {
                judge: self.judge_label(MERGE_PROMPT_VERSION),
                items,
            })
            .map_err(|e| daemon(&e))?
            .items;
        let count =
            |what: MergeOutcome| done.iter().filter(|item| item.outcome == what).count() as u64;
        let (merged, refused) = (count(MergeOutcome::Merged), count(MergeOutcome::Refused));
        let superseded: usize = done.iter().map(|item| item.superseded.len()).sum();
        self.totals.merge_judged += done.len() as u64;
        self.totals.merged_entities += merged;
        self.totals.merge_refused += refused;
        self.totals.merge_dropped += answer.dropped;
        line["outcome"] = "done".into();
        line["merged"] = merged.into();
        line["refused"] = refused.into();
        line["recorded"] = count(MergeOutcome::Recorded).into();
        line["stale"] = count(MergeOutcome::Stale).into();
        line["dropped"] = answer.dropped.into();
        line["superseded"] = superseded.into();
        self.line(&line)?;
        Ok(None)
    }

    /// One `merge_take`, read only, and the calls it would make.
    pub(super) fn dry_merge(&mut self) -> Result<Stop, Fail> {
        let garden = self.garden()?;
        let page = garden
            .merge_take(&MergeTakeRequest {
                limit: Some(MERGE_PAGE),
            })
            .map_err(|e| daemon(&e))?
            .items;
        let pairs: Vec<Pair> = page.iter().enumerate().map(|(at, i)| pair(at, i)).collect();
        let mut estimate = Estimate {
            items: pairs.len() as u64,
            ..Estimate::default()
        };
        for batch in merge_judge::batches(&pairs, MERGE_BATCH, self.merge_prompt_budget()) {
            self.estimate_call(&mut estimate, MERGE_SYSTEM, &merge_judge::render(&batch));
        }
        self.print(Stage::Merge, &estimate)?;
        Ok(Stop::Done)
    }
}
