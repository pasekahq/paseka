//! The `garden_search`, `garden_propose` and `garden_review` tools (ADR-0047 section 3c,
//! ADR-0077, ADR-0096) and `garden_answer` (ADR-0202): the garden's C7 `search` with full facts and their provenance, C7
//! `propose`, which writes the model's candidate into the seedbed as an unprocessed record for
//! the night to decide, and C7 `reconcile_review` and `merge_review`, what the night's judges
//! changed and merged on their own.

use paseka_contracts::generated::{c4g, c7};
use serde_json::{Map, Value, json};

use super::forget::garden_failure;
use super::{
    Args, Context, GARDEN_ANSWER, GARDEN_PROPOSE, GARDEN_REVIEW, GARDEN_SEARCH, Output, json_array,
    json_object, json_str, object_schema,
};
use crate::garden;
use crate::policy::Origin;
use crate::zone::rfc3339_f64;

/// Most facts of a search, C7's cap.
const MAX_K: i64 = 50;

const SEARCH_DESCRIPTION: &str = "Search the garden: the typed facts about the owner's life \
    (people, places, events, items, preferences, visits) with their provenance, and the \
    seedbed's unprocessed records of the day. Use it first for a fact about the owner or their \
    world, and when a garden pointer in the message names a fact you need. Every fact carries \
    its ref, entity, validity, source and score; recheck_before_acting asks you to verify the \
    fact before you act on it, an unprocessed record has not been reviewed yet, and a disputed \
    one conflicts with the fact conflicts_with (conflict_note says why): when it matters for \
    what you do, ask the owner which holds. as_of answers \
    as the garden stood at that time. For past conversations and raw originals use \
    archive_search, which also asks the garden first.";

const PROPOSE_DESCRIPTION: &str = "Propose a fact for the garden when the owner asks you to \
    remember something or corrects a fact: this is the place for every fact about the owner's \
    life, the people, affairs, places and dates in it, never MEMORY.md or USER.md (the memory \
    tool keeps only short agreements about how you work). It is recorded in the seedbed as an \
    unprocessed record; the garden's night review checks it against what the garden holds and \
    decides. One self-contained fact per call, about one entity, naming who or what it is \
    about and its date when there is one, with source_ref saying where it comes from (for \
    example the message). Phone numbers, e-mail and street addresses are ordinary \
    facts: propose them as text. Never put a password, token or card number into a fact: say \
    only that the secret exists and where it is kept.";

/// `garden_search` over the garden of `garden`.
pub struct GardenSearch {
    garden: garden::Client,
}

impl GardenSearch {
    /// The tool over the garden of `garden`.
    pub fn new(garden: garden::Client) -> Self {
        Self { garden }
    }

    fn call(&self, args: &Args<'_>) -> Result<Output, String> {
        let q = args.str("q")?.trim();
        if q.is_empty() {
            return Err("q must not be empty".into());
        }
        let k = args
            .opt_i64("k")?
            .map(|k| k.clamp(1, MAX_K).cast_unsigned());
        let as_of = args.opt_utc("as_of", true)?;
        let request = c7::SearchRequest {
            q: q.to_owned(),
            k,
            as_of: as_of.map(|at| unix(at.max(0))),
            private: Some(true),
            no_miss: None,
            view: None,
        };
        let found = self
            .garden
            .search(&request)
            .map_err(|e| format!("the garden was not searched: {}", garden_failure(&e)))?;
        let mut fields = vec![
            ("success", "true".to_owned()),
            ("facts", json_array(found.facts.iter().map(fact))),
        ];
        if found.lexical_only == Some(true) {
            fields.push((
                "note",
                json_str("the garden's dense side is down: these facts are lexical matches only"),
            ));
        }
        Ok(Output::ok(json_object(fields)))
    }
}

impl super::Tool for GardenSearch {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: GARDEN_SEARCH.into(),
            description: SEARCH_DESCRIPTION.into(),
            input_schema: object_schema(
                json!({
                    "q": {
                        "type": "string",
                        "description": "What to look for, in words."
                    },
                    "k": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_K,
                        "description": "Most facts to return (default: the garden's, 5)."
                    },
                    "as_of": {
                        "type": "string",
                        "description": "Answer as the garden stood at this UTC time, RFC 3339 or YYYY-MM-DD (its end)."
                    }
                }),
                &["q"],
            ),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, _ctx: Context<'_>) -> Output {
        self.call(&Args(input)).unwrap_or_else(Output::error)
    }
}

/// `garden_propose` of one turn over the garden of `garden`; the candidate's source is the
/// owner in a top-level owner turn and the agent in any other.
pub struct GardenPropose {
    garden: garden::Client,
    origin: Origin,
}

