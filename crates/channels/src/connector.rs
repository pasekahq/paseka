//! `paseka-tg connector NAME`: the live check of one connector of the registry (ADR-0159
//! section 6), its secret read from the stash and sent only in the check's header, or an OAuth
//! connector's refresh (`crate::oauth`); no outcome text carries a secret.

use std::io::Read as _;
use std::time::Duration;

use paseka_stash::connectors::{AccountTokens, Check, Connector, Header, TokenOwner};
use paseka_stash::{Store, StoreError};
use serde_json::Value;

/// Bound of the connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bound of the whole call.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// Most bytes of an account list read.
const MAX_ANSWER_BYTES: u64 = 256 * 1024;
/// Under the `connector-loopback-http` test switch, an `http://` base URL on a loopback address
/// that replaces `https://<host>` of every check.
#[cfg(feature = "connector-loopback-http")]
pub const TEST_BASE_URL_ENV: &str = "PASEKA_CONNECTOR_TEST_URL";

/// What one check found, as one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The stash lacks the secret the check sends.
    NotConnected(String),
    /// The call answered 2xx.
    Passed(String),
    /// The service did not answer usably: HTTP 429, a 5xx or a transport error.
    Unavailable(String),
    /// The stash could not be read, or the call answered another status, such as 401 or 403 for
    /// a refused key.
    Failed(String),
    /// The service refused an OAuth connector's stored grant: the owner consents again.
    Ungranted(String),
}

/// Runs the check of `connector` with its credential from `store`.
pub fn check(connector: &Connector, store: &Store) -> Outcome {
    match &connector.check {
        Check::Header(header) => header_check(connector, header, store),
        Check::OAuth(oauth) => crate::oauth::token(connector, oauth, store, None),
    }
}

/// The header check `header` of `connector`: its first secret sent in the header; for a service
/// whose tokens an account may own, the account's verification too, picked by the token's prefix
/// (`AccountTokens`).
fn header_check(connector: &Connector, header: &Header, store: &Store) -> Outcome {
    let secret = connector.secret();
    let value = match store.get(secret) {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Outcome::NotConnected(format!("not connected: no {secret} in the stash"));
        }
        Err(e) => return unreadable(&e),
    };
    let call = format!("{} at {}", header.what, connector.host());
    let Some(tokens) = &header.account else {
        return user_check(connector, header, &value, &call);
    };
    match tokens.owner(&value) {
        TokenOwner::User => user_check(connector, header, &value, &call),
        TokenOwner::Account => account_check(connector, header, tokens, &value, &call),
        // A token made before the prefixes: a refusal at the user path may be an account's token.
        TokenOwner::Either => match user_check(connector, header, &value, &call) {
            Outcome::Failed(_) => account_check(connector, header, tokens, &value, &call),
            other => other,
        },
    }
}

/// The call of `header` at its own path with the secret `value`, said as `call`.
fn user_check(connector: &Connector, header: &Header, value: &str, call: &str) -> Outcome {
    let request = build_request(
        connector,
        header,
        header.method,
        header.path,
        value,
        header.body,
    );
    let Some(request) = request else {
        return Outcome::Failed(format!("{call}: the request could not be built"));
    };
    match agent().run(request) {
        Ok(response) => answered(response.status(), call),
        Err(e) => unreachable(call, e),
    }
}

/// The verification of the token `value` an account owns: the account list of `tokens`, then the
/// verification of each listed account until one answers 2xx.
fn account_check(
    connector: &Connector,
    header: &Header,
    tokens: &AccountTokens,
    value: &str,
    call: &str,
) -> Outcome {
    let Some(request) = build_request(connector, header, "GET", tokens.accounts, value, "") else {
        return Outcome::Failed(format!("{call}: the request could not be built"));
    };
    let ids = match agent().run(request) {
        Ok(mut response) if response.status().is_success() => {
            account_ids(&read_answer(&mut response))
        }
        Ok(response) => {
            let status = response.status();
            return refused(
                status,
                format!("{call}: the account list answered HTTP {}", status.as_u16()),
            );
        }
        Err(e) => return unreachable(call, e),
    };
    let mut last = Outcome::Failed(format!("{call}: the token reaches no account"));
    for id in ids {
        let path = tokens.path_of(&id);
        let Some(request) = build_request(connector, header, "GET", &path, value, "") else {
            return Outcome::Failed(format!("{call}: the request could not be built"));
        };
        last = match agent().run(request) {
            Ok(response) => answered(response.status(), call),
            Err(e) => return unreachable(call, e),
        };
        if matches!(last, Outcome::Passed(_)) {
            break;
        }
    }
    last
}

