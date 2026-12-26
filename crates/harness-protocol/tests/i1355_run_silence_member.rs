//! Issue 1355 (protocol 1.88.0): a run may set its own silence limit. The start request gains the optional `providerSilenceS`, the
//! seconds Cline may go without output, from 60 to 3,600 (the stage's own range of `HAMH_PROVIDER_SILENCE_S`). Absent, the default,
//! every request is byte for byte the one of the version before and the run keeps the stage's value. A worker image that predates the
//! member refuses a stored request that holds it, so the image row of 1.88.0 reads it and the row of 1.87.0 does not.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::image_rows::{row_of, this_build, unread_request};
use serde_json::{Value, json};

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

#[test]
fn i1355_the_start_request_takes_provider_silence_s_and_writes_it_back() {
    let r = start(json!({"providerSilenceS": 3_600}))
        .expect("TRIGGER: the start request takes providerSilenceS");
    let back = serde_json::to_value(&r).unwrap();
    assert_eq!(back["providerSilenceS"], json!(3_600), "{back}");
}

#[test]
fn i1355_a_request_without_the_member_is_byte_for_byte_the_request_before() {
    let plain = start(json!({})).unwrap();
    let bytes = serde_json::to_string(&plain).unwrap();
    assert!(!bytes.contains("providerSilenceS"), "{bytes}");
    let again: StartDirectRunRequest = serde_json::from_str(&bytes).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), bytes);
}

#[test]
fn i1355_the_image_row_of_1_88_0_reads_the_member_and_the_row_of_1_87_0_does_not() {
    let stored = serde_json::to_value(start(json!({"providerSilenceS": 3_600})).unwrap()).unwrap();
    // 1.89.0 (issue 1365), 1.90.0 (issues 1336, 1393, 1378, 439, 616, 431, 54, 1399, 1402, 1420, 1396, 1339, 1400, 1335, 603, 763, 773, 1350, 1354, 1430 and 1413), 1.91.0, 1.92.0 (issue 1490) and 1.93.0 (issue 1375) followed it; the image of this build is the newest and reads the member too.
    assert_eq!(this_build().protocol, "1.93.0");
    assert!(
        unread_request(&stored, this_build()).is_empty(),
        "the image of this build reads every member: {:?}",
        unread_request(&stored, this_build())
    );
    let older = row_of("1.87.0").unwrap();
    assert!(
        unread_request(&stored, older)
            .iter()
            .any(|m| m.contains("providerSilenceS")),
        "an image of 1.87.0 does not read the member: {:?}",
        unread_request(&stored, older)
    );
}

#[test]
fn i1355_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let start = &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"];
    let member = &start["properties"]["providerSilenceS"];
    assert_eq!(
        member["type"],
        json!(["integer", "null"]),
        "{}",
        start["properties"]
    );
    let text = member["description"].as_str().unwrap_or_default();
    assert!(
        text.contains("1.88.0") && text.contains("issue 1355"),
        "{text}"
    );
}
