//! An OAuth connector's calls at its token endpoint (ADR-0159 section 6): the live check's refresh
//! of the stored grant and the exchange of a consent's code into that grant, both form POSTs with
//! the client from the stash. The client secret, the refresh token and the code travel only in a
//! request body; no outcome or log line holds one.

use std::io::Read as _;
use std::time::SystemTime;

use paseka_stash::connectors::{Connector, OAuth};
use paseka_stash::oauth::{self, Client, Grant};
use paseka_stash::{Secret, Store};
use serde_json::Value;

use crate::connector::{Outcome, agent, base_url, refused, unreachable};

/// Most bytes of one token answer read.
const MAX_ANSWER_BYTES: u64 = 64 * 1024;
/// The comment the grant is saved with.
const GRANT_COMMENT: &str = "OAuth refresh token and granted scopes, written by paseka";
/// The token endpoint's error for a refresh token or code it no longer honours.
const INVALID_GRANT: &str = "invalid_grant";

/// The live check of `connector`: a refresh of its stored grant with its client. A 2xx passes and
/// the answer's `scope` becomes the stored grant's scopes.
pub(crate) fn refresh(connector: &Connector, oauth: &OAuth, store: &Store) -> Outcome {
    let client = match client(connector, store) {
        Ok(client) => client,
        Err(outcome) => return outcome,
    };
    let grant = match store.get(oauth.grant) {
        Ok(Some(value)) => match Grant::parse(&value) {
            Ok(grant) => grant,
            Err(e) => return Outcome::Ungranted(format!("{} {e}", oauth.grant)),
        },
        Ok(None) => {
            return Outcome::NotConnected(format!(
                "not connected: no {} in the stash, tick a service on Settings -> Connectors \
                 and allow it on {}'s screen",
                oauth.grant, connector.title_en
            ));
        }
        Err(e) => return Outcome::Failed(format!("stash: {e}")),
    };
    let call = format!("{} at {}", oauth.what, connector.host());
    let body = oauth::form(&[
        ("grant_type", "refresh_token"),
        ("client_id", &client.id),
        ("client_secret", &client.secret),
        ("refresh_token", &grant.refresh_token),
    ]);
    let (status, answer) = match post(connector, oauth, body) {
        Ok(answered) => answered,
        Err(e) => return unreachable(&call, e),
    };
    let line = format!("{call} answered HTTP {}", status.as_u16());
    if !status.is_success() {
        return refusal(status, &line, &answer);
    }
    let Some(scope) = answer["scope"].as_str() else {
        return Outcome::Failed(format!("{line} without the granted scopes"));
    };
    let renewed = Grant {
        refresh_token: answer["refresh_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map_or(grant.refresh_token.clone(), str::to_owned),
        scopes: oauth::scopes(scope),
    };
    if renewed != grant
        && let Err(outcome) = save(oauth, store, &renewed)
    {
        return outcome;
    }
    Outcome::Passed(format!(
        "connected: {line}, granted: {}",
        granted(oauth, &renewed)
    ))
}

/// The exchange of the consent code `code`, sent back to `redirect_uri`, into the grant of
/// `connector`, stored on a 2xx answer with a refresh token and the granted scopes.
pub fn exchange(
    connector: &Connector,
    oauth: &OAuth,
    store: &Store,
    code: &str,
    redirect_uri: &str,
) -> Outcome {
    let client = match client(connector, store) {
        Ok(client) => client,
        Err(outcome) => return outcome,
    };
    let call = format!("the code exchange at {}", connector.host());
    let body = oauth::form(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", &client.id),
        ("client_secret", &client.secret),
        ("redirect_uri", redirect_uri),
    ]);
    let (status, answer) = match post(connector, oauth, body) {
        Ok(answered) => answered,
        Err(e) => return unreachable(&call, e),
    };
    let line = format!("{call} answered HTTP {}", status.as_u16());
    if !status.is_success() {
        return refused(status, format!("{line}{}", error_code(&answer)));
    }
    let (Some(refresh_token), Some(scope)) = (
        answer["refresh_token"].as_str().filter(|t| !t.is_empty()),
        answer["scope"].as_str(),
    ) else {
        return Outcome::Failed(format!(
            "{line} without a refresh token and the granted scopes"
        ));
    };
    let grant = Grant {
        refresh_token: refresh_token.to_owned(),
        scopes: oauth::scopes(scope),
    };
    match save(oauth, store, &grant) {
        Ok(()) => Outcome::Passed(format!("granted: {}", granted(oauth, &grant))),
        Err(outcome) => outcome,
    }
}

/// The client of `connector` from `store`, else the outcome without one or with an unusable one.
fn client(connector: &Connector, store: &Store) -> Result<Client, Outcome> {
    let name = connector.secret();
    match store.get(name) {
        Ok(Some(value)) => {
            Client::parse(&value).map_err(|e| Outcome::Failed(format!("{name} {e}")))
        }
        Ok(None) => Err(Outcome::NotConnected(format!(
            "not connected: no {name} in the stash, send the bot /secret {name} with {}",
            connector.credential
        ))),
        Err(e) => Err(Outcome::Failed(format!("stash: {e}"))),
    }
}

/// The outcome of a refresh that answered the non-2xx `status`: ungranted for a 400 or 401
/// `invalid_grant`, else as any refused call.
fn refusal(status: ureq::http::StatusCode, line: &str, answer: &Value) -> Outcome {
    let line = format!("{line}{}", error_code(answer));
    if matches!(status.as_u16(), 400 | 401) && answer["error"] == INVALID_GRANT {
        Outcome::Ungranted(line)
    } else {
        refused(status, line)
    }
}

/// ` <error>` of a token answer when its `error` is a short word of `a-z` and `_`, as OAuth's
/// error codes are; else nothing, so no other text of the answer reaches a line.
fn error_code(answer: &Value) -> String {
    answer["error"]
        .as_str()
        .filter(|e| {
            !e.is_empty() && e.len() <= 64 && e.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
        .map_or_else(String::new, |e| format!(" {e}"))
}

/// The names of the services `grant` holds, or `no service`.
fn granted(oauth: &OAuth, grant: &Grant) -> String {
    let names: Vec<&str> = oauth
        .services
        .iter()
        .filter(|service| grant.holds(service))
        .map(|service| service.name)
        .collect();
    if names.is_empty() {
        "no service".to_owned()
    } else {
        names.join(", ")
    }
}

/// Saves `grant` under the connector's grant name.
fn save(oauth: &OAuth, store: &Store, grant: &Grant) -> Result<(), Outcome> {
    let updated = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let secret = Secret {
        name: oauth.grant.to_owned(),
        comment: GRANT_COMMENT.to_owned(),
        value: grant.to_json(),
    };
    store
        .put(&secret, updated)
        .map(|_| ())
        .map_err(|e| Outcome::Failed(format!("stash: {} not stored: {e}", oauth.grant)))
}

/// One form POST of `body` to the token endpoint; its status and JSON answer, `Value::Null` for
/// one that is not JSON.
fn post(
    connector: &Connector,
    oauth: &OAuth,
    body: String,
) -> Result<(ureq::http::StatusCode, Value), ureq::Error> {
    let request = ureq::http::Request::builder()
        .method("POST")
        .uri(format!(
            "{}{}",
            base_url(connector.host()),
            oauth.token_path
        ))
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body.into_bytes())
        .map_err(ureq::Error::from)?;
    let mut response = agent().run(request)?;
    let status = response.status();
    let mut bytes = Vec::new();
    response
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER_BYTES)
        .reader()
        .read_to_end(&mut bytes)
        .map_err(ureq::Error::from)?;
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}
