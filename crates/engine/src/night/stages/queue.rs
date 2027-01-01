//! Stage c (ADR-0186): the night takes stock of the sources `night.sources` lists, or of every
//! source the archive names when it is `*`, screens duplicates and machine output without the
//! model, has the model label samples of each group within a share of the budget, ranks the
//! groups, spends the rest of the budget across them by rank and writes the queue of what is left
//! to the state directory: `queue.json` (the groups by rank), `queue-units.tsv` (the units left,
//! in the order a later night takes them), `entries.tsv` (what became of each entry),
//! `queue-done.txt` (the units done, read by the next night) and `queue-refused.tsv` (the units the
//! model refused, which later nights leave out).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "token counts, shares and scores are estimates"
)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use super::counterpart::{self, Chats, Counterpart};
use super::{
    Estimate, Extracted, Fail, MAX_TOKENS, Night, REFUSED, Repeat, STATE, Screened, Stage, Stop,
    TRIES, Usage, history_proposal, need, tally, tried,
};
use crate::night::PACK_ANSWER_TOKENS;
use crate::night::client::{self, Archive, Garden, LIST_PAGE, runs};
use crate::night::document;
use crate::night::extract::{
    self, About, CallError, Candidate, History, Model, QUEUE_SYSTEM, Reply,
};
use crate::night::inventory::{
    self, DOC_CHARS, Group, Groups, HEAD_CHARS, LABEL_BATCH, LABEL_FULL_SHARE, LABEL_MIN_TOKENS,
    LABEL_SHARE, LABEL_SYSTEM, PART_BYTES, SHORT_BATCH, Seen, Shape, UNIT_TOKENS, Verdict,
};
use crate::night::people;
use crate::night::render::{self, Message};
use crate::night::spend::estimate_tokens;
use crate::night::state::{Cursor, Source};
use crate::wire::c4g::StopReason;
use crate::wire::c7::{
    EntityKind, PersonIdentifier, ProposalStatus, ProposeRequest, SeedbedDoneItem, SourceKind,
};
use crate::wire::c10::{ForestLink, ForestPutRequest, ListRequest, Listed, Producer, ReadRequest};
use crate::zone;

/// The file of the units done, one `source<TAB>unit<TAB>seq` per line: a unit and the highest
/// entry `seq` it covered. A line `source<TAB>unit<TAB>@time` covers the unit's entries stored by
/// `time`, in seconds since the epoch, until a night takes stock of the source.
const DONE: &str = "queue-done.txt";
/// The file of the units the model refused, one `source<TAB>unit<TAB>seq<TAB>nights<TAB>route` per
/// line: a unit, the highest entry `seq` it covered, the nights it was refused on and the route of
/// the last one. A night on that route leaves the unit out; on another route, or with another word
/// in the line's route, the unit is sent again.
const REFUSALS: &str = "queue-refused.tsv";
/// Most share of the extraction budget the units that ask to remember take before the rest.
const REMEMBER_SHARE: f64 = 0.15;
/// Characters of one line of a document's text.
const LINE_CHARS: usize = 600;
/// Estimated tokens under which a unit is sent in a pack with the next small units of its group.
const PACK_SMALL: u64 = 2_500;
/// Most units of one pack.
const PACK_UNITS: usize = 16;

/// The most entries a forest record links (C10 `forest_put`), so the most one call holds.
const RECORD_ENTRIES: usize = 1_000;

/// The least estimated tokens of messages a call has room for, however small
/// `night.max_prompt_tokens`: the system prompt alone can pass it.
const LEAST_TRANSCRIPT: u64 = 1_000;

/// What became of a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    /// In a call in flight.
    Taken,
    /// Done before this run, by an earlier night or the walk.
    Earlier,
    /// Sent by this run; in a dry run, estimated.
    Sent,
    /// Read by this run and without a text to send.
    Blank,
    Failed,
    /// Refused by the model, in this run or an earlier one on the same route.
    Refused,
}

impl State {
    /// Whether nothing of the unit is left to send.
    fn done(self) -> bool {
        matches!(self, Self::Earlier | Self::Sent | Self::Blank)
    }

    /// Whether no later night sends the unit as things stand: it is done, or the model refused it.
    fn closed(self) -> bool {
        self.done() || self == Self::Refused
    }
}

/// One unit of the queue: a run of a session's or dialogue's messages, a whole document, a
/// part of a longer document, or a run of a file's slices.
#[derive(Debug, Clone)]
struct Unit {
    group: u32,
    source: u16,
    key: String,
    shape: Shape,
    seqs: Vec<u64>,
    /// The item of a document part, read by range.
    id: String,
    /// The part of a document read by range, from 1; 0 for any other unit.
    part: u32,
    tokens: u64,
    at: f64,
    remember: bool,
    /// Sent alone: its pack's answer hit `max_tokens` or was refused in this run, or a call cut it.
    alone: bool,
    /// The messages of it the calls of this run sent, when one call did not hold them all.
    sent: usize,
    state: State,
}

impl Unit {
    /// The session of a unit of messages: its key without the number of its part.
    fn session(&self) -> &str {
        if self.part > 1
            && let Some((session, _)) = self.key.rsplit_once('#')
        {
            return session;
        }
        &self.key
    }

    /// Puts the unit back in the queue after a call that held only its next `kept` messages.
    fn cut(&mut self, kept: usize) {
        self.state = State::Pending;
        self.alone = true;
        self.sent += kept;
    }
}

/// One entry of the stock.
#[derive(Debug, Clone, Copy)]
struct Row {
    seq: u64,
    source: u16,
    group: u32,
    /// Its first unit; `u32::MAX` for none.
    unit: u32,
    /// The units of a document read in parts.
    parts: u32,
    verdict: Verdict,
    /// Left out of its unit by [`leave_walked`].
    walked: bool,
}

/// A kept message of the source being cut, for [`leave_walked`].
struct MessageRow {
    row: usize,
    tokens: u64,
    remember: bool,
    /// Whether it is of the kind the walk sent: the owner's or the assistant's, in a session.
    turn: bool,
}

/// A kept slice, resolved once every whole file is known.
struct SliceRow {
    row: usize,
    file: String,
    number: u64,
    head: u64,
    tokens: u64,
    at: f64,
}

/// People whose held facts may fail to reach the garden before a run stops trying the rest.
const RELEASE_FAILURES: usize = 3;

/// The stock of the archive.
#[derive(Default)]
struct Stock {
    sources: Vec<String>,
    groups: Groups,
    units: Vec<Unit>,
    rows: Vec<Row>,
    /// The open message unit of each session or dialogue.
    open: HashMap<String, u32>,
    /// The head of each kept whole file.
    files: HashMap<String, u64>,
    slices: Vec<SliceRow>,
    /// The messages of the source being cut.
    messages: Vec<MessageRow>,
    /// What tells whom a private chat is with.
    chats: Chats,
    /// The long document just taken, until [`Stock::cut_parts`].
    long: Option<LongText>,
    /// The units the model refused, those of sources this run does not read among them.
    refusals: Refusals,
}

/// A text document too long for one unit, not cut into its parts yet.
struct LongText {
    row: usize,
    /// The unit each part is made from: the document's key, item and entry, and the estimated
    /// tokens of one part.
    base: Unit,
    /// The bytes its indexed text and the characters of its head suggest.
    guess: u64,
}

impl Stock {
    /// Makes the units of the parts of `long`, whose original holds `bytes`.
    fn cut_parts(&mut self, long: LongText, bytes: u64, cover: &Cover) {
        let LongText { row, base, .. } = long;
        let parts = bytes.div_ceil(PART_BYTES).max(1) as u32;
        self.rows[row].unit = self.units.len() as u32;
        self.rows[row].parts = parts;
        for part in 1..=parts {
            let key = format!("{}#p{part}", base.key);
            let state = cover.state(&key, self.rows[row].seq);
            self.unit(Unit {
                key,
                part,
                state,
                ..base.clone()
            });
        }
    }

    fn unit(&mut self, unit: Unit) -> u32 {
        self.units.push(unit);
        (self.units.len() - 1) as u32
    }

    /// The units `row` is in: its one unit, or every part of a document read in parts.
    fn units_of(&self, row: &Row) -> &[Unit] {
        if row.unit == u32::MAX {
            return &[];
        }
        let first = row.unit as usize;
        &self.units[first..first + row.parts.max(1) as usize]
    }

    /// Adds `seq` of `tokens` to the open unit of `session`, or to a new part when it would pass
    /// [`UNIT_TOKENS`] or when an earlier night closed the open unit before `seq`
    /// ([`Cover::takes`]); the unit's index. A new part is done when `cover` covers `seq` for its
    /// key.
    fn message(&mut self, open: &str, base: Unit, seq: u64, tokens: u64, cover: &Cover) -> u32 {
        if let Some(&at) = self.open.get(open) {
            let unit = &mut self.units[at as usize];
            let fits = unit.tokens + tokens <= UNIT_TOKENS || unit.seqs.is_empty();
            if fits && cover.takes(unit, seq) {
                unit.seqs.push(seq);
                unit.tokens += tokens;
                unit.remember |= base.remember;
                return at;
            }
        }
        let n = self
            .open
            .get(open)
            .map_or(1, |&at| self.units[at as usize].part + 1);
        let key = if n == 1 {
            base.key.clone()
        } else {
            format!("{}#{n}", base.key)
        };
        let state = cover.state(&key, seq);
        let at = self.unit(Unit {
            key,
            part: n,
            seqs: vec![seq],
            tokens,
            state,
            ..base
        });
        self.open.insert(open.to_owned(), at);
        at
    }
}

