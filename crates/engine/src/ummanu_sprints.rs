//! The sprints of ummanu's board a run follows (ADR-0204 sections 2 and 6), an owner-designed
//! addition, not a port: each end and each stall of a sprint seen open goes once to the owner inbox
//! as the event `sprint_state`.

use std::path::Path;

use paseka_contracts::generated::c1::Kind;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::journal::unix_now;
use crate::tools::hex;
use crate::ummanu_inbox::Inbox;
use crate::ummanu_run::{Board, Part, Question, Settings, StateFile, Stop, string_or_null, text};
use crate::zone::rfc3339;

/// The state file in the directory of `engine.journal`: the sprints seen open whose end the inbox
/// has not taken.
pub const FILE: &str = "ummanu_sprints.json";
const STATE: StateFile = StateFile {
    name: FILE,
    entries: "sprints",
};
/// The most sprints one `list_sprints` of ummanu answers.
const MAX_LISTED: u64 = 200;
/// Seconds without a change after which an open sprint stands still.
const STALL: i64 = 6 * 3_600;
/// The status, on the board and in the event, of a sprint that ended as planned.
const CLOSED: &str = "closed";
/// The status, on the board and in the event, of a sprint that ended early.
const STOPPED: &str = "stopped";
/// The reason of a stop by ummanu's limit of restarts.
const OUT_OF_RESTARTS: &str = "The sprint used up its limit of restarts.";

/// What the part of the sprints did.
#[derive(Default)]
struct Told {
    /// Sprints the run followed.
    followed: usize,
    /// Events the inbox took.
    events: usize,
}

/// Follows the open sprints of the board and gives `inbox` an event for each that ended or stands
/// still; `questions` are those of the whole board.
pub(crate) fn follow(settings: &Settings, inbox: &Inbox<'_>, questions: &[Question]) -> Part {
    let mut part = Part::default();
    let mut told = Told::default();
    if let Err(stop) = follow_all(settings, inbox, questions, (&mut told, &mut part)) {
        part.note(stop);
    }
    let Told { followed, events } = told;
    part.line = format!("sprints followed {followed}, events given {events}");
    part
}

/// [`follow`] up to a [`Stop`] that holds for every sprint, with what it did in `told`; one that
/// holds for a single sprint is noted in `part`.
fn follow_all(
    settings: &Settings,
    inbox: &Inbox<'_>,
    questions: &[Question],
    (told, part): (&mut Told, &mut Part),
) -> Result<(), Stop> {
    let sprints = STATE.load(&settings.journal, Followed::read)?;
    told.followed = sprints.len();
    let board = Board::open(&settings.ummanu, inbox.time_left("the sprints")?)?;
    let arguments = json!({"status": "open", "limit": MAX_LISTED});
    let open: Vec<String> = board.call("list_sprints", &arguments, |answer| {
        let items = answer["sprints"].as_array()?;
        items.iter().map(|sprint| text(sprint, "ref")).collect()
    })?;
    let mut follower = Follower {
        journal: &settings.journal,
        inbox,
        board,
        questions,
        now: unix_now(),
        sprints,
        unsaved: false,
    };
    follower.add(open);
    follower.keep()?;
    told.followed = follower.sprints.len();
    for at in 0..told.followed {
        if let Err(stop) = inbox.time_left("every sprint") {
            part.note(stop);
            break;
        }
        match follower.look(at) {
            Ok(true) => {
                told.events += 1;
                follower.keep()?;
            }
            Ok(false) => {}
            Err(stop) => part.note(stop),
        }
    }
    follower.keep()
}

/// The sprints one run follows and what it needs to look at them.
struct Follower<'a> {
    journal: &'a Path,
    inbox: &'a Inbox<'a>,
    board: Board<'a>,
    questions: &'a [Question],
    /// The time of the run, Unix seconds.
    now: i64,
    sprints: Vec<Followed>,
    /// Whether `sprints` differ from [`FILE`].
    unsaved: bool,
}

