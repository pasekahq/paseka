//! The owner's meetings of one date (ADR-0194 section 3), an owner-designed addition, not a port:
//! C6 `day_meetings` read from the connected calendar at each call. [`answer`] makes one
//! `calendar_events` call with a window of its own on the connectors runner's assistant socket,
//! outside any turn, and keeps of each event only what C6 `Meeting` carries.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use paseka_civil::Zone;
use paseka_contracts::generated::c6::{
    DayMeetings, DayMeetingsRequest, DayMeetingsState, ErrorCode, Meeting,
};
use paseka_contracts::generated::c11::AssistantCall;
use serde_json::{Map, Value};

use crate::aim_run::CONNECTORS_ENABLED;
use crate::config::{self, Config};
use crate::day_summary::{cut, utc_of, window};
use crate::goals::one_line;
use crate::tools::connectors::{ASSISTANT_SOCKET, Unanswered, exchange};
use crate::zone::{parse_utc, rfc3339};

/// How long the runner may take, within the 15 seconds C6 gives the whole answer.
pub const DEADLINE: Duration = Duration::from_secs(14);
/// Most meetings of an answer, C6 `DayMeetings.meetings`, and events asked of the runner.
pub const MAX_MEETINGS: usize = 100;
/// Most characters of a title and of a place, C6 `Meeting`.
pub const TEXT_CHARS: usize = 200;
/// C11 `AssistantCall.turn` of a call outside a turn.
const NO_TURN: &str = "0:0";
/// The tool that lists events.
const TOOL: &str = "calendar_events";
/// Most characters of the runner's error in the engine's log line.
const LOGGED_CHARS: usize = 300;

/// Where the meetings are read and in which zone.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The connectors runner's assistant socket; none while `connectors.enabled` does not list
    /// `calendar`.
    pub socket: Option<PathBuf>,
    /// The owner's zone.
    pub zone: Zone,
    /// How long the runner may take.
    pub deadline: Duration,
}

impl Settings {
    /// The settings of `config` in `zone`, each `PASEKA_*` variable read through `env` winning
    /// over its key.
    ///
    /// # Errors
    /// [`config::Error`] of `connectors.run_dir`, unset or invalid while the calendar is enabled.
    pub fn read(
        config: &Config,
        env: &dyn Fn(&str) -> Option<OsString>,
        zone: Zone,
    ) -> Result<Self, config::Error> {
        let enabled = config.names(CONNECTORS_ENABLED, env);
        let socket = if enabled.iter().any(|name| name == "calendar") {
            let run_dir = config.path(config::CONNECTORS_RUN_DIR, env)?;
            Some(run_dir.join(ASSISTANT_SOCKET))
        } else {
            None
        };
        Ok(Self {
            socket,
            zone,
            deadline: DEADLINE,
        })
    }
}

/// The answer to C6 `day_meetings` under `settings`, or under the reason there are none.
///
/// # Errors
/// `bad_request` for a date that is not one.
pub fn answer(
    settings: Result<Settings, String>,
    request: &DayMeetingsRequest,
) -> Result<DayMeetings, (ErrorCode, String)> {
    let date = request.date.as_str();
    // The date's wall time as if in UTC, which is also how `parse_utc` reads an all-day event.
    let walls = window(&Zone::utc(), 0, date).ok_or_else(|| {
        (
            ErrorCode::BadRequest,
            "the date is not a date YYYY-MM-DD".to_owned(),
        )
    })?;
    let mut answer = DayMeetings {
        date: date.to_owned(),
        state: DayMeetingsState::NotConnected,
        meetings: None,
        more: None,
        reason: None,
    };
    let read = settings.map_err(Failure::Settings).and_then(|settings| {
        let utc = |local| utc_of(&settings.zone, local);
        listed(&settings, walls, (utc(walls.0), utc(walls.1)))
    });
    match read {
        Ok(None) => {}
        Ok(Some((meetings, more))) => {
            answer.state = DayMeetingsState::Connected;
            answer.meetings = Some(meetings);
            answer.more = Some(more);
        }
        Err(failure) => {
            failure.log();
            answer.state = DayMeetingsState::Failed;
            answer.reason = Some(failure.reason().to_owned());
        }
    }
    Ok(answer)
}

/// Why a connected calendar was not read.
#[derive(Debug)]
enum Failure {
    /// The engine's settings, with what is wrong.
    Settings(String),
    /// The runner gave no answer.
    Unanswered(Unanswered),
    /// The runner's `error`.
    Refused(String),
    /// The result is not what `calendar_events` answers.
    OutOfContract,
}

