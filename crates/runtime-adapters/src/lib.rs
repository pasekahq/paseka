//! Adapters between the core and foreign agent runtimes (C6). The only crate that may know about Hermes.
//!
//! This crate talks to other modules only through `paseka-contracts` and the wire; see
//! `AGENTS.md` and `docs/dev/architecture/adr/0001-*.md`.

#![forbid(unsafe_code)]

pub mod client;

/// Wire types of the contracts this module speaks (`[package.metadata.paseka] contracts`).
pub mod wire {
    pub use paseka_contracts::generated::{c1, c2, c6};
}
