//! The questions of ummanu's board that wait for the owner (ADR-0204 sections 2 and 6), an
//! owner-designed addition, not a port: a run gives each handover of a card once to the owner inbox
//! as the event `sprint_question`.

use std::fmt::Write as _;

use paseka_contracts::generated::c1::Kind;
use serde_json::{Value, json};

use crate::ummanu_inbox::Inbox;
use crate::ummanu_run::{Board, Part, Question, Settings, StateFile, Stop, string_or_null, text};

/// The state file in the directory of `engine.journal`: the handovers the inbox took of the
/// questions that still wait for the owner.
pub const FILE: &str = "ummanu_owner.json";
const STATE: StateFile = StateFile {
    name: FILE,
    entries: "questions",
};

/// What the part of the owner did.
#[derive(Default)]
struct Handed {
    /// Events the inbox took.
    events: usize,
    /// The cards whose handover has no id the owner's answer could name.
    unnamed: Vec<String>,
}

/// Gives `inbox` an event for each of `questions` whose handover it has not taken yet.
pub(crate) fn hand_over(settings: &Settings, inbox: &Inbox<'_>, questions: &[Question]) -> Part {
    let mut part = Part::default();
    let mut handed = Handed::default();
    if let Err(stop) = hand_new(settings, inbox, questions, (&mut handed, &mut part)) {
        part.note(stop);
    }
    let waiting = questions.iter().filter(|q| !q.for_client).count();
    part.line = format!(
        "questions for the owner {waiting}, handed over {}",
        handed.events
    );
    if !handed.unnamed.is_empty() {
        let cards = handed.unnamed.join(", ");
        let _ = write!(
            part.line,
            ", not handed over for want of an event id {cards}"
        );
    }
    part
}

/// [`hand_over`] up to a [`Stop`] that holds for every question, with what it did in `handed`;
/// one that holds for a single question is noted in `part`.
fn hand_new(
    settings: &Settings,
    inbox: &Inbox<'_>,
    questions: &[Question],
    (handed, part): (&mut Handed, &mut Part),
) -> Result<(), Stop> {
    let store = |taken: &[Taken]| {
        let entries = taken.iter().map(Taken::value).collect();
        STATE.store(&settings.journal, entries)
    };
    let mut taken = STATE.load(&settings.journal, Taken::read)?;
    let kept = taken.len();
    taken.retain(|taken| questions.iter().any(|q| taken.is_of(q)));
    if taken.len() != kept {
        store(&taken)?;
    }
    let new: Vec<&Question> = questions
        .iter()
        .filter(|q| !q.for_client && !taken.iter().any(|taken| taken.is_of(q)))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    let work = "every question for the owner";
    let board = Board::open(&settings.ummanu, inbox.time_left(work)?)?;
    for question in new {
        inbox.time_left(work)?;
        match hand(inbox, &board, question) {
            Ok(Outcome::Taken) => {
                handed.events += 1;
                taken.push(Taken::of(question));
                store(&taken)?;
            }
            Ok(Outcome::Unnamed) => handed.unnamed.push(question.reference.clone()),
            Ok(Outcome::Over) => {}
            Err(stop) => part.note(stop),
        }
    }
    Ok(())
}

/// What became of a question for the owner.
enum Outcome {
    /// The inbox took its event.
    Taken,
    /// Its handover has no event id.
    Unnamed,
    /// Its card no longer waits for the owner.
    Over,
}

/// Reads the card of `question` on `board` and gives `inbox` the event of its handover.
fn hand(inbox: &Inbox<'_>, board: &Board<'_>, question: &Question) -> Result<Outcome, Stop> {
    let arguments = json!({"ref": question.reference});
    let handover = board.call("read_card", &arguments, |card| {
        Handover::read(question, card)
    })?;
    match handover {
        Handover::Event(payload) => inbox
            .publish(board, &question.reference, Kind::SprintQuestion, &payload)
            .map(|()| Outcome::Taken),
        Handover::Unnamed => Ok(Outcome::Unnamed),
        Handover::Over => Ok(Outcome::Over),
    }
}

/// The handover of a card as the board shows it.
enum Handover {
    /// The payload of its event.
    Event(Value),
    /// It has no event id.
    Unnamed,
    /// The card no longer waits for the owner.
    Over,
}

impl Handover {
    /// The handover in the `card` of `question`; none when it is not of the contract's form.
    fn read(question: &Question, card: &Value) -> Option<Self> {
        let handover = card.get("handover")?;
        if handover.is_null() || !card.get("owner_answer")?.is_null() {
            return Some(Self::Over);
        }
        let event = string_or_null(handover, "event_id")?;
        if event.is_null() {
            return Some(Self::Unnamed);
        }
        let mut payload = json!({
            "source": "ummanu",
            "card": question.reference,
            "card_kind": question.kind,
            "title": text(card, "title")?,
            "handover_event": event,
            "reason": text(handover, "reason")?,
        });
        if question.sprint.is_string() {
            payload["sprint"] = question.sprint.clone();
        }
        Some(Self::Event(payload))
    }
}

/// A handover the inbox took, by the wait of its question.
struct Taken {
    reference: String,
    /// A time or null.
    waiting_since: Value,
}

impl Taken {
    fn of(question: &Question) -> Self {
        Self {
            reference: question.reference.clone(),
            waiting_since: question.waiting_since.clone(),
        }
    }

    /// Whether `question` still waits for the owner by this handover.
    fn is_of(&self, question: &Question) -> bool {
        !question.for_client
            && self.reference == question.reference
            && self.waiting_since == question.waiting_since
    }

    /// The entry `value` of [`FILE`]; none when it is malformed.
    fn read(value: &Value) -> Option<Self> {
        Some(Self {
            reference: text(value, "ref")?,
            waiting_since: string_or_null(value, "waiting_since")?,
        })
    }

    /// The entry of [`FILE`].
    fn value(&self) -> Value {
        json!({"ref": self.reference, "waiting_since": self.waiting_since})
    }
}
