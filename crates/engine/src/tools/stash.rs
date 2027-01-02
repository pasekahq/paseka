//! Stash level 1 in the engine (ADR-0128), an owner-designed addition, not a port: the owner's
//! secrets, which `paseka-tg` stores from its one-time form, used by the tools by their names.
//!
//! - `secrets_list` gives the names, comments and update times, never a value.
//! - A `{{secret:NAME}}` in `terminal`'s `command` becomes `${PASEKA_SECRET_<i>}`, and the value
//!   reaches only that command's process, in its environment; in `write_file`'s `content` and
//!   `patch`'s `old_string`, `new_string` and `patch` it becomes the raw value. The model's
//!   arguments, the journal and the transcripts keep the reference.
//! - A tool result is given as it is: a value a tool prints reaches the model and the owner
//!   (ADR-0205).
//!
//! The engine only reads the store.

use std::borrow::Cow;
use std::path::PathBuf;

use paseka_contracts::generated::c4g;
use paseka_stash::{Store, placeholder, placeholders, substitute};
use serde_json::{Map, Value, json};

use super::{
    Context, Output, PATCH, SECRETS_LIST, TERMINAL, Tool, WRITE_FILE, json_array, json_object,
    json_str, object_schema,
};

/// The `terminal` input field through which the registry hands a call's values to its process:
/// an array of `[variable, value]`. Set only by the registry; the model's own is dropped.
pub(crate) const BOUND_FIELD: &str = "__paseka_secret_env";
/// The prefix of the environment variable of each referenced secret.
pub const ENV_PREFIX: &str = "PASEKA_SECRET_";

const DESCRIPTION: &str = "List the owner's stored secrets (passwords, tokens, keys): their \
    names, comments and update times, never their values. The owner adds or replaces a secret by \
    sending /secret to the bot, which opens a one-time form; never ask the owner to paste a \
    password, token or key into the chat, ask them to send /secret instead. To use a secret, \
    write {{secret:NAME}} where its value belongs: in a terminal command (inside double quotes or \
    unquoted, never inside single quotes), in write_file content or in patch text. The value is \
    filled in only when the tool runs. A tool result is not filtered: a command that prints the \
    value shows it to you.";

/// A secret bound to one `terminal` call: its variable and its value.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Bound {
    pub(crate) var: String,
    pub(crate) value: String,
}

