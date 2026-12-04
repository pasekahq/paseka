//! `paseka-tg connector NAME`: the live check of one connector of the registry (ADR-0159
//! section 6), its secret read from the stash and sent only in the check's header; no outcome
//! text carries it.

use std::time::Duration;

use paseka_stash::Store;
use paseka_stash::connectors::Connector;

/// Bound of the connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bound of the whole call.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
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
}

/// Runs the check of `connector` with its secret from `store`.
pub fn check(connector: &Connector, store: &Store) -> Outcome {
    let secret = connector.secret();
    let value = match store.get(secret) {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Outcome::NotConnected(format!("not connected: no {secret} in the stash"));
        }
        Err(e) => return Outcome::Failed(format!("stash: {e}")),
    };
    let call = format!("{} at {}", connector.check.what, connector.host());
    let mut request = ureq::http::Request::builder()
        .method(connector.check.method)
        .uri(format!(
            "{}{}",
            base_url(connector.host()),
            connector.check.path
        ))
        .header("Accept", connector.check.accept)
        .header(
            connector.check.header,
            format!("{}{value}", connector.check.prefix),
        );
    if !connector.check.body.is_empty() {
        request = request.header("Content-Type", "application/json");
    }
    let request = request.body(connector.check.body.as_bytes());
    let Ok(request) = request else {
        return Outcome::Failed(format!("{call}: the request could not be built"));
    };
    match agent().run(request) {
        Ok(response) if response.status().is_success() => Outcome::Passed(format!(
            "connected: {call} answered HTTP {}",
            response.status().as_u16()
        )),
        Ok(response) => {
            let status = response.status();
            let line = format!("{call} answered HTTP {}", status.as_u16());
            if status.is_server_error() || status == ureq::http::StatusCode::TOO_MANY_REQUESTS {
                Outcome::Unavailable(line)
            } else {
                Outcome::Failed(line)
            }
        }
        Err(e) => {
            Outcome::Unavailable(format!("{call} failed: {}", crate::bot_api::transport(e).1))
        }
    }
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
