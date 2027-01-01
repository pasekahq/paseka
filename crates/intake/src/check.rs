//! The checks of a body before it is stored (ADR-0137 section 4): UTF-8 JSON that parses into the
//! generated C13 or C14 type (unknown fields refused), a contract version of the major this build
//! accepts, and an install id of 32 lowercase hex digits.

use paseka_contracts::generated::{c13, c14};

use crate::store::Kind;

/// The contract major this build accepts, of C13 and of C14 alike.
pub const MAJOR: &str = "0";

/// What a valid body says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// The install id of its header; empty for a report without one.
    pub install_id: String,
}

fn one_line(e: &serde_json::Error) -> String {
    let text = e.to_string().replace(['\n', '\r'], " ");
    text.chars().take(200).collect()
}

fn hex32(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn major(version: &str) -> Result<(), String> {
    if version.split('.').next() == Some(MAJOR) {
        Ok(())
    } else {
        Err(format!(
            "contract version {version} is not of major {MAJOR}"
        ))
    }
}

/// Checks `body` as a document of `kind`.
///
/// # Errors
/// The one-line reason a 422 answer gives.
pub fn check(kind: Kind, body: &[u8]) -> Result<Checked, String> {
    std::str::from_utf8(body).map_err(|_| "the body is not UTF-8".to_owned())?;
    let install_id = match kind {
        Kind::Report => {
            let r: c14::Report = serde_json::from_slice(body)
                .map_err(|e| format!("not a C14 report: {}", one_line(&e)))?;
            major(&r.version)?;
            r.header.install_id.unwrap_or_default()
        }
        Kind::Batch => {
            let b: c13::Batch = serde_json::from_slice(body)
                .map_err(|e| format!("not a C13 batch: {}", one_line(&e)))?;
            major(&b.version)?;
            if b.header.install_id.is_empty() {
                return Err("a batch needs its install id".to_owned());
            }
            b.header.install_id
        }
    };
    if !install_id.is_empty() && !hex32(&install_id) {
        return Err("the install id is not 32 lowercase hex digits".to_owned());
    }
    Ok(Checked { install_id })
}

/// Whether `id` is an install id: 32 lowercase hex digits.
pub fn is_install_id(id: &str) -> bool {
    hex32(id)
}

/// Whether `id` has the form of a document's id: 16 lowercase hex digits.
pub fn is_doc_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
