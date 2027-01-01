//! Stage h: the check of whole cards of people (ADR-0202). It takes one person's card at a time
//! from `card_take`, asks the model what on it does not fit together, checks every finding but a
//! duplicate against the lines of the sources and hands what is left to `card_done`. Before that it
//! compares the places where the person lives now, which the garden offers until they were compared,
//! so that no two stay open in silence. It proposes no fact and merges no people.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{Estimate, Extracted, Fail, Night, Repeat, Spender, Stage, Stop, queue};
use crate::night::MAX_CARD_PROMPT_TOKENS;
use crate::night::card_check::{
    self, CARD_PROMPT_VERSION, CARD_SYSTEM, Evidence, Found, HOMES_SYSTEM, Shown, VERIFY_BATCH,
    VERIFY_SYSTEM,
};
use crate::night::client::{self, Archive, Garden};
use crate::night::judge::{cut, date};
use crate::night::spend::estimate_tokens;
use crate::wire::c7::{
    CardDoneRequest, CardFact, CardFinding, CardOutcome, CardRelation, CardTakeRequest, PersonCard,
    ReconcileApplied,
};
use crate::wire::c10::{Entry, ReadRequest};

/// Facts not read before that one `card_take` offers at most.
const WINDOW: u64 = 150;
/// Bytes of a source read at once.
const PAGE_BYTES: u64 = 256 * 1024;
/// Pages of a source read at most; the lines of a longer one count as unread.
const MAX_PAGES: u64 = 40;
/// Lines of a source shown before and after the one that said a fact.
const AROUND: usize = 6;
/// Characters of a shown line at most.
const LINE_CHARS: usize = 400;

/// Stage h's counts of a run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cards {
    /// Windows of cards checked.
    pub checked: u64,
    /// Facts read for the first time.
    pub facts: u64,
    /// People whose places of residence were compared.
    pub homes: u64,
    /// Findings the sources refuted.
    pub refuted: u64,
    /// Duplicates merged.
    pub merged: u64,
    /// Facts sent to history.
    pub superseded: u64,
    /// Pairs marked as contradicting each other.
    pub disputed: u64,
    /// Findings kept as a question, those of the pairs marked among them.
    pub questions: u64,
    /// Windows left for the next night for want of a readable answer or of room in the prompt.
    pub left: u64,
    /// Model calls.
    pub calls: u64,
    /// USD spent, part of the run's `usd`.
    pub usd: f64,
}

impl Cards {
    /// The stage's segment of the summary line, from `; ` on.
    #[must_use]
    pub fn segment(&self) -> String {
        format!(
            "; cards checked {} facts {} homes {} refuted {} merged {} superseded {} disputed {} questions {} left {} calls {} usd {:.4}",
            self.checked,
            self.facts,
            self.homes,
            self.refuted,
            self.merged,
            self.superseded,
            self.disputed,
            self.questions,
            self.left,
            self.calls,
            self.usd
        )
    }

    /// The `cards` of the report's `total` line.
    #[must_use]
    pub fn json(&self) -> Value {
        json!({"checked": self.checked, "facts": self.facts, "homes": self.homes, "refuted": self.refuted,
            "merged": self.merged, "superseded": self.superseded, "disputed": self.disputed,
            "questions": self.questions, "left": self.left, "calls": self.calls, "usd": self.usd})
    }

    /// Counts what `card_done` did.
    fn count(&mut self, outcomes: &[CardOutcome]) {
        for outcome in outcomes {
            match outcome.applied {
                ReconcileApplied::Merged => self.merged += 1,
                ReconcileApplied::Superseded => self.superseded += 1,
                ReconcileApplied::Contradiction => self.disputed += 1,
                ReconcileApplied::NotApplied | ReconcileApplied::Stale => {}
            }
            self.questions += u64::from(outcome.question_id.is_some());
        }
    }
}

/// A line of a source with its time.
type Line = (Option<f64>, String);

/// Up to [`AROUND`] lines on each side of the first of `lines` said nearest to `at`, each with its
/// date.
fn around(lines: &[Line], at: f64) -> Vec<String> {
    let apart = |line: &Line| line.0.map_or(f64::INFINITY, |t| (t - at).abs());
    let nearest = lines
        .iter()
        .enumerate()
        .min_by(|a, b| apart(a.1).total_cmp(&apart(b.1)))
        .map_or(0, |(i, _)| i);
    lines[nearest.saturating_sub(AROUND)..lines.len().min(nearest + AROUND + 1)]
        .iter()
        .map(|(at, line)| {
            let day = at.map(date).unwrap_or_default();
            format!("{day} {}", cut(line, LINE_CHARS)).trim().to_owned()
        })
        .collect()
}

