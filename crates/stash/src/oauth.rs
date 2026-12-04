//! An OAuth connector's values (ADR-0159 section 6): the client the owner sends with /secret, the
//! grant paseka writes after the owner's consent, the consent page and the form encoding of the
//! token calls. No error and no `Debug` output holds a secret, a token or a code.

use std::fmt;

use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};

use crate::connectors::{OAuth, Service};
use crate::hex;

/// Random bytes of a consent's `state`.
const STATE_BYTES: usize = 32;

/// A Web application OAuth client: `{"web": {"client_id", "client_secret", ...}}` as Google Cloud
/// Console downloads it.
#[derive(Clone, PartialEq, Eq)]
pub struct Client {
    /// The client id, which the consent page carries.
    pub id: String,
    /// The client secret, sent only in the token calls' bodies.
    pub secret: String,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// The client of the stash value `value`.
    ///
    /// # Errors
    /// Why `value` is not the JSON of a Web application client, without any of its text.
    pub fn parse(value: &str) -> Result<Self, String> {
        let json: Value = serde_json::from_str(value)
            .map_err(|_| "is not JSON: send the file Google Cloud Console downloads".to_owned())?;
        if json.get("installed").is_some() {
            return Err(
                "is a Desktop app client: make a client of type Web application".to_owned(),
            );
        }
        let web = json
            .get("web")
            .filter(|web| web.is_object())
            .ok_or("has no `web` object: send the JSON of a Web application client")?;
        let text = |key: &str| {
            web.get(key)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("has no web.{key}"))
        };
        Ok(Self {
            id: text("client_id")?,
            secret: text("client_secret")?,
        })
    }
}

/// What a consent granted: the refresh token and the granted scopes, the value paseka writes
/// under the connector's grant.
#[derive(Clone, PartialEq, Eq)]
pub struct Grant {
    /// The refresh token.
    pub refresh_token: String,
    /// The granted scopes, as the token endpoint last named them.
    pub scopes: Vec<String>,
}

impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant")
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

impl Grant {
    /// The grant of the stash value `value`.
    ///
    /// # Errors
    /// `value` is not the JSON object of [`Grant::to_json`].
    pub fn parse(value: &str) -> Result<Self, String> {
        let bad = || "is not the grant paseka writes".to_owned();
        let json: Value = serde_json::from_str(value).map_err(|_| bad())?;
        let refresh_token = json["refresh_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(bad)?
            .to_owned();
        let scopes = json["scopes"]
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(|s| s.as_str().map(str::to_owned).ok_or_else(bad))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            refresh_token,
            scopes,
        })
    }

    /// The stash value.
    pub fn to_json(&self) -> String {
        json!({"refresh_token": self.refresh_token, "scopes": self.scopes}).to_string()
    }

    /// Whether this grant holds the scope of `service`.
    pub fn holds(&self, service: &Service) -> bool {
        self.scopes.iter().any(|s| s == service.scope)
    }
}

/// The scopes of the space-separated `scope` of a token answer.
pub fn scopes(scope: &str) -> Vec<String> {
    scope.split_whitespace().map(str::to_owned).collect()
}

/// A fresh consent `state`: 256 random bits in hex.
///
/// # Errors
/// The system's random source failed.
pub fn state() -> Result<String, String> {
    let mut bytes = [0_u8; STATE_BYTES];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "the system random source failed".to_owned())?;
    Ok(hex(&bytes))
}

/// The consent page of `oauth` for the client `client_id`: every service's scope at once, offline
/// access, the scopes granted before included, the consent screen forced so a refresh token comes
/// back, `redirect_uri` and `state`.
pub fn authorize_url(oauth: &OAuth, client_id: &str, redirect_uri: &str, state: &str) -> String {
    let scope: Vec<&str> = oauth.services.iter().map(|s| s.scope).collect();
    let query = form(&[
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("scope", &scope.join(" ")),
        ("access_type", "offline"),
        ("include_granted_scopes", "true"),
        ("prompt", "consent"),
        ("state", state),
    ]);
    format!("{}?{query}", oauth.authorize)
}

