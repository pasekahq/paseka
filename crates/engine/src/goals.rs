//! The core's goal nudges in an owner turn (ADR-0143 section 5), an owner-designed addition, not
//! a port. At the start of a top-level owner turn the engine asks the plugin host's client socket
//! `plugins.socket` for C12 `goals_context`, the whole call within [`DEADLINE`]; an offer becomes
//! the `<goals-today>` block of the turn's ephemeral context ([`block`]), never journaled. The
//! agent may begin one line of its reply with [`MARKER`]; [`Nudge`] removes the marker from every
//! text the owner gets, keeps the first marked line of the turn and drops the others, and the
//! engine reports C12 `goals_nudged` with whether a line was kept.

use std::fmt;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseka_contracts::generated::c12::{
    ClientOp, ClientRequest, ClientResponse, GoalOffer, GoalPeriod, GoalTone, GoalsContext,
    GoalsNudged, Lang,
};

/// The whole `goals_context` call, connect to last byte: a later answer starts the turn without
/// the block (ADR-0143 section 5, as the garden's pointers of ADR-0077). 400 ms like the garden's
/// `DEFAULT_POINTERS_DEADLINE`: on the reference deployment the host answered Vlad's real turns
/// in 157 ms twice, and a late offer is lost for the turn.
pub const DEADLINE: Duration = Duration::from_millis(400);
/// The whole `goals_nudged` report after the turn; the reply is already final then.
pub const REPORT_DEADLINE: Duration = Duration::from_secs(2);
/// The marker the agent begins its goal line with; the owner never sees it.
pub const MARKER: &str = "⟦goal⟧";
/// Most bytes of a host answer.
const MAX_ANSWER: usize = 256 * 1024;

/// The ids of the core prompts of the block (ADR-0138): the rules, then one per tone.
pub const PROMPT_RULES: &str = "goal_nudges";
/// The prompt of the tone `soft`.
pub const PROMPT_SOFT: &str = "goal_nudges_tone_soft";
/// The prompt of the tone `straight`.
pub const PROMPT_STRAIGHT: &str = "goal_nudges_tone_straight";
/// The prompt of the tone `harsh`.
pub const PROMPT_HARSH: &str = "goal_nudges_tone_harsh";

/// The core prompt id of `tone`.
pub const fn tone_prompt(tone: GoalTone) -> &'static str {
    match tone {
        GoalTone::Soft => PROMPT_SOFT,
        GoalTone::Straight => PROMPT_STRAIGHT,
        GoalTone::Harsh => PROMPT_HARSH,
    }
}

/// Why a call to the host failed.
#[derive(Debug)]
pub enum Error {
    /// Connecting, writing or reading failed.
    Io(io::Error),
    /// The deadline passed before the answer's last byte.
    Timeout,
    /// The answer is not a C12 `ClientResponse` with the expected result.
    Malformed(String),
    /// The host refused the call.
    Refused(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "plugins socket: {e}"),
            Self::Timeout => f.write_str("the plugin host timed out"),
            Self::Malformed(what) => write!(f, "malformed plugin host answer: {what}"),
            Self::Refused(why) => write!(f, "the plugin host refused: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// Client of the plugin host's client socket for the two goal operations.
#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
    deadline: Duration,
}

impl Client {
    /// A client of the host listening at `socket` whose `goals_context` ends within [`DEADLINE`].
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self::with_deadline(socket, DEADLINE)
    }

    /// A client whose `goals_context` ends within `deadline`.
    pub fn with_deadline(socket: impl Into<PathBuf>, deadline: Duration) -> Self {
        Self {
            socket: socket.into(),
            deadline,
        }
    }

    /// C12 `goals_context`: at most one offer, or why there is none.
    ///
    /// # Errors
    /// [`Error`] when the host is down, late, refuses or answers out of contract.
    pub fn context(&self) -> Result<GoalsContext, Error> {
        let answer = self.call(&request(ClientOp::GoalsContext), self.deadline)?;
        serde_json::from_value(answer).map_err(|e| Error::Malformed(e.to_string()))
    }

    /// C12 `goals_nudged`: whether the reply used the offer `offer_id`.
    ///
    /// # Errors
    /// As [`Client::context`].
    pub fn nudged(&self, offer_id: &str, used: bool) -> Result<GoalsNudged, Error> {
        let mut report = request(ClientOp::GoalsNudged);
        report.offer_id = Some(offer_id.to_owned());
        report.used = Some(used);
        let answer = self.call(&report, REPORT_DEADLINE)?;
        serde_json::from_value(answer).map_err(|e| Error::Malformed(e.to_string()))
    }

