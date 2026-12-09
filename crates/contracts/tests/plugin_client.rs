//! The hand-written client socket types read and write every C12 fixture of their definitions
//! exactly as the generated C12 types do: the same refusals and the same bytes back.
//! `fixtures.rs` proves the generated types round-trip those fixtures. `PluginEntry.refused` is
//! the host's own field, which no C12 fixture holds and C12's `PluginEntry` refuses.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use paseka_contracts::generated::c12 as g;
use paseka_contracts::plugin_client as h;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

/// `value` read as `T` and written back, or `None` when `T` refuses it.
fn reread<T: Serialize + DeserializeOwned>(value: &Value) -> Option<String> {
    let typed = serde_json::from_value::<T>(value.clone()).ok()?;
    Some(serde_json::to_string(&typed).expect("type serializes"))
}

/// The readings of `value` by the hand-written type `H` and the generated type `G`.
fn readings<H, G>(value: &Value) -> (Option<String>, Option<String>)
where
    H: Serialize + DeserializeOwned,
    G: Serialize + DeserializeOwned,
{
    (reread::<H>(value), reread::<G>(value))
}

/// Both readings of `value` as the definition `def`; `None` for a definition that is not the
/// client socket's.
fn read_as(def: &str, value: &Value) -> Option<(Option<String>, Option<String>)> {
    Some(match def {
        "ClientOp" => readings::<h::ClientOp, g::ClientOp>(value),
        "Lang" => readings::<h::Lang, g::Lang>(value),
        "ClientRequest" => readings::<h::ClientRequest, g::ClientRequest>(value),
        "ClientResponse" => readings::<h::ClientResponse, g::ClientResponse>(value),
        "PluginEntry" => readings::<h::PluginEntry, g::PluginEntry>(value),
        "TypeHint" => readings::<h::TypeHint, g::TypeHint>(value),
        "SettingEntry" => readings::<h::SettingEntry, g::SettingEntry>(value),
        "PluginRemoval" => readings::<h::PluginRemoval, g::PluginRemoval>(value),
        "RemovedType" => readings::<h::RemovedType, g::RemovedType>(value),
        "RemovedRows" => readings::<h::RemovedRows, g::RemovedRows>(value),
        "GoalOffer" => readings::<h::GoalOffer, g::GoalOffer>(value),
        "GoalOfferItem" => readings::<h::GoalOfferItem, g::GoalOfferItem>(value),
        "GoalsNone" => readings::<h::GoalsNone, g::GoalsNone>(value),
        "GoalsContext" => readings::<h::GoalsContext, g::GoalsContext>(value),
        "GoalsNudgedOutcome" => readings::<h::GoalsNudgedOutcome, g::GoalsNudgedOutcome>(value),
        "GoalsNudged" => readings::<h::GoalsNudged, g::GoalsNudged>(value),
        "ConnectorAuthorization" => {
            readings::<h::ConnectorAuthorization, g::ConnectorAuthorization>(value)
        }
        "ConnectorCapability" => readings::<h::ConnectorCapability, g::ConnectorCapability>(value),
        "ConnectorEntry" => readings::<h::ConnectorEntry, g::ConnectorEntry>(value),
        "ConnectorGrant" => readings::<h::ConnectorGrant, g::ConnectorGrant>(value),
        "ConnectorGrantReason" => {
            readings::<h::ConnectorGrantReason, g::ConnectorGrantReason>(value)
        }
        "ConnectorGuideStep" => readings::<h::ConnectorGuideStep, g::ConnectorGuideStep>(value),
        "ConnectorService" => readings::<h::ConnectorService, g::ConnectorService>(value),
        "ConnectorState" => readings::<h::ConnectorState, g::ConnectorState>(value),
        _ => return None,
    })
}

#[test]
fn every_client_fixture_reads_and_writes_as_the_generated_type() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/fixtures/c12");
    let mut valid_defs = BTreeSet::new();
    let mut refused = 0;
    for sub in ["valid", "invalid"] {
        for entry in fs::read_dir(root.join(sub)).expect("fixture directory") {
            let path = entry.expect("fixture entry").path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .expect("file name");
            let def = name.split('.').next().expect("definition");
            let text = fs::read_to_string(&path).expect("fixture is readable");
            let value: Value = serde_json::from_str(&text).expect("fixture is JSON");
            let Some((by_hand, by_generated)) = read_as(def, &value) else {
                continue;
            };
            assert_eq!(by_hand, by_generated, "c12/{sub}/{name}");
            if sub == "valid" {
                assert!(by_hand.is_some(), "c12/{sub}/{name} is refused");
                valid_defs.insert(def.to_owned());
            } else if by_hand.is_none() {
                refused += 1;
            }
        }
    }
    let listed = [
        "ClientRequest",
        "ClientResponse",
        "ConnectorAuthorization",
        "ConnectorEntry",
        "ConnectorGrant",
        "GoalsContext",
        "GoalsNudged",
        "PluginEntry",
        "PluginRemoval",
        "SettingEntry",
        "TypeHint",
    ];
    for def in listed {
        assert!(valid_defs.contains(def), "no valid fixture of {def}");
    }
    assert!(refused > 0, "no invalid client fixture is refused");
}

#[test]
fn a_refused_plugin_entry_keeps_its_line_only_in_the_hand_written_type() {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/fixtures/c12/valid/PluginEntry.basic.json"),
    )
    .expect("fixture is readable");
    let mut value: Value = serde_json::from_str(&text).expect("fixture is JSON");
    value["refused"] = Value::from("plugin.toml: line");
    let (by_hand, by_generated) = readings::<h::PluginEntry, g::PluginEntry>(&value);
    let by_hand: Value =
        serde_json::from_str(&by_hand.expect("hand-written type reads it")).expect("written JSON");
    assert_eq!(by_hand, value);
    assert_eq!(by_generated, None);
}