impl Night<'_> {
    /// Stage c.
    #[cold]
    pub(super) fn queue(&mut self) -> Result<Stop, Fail> {
        let garden = self.garden()?;
        let archive = self.archive()?;
        let dir = need(self.state.as_ref(), STATE)?;
        let floor = self.cursor()?;
        self.pull(&archive);
        let mut done = self.done_before()?;
        self.people = people::Ledger::read(&dir)
            .map_err(|e| format!("{}: {e}", dir.join(people::FILE).display()))?;
        let unsettled = !done.legacy.is_empty();
        let mut stock = self.stock(&archive, &mut done, &floor)?;
        stock.refusals = std::mem::take(&mut done.refusals);
        if unsettled {
            if self.settings.every_source() {
                done.settle_rest();
            }
            write_done(&dir, &done).map_err(|e| format!("{}: {e}", dir.join(DONE).display()))?;
        }
        self.totals.stock_entries = stock.rows.len() as u64;
        self.totals.stock_groups = stock.groups.list.len() as u64;
        self.identify_known(&garden, &archive, &stock.sources, &mut stock.chats)?;
        self.label(&mut stock)?;
        let order = self.rank(&mut stock);
        let stop = self.spend(&garden, &archive, &mut stock, &order, &dir);
        let released = match stop {
            Ok(_) => self.release_people(&garden),
            Err(_) => Ok(()),
        };
        // First the ledger: its facts are nowhere else, and the queue is made anew each night.
        self.write_people(&dir)?;
        write_queue(&stock, &order, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        self.count_sources(&stock);
        let stop = stop?;
        released?;
        let waiting = stock
            .units
            .iter()
            .filter(|u| u.state == State::Failed)
            .count() as u64;
        self.totals.waiting = waiting;
        match stop {
            Stop::Done if waiting > 0 => Ok(Stop::DoneWithFailures),
            stop => Ok(stop),
        }
    }

    fn write_people(&self, dir: &Path) -> Result<(), Fail> {
        self.people
            .write(dir)
            .map_err(|e| format!("{}: {e}", dir.join(people::FILE).display()))
    }

    /// The dry run of [`Night::queue`]: the same stock, then the calls of every pending unit by
    /// rank, each read and priced by its prompt, up to `--limit-sessions` calls. The groups are
    /// ranked without labels, and neither the budget nor the quotas stop it.
    #[cold]
    pub(super) fn dry_queue(&mut self) -> Result<Stop, Fail> {
        let archive = self.archive()?;
        let floor = self.cursor()?;
        let mut done = self.done_before()?;
        let mut stock = self.stock(&archive, &mut done, &floor)?;
        let order = self.rank(&mut stock);
        let queues = unit_order(&stock);
        let mut estimate = Estimate {
            items: stock.rows.len() as u64,
            ..Estimate::default()
        };
        let limit = self.options.limit_sessions.unwrap_or(u64::MAX);
        for &g in &order {
            let mut next = 0;
            while let Some(&u) = queues[g].get(next).filter(|_| self.tried < limit) {
                if stock.units[u].state != State::Pending {
                    next += 1;
                    continue;
                }
                let units = self.pack(&stock, &queues[g], &mut next);
                let Some(job) = self.prepare(&archive, &mut stock, &units)? else {
                    continue;
                };
                estimate.sessions += job.units.len() as u64;
                estimate.messages += job.kept as u64;
                self.estimate_call(&mut estimate, QUEUE_SYSTEM, &job.prompt);
                for &sent in &job.units {
                    stock.units[sent].state = State::Sent;
                }
                if job.ends[0] > job.kept {
                    for &rest in &job.units {
                        stock.units[rest].state = State::Pending;
                    }
                    stock.units[job.units[0]].cut(job.kept);
                    estimate.sessions -= job.units.len() as u64;
                    next = 0;
                }
            }
        }
        self.count_sources(&stock);
        self.print(Stage::History, &estimate)?;
        Ok(Stop::Done)
    }

    /// The walk's cursor; a fresh one without a state directory or a cursor in it.
    fn cursor(&self) -> Result<Cursor, Fail> {
        self.state.as_ref().map_or_else(
            || Ok(Cursor::default()),
            |dir| Cursor::load(dir).map_err(|e| format!("{}: {e}", dir.display())),
        )
    }

    /// The units earlier nights marked done or refused; none without a state directory.
    fn done_before(&self) -> Result<Done, Fail> {
        self.state.as_ref().map_or_else(
            || Ok(Done::default()),
            |dir| {
                let mut done =
                    read_done(dir).map_err(|e| format!("{}: {e}", dir.join(DONE).display()))?;
                done.refusals = read_refusals(dir)
                    .map_err(|e| format!("{}: {e}", dir.join(REFUSALS).display()))?;
                done.route.clone_from(&self.settings.route);
                Ok(done)
            },
        )
    }

    /// The sources stage c reads: those `night.sources` lists, in its order, or every source the
    /// archive names.
    fn sources(&mut self, archive: &Archive) -> Result<Vec<String>, Fail> {
        if !self.settings.every_source() {
            return Ok(self.settings.sources.clone());
        }
        let named = self.send(Repeat::Always, || archive.sources())?;
        Ok(named.sources.into_iter().map(|s| s.source).collect())
    }

    /// Takes stock of [`Night::sources`], page by page with the head of each text, each unit
    /// `done` covers already done, and leaves out what the walk's cursor `floor` covers; settles
    /// the lines of `done` that cover a time of every source read.
    #[cold]
    fn stock(&mut self, archive: &Archive, done: &mut Done, floor: &Cursor) -> Result<Stock, Fail> {
        let sources = self.sources(archive)?;
        let mut stock = Stock::default();
        let mut seen = Seen::default();
        let message_chars = self.settings.message_chars as u64;
        for (s, source) in sources.iter().enumerate() {
            let s = s as u16;
            stock.sources.push(source.clone());
            let written = done.written(source);
            let mut after = 0;
            let mut legacy = 0;
            loop {
                let page = self.send(Repeat::Always, || {
                    archive.list(&ListRequest {
                        source: source.clone(),
                        after: Some(after),
                        limit: Some(LIST_PAGE),
                        text_chars: Some(HEAD_CHARS),
                        lengths: Some(true),
                    })
                })?;
                for entry in &page.entries {
                    after = entry.seq;
                    if written.is_some_and(|at| entry.put_at <= at) {
                        legacy = entry.seq;
                    }
                    let cover = Cover {
                        done,
                        source,
                        legacy,
                    };
                    take(
                        &mut stock,
                        &mut seen,
                        s,
                        source,
                        entry,
                        message_chars,
                        &cover,
                    );
                    if let Some(long) = stock.long.take() {
                        let bytes = self.length(archive, &long)?;
                        stock.cut_parts(long, bytes, &cover);
                    }
                }
                if !page.more || page.entries.is_empty() {
                    break;
                }
            }
            leave_walked(&mut stock, floor.get(source));
            done.settle(source, legacy);
        }
        resolve_slices(&mut stock, done);
        let line = json!({
            "type": "stock",
            "sources": stock.sources,
            "entries": stock.rows.len(),
            "groups": stock.groups.list.len(),
            "units": stock.units.len(),
            "done_before": stock.units.iter().filter(|u| u.state.done()).count(),
            "refused_before": stock.units.iter().filter(|u| u.state == State::Refused).count(),
        });
        self.line(&line)?;
        Ok(stock)
    }

    /// Labels every group with kept text, the likeliest first (ADR-0186 section 8): full cards
    /// of the groups of [`LABEL_MIN_TOKENS`] or more in calls of [`LABEL_BATCH`] until the label
    /// calls spent [`LABEL_FULL_SHARE`] of the extraction budget, then short cards of one sample
    /// of every group left in calls of [`SHORT_BATCH`] until they spent [`LABEL_SHARE`], then
    /// the label of the labelled group nearest by key for any group still without one. No call
    /// when every unit left fits the budget.
    fn label(&mut self, stock: &mut Stock) -> Result<(), Fail> {
        // Labels only rank the groups: when every unit left fits the budget, none is needed.
        let left: u64 = stock
            .units
            .iter()
            .filter(|u| u.state == State::Pending)
            .map(|u| u.tokens)
            .sum();
        let price = self.settings.prices.input.max(f64::MIN_POSITIVE);
        let budget = (self.budget.left() / price * 1e6) as u64;
        if left <= budget {
            return Ok(());
        }
        let now = crate::journal::unix_now() as f64;
        let mut todo: Vec<usize> = (0..stock.groups.list.len())
            .filter(|&g| stock.groups.list[g].kept() > 0)
            .collect();
        let prior: Vec<f64> = stock
            .groups
            .list
            .iter()
            .map(|g| inventory::score(g, now) * (g.kept() as f64).ln_1p())
            .collect();
        crate::sort::sort_by(&mut todo, |&a, &b| prior[b].total_cmp(&prior[a]));
        let start = self.budget.spent;
        let full: Vec<usize> = todo
            .iter()
            .copied()
            .filter(|&g| stock.groups.list[g].kept() >= LABEL_MIN_TOKENS)
            .collect();
        let cap = start + self.budget.limit * LABEL_FULL_SHARE;
        self.totals.labelled_groups += self.label_calls(stock, &full, false, cap)?;
        let rest: Vec<usize> = todo
            .iter()
            .copied()
            .filter(|&g| stock.groups.list[g].label.is_none())
            .collect();
        let cap = start + self.budget.limit * LABEL_SHARE;
        self.totals.labelled_short += self.label_calls(stock, &rest, true, cap)?;
        self.totals.labelled_kin += inventory::kin_labels(&mut stock.groups.list, &todo);
        Ok(())
    }

    /// Label calls over `groups` in their order, full or `short` cards, while the extraction
    /// budget's spend is under `cap`; the groups labelled.
    #[cold]
    fn label_calls(
        &mut self,
        stock: &mut Stock,
        groups: &[usize],
        short: bool,
        cap: f64,
    ) -> Result<u64, Fail> {
        let size = if short { SHORT_BATCH } else { LABEL_BATCH };
        let mut done = 0u64;
        for batch in groups.chunks(size) {
            if self.budget.spent >= cap {
                break;
            }
            let prompt: String = batch
                .iter()
                .enumerate()
                .map(|(n, &g)| {
                    let group = &stock.groups.list[g];
                    let card = if short {
                        group.short_card(n + 1)
                    } else {
                        group.card(n + 1)
                    };
                    card + "\n"
                })
                .collect();
            let count = batch.len();
            let (answer, attempts, usage) = self.extract(LABEL_SYSTEM, &prompt, false, |t| {
                inventory::parse_labels(t, count)
            })?;
            let cards = if short { "short" } else { "card" };
            let labels = match answer {
                Extracted::Answer(labels) => labels,
                Extracted::OverBudget => break,
                Extracted::Failed(why) => {
                    self.line(&json!({"type": "label", "cards": cards, "groups": count,
                        "outcome": "left", "why": why, "attempts": attempts,
                        "tokens_in": usage.0, "tokens_out": usage.1, "usd": usage.2}))?;
                    continue;
                }
            };
            let labelled = labels.len();
            for (n, mut label) in labels {
                label.from = cards;
                stock.groups.list[batch[n - 1]].label = Some(label);
            }
            done += labelled as u64;
            self.line(
                &json!({"type": "label", "cards": cards, "groups": count, "labelled": labelled,
                "outcome": "done", "attempts": attempts, "tokens_in": usage.0,
                "tokens_out": usage.1, "usd": usage.2}),
            )?;
        }
        Ok(done)
    }

    /// Scores and ranks the groups and gives each its quota of the budget left; the groups by
    /// rank.
    #[cold]
    fn rank(&mut self, stock: &mut Stock) -> Vec<usize> {
        let now = crate::journal::unix_now() as f64;
        let groups = &mut stock.groups.list;
        for group in groups.iter_mut() {
            group.score = inventory::score(group, now);
        }
        let mut order: Vec<usize> = (0..groups.len()).collect();
        crate::sort::sort_by(&mut order, |&a, &b| {
            groups[b]
                .score
                .total_cmp(&groups[a].score)
                .then(groups[b].kept().cmp(&groups[a].kept()))
        });
        for (rank, &g) in order.iter().enumerate() {
            groups[g].rank = rank as u32 + 1;
        }
        let mut left = vec![0u64; groups.len()];
        for unit in stock.units.iter().filter(|u| u.state == State::Pending) {
            left[unit.group as usize] += unit.tokens;
        }
        let price = self.settings.prices.input.max(f64::MIN_POSITIVE);
        let budget = (self.budget.left() / price * 1e6) as u64;
        let scores: Vec<f64> = groups.iter().map(|g| g.score).collect();
        let quotas = inventory::quotas(&scores, &left, budget);
        for (group, quota) in groups.iter_mut().zip(quotas) {
            group.quota = quota;
        }
        order
    }

    /// Sends the units: first those that ask to remember, within [`REMEMBER_SHARE`] of the
    /// budget, by rank; then always the next unit of the group whose spend with that unit is
    /// the smallest share of its quota (ties by rank), so that the budget follows the quotas;
    /// a group whose next unit passes its quota waits until every other group's does too. Up
    /// to `night.concurrency` calls are in flight, each on a group of its own, when the model
    /// can be called from several threads; the callers only call the model. A caller thread the
    /// OS refuses leaves the stage on the callers already running, or on its own thread when none
    /// runs, with one `callers` report line.
    fn spend(
        &mut self,
        garden: &Garden,
        archive: &Archive,
        stock: &mut Stock,
        order: &[usize],
        dir: &Path,
    ) -> Result<Stop, Fail> {
        let width = self
            .settings
            .concurrency
            .clamp(1, crate::night::MAX_CONCURRENCY);
        let forks: Vec<Box<dyn Model + Send>> = if width > 1 {
            (1..=width)
                .map_while(|n| self.model.as_deref().and_then(|m| m.fork(n)))
                .collect()
        } else {
            Vec::new()
        };
        if forks.len() < 2 {
            let mut pool = Pool::Inline(VecDeque::new());
            return self.walk_queue(garden, archive, stock, order, dir, &mut pool, 1);
        }
        let asked = forks.len();
        let (jobs, taken) = mpsc::channel::<(usize, String)>();
        let (answered, answers) = mpsc::channel::<Answered>();
        let taken = Mutex::new(taken);
        let retry_base = self.settings.retry_base;
        let caller = self.settings.caller;
        std::thread::scope(|scope| {
            let mut running = 0;
            let mut refused = None;
            for (n, model) in (1..).zip(forks) {
                let answered = answered.clone();
                let taken = &taken;
                let spawned = caller(n)
                    .spawn_scoped(scope, move || work(model, taken, &answered, retry_base));
                if let Err(e) = spawned {
                    refused = Some(e);
                    break;
                }
                running += 1;
            }
            drop(answered);
            if let Some(e) = refused {
                self.line(
                    &json!({"type": "callers", "asked": asked, "running": running,
                    "why": format!("failed to spawn thread: {e}")}),
                )?;
            }
            if running == 0 {
                let mut pool = Pool::Inline(VecDeque::new());
                return self.walk_queue(garden, archive, stock, order, dir, &mut pool, 1);
            }
            let mut pool = Pool::Threads { jobs, answers };
            self.walk_queue(garden, archive, stock, order, dir, &mut pool, running)
        })
    }

    /// The walk of [`Night::spend`] over `pool` with at most `width` calls in flight.
    #[allow(
        clippy::too_many_arguments,
        reason = "the stage's clients, stock and state with the pool"
    )]
    #[cold]
    fn walk_queue(
        &mut self,
        garden: &Garden,
        archive: &Archive,
        stock: &mut Stock,
        order: &[usize],
        dir: &Path,
        pool: &mut Pool,
        width: usize,
    ) -> Result<Stop, Fail> {
        let queues = unit_order(stock);
        let mut first: Vec<usize> = queues
            .iter()
            .flatten()
            .copied()
            .filter(|&u| stock.units[u].remember)
            .collect();
        crate::sort::sort_by(&mut first, |&a, &b| {
            let (a, b) = (&stock.units[a], &stock.units[b]);
            stock.groups.list[a.group as usize]
                .rank
                .cmp(&stock.groups.list[b.group as usize].rank)
        });
        let cap = self.budget.spent + self.budget.limit * REMEMBER_SHARE;
        let mut next = vec![0usize; queues.len()];
        let mut flight = Flight::default();
        let mut stop: Option<Stop> = None;
        let mut remembering = true;
        loop {
            while stop.is_none() && flight.count < width {
                let units = if remembering {
                    let open = self.budget.spent + self.budget.reserved < cap;
                    let pick = first.iter().copied().find(|&u| {
                        stock.units[u].state == State::Pending
                            && !flight.busy.contains(&stock.units[u].group)
                    });
                    match pick {
                        Some(u) if open => vec![u],
                        None if open
                            && flight.count > 0
                            && first
                                .iter()
                                .any(|&u| stock.units[u].state == State::Pending) =>
                        {
                            // The rest ask in groups of calls in flight: wait for one.
                            break;
                        }
                        _ => {
                            remembering = false;
                            continue;
                        }
                    }
                } else {
                    let Some(g) = next_group(stock, order, &queues, &mut next, &flight.busy) else {
                        break;
                    };
                    self.pack(stock, &queues[g], &mut next[g])
                };
                if self.budget.exhausted() {
                    stop = Some(Stop::SpendLimit);
                    break;
                }
                if self.options.limit_sessions.is_some_and(|n| self.tried >= n) {
                    stop = Some(Stop::SessionLimit);
                    break;
                }
                let prepared = self
                    .prepare(archive, stock, &units)
                    .and_then(|job| blank_parts_done(stock, &units, dir).map(|()| job));
                let job = match prepared {
                    Ok(job) => job,
                    Err(e) => {
                        self.drain(pool, &mut flight);
                        return Err(e);
                    }
                };
                let Some(job) = job else {
                    continue;
                };
                if !self.budget.allows(job.cost) {
                    stop = Some(Stop::SpendLimit);
                    break;
                }
                for &u in &job.units {
                    stock.units[u].state = State::Taken;
                }
                self.submit(pool, &mut flight, job)?;
            }
            if flight.count == 0 {
                // Nothing in flight and nothing more to send: a limit, or every group is through.
                return Ok(stop.unwrap_or(Stop::Done));
            }
            let (id, reply, tries) = pool.answer(self)?;
            if let Err(e) = self.settle(
                garden,
                archive,
                stock,
                dir,
                pool,
                &mut flight,
                &mut next,
                id,
                reply,
                tries,
            ) {
                self.drain(pool, &mut flight);
                return Err(e);
            }
        }
    }

    /// Waits for the calls still in flight and charges them, before an error stops the run.
    #[cold]
    fn drain(&mut self, pool: &mut Pool, flight: &mut Flight) {
        while flight.count > 0 {
            let Ok((id, reply, _)) = pool.answer(self) else {
                break;
            };
            let job = self.land(flight, id);
            if let (Some(job), Ok(reply)) = (job, reply) {
                let _ = self.charge(&reply, job.estimate);
            }
        }
    }

    /// The units of one call from the next unit of a group's `queue`: that unit alone, or with
    /// the next small units of its group and source as a pack within
    /// [`Settings::pack_tokens`] and as many units as [`PACK_ANSWER_TOKENS`] each fit
    /// `max_tokens`.
    #[cold]
    fn pack(&self, stock: &Stock, queue: &[usize], next: &mut usize) -> Vec<usize> {
        let u = queue[*next];
        *next += 1;
        let unit = &stock.units[u];
        let limit = self.settings.pack_tokens;
        let single = |unit: &Unit| {
            unit.tokens >= PACK_SMALL
                || unit.remember
                || unit.alone
                || unit.seqs.len() > RECORD_ENTRIES
        };
        if limit == 0 || single(unit) {
            return vec![u];
        }
        let most = usize::try_from(self.settings.max_tokens / PACK_ANSWER_TOKENS)
            .unwrap_or(PACK_UNITS)
            .min(PACK_UNITS);
        let mut units = vec![u];
        let (mut tokens, mut entries) = (unit.tokens, unit.seqs.len());
        while *next < queue.len() && units.len() < most {
            let v = queue[*next];
            let other = &stock.units[v];
            if other.state != State::Pending {
                *next += 1;
                continue;
            }
            if single(other)
                || other.source != unit.source
                || tokens + other.tokens > limit
                || entries + other.seqs.len() > RECORD_ENTRIES
            {
                break;
            }
            tokens += other.tokens;
            entries += other.seqs.len();
            units.push(v);
            *next += 1;
        }
        units
    }

    /// Reads `units` and makes their call; `None` when none holds a message (each is done).
    #[cold]
    fn prepare(
        &mut self,
        archive: &Archive,
        stock: &mut Stock,
        units: &[usize],
    ) -> Result<Option<Job>, Fail> {
        let first = &stock.units[units[0]];
        let (group, source) = (first.group, first.source);
        let source = stock.sources[source as usize].clone();
        let mut job = Job {
            units: Vec::new(),
            group,
            source,
            retelling: false,
            messages: Vec::new(),
            ends: Vec::new(),
            people: Vec::new(),
            prompt: String::new(),
            kept: 0,
            attempt: 1,
            usage: (0, 0, 0.0),
            estimate: 0,
            cost: 0.0,
            why: "",
        };
        for &u in units {
            let unit = stock.units[u].clone();
            let mut messages = self.read_unit(archive, &job.source, &unit)?;
            messages.drain(..unit.sent.min(messages.len()));
            if messages.is_empty() {
                stock.units[u].state = State::Blank;
                continue;
            }
            let chats = &mut stock.chats;
            let with = self.counterpart(archive, chats, unit.source, unit.shape, unit.session())?;
            job.units.push(u);
            job.people.push(with);
            job.messages.extend(messages);
            job.ends.push(job.messages.len());
        }
        if job.units.is_empty() {
            return Ok(None);
        }
        let group = &stock.groups.list[group as usize];
        job.retelling = group.label.as_ref().is_some_and(|l| l.primary <= 1);
        let labels: Vec<String> = job
            .units
            .iter()
            .zip(&job.people)
            .map(|(&u, with)| counterpart::label(&stock.units[u].key, with.as_ref()))
            .collect();
        let header = header(&job.source, group, &labels, job.retelling);
        let budget = self
            .settings
            .max_prompt_tokens
            .saturating_sub(estimate_tokens(QUEUE_SYSTEM))
            .max(LEAST_TRANSCRIPT);
        let marks: Vec<(usize, &str)> = if labels.len() > 1 {
            std::iter::once(0)
                .chain(job.ends.iter().copied())
                .zip(labels.iter().map(String::as_str))
                .collect()
        } else {
            Vec::new()
        };
        let (prompt, kept) = transcript_of_entries(&header, &job.messages, &marks, budget);
        job.prompt = prompt;
        job.kept = kept;
        self.price(&mut job);
        self.tried += 1;
        Ok(Some(job))
    }

    /// Sets the estimated input of `job`'s next attempt and what the attempt reserves.
    fn price(&self, job: &mut Job) {
        job.estimate = estimate_tokens(QUEUE_SYSTEM) + estimate_tokens(&job.prompt);
        job.cost = self.call_cost(job.estimate, job.units.len());
    }

    /// Sends `job` and reserves its cost while it is in flight.
    #[cold]
    fn submit(&mut self, pool: &mut Pool, flight: &mut Flight, job: Job) -> Result<(), Fail> {
        self.budget.reserve(job.cost);
        flight.submit(pool, job)
    }

    /// Takes the answered call `id` out of `flight` and gives back what it reserved.
    fn land(&mut self, flight: &mut Flight, id: usize) -> Option<Job> {
        let job = flight.take(id)?;
        self.budget.release(job.cost);
        Some(job)
    }

    /// Takes the answer of call `id`: charges it, asks once more after a malformed answer (as
    /// [`Night::extract`] does), puts the units of a pack whose answer hit `max_tokens` or was
    /// refused back in their group's queue (rewinding its `next`), records a unit refused alone,
    /// and stores the facts and records of an answer that parses, a unit the call cut going back in
    /// the queue the same way.
    #[allow(
        clippy::too_many_arguments,
        reason = "the stage's clients, stock and state with the pool and one answer"
    )]
    #[cold]
    fn settle(
        &mut self,
        garden: &Garden,
        archive: &Archive,
        stock: &mut Stock,
        dir: &Path,
        pool: &mut Pool,
        flight: &mut Flight,
        next: &mut [usize],
        id: usize,
        reply: Result<Reply, CallError>,
        tries: u32,
    ) -> Result<(), Fail> {
        let Some(mut job) = self.land(flight, id) else {
            return Err(format!("night: an answer to no call ({id})"));
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(CallError::TooLong(_)) => {
                return self.leave(stock, &job, "too long for the model");
            }
            Err(CallError::Timeout(e) | CallError::Gateway(e)) => return Err(e),
            Err(CallError::Lost(e)) => return Err(tried(e, tries)),
        };
        let (tokens_in, tokens_out, usd) = self.charge(&reply, job.estimate);
        job.usage = (
            job.usage.0 + tokens_in,
            job.usage.1 + tokens_out,
            job.usage.2 + usd,
        );
        stock.groups.list[job.group as usize].spent += tokens_in;
        let why = if reply.stop == StopReason::MaxTokens {
            if job.units.len() > 1 {
                return self.split(stock, &job, next, MAX_TOKENS);
            }
            MAX_TOKENS
        } else if reply.stop == StopReason::Refusal {
            self.totals.model_refused += 1;
            if job.units.len() > 1 {
                return self.split(stock, &job, next, REFUSED);
            }
            return self.refuse(stock, &job, dir);
        } else {
            match extract::parse_history(&reply.text, job.kept) {
                Ok(history) => {
                    self.store(garden, archive, stock, dir, &job, history)?;
                    if stock.units[job.units[0]].state == State::Pending {
                        next[job.group as usize] = 0;
                    }
                    return Ok(());
                }
                Err(e) => {
                    if job.attempt == 1 {
                        job.prompt = extract::retry_prompt(&job.prompt, e);
                    }
                    e
                }
            }
        };
        job.why = why;
        if job.attempt >= 2 {
            return self.leave(stock, &job, why);
        }
        job.attempt += 1;
        self.price(&mut job);
        if !self.budget.allows(job.cost) {
            return self.leave(stock, &job, why);
        }
        self.submit(pool, flight, job)
    }

    /// Puts the units of the pack `job`, whose answer hit `max_tokens` or was refused (`why`), back
    /// in the queue, each to be sent alone in this run instead of the same pack again, with its
    /// line.
    #[cold]
    fn split(
        &mut self,
        stock: &mut Stock,
        job: &Job,
        next: &mut [usize],
        why: &'static str,
    ) -> Result<(), Fail> {
        self.totals.split += 1;
        for &u in &job.units {
            stock.units[u].state = State::Pending;
            stock.units[u].alone = true;
        }
        // Every unit before a group's `next` was taken, so the walk finds them again from 0.
        next[job.group as usize] = 0;
        let mut line = call_line(stock, job);
        line["outcome"] = "split".into();
        line["why"] = why.into();
        self.line(&line)
    }

    /// Records the unit of `job`, which the model refused alone, so that no later night on this
    /// route sends it, with its line.
    #[cold]
    fn refuse(&mut self, stock: &mut Stock, job: &Job, dir: &Path) -> Result<(), Fail> {
        let unit = &mut stock.units[job.units[0]];
        unit.state = State::Refused;
        let refusal = stock
            .refusals
            .entry(done_key(&job.source, &unit.key))
            .or_default();
        refusal.seq = unit.seqs.iter().copied().max().unwrap_or_default();
        refusal.nights += 1;
        refusal.route.clone_from(&self.settings.route);
        let nights = refusal.nights;
        write_refusals(dir, &stock.refusals)
            .map_err(|e| format!("{}: {e}", dir.join(REFUSALS).display()))?;
        let mut line = call_line(stock, job);
        line["outcome"] = "refused".into();
        line["why"] = REFUSED.into();
        line["nights"] = nights.into();
        self.line(&line)
    }

    /// Leaves the units of `job` failed for a later night, with its line.
    fn leave(&mut self, stock: &mut Stock, job: &Job, why: &'static str) -> Result<(), Fail> {
        self.totals.malformed += 1;
        for &u in &job.units {
            stock.units[u].state = State::Failed;
        }
        let mut line = call_line(stock, job);
        line["outcome"] = "left".into();
        line["why"] = why.into();
        self.line(&line)
    }

    /// The request of `candidate` from `message` of `job`, past the screen and weighed, with the
    /// identifier of its person; `retold` when it only retells.
    fn request(
        &mut self,
        job: &Job,
        candidate: &Candidate,
        message: &Message,
        retold: bool,
    ) -> Option<ProposeRequest> {
        self.totals.takes_back += u64::from(candidate.takes_back);
        let assistant = &self.settings.assistant_entity;
        let proposal = history_proposal(candidate, message, retold, assistant)
            .and_then(|request| weigh(candidate, retold, self.settings.min_matters, request));
        let mut request = self.totals.screen(proposal)?;
        request.identifiers = job.identifiers(candidate, &request);
        Some(request)
    }

    /// Proposes `candidates`, the facts of `job`'s answer; one about a person without a card goes
    /// to the ledger of people.
    #[cold]
    fn propose_candidates(
        &mut self,
        garden: &Garden,
        job: &Job,
        candidates: &[Candidate],
        seeded: &mut Vec<String>,
        refused: &mut u64,
    ) -> Result<(), Fail> {
        let messages = &job.messages[..job.kept];
        let now = crate::journal::unix_now() as f64;
        for candidate in candidates {
            let Some(message) = candidate.message.and_then(|n| messages.get(n - 1)) else {
                continue;
            };
            let retold = candidate.retold || job.retelling;
            let stated = message.observed();
            let Some(mut request) = self.request(job, candidate, message, retold) else {
                continue;
            };
            self.totals.retold += u64::from(retold);
            self.totals.age_owner(candidate, &mut request, stated, now);
            if candidate.about == About::Person {
                let topic = candidate.topic.unwrap_or("other");
                if matches!(topic, "preference" | "state") && people::age(&mut request, stated, now)
                {
                    self.totals.people_aged += 1;
                }
                if self.settings.person_min_facts > 1 {
                    // Only a first-hand fact that matters most gives a card at once.
                    let close = candidate.close
                        && request.source_kind != Some(SourceKind::Agent)
                        && candidate.matters.unwrap_or(3) >= 3;
                    let admitted = self.people.admit(&candidate.entity, topic, close, request);
                    match admitted {
                        people::Admitted::Propose(fact) => request = *fact,
                        people::Admitted::Due => {
                            let key = people::key(&candidate.entity);
                            let took = self.propose_held(garden, &key, seeded, refused)?;
                            // The fact itself is new, not released.
                            self.totals.people_released -= u64::from(took > 0);
                            continue;
                        }
                        people::Admitted::RepeatedDue => {
                            self.totals.people_held += 1;
                            let key = people::key(&candidate.entity);
                            self.propose_held(garden, &key, seeded, refused)?;
                            continue;
                        }
                        people::Admitted::Held | people::Admitted::Repeated => {
                            self.totals.people_held += 1;
                            continue;
                        }
                    }
                }
            }
            self.propose_one(garden, &request, seeded, refused)?;
        }
        Ok(())
    }

    /// Proposes the candidates of `job`'s answer, hands the seeded ones to `seedbed_done`, and
    /// writes a forest record of each unit the transcript held whole, each then done. Of a first
    /// unit it did not, the record is of the messages it held, and the rest stays pending: the
    /// unit is done only when all of it was sent.
    #[cold]
    fn store(
        &mut self,
        garden: &Garden,
        archive: &Archive,
        stock: &mut Stock,
        dir: &Path,
        job: &Job,
        history: History,
    ) -> Result<(), Fail> {
        let History {
            summary,
            candidates,
            dropped,
        } = history;
        let mut line = call_line(stock, job);
        let kept = job.kept;
        let mut seeded: Vec<String> = Vec::new();
        let mut refused = 0u64;
        let proposed = self.propose_candidates(garden, job, &candidates, &mut seeded, &mut refused);
        // Also after a failure: what the garden took is a fact only once its record is done.
        let stats = self.seeded_done(garden, &seeded);
        proposed?;
        let stats = stats?;
        // Before a unit is done: a done unit is never read again, so its facts must be on disk.
        if self.settings.person_min_facts > 1 && candidates.iter().any(|c| c.about == About::Person)
        {
            self.write_people(dir)?;
        }
        let mut forest = None;
        let mut start = 0;
        let mut whole = 0u64;
        for (n, (&u, &end)) in job.units.iter().zip(&job.ends).enumerate() {
            if n > 0 && end > kept {
                stock.units[u].state = State::Pending;
                start = end;
                continue;
            }
            let unit = stock.units[u].clone();
            let record = self.unit_record(
                &job.source,
                &unit,
                &job.messages[start..end.min(kept)],
                summary.clone(),
            );
            let put = self.send(Repeat::Always, || archive.forest_put(&record))?;
            forest.get_or_insert(put.id);
            if end > kept {
                stock.units[u].cut(kept);
                start = end;
                continue;
            }
            stock.units[u].state = State::Sent;
            whole += 1;
            append_done(dir, &job.source, &unit)
                .map_err(|e| format!("{}: {e}", dir.join(DONE).display()))?;
            if stock
                .refusals
                .remove(&done_key(&job.source, &unit.key))
                .is_some()
            {
                write_refusals(dir, &stock.refusals)
                    .map_err(|e| format!("{}: {e}", dir.join(REFUSALS).display()))?;
            }
            start = end;
        }
        self.totals.sessions += whole;
        self.totals.messages += kept as u64;
        line["outcome"] = "done".into();
        if whole == 0 {
            line["rest"] = "queued".into();
        }
        line["forest"] = forest.into();
        line["candidates"] = candidates.len().into();
        line["refused_at_propose"] = refused.into();
        line["outcomes"] = stats;
        self.drops(&mut line, &dropped);
        self.line(&line)
    }

    /// Proposes `request`: a seeded record joins `seeded` for `seedbed_done`, any other answer
    /// is counted and joins `refused`. One the garden refuses with its identifiers goes without
    /// them: only the garden knows every name of the owner, and it takes no identifier for one.
    fn propose_one(
        &mut self,
        garden: &Garden,
        request: &ProposeRequest,
        seeded: &mut Vec<String>,
        refused: &mut u64,
    ) -> Result<(), Fail> {
        match self.try_propose(garden, request, seeded, refused)? {
            None => Ok(()),
            Some(unfit) => Err(self.failure(&unfit, 1)),
        }
    }

    /// [`Night::propose_one`], with the garden's answer when it takes the request in no form.
    #[cold]
    fn try_propose(
        &mut self,
        garden: &Garden,
        request: &ProposeRequest,
        seeded: &mut Vec<String>,
        refused: &mut u64,
    ) -> Result<Option<client::Error>, Fail> {
        let send = |night: &mut Self, request: &ProposeRequest| {
            night.send(Repeat::Busy, || match garden.propose(request) {
                Err(e) if e.status() == Some(400) => Ok(Err(e)),
                answer => answer.map(Ok),
            })
        };
        let identified = request.identifiers.is_some();
        let mut told = send(self, request)?;
        self.totals.identified += u64::from(identified && told.is_ok());
        if identified && told.is_err() {
            let bare = ProposeRequest {
                identifiers: None,
                ..request.clone()
            };
            told = send(self, &bare)?;
        }
        let answer = match told {
            Ok(answer) => answer,
            Err(unfit) => return Ok(Some(unfit)),
        };
        if answer.status == ProposalStatus::Seeded {
            if !seeded.contains(&answer.proposal_id) {
                seeded.push(answer.proposal_id);
            }
        } else {
            self.totals.proposed += 1;
            self.totals.count(&answer);
            *refused += 1;
        }
        Ok(None)
    }

    /// Proposes the held facts of the person `key`, each leaving the ledger, counted as released,
    /// only when the garden took it, so a failure loses none; how many it took. One the garden
    /// refuses as no proposal stays held, with a line, and stops neither the others nor the run.
    #[cold]
    fn propose_held(
        &mut self,
        garden: &Garden,
        key: &str,
        seeded: &mut Vec<String>,
        refused: &mut u64,
    ) -> Result<u64, Fail> {
        let (mut at, mut took) = (0, 0);
        while let Some(held) = self.people.held(key, at).cloned() {
            if let Some(unfit) = self.try_propose(garden, &held.request, seeded, refused)? {
                at += 1;
                self.line(&json!({"type": "people_unfit", "topic": held.topic,
                    "why": unfit.to_string()}))?;
            } else {
                self.totals.people_cards += u64::from(self.people.took(key, at));
                self.totals.people_released += 1;
                took += 1;
            }
        }
        Ok(took)
    }

    /// `seedbed_done` of the records `seeded`, with their counts; nothing when there are none.
    fn seeded_done(&mut self, garden: &Garden, seeded: &[String]) -> Result<Value, Fail> {
        let items: Vec<SeedbedDoneItem> = seeded
            .iter()
            .map(|r| SeedbedDoneItem {
                r#ref: r.clone(),
                candidates: None,
            })
            .collect();
        if items.is_empty() {
            Ok(json!({}))
        } else {
            self.done(garden, &items)
        }
    }

    /// Counts the ledger of people again at the end of the walk: every person whose held facts
    /// reached `night.person_min_facts` gets a card, and their facts go to the garden, with those
    /// an earlier try left behind. A failure leaves only its person to the next run, and
    /// [`RELEASE_FAILURES`] of them the rest too; the first one is the answer.
    #[cold]
    fn release_people(&mut self, garden: &Garden) -> Result<(), Fail> {
        let mut seeded = Vec::new();
        let mut refused = 0u64;
        let (mut released, mut facts) = (0u64, 0u64);
        let mut failed = Vec::new();
        for key in self.people.due(self.settings.person_min_facts) {
            match self.propose_held(garden, &key, &mut seeded, &mut refused) {
                Ok(took) => {
                    released += u64::from(took > 0);
                    facts += took;
                }
                Err(e) => failed.push(e),
            }
            if failed.len() == RELEASE_FAILURES {
                break;
            }
        }
        let stats = self.seeded_done(garden, &seeded);
        if let Some(first) = failed.into_iter().next() {
            return Err(first);
        }
        let stats = stats?;
        let (cards, waiting, held) = self.people.counts();
        self.line(
            &json!({"type": "people", "released": released, "facts": facts,
            "refused_at_propose": refused, "outcomes": stats, "cards": cards,
            "waiting": waiting, "held": held}),
        )
    }

    /// The bytes of the original of `long`: the index may hold less of it, and its head may be of
    /// other characters than the rest. The guess when the archive cannot give the item.
    fn length(&mut self, archive: &Archive, long: &LongText) -> Result<u64, Fail> {
        let request = ReadRequest {
            id: long.base.id.clone(),
            offset: Some(0),
            length: Some(1),
        };
        let answer = self.send(Repeat::Always, || match archive.read(&request) {
            Err(e) if counterpart::unreadable(&e) => Ok(None),
            answer => answer.map(Some),
        })?;
        Ok(answer.map_or(long.guess, |original| original.len))
    }

    /// The messages of `unit`: its entries' texts, a document's lines, or a part's lines.
    #[cold]
    fn read_unit(
        &mut self,
        archive: &Archive,
        source: &str,
        unit: &Unit,
    ) -> Result<Vec<Message>, Fail> {
        if unit.part > 0 && unit.shape == Shape::Document {
            let start = u64::from(unit.part - 1) * PART_BYTES;
            // The byte before the part tells whether a line starts with it.
            let offset = start.saturating_sub(1);
            let request = ReadRequest {
                id: unit.id.clone(),
                offset: Some(offset),
                length: Some(start - offset + PART_BYTES + inventory::PART_LINE_BYTES),
            };
            let answer = match self.send(Repeat::Always, || archive.read(&request)) {
                Ok(answer) => answer,
                // A part past the end of a text shorter than the stock guessed holds nothing.
                Err(e) if e.contains("invalid") || e.contains("offset") => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            let bytes = crate::tools::archive::decode(&answer.bytes_b64)
                .ok_or("archive: bytes_b64 is not base64")?;
            let text = String::from_utf8_lossy(inventory::part_lines(&bytes, start > 0));
            let seq = unit.seqs.first().copied().unwrap_or_default();
            return Ok(lines_of(&text, seq, &unit.id, Some(unit.at), &unit.key));
        }
        let entries = self.entries(archive, source, &unit.seqs, unit.shape)?;
        let chars = self.settings.message_chars;
        let mut messages = Vec::new();
        for entry in entries {
            match unit.shape {
                Shape::Message => messages.push(Message {
                    seq: entry.seq,
                    id: entry.id.clone(),
                    who: inventory::author(entry.who.as_deref(), &entry.text)
                        .unwrap_or_default()
                        .to_owned(),
                    named: false,
                    at: entry.at,
                    saved: None,
                    text: render::cut(&entry.text, chars, entry.text_truncated == Some(true)),
                }),
                Shape::Document | Shape::Slice => messages.extend(lines_of(
                    &entry.text,
                    entry.seq,
                    &entry.id,
                    entry.at,
                    &entry.external_id,
                )),
            }
        }
        Ok(messages)
    }

    /// The entries of the ascending `seqs` of `source`, read over their [`runs`].
    fn entries(
        &mut self,
        archive: &Archive,
        source: &str,
        seqs: &[u64],
        shape: Shape,
    ) -> Result<Vec<Listed>, Fail> {
        let text_chars = if shape == Shape::Message {
            self.settings.message_chars as u64
        } else {
            DOC_CHARS
        };
        let mut out = Vec::new();
        for (first, last) in runs(seqs) {
            let mut after = first - 1;
            while after < last {
                let page = self.send(Repeat::Always, || {
                    archive.list(&ListRequest {
                        source: source.to_owned(),
                        after: Some(after),
                        limit: Some(last - after),
                        text_chars: Some(text_chars),
                        lengths: None,
                    })
                })?;
                let end = page.entries.last().map(|e| e.seq);
                // A page of a sparse source reaches past the run, into the next one's entries.
                out.extend(
                    page.entries
                        .into_iter()
                        .filter(|e| e.seq <= last && seqs.binary_search(&e.seq).is_ok()),
                );
                let Some(end) = end.filter(|_| page.more) else {
                    break;
                };
                after = end;
            }
        }
        Ok(out)
    }

    /// The forest record of `unit`: its summary and each linked entry once.
    fn unit_record(
        &self,
        source: &str,
        unit: &Unit,
        messages: &[Message],
        summary: String,
    ) -> ForestPutRequest {
        let mut links: Vec<ForestLink> = Vec::new();
        for m in messages {
            if !links.iter().any(|l| l.seq == m.seq) {
                links.push(ForestLink {
                    seq: m.seq,
                    id: m.id.clone(),
                });
            }
        }
        let times: Vec<f64> = messages.iter().filter_map(Message::observed).collect();
        let from = times.iter().copied().reduce(f64::min);
        let to = times.iter().copied().reduce(f64::max);
        let run = self
            .report
            .as_ref()
            .and_then(|r| r.path().file_stem())
            .and_then(|stem| stem.to_str())
            .map_or_else(
                || format!("{}-{}", self.started, std::process::id()),
                str::to_owned,
            );
        ForestPutRequest {
            source: source.to_owned(),
            session: unit.key.clone(),
            text: summary,
            from,
            to: from.and(to),
            links,
            producer: Producer {
                run,
                route: self.settings.route.clone(),
            },
        }
    }
}

