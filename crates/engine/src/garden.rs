//! Client of the garden's C7 `forget`, `propose`, `search`, `reconcile_review`, `merge_review`,
//! `card_question`, `card_answer`, `who_question`, `who_answer`, `who_undo` and `people_named`:
//! HTTP/1.1 with JSON bodies over its Unix socket, one request per connection,
//! every connect, read and write within 5 s; the `search` of an owner turn's recall (ADR-0156)
//! ends within the deadline `garden.pointers_deadline_ms`, by default
//! [`DEFAULT_POINTERS_DEADLINE`] (ADR-0047 section 3b, ADR-0107). A `propose` that times out is
//! sent once more with [`PROPOSE_RETRY_TIMEOUT`]: the garden serves one connection at a time, so a
//! busy daemon can write the record and answer after the client gave up, and the seedbed answers
//! the same candidate again with the record it already holds. `unconfirmed` tells which facts are
//! only the assistant's conclusions, for every reader that shows facts to the model.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseka_contracts::generated::c7::{
    CardAnswerRequest, CardAnswerResponse, CardQuestionResponse, Error as GardenError, Fact,
    ForgetRequest, ForgetResponse, MergeReviewRequest, MergeReviewResponse, PeopleNamedRequest,
    PeopleNamedResponse, ProposeRequest, ProposeResponse, ReconcileReviewRequest,
    ReconcileReviewResponse, SearchRequest, SearchResponse, SourceKind, WhoAnswerRequest,
    WhoAnswerResponse, WhoQuestionResponse, WhoUndoRequest, WhoUndoResponse,
};

use crate::config::{self, Config};
use crate::gateway::{self, Malformed};

/// The C7 deadline of every read and write of a connection, used for the connect too.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The whole recall of an owner turn, connect to last byte, when `garden.pointers_deadline_ms` is
/// unset: a later answer starts the turn without recalled facts (ADR-0047 section 3b, ADR-0107;
/// 750 ms since the amendment of 2026-12-07: the reference host answers in 0.53 to 0.54 s, past
/// the 400 ms and the 500 ms its owner had set).
pub const DEFAULT_POINTERS_DEADLINE: Duration = Duration::from_millis(750);
/// The connect and every read and write of the second `propose` after the first timed out.
pub const PROPOSE_RETRY_TIMEOUT: Duration = Duration::from_secs(30);
/// Most bytes of a C7 body.
const MAX_BODY: usize = 1024 * 1024;

/// The mark of an [`unconfirmed`] fact, as the model reads it.
pub(crate) const UNCONFIRMED: &str = "the assistant's own conclusion, not confirmed by the owner";

/// Whether `fact` is the assistant's own conclusion that nobody else stated: its source is an
/// agent, and its statements, where it has them, count none of the owner and none of `other`, raw
/// material that may be the owner's own message. `unknown` statements confirm nothing.
pub(crate) fn unconfirmed(fact: &Fact) -> bool {
    fact.source_kind == Some(SourceKind::Agent)
        && fact
            .statements
            .as_ref()
            .is_none_or(|stated| stated.owner == 0 && stated.other == 0)
}

/// The recall deadline `garden.pointers_deadline_ms` names: `env` when set, else the file's
/// integer, else [`DEFAULT_POINTERS_DEADLINE`]; milliseconds above 0, a value past 5 s cut to it.
///
/// # Errors
/// [`config::Error::NotPositive`] for a value that is not a positive decimal integer.
pub fn pointers_deadline(
    config: &Config,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Duration, config::Error> {
    let default = usize::try_from(DEFAULT_POINTERS_DEADLINE.as_millis()).unwrap_or(usize::MAX);
    let ms = config.positive(config::GARDEN_POINTERS_DEADLINE_MS, env, default)?;
    Ok(Duration::from_millis(u64::try_from(ms).unwrap_or(u64::MAX)).min(TIMEOUT))
}

/// Why a garden call failed.
#[derive(Debug)]
pub enum Error {
    /// Connecting, writing or reading failed, or the answer breaks the wire format.
    Unreachable(gateway::Error),
    /// The garden answered with a C7 `Error`.
    Rejected {
        /// HTTP status of the answer.
        status: u16,
        /// The answer body.
        error: GardenError,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(gateway::Error::Io(e)) => write!(f, "garden socket: {e}"),
            Self::Unreachable(gateway::Error::Timeout) => f.write_str("garden timed out"),
            Self::Unreachable(gateway::Error::Malformed(what)) => {
                write!(f, "malformed garden answer: {what}")
            }
            Self::Unreachable(e) => write!(f, "garden: {e}"),
            Self::Rejected { status, error } => write!(
                f,
                "garden refused the call: {status} {}: {}",
                error.code.as_str(),
                error.message
            ),
        }
    }
}

