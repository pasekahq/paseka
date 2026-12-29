//! The steers of one running turn (ADR-0140 section 6): texts the server queues while the turn
//! runs and its loop adds to its next model request. An owner-designed addition, not a port.

use std::sync::{Mutex, MutexGuard, PoisonError};

use paseka_contracts::generated::c4g::{Block, BlockType, Message};

/// The line before a steer's text in the message the model reads.
pub const STEER_HEADER: &str = "A steer for this task arrived while you worked on it:";

/// What [`Steers::push`] did with a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    /// Queued for the turn's next model request.
    Queued,
    /// The turn holds it already, queued or taken; nothing changed.
    Held,
    /// The turn's loop has ended; nothing changed.
    Closed,
}

/// The steers queued for one run of a turn and the ones its loop took.
#[derive(Debug, Default)]
pub struct Steers(Mutex<Queue>);

#[derive(Debug, Default)]
struct Queue {
    pending: Vec<String>,
    taken: Vec<String>,
    closed: bool,
}

impl Steers {
    /// Queues `text` unless the run holds it already or its loop has ended.
    pub fn push(&self, text: &str) -> Pushed {
        let mut queue = self.lock();
        if queue.closed {
            return Pushed::Closed;
        }
        if queue.pending.iter().chain(&queue.taken).any(|t| t == text) {
            return Pushed::Held;
        }
        queue.pending.push(text.to_owned());
        Pushed::Queued
    }

    /// The texts queued since the last take, oldest first.
    pub fn take(&self) -> Vec<String> {
        let mut queue = self.lock();
        let pending = std::mem::take(&mut queue.pending);
        queue.taken.extend(pending.iter().cloned());
        pending
    }

    /// Closes the queue unless a text waits, which it takes instead: a loop about to end calls
    /// it, so a steer queued before the close is never left untaken.
    pub fn close_or_take(&self) -> Vec<String> {
        let mut queue = self.lock();
        if queue.pending.is_empty() {
            queue.closed = true;
        }
        let pending = std::mem::take(&mut queue.pending);
        queue.taken.extend(pending.iter().cloned());
        pending
    }

    /// Closes the queue and takes the texts that wait: a loop about to send its last request calls
    /// it, so no later steer is accepted that nothing would read.
    pub fn close_and_take(&self) -> Vec<String> {
        let mut queue = self.lock();
        queue.closed = true;
        let pending = std::mem::take(&mut queue.pending);
        queue.taken.extend(pending.iter().cloned());
        pending
    }

    /// Closes the queue; the texts queued and never taken.
    pub fn close(&self) -> Vec<String> {
        let mut queue = self.lock();
        queue.closed = true;
        std::mem::take(&mut queue.pending)
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The text block a steer's `text` is in the conversation: [`STEER_HEADER`], a blank line and the
/// text.
pub fn block(text: &str) -> Block {
    Block {
        text: Some(format!("{STEER_HEADER}\n\n{text}")),
        ..super::block(BlockType::Text)
    }
}

/// Whether `messages` hold the block of steer `text`.
pub fn held(messages: &[Message], text: &str) -> bool {
    let wanted = block(text);
    messages
        .iter()
        .flat_map(|m| &m.content)
        .any(|b| *b == wanted)
}