/// The screen of stage c on the model's own marks (ADR-0186 section 8):
/// a fact the model says concerns neither the owner nor a close person, or that will matter in a
/// month less than `least` (the second of it for a retold fact), never reaches the garden. How
/// much a fact that takes something back matters is no reason to drop it.
fn weigh(
    candidate: &Candidate,
    retold: bool,
    least: (u8, u8),
    request: ProposeRequest,
) -> Result<ProposeRequest, Screened> {
    if candidate.mine == Some(false) {
        return Err(Screened::Foreign);
    }
    let least = if retold { least.1 } else { least.0 };
    if !candidate.takes_back && candidate.matters.is_some_and(|m| m < least) {
        return Err(Screened::Minor);
    }
    Ok(request)
}

/// Writes the queue: the groups by rank, the units left in order, and each entry's fate.
#[cold]
fn write_queue(stock: &Stock, order: &[usize], dir: &Path) -> std::io::Result<()> {
    let queues = unit_order(stock);
    let mut units_of = vec![(0usize, 0usize); stock.groups.list.len()];
    for unit in &stock.units {
        let at = &mut units_of[unit.group as usize];
        at.0 += 1;
        at.1 += usize::from(unit.state.done());
    }
    let groups: Vec<Value> = order
        .iter()
        .map(|&g| stock.groups.list[g].json(units_of[g].0, units_of[g].1))
        .collect();
    let queue = json!({
        "version": 1,
        "sources": stock.sources,
        "entries": stock.rows.len(),
        "units": stock.units.len(),
        "units_done": stock.units.iter().filter(|u| u.state.done()).count(),
        "units_refused": stock.units.iter().filter(|u| u.state == State::Refused).count(),
        "groups": groups,
    });
    write_file(dir, "queue.json", &serde_json::to_vec_pretty(&queue)?)?;
    let mut text = String::from("place\trank\tsource\tunit\ttokens\n");
    let mut place = 0u64;
    for &g in order {
        for &u in &queues[g] {
            let unit = &stock.units[u];
            if unit.state.closed() {
                continue;
            }
            place += 1;
            let _ = writeln!(
                text,
                "{place}\t{}\t{}\t{}\t{}",
                stock.groups.list[g].rank,
                stock.sources[unit.source as usize],
                unit.key.replace(['\t', '\n'], " "),
                unit.tokens
            );
        }
    }
    write_file(dir, "queue-units.tsv", text.as_bytes())?;
    let mut text = String::from("source\tseq\tstate\trank\n");
    for row in &stock.rows {
        let parts = stock.units_of(row);
        let state = if row.verdict == Verdict::Kept && !parts.is_empty() {
            let done = parts.iter().filter(|u| u.state.done()).count();
            if row.walked || done == parts.len() {
                "sent"
            } else if done > 0 {
                "partial"
            } else if parts.iter().any(|u| u.state == State::Failed) {
                "failed"
            } else if parts.iter().all(|u| u.state == State::Refused) {
                "refused"
            } else {
                "pending"
            }
        } else if row.verdict == Verdict::Kept {
            "pending"
        } else {
            row.verdict.word()
        };
        let _ = writeln!(
            text,
            "{}\t{}\t{state}\t{}",
            stock.sources[row.source as usize], row.seq, stock.groups.list[row.group as usize].rank
        );
    }
    write_file(dir, "entries.tsv", text.as_bytes())
}

