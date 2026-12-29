//! Stash level 1 in the engine (ADR-0128), an owner-designed addition, not a port: the owner's
//! secrets, which `paseka-tg` stores from its one-time form, used by the tools without their
//! values reaching the model.
//!
//! - `secrets_list` gives the names, comments and update times, never a value.
//! - A `{{secret:NAME}}` in `terminal`'s `command` becomes `${PASEKA_SECRET_<i>}`, and the value
//!   reaches only that command's process, in its environment; in `write_file`'s `content` and
//!   `patch`'s `old_string`, `new_string` and `patch` it becomes the raw value. The model's
//!   arguments, the journal and the transcripts keep the reference.
//! - Every stored value of at least four bytes in a tool result, and each secret field of one
//!   that is a JSON object, is replaced by its reference before the model sees it.
//!
//! The engine only reads the store; `paseka-tg` is its one writer.

use std::borrow::Cow;
use std::path::PathBuf;

use paseka_contracts::generated::c4g;
use paseka_stash::{Store, placeholder, placeholders, substitute};
use serde_json::{Map, Value, json};

use super::{
    Context, Output, PATCH, SECRETS_LIST, TERMINAL, Tool, WRITE_FILE, json_array, json_ascii,
    json_object, json_str, object_schema,
};

/// The `terminal` input field through which the registry hands a call's values to its process:
/// an array of `[variable, name, value]`. Set only by the registry; the model's own is dropped.
pub(crate) const BOUND_FIELD: &str = "__paseka_secret_env";
/// The prefix of the environment variable of each referenced secret.
pub const ENV_PREFIX: &str = "PASEKA_SECRET_";
/// Values shorter than this many bytes are not redacted: they would mask ordinary text.
pub const MIN_REDACTED_BYTES: usize = 4;
/// Lines of a multi-line value at least this long are also redacted one by one, as `read_file`
/// and `search_files` show a key file line by line.
pub const MIN_REDACTED_LINE_BYTES: usize = 8;

const DESCRIPTION: &str = "List the owner's stored secrets (passwords, tokens, keys): their \
    names, comments and update times, never their values. The owner adds or replaces a secret by \
    sending /secret to the bot, which opens a one-time form; never ask the owner to paste a \
    password, token or key into the chat, ask them to send /secret instead. To use a secret, \
    write {{secret:NAME}} where its value belongs: in a terminal command (inside double quotes or \
    unquoted, never inside single quotes), in write_file content or in patch text. The value is \
    filled in only when the tool runs, and any value in a tool result comes back as \
    {{secret:NAME}}, so you never see it.";

/// A secret bound to one `terminal` call: its variable, its name and its value.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Bound {
    pub(crate) var: String,
    pub(crate) name: String,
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
            [
                Value::String(var),
                Value::String(name),
                Value::String(value),
            ] => Some(Bound {
                var: var.clone(),
                name: name.clone(),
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
            let mut env: Vec<Bound> = Vec::new();
            let command = text(input, "command").unwrap_or_default();
            let command = substitute(command, |name| {
                if !env.iter().any(|b| b.name == name) {
                    env.push(Bound {
                        var: format!("{ENV_PREFIX}{}", env.len()),
                        name: name.to_owned(),
                        value: value_of(name).cloned().unwrap_or_default(),
                    });
                }
                let at = env.iter().position(|b| b.name == name).unwrap_or_default();
                Ok::<_, Output>(format!("${{{}}}", env[at].var))
            })?;
            resolved.insert("command".to_owned(), Value::String(command));
            let env = env
                .into_iter()
                .map(|b| json!([b.var, b.name, b.value]))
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

    /// `output` with every stored value replaced by its reference. A store that cannot be read
    /// leaves the output as it is: the tools that took a value from it failed already.
    pub(crate) fn redact(&self, output: Output) -> Output {
        let Some(store) = &self.store else {
            return output;
        };
        let Ok(values) = store.values() else {
            return output;
        };
        if let Cow::Owned(content) = mask(&output.content, &values) {
            return Output {
                content,
                is_error: output.is_error,
            };
        }
        output
    }
}

/// `text` with every value of `values` (`(name, value)`, at least [`MIN_REDACTED_BYTES`] long)
/// replaced by `{{secret:NAME}}`: as it is, and as a JSON string body writes it, with and
/// without its non-ASCII escaped; each line of a multi-line value of at least
/// [`MIN_REDACTED_LINE_BYTES`] too, and the same of each [`secret_fields`] of a value that is a
/// JSON object. Longer forms go first, so a value holding another is masked whole.
pub(crate) fn mask<'a>(text: &'a str, values: &[(String, String)]) -> Cow<'a, str> {
    let mut forms: Vec<(String, &str)> = Vec::new();
    for (name, value) in values {
        if value.len() < MIN_REDACTED_BYTES {
            continue;
        }
        let fields = secret_fields(value);
        for whole in std::iter::once(value).chain(&fields) {
            let lines = whole
                .lines()
                .filter(|line| whole.contains('\n') && line.len() >= MIN_REDACTED_LINE_BYTES);
            for part in std::iter::once(whole.as_str()).chain(lines) {
                let quoted = |s: String| s[1..s.len() - 1].to_owned();
                for form in [
                    part.to_owned(),
                    quoted(json_str(part)),
                    quoted(json_ascii(part)),
                ] {
                    if !forms.iter().any(|(f, _)| *f == form) {
                        forms.push((form, name.as_str()));
                    }
                }
            }
        }
    }
    crate::sort::sort_by(&mut forms, |(a, _), (b, _)| b.len().cmp(&a.len()));
    let mut out = Cow::Borrowed(text);
    for (form, name) in &forms {
        if out.contains(form.as_str()) {
            out = Cow::Owned(out.replace(form.as_str(), &placeholder(name)));
        }
    }
    out
}

/// The secrets inside a stored value that is a JSON object, such as the R2 target, an OAuth grant
/// or an OAuth client: its strings of at least [`MIN_REDACTED_LINE_BYTES`], at any depth, whose
/// key names a secret. None for any other value.
fn secret_fields(value: &str) -> Vec<String> {
    let mut found = Vec::new();
    if value.trim_start().starts_with('{')
        && let Ok(json) = serde_json::from_slice::<Value>(value.as_bytes())
    {
        collect_secrets(&json, false, &mut found);
    }
    found
}

/// Adds the strings of `json` under a key [`names_secret`] holds for to `found`; `secret` says
/// whether `json` itself stands under one.
fn collect_secrets(json: &Value, secret: bool, found: &mut Vec<String>) {
    match json {
        Value::String(text) if secret && text.len() >= MIN_REDACTED_LINE_BYTES => {
            found.push(text.clone());
        }
        Value::Array(items) => {
            for item in items {
                collect_secrets(item, secret, found);
            }
        }
        Value::Object(fields) => {
            for (key, field) in fields {
                collect_secrets(field, names_secret(key), found);
            }
        }
        _ => {}
    }
}

/// Whether the field `key` holds a secret by its name. The address or the id of one, such as the
/// `token_uri` of an OAuth client, is public and stays readable.
fn names_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["secret", "token", "password", "private_key"]
        .iter()
        .any(|word| key.contains(word))
        && !["uri", "url", "_id"].iter().any(|end| key.ends_with(end))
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
                            "Values are never shown. `updated` is unix seconds. The owner adds \
                             one with /secret.",
                        ),
                    ),
                ]))
            }
            Err(e) => Output::error(format!("The secret store cannot be read: {e}")),
        }
    }
}