    /// One request line and its one answer line, the whole exchange within `budget`.
    fn call(&self, request: &ClientRequest, budget: Duration) -> Result<serde_json::Value, Error> {
        let deadline = Instant::now() + budget;
        let left = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(Error::Timeout)
        };
        let mut stream = UnixStream::connect(&self.socket).map_err(Error::Io)?;
        let mut line = serde_json::to_vec(request).map_err(|e| Error::Malformed(e.to_string()))?;
        line.push(b'\n');
        stream.set_write_timeout(Some(left()?)).map_err(Error::Io)?;
        stream.write_all(&line).map_err(timeout_or_io)?;
        let mut answer = Vec::new();
        let mut chunk = [0_u8; 4096];
        while !answer.ends_with(b"\n") {
            stream.set_read_timeout(Some(left()?)).map_err(Error::Io)?;
            let read = stream.read(&mut chunk).map_err(timeout_or_io)?;
            if read == 0 {
                break;
            }
            answer.extend_from_slice(&chunk[..read]);
            if answer.len() > MAX_ANSWER {
                return Err(Error::Malformed("answer too long".into()));
            }
        }
        let response: ClientResponse =
            serde_json::from_slice(&answer).map_err(|e| Error::Malformed(e.to_string()))?;
        if !response.ok {
            return Err(Error::Refused(response.refusal.map_or_else(
                || "no reason".to_owned(),
                |r| format!("{}: {}", r.code.as_str(), r.message),
            )));
        }
        response
            .result
            .ok_or_else(|| Error::Malformed("no result".into()))
    }
}

/// A request of `op` with no other field; the host answers in its own language.
fn request(op: ClientOp) -> ClientRequest {
    ClientRequest {
        op,
        lang: None,
        plugin: None,
        enabled: None,
        view: None,
        tool: None,
        args: None,
        key: None,
        value: None,
        valid_from: None,
        id: None,
        text: None,
        offer_id: None,
        used: None,
    }
}

fn timeout_or_io(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Error::Timeout,
        _ => Error::Io(e),
    }
}

/// The `<goals-today>` block of `offer`: the rules `rules`, the tone's prompt `tone`, then one
/// line per item with the host's numbers as given.
pub fn block(offer: &GoalOffer, rules: &str, tone: &str) -> String {
    let lines: Vec<String> = offer
        .items
        .iter()
        .map(|item| {
            let week = item.period == GoalPeriod::Week;
            let unit = if item.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", item.unit)
            };
            let (remaining, value) = (number(item.remaining), number(item.value));
            match (offer.lang, item.min) {
                (Lang::Ru, Some(min)) => format!(
                    "- {}: ещё {remaining}{unit} ({value} из {}{})",
                    item.label,
                    number(min),
                    if week { " за неделю" } else { "" }
                ),
                (Lang::Ru, None) => format!(
                    "- {}: ещё {remaining}{unit}{}",
                    item.label,
                    if week { " за неделю" } else { "" }
                ),
                (Lang::En, Some(min)) => format!(
                    "- {}: {remaining}{unit} to go ({value} of {}{})",
                    item.label,
                    number(min),
                    if week { " this week" } else { "" }
                ),
                (Lang::En, None) => format!(
                    "- {}: {remaining}{unit} to go{}",
                    item.label,
                    if week { " this week" } else { "" }
                ),
            }
        })
        .collect();
    format!(
        "<goals-today>\n{}\n\n{}\n\n{}\n</goals-today>",
        rules.trim(),
        tone.trim(),
        lines.join("\n")
    )
}

/// `value` as the host rounded it: a whole number without a fraction.
fn number(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON && value.abs() < 1e15 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

/// The goal line of one turn across its texts. In a turn with an offer, the first line that
/// begins with [`MARKER`] is kept without it and every later one is dropped; in a turn without
/// one, every such line is dropped, since the host allowed no nudge. A marker inside a line is
/// removed, and in a turn with an offer it makes that line the kept one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Nudge {
    offered: bool,
    kept: bool,
}

impl Nudge {
    /// The goal line of a turn the host gave an offer, or none when `offered` is false.
    pub const fn new(offered: bool) -> Self {
        Self {
            offered,
            kept: false,
        }
    }

    /// Whether a goal line was kept.
    pub const fn used(self) -> bool {
        self.kept
    }

