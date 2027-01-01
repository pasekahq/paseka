//! Own synchronous agent loop: tool loop, tools, sessions; all model calls go to the qb gateway.
//!
//! This crate talks to other modules only through `paseka-contracts` and the wire; see
//! `AGENTS.md` and `docs/dev/architecture/adr/0001-*.md`.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::disallowed_methods))]

pub mod agent;
pub mod aim_explore;
pub mod aim_people;
pub mod aim_run;
pub mod aim_sources;
pub mod archive;
mod c6;
mod child;
pub mod compress;
pub mod config;
pub mod day_meetings;
pub mod day_summary;
pub mod events;
pub mod executor;
pub mod feedback;
pub mod garden;
pub mod gateway;
pub mod goals;
pub mod hive;
pub mod hive_series;
pub mod images;
pub mod jobs;
pub mod journal;
mod line;
pub mod mcp;
pub mod night;
pub mod own_words;
pub mod owner_turn;
mod plugin_host;
pub mod policy;
pub mod prompt;
pub mod provider_signals;
pub mod serve;
pub mod skills;
mod sort;
pub mod tools;
pub mod trace;
pub mod turn_tokens;
pub mod ummanu;
mod ummanu_inbox;
pub mod ummanu_owner;
pub mod ummanu_run;
pub mod ummanu_sprints;
#[cfg(feature = "web")]
pub mod web;
pub mod weekly_limit;
pub mod window;
pub mod zone;

/// Wire types of the contracts this module speaks (`[package.metadata.paseka] contracts`).
pub mod wire {
    pub use paseka_contracts::generated::{c2, c4, c4g, c6, c7, c8, c10, c11, c12};
}