impl Failure {
    /// C6 `DayMeetings.reason`, fixed words that quote neither the runner nor Google.
    fn reason(&self) -> &'static str {
        match self {
            Self::Settings(_) => "the engine's calendar or time zone settings are invalid",
            Self::Unanswered(Unanswered::NotRunning(_)) => "the connectors runner is not running",
            Self::Unanswered(
                Unanswered::Unsent(_) | Unanswered::Broken(_) | Unanswered::Stopped,
            ) => "the connection to the connectors runner failed",
            Self::Unanswered(Unanswered::Late) => "the calendar did not answer in time",
            Self::Unanswered(Unanswered::OutOfContract(_)) | Self::OutOfContract => {
                "the connectors runner answered out of contract"
            }
            Self::Refused(_) => "the connectors runner could not read the calendar",
        }
    }

    /// One stderr line, with the detail only where it cannot quote an event.
    fn log(&self) {
        let reason = self.reason();
        match self {
            Self::Settings(detail) | Self::Refused(detail) => eprintln!(
                "paseka-engine: day meetings: {reason}: {}",
                cut(&one_line(detail), LOGGED_CHARS)
            ),
            Self::Unanswered(_) | Self::OutOfContract => {
                eprintln!("paseka-engine: day meetings: {reason}");
            }
        }
    }
}

/// The meetings between the Unix times `instants` and whether the calendar holds more of them;
/// none when the calendar is not connected. An all-day event is matched by its dates against
/// `walls`.
fn listed(
    settings: &Settings,
    walls: (i64, i64),
    instants: (i64, i64),
) -> Result<Option<(Vec<Meeting>, bool)>, Failure> {
    let Some(socket) = &settings.socket else {
        return Ok(None);
    };
    let mut args = Map::new();
    // The source leaves out an event that ends at the window's start, and one without a length at
    // midnight does.
    args.insert("from".to_owned(), rfc3339(instants.0 - 1).into());
    args.insert("to".to_owned(), rfc3339(instants.1).into());
    args.insert("limit".to_owned(), MAX_MEETINGS.into());
    let call = AssistantCall {
        tool: TOOL.to_owned(),
        args,
        turn: NO_TURN.to_owned(),
        confirm: None,
    };
    let reply = exchange(socket, &call, settings.deadline, None).map_err(Failure::Unanswered)?;
    match (reply.result, reply.error) {
        (_, Some(_)) if reply.no_grant == Some(true) => Ok(None),
        (_, Some(error)) => Err(Failure::Refused(error)),
        (Some(result), None) => meetings(&result, &settings.zone, walls, instants)
            .map(Some)
            .ok_or(Failure::OutOfContract),
        (None, None) => Err(Failure::OutOfContract),
    }
}

/// The meetings of `result`, the all-day ones first, then by start, and whether there are more;
/// none when it is out of contract.
fn meetings(
    result: &Map<String, Value>,
    zone: &Zone,
    walls: (i64, i64),
    instants: (i64, i64),
) -> Option<(Vec<Meeting>, bool)> {
    let more = result.get("more")?.as_bool()?;
    let mut found = Vec::new();
    for event in result.get("events")?.as_array()? {
        let (start, end) = (event.get("start")?.as_str()?, event.get("end")?.as_str()?);
        let all_day = start.len() == 10;
        if all_day != (end.len() == 10) {
            return None;
        }
        let (start, end) = (parse_utc(start, false)?, parse_utc(end, false)?);
        let (from, to) = if all_day { walls } else { instants };
        if start >= to || (start < from && end <= from) {
            continue;
        }
        let clock = |at: i64| (!all_day).then(|| zone.local(at).ymd_hm());
        let meeting = Meeting {
            title: text(event.get("summary")),
            all_day,
            start: clock(start),
            end: clock(end),
            place: text(event.get("location")),
            starts_before: start < from,
            ends_after: end > to,
        };
        found.push(((!all_day, start), meeting));
    }
    crate::sort::sort_by(&mut found, |(a, _), (b, _)| a.cmp(b));
    let more = more || found.len() > MAX_MEETINGS;
    found.truncate(MAX_MEETINGS);
    Some((
        found.into_iter().map(|(_, meeting)| meeting).collect(),
        more,
    ))
}

/// `value` as one line without control characters and marks that turn the direction of the text
/// around it, at most [`TEXT_CHARS`] characters; none when nothing is left.
fn text(value: Option<&Value>) -> Option<String> {
    let kept: String = value?
        .as_str()?
        .chars()
        .filter(|c| c.is_whitespace() || !c.is_control())
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect();
    let line = cut(&one_line(&kept), TEXT_CHARS);
    (!line.is_empty()).then_some(line)
}
