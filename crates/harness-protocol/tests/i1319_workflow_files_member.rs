//! Issue 1319 (protocol 1.86.0): a delivery to a repository takes files under `.github/workflows/` when the run's delivery says so. The
//! start request gains the optional `deliveryWorkflowFiles`: only `true` is ever sent (the user's `run.delivery_workflow_files`) and
//! stored (control-api writes the member, else the stage's `HAMH_DELIVERY_WORKFLOW_FILES`). Absent, the default, every request and stored
//! request is byte for byte the one of the version before. A worker image that predates the member refuses a stored request that holds it,
//! so the image table's rows from 1.86.0 on read it (1.87.0 keeps the request list of 1.86.0, 1.88.0 adds issue 1355's `providerSilenceS` to it, 1.89.0 issue 1365's `requiredBaseSha`, 1.90.0, and 1.91.0, the newest) and the rows before it (1.85.0, which release 5.66 published without it) do not.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::image_rows::{row_of, this_build, unread_request};
use serde_json::{Value, json};

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({"prompt": "Add a pinned CodeQL workflow.", "target": {"mode": "repo", "repo": "cc:hamh-e2e-hamh"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

#[test]
fn i1319_the_start_request_takes_delivery_workflow_files_and_writes_it_back() {
    let r = start(json!({"deliveryWorkflowFiles": true}))
        .expect("TRIGGER: the start request takes deliveryWorkflowFiles");
    let back = serde_json::to_value(&r).unwrap();
    assert_eq!(back["deliveryWorkflowFiles"], json!(true), "{back}");
}

#[test]
fn i1319_a_request_without_the_member_is_byte_for_byte_the_request_before() {
    let plain = start(json!({})).unwrap();
    let bytes = serde_json::to_string(&plain).unwrap();
    assert!(!bytes.contains("deliveryWorkflowFiles"), "{bytes}");
    let again: StartDirectRunRequest = serde_json::from_str(&bytes).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), bytes);
}

#[test]
fn i1319_the_newest_image_row_reads_the_member_and_the_row_of_1_85_0_does_not() {
    let stored =
        serde_json::to_value(start(json!({"deliveryWorkflowFiles": true})).unwrap()).unwrap();
    assert!(
        unread_request(&stored, this_build()).is_empty(),
        "the image of this build reads every member: {:?}",
        unread_request(&stored, this_build())
    );
    // 1.90.0 (issues 1336, 1393, 1378, 439, 616, 431, 54, 1399, 1402, 1420, 1396, 1339, 1400, 1335, 603, 763, 773, 1350, 1354, 1430 and 1413), 1.91.0, 1.92.0 (issue 1490) and 1.93.0 (issue 1375) followed it; the image of this build is the newest and reads the member too.
    assert_eq!(this_build().protocol, "1.93.0");
    let older = row_of("1.85.0").unwrap();
    assert!(
        unread_request(&stored, older)
            .iter()
            .any(|m| m.contains("deliveryWorkflowFiles")),
        "an image of 1.85.0 does not read the member: {:?}",
        unread_request(&stored, older)
    );
}

#[test]
fn i1319_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let start = &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"];
    assert_eq!(
        start["properties"]["deliveryWorkflowFiles"]["type"],
        json!(["boolean", "null"]),
        "{}",
        start["properties"]
    );
}