impl Night<'_> {
    /// The counts of each source for the summary line. An entry the walk sent is earlier; any
    /// other counts by its units: not reached while one is left, taken when this run sent one,
    /// refused when the model refused one, else earlier.
    fn count_sources(&mut self, stock: &Stock) {
        let mut counts: Vec<tally::SourceCounts> = stock
            .sources
            .iter()
            .map(String::as_str)
            .map(tally::SourceCounts::new)
            .collect();
        for row in &stock.rows {
            let c = &mut counts[row.source as usize];
            let units = stock.units_of(row);
            let any = |state: State| units.iter().any(|u| u.state == state);
            if row.verdict != Verdict::Kept {
                c.skip(tally::Skip::Role, 1);
            } else if row.walked {
                c.skip(tally::Skip::Earlier, 1);
            } else if units.is_empty() || units.iter().any(|u| !u.state.closed()) {
                c.skip(tally::Skip::NotReached, 1);
            } else if any(State::Sent) {
                c.taken += 1;
            } else if any(State::Refused) {
                c.skip(tally::Skip::Refused, 1);
            } else if any(State::Earlier) {
                c.skip(tally::Skip::Earlier, 1);
            } else {
                c.skip(tally::Skip::Role, 1);
            }
        }
        for c in &mut counts {
            c.reach = if c.count(tally::Skip::NotReached) == 0 {
                tally::Reach::Walked
            } else {
                tally::Reach::Stopped
            };
        }
        self.totals.sources = counts;
    }
}