impl GardenPropose {
    /// The tool of a turn whose prompt has `origin`, over the garden of `garden`.
    pub fn new(garden: garden::Client, origin: Origin) -> Self {
        Self { garden, origin }
    }

    fn call(&self, args: &Args<'_>) -> Result<Output, String> {
        let text = |name: &str| -> Result<String, String> {
            let value = args.str(name)?.trim();
            if value.is_empty() {
                return Err(format!("{name} must not be empty"));
            }
            Ok(value.to_owned())
        };
        let source_kind = if self.origin == Origin::TopLevelOwner {
            c7::SourceKind::Owner
        } else {
            c7::SourceKind::Agent
        };
        let request = c7::ProposeRequest {
            fact: text("fact")?,
            entity: Some(text("entity")?),
            source_ref: text("source_ref")?,
            valid_from: None,
            kind: None,
            domain: None,
            attribute: None,
            valid_to: None,
            source_kind: Some(source_kind),
            observed_at: None,
            confidence: None,
            ttl_kind: None,
            secret_ref: None,
            private: None,
            pin: None,
            identifiers: None,
        };
        let answer = self
            .garden
            .propose(&request)
            .map_err(|e| format!("the fact was not proposed: {}", garden_failure(&e)))?;
        if answer.status == c7::ProposalStatus::Rejected {
            return Err(format!(
                "the garden refused the fact: {}",
                answer.reason.map_or("no reason given", refusal)
            ));
        }
        let mut fields = vec![
            ("success", "true".to_owned()),
            ("status", json_str(answer.status.as_str())),
            ("ref", json_str(&answer.proposal_id)),
        ];
        if answer.status == c7::ProposalStatus::Seeded {
            fields.push((
                "note",
                json_str(
                    "recorded in the seedbed as an unprocessed record; the garden's night \
                     review checks it against what the garden holds and decides",
                ),
            ));
        }
        if let Some(fact) = &answer.fact_id {
            fields.push(("fact_id", json_str(fact)));
        }
        if let Some(reason) = answer.reason {
            fields.push(("reason", json_str(reason.as_str())));
        }
        if let Some(other) = &answer.conflicts_with {
            fields.push(("conflicts_with", json_str(other)));
            fields.push((
                "disputed",
                json_str(&format!(
                    "it conflicts with the current fact {other} until the night's review"
                )),
            ));
        }
        Ok(Output::ok(json_object(fields)))
    }
}

impl super::Tool for GardenPropose {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: GARDEN_PROPOSE.into(),
            description: PROPOSE_DESCRIPTION.into(),
            input_schema: object_schema(
                json!({
                    "fact": {
                        "type": "string",
                        "description": "The fact, one self-contained statement."
                    },
                    "entity": {
                        "type": "string",
                        "description": "The person, place, event, item, preference or visit the fact is about, by name."
                    },
                    "source_ref": {
                        "type": "string",
                        "description": "Where the fact comes from: the owner's message, a document, a URL."
                    }
                }),
                &["fact", "entity", "source_ref"],
            ),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, _ctx: Context<'_>) -> Output {
        self.call(&Args(input)).unwrap_or_else(Output::error)
    }
}

const REVIEW_DESCRIPTION: &str = "List what the garden's night review changed on its own, \
    newest first. With list changes (the default): new facts merged into an earlier fact that \
    says the same (merged), earlier facts replaced by a newer one (superseded), and pairs of \
    facts recorded as contradicting each other (contradiction, open until the owner settles \
    it); each change carries both facts, the reviewer's one-line reason and its state. With \
    list merges: entities the garden merged into one (a person under a short name and a full \
    name), each with both names and entity ids, who merged them, the judge's reason and its \
    state. Use it when the owner asks what the garden changed or merged, or why a fact or a \
    person is gone or disputed. Do not report these on your own; the owner can have one \
    reversed. With list questions: the one question the garden could not settle by itself and \
    how many are open, about the owner or somebody close: two facts that contradict each other, \
    or a fact that may be about somebody else. Read it when the owner asks what is unclear in \
    the garden or has time for it; ask that one question in your own words, never several at \
    once, and hand the answer over with garden_answer.";

/// Most changes or merges of a review.
const MAX_REVIEW: i64 = 50;

/// `garden_review` over the garden of `garden`.
pub struct GardenReview {
    garden: garden::Client,
}

impl GardenReview {
    /// The tool over the garden of `garden`.
    pub fn new(garden: garden::Client) -> Self {
        Self { garden }
    }