/// The outcome of `call` that answered `status`: passed on 2xx, else refused.
fn answered(status: ureq::http::StatusCode, call: &str) -> Outcome {
    let line = format!("{call} answered HTTP {}", status.as_u16());
    if status.is_success() {
        Outcome::Passed(format!("connected: {line}"))
    } else {
        refused(status, line)
    }
}

/// The request `method` of `path` on the connector's host with the secret `value` in the header
/// of `header` and `body`; `None` when it cannot be built.
fn build_request<'a>(
    connector: &Connector,
    header: &Header,
    method: &str,
    path: &str,
    value: &str,
    body: &'a str,
) -> Option<ureq::http::Request<&'a [u8]>> {
    let mut request = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{}{path}", base_url(connector.host())))
        .header("Accept", header.accept)
        .header(header.header, format!("{}{value}", header.prefix));
    if !body.is_empty() {
        request = request.header("Content-Type", "application/json");
    }
    request.body(body.as_bytes()).ok()
}

/// The JSON answer of `response` within [`MAX_ANSWER_BYTES`], `Value::Null` for any other.
fn read_answer(response: &mut ureq::http::Response<ureq::Body>) -> Value {
    let mut bytes = Vec::new();
    let read = response
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER_BYTES)
        .reader()
        .read_to_end(&mut bytes);
    match read {
        Ok(_) => serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    }
}

/// The ids of the account list `answer`, `result[].id`, each a word of ASCII letters and digits
/// as Cloudflare's ids are; other entries are skipped.
fn account_ids(answer: &Value) -> Vec<String> {
    answer["result"]
        .as_array()
        .map(|accounts| {
            accounts
                .iter()
                .filter_map(|account| account["id"].as_str())
                .filter(|id| {
                    !id.is_empty()
                        && id.len() <= 64
                        && id.bytes().all(|b| b.is_ascii_alphanumeric())
                })
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The outcome of a call that answered the non-2xx `status`, said by `line`: unavailable for 429
/// or a 5xx, else failed.
pub(crate) fn refused(status: ureq::http::StatusCode, line: String) -> Outcome {
    if status.is_server_error() || status == ureq::http::StatusCode::TOO_MANY_REQUESTS {
        Outcome::Unavailable(line)
    } else {
        Outcome::Failed(line)
    }
}

/// The outcome of a stash that could not be read with `error`.
pub(crate) fn unreadable(error: &StoreError) -> Outcome {
    Outcome::Failed(format!("stash: {error}"))
}

/// The outcome of `call` that failed before an answer with `error`.
pub(crate) fn unreachable(call: &str, error: ureq::Error) -> Outcome {
    Outcome::Unavailable(format!(
        "{call} failed: {}",
        crate::bot_api::transport(error).1
    ))
}

/// The agent of a connector's calls: HTTPS only, no redirect, every status an answer, bounded.
pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(!cfg!(feature = "connector-loopback-http"))
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(CALL_TIMEOUT))
        .user_agent(format!("paseka-tg/{}", paseka_contracts::BUILD_VERSION))
        .build()
        .new_agent()
}

/// `https://<host>`; under the test switch the loopback URL of `TEST_BASE_URL_ENV` when it is
/// set.
pub(crate) fn base_url(host: &str) -> String {
    #[cfg(feature = "connector-loopback-http")]
    if let Some(url) = std::env::var(TEST_BASE_URL_ENV)
        .ok()
        .filter(|url| is_loopback_http(url))
    {
        return url;
    }
    format!("https://{host}")
}

/// Whether `url` is `http://<loopback address literal>:<port>` with no path.
#[cfg(feature = "connector-loopback-http")]
fn is_loopback_http(url: &str) -> bool {
    url.strip_prefix("http://")
        .and_then(|authority| authority.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|addr| addr.ip().is_loopback())
}
