// Port: THIRD_PARTY_NOTICES.md#ref-agent
//! Provider and gateway failures reduced to short category replies before they reach the chat
//! (`_gateway_provider_error_reply`, `_looks_like_gateway_provider_error`).
//!
//! The reference's case-insensitive patterns are written in a small notation matched over the
//! lowercased text: ` ` is `\s+`, `~` is `\s*`, `#` is `\d+`, `@` is one `\d`, `!` is `\b`.

use crate::render::pytext::{is_space, is_word};

/// The reply to an authentication failure, with the fix of a paseka install.
pub const AUTH_FAILURE: &str = "⚠️ Provider authentication failed. Log in again with \
     `qb login --config $HOME/.config/qb/gateway.toml anthropic-1`, then run \
     `systemctl --user reload qb-gateway.service` and check with `paseka doctor`; raw provider \
     details are in the gateway logs.";

/// The reply to a request the provider refused by its policy.
pub const POLICY_FAILURE: &str = "⚠️ The model provider rejected the request. I kept the raw \
     provider error out of chat; check gateway logs for details or try rephrasing.";

/// The reply to a rate limit.
pub const RATE_LIMIT_FAILURE: &str =
    "⏱️ The model provider is rate-limiting requests. Please wait a moment and try again.";

/// The reply to an unreachable model endpoint.
pub const CONNECTION_FAILURE: &str = "⚠️ The model server is not responding — it looks like the \
     configured model endpoint is not running or is unreachable.";

/// The reply to any other provider failure.
pub const PROVIDER_FAILURE: &str = "⚠️ The model provider failed after retries. I kept raw \
     provider details out of chat; check gateway logs for diagnostics.";

const AUTH: &[&str] = &[
    "provider authentication failed",
    "incorrect api key",
    "invalid api key",
    "!401!",
];

const POLICY: &[&str] = &[
    "cybersecurity risk",
    "security policy",
    "safety policy",
    "policy violation",
    "violate",
    "violation",
    "blocked because",
    "blocked by",
    "blocked under",
    "request blocked",
    "request rejected",
    "request was blocked",
    "request was rejected",
    "disallowed",
    "moderation",
];

const RATE_LIMIT: &[&str] = &[
    "rate limit",
    "rate-limited",
    "!429!",
    "quota",
    "usage limit",
];

const CONNECTION: &[&str] = &[
    "connection~error",
    "connection~timeout",
    "connect~error",
    "connect~timeout",
    "connection refused",
    "connection reset",
    "connection aborted",
    "actively refused",
    "winerror 10061",
    "errno 111",
    "no route to host",
    "network is unreachable",
    "cannot connect",
    "failed to establish",
    "could not connect",
];

/// The markers a provider failure starts with.
const SHAPE: &[&str] = &[
    "api call failed",
    "api failed",
    "provider authentication failed",
    "non-retryable error",
    "rate limited after # retries",
    "error code~:",
    "http~@@@!",
    "incorrect api key",
    "invalid api key",
    "connection refused",
    "connection reset",
    "connection aborted",
    "actively refused",
    "winerror 10061",
    "errno 111",
    "all connection attempts failed",
];

/// The markers of [`SHAPE`] that may follow one `\w+\.` qualifier, as in `httpx.ConnectError`.
const QUALIFIED_SHAPE: &[&str] = &[
    "api~connection~error",
    "api~connection~timeout",
    "connection~error",
    "connection~timeout",
    "connect~error",
    "connect~timeout",
];

/// A failure longer than this many characters is taken for prose.
const SHAPE_MAX_CHARS: usize = 400;
/// A failure with more newlines than this is taken for prose.
const SHAPE_MAX_NEWLINES: usize = 4;

/// The category reply to the provider failure `text`: auth, provider policy, rate limit,
/// connection, else the generic one.
pub(super) fn reply(text: &str) -> &'static str {
    let text = lowered(text);
    if found(&text, AUTH) {
        AUTH_FAILURE
    } else if found(&text, POLICY) {
        POLICY_FAILURE
    } else if found(&text, RATE_LIMIT) {
        RATE_LIMIT_FAILURE
    } else if found(&text, CONNECTION) {
        CONNECTION_FAILURE
    } else {
        PROVIDER_FAILURE
    }
}

/// Whether `text` is a provider failure envelope rather than an answer: short, and a failure
/// marker at its start behind at most non-word characters.
pub(super) fn looks_like_error(text: &str) -> bool {
    let body = text.trim_matches(is_space);
    if body.is_empty()
        || body.chars().count() > SHAPE_MAX_CHARS
        || body.matches('\n').count() > SHAPE_MAX_NEWLINES
    {
        return false;
    }
    let body = lowered(body);
    let Some(start) = body.iter().position(|&c| is_word(c)) else {
        return false;
    };
    if SHAPE.iter().any(|p| matches_at(&body, start, p)) {
        return true;
    }
    let word_end = body[start..]
        .iter()
        .position(|&c| !is_word(c))
        .map_or(body.len(), |n| start + n);
    let qualified = (body.get(word_end) == Some(&'.')).then_some(word_end + 1);
    [Some(start), qualified]
        .into_iter()
        .flatten()
        .any(|at| QUALIFIED_SHAPE.iter().any(|p| matches_at(&body, at, p)))
}

fn lowered(text: &str) -> Vec<char> {
    text.chars().flat_map(char::to_lowercase).collect()
}

fn found(text: &[char], patterns: &[&str]) -> bool {
    (0..=text.len()).any(|at| patterns.iter().any(|p| matches_at(text, at, p)))
}

/// Whether `pattern` in the module's notation matches `text` from index `at`. Each run is
/// greedy without backtracking, which is exact for these patterns: no run is followed by a
/// character it could also take.
fn matches_at(text: &[char], mut at: usize, pattern: &str) -> bool {
    let run = |at: &mut usize, class: fn(char) -> bool| {
        let from = *at;
        while text.get(*at).is_some_and(|&c| class(c)) {
            *at += 1;
        }
        *at - from
    };
    for p in pattern.chars() {
        let ok = match p {
            ' ' => run(&mut at, is_space) > 0,
            '~' => {
                run(&mut at, is_space);
                true
            }
            '#' => run(&mut at, |c| c.is_ascii_digit()) > 0,
            '@' => {
                let digit = text.get(at).is_some_and(char::is_ascii_digit);
                at += 1;
                digit
            }
            '!' => {
                let before = at.checked_sub(1).and_then(|i| text.get(i));
                before.is_some_and(|&c| is_word(c)) != text.get(at).is_some_and(|&c| is_word(c))
            }
            c => {
                let same = text.get(at) == Some(&c);
                at += 1;
                same
            }
        };
        if !ok {
            return false;
        }
    }
    true
}
