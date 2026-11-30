//! The engine's part of the feedback signals (ADR-0127 sections 2 and 3, ADR-0133): per session
//! key, the character trigrams of the owner's previous prompt and the time its reply ended, so
//! that the next turn's journal line says whether it repeats it (`similar_to_previous`) and how
//! long after the reply it came (`gap_s`). Only numbers and a boolean reach the journal; the
//! trigrams stay in memory, at most [`MAX_TRIGRAMS`] per session, and never leave the process.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};

/// Most trigrams kept per session (about 4 KiB).
pub const MAX_TRIGRAMS: usize = 1024;
/// The similarity at which a prompt repeats the previous one.
pub const SIMILAR: f64 = 0.5;

struct Previous {
    trigrams: BTreeSet<[char; 3]>,
    replied_at: Option<f64>,
}

static SESSIONS: Mutex<Option<HashMap<String, Previous>>> = Mutex::new(None);

/// The character trigrams of `text`, lowercased, its whitespace runs made one space.
pub fn trigrams(text: &str) -> BTreeSet<[char; 3]> {
    let lower: Vec<char> = text
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    lower
        .windows(3)
        .map(|w| [w[0], w[1], w[2]])
        .take(MAX_TRIGRAMS)
        .collect()
}

/// The Jaccard similarity of two trigram sets; 0 when both are empty.
pub fn similarity(a: &BTreeSet<[char; 3]>, b: &BTreeSet<[char; 3]>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss, reason = "at most 2048 trigrams")]
    let ratio = a.intersection(b).count() as f64 / union as f64;
    ratio
}

/// What a new owner prompt of `session` at `now` is next to the previous one: whether it is
/// similar and the whole seconds since that reply ended; both none without a previous reply.
/// Remembers `prompt` for the next turn.
pub fn observe(session: &str, prompt: &str, now: f64) -> (Option<bool>, Option<u64>) {
    let mut guard = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
    let sessions = guard.get_or_insert_with(HashMap::new);
    let current = trigrams(prompt);
    let seen = sessions.get(session).and_then(|p| {
        let replied = p.replied_at?;
        Some((
            similarity(&p.trigrams, &current) >= SIMILAR,
            gap(replied, now),
        ))
    });
    sessions.insert(
        session.to_owned(),
        Previous {
            trigrams: current,
            replied_at: None,
        },
    );
    (seen.map(|s| s.0), seen.map(|s| s.1))
}

/// The whole seconds since `session`'s last reply ended, without remembering anything: for a
/// `/new` of that session.
pub fn since_reply(session: &str, now: f64) -> Option<u64> {
    let guard = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
    let replied = guard.as_ref()?.get(session)?.replied_at?;
    Some(gap(replied, now))
}

/// Records that `session`'s reply ended at `at`.
pub fn replied(session: &str, at: f64) {
    let mut guard = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(previous) = guard.get_or_insert_with(HashMap::new).get_mut(session) {
        previous.replied_at = Some(at);
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "seconds between two clock readings"
)]
fn gap(from: f64, to: f64) -> u64 {
    (to - from).max(0.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rephrased_prompt_is_similar_and_a_new_question_is_not() {
        let key = "agent:test:feedback";
        assert_eq!(
            observe(key, "show my reminders for tomorrow", 100.0),
            (None, None)
        );
        replied(key, 110.0);
        assert_eq!(since_reply(key, 130.0), Some(20));
        assert_eq!(
            observe(key, "show me my reminders for tomorrow please", 140.0),
            (Some(true), Some(30))
        );
        replied(key, 150.0);
        assert_eq!(
            observe(key, "what is the weather in the mountains", 160.0),
            (Some(false), Some(10))
        );
    }
}
