//! Removing a package (ADR-0167 section 9): what it would remove with the token that confirms
//! exactly that state, then the removal in three steps (the layer, the registry, the files), so a
//! crash between them leaves a package that `plugin_remove` removes again.

use std::fs;
use std::io;
use std::path::Path;

use paseka_contracts::generated::c12::{
    PluginRemoval, Refusal, RefusalCode, RemovedRows, RemovedType,
};
use sha2::{Digest, Sha256};

use super::data::{LAYER, NAMESPACE};
use super::jobs::last_key;
use super::{Host, internal, lock, now};
use crate::plugins::manifest::{Package, hex};
use crate::plugins::registry::Owner;
use crate::plugins::run::refusal;

/// Removes the directory `dir` with everything in it; one already gone counts as removed.
fn remove_dir(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", dir.display())),
        _ => Ok(()),
    }
}

/// The audit line of the removal `answer` with the registry rows `rows` it removed.
fn audit_line(answer: &PluginRemoval, rows: &RemovedRows) -> String {
    let records: Vec<String> = answer
        .types
        .iter()
        .map(|t| format!("{} {}", t.records, t.r#type))
        .collect();
    format!(
        "removed {} with records [{}], store {}, rows plugin {} setting {} prompt_override {} \
         goal_state {} core_state {} delivery {}",
        answer.version,
        records.join(", "),
        answer.store,
        rows.plugin,
        rows.setting,
        rows.prompt_override,
        rows.goal_state,
        rows.core_state,
        rows.delivery
    )
}

impl Host {
    /// The C12 client operation `plugin_remove` of the installed package `name`, which must be
    /// off. Without `confirm` it removes nothing and answers what it would remove with the token
    /// of that state; with that token it removes and answers what it removed.
    ///
    /// # Errors
    /// `unknown_plugin`; `conflict` for an enabled package or a token of another state; a store
    /// or file error, after which `plugin_remove` again completes the removal.
    pub fn plugin_remove(
        &self,
        name: &str,
        confirm: Option<&str>,
    ) -> Result<PluginRemoval, Refusal> {
        let package = self.package(name)?;
        if self.enabled(name) {
            return Err(refusal(
                RefusalCode::Conflict,
                format!("{name} is on: turn it off before removing it"),
            ));
        }
        let types: Vec<&str> = package
            .introduces()
            .iter()
            .map(|i| i.r#type.as_str())
            .collect();
        let events: Vec<String> = types.iter().map(|ty| format!("{NAMESPACE}{ty}")).collect();
        let jobs = last_key(name, "");
        let owner = Owner {
            plugin: name,
            jobs: &jobs,
            layer: LAYER,
            events: &events,
        };
        let (mut answer, token) = self.removal(&package, &types, &owner)?;
        match confirm {
            None => {
                answer.confirm = Some(token);
                Ok(answer)
            }
            Some(given) if given == token => self.remove(&package, &types, &owner, answer),
            Some(_) => Err(refusal(
                RefusalCode::Conflict,
                format!("the confirmation of removing {name} is stale: ask again"),
            )),
        }
    }

    /// What removing `package`, which introduces `types`, would remove now, and the token of
    /// exactly that state.
    fn removal(
        &self,
        package: &Package,
        types: &[&str],
        owner: &Owner<'_>,
    ) -> Result<(PluginRemoval, String), Refusal> {
        let mut census = Vec::with_capacity(types.len());
        for ty in types {
            census.push(
                lock(&self.layer)
                    .census(ty)
                    .map_err(|e| internal(e.to_string()))?,
            );
        }
        let answer = PluginRemoval {
            plugin: package.name().to_owned(),
            version: package.manifest.version.clone(),
            types: types
                .iter()
                .zip(&census)
                .map(|(ty, (records, _))| RemovedType {
                    r#type: (*ty).to_owned(),
                    records: *records,
                })
                .collect(),
            store: self.store_dir(package.name()).is_dir(),
            registry: lock(&self.registry).owned(owner).map_err(internal)?,
            removed: false,
            confirm: None,
        };
        // The highest ids tell a record filed after another was removed.
        let state = serde_json::to_string(&(&answer, package.sha256().map_err(internal)?, &census))
            .map_err(|e| internal(e.to_string()))?;
        let token = hex(&Sha256::digest(state.as_bytes()));
        Ok((answer, token))
    }

    /// Removes `package` in three steps (the layer, the registry, its files) and answers what
    /// it removed; when that lifts a hold, calls the replays due and wakes the delivery loop.
    fn remove(
        &self,
        package: &Package,
        types: &[&str],
        owner: &Owner<'_>,
        mut answer: PluginRemoval,
    ) -> Result<PluginRemoval, Refusal> {
        let name = package.name();
        let held = self.held().map_err(internal)?;
        let records = lock(&self.layer)
            .remove(name, types)
            .map_err(|e| internal(e.to_string()))?;
        for (removed, records) in answer.types.iter_mut().zip(records) {
            removed.records = records;
        }
        answer.registry = lock(&self.registry)
            .remove(owner, now(), |rows| audit_line(&answer, rows))
            .map_err(internal)?;
        // The registry row was the hold of an import this package had not done.
        let still = self.held().map_err(internal)?;
        let files = self
            .remove_skills(name)
            .and_then(|()| remove_dir(&self.store_dir(name)))
            .and_then(|()| remove_dir(&package.dir));
        let lifted: Vec<&String> = held.iter().filter(|ty| !still.contains(ty)).collect();
        for ty in &lifted {
            self.replay_lifted(ty, self.settings.lang);
        }
        if !lifted.is_empty() {
            // The held deliveries of the lifted types are due now.
            self.notify();
        }
        files.map_err(internal)?;
        answer.removed = true;
        Ok(answer)
    }
}
