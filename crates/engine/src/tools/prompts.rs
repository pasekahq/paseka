//! `core_prompt_propose`: the agent's proposal of a new text for one prompt of the core, pending
//! until the owner confirms it on the dashboard (ADR-0138). An owner-designed addition, not a
//! port; the engine has no tool that confirms, edits or restores a core prompt.

use std::path::PathBuf;

use paseka_contracts::generated::c4g;
use serde_json::{Map, Value, json};

use super::{Args, CORE_PROMPT_PROPOSE, Context, Output, json_object, json_str, object_schema};
use crate::journal::unix_now;
use crate::prompt::store::{Seed, Store};

const DESCRIPTION: &str = "Propose a new text for one prompt of your core, by id: the \
    safeguards, the meta-skills and the guidance texts of your system prompt. A proposal is not \
    in force: the owner confirms or rejects it on the dashboard (page Advanced, also listed \
    under Waiting for you), and only a confirmed text reaches the sessions started after it. \
    Use it only when the owner asks you to change how you work or agrees to a change you \
    suggested. You cannot confirm, edit or restore a prompt yourself. After proposing, tell the \
    owner in the chat what you proposed and why, and that it waits for their confirmation on \
    the dashboard.";

const NOTE: &str = "not in force until the owner confirms it on the dashboard (Advanced); tell \
    the owner in the chat what you proposed and why";

/// The tool over the prompts store `store` with the core's `seeds`.
pub struct CorePromptPropose {
    store: PathBuf,
    seeds: Vec<Seed>,
}

impl CorePromptPropose {
    /// The tool over the prompts store file `store`, whose prompts are `seeds`.
    pub fn new(store: PathBuf, seeds: Vec<Seed>) -> Self {
        Self { store, seeds }
    }

    fn call(&self, args: &Args<'_>) -> Result<Output, String> {
        let id = args.str("id")?;
        let text = args.str("text")?;
        let reason = args.str("reason")?;
        let version = Store::open(&self.store)
            .and_then(|mut store| store.propose(&self.seeds, id, text, reason, unix_now()))
            .map_err(|e| format!("nothing was proposed: {e}"))?;
        Ok(Output::ok(json_object([
            ("success", "true".to_owned()),
            ("id", json_str(id)),
            ("version", version.to_string()),
            ("status", json_str("pending")),
            ("note", json_str(NOTE)),
        ])))
    }
}

impl super::Tool for CorePromptPropose {
    fn definition(&self) -> c4g::Tool {
        let ids: Vec<&str> = self.seeds.iter().map(|seed| seed.id).collect();
        c4g::Tool {
            name: CORE_PROMPT_PROPOSE.into(),
            description: DESCRIPTION.into(),
            input_schema: object_schema(
                json!({
                    "id": {
                        "type": "string",
                        "enum": ids,
                        "description": "The id of the prompt."
                    },
                    "text": {
                        "type": "string",
                        "description": "The whole new text of the prompt."
                    },
                    "reason": {
                        "type": "string",
                        "description": "Why, in one or two sentences, for the owner."
                    }
                }),
                &["id", "text", "reason"],
            ),
            native: None,
        }
    }

    fn run(&self, input: &Map<String, Value>, _ctx: Context<'_>) -> Output {
        self.call(&Args(input)).unwrap_or_else(Output::error)
    }
}
