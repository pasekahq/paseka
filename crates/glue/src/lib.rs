//! Glue to class-1 products: qb (C4) and the A2A gate (C5), mapped onto ecosystem contracts.
//!
//! Skeleton (step S0): no behaviour yet. This crate talks to other modules only through
//! `paseka-contracts` and the wire; see `AGENTS.md` and `docs/dev/architecture/adr/0001-*.md`.

#![forbid(unsafe_code)]

/// Wire types of the contracts this module speaks (`[package.metadata.paseka] contracts`).
pub mod wire {
    pub use paseka_contracts::generated::{c1, c4, c5, c7};
}
