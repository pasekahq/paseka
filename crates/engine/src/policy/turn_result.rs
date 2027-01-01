//! `turn-result`: the turn that brings the owner the answer of a detached owner turn starts no work
//! of its own (ADR-0140 section 5). The work is done and its whole answer is in the turn's input,
//! so every tool call but a reaction is refused and the model answers at once. An answer the hive
//! cut may be read in full from the card.

use std::path::Path;

use paseka_contracts::generated::c4g::{Message, ToolCall};
use serde_json::{Map, Value};

use super::{Origin, Policy, Verdict};
use crate::agent::text;
use crate::compress::text::{event_data, is_hive_event};
use crate::hive;
use crate::mcp::prefixed_tool_name;
use crate::tools::REACT_TO_MESSAGE;

/// The text of the refusal the model sees.
const REFUSAL: &str = "the work is over and its answer is in this event. Tell the owner now from \
    `text`, and say plainly what is missing; nothing else runs in this turn";
/// The hive's tools that read a card.
const READS: [&str; 2] = ["hive_show", "hive_file"];

/// What the turn may call besides [`REACT_TO_MESSAGE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Telling {
    /// The input is not the answer of a detached owner turn: every tool.
    No,
    /// It is, whole: nothing.
    Whole,
    /// It is, cut by the hive: [`READS`].
    Cut,
}

/// Denies the tool calls of a turn whose input is the `task_result` of a card of class `turn`.
#[derive(Debug, Clone)]
pub struct TurnResult(Telling);

impl Default for TurnResult {
    fn default() -> Self {
        Self(Telling::No)
    }
}

impl Policy for TurnResult {
    fn name(&self) -> &'static str {
        "turn-result"
    }

    fn on_turn_start(&mut self, origin: Origin, input: &Message) {
        self.0 = if origin == Origin::TopLevelOwner {
            Telling::No
        } else {
            telling(&text(input))
        };
    }

    fn pre_tool(&mut self, call: &ToolCall, _cwd: &Path) -> Verdict {
        let reads = || {
            READS
                .iter()
                .any(|tool| call.name == prefixed_tool_name(hive::SERVER, tool))
        };
        match self.0 {
            Telling::No => Verdict::Allow,
            _ if call.name == REACT_TO_MESSAGE => Verdict::Allow,
            Telling::Cut if reads() => Verdict::Allow,
            Telling::Whole | Telling::Cut => Verdict::Deny(REFUSAL.to_owned()),
        }
    }
}

/// What the turn on `input` tells.
fn telling(input: &str) -> Telling {
    let card = is_hive_event(input)
        .then(|| event_data(input))
        .flatten()
        .filter(|event| event.get("kind").is_some_and(|kind| kind == "task_result"))
        .and_then(|event| {
            let source = event.get("source_text")?.as_str()?;
            serde_json::from_slice::<Map<String, Value>>(source.as_bytes()).ok()
        })
        .filter(|card| card.get("card_class").is_some_and(|class| class == "turn"));
    let Some(card) = card else {
        return Telling::No;
    };
    let truncated = card.get("text_truncated") == Some(&Value::Bool(true));
    let cut = card
        .get("cut")
        .and_then(Value::as_array)
        .is_some_and(|cut| cut.iter().any(|field| field == "text"));
    if truncated || cut {
        Telling::Cut
    } else {
        Telling::Whole
    }
}

#[cfg(test)]
mod tests {
    use paseka_contracts::generated::c4g::Role;
    use serde_json::json;

    use super::super::Chain;
    use super::*;
    use crate::agent::text_message;

    const SHOW: &str = "mcp__hive__hive_show";

    fn event(kind: &str, card: &Value) -> String {
        let data = json!({"event_id": "hive:h_00000001:done", "kind": kind,
            "source_text": card.to_string()});
        format!("[INTERNAL BACKGROUND EVENT]\nTell the owner.\n{data}")
    }

    /// The names of `tools` that run in a turn of `origin` on `input`.
    fn run<'a>(origin: Origin, input: &str, tools: &[&'a str]) -> Vec<&'a str> {
        let mut chain = Chain::new(vec![Box::new(TurnResult::default())]);
        chain.on_turn_start(origin, &text_message(Role::User, input));
        let call = |name: &str| ToolCall {
            id: "call-1".to_owned(),
            name: name.to_owned(),
            input: Map::new(),
        };
        let mut allowed = tools.to_vec();
        allowed.retain(|name| chain.pre_tool(&call(name), Path::new("/")) == Verdict::Allow);
        allowed
    }

    const TOOLS: [&str; 4] = ["terminal", SHOW, "mcp__hive__hive_create", REACT_TO_MESSAGE];

    #[test]
    fn the_answer_of_a_detached_turn_leaves_only_the_reaction() {
        let input = event(
            "task_result",
            &json!({"card_class": "turn", "text": "Done.", "text_truncated": false, "cut": ["goal"]}),
        );
        assert_eq!(run(Origin::Other, &input, &TOOLS), [REACT_TO_MESSAGE]);
    }

    #[test]
    fn a_cut_answer_may_be_read_from_its_card() {
        for card in [
            json!({"card_class": "turn", "text_truncated": true}),
            json!({"card_class": "turn", "cut": ["goal", "text"]}),
        ] {
            let input = event("task_result", &card);
            assert_eq!(run(Origin::Other, &input, &TOOLS), [SHOW, REACT_TO_MESSAGE]);
        }
    }

    #[test]
    fn every_other_turn_keeps_its_tools() {
        let turn = json!({"card_class": "turn", "text": "Done."});
        for (origin, input) in [
            (
                Origin::Other,
                event("task_result", &json!({"card_class": "owner_task"})),
            ),
            (Origin::Other, event("task_blocked", &turn)),
            (
                Origin::Other,
                event("reminder_due", &json!({"text": "Call the bank."})),
            ),
            (
                Origin::Other,
                event("watchdog_alert", &json!({"text": "The disk is full."})),
            ),
            (
                Origin::Other,
                event("background_result", &json!("Two files were skipped.")),
            ),
            (Origin::Other, "Is it done?".to_owned()),
            (Origin::TopLevelOwner, event("task_result", &turn)),
        ] {
            assert_eq!(run(origin, &input, &TOOLS), TOOLS, "{origin:?}: {input}");
        }
    }
}
