//! The recorded history of the review file holds the default that issue 1293 replaced and the one it made (issue 1293).
//!
//! `ham rules init` replaces an unedited `review.md` only when the history (`assets/default-review.history.json`) lists its text as an
//! earlier default. The default of releases 5.64 to 5.65 is
//! listed there with its date, so a machine that holds it gets the new default; the new default, the one that asks for every goal check on the
//! final commit after a review change outside `.ham/`, is the last recorded copy and is not listed as an earlier one.
#![allow(clippy::unwrap_used)]

use ham_core::pack::History;
use ham_core::rules::{REVIEW_NAME, default_review_file};
use std::path::PathBuf;

/// The SHA-256 of the file `ham rules init` wrote in releases 5.64 to 5.65.
const DEFAULT_OF_5_64: &str = "ce8c7221f5bdc48aac1e14f88b2eb76232c35632d5fbe895dec9cd4429c97991";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn copies() -> Vec<serde_json::Value> {
    let raw = std::fs::read_to_string(repo().join("fixtures/rules/review-defaults.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    doc["files"].as_array().unwrap().clone()
}

#[test]
fn i1293_the_history_lists_the_default_of_releases_5_64_to_5_65_as_an_earlier_text() {
    let files = copies();
    let earlier = files
        .iter()
        .find(|f| f["sha256"] == DEFAULT_OF_5_64)
        .expect("the recorded copy of the default of releases 5.64 to 5.65");
    assert_eq!(earlier["commit"], "0fd10c1ce");
    let text = earlier["text"].as_str().unwrap();
    assert!(
        !text.contains("every check of the run's goal"),
        "the earlier default is the text before issue 1293"
    );
    let list =
        std::fs::read_to_string(repo().join("crates/ham-core/assets/default-review.history.json"))
            .unwrap();
    let history = History::parse_dated(&list).unwrap();
    assert_eq!(
        history.earlier_version(REVIEW_NAME, text.as_bytes()),
        earlier["date"].as_str(),
        "the default of releases 5.64 to 5.65 is an earlier default with its date, so `ham rules init` replaces it where nobody edited it"
    );
}

#[test]
fn i1293_the_last_recorded_copy_is_the_new_default_that_asks_for_the_goal_checks() {
    let files = copies();
    let last = files.last().unwrap();
    let current = default_review_file();
    assert_eq!(
        last["text"].as_str(),
        Some(current.as_str()),
        "the last recorded copy is the file `ham rules init` writes now"
    );
    assert!(
        current.contains("run every check of the run's goal again on your final commit"),
        "the current default asks for every goal check on the final commit: {current}"
    );
    assert_ne!(
        last["sha256"], DEFAULT_OF_5_64,
        "the new default is a copy of its own"
    );
    let list =
        std::fs::read_to_string(repo().join("crates/ham-core/assets/default-review.history.json"))
            .unwrap();
    let history = History::parse_dated(&list).unwrap();
    assert_eq!(
        history.earlier_version(REVIEW_NAME, current.as_bytes()),
        None
    );
}
