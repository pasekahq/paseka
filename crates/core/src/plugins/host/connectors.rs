//! The connectors' live state (ADR-0159 section 6): each connector of the registry with the
//! verdict of its check, `paseka-tg connector NAME` run with the host's config as `paseka doctor`
//! runs it, every check of one request at once; and an OAuth connector's consent: its page with a
//! single-use `state` bound to the asking session, and the exchange of the code that comes back,
//! run by `paseka-tg connector-grant NAME`, which stores the grant.

use std::sync::Mutex;
use std::thread;

use paseka_contracts::generated::c12::{
    ConnectorAuthorization, ConnectorCapability, ConnectorEntry, ConnectorGrant,
    ConnectorGrantReason, ConnectorGuideStep, ConnectorService, ConnectorState, Refusal,
    RefusalCode,
};
use paseka_stash::Store;
use paseka_stash::connectors::{CONNECTORS, Capability, Check, Connector, OAuth, find};
use paseka_stash::oauth::{self, Client, Grant};
use serde_json::json;

use super::{Host, lock};
use crate::doctor::{self, Checked, Verdict};
use crate::plugins::run::refusal;

/// How long a consent's `state` stays usable, in seconds.
pub const CONSENT_SECONDS: i64 = 600;
/// Most consents waiting at once; a further one drops the oldest.
const MAX_CONSENTS: usize = 16;

/// A consent page given out, until its `state` comes back.
#[derive(Debug)]
struct Consent {
    connector: &'static str,
    state: String,
    session: String,
    redirect_uri: String,
    expires: i64,
}

/// The consents waiting for their `state`, oldest first.
#[derive(Debug, Default)]
pub struct Consents(Mutex<Vec<Consent>>);

impl Host {
    /// One entry per connector of the registry, in its order, its title, guide and services in
    /// `lang` and an OAuth connector's redirect URI under `dashboard`; the checks run at once, so
    /// the answer waits at most [`doctor::CONNECTOR_TIMEOUT`].
    pub fn connectors(&self, lang: &str, dashboard: Option<&str>) -> Vec<ConnectorEntry> {
        let config = Some(self.settings().config.as_path());
        let checked: Vec<Checked> = thread::scope(|scope| {
            let runs: Vec<_> = CONNECTORS
                .iter()
                .map(|found| {
                    thread::Builder::new()
                        .name("connector-check".into())
                        .spawn_scoped(scope, move || doctor::check(found, config))
                })
                .collect();
            runs.into_iter()
                .map(|run| match run {
                    Ok(run) => run.join().unwrap_or_else(|_| {
                        Checked::Unrunnable("the check's thread panicked".to_owned())
                    }),
                    Err(e) => Checked::Unrunnable(format!("the check's thread: {e}")),
                })
                .collect()
        });
        CONNECTORS
            .iter()
            .zip(checked)
            .map(|(found, checked)| {
                let mut entry = entry(found, &checked, lang);
                if let Check::OAuth(oauth) = &found.check {
                    let grant = self.grant_of(oauth);
                    entry.services = Some(services(oauth, grant.as_ref(), lang));
                    entry.redirect_uri = dashboard.map(|d| redirect_uri(d, found.name));
                }
                entry
            })
            .collect()
    }

    /// The consent page of the OAuth connector `name` for `session`, its redirect URI under
    /// `dashboard` and a fresh `state` kept for [`CONSENT_SECONDS`] after `now`; without a usable
    /// client, what the owner sends first.
    ///
    /// # Errors
    /// `invalid` for a connector without consent; `internal` when the stash or the random source
    /// fails.
    pub fn connector_authorize(
        &self,
        name: &str,
        dashboard: &str,
        session: &str,
        now: i64,
    ) -> Result<ConnectorAuthorization, Refusal> {
        let (found, oauth) = oauth_connector(name)?;
        let Some(client) = self.client_of(found)? else {
            return Ok(ConnectorAuthorization {
                url: None,
                todo: Some(doctor::send_todo(found)),
            });
        };
        let state = oauth::state().map_err(|e| refusal(RefusalCode::Internal, e))?;
        let redirect_uri = redirect_uri(dashboard, found.name);
        let url = oauth::authorize_url(oauth, &client.id, &redirect_uri, &state);
        let mut consents = lock(&self.consents.0);
        consents.retain(|c| c.expires > now);
        if consents.len() >= MAX_CONSENTS {
            consents.remove(0);
        }
        consents.push(Consent {
            connector: found.name,
            state,
            session: session.to_owned(),
            redirect_uri,
            expires: now + CONSENT_SECONDS,
        });
        Ok(ConnectorAuthorization {
            url: Some(url),
            todo: None,
        })
    }

