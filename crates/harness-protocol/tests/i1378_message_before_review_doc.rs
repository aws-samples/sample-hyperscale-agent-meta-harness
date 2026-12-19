//! Review of issue 1378 (protocol 1.90.0): since issue 1378 agentd also writes `messageBeforeReview` for a failed review round that changed
//! files (`crates/agentd/src/direct/driver.rs`, `review::puts_back_turn_before`). The doc comment of `DirectSummary.messageBeforeReview`, which
//! the contract files carry as its description, says so: completed or cancelled, or failed after the round changed files. No member changes.

#![allow(clippy::unwrap_used)]

use serde_json::Value;

#[test]
fn i1378_the_description_of_message_before_review_names_a_failed_round_that_changed_files() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let summary = &docs["runtime.schema.json"]["$defs"]["DirectSummary"];
    let text = summary["properties"]["messageBeforeReview"]["description"]
        .as_str()
        .unwrap_or_default()
        .replace('\n', " ");
    assert!(
        text.contains(
            "completed or cancelled, or failed after the round changed files (issue 1378)"
        ),
        "{text}"
    );
}