    /// `text` as the owner gets it.
    pub fn strip(&mut self, text: &str) -> String {
        if !text.contains(MARKER) {
            return text.to_owned();
        }
        let mut out = String::with_capacity(text.len());
        let mut dropped = false;
        for line in text.split_inclusive('\n') {
            let body = line
                .trim_start()
                .trim_start_matches(['-', '*', '•'])
                .trim_start();
            let open = self.offered && !self.kept;
            if body.starts_with(MARKER) {
                if !open {
                    dropped = true;
                    continue;
                }
                self.kept = true;
            } else if line.contains(MARKER) && open {
                self.kept = true;
            }
            out.push_str(&remove_marker(line));
        }
        if dropped {
            let end = out.trim_end().len();
            out.truncate(end);
        }
        out
    }
}

/// `line` without any marker, and without the one space that follows a marker.
fn remove_marker(line: &str) -> String {
    line.replace(&format!("{MARKER} "), "").replace(MARKER, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use paseka_contracts::generated::c12::GoalOfferItem;

    #[test]
    fn the_goals_context_deadline_is_400_ms_like_the_gardens_pointers() {
        assert_eq!(DEADLINE, Duration::from_millis(400));
        assert_eq!(DEADLINE, crate::garden::DEFAULT_POINTERS_DEADLINE);
    }

    fn offer(lang: Lang) -> GoalOffer {
        GoalOffer {
            id: "o1".into(),
            lang,
            tone: GoalTone::Harsh,
            items: vec![
                GoalOfferItem {
                    plugin: "nutrition".into(),
                    label: "белок".into(),
                    value: 105.0,
                    min: Some(120.0),
                    remaining: 15.0,
                    unit: "г".into(),
                    period: GoalPeriod::Day,
                },
                GoalOfferItem {
                    plugin: "activity".into(),
                    label: "отжимания".into(),
                    value: 0.0,
                    min: Some(50.0),
                    remaining: 50.0,
                    unit: "раз".into(),
                    period: GoalPeriod::Week,
                },
                GoalOfferItem {
                    plugin: "nutrition".into(),
                    label: "клетчатка".into(),
                    value: 12.5,
                    min: None,
                    remaining: 7.5,
                    unit: "г".into(),
                    period: GoalPeriod::Day,
                },
            ],
        }
    }

    #[test]
    fn the_block_frames_the_rules_the_tone_and_one_line_per_item_with_the_given_numbers() {
        assert_eq!(
            block(&offer(Lang::Ru), " Rules.\n", "Harsh."),
            "<goals-today>\nRules.\n\nHarsh.\n\n- белок: ещё 15 г (105 из 120)\n\
             - отжимания: ещё 50 раз (0 из 50 за неделю)\n- клетчатка: ещё 7.5 г\n</goals-today>"
        );
        assert!(
            block(&offer(Lang::En), "R", "T").contains("- белок: 15 г to go (105 of 120)\n"),
            "{}",
            block(&offer(Lang::En), "R", "T")
        );
    }

    #[test]
    fn the_first_marked_line_is_kept_without_its_marker_and_later_ones_are_dropped() {
        let mut nudge = Nudge::new(true);
        assert_eq!(nudge.strip("Paris."), "Paris.");
        assert!(!nudge.used());
        let reply = "Yes, Paris.\n\n⟦goal⟧ Protein: 15 g to go.\n⟦goal⟧ Push-ups: 50.\n";
        assert_eq!(nudge.strip(reply), "Yes, Paris.\n\nProtein: 15 g to go.");
        assert!(nudge.used());
        assert_eq!(nudge.strip("Later.\n⟦goal⟧ Again."), "Later.");
        assert_eq!(nudge.strip("inline ⟦goal⟧ marker"), "inline marker");
    }

    #[test]
    fn a_marker_inside_a_line_makes_that_line_the_goal_line() {
        let mut nudge = Nudge::new(true);
        assert_eq!(nudge.strip("Paris. ⟦goal⟧Go run."), "Paris. Go run.");
        assert!(nudge.used());
    }

    #[test]
    fn without_an_offer_every_marked_line_is_dropped() {
        let mut nudge = Nudge::new(false);
        assert_eq!(nudge.strip("Paris.\n⟦goal⟧ Protein!\n"), "Paris.");
        assert_eq!(nudge.strip("Paris. ⟦goal⟧inline"), "Paris. inline");
        assert!(!nudge.used());
    }

    #[test]
    fn a_host_that_is_absent_fails_fast() {
        let client = Client::new("/nonexistent/plugins.sock");
        assert!(matches!(client.context(), Err(Error::Io(_))));
    }
}
