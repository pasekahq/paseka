// Port: THIRD_PARTY_NOTICES.md#ref-agent
//! Replies cut by the output limit: the request to continue, the parts joined into one reply,
//! and the end of a reply that fell into a repetition loop.

use paseka_contracts::generated::c4g::{Block, BlockType, Message, Role, StopReason};

use super::{
    DROPPED_TOOL_CALL_NUDGE, Ended, Kind, Live, block, empty, repetition, text, text_message, think,
};

/// The user message sent after a reply cut by the output limit.
pub(crate) const CONTINUE_NUDGE: &str = "[System: Your previous response was truncated by the output length limit. Continue exactly where you left off. Do not restart or repeat prior text. Finish the answer directly.]";
/// The answer in place of a reply that fell into a repetition loop.
const REPETITION: &str = "⚠️ **Response Stopped — Repetition Detected**\n\nThe model fell into a repetition loop while writing this response, so continuing would only produce more repeated text. The partial response was discarded.\n\n→ Switch to a different model with `/model`\n→ Or resend your message (your conversation history is preserved)";
/// Most requests to continue one reply; when the reply to the last is cut as well, the parts so
/// far are the answer.
const MAX_CONTINUATIONS: usize = 3;
/// Bytes of the parts from which a reply is not continued: one answer is one event of
/// `turn_events`, whose page holds 512 KiB (ADR-0031 section 2).
const MAX_CONTINUED_BYTES: usize = 128 * 1024;

/// The parts of a reply the output limit cut, none while no reply is.
#[derive(Default)]
pub(super) struct Cut {
    parts: Vec<String>,
    /// How many times the reply was continued.
    continued: usize,
    /// Whether a steer came after the last part, so that no part answers it.
    pub(super) steered: bool,
}

impl Live {
    /// `reply` of a step that stopped for `reason`, after the parts of it that earlier steps
    /// left, and why the whole stopped; `None` when it is cut and the next step continues it.
    pub(super) fn complete(
        &mut self,
        reply: Message,
        reason: StopReason,
    ) -> Option<(Message, StopReason)> {
        let nudge = match reason {
            _ if calls(&reply) => None,
            StopReason::MaxTokens => Some(CONTINUE_NUDGE),
            // The rest announced a call it did not make: nothing of the reply may go with the nudge.
            StopReason::ToolUse if self.is_cut() => Some(DROPPED_TOOL_CALL_NUDGE),
            _ => None,
        };
        match nudge {
            Some(nudge) => self.continue_cut(reply, nudge),
            None if self.is_cut() => Some((self.join_cut(reply), reason)),
            None => Some((reply, reason)),
        }
    }

    /// Keeps the cut `reply` as a part and asks for the rest with `nudge`; else the reply that ends
    /// the turn: the reference's text for a repetition loop, the parts once [`MAX_CONTINUATIONS`] or
    /// [`MAX_CONTINUED_BYTES`] is reached or `reply` adds no visible text.
    #[cold]
    fn continue_cut(
        &mut self,
        mut reply: Message,
        nudge: &'static str,
    ) -> Option<(Message, StopReason)> {
        let content = text(&reply);
        if repetition::dominated(&think::strip_blocks(&content)) {
            self.drop_cut(None);
            let stopped = text_message(Role::Assistant, REPETITION);
            return Some((stopped, StopReason::MaxTokens));
        }
        let size = content.len() + self.cut.parts.iter().map(String::len).sum::<usize>();
        let visible = empty::visible(&content);
        if self.cut.continued == MAX_CONTINUATIONS
            || size >= MAX_CONTINUED_BYTES
            || !visible && nudge == CONTINUE_NUDGE
        {
            return Some((self.join_cut(reply), StopReason::MaxTokens));
        }
        self.cut.continued += 1;
        if visible {
            self.cut.steered = false;
            self.cut.parts.push(content);
            // No vendor takes back a message that ends in thinking.
            while (reply.content.last()).is_some_and(|b| b.r#type == BlockType::Thinking) {
                reply.content.pop();
            }
            self.push(reply, Kind::Cut);
        }
        self.push(text_message(Role::User, nudge), Kind::Cut);
        None
    }

