//! The `garden_search`, `garden_propose` and `garden_review` tools (ADR-0047 section 3c,
//! ADR-0077, ADR-0096) and `garden_answer` (ADR-0202): the garden's C7 `search` with full facts
//! and their provenance, C7 `propose`, which writes the model's candidate into the seedbed as an
//! unprocessed record for the night to decide, C7 `reconcile_review` and `merge_review`, what the
//! night's judges changed and merged on their own, and the garden's questions to the owner with
//! their answers.

use paseka_contracts::generated::{c4g, c7};
use serde_json::{Map, Value, json};

use super::forget::garden_failure;
use super::{
    Args, Context, GARDEN_ANSWER, GARDEN_PROPOSE, GARDEN_REVIEW, GARDEN_SEARCH, Output, choice_arg,
    flag_arg, json_array, json_object, json_str, number_arg, object_schema, text_arg,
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
    what you do, ask the owner which holds. unconfirmed marks a guess of the assistant that the \
    owner has not confirmed: do not rely on it as known, and do not take the mark as evidence \
    that the owner denied it. as_of answers \
    as the garden stood at that time. For past conversations and raw originals use \
    archive_search, which also asks the garden first.";

const PROPOSE_DESCRIPTION: &str = "Propose a fact for the garden when the owner asks you to \
    remember something or corrects a fact: this is the place for every fact about the owner's \
    life, the people, affairs, places and dates in it, never MEMORY.md or USER.md (the memory \
    tool keeps only short agreements about how you work). It is recorded in the seedbed as an \
    unprocessed record; the garden's night review checks it against what the garden holds and \
    decides. One self-contained fact per call, about one entity, naming who or what it is \
    about and its date when there is one, with source_ref saying where it comes from (for \
    example the message) and author saying who stated it, owner, document or assistant. Phone \
    numbers, e-mail and street addresses are ordinary facts: propose them as text. Never put a \
    password, token or card number into a fact: say only that the secret exists and where it is \
    kept.";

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
                json_str("the garden answered without its dense side: these facts are lexical matches only"),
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
                    "q": text_arg("What to look for, in words."),
                    "k": number_arg(Some(MAX_K), "Most facts to return (default: the garden's, 5)."),
                    "as_of": text_arg("Answer as the garden stood at this UTC time, RFC 3339 or YYYY-MM-DD (its end).")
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

/// `garden_propose` of one turn over the garden of `garden`; in a top-level owner turn the
/// candidate's source is the owner for `author` `owner` and raw material for `document`, else it is
/// the agent.
pub struct GardenPropose {
    garden: garden::Client,
    origin: Origin,
}

impl GardenPropose {
    /// The tool of a turn whose prompt has `origin`, over the garden of `garden`.
    pub fn new(garden: garden::Client, origin: Origin) -> Self {
        Self { garden, origin }
    }

    #[cold]
    fn call(&self, args: &Args<'_>) -> Result<Output, String> {
        let text = |name: &str| -> Result<String, String> {
            let value = args.str(name)?.trim();
            if value.is_empty() {
                return Err(format!("{name} must not be empty"));
            }
            Ok(value.to_owned())
        };
        let owner_turn = self.origin == Origin::TopLevelOwner;
        let source_kind = match args.opt_str("author")? {
            Some("owner") if owner_turn => c7::SourceKind::Owner,
            Some("document") if owner_turn => c7::SourceKind::Raw,
            None | Some("owner" | "document" | "assistant") => c7::SourceKind::Agent,
            Some(_) => return Err("author must be owner, document or assistant".into()),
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
            takes_back: None,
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
                    "fact": text_arg("The fact, one self-contained statement."),
                    "entity": text_arg("The person, place, event, item, preference or visit the fact is about, by name."),
                    "source_ref": text_arg("Where the fact comes from: the owner's message, a document, a URL."),
                    "author": choice_arg(
                        &["owner", "document", "assistant"],
                        "Who stated the fact: owner only when the owner said it themself, document when you read it in a document, a letter or a page, assistant for your own conclusion or guess (default: assistant)."
                    )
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
    once, and hand the answer over with garden_answer. With list people: the next question of \
    who a person is and how many are open: whether two people are one (pair), or who somebody \
    without a real name is (unnamed). Read it only when the owner wants to sort out who is who, \
    never raise it on your own; ask that one question the same way, telling what the garden \
    knows of them.";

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
            Some(list @ ("questions" | "people")) => {
                if ["entity", "relation", "open", "limit", "before"]
                    .iter()
                    .any(|name| args.present(name).is_some())
                {
                    return Err("questions come one at a time and take no filter".into());
                }
                if list == "people" {
                    self.who()
                } else {
                    self.question()
                }
            }
            Some(_) => Err("list must be changes, merges, questions or people".into()),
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

    /// The question of who a person is to ask the owner next and the number open.
    fn who(&self) -> Result<Output, String> {
        let found = self
            .garden
            .who_question()
            .map_err(|e| format!("the garden was not read: {}", garden_failure(&e)))?;
        let mut fields = vec![
            ("success", "true".to_owned()),
            ("open", found.open.to_string()),
        ];
        if let Some(q) = &found.question {
            let mut question = vec![("kind", json_str(q.kind.as_str()))];
            if let Some(reason) = &q.reason {
                question.push(("why", json_str(reason)));
            }
            question.push(("people", json_array(q.people.iter().map(who_person))));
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

/// A person of a question as the answer shows them.
fn who_person(person: &c7::WhoPerson) -> String {
    let mut fields = vec![
        ("id", json_str(&person.entity)),
        ("name", json_str(&person.name)),
        (
            "aliases",
            json_array(person.aliases.iter().map(|alias| json_str(alias))),
        ),
        ("facts", person.facts.to_string()),
    ];
    if let Some(at) = person.first_said_at {
        fields.push(("first_said", time(at)));
    }
    if let Some(at) = person.last_said_at {
        fields.push(("last_said", time(at)));
    }
    if let Some(channel) = &person.channel {
        fields.push(("channel", json_str(channel)));
    }
    let known = person
        .known
        .iter()
        .map(|f| json_object([("fact", json_str(&f.fact)), ("said", time(f.said_at))]));
    fields.push(("known", json_array(known)));
    json_object(fields)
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
                    "list": choice_arg(
                        &["changes", "merges", "questions", "people"],
                        "What to list: the reviewer's changes to facts (default), the entity merges, the next question about a fact, or the next one of who a person is."
                    ),
                    "entity": text_arg("Only changes about this entity, by its id (the entity of a garden fact)."),
                    "relation": choice_arg(
                        &["duplicate", "supersedes", "contradiction"],
                        "Only changes of this kind."
                    ),
                    "open": flag_arg("Only contradictions still open."),
                    "limit": number_arg(Some(MAX_REVIEW), "Most changes or merges to return (default 20)."),
                    "before": number_arg(None, "Only changes or merges older than this number (next_before of the last answer).")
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
    garden_review with list questions or people gave, after the owner has answered it, never by \
    your own guess. With question, first or second: that fact holds and the other goes to \
    history. both: the two can hold together, or a fact in doubt is about this person after \
    all. move: the first fact is about somebody else, named in person. Nothing is deleted. With \
    people, for list people, same or different: the pair is one person, or two. person: the \
    unnamed one is somebody the garden has, given by person or person_ref. name: they are \
    called name; if the garden says somebody else bears it, ask the owner whether that is them \
    and if so answer person with the id it gave. unknown: the owner cannot tell. undo alone \
    takes back an answer given with people, when the owner wants that.";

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
        let given = |names: &[&str]| names.iter().any(|name| args.present(name).is_some());
        match ["question", "people", "undo"].map(|form| given(&[form])) {
            [true, false, false] => {
                if given(&["person_ref", "name"]) {
                    return Err("person_ref and name go with people, not with question".into());
                }
                self.card(args)
            }
            [false, true, false] => self.who(args),
            [false, false, true] => {
                if given(&["answer", "person", "person_ref", "name"]) {
                    return Err("undo goes alone, without an answer".into());
                }
                self.undo(args)
            }
            _ => Err(
                "give exactly one of question (a number, with answer), people (ids, with \
                 answer) and undo (the number of an answer, alone)"
                    .into(),
            ),
        }
    }

    /// The answer to a question of `card_question`.
    fn card(&self, args: &Args<'_>) -> Result<Output, String> {
        let question_id = number(args, "question", GARDEN_REVIEW)?;
        let answer = match args.str("answer")? {
            "first" => c7::CardAnswerKind::First,
            "second" => c7::CardAnswerKind::Second,
            "both" => c7::CardAnswerKind::Both,
            "move" => c7::CardAnswerKind::Move,
            _ => return Err("with question, answer must be first, second, both or move".into()),
        };
        let into = match (answer, text(args, "person")?) {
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

    /// The answer to a question of `who_question`; every argument is checked before the garden
    /// is asked for the person of a name.
    #[cold]
    fn who(&self, args: &Args<'_>) -> Result<Output, String> {
        use c7::WhoAnswerKind::{Different, Name, Person, Same, Unknown};
        let people = asked_about(args)?;
        let answer = match args.str("answer")? {
            "same" => Same,
            "different" => Different,
            "person" => Person,
            "name" => Name,
            "unknown" => Unknown,
            _ => {
                return Err(
                    "with people, answer must be same, different, person, name or unknown".into(),
                );
            }
        };
        let new_name = text(args, "name")?;
        let existing = match (
            answer,
            text(args, "person")?,
            text(args, "person_ref")?,
            new_name,
        ) {
            (Person, Some(name), None, None) => Some(self.existing(name)?),
            (Person, None, Some(id), None) => Some(id.to_owned()),
            (Person, ..) => {
                return Err(
                    "the answer person needs the existing person, either by person (a \
                     name) or by person_ref (an id), and no name"
                        .into(),
                );
            }
            (Name, None, None, Some(_)) | (Same | Different | Unknown, None, None, None) => None,
            (Name, ..) => {
                return Err("the answer name needs name, and no person or person_ref".into());
            }
            _ => {
                return Err(
                    "person and person_ref go with the answer person alone, name with \
                     the answer name"
                        .into(),
                );
            }
        };
        let request = c7::WhoAnswerRequest {
            people,
            answer,
            person: existing,
            name: new_name.map(str::to_owned),
        };
        let done = self
            .garden
            .who_answer(&request)
            .map_err(|e| unrecorded("answer", &e))?;
        let mut fields = vec![
            ("success", "true".to_owned()),
            ("answer", done.answer_id.to_string()),
        ];
        if let Some(entity) = &done.entity {
            fields.push(("entity", json_str(entity)));
        }
        if let Some(merge) = done.merge_id {
            fields.push(("merge", merge.to_string()));
        }
        Ok(Output::ok(json_object(fields)))
    }

    /// Takes back one answer of [`Self::who`].
    fn undo(&self, args: &Args<'_>) -> Result<Output, String> {
        let answer_id = number(args, "undo", GARDEN_ANSWER)?;
        let undone = self
            .garden
            .who_undo(&c7::WhoUndoRequest { answer_id })
            .map_err(|e| unrecorded("undo", &e))?;
        Ok(Output::ok(json_object(vec![
            ("success", "true".to_owned()),
            ("undone", undone.answer_id.to_string()),
            (
                "people",
                json_array(undone.people.iter().map(|id| json_str(id))),
            ),
        ])))
    }

    /// The id of the one person the garden knows for sure by `name`, `None` for nobody.
    fn known(&self, name: &str) -> Result<Option<String>, String> {
        let request = c7::PeopleNamedRequest {
            names: vec![name.to_owned()],
        };
        let known = self
            .garden
            .people_named(&request)
            .map_err(|e| format!("the garden was not read: {}", garden_failure(&e)))?;
        match known.answers.first() {
            Some(c7::NamedPerson {
                status: c7::NameStatus::Known,
                person: Some(person),
            }) => Ok(Some(person.entity.clone())),
            Some(c7::NamedPerson {
                status: c7::NameStatus::Ambiguous,
                ..
            }) => Err(format!(
                "the garden knows several people as {name:?}: ask the owner for the full name"
            )),
            _ => Ok(None),
        }
    }

    /// The one person the garden knows for sure by `name`, else a new one of that name: a fact is
    /// never moved to a namesake by a guess.
    fn into(&self, name: &str) -> Result<c7::SplitInto, String> {
        let entity = self.known(name)?;
        let name = entity.is_none().then(|| name.to_owned());
        Ok(c7::SplitInto {
            entity,
            name,
            aliases: None,
        })
    }

    /// The id of the person the garden knows for sure by `name`; nobody is an error, since the
    /// answer `person` never makes a new one.
    fn existing(&self, name: &str) -> Result<String, String> {
        self.known(name)?.ok_or_else(|| {
            format!(
                "the garden knows nobody as {name:?}: ask the owner for another name of theirs, \
                 or answer name if the garden does not have them yet"
            )
        })
    }
}

/// The trimmed text of field `name`, `None` when it is absent or blank.
fn text<'a>(args: &Args<'a>, name: &str) -> Result<Option<&'a str>, String> {
    let value = args.opt_str(name)?.map(str::trim);
    Ok(value.filter(|v| !v.is_empty()))
}

/// The positive number of field `name`, which the tool `source` gave.
fn number(args: &Args<'_>, name: &str, source: &str) -> Result<u64, String> {
    args.opt_i64(name)?
        .and_then(|n| u64::try_from(n).ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("{name} must be the number {source} gave"))
}

/// The ids in field `people`: one person, or the two of a pair.
fn asked_about(args: &Args<'_>) -> Result<Vec<String>, String> {
    let id = |v: &Value| {
        v.as_str()
            .filter(|id| !id.trim().is_empty())
            .map(str::to_owned)
    };
    args.present("people")
        .and_then(Value::as_array)
        .filter(|ids| (1..=2).contains(&ids.len()))
        .and_then(|ids| ids.iter().map(id).collect())
        .ok_or_else(|| "people must be the list of the one or two ids garden_review gave".into())
}

/// Why the garden did not confirm an answer or its undo, `what`: only a refusal says that nothing
/// was recorded, since a busy garden can write after the client gave up.
fn unrecorded(what: &str, e: &garden::Error) -> String {
    let why = garden_failure(e);
    match e {
        garden::Error::Rejected { .. } => format!("the {what} was not recorded: {why}"),
        garden::Error::Unreachable(_) => format!(
            "it is not known whether the {what} was recorded: {why}; read garden_review before \
             you repeat it"
        ),
    }
}

impl super::Tool for GardenAnswer {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: GARDEN_ANSWER.into(),
            description: ANSWER_DESCRIPTION.into(),
            input_schema: object_schema(
                json!({
                    "question": number_arg(None, "The number of a question of list questions."),
                    "people": {
                        "type": "array",
                        "items": {"type": "string"},
                        "minItems": 1,
                        "maxItems": 2,
                        "description": "The ids of everyone in the question of list people."
                    },
                    "undo": number_arg(None, "The number garden_answer gave as answer."),
                    "answer": choice_arg(
                        &["first", "second", "both", "move", "same", "different", "person", "name", "unknown"],
                        "What the owner said: first to move with question, the others with people."
                    ),
                    "person": text_arg("With move: the name of the person the fact is about. With person: the name of the existing person."),
                    "person_ref": text_arg("With person, instead of person: their id as the garden gave it."),
                    "name": text_arg("With name: what the unnamed person is called.")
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
#[cold]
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
    if let Some(stated) = &fact.statements {
        if let Some(first) = stated.first {
            fields.push(("first_stated_by", json_str(first.as_str())));
        }
        fields.push(("stated_by_owner", stated.owner.to_string()));
        fields.push(("stated_by_agents", stated.agents.to_string()));
        fields.push(("stated_by_others", stated.other.to_string()));
        if stated.unknown > 0 {
            fields.push(("stated_by_unknown", stated.unknown.to_string()));
        }
    } else if let Some(count) = fact.proof_count {
        fields.push(("proof_count", count.to_string()));
    }
    if garden::unconfirmed(fact) {
        fields.push(("unconfirmed", json_str(garden::UNCONFIRMED)));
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
    if let Some(note) = &fact.conflict_note {
        fields.push(("conflict_note", json_str(note)));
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