    fn call(&self, args: &Args<'_>) -> Result<Output, String> {
        let limit = args
            .opt_i64("limit")?
            .map(|k| k.clamp(1, MAX_REVIEW).cast_unsigned());
        let before = args.opt_i64("before")?.map(|b| b.max(1).cast_unsigned());
        match args.opt_str("list")? {
            None | Some("changes") => self.changes(args, limit, before),
            Some("merges") => {
                if ["entity", "relation", "open"]
                    .iter()
                    .any(|name| args.present(name).is_some())
                {
                    return Err("entity, relation and open filter only list changes".into());
                }
                self.merges(limit, before)
            }
            Some("questions") => {
                if ["entity", "relation", "open", "limit", "before"]
                    .iter()
                    .any(|name| args.present(name).is_some())
                {
                    return Err("questions come one at a time and take no filter".into());
                }
                self.question()
            }
            Some(_) => Err("list must be changes, merges or questions".into()),
        }
    }

    fn changes(
        &self,
        args: &Args<'_>,
        limit: Option<u64>,
        before: Option<u64>,
    ) -> Result<Output, String> {
        let relation = match args.opt_str("relation")? {
            None => None,
            Some("duplicate") => Some(c7::ReconcileRelation::Duplicate),
            Some("supersedes") => Some(c7::ReconcileRelation::Supersedes),
            Some("contradiction") => Some(c7::ReconcileRelation::Contradiction),
            Some(_) => return Err("relation must be duplicate, supersedes or contradiction".into()),
        };
        let request = c7::ReconcileReviewRequest {
            limit,
            before,
            entity: args.opt_str("entity")?.map(str::to_owned),
            relation,
            open: args.opt_bool("open")?,
        };
        let found = self
            .garden
            .reconcile_review(&request)
            .map_err(|e| format!("the garden was not read: {}", garden_failure(&e)))?;
        let change = |c: &c7::ReconcileChange| {
            let mut fields = vec![
                ("change", c.change_id.to_string()),
                ("at", time(c.at)),
                (
                    "entity",
                    json_str(c.entity_name.as_deref().unwrap_or(&c.entity)),
                ),
                ("relation", json_str(c.relation.as_str())),
                ("applied", json_str(c.applied.as_str())),
                ("state", json_str(c.state.as_str())),
                ("new", json_str(&c.new.fact)),
                ("new_ref", json_str(&c.new.fact_id)),
                ("earlier", json_str(&c.earlier.fact)),
                ("earlier_ref", json_str(&c.earlier.fact_id)),
            ];
            if let Some(note) = &c.note {
                fields.push(("why", json_str(note)));
            }
            json_object(fields)
        };
        Ok(page(
            "changes",
            json_array(found.changes.iter().map(change)),
            found.next,
        ))
    }

    /// The question to ask the owner next and the number open.
    fn question(&self) -> Result<Output, String> {
        let found = self
            .garden
            .card_question()
            .map_err(|e| format!("the garden was not read: {}", garden_failure(&e)))?;
        let mut fields = vec![
            ("success", "true".to_owned()),
            ("open", found.open.to_string()),
        ];
        if let Some(q) = &found.question {
            let side = |f: &c7::CardFact| {
                json_object(vec![
                    ("fact", json_str(&f.fact.fact)),
                    ("from", time(f.fact.valid_from)),
                    ("said", time(f.said_at)),
                    ("source_ref", json_str(&f.fact.source_ref)),
                ])
            };
            let mut question = vec![
                ("question", q.question_id.to_string()),
                ("person", json_str(&q.name)),
                ("kind", json_str(q.relation.as_str())),
                ("why", json_str(&q.note)),
                ("first", side(&q.first)),
            ];
            if let Some(second) = &q.second {
                question.push(("second", side(second)));
            }
            fields.push(("next", json_object(question)));
        }
        Ok(Output::ok(json_object(fields)))
    }

    fn merges(&self, limit: Option<u64>, before: Option<u64>) -> Result<Output, String> {
        let found = self
            .garden
            .merge_review(&c7::MergeReviewRequest { limit, before })
            .map_err(|e| format!("the garden was not read: {}", garden_failure(&e)))?;
        let merge = |m: &c7::MergeChange| {
            let mut fields = vec![
                ("merge", m.merge_id.to_string()),
                ("at", time(m.at)),
                ("kind", json_str(m.kind.as_str())),
                ("from", json_str(&m.from.name)),
                ("from_ref", json_str(&m.from.entity)),
                ("into", json_str(&m.into.name)),
                ("into_ref", json_str(&m.into.entity)),
                ("by", json_str(&m.by)),
            ];
            if let Some(judge) = &m.judge {
                fields.push(("judge", json_str(judge)));
            }
            if let Some(reason) = &m.reason {
                fields.push(("why", json_str(reason)));
            }
            fields.push(("state", json_str(m.state.as_str())));
            if let Some(at) = m.undone_at {
                fields.push(("undone_at", time(at)));
            }
            json_object(fields)
        };
        Ok(page(
            "merges",
            json_array(found.merges.iter().map(merge)),
            found.next,
        ))
    }
}