    /// `reply` with the parts before its text, whose messages leave the turn.
    #[cold]
    fn join_cut(&mut self, reply: Message) -> Message {
        // A bare tool marker beside a call is no part of the text.
        let mut reply = if calls(&reply) {
            empty::without_marker(reply)
        } else {
            reply
        };
        let mut parts = self.drop_cut(None);
        if parts.is_empty() {
            return reply;
        }
        let first = reply
            .content
            .iter_mut()
            .find(|b| b.r#type == BlockType::Text);
        if let Some(Block { text, .. }) = first {
            parts.extend(text.take());
            *text = Some(join(&parts));
        } else {
            let thinking = reply
                .content
                .iter()
                .take_while(|b| b.r#type == BlockType::Thinking)
                .count();
            let text = Block {
                text: Some(join(&parts)),
                ..block(BlockType::Text)
            };
            reply.content.insert(thinking, text);
        }
        reply
    }

    /// Forgets the cut reply and drops its messages from the turn, `kept` in the place of its
    /// last part; its parts.
    fn drop_cut(&mut self, mut kept: Option<Message>) -> Vec<String> {
        let turn = self.request.messages.split_off(self.history);
        let kinds = std::mem::take(&mut self.kinds);
        let last = turn
            .iter()
            .zip(&kinds)
            .rposition(|(m, kind)| *kind == Kind::Cut && m.role == Role::Assistant);
        for (at, (message, kind)) in turn.into_iter().zip(kinds).enumerate() {
            if kind != Kind::Cut {
                self.push(message, kind);
            } else if Some(at) == last
                && let Some(kept) = kept.take()
            {
                self.push(kept, Kind::Kept);
            }
        }
        std::mem::take(&mut self.cut).parts
    }

    /// Sends the parts of a cut reply again after a compaction, which keeps no message of them.
    #[cold]
    pub(super) fn resume_cut(&mut self) {
        if !self.is_cut() {
            return;
        }
        let sent = text_message(Role::Assistant, &join(&self.cut.parts));
        self.push(sent, Kind::Cut);
        self.push(text_message(Role::User, CONTINUE_NUDGE), Kind::Cut);
    }

    /// Whether a reply is cut and waits for its rest.
    pub(super) fn is_cut(&self) -> bool {
        !self.cut.parts.is_empty()
    }

    /// Keeps the parts of a cut reply whose rest does not come as one message of the turn, before
    /// a steer that came after them.
    #[cold]
    pub(super) fn keep_cut(&mut self) {
        let whole = text_message(Role::Assistant, &join(&self.cut.parts));
        self.drop_cut(Some(whole));
    }

    /// The end of a turn that `ended` before the rest of a cut reply came. The parts stay in the
    /// conversation, and they are the turn's answer unless it was interrupted or a steer after them,
    /// taken or `untaken`, got none.
    #[cold]
    pub(super) fn end_cut(&mut self, ended: Ended, untaken: bool) -> Ended {
        let answered = !self.cut.steered && !untaken;
        self.keep_cut();
        if !answered || matches!(ended, Ended::Interrupted | Ended::Stopped(_)) {
            return ended;
        }
        eprintln!(
            "paseka-engine: the rest of a reply cut by the output limit did not come: {ended}"
        );
        Ended::Stopped(StopReason::MaxTokens)
    }
}

/// Whether `reply` calls a tool.
fn calls(reply: &Message) -> bool {
    reply.content.iter().any(|b| b.r#type == BlockType::ToolUse)
}

/// `parts` in order, a newline between two that would glue together.
fn join(parts: &[String]) -> String {
    let mut joined = String::new();
    for part in parts {
        let glued = |end: Option<char>| end.is_some_and(|c| !crate::tools::is_py_space(c));
        if glued(joined.chars().next_back()) && glued(part.chars().next()) {
            joined.push('\n');
        }
        joined.push_str(part);
    }
    joined
}
