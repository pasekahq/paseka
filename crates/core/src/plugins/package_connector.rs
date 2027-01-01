//! What `paseka doctor` and the host's `connectors` say of a connector that a package declares in
//! its manifest's `[connector]` (ADR-0177 section 5): which of its secrets the stash holds and,
//! when it declares a header check, what that call found.
//!
//! The call sends a secret of the owner to a host the package names, so it is made only for a
//! plugin that is on, and only when the installed package's rights, which `paseka plugin install`
//! prints, already give it that secret and that host. `paseka-tg connector-check` makes it.

use std::path::Path;

use paseka_contracts::generated::c12::Connector;
use paseka_contracts::plugin_client::ConnectorState;
use paseka_stash::connectors::HeaderCall;

use super::manifest::Package;
use crate::connectors::broker;
use crate::doctor::{self, Checked, Verdict};

/// Whether the package's plugin is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Switch {
    /// It is on.
    On,
    /// It is off.
    Off,
    /// The host did not say: why.
    Unknown(String),
}

/// What was found of a package's connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The stash name the owner sends next: the first one the stash lacks, else the one the check
    /// sends.
    pub secret: String,
    /// Its state.
    pub state: ConnectorState,
    /// What was seen, one line.
    pub observed: String,
    /// With `failing` only: what the owner does next.
    pub todo: Option<String>,
}

impl Found {
    fn seen(secret: &str, state: ConnectorState, observed: String) -> Self {
        Self {
            secret: secret.to_owned(),
            state,
            observed,
            todo: None,
        }
    }

    /// What `checked`, the outcome of `connector`'s check, means.
    #[must_use]
    pub fn of(connector: &Connector, checked: &Checked) -> Self {
        let secret = first(connector);
        let (state, todo) = match doctor::verdict(checked, "", || doctor::key_todo(secret)) {
            Verdict::NotConnected => (ConnectorState::NotConnected, None),
            Verdict::Connected => (ConnectorState::Connected, None),
            Verdict::Failing(todo) => (ConnectorState::Failing, Some(todo)),
        };
        Self {
            secret: secret.to_owned(),
            state,
            observed: checked.line().to_owned(),
            todo,
        }
    }
}

/// The secret the check sends; a loaded manifest lists at least one.
fn first(connector: &Connector) -> &str {
    connector.secrets.first().map_or("", String::as_str)
}

/// Looks at `connector`, the one `package` declares: at its secrets in the stash in `stash`, then,
/// with all of them there, by its check with `config`, unless a reason in the state `unchecked`
/// says why it is not made. It waits at most [`doctor::CONNECTOR_TIMEOUT`].
#[must_use]
pub fn look(
    package: &Package,
    connector: &Connector,
    switch: &Switch,
    stash: Option<&Path>,
    config: Option<&Path>,
) -> Found {
    let held = match stash.map(|dir| paseka_stash::Store::new(dir).list()) {
        None => Vec::new(),
        Some(Ok(held)) => held,
        Some(Err(e)) => return Found::of(connector, &Checked::Config(format!("stash: {e}"))),
    };
    let missing: Vec<&str> = (connector.secrets.iter())
        .filter(|name| !held.iter().any(|entry| entry.name == **name))
        .map(String::as_str)
        .collect();
    if let Some(next) = missing.first() {
        let line = format!("not connected: no {} in the stash", missing.join(", "));
        return Found::seen(next, ConnectorState::NotConnected, line);
    }
    match call(package, connector, switch) {
        Ok(call) => Found::of(connector, &doctor::check_call(&call, config)),
        Err(reason) => Found::seen(
            first(connector),
            ConnectorState::Unchecked,
            format!(
                "in the stash: {}; not checked: {reason}",
                connector.secrets.join(", ")
            ),
        ),
    }
}

/// The call of `connector`'s check, or why it is not made.
fn call(package: &Package, connector: &Connector, switch: &Switch) -> Result<HeaderCall, String> {
    let (Some(path), Some(header)) = (&connector.check_path, &connector.check_header) else {
        return Err("the package declares no check".to_owned());
    };
    match switch {
        Switch::On => {}
        Switch::Off => return Err("the plugin is off".to_owned()),
        Switch::Unknown(why) => {
            return Err(format!(
                "the plugin host did not say whether it is on ({why})"
            ));
        }
    }
    let secret = first(connector);
    let host = connector.hosts.first().map_or("", String::as_str);
    if !package.secrets().iter().any(|name| name == secret) {
        return Err(format!(
            "the package's rights.secrets does not list {secret}"
        ));
    }
    if !package
        .network()
        .iter()
        .any(|rule| broker::admits(rule, host))
    {
        return Err(format!("the package's rights.network does not list {host}"));
    }
    let text = |value: &Option<String>, default: &str| match value {
        Some(value) => value.clone(),
        None => default.to_owned(),
    };
    Ok(HeaderCall {
        secret: secret.to_owned(),
        host: host.strip_suffix(":443").unwrap_or(host).to_owned(),
        what: (connector.check_what.as_ref())
            .map_or_else(|| "the check".to_owned(), |what| one_line(&what.en)),
        method: text(&connector.check_method, "GET"),
        path: path.clone(),
        header: header.clone(),
        prefix: text(&connector.check_prefix, ""),
        body: text(&connector.check_body, ""),
        accept: text(&connector.check_accept, "*/*"),
    })
}

/// `text` on one line: it becomes a part of a line of the doctor.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
