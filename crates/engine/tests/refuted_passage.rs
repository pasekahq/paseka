//! A corrected fact as the model sees it, over the workspace-built `paseka-garden serve`: neither
//! `garden_search` nor the recall of an owner turn answers with the text of the old record.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;
mod real_garden;

use fake_gateway::Scratch;
use paseka_engine::garden::Client;
use paseka_engine::prompt::garden::recall;
use real_garden::{Garden, owner_turn_call, processed};
use serde_json::json;

const LIKES: &str = "Zorbalina likes green tea.";
const DISLIKES: &str = "Zorbalina does not drink green tea.";

#[test]
fn a_replaced_fact_with_a_free_source_ref_is_in_neither_garden_search_nor_the_recall() {
    let dir = Scratch::new();
    let _daemon = Garden::start(&dir, "");
    let client = Client::new(dir.path("garden.sock"));
    let record = |fact: &str, source_ref: &str| {
        let input = json!({"fact": fact, "entity": "Zorbalina", "source_ref": source_ref,
            "author": "owner"});
        let seeded = owner_turn_call(&dir, "garden_propose", input);
        seeded["ref"].as_str().unwrap().to_owned()
    };
    let old = processed(&dir, &record(LIKES, "the owner's message of Monday"), None);
    let question = "Does Zorbalina like green tea?";
    let before = recall(&client, question).unwrap().unwrap();
    assert!(before.contains(LIKES), "{before}");

    processed(&dir, &record(DISLIKES, "msg:11"), Some(&old));

    let found = owner_turn_call(&dir, "garden_search", json!({"q": "Zorbalina green tea"}));
    let texts: Vec<&str> = found["facts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["fact"].as_str().unwrap())
        .collect();
    assert_eq!(texts, [DISLIKES]);
    let after = recall(&client, question).unwrap().unwrap();
    assert!(after.contains(DISLIKES), "{after}");
    assert!(!after.contains(LIKES), "{after}");
}
