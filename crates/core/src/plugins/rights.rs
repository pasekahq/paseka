//! The rights a package's manifest may ask for (ADR-0177 section 4), checked when it loads.

use paseka_contracts::generated::c12::Manifest;

use crate::connectors::broker::labels;

/// The grammar of a `rights.network` entry, named in each refusal.
const NETWORK: &str =
    "host:port, *.domain:port with a domain of at least two labels, or *:443 for an own plugin";

/// Checks the rights of `manifest`; `own` admits what only an own plugin may ask for.
///
/// # Errors
/// One line naming the first entry that breaks its rule.
pub(super) fn check(manifest: &Manifest, own: bool) -> Result<(), String> {
    let network = manifest
        .rights
        .as_ref()
        .and_then(|r| r.network.as_deref())
        .unwrap_or_default();
    network
        .iter()
        .try_for_each(|entry| network_entry(entry, own))
}

fn network_entry(entry: &str, own: bool) -> Result<(), String> {
    let refused = || format!("rights.network entry {entry:?} is not {NETWORK}");
    let (host, port) = entry.rsplit_once(':').ok_or_else(refused)?;
    let port_ok = (1..=5).contains(&port.len())
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p != 0);
    if !port_ok {
        return Err(refused());
    }
    if host == "*" && port == "443" {
        return if own {
            Ok(())
        } else {
            Err(format!(
                "rights.network entry {entry:?} is allowed only for an own plugin"
            ))
        };
    }
    let ok = match host.strip_prefix("*.") {
        Some(domain) => labels(domain).is_some_and(|n| n >= 2),
        None => labels(host).is_some(),
    };
    if ok { Ok(()) } else { Err(refused()) }
}