/// An archive item read whole.
pub(super) struct Original {
    pub(super) bytes: Vec<u8>,
    /// The item's oldest entry.
    entry: Option<Entry>,
}

/// What a call about a card came to.
enum Checked<T> {
    /// The stage's money does not cover the next call.
    Over,
    /// No readable answer; the window waits for the next night.
    Left(&'static str),
    /// What stands.
    Done(T),
}

impl Night<'_> {
    /// Stage h over every card with facts not read before, a window per person in turn, until its
    /// money ends.
    pub(super) fn cards(&mut self) -> Result<Stop, Fail> {
        let (garden, archive) = (self.garden()?, self.archive()?);
        // Answers longer than expected may take stages a and c over their part of the budget.
        let over = (self.budget.spent - self.budget.limit).max(0.0);
        let taken = over.min(self.card_budget.limit);
        self.card_budget.limit -= taken;
        self.budget.limit += taken;
        self.totals.cards = Some(Cards::default());
        self.spender = Spender::Card;
        self.judge_model = None;
        let stop = self.card_walk(&garden, &archive);
        self.spender = Spender::Extraction;
        stop
    }

    #[cold]
    fn card_walk(&mut self, garden: &Garden, archive: &Archive) -> Result<Stop, Fail> {
        let mut left: Vec<String> = Vec::new();
        let mut turn: Vec<String> = Vec::new();
        loop {
            let skip = left.iter().chain(&turn).cloned().collect();
            let Some(card) = self.next_card(garden, skip)? else {
                if turn.is_empty() {
                    return Ok(Stop::Done);
                }
                turn.clear();
                continue;
            };
            match self.compare_homes(garden, archive, &card)? {
                Checked::Over => return Ok(Stop::SpendLimit),
                Checked::Left(why) => {
                    self.leave_card(why)?;
                    left.push(card.entity);
                    continue;
                }
                Checked::Done(()) => {}
            }
            if card.homes.is_some() && card.facts.iter().all(|f| f.checked) {
                turn.push(card.entity);
                continue;
            }
            let today = self.today();
            let Some(shown) = Shown::new(&today, &card, self.card_prompt_budget()) else {
                self.leave_card("no new fact fits the prompt")?;
                left.push(card.entity);
                continue;
            };
            let findings = match self.check_card(archive, &card, &shown)? {
                Checked::Over => return Ok(Stop::SpendLimit),
                Checked::Left(why) => {
                    self.leave_card(why)?;
                    left.push(card.entity);
                    continue;
                }
                Checked::Done(findings) => findings,
            };
            let request = CardDoneRequest {
                entity: card.entity.clone(),
                judge: self.judge_label(CARD_PROMPT_VERSION),
                checked: shown.read(),
                findings,
                homes: None,
            };
            self.hand_over(garden, &request)?;
            self.totals.cards.get_or_insert_default().checked += 1;
            turn.push(card.entity);
        }
    }

    /// Sends what a check found and counts what the garden did with it.
    #[cold]
    fn hand_over(&mut self, garden: &Garden, request: &CardDoneRequest) -> Result<(), Fail> {
        // A repeat finds the pairs settled and the questions asked.
        let outcomes = self
            .send(Repeat::Always, || garden.card_done(request))?
            .outcomes;
        let counts = self.totals.cards.get_or_insert_default();
        counts.facts += request.checked.len() as u64;
        counts.count(&outcomes);
        let applied: Vec<&str> = outcomes.iter().map(|o| o.applied.as_str()).collect();
        let homes = request.homes.as_ref().map_or(0, Vec::len);
        self.line(
            &json!({"type": "card", "outcome": "done", "facts": request.checked.len(),
            "homes": homes, "applied": applied}),
        )
    }

