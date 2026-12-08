//! Issue 888 (protocol 1.79.0, wording only): a run with no link to the run that wrote the lifecycle records (a branch into which an
//! earlier run's pull request was merged, a start on `harness/<runId>`) finds that run's goal card at the path the goal text names, as a
//! follow-up does. The worker takes the records only runs wrote out of the work tree of such a first request too, and the member
//! `removeEarlierRecords` means something without `continueFrom`: the user's `false` keeps them.
//!
//! No member or type changed. The description of `StartDirectRunRequest.removeEarlierRecords` (`openapi-v1.json`) says the new rule, so
//! both OpenAPI documents change their `info.version`. [`removes_records_at_start`] is the one rule the worker reads.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::{ContinueFrom, removes_earlier_records, removes_records_at_start};
use serde_json::Value;

fn description() -> String {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let v = &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"]["properties"]
        ["removeEarlierRecords"]["description"];
    v.as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn i888_the_protocol_is_1_79_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.79.0");
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.79.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.79.0");
}

#[test]
fn i888_a_first_request_takes_the_records_out_unless_the_member_is_false() {
    let from = ContinueFrom {
        run_id: "01M7NSQREDB5GXR6N9RTDG1TBJ".to_string(),
        head_sha: Some("1".repeat(40)),
    };
    // A first request: on by default, off with the user's `false`.
    assert!(removes_records_at_start(None, None));
    assert!(removes_records_at_start(None, Some(true)));
    assert!(!removes_records_at_start(None, Some(false)));
    // A follow-up: the rule of the follow-up, only the service's `true`.
    for member in [None, Some(true), Some(false)] {
        assert_eq!(
            removes_records_at_start(Some(&from), member),
            removes_earlier_records(Some(&from), member),
            "{member:?}"
        );
    }
}

#[test]
fn i888_the_description_says_what_the_member_does_in_a_first_request() {
    let text = description();
    assert!(
        !text.contains("Without `continueFrom` the member means nothing"),
        "{text}"
    );
    for words in [
        "In a request without `continueFrom`",
        "a branch into which an earlier run's pull request was merged",
        "a file a person committed stays, a squash merge among them",
        "`false` keeps them",
        "run.remove_earlier_records = false",
    ] {
        assert!(text.contains(words), "{words:?} is not in: {text}");
    }
}
