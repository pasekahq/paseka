//! The owner inbox as a run over ummanu's board gives it events (ADR-0204 section 6), an
//! owner-designed addition, not a port: one run of `paseka-inbox sprint-event` for each event, by
//! the program beside this binary.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use paseka_contracts::generated::c1::Kind;
use serde_json::{Value, json};

use crate::child;
use crate::ummanu_run::{Board, Stop};

/// The program that publishes an event.
const INBOX: &str = "paseka-inbox";
/// Longest one run of [`INBOX`] takes before it is killed.
const INBOX_DEADLINE: Duration = Duration::from_secs(10);

/// The way to the owner inbox in one run.
pub(crate) struct Inbox<'a> {
    /// The config file of [`INBOX`], none for the one it finds itself.
    pub(crate) config: Option<&'a Path>,
    /// When the work on the owner's events ends, the last run of [`INBOX`] included.
    pub(crate) end: Instant,
}

impl Inbox<'_> {
    /// The time until [`Inbox::end`], a [`Stop::Away`] that names `work` when there is none.
    pub(crate) fn time_left(&self, work: &str) -> Result<Duration, Stop> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Stop::Away(format!("no time was left for {work}")));
        }
        Ok(left)
    }

    /// Gives the inbox the event of `kind` with `payload` about the card or sprint `reference` of
    /// `board`.
    pub(crate) fn publish(
        &self,
        board: &Board<'_>,
        reference: &str,
        kind: Kind,
        payload: &Value,
    ) -> Result<(), Stop> {
        let this =
            std::env::current_exe().map_err(|e| Stop::Failed(format!("this binary: {e}")))?;
        // Beside this binary, never one of `PATH`.
        let program = this.with_file_name(INBOX);
        let mut command = Command::new(&program);
        command.arg("sprint-event");
        if let Some(config) = self.config {
            command.arg("--config").arg(config);
        }
        let event = json!({"kind": kind.as_str(), "payload": payload});
        let named = format!("{INBOX} sprint-event for {reference}");
        let deadline = self.end.min(Instant::now() + INBOX_DEADLINE);
        let ended = child::run(&mut command, event.to_string().into_bytes(), deadline)
            .map_err(|e| Stop::Failed(format!("cannot run {}: {e}", program.display())))?
            .ok_or_else(|| Stop::Away(format!("{named} did not end in time and was killed")))?;
        if ended.status.success() {
            return Ok(());
        }
        let reason = format!("{named} {}", board.shown(&ended.failure()));
        Err(Stop::new(ended.status.code() == Some(1), reason))
    }
}
