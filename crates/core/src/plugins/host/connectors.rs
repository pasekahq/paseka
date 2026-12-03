//! The connectors' live state (ADR-0159 section 6): each connector of the registry with the
//! verdict of its check, `paseka-tg connector NAME` run with the host's config as `paseka doctor`
//! runs it, every check of one request at once.

use std::thread;

use paseka_contracts::generated::c12::{
    ConnectorCapability, ConnectorEntry, ConnectorGuideStep, ConnectorState,
};
use paseka_stash::connectors::{CONNECTORS, Capability, Connector};

use super::Host;
use crate::doctor::{self, Checked, Verdict};

impl Host {
    /// One entry per connector of the registry, in its order, its title and guide in `lang`; the
    /// checks run at once, so the answer waits at most [`doctor::CONNECTOR_TIMEOUT`].
    pub fn connectors(&self, lang: &str) -> Vec<ConnectorEntry> {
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
            .map(|(found, checked)| entry(found, &checked, lang))
            .collect()
    }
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
    }
}
