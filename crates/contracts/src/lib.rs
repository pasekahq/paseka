//! Wire types of the paseka ecosystem, generated from the language-neutral schemas in
//! `contracts/` (JSON Schema 2020-12 and `OpenAPI` 3.1), and the two decoders of C9.
//!
//! `contracts/` is the single source of truth. Everything under `src/generated/` is written
//! by `cargo xtask gen-contracts`; CI regenerates it and fails on any diff. Do not edit it by
//! hand. Hand-written code in this crate stays small (budget: 1 500 lines, checked by
//! `cargo xtask arch`): thin wire helpers plus the two decoders of C9, [`config`] (finds
//! `paseka.toml`, reads it and checks it against `c9::KEYS`) and [`env_file`] (reads an env-file
//! the config names). These two are the only code in the crate that reads a file or the
//! environment at run time; nothing else in it holds logic. The one other hand-written module
//! allowed is [`plugin_client`], the wire types of the plugin host's client socket, outside C12
//! (ADR-0177 section 1). [`routes`] lists the qb route aliases
//! paseka's own code names. [`BUILD_VERSION`] is the build
//! identity (ADR-0109) every binary prints with `--version`, the inbox, memory and garden name
//! in their `health` answers, the engine in its `is_idle` answers, `paseka-hive-mcp` in its
//! `Server` header and `paseka-web` in its `User-Agent`.
//!
//! This crate depends on no other workspace crate. Python components (the current agent
//! runtime, the current Hive, the A2A gate) talk to Rust code only over the wire using these
//! same schemas.

#![forbid(unsafe_code)]

pub mod config;
pub mod env_file;
pub mod generated;
pub mod plugin_client;
pub mod routes;

pub use generated::{CONTRACTS, Contract};

/// The build identity: `PASEKA_BUILD_VERSION` at compile time, the `git describe` form
/// `ci/release.sh` sets (ADR-0109); `unreleased` in a build without it.
pub const BUILD_VERSION: &str = match option_env!("PASEKA_BUILD_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => "unreleased",
};