/// Takes one entry into the stock.
#[allow(
    clippy::too_many_lines,
    reason = "one entry's stock by its shape, in order"
)]
#[cold]
fn take(
    stock: &mut Stock,
    seen: &mut Seen,
    s: u16,
    source: &str,
    entry: &Listed,
    message_chars: u64,
    cover: &Cover,
) {
    let key = inventory::key(source, &entry.external_id, &entry.kind, &entry.text);
    stock.chats.note(s, entry, &key);
    let len = entry
        .text_len
        .unwrap_or_else(|| entry.text.chars().count() as u64);
    let tokens = inventory::tokens_of(&entry.text, len);
    let who = inventory::author(entry.who.as_deref(), &entry.text);
    let mut verdict = inventory::screen(&key, who, &entry.kind, len);
    if verdict == Verdict::Kept && seen.again(&entry.id) {
        verdict = Verdict::Duplicate;
    }
    let g = stock.groups.of(&key.group);
    // A chat export is as old as its messages, not as its file.
    let own = if key.shape == Shape::Message {
        None
    } else {
        inventory::chat_at(&entry.external_id, &entry.text)
    };
    let at = own.or(entry.at).unwrap_or(entry.put_at);
    stock.groups.list[g].count(source, verdict, tokens, own.or(entry.at));
    let row = stock.rows.len();
    stock.rows.push(Row {
        seq: entry.seq,
        source: s,
        group: g as u32,
        unit: u32::MAX,
        parts: 1,
        verdict,
        walked: false,
    });
    if verdict != Verdict::Kept {
        return;
    }
    let owner = inventory::owner_role(who);
    let remember = owner && key.shape == Shape::Message && inventory::asks_to_remember(&entry.text);
    {
        let group = &mut stock.groups.list[g];
        group.sample(&entry.text, who);
        group.remember |= remember;
        if key.shape == Shape::Message {
            group.firsthand_tokens += tokens;
            if owner {
                group.owner_tokens += tokens as f64;
            }
        } else if let Some(share) = inventory::owner_share_of_export(&entry.text) {
            group.firsthand_tokens += tokens;
            group.owner_tokens += share * tokens as f64;
        }
    }
    let base = Unit {
        group: g as u32,
        source: s,
        key: key.unit.clone(),
        shape: key.shape,
        seqs: Vec::new(),
        id: String::new(),
        part: 0,
        tokens: 0,
        at,
        remember,
        alone: false,
        sent: 0,
        state: State::Pending,
    };
    match key.shape {
        Shape::Message => {
            let unit_tokens = inventory::tokens_of(&entry.text, len.min(message_chars));
            let base = Unit {
                key: if key.unit.is_empty() {
                    source.to_owned()
                } else {
                    key.unit.clone()
                },
                ..base
            };
            let open = format!("{s}\u{1f}{}", base.key);
            let u = stock.message(&open, base, entry.seq, unit_tokens, cover);
            stock.rows[row].unit = u;
            stock.messages.push(MessageRow {
                row,
                tokens: unit_tokens,
                remember,
                // By the stored `who`: the walk sent an event stored as `user` too.
                turn: key.needs_who
                    && !key.unit.is_empty()
                    && matches!(entry.who.as_deref(), Some("user" | "assistant")),
            });
        }
        Shape::Document => {
            let texty = inventory::texty(&entry.kind, &key.unit);
            stock
                .files
                .insert(key.unit.clone(), inventory::head_hash(&entry.text));
            if texty && len > DOC_CHARS {
                let head_chars = entry.text.chars().count().max(1) as f64;
                let per_char = entry.text.len() as f64 / head_chars;
                let guess = (len as f64 * per_char) as u64;
                stock.long = Some(LongText {
                    row,
                    base: Unit {
                        seqs: vec![entry.seq],
                        id: entry.id.clone(),
                        tokens: tokens / guess.div_ceil(PART_BYTES).max(1),
                        ..base
                    },
                    guess,
                });
            } else {
                let u = stock.unit(Unit {
                    seqs: vec![entry.seq],
                    tokens: inventory::tokens_of(&entry.text, len.min(DOC_CHARS)),
                    state: cover.state(&key.unit, entry.seq),
                    ..base
                });
                stock.rows[row].unit = u;
            }
        }
        Shape::Slice => {
            let number = entry
                .external_id
                .rsplit('/')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            stock.slices.push(SliceRow {
                row,
                file: key.unit,
                number,
                head: inventory::head_hash(&entry.text),
                tokens,
                at,
            });
        }
    }
}

