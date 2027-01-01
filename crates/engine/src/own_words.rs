//! What the owner wrote in the last turns of each session, in their own words: what the tool
//! `ummanu` checks a quotation against (ADR-0204 section 5). In memory only.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::zone::rfc3339;

/// Most messages kept of one session.
pub const MAX_MESSAGES: usize = 8;
/// Most bytes kept of all sessions, the session key of each message included.
pub const MAX_BYTES: usize = 64 * 1024;

/// The owner's own words of one turn.
#[derive(Debug, Clone)]
pub struct Message {
    /// The session key of the turn.
    pub session: String,
    /// The channel's id of the message.
    pub id: u64,
    /// Unix seconds when the channel got it.
    pub at: i64,
    /// The words (C6 `own_words`).
    pub words: String,
}

impl Message {
    /// Whether `quotation` is one or more whole consecutive lines of the message, compared
    /// without white space at the ends of a line.
    pub fn holds(&self, quotation: &str) -> bool {
        let (own, quoted) = (lines(&self.words), lines(quotation.trim()));
        !quotation.trim().is_empty() && own.windows(quoted.len()).any(|part| part == quoted)
    }

    /// The message as the `message_ref` of `record_owner_answer` names it.
    pub fn reference(&self) -> String {
        format!(
            "{}, message {}, {}",
            self.session,
            self.id,
            rfc3339(self.at)
        )
    }
}

/// The lines of `text` without the white space at their ends, at least one.
fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(str::trim).collect()
}

/// The last [`MAX_MESSAGES`] messages of each session, at most [`MAX_BYTES`] in all; the clones
/// share them.
#[derive(Debug, Clone, Default)]
pub struct OwnWords(Arc<Mutex<Kept>>);

#[derive(Debug, Default)]
struct Kept {
    /// Each message with its number, oldest first.
    messages: VecDeque<(u64, Message)>,
    /// Messages kept so far, the number of the last one.
    count: u64,
}

impl OwnWords {
    /// Keeps `message`, which pushes out the oldest ones past a limit.
    pub fn keep(&self, message: Message) {
        let mut kept = self.lock();
        let of_session: Vec<usize> = kept
            .messages
            .iter()
            .enumerate()
            .filter(|(_, (_, held))| held.session == message.session)
            .map(|(at, _)| at)
            .collect();
        if of_session.len() >= MAX_MESSAGES {
            kept.messages.remove(of_session[0]);
        }
        kept.count += 1;
        let number = kept.count;
        kept.messages.push_back((number, message));
        while kept.bytes() > MAX_BYTES {
            kept.messages.pop_front();
        }
    }

    /// What a turn of `session` that begins now may quote.
    pub fn quotable(&self, session: &str) -> Quotable {
        Quotable {
            own_words: self.clone(),
            session: session.to_owned(),
            last: self.lock().count,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Kept {
    fn bytes(&self) -> usize {
        self.messages
            .iter()
            .map(|(_, held)| held.session.len() + held.words.len())
            .sum()
    }
}

/// The messages of one session kept when a turn began. One that comes later never joins them, so
/// a call repeated in its turn names the same message.
#[derive(Debug, Clone)]
pub struct Quotable {
    own_words: OwnWords,
    session: String,
    last: u64,
}

impl Quotable {
    /// The session key.
    pub fn session(&self) -> &str {
        &self.session
    }

    /// Those still kept that the channel got after the Unix second `since`, newest first.
    pub fn later_than(&self, since: i64) -> Vec<Message> {
        let kept = self.own_words.lock();
        kept.messages
            .iter()
            .rev()
            .filter(|(number, held)| {
                *number <= self.last && held.session == self.session && held.at > since
            })
            .map(|(_, held)| held.clone())
            .collect()
    }
}