impl std::error::Error for Error {}

/// A client of the garden at one socket; every call opens its own connection.
#[derive(Debug, Clone)]
pub struct Client {
    http: gateway::Client,
    /// The same socket with the connect and every read and write bounded by
    /// `pointers_deadline`.
    quick: gateway::Client,
    /// The whole recall of an owner turn.
    pointers_deadline: Duration,
    /// The same socket with the connect and every read and write bounded by
    /// [`PROPOSE_RETRY_TIMEOUT`], for the second `propose`.
    patient: gateway::Client,
}

impl Client {
    /// A client of the garden listening at `socket`, its recall deadline
    /// [`DEFAULT_POINTERS_DEADLINE`].
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self::with_pointers_deadline(socket, DEFAULT_POINTERS_DEADLINE)
    }

    /// A client of the garden listening at `socket` whose recalls end within
    /// `deadline`, at most the 5 s of every C7 read and write.
    pub fn with_pointers_deadline(socket: impl Into<PathBuf>, deadline: Duration) -> Self {
        let socket = socket.into();
        let deadline = deadline.min(TIMEOUT);
        Self {
            http: gateway::Client::new(socket.clone(), TIMEOUT, TIMEOUT),
            quick: gateway::Client::new(socket.clone(), deadline, deadline),
            pointers_deadline: deadline,
            patient: gateway::Client::new(socket, PROPOSE_RETRY_TIMEOUT, PROPOSE_RETRY_TIMEOUT),
        }
    }

    /// C7 `search` for the recall of an owner turn (ADR-0156): the same call as
    /// [`Client::search`], the whole call within the client's recall deadline.
    ///
    /// # Errors
    /// [`Error`]; a call past the deadline is [`Error::Unreachable`] with
    /// [`gateway::Error::Timeout`].
    pub fn recall(&self, request: &SearchRequest) -> Result<SearchResponse, Error> {
        let deadline = Instant::now() + self.pointers_deadline;
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer =
            answer(
                self.quick
                    .exchange("POST /v1/search", Some(&body), Some(deadline), MAX_BODY),
            )?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a SearchResponse"))
    }

    /// C7 `forget`.
    ///
    /// # Errors
    /// [`Error`].
    pub fn forget(&self, request: &ForgetRequest) -> Result<ForgetResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/forget", &body)?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a ForgetResponse"))
    }

    /// C7 `propose`; a call that times out is sent once more, the same body, with
    /// [`PROPOSE_RETRY_TIMEOUT`]. The seedbed answers a candidate it already holds unprocessed
    /// with that record (`Edge::seed`), so the second call writes no second record and returns
    /// the ref of the one a late first call wrote.
    ///
    /// # Errors
    /// [`Error`]; [`Error::Unreachable`] with [`gateway::Error::Timeout`] only when the second
    /// call timed out too.
    pub fn propose(&self, request: &ProposeRequest) -> Result<ProposeResponse, Error> {
        const LINE: &str = "POST /v1/propose";
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = match self.call(LINE, &body) {
            Err(Error::Unreachable(gateway::Error::Timeout)) => {
                answer(self.patient.exchange(LINE, Some(&body), None, MAX_BODY))?
            }
            other => other?,
        };
        serde_json::from_slice(&answer).map_err(|_| malformed("not a ProposeResponse"))
    }

    /// C7 `search`.
    ///
    /// # Errors
    /// [`Error`].
    pub fn search(&self, request: &SearchRequest) -> Result<SearchResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/search", &body)?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a SearchResponse"))
    }

    /// C7 `reconcile_review`.
    ///
    /// # Errors
    /// [`Error`].
    pub fn reconcile_review(
        &self,
        request: &ReconcileReviewRequest,
    ) -> Result<ReconcileReviewResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/reconcile_review", &body)?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a ReconcileReviewResponse"))
    }

    /// C7 `merge_review`.
    ///
    /// # Errors
    /// [`Error`].
    pub fn merge_review(&self, request: &MergeReviewRequest) -> Result<MergeReviewResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/merge_review", &body)?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a MergeReviewResponse"))
    }

    /// C7 `card_question`: the question to ask the owner next.
    ///
    /// # Errors
    /// [`Error`].
    pub fn card_question(&self) -> Result<CardQuestionResponse, Error> {
        let answer = self.call("POST /v1/card_question", b"{}")?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a CardQuestionResponse"))
    }

    /// C7 `card_answer`: the owner's answer to a question.
    ///
    /// # Errors
    /// [`Error`].
    pub fn card_answer(&self, request: &CardAnswerRequest) -> Result<CardAnswerResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/card_answer", &body)?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a CardAnswerResponse"))
    }

    /// C7 `who_question`: the question of who a person is to ask the owner next.
    ///
    /// # Errors
    /// [`Error`].
    pub fn who_question(&self) -> Result<WhoQuestionResponse, Error> {
        let answer = self.call("POST /v1/who_question", b"{}")?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a WhoQuestionResponse"))
    }

    /// C7 `who_answer`: the owner's answer to a question of who a person is.
    ///
    /// # Errors
    /// [`Error`].
    pub fn who_answer(&self, request: &WhoAnswerRequest) -> Result<WhoAnswerResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/who_answer", &body)?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a WhoAnswerResponse"))
    }

    /// C7 `who_undo`: takes back one answer of [`Client::who_answer`].
    ///
    /// # Errors
    /// [`Error`].
    pub fn who_undo(&self, request: &WhoUndoRequest) -> Result<WhoUndoResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/who_undo", &body)?;
        serde_json::from_slice(&answer).map_err(|_| malformed("not a WhoUndoResponse"))
    }

    /// C7 `people_named`, one answer for each name in its place.
    ///
    /// # Errors
    /// [`Error`]; an answer that leaves a name out is [`Error::Unreachable`] as malformed.
    pub fn people_named(&self, request: &PeopleNamedRequest) -> Result<PeopleNamedResponse, Error> {
        let body = serde_json::to_vec(request)
            .map_err(|e| Error::Unreachable(gateway::Error::Io(e.into())))?;
        let answer = self.call("POST /v1/people_named", &body)?;
        serde_json::from_slice(&answer)
            .ok()
            .filter(|named: &PeopleNamedResponse| named.answers.len() == request.names.len())
            .ok_or_else(|| malformed("not a PeopleNamedResponse of every name"))
    }

    /// The body of the `200` answer to `line` with `body`.
    fn call(&self, line: &str, body: &[u8]) -> Result<Vec<u8>, Error> {
        answer(self.http.exchange(line, Some(body), None, MAX_BODY))
    }
}

/// The body of a `200` answer of `exchanged`, else the C7 `Error` it carries.
fn answer(exchanged: Result<(u16, Vec<u8>), gateway::Error>) -> Result<Vec<u8>, Error> {
    let (status, answer) = exchanged.map_err(Error::Unreachable)?;
    if status == 200 {
        return Ok(answer);
    }
    match serde_json::from_slice(&answer) {
        Ok(error) => Err(Error::Rejected { status, error }),
        Err(_) => Err(malformed("non-200 body is not an Error")),
    }
}

fn malformed(what: &'static str) -> Error {
    Error::Unreachable(gateway::Error::Malformed(Malformed::Body(what)))
}