    /// Compares the places where the person of `card` lives now by the lines of their sources and
    /// hands over what the garden is to do with each: they are one place, one replaced the other,
    /// or the owner is asked.
    #[cold]
    fn compare_homes(
        &mut self,
        garden: &Garden,
        archive: &Archive,
        card: &PersonCard,
    ) -> Result<Checked<()>, Fail> {
        let homes = card_check::homes(card);
        if homes.len() < 2 {
            return Ok(Checked::Done(()));
        }
        let mut sources = HashMap::new();
        let mut shown = Vec::with_capacity(homes.len());
        for &home in &homes {
            shown.push((home, self.lines_at(archive, home, &mut sources)?));
        }
        let prompt = card_check::render_homes(&self.today(), card, &shown);
        let (answer, ..) = self.extract(HOMES_SYSTEM, &prompt, false, |text| {
            card_check::parse_homes(text, &homes)
        })?;
        let found = match answer {
            Extracted::OverBudget => return Ok(Checked::Over),
            Extracted::Failed(why) => return Ok(Checked::Left(why)),
            Extracted::Answer(found) => found,
        };
        let request = CardDoneRequest {
            entity: card.entity.clone(),
            judge: self.judge_label(CARD_PROMPT_VERSION),
            checked: Vec::new(),
            findings: found.iter().map(Found::wire).collect(),
            homes: Some(
                homes
                    .iter()
                    .filter_map(|h| h.fact.fact_id.clone())
                    .collect(),
            ),
        };
        self.hand_over(garden, &request)?;
        self.totals.cards.get_or_insert_default().homes += 1;
        Ok(Checked::Done(()))
    }

    /// The next card of anyone but `skip`.
    #[cold]
    fn next_card(
        &mut self,
        garden: &Garden,
        skip: Vec<String>,
    ) -> Result<Option<PersonCard>, Fail> {
        let request = CardTakeRequest {
            min_facts: self.settings.summary_min_facts as u64,
            limit: Some(WINDOW),
            skip: Some(skip),
        };
        Ok(self
            .send(Repeat::Always, || garden.card_take(&request))?
            .card)
    }

    /// Counts a window as left and writes the report line that says `why`.
    fn leave_card(&mut self, why: &str) -> Result<(), Fail> {
        self.totals.cards.get_or_insert_default().left += 1;
        self.line(&json!({"type": "card", "outcome": "left", "why": why}))
    }

    /// Estimated prompt tokens of the lines of one card.
    fn card_prompt_budget(&self) -> u64 {
        self.settings
            .max_prompt_tokens
            .min(MAX_CARD_PROMPT_TOKENS)
            .saturating_sub(estimate_tokens(CARD_SYSTEM))
    }

    /// Asks what on the card `shown` does not fit together and checks it against the sources.
    #[cold]
    fn check_card(
        &mut self,
        archive: &Archive,
        card: &PersonCard,
        shown: &Shown<'_>,
    ) -> Result<Checked<Vec<CardFinding>>, Fail> {
        let (answer, ..) = self.extract(CARD_SYSTEM, &shown.prompt, false, |text| {
            card_check::parse(text, shown)
        })?;
        let found = match answer {
            Extracted::OverBudget => return Ok(Checked::Over),
            Extracted::Failed(why) => return Ok(Checked::Left(why)),
            Extracted::Answer(found) => found,
        };
        // The places where the person lives were compared by themselves.
        let compared = |f: &CardFact| {
            f.fact
                .fact_id
                .as_ref()
                .is_some_and(|id| card.homes.iter().flatten().any(|h| h == id))
        };
        let found = found
            .into_iter()
            .filter(|f| !(compared(f.fact) && f.other.is_some_and(compared)));
        let (plain, claims): (Vec<_>, Vec<_>) =
            found.partition(|f| f.relation == CardRelation::Duplicate);
        let mut stand: Vec<Found<'_>> = Vec::new();
        let mut sources = HashMap::new();
        let mut asked = Vec::new();
        for claim in claims {
            let evidence = Evidence {
                first: self.lines_at(archive, claim.fact, &mut sources)?,
                second: match claim.other {
                    Some(other) => self.lines_at(archive, other, &mut sources)?,
                    None => Vec::new(),
                },
            };
            asked.push((claim, evidence));
        }
        for batch in asked.chunks(VERIFY_BATCH) {
            let prompt = card_check::render_verify(card, batch);
            let (answer, ..) = self.extract(VERIFY_SYSTEM, &prompt, false, |text| {
                card_check::parse_verify(text, batch.len())
            })?;
            let verdicts = match answer {
                Extracted::OverBudget => return Ok(Checked::Over),
                Extracted::Failed(why) => return Ok(Checked::Left(why)),
                Extracted::Answer(verdicts) => verdicts,
            };
            for ((claim, _), (verdict, note)) in batch.iter().zip(verdicts) {
                match card_check::settled(claim.clone(), verdict, note) {
                    Some(found) => stand.push(found),
                    None => self.totals.cards.get_or_insert_default().refuted += 1,
                }
            }
        }
        // Duplicates last: a fact another finding needs is still current for it.
        stand.extend(plain);
        Ok(Checked::Done(stand.iter().map(Found::wire).collect()))
    }

