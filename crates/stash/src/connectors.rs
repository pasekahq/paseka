//! The connector registry (ADR-0159 section 6): each external service the owner reaches with a
//! credential from this stash, the secret names that hold it, the hosts it may reach, the
//! capabilities it gives and the one cheap call that tells whether the credential works.

/// What a connector gives (ADR-0159 section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// Typed tools for the agent's turns.
    Tools,
    /// A scheduled pull of raw items into the archive (C11).
    Source,
    /// A target for backups or files.
    Storage,
    /// A model-free service the core uses.
    Service,
}

/// The cheap call of a connector's check: `method` of `path` on its first host over HTTPS, with
/// `body` and its first secret in the header `header` after `prefix`; a 2xx answer passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check {
    /// What the call is, in the owner's words.
    pub what: &'static str,
    /// The HTTP method.
    pub method: &'static str,
    /// The path and query.
    pub path: &'static str,
    /// The header that carries the secret.
    pub header: &'static str,
    /// The text before the secret in that header.
    pub prefix: &'static str,
    /// The JSON body, sent as `application/json`; empty for none.
    pub body: &'static str,
}

/// One connector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connector {
    /// Its name, as `paseka doctor` and the settings show it.
    pub name: &'static str,
    /// Its title in English.
    pub title_en: &'static str,
    /// Its title in Russian.
    pub title_ru: &'static str,
    /// What it gives.
    pub capabilities: &'static [Capability],
    /// The stash names of its credential; the first is the one the check sends.
    pub secrets: &'static [&'static str],
    /// The `host:port` entries it may reach; the check calls the first.
    pub hosts: &'static [&'static str],
    /// Its check.
    pub check: Check,
}

impl Connector {
    /// The secret the check sends.
    pub fn secret(&self) -> &'static str {
        self.secrets[0]
    }

    /// The host the check calls, without the HTTPS port.
    pub fn host(&self) -> &'static str {
        let host = self.hosts[0];
        host.strip_suffix(":443").unwrap_or(host)
    }
}

/// Every connector, in the order `paseka doctor` prints them.
pub const CONNECTORS: &[Connector] = &[
    Connector {
        name: "garmin",
        title_en: "Garmin",
        title_ru: "Garmin",
        capabilities: &[Capability::Source],
        secrets: &["GARMIN_API_KEY"],
        hosts: &["personal.connectapi.garmin.com:443"],
        check: Check {
            what: "the key-for-token exchange",
            method: "POST",
            path: "/personalapitoken-service/personal-api/personal-api-key/token",
            header: "Authorization",
            prefix: "ApiKey ",
            body: "",
        },
    },
    Connector {
        name: "exa",
        title_en: "Exa",
        title_ru: "Exa",
        capabilities: &[Capability::Tools],
        secrets: &["EXA_API_KEY"],
        hosts: &["api.exa.ai:443"],
        // No text, highlights or summary asked: the cheapest priced call Exa offers.
        check: Check {
            what: "the contents call of one page",
            method: "POST",
            path: "/contents",
            header: "x-api-key",
            prefix: "",
            body: r#"{"urls":["https://exa.ai"]}"#,
        },
    },
    Connector {
        name: "groq",
        title_en: "Groq",
        title_ru: "Groq",
        capabilities: &[Capability::Service],
        secrets: &["GROQ_API_KEY"],
        hosts: &["api.groq.com:443"],
        check: Check {
            what: "the model list",
            method: "GET",
            path: "/openai/v1/models",
            header: "Authorization",
            prefix: "Bearer ",
            body: "",
        },
    },
];

/// The connector named `name`.
pub fn find(name: &str) -> Option<&'static Connector> {
    CONNECTORS.iter().find(|c| c.name == name)
}

/// The exit status of `paseka-tg connector NAME` when the stash lacks the secret its check sends:
/// the connector is not connected.
pub const NOT_CONNECTED_EXIT: u8 = 4;

/// The exit status of `paseka-tg connector NAME` when the service did not answer usably, with
/// HTTP 429, a 5xx or a transport error: a later check may pass with the same secret.
pub const UNAVAILABLE_EXIT: u8 = 5;

/// The exit status of `paseka-tg connector NAME` when it cannot use the stash settings of its
/// config.
pub const CONFIG_EXIT: u8 = 3;