/// A review's answer: `items` under `name`, and `next_before` when there is a next page.
fn page(name: &'static str, items: String, next: Option<u64>) -> Output {
    let mut fields = vec![("success", "true".to_owned()), (name, items)];
    if let Some(next) = next {
        fields.push(("next_before", next.to_string()));
    }
    Output::ok(json_object(fields))
}

/// A Unix time as RFC 3339, JSON-quoted.
fn time(at: f64) -> String {
    json_str(&rfc3339_f64(at))
}

impl super::Tool for GardenReview {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: GARDEN_REVIEW.into(),
            description: REVIEW_DESCRIPTION.into(),
            input_schema: object_schema(
                json!({
                    "list": {
                        "type": "string",
                        "enum": ["changes", "merges", "questions"],
                        "description": "What to list: the reviewer's changes to facts (default), the entity merges, or the next question for the owner."
                    },
                    "entity": {
                        "type": "string",
                        "description": "Only changes about this entity, by its id (the entity of a garden fact)."
                    },
                    "relation": {
                        "type": "string",
                        "enum": ["duplicate", "supersedes", "contradiction"],
                        "description": "Only changes of this kind."
                    },
                    "open": {
                        "type": "boolean",
                        "description": "Only contradictions still open."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_REVIEW,
                        "description": "Most changes or merges to return (default 20)."
                    },
                    "before": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Only changes or merges older than this number (next_before of the last answer)."
                    }
                }),
                &[],
            ),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, _ctx: Context<'_>) -> Output {
        self.call(&Args(input)).unwrap_or_else(Output::error)
    }
}

const ANSWER_DESCRIPTION: &str = "Hand the garden the owner's answer to the question \
    garden_review with list questions gave, after the owner has answered it, never by your own \
    guess. first or second: that fact holds and the other goes to history. both: the two can \
    hold together, or a fact in doubt is about this person after all. move: the first fact is \
    about somebody else, named in person. Nothing is deleted.";

/// `garden_answer` over the garden of `garden`, in the owner's own turns only.
pub struct GardenAnswer {
    garden: garden::Client,
    origin: Origin,
}

impl GardenAnswer {
    /// The tool of a turn whose prompt has `origin`, over the garden of `garden`.
    pub fn new(garden: garden::Client, origin: Origin) -> Self {
        Self { garden, origin }
    }

    fn call(&self, args: &Args<'_>) -> Result<Output, String> {
        if self.origin != Origin::TopLevelOwner {
            return Err("only the owner's own turn answers the garden's questions".into());
        }
        let question_id = args
            .opt_i64("question")?
            .and_then(|id| u64::try_from(id).ok())
            .filter(|&id| id > 0)
            .ok_or("question must be the number garden_review gave")?;
        let answer = match args.str("answer")? {
            "first" => c7::CardAnswerKind::First,
            "second" => c7::CardAnswerKind::Second,
            "both" => c7::CardAnswerKind::Both,
            "move" => c7::CardAnswerKind::Move,
            _ => return Err("answer must be first, second, both or move".into()),
        };
        let person = args.opt_str("person")?.map(str::trim);
        let into = match (answer, person.filter(|p| !p.is_empty())) {
            (c7::CardAnswerKind::Move, Some(name)) => Some(self.into(name)?),
            (c7::CardAnswerKind::Move, None) => {
                return Err("move needs person, who the fact is about".into());
            }
            (_, Some(_)) => return Err("person goes with move alone".into()),
            (_, None) => None,
        };
        let request = c7::CardAnswerRequest {
            question_id,
            answer,
            into,
        };
        self.garden
            .card_answer(&request)
            .map_err(|e| format!("the answer was not recorded: {}", garden_failure(&e)))?;
        Ok(Output::ok(json_object(vec![
            ("success", "true".to_owned()),
            ("question", question_id.to_string()),
        ])))
    }