    /// Spends the `state` of a consent of the OAuth connector `name` that `session` was given
    /// before it expired, then has `code` exchanged into the stored grant; else stores nothing.
    /// The state is spent whatever the outcome.
    ///
    /// # Errors
    /// `invalid` for a connector without consent.
    pub fn connector_grant(
        &self,
        name: &str,
        session: &str,
        state: &str,
        code: &str,
        now: i64,
    ) -> Result<ConnectorGrant, Refusal> {
        let (found, _) = oauth_connector(name)?;
        let consent = {
            let mut consents = lock(&self.consents.0);
            consents
                .iter()
                .position(|c| c.connector == found.name && c.state == state)
                .map(|at| consents.remove(at))
        };
        let refused = |reason| {
            Ok(ConnectorGrant {
                granted: false,
                reason: Some(reason),
            })
        };
        let Some(consent) = consent.filter(|c| c.session == session && c.expires > now) else {
            eprintln!(
                "paseka-plugins: {name} consent: refused an unknown, spent, expired or another \
                 session's state"
            );
            return refused(ConnectorGrantReason::State);
        };
        let input = json!({"code": code, "redirect_uri": consent.redirect_uri}).to_string();
        let checked = doctor::grant(found, Some(&self.settings().config), input.as_bytes());
        eprintln!("paseka-plugins: {name} consent: {}", checked.line());
        match checked {
            Checked::Passed(_) => Ok(ConnectorGrant {
                granted: true,
                reason: None,
            }),
            Checked::NotConnected(_) => refused(ConnectorGrantReason::Client),
            _ => refused(ConnectorGrantReason::Exchange),
        }
    }

    /// The usable client of `found` in the stash, or none when it is absent or not a client.
    fn client_of(&self, found: &Connector) -> Result<Option<Client>, Refusal> {
        let Some(dir) = &self.settings().stash else {
            return Ok(None);
        };
        let value = Store::new(dir)
            .get(found.secret())
            .map_err(|e| refusal(RefusalCode::Internal, format!("stash: {e}")))?;
        Ok(value.and_then(|v| Client::parse(&v).ok()))
    }

    /// The stored grant of `oauth`, none when there is no stash, no grant or an unreadable one,
    /// which the connector's check reports.
    fn grant_of(&self, oauth: &OAuth) -> Option<Grant> {
        let dir = self.settings().stash.as_ref()?;
        let value = Store::new(dir).get(oauth.grant).ok()??;
        Grant::parse(&value).ok()
    }
}

/// The OAuth connector named `name`.
fn oauth_connector(name: &str) -> Result<(&'static Connector, &'static OAuth), Refusal> {
    match find(name) {
        Some(
            found @ Connector {
                check: Check::OAuth(oauth),
                ..
            },
        ) => Ok((found, oauth)),
        _ => Err(refusal(
            RefusalCode::Invalid,
            format!("no connector {name} with an OAuth consent"),
        )),
    }
}

/// The callback of the connector `name` on the dashboard at `dashboard`.
fn redirect_uri(dashboard: &str, name: &str) -> String {
    format!("{dashboard}/api/connectors/{name}/callback")
}

/// The services of `oauth` in `lang`, each granted when `grant` holds its scope.
fn services(oauth: &OAuth, grant: Option<&Grant>, lang: &str) -> Vec<ConnectorService> {
    oauth
        .services
        .iter()
        .map(|service| ConnectorService {
            name: service.name.to_owned(),
            title: oauth.title(service, lang).to_owned(),
            granted: grant.is_some_and(|g| g.holds(service)),
        })
        .collect()
}

/// The C12 entry of `found` whose check found `checked`, its title and guide in `lang`.
fn entry(found: &Connector, checked: &Checked, lang: &str) -> ConnectorEntry {
    let (state, todo) = match doctor::classify(found, checked) {
        Verdict::NotConnected => (ConnectorState::NotConnected, None),
        Verdict::Connected => (ConnectorState::Connected, None),
        Verdict::Failing(todo) => (ConnectorState::Failing, Some(todo)),
    };
    ConnectorEntry {
        name: found.name.to_owned(),
        title: if lang == "ru" {
            found.title_ru
        } else {
            found.title_en
        }
        .to_owned(),
        capabilities: found
            .capabilities
            .iter()
            .map(|c| match c {
                Capability::Tools => ConnectorCapability::Tools,
                Capability::Source => ConnectorCapability::Source,
                Capability::Storage => ConnectorCapability::Storage,
                Capability::Service => ConnectorCapability::Service,
            })
            .collect(),
        secret: found.secret().to_owned(),
        state,
        observed: checked.line().to_owned(),
        todo,
        guide: found.guide.map(|guide| {
            guide
                .steps(lang)
                .map(|step| ConnectorGuideStep {
                    text: step.text.to_owned(),
                    links: (!step.links.is_empty())
                        .then(|| step.links.iter().map(|&link| link.to_owned()).collect()),
                })
                .collect()
        }),
        services: None,
        redirect_uri: None,
    }
}
