//! `paseka-intake`: the project's intake of approved feedback (ADR-0137). Owners' hosts send a
//! bug report (C14) or a statistics batch (C13) the owner approved by its sha256 with one HTTPS
//! POST through a TLS front; the intake checks it ([`check`]), keeps it in its store ([`store`])
//! within its limits, and the developers read it with the CLI of the same binary. It keeps no peer
//! address, no header and nothing that is not in the body.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::missing_errors_doc,
    clippy::type_complexity,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    reason = "sizes and times are small non-negative numbers; every error is one line"
)]

pub mod check;
pub mod http;
pub mod server;
pub mod store;
pub mod time;

use sha2::{Digest as _, Sha256};

/// `bytes` as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out
}

/// The sha256 of `bytes` as 64 lowercase hex digits.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