/// Leaves out of each pending or refused unit of the source just cut the messages the walk of ADR-0078 sent
/// before the unit's first one it did not send; a unit it sent whole is done. The cut is over, so
/// a line of [`DONE`] names the same part whatever `floor`, the walk's place in the source, says.
fn leave_walked(stock: &mut Stock, floor: Option<&Source>) {
    let messages = std::mem::take(&mut stock.messages);
    let Some(floor) = floor else { return };
    for message in messages {
        let row = &mut stock.rows[message.row];
        let unit = &mut stock.units[row.unit as usize];
        if !matches!(unit.state, State::Pending | State::Refused) {
            continue;
        }
        // The first one left in the unit only while every message before it was left out.
        let first = unit.seqs.first() == Some(&row.seq);
        if first && message.turn && walked(floor, unit.session(), row.seq) {
            row.walked = true;
            unit.seqs.remove(0);
            unit.tokens -= message.tokens;
            unit.remember = false;
            if unit.seqs.is_empty() {
                unit.state = State::Earlier;
            }
        } else {
            unit.remember |= message.remember;
        }
    }
}

/// Whether the walk at `floor` sent the message `seq` of `session` by the owner or the assistant:
/// up to its `after`, outside the closed windows the session or a part of it failed in.
fn walked(floor: &Source, session: &str, seq: u64) -> bool {
    seq <= floor.after
        && !floor.retry.iter().any(|window| {
            window.after < seq
                && seq <= window.end
                && window.failed.iter().any(|key| names(key, session))
        })
}

/// Whether the walk's `key` is `session` or a part `<session>#<n>` of it.
fn names(key: &str, session: &str) -> bool {
    key.strip_prefix(session).is_some_and(|part| {
        part.is_empty()
            || part
                .strip_prefix('#')
                .is_some_and(|n| n.parse::<u64>().is_ok())
    })
}

/// Screens the slices of a file whose whole text the stock holds with the same head as the
/// file's first slice; puts the others into units of slices, each unit `done` covers done.
#[cold]
fn resolve_slices(stock: &mut Stock, done: &Done) {
    let mut first: HashMap<String, (u64, u64)> = HashMap::new();
    for slice in &stock.slices {
        let entry = first.entry(slice.file.clone()).or_insert((u64::MAX, 0));
        if slice.number < entry.0 {
            *entry = (slice.number, slice.head);
        }
    }
    let slices = std::mem::take(&mut stock.slices);
    for slice in slices {
        let whole = stock.files.get(&slice.file).copied();
        let row = stock.rows[slice.row];
        let same = whole.is_some_and(|h| first.get(&slice.file).is_some_and(|f| f.1 == h));
        if same {
            stock.rows[slice.row].verdict = Verdict::Slice;
            stock.groups.list[row.group as usize].recount(
                Verdict::Kept,
                Verdict::Slice,
                slice.tokens,
            );
            continue;
        }
        let base = Unit {
            group: row.group,
            source: row.source,
            key: slice.file.clone(),
            shape: Shape::Slice,
            seqs: Vec::new(),
            id: String::new(),
            part: 0,
            tokens: 0,
            at: slice.at,
            remember: false,
            alone: false,
            sent: 0,
            state: State::Pending,
        };
        let open = format!("{}\u{1f}{}", row.source, slice.file);
        let source = stock.sources[row.source as usize].clone();
        let cover = Cover {
            done,
            source: &source,
            legacy: 0,
        };
        let u = stock.message(&open, base, row.seq, slice.tokens, &cover);
        stock.rows[slice.row].unit = u;
    }
    for unit in &mut stock.units {
        if unit.shape == Shape::Slice {
            crate::sort::sort(&mut unit.seqs);
        }
    }
}

/// One call of stage c: a unit, or a pack of a group's small units, with its transcript.
struct Job {
    units: Vec<usize>,
    group: u32,
    source: String,
    retelling: bool,
    /// The messages of every unit in turn.
    messages: Vec<Message>,
    /// The end of each unit's messages in `messages`.
    ends: Vec<usize>,
    /// The person the private chat of each unit is with.
    people: Vec<Option<Counterpart>>,
    prompt: String,
    /// The messages the transcript holds.
    kept: usize,
    attempt: u32,
    usage: Usage,
    /// The estimated input of the attempt in flight.
    estimate: u64,
    /// The USD that attempt reserves from the budget.
    cost: f64,
    /// Why the last attempt failed.
    why: &'static str,
}

impl Job {
    /// The identifiers of the person `request`, the proposal of `candidate`, is about: the user id
    /// of the one the chat of its message is with, when the model marked the fact as theirs.
    fn identifiers(
        &self,
        candidate: &Candidate,
        request: &ProposeRequest,
    ) -> Option<Vec<PersonIdentifier>> {
        let person = candidate.about == About::Person && request.kind == Some(EntityKind::Person);
        let line = candidate
            .message
            .filter(|_| person && candidate.counterpart)?;
        let unit = self.ends.partition_point(|&end| end < line);
        let with = self.people.get(unit)?.as_ref()?;
        Some(vec![with.identifier()])
    }

    /// `text` for the report, which holds no id of a person.
    fn hidden(&self, text: &str) -> String {
        let people = self.people.iter().flatten();
        people.fold(text.to_owned(), |shown, with| {
            shown.replace(&with.id, "<id>")
        })
    }
}

/// What a caller hands back: the call's id, the model's reply and the tries a lost connection
/// took.
type Answered = (usize, Result<Reply, CallError>, u32);

/// Where the calls of stage c go.
enum Pool {
    /// The night's own model, one call at a time, made when its answer is asked for.
    Inline(VecDeque<(usize, String)>),
    /// Callers on threads of their own, each with a fork of the model.
    Threads {
        jobs: mpsc::Sender<(usize, String)>,
        answers: mpsc::Receiver<Answered>,
    },
}

impl Pool {
    fn send(&mut self, id: usize, prompt: String) -> Result<(), Fail> {
        match self {
            Self::Inline(queue) => {
                queue.push_back((id, prompt));
                Ok(())
            }
            Self::Threads { jobs, .. } => jobs
                .send((id, prompt))
                .map_err(|_| "night: the extraction callers stopped".to_owned()),
        }
    }

    /// The next answer: the inline call made now, else the first a caller hands back, whose
    /// repeats are counted here as [`Night::call_model`] counts the inline ones.
    #[cold]
    fn answer(&mut self, night: &mut Night<'_>) -> Result<Answered, Fail> {
        match self {
            Self::Inline(queue) => {
                let Some((id, prompt)) = queue.pop_front() else {
                    return Err("night: no call in flight".to_owned());
                };
                let (reply, tries) = night.call_model(QUEUE_SYSTEM, &prompt)?;
                Ok((id, reply, tries))
            }
            Self::Threads { answers, .. } => {
                let answered = answers
                    .recv()
                    .map_err(|_| "night: the extraction callers stopped".to_owned())?;
                night.totals.repeated += u64::from(answered.2 - 1);
                Ok(answered)
            }
        }
    }
}

/// The calls in flight.
#[derive(Default)]
struct Flight {
    jobs: Vec<Option<Job>>,
    count: usize,
    /// The groups of the calls in flight.
    busy: HashSet<u32>,
}

impl Flight {
    fn submit(&mut self, pool: &mut Pool, job: Job) -> Result<(), Fail> {
        let id = self
            .jobs
            .iter()
            .position(Option::is_none)
            .unwrap_or_else(|| {
                self.jobs.push(None);
                self.jobs.len() - 1
            });
        pool.send(id, job.prompt.clone())?;
        self.busy.insert(job.group);
        self.count += 1;
        self.jobs[id] = Some(job);
        Ok(())
    }

    fn take(&mut self, id: usize) -> Option<Job> {
        let job = self.jobs.get_mut(id)?.take()?;
        self.busy.remove(&job.group);
        self.count -= 1;
        Some(job)
    }
}

/// A caller: takes calls from `jobs` until it closes, calls `model` (again after a lost
/// connection, until [`TRIES`] tries, waiting `retry_base` doubled for each), hands the answers
/// to `answers`.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the caller owns its fork of the model"
)]
fn work(
    mut model: Box<dyn Model + Send>,
    jobs: &Mutex<mpsc::Receiver<(usize, String)>>,
    answers: &mpsc::Sender<Answered>,
    retry_base: Duration,
) {
    loop {
        let job = match jobs.lock() {
            Ok(jobs) => jobs.recv(),
            Err(_) => return,
        };
        let Ok((id, prompt)) = job else { return };
        let mut tries = 1;
        let reply = loop {
            match model.call(QUEUE_SYSTEM, &prompt) {
                Err(CallError::Lost(_)) if tries < TRIES => {
                    std::thread::sleep(retry_base * 2_u32.pow(tries - 1));
                    tries += 1;
                }
                reply => break reply,
            }
        };
        if answers.send((id, reply, tries)).is_err() {
            return;
        }
    }
}