    /// The one person the garden knows for sure by `name`, else a new one of that name: a fact is
    /// never moved to a namesake by a guess.
    fn into(&self, name: &str) -> Result<c7::SplitInto, String> {
        let request = c7::PeopleNamedRequest {
            names: vec![name.to_owned()],
        };
        let known = self
            .garden
            .people_named(&request)
            .map_err(|e| format!("the garden was not read: {}", garden_failure(&e)))?;
        let (entity, name) = match known.answers.first() {
            Some(c7::NamedPerson {
                status: c7::NameStatus::Known,
                person: Some(person),
            }) => (Some(person.entity.clone()), None),
            Some(c7::NamedPerson {
                status: c7::NameStatus::Ambiguous,
                ..
            }) => {
                return Err(format!(
                    "the garden knows several people as {name:?}: ask the owner for the full name"
                ));
            }
            _ => (None, Some(name.to_owned())),
        };
        Ok(c7::SplitInto {
            entity,
            name,
            aliases: None,
        })
    }
}

impl super::Tool for GardenAnswer {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: GARDEN_ANSWER.into(),
            description: ANSWER_DESCRIPTION.into(),
            input_schema: object_schema(
                json!({
                    "question": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The question's number."
                    },
                    "answer": {
                        "type": "string",
                        "enum": ["first", "second", "both", "move"],
                        "description": "What the owner said."
                    },
                    "person": {
                        "type": "string",
                        "description": "With move: the name of the person the fact is about."
                    }
                }),
                &["question", "answer"],
            ),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, _ctx: Context<'_>) -> Output {
        self.call(&Args(input)).unwrap_or_else(Output::error)
    }
}

/// Why the garden refused a candidate, in words.
fn refusal(reason: c7::ProposalReason) -> &'static str {
    match reason {
        c7::ProposalReason::SecretValue => {
            "secret_value: it looks like a secret value; say only that the secret exists and \
             where it is kept"
        }
        c7::ProposalReason::LiveData => {
            "live_data: it is live data (open now, live arrivals), which the garden never stores"
        }
        c7::ProposalReason::Invalid => {
            "invalid: an empty fact, entity or source_ref, an unknown domain or a fact already \
             past its expiry"
        }
        c7::ProposalReason::LowConfidence => "low_confidence",
        c7::ProposalReason::Contradiction => "contradiction",
        c7::ProposalReason::OwnerRejected => "owner_rejected: the owner rejected this fact",
        c7::ProposalReason::AmbiguousEntity => {
            "ambiguous_entity: the entity name could name more than one entity"
        }
    }
}

#[allow(clippy::cast_precision_loss, reason = "Unix times stay far below 2^52")]
fn unix(at: i64) -> f64 {
    at as f64
}

/// A garden fact or seedbed record with its provenance as the answer shows it.
fn fact(fact: &c7::Fact) -> String {
    let flag = |on: Option<bool>| on == Some(true);
    let mut fields = Vec::new();
    if let Some(id) = &fact.fact_id {
        fields.push(("ref", json_str(id)));
    }
    fields.push(("fact", json_str(&fact.fact)));
    fields.push(("entity", json_str(&fact.entity)));
    if let Some(kind) = fact.kind {
        fields.push(("kind", json_str(kind.as_str())));
    }
    if let Some(domain) = &fact.domain {
        fields.push(("domain", json_str(domain)));
    }
    fields.push(("valid_from", time(fact.valid_from)));
    if let Some(to) = fact.valid_to {
        fields.push(("valid_to", time(to)));
    }
    fields.push(("source_ref", json_str(&fact.source_ref)));
    if let Some(kind) = fact.source_kind {
        fields.push(("source_kind", json_str(kind.as_str())));
    }
    if let Some(at) = fact.expires_at {
        fields.push(("expires_at", time(at)));
    }
    if let Some(count) = fact.proof_count {
        fields.push(("proof_count", count.to_string()));
    }
    for (name, on) in [
        ("pinned", fact.pinned),
        ("recheck_before_acting", fact.recheck_before_acting),
        ("unprocessed", fact.unprocessed),
        ("disputed", fact.disputed),
    ] {
        if flag(on) {
            fields.push((name, "true".to_owned()));
        }
    }
    if let Some(other) = &fact.conflicts_with {
        fields.push(("conflicts_with", json_str(other)));
    }
    fields.push(("score", Value::from(fact.score).to_string()));
    json_object(fields)
}

#[cfg(test)]
mod description_tests {
    use super::PROPOSE_DESCRIPTION;

    #[test]
    fn garden_propose_is_the_place_for_every_fact_the_owner_asks_to_remember() {
        assert!(PROPOSE_DESCRIPTION.contains("asks you to remember something"));
        assert!(PROPOSE_DESCRIPTION.contains("never MEMORY.md or USER.md"));
        assert!(PROPOSE_DESCRIPTION.contains("its date when there is one"));
    }
}
