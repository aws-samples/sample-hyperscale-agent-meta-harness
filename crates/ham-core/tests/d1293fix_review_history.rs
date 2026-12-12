#![allow(clippy::unwrap_used)]

use ham_core::pack::History;
use ham_core::rules::{REVIEW_NAME, default_review_file};
use std::path::PathBuf;

const DEFAULT_OF_CB04BCDBD: &str =
    "81f0707e4fec648ae972197d617778d0b7901b65e28107dc53d16459ab506106";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn d1293fix_the_history_lists_the_default_of_cb04bcdbd_as_an_earlier_text() {
    let raw = std::fs::read_to_string(repo().join("fixtures/rules/review-defaults.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let files = doc["files"].as_array().unwrap();
    let earlier = files
        .iter()
        .find(|f| f["sha256"] == DEFAULT_OF_CB04BCDBD)
        .expect("the recorded copy of commit cb04bcdbd");
    assert_eq!(earlier["commit"], "cb04bcdbd");
    let text = earlier["text"].as_str().unwrap();
    let list =
        std::fs::read_to_string(repo().join("crates/ham-core/assets/default-review.history.json"))
            .unwrap();
    let history = History::parse_dated(&list).unwrap();
    assert_eq!(
        history.earlier_version(REVIEW_NAME, text.as_bytes()),
        Some("2026-12-11"),
        "the default of commit cb04bcdbd is an earlier default with its date"
    );
    let current = default_review_file();
    assert!(
        current.contains("even when a goal check builds or tests the whole workspace"),
        "the current default settles the conflict with the line before its goal line: {current}"
    );
    assert_eq!(
        files.last().unwrap()["text"].as_str(),
        Some(current.as_str())
    );
}
