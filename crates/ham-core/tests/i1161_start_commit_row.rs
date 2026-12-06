//! Issue 1161 point 12: a row of the run list names the commit the run started from (`baseSha`), read from the run's search item, where
//! run-session's `start-session` records the commit the repo-gateway staged. A row without it (an item written before the attribute, a run
//! that never started a session) has no such member, and a value that is no commit id is not carried.
#![allow(clippy::unwrap_used)]

use ham_core::run_index::{RunIndexItem, RunRow};
use harness_protocol::api::v1::RunSummary;
use serde_json::json;

const RUN: &str = "01K6A0000000000000000000S7";
const COMMIT: &str = "2222222222222222222222222222222222222222";

fn summary() -> RunSummary {
    serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "repo", "repo": "cc:hamh-e2e-sample"},
        "createdAt": "2026-12-05T07:00:00Z", "ownerPrincipalArn": "arn:aws:sts::123456789012:assumed-role/Admin/me"
    }))
    .unwrap()
}

fn item(base: Option<&str>) -> RunIndexItem {
    let mut v = json!({"runId": RUN, "createdAt": "2026-12-05T07:00:00Z"});
    if let Some(b) = base {
        v["baseSha"] = json!(b);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1161_the_row_names_the_commit_the_run_started_from() {
    let row = RunRow::new(summary(), Some(&item(Some(COMMIT))));
    assert_eq!(serde_json::to_value(&row).unwrap()["baseSha"], COMMIT);
}

#[test]
fn i1161_a_row_without_the_commit_or_with_another_value_has_no_member() {
    for row in [
        RunRow::new(summary(), Some(&item(None))),
        RunRow::new(summary(), Some(&item(Some("2222")))),
        RunRow::new(summary(), Some(&item(Some(&"G".repeat(40))))),
        RunRow::new(summary(), None),
    ] {
        assert!(serde_json::to_value(&row).unwrap().get("baseSha").is_none());
    }
}

// The item is read leniently: a `baseSha` of another type leaves the attribute out and keeps the item, so the row keeps its title and tags.
#[test]
fn i1161_an_item_with_an_unreadable_commit_is_read_without_it() {
    let v = json!({"runId": RUN, "createdAt": "2026-12-05T07:00:00Z", "promptHead": "Fix it", "baseSha": 7});
    let i: RunIndexItem = serde_json::from_value(v).unwrap();
    assert_eq!(i.prompt_head, "Fix it");
    assert!(serde_json::to_value(&i).unwrap().get("baseSha").is_none());
    let back = serde_json::to_value(item(Some(COMMIT))).unwrap();
    assert_eq!(back["baseSha"], COMMIT);
}