/// `pairs` as `application/x-www-form-urlencoded`, every byte but the unreserved ones
/// percent-encoded, so the same text serves a query and a form body.
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `text` with every byte outside `A-Z a-z 0-9 - . _ ~` as `%XX`.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push_str(&hex(&[byte]).to_ascii_uppercase());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::connectors::{Check, find};

    fn google() -> OAuth {
        match find("google").unwrap().check {
            Check::OAuth(oauth) => oauth,
            Check::Header(_) => panic!("google is an OAuth connector"),
        }
    }

    #[test]
    fn a_web_client_parses_and_its_secret_stays_out_of_debug() {
        let client = Client::parse(
            r#"{"web": {"client_id": "id-0000.apps.googleusercontent.com",
                "client_secret": "client-secret-0000", "redirect_uris": []}}"#,
        )
        .unwrap();
        assert_eq!(client.id, "id-0000.apps.googleusercontent.com");
        assert_eq!(client.secret, "client-secret-0000");
        assert!(!format!("{client:?}").contains("client-secret-0000"));
    }

    #[test]
    fn a_value_that_is_not_a_web_client_says_what_to_send_without_echoing_it() {
        for (value, want) in [
            ("client-secret-0000", "is not JSON"),
            (
                r#"{"installed": {"client_id": "a", "client_secret": "client-secret-0000"}}"#,
                "is a Desktop app client",
            ),
            (r#"{"client_secret": "client-secret-0000"}"#, "has no `web`"),
            (
                r#"{"web": {"client_secret": "client-secret-0000"}}"#,
                "has no web.client_id",
            ),
            (r#"{"web": {"client_id": "a"}}"#, "has no web.client_secret"),
        ] {
            let error = Client::parse(value).unwrap_err();
            assert!(error.starts_with(want), "{error}");
            assert!(!error.contains("client-secret-0000"), "{error}");
        }
    }

    #[test]
    fn a_grant_round_trips_and_names_the_services_its_scopes_grant() {
        let grant = Grant {
            refresh_token: "refresh-0000".to_owned(),
            scopes: scopes(
                "https://www.googleapis.com/auth/calendar https://www.googleapis.com/auth/gmail.modify",
            ),
        };
        let back = Grant::parse(&grant.to_json()).unwrap();
        assert_eq!(back, grant);
        assert!(!format!("{back:?}").contains("refresh-0000"));
        let oauth = google();
        let granted: Vec<&str> = oauth
            .services
            .iter()
            .filter(|s| back.holds(s))
            .map(|s| s.name)
            .collect();
        assert_eq!(granted, ["gmail", "calendar"]);
        assert!(Grant::parse(r#"{"scopes": []}"#).is_err());
    }

    #[test]
    fn the_consent_page_asks_every_scope_offline_with_the_granted_ones_and_a_forced_consent() {
        let oauth = google();
        let url = authorize_url(
            &oauth,
            "id-0000.apps.googleusercontent.com",
            "http://127.0.0.1:8760/api/connectors/google/callback",
            "abc",
        );
        let scope = oauth
            .services
            .iter()
            .map(|s| encode(s.scope))
            .collect::<Vec<_>>()
            .join("%20");
        assert_eq!(
            url,
            format!(
                "https://accounts.google.com/o/oauth2/v2/auth?client_id=id-0000.apps.googleusercontent.com\
                 &redirect_uri=http%3A%2F%2F127.0.0.1%3A8760%2Fapi%2Fconnectors%2Fgoogle%2Fcallback\
                 &response_type=code&scope={scope}&access_type=offline&include_granted_scopes=true\
                 &prompt=consent&state=abc"
            )
        );
    }

    #[test]
    fn each_state_is_fresh_and_of_256_bits() {
        let (a, b) = (state().unwrap(), state().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }
}