/// The report line of `job`'s call, before its outcome.
#[cold]
fn call_line(stock: &Stock, job: &Job) -> Value {
    let group = &stock.groups.list[job.group as usize];
    let unit = &stock.units[job.units[0]];
    let seqs: usize = job.units.iter().map(|&u| stock.units[u].seqs.len()).sum();
    let mut line = json!({
        "type": "session",
        "source": job.source,
        "session": job.hidden(&unit.key),
        "group": job.hidden(&group.key),
        "rank": group.rank,
        "messages": job.kept,
        "seqs": seqs,
        "from": job.messages.first().and_then(Message::observed).map(zone::rfc3339_f64),
        "attempts": job.attempt,
        "tokens_in": job.usage.0,
        "tokens_out": job.usage.1,
        "usd": job.usage.2,
    });
    if job.units.len() > 1 {
        line["units"] = job.units.len().into();
    }
    line
}

/// The group whose spend with its next pending unit is the smallest share of its quota (ties by
/// rank), skipping `busy` groups; `next` moves past the units no longer pending.
fn next_group(
    stock: &Stock,
    order: &[usize],
    queues: &[Vec<usize>],
    next: &mut [usize],
    busy: &HashSet<u32>,
) -> Option<usize> {
    let mut best: Option<(f64, usize)> = None;
    for &g in order {
        let group = &stock.groups.list[g];
        if group.score <= 0.0 || busy.contains(&(g as u32)) {
            continue;
        }
        let queue = &queues[g];
        while next[g] < queue.len() && stock.units[queue[next[g]]].state != State::Pending {
            next[g] += 1;
        }
        let Some(&u) = queue.get(next[g]) else {
            continue;
        };
        let share = (group.spent + stock.units[u].tokens) as f64 / group.quota.max(1) as f64;
        if best.is_none_or(|(b, _)| share < b) {
            best = Some((share, g));
        }
    }
    best.map(|(_, g)| g)
}

/// The units of each group in the order it sends them.
fn unit_order(stock: &Stock) -> Vec<Vec<usize>> {
    let mut of: Vec<Vec<usize>> = vec![Vec::new(); stock.groups.list.len()];
    for (u, unit) in stock.units.iter().enumerate() {
        of[unit.group as usize].push(u);
    }
    of.into_iter()
        .map(|units| {
            let at: Vec<f64> = units.iter().map(|&u| stock.units[u].at).collect();
            let first: Vec<bool> = units.iter().map(|&u| stock.units[u].remember).collect();
            inventory::spread(&at, &first)
                .into_iter()
                .map(|i| units[i])
                .collect()
        })
        .collect()
}

/// The header of a call's transcript: source, group, what the stock says of it, the one of `units`
/// by its [`counterpart::label`], or the count of the units of a pack (each then opened by its own
/// line).
fn header(source: &str, group: &Group, units: &[String], retelling: bool) -> String {
    let mut text = format!("Source: {source}\nGroup: {}\n", group.key);
    if let Some(label) = &group.label {
        let _ = writeln!(text, "The stock says: {} ({})", label.what, label.kind);
    }
    let _ = writeln!(
        text,
        "First-hand: {}",
        if retelling { "no, a retelling" } else { "yes" }
    );
    if let [unit] = units {
        let _ = writeln!(text, "Unit: {unit}");
    } else {
        let _ = writeln!(
            text,
            "Units: {} short units of the group, each opened by its line `Unit: ...`",
            units.len()
        );
    }
    text
}

/// The transcript of `messages` under `header`, as many as fit `budget` estimated tokens (at
/// least one), and how many it holds.
#[cfg(test)]
fn transcript(header: &str, messages: &[Message], budget: u64) -> (String, usize) {
    transcript_marked(header, messages, &[], budget)
}

/// [`transcript`] with an unnumbered line `Unit: label` before the message of each of `marks`.
fn transcript_marked(
    header: &str,
    messages: &[Message],
    marks: &[(usize, &str)],
    budget: u64,
) -> (String, usize) {
    let mut text = format!("{header}\n");
    let mut used = estimate_tokens(&text);
    let mut kept = 0;
    for (n, m) in messages.iter().enumerate() {
        let mark = marks
            .iter()
            .find(|(at, _)| *at == n)
            .map(|(_, label)| format!("Unit: {label}\n"))
            .unwrap_or_default();
        let when = m.at.map_or_else(String::new, |at| {
            let stamp = zone::rfc3339_f64(at);
            format!(" {} {}", &stamp[..10], &stamp[11..16])
        });
        let who = if m.named || m.who.is_empty() {
            String::new()
        } else {
            format!(" {}:", m.who)
        };
        let line = format!("{mark}[{}]{when}{who} {}\n", n + 1, m.text);
        let cost = estimate_tokens(&line);
        if kept > 0 && used + cost > budget {
            break;
        }
        used += cost;
        kept += 1;
        text.push_str(&line);
    }
    (text, kept)
}

/// [`transcript_marked`] of at most [`RECORD_ENTRIES`] entries, ending where an entry ends unless
/// the first alone passes `budget`: the forest records of two calls that link one entry replace
/// each other.
fn transcript_of_entries(
    header: &str,
    messages: &[Message],
    marks: &[(usize, &str)],
    budget: u64,
) -> (String, usize) {
    let starts = (0..messages.len()).filter(|&n| n == 0 || messages[n].seq != messages[n - 1].seq);
    let most = starts.clone().nth(RECORD_ENTRIES);
    let messages = &messages[..most.unwrap_or(messages.len())];
    let (prompt, kept) = transcript_marked(header, messages, marks, budget);
    if kept == messages.len() {
        return (prompt, kept);
    }
    match starts.take_while(|&n| n <= kept).last() {
        Some(end) if 0 < end && end < kept => {
            transcript_marked(header, &messages[..end], marks, budget)
        }
        _ => (prompt, kept),
    }
}

/// The lines of a document's text as messages of its item: a chat export one line per message, any
/// other text in blocks of at most [`LINE_CHARS`] characters at line ends, each of one date the
/// document gives ([`document::line_dates`]). The file, saved at `at`, is saved or unpacked long
/// after its lines, so its time is never theirs: a chat line without a time of its own is dated by
/// [`undated_from`], else not at all, and a block without one is only known to be written by then.
#[cold]
fn lines_of(text: &str, seq: u64, id: &str, at: Option<f64>, name: &str) -> Vec<Message> {
    let message = |who: &str, named, at: Option<f64>, saved: Option<f64>, text| Message {
        seq,
        id: id.to_owned(),
        who: who.to_owned(),
        named,
        at,
        saved: saved.filter(|_| at.is_none()),
        text,
    };
    if let Some(lines) = inventory::compact_chat(text) {
        let undated = undated_from(name, &lines);
        return lines
            .into_iter()
            .map(|line| message(&line.who, true, line.at.or(undated), None, line.text))
            .collect();
    }
    let who = name.rsplit('/').next().unwrap_or(name);
    let mut out: Vec<Message> = Vec::new();
    let mut block = String::new();
    let mut flush = |block: &mut String, date| {
        if !block.trim().is_empty() {
            out.push(message(who, false, date, at, block.trim().to_owned()));
        }
        block.clear();
    };
    let mut date = None;
    for (line, own) in text.lines().zip(document::line_dates(text, name, at)) {
        let full = block.chars().count() + line.chars().count() > LINE_CHARS;
        if !block.is_empty() && (full || own != date && !line.trim().is_empty()) {
            flush(&mut block, date);
        }
        if block.is_empty() {
            date = own;
        }
        block.push_str(line);
        block.push('\n');
    }
    flush(&mut block, date);
    out
}

/// The lines of the document `name` with their times, as [`lines_of`] reads them; `at` is the time
/// of its entry.
pub(super) fn dated_lines(text: &str, name: &str, at: Option<f64>) -> Vec<(Option<f64>, String)> {
    lines_of(text, 0, "", at, name)
        .into_iter()
        .map(|m| (m.observed(), m.text))
        .collect()
}

/// The time of the lines of the chat export `name` that give none: the start of the month or day
/// the file is named for, unless a dated line of `lines` lies over a day outside it, which shows
/// that the name is no period of the messages.
fn undated_from(name: &str, lines: &[inventory::ChatLine]) -> Option<f64> {
    const DAY: f64 = 86_400.0;
    let (from, to) = inventory::name_period(name)?;
    let within = |at: f64| (from - DAY..=to + DAY).contains(&at);
    lines
        .iter()
        .filter_map(|l| l.at)
        .all(within)
        .then_some(from)
}

/// A unit the model refused, a line of [`REFUSALS`].
#[derive(Default)]
struct Refusal {
    /// The highest entry `seq` the unit covered.
    seq: u64,
    /// The nights it was refused on.
    nights: u32,
    /// The route of the last of them.
    route: String,
}

/// The units the model refused, by [`done_key`].
type Refusals = HashMap<String, Refusal>;

/// The units earlier nights marked done, from [`DONE`], and those the model refused.
#[derive(Default)]
struct Done {
    /// The highest entry `seq` each unit covered, by [`done_key`].
    seqs: HashMap<String, u64>,
    /// The time each line not yet settled covers its unit up to, by [`done_key`]; a two-field
    /// line covers it up to the last write of [`DONE`].
    legacy: HashMap<String, f64>,
    /// From [`REFUSALS`], until the stock is taken.
    refusals: Refusals,
    /// The route of this night: a refusal on another one does not hold.
    route: String,
}

impl Done {
    fn mark(&mut self, key: String, seq: u64) {
        let at = self.seqs.entry(key).or_insert(seq);
        *at = (*at).max(seq);
    }

    /// The time the lines of `source` not yet settled cover, the earliest when they differ.
    fn written(&self, source: &str) -> Option<f64> {
        let prefix = format!("{source}\t");
        self.legacy
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix))
            .map(|(_, &at)| at)
            .reduce(f64::min)
    }

    /// Gives each line of `source` not yet settled the `seq` of `legacy`.
    fn settle(&mut self, source: &str, legacy: u64) {
        let prefix = format!("{source}\t");
        let keys: Vec<String> = self
            .legacy
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for key in keys {
            self.legacy.remove(&key);
            self.mark(key, legacy);
        }
    }

    /// Gives each line still not settled once the stock read every source the archive names the
    /// `seq` 0: it covers no entry.
    fn settle_rest(&mut self) {
        for key in std::mem::take(&mut self.legacy).into_keys() {
            self.mark(key, 0);
        }
    }
}

/// What earlier nights did of the entries of one source.
struct Cover<'a> {
    done: &'a Done,
    source: &'a str,
    /// The last `seq` of the source the archive stored by [`Done::written`].
    legacy: u64,
}

impl Cover<'_> {
    /// Whether the unit `unit` was done with the entry `seq`: a line of the unit covers every
    /// `seq` up to its own, one not yet settled every `seq` up to [`Cover::legacy`].
    fn covers(&self, unit: &str, seq: u64) -> bool {
        let key = done_key(self.source, unit);
        self.done.seqs.get(&key).is_some_and(|&at| seq <= at)
            || (seq <= self.legacy && self.done.legacy.contains_key(&key))
    }

    /// The refusal of the unit `unit` with the entry `seq`, on whatever route.
    fn refusal(&self, unit: &str, seq: u64) -> Option<&Refusal> {
        let refusal = self.done.refusals.get(&done_key(self.source, unit))?;
        (seq <= refusal.seq).then_some(refusal)
    }

    /// Whether the open `unit` can take the entry `seq`: one an earlier night did or the model
    /// refused holds the entries it held then, also when it is sent again on another route.
    fn takes(&self, unit: &Unit, seq: u64) -> bool {
        if unit.state.done() {
            return self.covers(&unit.key, seq);
        }
        let refused = unit
            .seqs
            .first()
            .is_some_and(|&first| self.refusal(&unit.key, first).is_some());
        !refused || self.refusal(&unit.key, seq).is_some()
    }

    fn state(&self, unit: &str, seq: u64) -> State {
        if self.covers(unit, seq) {
            State::Earlier
        } else if self
            .refusal(unit, seq)
            .is_some_and(|r| r.route == self.done.route)
        {
            State::Refused
        } else {
            State::Pending
        }
    }
}