    /// The lines of the source of `fact` around the time it was said; none when its source is no
    /// item of the archive or cannot be read.
    #[cold]
    fn lines_at(
        &mut self,
        archive: &Archive,
        fact: &CardFact,
        sources: &mut HashMap<String, Vec<Line>>,
    ) -> Result<Vec<String>, Fail> {
        let Some(id) = fact.fact.source_ref.strip_prefix("archive:") else {
            return Ok(Vec::new());
        };
        if !sources.contains_key(id) {
            let lines = self.source_lines(archive, id)?;
            sources.insert(id.to_owned(), lines);
        }
        let lines = &sources[id];
        Ok(if lines.is_empty() {
            Vec::new()
        } else {
            around(lines, fact.said_at)
        })
    }

    /// Every line of the archive item `id` with its time; none for an unknown item or one of more
    /// than [`MAX_PAGES`].
    fn source_lines(&mut self, archive: &Archive, id: &str) -> Result<Vec<Line>, Fail> {
        let unknown = |e: &client::Error| {
            let why = e.to_string();
            why.contains("not_found") || why.contains("invalid")
        };
        let Some(Original { bytes, entry }) = self.original(archive, id, unknown)? else {
            return Ok(Vec::new());
        };
        let name = entry.as_ref().map_or("", |e| e.external_id.as_str());
        let text = String::from_utf8_lossy(&bytes);
        Ok(queue::dated_lines(
            &text,
            name,
            entry.as_ref().and_then(|e| e.at),
        ))
    }

    /// The archive item `id`; `None` for one the archive refuses with an error that is `unreadable`,
    /// or one of more than [`MAX_PAGES`].
    pub(super) fn original(
        &mut self,
        archive: &Archive,
        id: &str,
        unreadable: fn(&client::Error) -> bool,
    ) -> Result<Option<Original>, Fail> {
        let mut bytes = Vec::new();
        loop {
            let request = ReadRequest {
                id: id.to_owned(),
                offset: Some(bytes.len() as u64),
                length: Some(PAGE_BYTES),
            };
            let answer = self.send(Repeat::Always, || match archive.read(&request) {
                Err(e) if unreadable(&e) => Ok(None),
                answer => answer.map(Some),
            })?;
            let Some(answer) = answer else {
                return Ok(None);
            };
            let page = crate::tools::archive::decode(&answer.bytes_b64)
                .ok_or("archive: bytes_b64 is not base64")?;
            let ended = page.is_empty();
            bytes.extend(page);
            if ended || bytes.len() as u64 >= answer.len {
                let entry = answer.entries.into_iter().next();
                return Ok(Some(Original { bytes, entry }));
            }
            if answer.len > PAGE_BYTES * MAX_PAGES {
                return Ok(None);
            }
        }
    }

    /// The first window of everyone due, read only, and the calls the check would make for them;
    /// what the findings cost is not known before.
    #[cold]
    pub(super) fn dry_cards(&mut self) -> Result<Stop, Fail> {
        let garden = self.garden()?;
        let mut estimate = Estimate::default();
        let mut seen = Vec::new();
        while let Some(card) = self.next_card(&garden, seen.clone())? {
            estimate.items += 1;
            let homes = card_check::homes(&card);
            if homes.len() > 1 {
                let homes: Vec<_> = homes.into_iter().map(|h| (h, Vec::new())).collect();
                let prompt = card_check::render_homes(&self.today(), &card, &homes);
                self.estimate_call(&mut estimate, HOMES_SYSTEM, &prompt);
            }
            if let Some(shown) = Shown::new(&self.today(), &card, self.card_prompt_budget()) {
                self.estimate_call(&mut estimate, CARD_SYSTEM, &shown.prompt);
            }
            seen.push(card.entity);
        }
        self.print(Stage::Cards, &estimate)?;
        Ok(Stop::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_is_shown_the_lines_around_the_time_it_was_said() {
        let lines: Vec<Line> = (0..40_i32)
            .map(|n| (Some(f64::from(n) * 86_400.0), format!("Ada: line {n}")))
            .collect();
        let shown = around(&lines, 20.2 * 86_400.0);
        assert_eq!(shown.len(), 2 * AROUND + 1);
        assert_eq!(shown[AROUND], "1970-01-21 Ada: line 20");
        assert_eq!(around(&lines, -5.0)[0], "1970-01-01 Ada: line 0");
        let undated = [(None, "a note".to_owned())];
        assert_eq!(around(&undated, 0.0), ["a note"]);
    }
}