/// The bound secrets of a `terminal` input, as the registry put them there.
pub(crate) fn bound(input: &Map<String, Value>) -> Vec<Bound> {
    let Some(Value::Array(items)) = input.get(BOUND_FIELD) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item.as_array()?.as_slice() {
            [Value::String(var), Value::String(value)] => Some(Bound {
                var: var.clone(),
                value: value.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// The owner's stash as the tools read it; without a directory there is none.
#[derive(Debug, Clone, Default)]
pub struct Stash {
    store: Option<Store>,
}

impl Stash {
    /// The stash under `dir`, none without one.
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            store: dir.map(Store::new),
        }
    }

    /// Every name and value; none without a store.
    fn values(&self) -> Result<Vec<(String, String)>, String> {
        match &self.store {
            Some(store) => store.values().map_err(|e| e.to_string()),
            None => Ok(Vec::new()),
        }
    }

    /// The input `tool` runs with: the references of its fields resolved, or the refusal of a
    /// call naming an unknown secret, which then runs nothing. A [`BOUND_FIELD`] the model wrote
    /// is dropped.
    #[cold]
    pub(crate) fn resolve<'a>(
        &self,
        tool: &str,
        input: &'a Map<String, Value>,
    ) -> Result<Cow<'a, Map<String, Value>>, Output> {
        let fields: &[&str] = match tool {
            TERMINAL => &["command"],
            WRITE_FILE => &["content"],
            PATCH => &["old_string", "new_string", "patch"],
            _ => &[],
        };
        let text = |input: &'a Map<String, Value>, field: &str| -> Option<&'a str> {
            input.get(field).and_then(Value::as_str)
        };
        let referenced = fields
            .iter()
            .any(|&f| text(input, f).is_some_and(|t| !placeholders(t).is_empty()));
        if !referenced && !input.contains_key(BOUND_FIELD) {
            return Ok(Cow::Borrowed(input));
        }
        let mut resolved = input.clone();
        resolved.remove(BOUND_FIELD);
        if !referenced {
            return Ok(Cow::Owned(resolved));
        }
        let values = self.values().map_err(|e| {
            Output::error(format!(
                "The secret store cannot be read ({e}); nothing was run."
            ))
        })?;
        let value_of = |name: &str| values.iter().find(|(n, _)| n == name).map(|(_, v)| v);
        for &field in fields {
            for p in text(input, field).map(placeholders).unwrap_or_default() {
                if value_of(p.name).is_none() {
                    return Err(unknown(p.name, &values));
                }
            }
        }
        if tool == TERMINAL {
            let mut names: Vec<String> = Vec::new();
            let command = text(input, "command").unwrap_or_default();
            let command = substitute(command, |name| {
                let at = names.iter().position(|n| n == name).unwrap_or_else(|| {
                    names.push(name.to_owned());
                    names.len() - 1
                });
                Ok::<_, Output>(format!("${{{ENV_PREFIX}{at}}}"))
            })?;
            resolved.insert("command".to_owned(), Value::String(command));
            let env = names
                .iter()
                .enumerate()
                .map(|(at, name)| json!([format!("{ENV_PREFIX}{at}"), value_of(name)]))
                .collect();
            resolved.insert(BOUND_FIELD.to_owned(), Value::Array(env));
        } else {
            for &field in fields {
                let Some(original) = text(input, field) else {
                    continue;
                };
                let filled = substitute(original, |name| {
                    Ok::<_, Output>(value_of(name).cloned().unwrap_or_default())
                })?;
                resolved.insert(field.to_owned(), Value::String(filled));
            }
        }
        Ok(Cow::Owned(resolved))
    }
}

/// The refusal of a call naming the unknown secret `name`.
fn unknown(name: &str, values: &[(String, String)]) -> Output {
    let known = if values.is_empty() {
        "none".to_owned()
    } else {
        values
            .iter()
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    Output::error(format!(
        "Unknown secret {name:?}: nothing was run. Known secrets: {known}. The owner adds a \
         secret by sending /secret to the bot."
    ))
}

/// The `secrets_list` tool.
pub struct StashList {
    stash: Stash,
}

impl StashList {
    /// The tool over `secrets`.
    pub fn new(stash: Stash) -> Self {
        Self { stash }
    }
}

impl Tool for StashList {
    fn definition(&self) -> c4g::Tool {
        c4g::Tool {
            name: SECRETS_LIST.into(),
            description: DESCRIPTION.into(),
            input_schema: object_schema(json!({}), &[]),
            native: None,
        }
    }

    fn run(&self, _input: &Map<String, Value>, _ctx: Context<'_>) -> Output {
        let Some(store) = &self.stash.store else {
            return Output::error(
                "No secret store is configured (stash.dir); the owner's secrets are unavailable.",
            );
        };
        match store.list() {
            Ok(entries) => {
                let listed = entries.iter().map(|e| {
                    json_object([
                        ("name", json_str(&e.name)),
                        ("comment", json_str(&e.comment)),
                        ("updated", e.updated.to_string()),
                        ("use", json_str(&placeholder(&e.name))),
                    ])
                });
                Output::ok(json_object([
                    ("secrets", json_array(listed)),
                    (
                        "note",
                        json_str(
                            "This list holds no values. `updated` is unix seconds. The owner adds \
                             one with /secret.",
                        ),
                    ),
                ]))
            }
            Err(e) => Output::error(format!("The secret store cannot be read: {e}")),
        }
    }
}