impl Follower<'_> {
    /// Follows each of `open` from now on that it does not follow yet.
    fn add(&mut self, open: Vec<String>) {
        for reference in open {
            if !self.sprints.iter().any(|s| s.reference == reference) {
                self.sprints.push(Followed {
                    reference,
                    seen: None,
                    since: self.now,
                    told: false,
                    over: false,
                });
                self.unsaved = true;
            }
        }
    }

    /// Writes [`FILE`] when it is behind.
    fn keep(&mut self) -> Result<(), Stop> {
        if self.unsaved {
            let followed = self.sprints.iter().filter(|s| !s.over);
            STATE.store(self.journal, followed.map(Followed::value).collect())?;
            self.unsaved = false;
        }
        Ok(())
    }

    /// Reads the sprint at `at`, whose own status alone says whether it ended, since a listing may
    /// leave an open one out; whether the inbox took an event of it.
    fn look(&mut self, at: usize) -> Result<bool, Stop> {
        let arguments = json!({"ref": self.sprints[at].reference});
        let found = self.board.find("read_sprint", &arguments, Sprint::read)?;
        let followed = &mut self.sprints[at];
        let Some(sprint) = found else {
            followed.over = true;
            self.unsaved = true;
            return Ok(false);
        };
        if followed.seen.as_deref() != Some(sprint.seen()) {
            followed.seen = Some(sprint.seen().to_owned());
            followed.since = self.now;
            followed.told = false;
            self.unsaved = true;
        }
        let Some(payload) = self.event(at, &sprint) else {
            return Ok(false);
        };
        // The event's id holds `since`, so a repeat has to find it kept.
        self.keep()?;
        let reference = &self.sprints[at].reference;
        self.inbox
            .publish(&self.board, reference, Kind::SprintState, &payload)?;
        let followed = &mut self.sprints[at];
        followed.told = true;
        followed.over = !matches!(sprint.status, Status::Open);
        self.unsaved = true;
        Ok(true)
    }

    /// The payload of the event due for the sprint at `at`, which reads as `sprint`.
    fn event(&self, at: usize, sprint: &Sprint) -> Option<Value> {
        let followed = &self.sprints[at];
        let (status, reason) = match sprint.status {
            Status::Open => ("stalled", Some(self.stall(followed)?)),
            Status::Closed => (CLOSED, None),
            Status::Stopped => {
                let reason = sprint.out_of_restarts.then(|| OUT_OF_RESTARTS.to_owned());
                (STOPPED, reason)
            }
        };
        let mut payload = json!({
            "source": "ummanu",
            "sprint": followed.reference,
            "status": status,
            "goal": sprint.goal,
            "met": sprint.met,
            "total": sprint.total,
        });
        if !matches!(sprint.status, Status::Closed) {
            payload["since"] = rfc3339(followed.since).into();
        }
        if let Some(reason) = reason {
            payload["reason"] = reason.into();
        }
        Some(payload)
    }

    /// The reason of the stall to tell of the open sprint `followed`; none while it moves, when the
    /// stall was told, or while the owner is asked about it.
    fn stall(&self, followed: &Followed) -> Option<String> {
        let quiet = self.now.saturating_sub(followed.since);
        let questions = self.questions.iter();
        let (waiting, asked): (Vec<&Question>, Vec<&Question>) = questions
            .filter(|q| q.sprint == followed.reference)
            .partition(|q| q.for_client);
        if followed.told || quiet < STALL || !asked.is_empty() {
            return None;
        }
        Some(format!(
            "Nothing in the sprint changed for {} hours. Questions of it that wait for the \
             assistant: {}.",
            quiet / 3_600,
            waiting.len()
        ))
    }
}

/// The status of a sprint.
enum Status {
    Open,
    Closed,
    Stopped,
}

/// What `read_sprint` says of a sprint.
struct Sprint {
    goal: String,
    status: Status,
    /// Items met and counted of its Definition of Done, both 0 for one in free text.
    met: u64,
    total: u64,
    /// Whether it reached the number of restarts at which ummanu stops a sprint.
    out_of_restarts: bool,
    /// The [`digest`] of it.
    digest: String,
}

impl Sprint {
    /// The `sprint` of an answer; none when it is not of the contract's form.
    fn read(sprint: &Value) -> Option<Self> {
        let progress = sprint.get("progress")?;
        let count = |name: &str| {
            if progress.is_null() {
                Some(0)
            } else {
                progress.get(name)?.as_u64()
            }
        };
        Some(Self {
            goal: text(sprint, "goal")?,
            status: match sprint.get("status")?.as_str()? {
                "open" => Status::Open,
                CLOSED => Status::Closed,
                STOPPED => Status::Stopped,
                _ => return None,
            },
            met: count("met")?,
            total: count("total")?,
            out_of_restarts: sprint.get("budget")?.get("hard_reached")?.as_bool()?,
            digest: digest(sprint)?,
        })
    }

    /// What tells this state of it from the one before.
    fn seen(&self) -> &str {
        match self.status {
            Status::Open => &self.digest,
            Status::Closed => CLOSED,
            Status::Stopped => STOPPED,
        }
    }
}

/// The SHA-256 of all in `sprint` whose change shows that it moves: its cards with their states,
/// its resume, its comments, its Definition of Done and its current cards.
fn digest(sprint: &Value) -> Option<String> {
    let cards = sprint.get("cards")?.as_array()?.iter();
    let mut cards: Vec<[String; 2]> = cards
        .map(|card| Some([text(card, "ref")?, text(card, "state")?]))
        .collect::<Option<_>>()?;
    // The contract gives the cards no order.
    cards.sort_unstable();
    let mut facts = vec![json!(cards)];
    for name in ["resume", "comments", "definition_of_done", "current_cards"] {
        facts.push(sprint.get(name)?.clone());
    }
    let facts = Value::from(facts).to_string();
    Some(hex(&Sha256::digest(facts.as_bytes())))
}

/// A sprint seen open.
struct Followed {
    reference: String,
    /// The last [`Sprint::seen`], none until it was read.
    seen: Option<String>,
    /// When a run first saw `seen`, Unix seconds.
    since: i64,
    /// Whether the inbox took the event of `seen`.
    told: bool,
    /// Whether it is to be forgotten.
    over: bool,
}

impl Followed {
    /// The entry `value` of [`FILE`]; none when it is malformed.
    fn read(value: &Value) -> Option<Self> {
        Some(Self {
            reference: text(value, "ref")?,
            seen: string_or_null(value, "seen")?.as_str().map(str::to_owned),
            since: value.get("since")?.as_i64()?,
            told: value.get("told")?.as_bool()?,
            over: false,
        })
    }

    /// The entry of [`FILE`].
    fn value(&self) -> Value {
        json!({"ref": self.reference, "seen": self.seen, "since": self.since, "told": self.told})
    }
}