/// `source<TAB>unit`, the unit's tabs and line ends made spaces so that a line parses back.
fn done_key(source: &str, unit: &str) -> String {
    format!("{source}\t{}", unit.replace(['\t', '\n'], " "))
}

/// Reads [`DONE`]: `source<TAB>unit<TAB>seq` lines, `source<TAB>unit<TAB>@time` lines and
/// two-field `source<TAB>unit` lines, the latter covering what the archive stored until the file
/// was last written.
#[cold]
fn read_done(dir: &Path) -> std::io::Result<Done> {
    let path = dir.join(DONE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Done::default()),
        Err(e) => return Err(e),
    };
    let mut done = Done::default();
    let mut bare = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let Some((source, rest)) = line.split_once('\t') else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("a line without a unit: {line:?}"),
            ));
        };
        let Some((unit, mark)) = rest.rsplit_once('\t') else {
            bare.push(done_key(source, rest));
            continue;
        };
        if let Ok(seq) = mark.parse::<u64>() {
            done.mark(done_key(source, unit), seq);
        } else if let Some(at) = mark.strip_prefix('@').and_then(|at| at.parse().ok()) {
            done.legacy.insert(done_key(source, unit), at);
        } else {
            bare.push(done_key(source, rest));
        }
    }
    if !bare.is_empty() {
        let written = std::fs::metadata(&path)?
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(std::io::Error::other)?
            .as_secs_f64();
        done.legacy
            .extend(bare.into_iter().map(|key| (key, written)));
    }
    Ok(done)
}

/// Appends the blank ones of `units` that are parts of a document to [`DONE`]: the text of such a
/// part belongs to the part before it, on every later night too.
fn blank_parts_done(stock: &Stock, units: &[usize], dir: &Path) -> Result<(), Fail> {
    for unit in units.iter().map(|&u| &stock.units[u]) {
        if unit.state == State::Blank && unit.part > 0 && unit.shape == Shape::Document {
            append_done(dir, &stock.sources[unit.source as usize], unit)
                .map_err(|e| format!("{}: {e}", dir.join(DONE).display()))?;
        }
    }
    Ok(())
}

/// Appends `unit` of `source` to [`DONE`] with the highest `seq` it covers.
fn append_done(dir: &Path, source: &str, unit: &Unit) -> std::io::Result<()> {
    let Some(last) = unit.seqs.iter().max() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unit {} holds no entry", unit.key),
        ));
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(DONE))?;
    writeln!(file, "{}\t{last}", done_key(source, &unit.key))
}

/// Writes [`DONE`] anew from `done`, each line not yet settled with the time it covers, which
/// the write itself would move for a two-field line.
fn write_done(dir: &Path, done: &Done) -> std::io::Result<()> {
    let settled = done.seqs.iter().map(|(key, seq)| format!("{key}\t{seq}"));
    let timed = done.legacy.iter().map(|(key, at)| format!("{key}\t@{at}"));
    let mut lines: Vec<String> = settled.chain(timed).collect();
    crate::sort::sort(&mut lines);
    let mut text = lines.join("\n");
    text.push('\n');
    write_file(dir, DONE, text.as_bytes())
}

/// Reads [`REFUSALS`]; none without the file.
#[cold]
fn read_refusals(dir: &Path) -> std::io::Result<Refusals> {
    let text = match std::fs::read_to_string(dir.join(REFUSALS)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Refusals::default()),
        Err(e) => return Err(e),
    };
    let parse = |line: &str| {
        let mut fields = line.split('\t');
        let key = done_key(fields.next()?, fields.next()?);
        let refusal = Refusal {
            seq: fields.next()?.parse().ok()?,
            nights: fields.next()?.parse().ok()?,
            route: fields.next()?.to_owned(),
        };
        fields.next().is_none().then_some((key, refusal))
    };
    text.lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            parse(line).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("not a refused unit: {line:?}"),
                )
            })
        })
        .collect()
}

/// Writes [`REFUSALS`] anew from `refusals`.
#[cold]
fn write_refusals(dir: &Path, refusals: &Refusals) -> std::io::Result<()> {
    let mut lines: Vec<String> = refusals
        .iter()
        .map(|(key, r)| format!("{key}\t{}\t{}\t{}\n", r.seq, r.nights, r.route))
        .collect();
    crate::sort::sort(&mut lines);
    write_file(dir, REFUSALS, lines.concat().as_bytes())
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(seq: u64, source_id: &str, who: Option<&str>, kind: &str, text: &str) -> Listed {
        Listed {
            seq,
            id: format!("{seq:064x}"),
            external_id: source_id.to_owned(),
            who: who.map(str::to_owned),
            at: Some(1_700_000_000.0 + seq as f64),
            kind: kind.to_owned(),
            put_at: 1.0,
            text: text.to_owned(),
            text_truncated: None,
            text_len: Some(text.chars().count() as u64),
        }
    }

    #[test]
    fn the_stock_groups_screens_and_makes_units() {
        let mut stock = Stock::default();
        let mut seen = Seen::default();
        stock.sources = vec!["dialogue".to_owned(), "notes".to_owned()];
        let done = Done::default();
        let dialogue = Cover {
            done: &done,
            source: "dialogue",
            legacy: 0,
        };
        let notes_cover = Cover {
            done: &done,
            source: "notes",
            legacy: 0,
        };
        let entries = [
            listed(
                1,
                "chat:1/s1/1",
                Some("user"),
                "application/json",
                "Please remember that I moved",
            ),
            listed(2, "chat:1/s1/2", Some("tool"), "application/json", "exit 0"),
            listed(
                3,
                "chat:1/s1/3",
                Some("assistant"),
                "application/json",
                "Noted",
            ),
        ];
        for e in &entries {
            take(&mut stock, &mut seen, 0, "dialogue", e, 3000, &dialogue);
        }
        let notes = [
            listed(
                4,
                "life/a.md",
                None,
                "text/markdown",
                "Ada lives in Sample Town.",
            ),
            listed(
                5,
                "life/a.md/0001",
                Some("user"),
                "text/markdown",
                "Ada lives in Sample Town.",
            ),
            listed(
                6,
                "life/b.md/0001",
                Some("user"),
                "text/markdown",
                "Bob likes tea.",
            ),
        ];
        for e in &notes {
            take(&mut stock, &mut seen, 1, "notes", e, 3000, &notes_cover);
        }
        resolve_slices(&mut stock, &done);
        let verdicts: Vec<Verdict> = stock.rows.iter().map(|r| r.verdict).collect();
        assert_eq!(
            verdicts,
            [
                Verdict::Kept,
                Verdict::Service,
                Verdict::Kept,
                Verdict::Kept,
                Verdict::Slice,
                Verdict::Kept
            ]
        );
        assert_eq!(stock.groups.list.len(), 2, "the chat and the folder life");
        let chat = &stock.units[stock.rows[0].unit as usize];
        assert_eq!(
            (chat.key.as_str(), chat.seqs.as_slice()),
            ("chat:1/s1", &[1, 3][..])
        );
        assert!(chat.remember);
        let slice = &stock.units[stock.rows[5].unit as usize];
        assert_eq!(
            (slice.key.as_str(), slice.shape),
            ("life/b.md", Shape::Slice)
        );
    }

    #[test]
    fn an_event_adds_nothing_to_the_owners_share_and_asks_for_nothing() {
        let done = Done::default();
        let cover = Cover {
            done: &done,
            source: "dialogue",
            legacy: 0,
        };
        let asked = "Please remember that Ada lives in Sample Town.";
        let event = format!("{}{asked}", crate::serve::EVENT_RESULT);
        for (who, text, owned) in [
            ("user", event.as_str(), false),
            ("event", event.as_str(), false),
            ("user", asked, true),
        ] {
            let mut stock = Stock::default();
            let entry = listed(1, "chat:1/s1/1", Some(who), "application/json", text);
            let mut seen = Seen::default();
            take(&mut stock, &mut seen, 0, "dialogue", &entry, 3000, &cover);
            assert_eq!(stock.rows[0].verdict, Verdict::Kept);
            let group = &stock.groups.list[0];
            assert_eq!((group.remember, group.owner_tokens > 0.0), (owned, owned));
            assert_eq!(stock.units[0].remember, owned);
        }
    }

    #[test]
    fn a_long_session_is_cut_into_units() {
        let mut stock = Stock::default();
        let mut seen = Seen::default();
        stock.sources = vec!["d".to_owned()];
        let done = Done::default();
        let cover = Cover {
            done: &done,
            source: "d",
            legacy: 0,
        };
        let text = "a".repeat(3000);
        for seq in 1..=60 {
            let e = listed(
                seq,
                &format!("s/{seq}"),
                Some("user"),
                "application/json",
                &text,
            );
            take(&mut stock, &mut seen, 0, "d", &e, 3000, &cover);
        }
        let keys: Vec<&str> = stock.units.iter().map(|u| u.key.as_str()).collect();
        assert!(keys.len() >= 5, "{keys:?}");
        assert_eq!(keys[0], "s");
        assert_eq!(keys[1], "s#2");
        assert!(stock.units.iter().all(|u| u.tokens <= UNIT_TOKENS));
    }

    #[test]
    fn transcripts_number_lines_and_stop_at_the_budget() {
        let m = |n: u64, text: &str| Message {
            seq: n,
            id: "i".to_owned(),
            who: "user".to_owned(),
            named: false,
            at: None,
            saved: None,
            text: text.to_owned(),
        };
        let messages = [m(1, "one"), m(2, &"x".repeat(4000)), m(3, "three")];
        let (text, kept) = transcript("Source: s\n", &messages, 200);
        assert_eq!(kept, 1);
        assert!(text.contains("[1] user: one"));
        let kept = |messages: &[Message], budget| {
            transcript_of_entries("Source: s\n", messages, &[], budget).1
        };
        let long = "x".repeat(400);
        let lines = [m(1, "one"), m(2, &long), m(2, &long), m(3, &long)];
        assert_eq!(kept(&lines, 200), 1, "an entry is not cut");
        assert_eq!(kept(&lines, 350), 3);
        assert_eq!(kept(&lines[1..], 200), 1, "but one too long alone");
        let many: Vec<Message> = (1..=1_200).map(|n| m(n, "hi")).collect();
        assert_eq!(kept(&many, 100_000), RECORD_ENTRIES);
        let docs = lines_of("# Title\nline\n\nmore", 7, "id", None, "notes/a.md");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].who, "a.md");
    }

    /// The time of a chat export's file is the day it was unpacked, never the day of a message.
    #[test]
    fn a_chat_line_is_dated_by_itself_or_its_files_period_and_never_by_the_file() {
        let (file, february) = (1_792_497_600.0, 1_675_209_600.0);
        let dated = r#"{"d":"2023-02-11T09:30:00","from":"Bo","t":"one"}"#;
        let undated = r#"{"from":"Bo","t":"two"}"#;
        let text = format!("{dated}\n{undated}");
        let times = |text: &str, name: &str| -> Vec<Option<f64>> {
            lines_of(text, 7, "id", Some(file), name)
                .iter()
                .map(|m| m.at)
                .collect()
        };
        let own = Some(1_676_107_800.0);
        assert_eq!(times(&text, "chats/7/2023-02.jsonl"), [own, Some(february)]);
        assert_eq!(times(&text, "chats/7/result.jsonl"), [own, None]);
        // The dated line shows that this name is no period of the messages.
        assert_eq!(times(&text, "chats/7/2024-02.jsonl"), [own, None]);
        // A part of a long file starts inside a line.
        let part = format!("rest\"}}\n{text}");
        assert_eq!(
            times(&part, "chats/7/2023-02.jsonl#p2"),
            [own, own, Some(february)]
        );
        assert_eq!(times("A note.", "2023-02.md"), [Some(february)]);
        let note = &lines_of("A note.", 7, "id", Some(file), "a.md")[0];
        assert_eq!((note.at, note.observed()), (None, Some(file)));
    }
}
