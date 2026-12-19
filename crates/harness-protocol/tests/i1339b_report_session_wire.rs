//! Issue 1339 (done-when 2): every delivered head gets a clean-checkout test report, and the run waits for it, never skips it for time. A
//! session whose own time is too short for the report and whose invocation says a report session fits after it (`slice.reportSessionOk`) stores no
//! report and says so in turn-complete (`reportOwed`); run-session then starts one more session of the same run whose only work is that
//! report (`slice.reportOnly`). Both members are optional and left off the wire when absent, so the bodies of protocol 1.89.0 parse
//! unchanged and are written byte for byte as they were. The session cap and the report's margins keep their values.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::{
    DirectInvocationRequest, MAX_DIRECT_TIMEOUT_S, REPORT_SKIPPED_NO_TIME,
    validate_direct_invocation,
};
use harness_protocol::target::E2E_REGION;
use serde_json::{Value, json};

const RUN: &str = "01M9ZT3B7K2QW5XE8RJ4NC6V0A";
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const BUCKET: &str = "harness-bucket";

/// A session's invocation of protocol 1.89.0, with `slice` as its slice member (none when null).
fn invocation(turn: u32, repo_key: &str, slice: Value) -> Value {
    let key_id = ["AS", "IA", "EXAMPLEEXAMPLE"].concat();
    let mut v = json!({
        "kind": "direct", "runId": RUN, "agentId": "direct", "turn": turn,
        "runtimeSessionId": format!("{RUN}-direct-g{turn:08}"),
        "credentials": {"Version": 1, "AccessKeyId": key_id, "SecretAccessKey": "s", "SessionToken": "t",
                        "Expiration": "2026-12-16T18:10:00Z"},
        "nonce": "n", "region": E2E_REGION,
        "internalApiUrl": format!("https://abc.execute-api.{E2E_REGION}.amazonaws.com/direct"),
        "engine": "cline",
        "model": {"id": "us.anthropic.claude-sonnet-5-5", "region": E2E_REGION, "contextTokens": 200000,
                  "maxOutputTokens": 64000, "protocol": "converse"},
        "request": {"uri": format!("s3://{BUCKET}/runs/{RUN}/input/request.json"), "sha256": "ab".repeat(32)},
        "repo": {"kind": "s3Bundle", "uri": format!("s3://{BUCKET}/{repo_key}")},
        "timeoutS": 600, "snapshotEveryS": 600
    });
    if !slice.is_null() {
        v["slice"] = slice;
    }
    v
}

fn turn_bundle(n: u32) -> String {
    format!("runs/{RUN}/agents/direct/turns/{n}/bundle")
}

/// A turn-complete of protocol 1.89.0.
fn turn_complete() -> Value {
    json!({
        "summary": "Worked.", "runId": RUN, "agentId": "direct", "turn": 1, "finishReason": "end_turn",
        "lastCommitSha": HEAD, "bundleUri": format!("s3://{BUCKET}/{}", turn_bundle(1)), "outcome": "completed"
    })
}

#[test]
fn i1339b_the_report_session_is_a_slice_that_says_report_only_and_a_1_89_0_slice_parses_unchanged()
{
    // A slice of protocol 1.89.0 parses and is written as it was, without the member.
    for (turn, slice) in [
        (1, json!({"last": false})),
        (
            2,
            json!({"last": true, "baseSha": BASE, "restoreHead": HEAD, "sessionsBefore": 1}),
        ),
    ] {
        let req: DirectInvocationRequest =
            serde_json::from_value(invocation(turn, &turn_bundle(1), slice.clone())).unwrap();
        let back = serde_json::to_value(&req).unwrap();
        assert_eq!(
            back["slice"], slice,
            "the slice of 1.89.0 is written as it was"
        );
    }
    // The report session's slice names the member, validates, and keeps it on the wire.
    let slice = json!({"last": true, "baseSha": BASE, "restoreHead": HEAD, "sessionsBefore": 1, "reportOnly": true});
    let req: DirectInvocationRequest =
        serde_json::from_value(invocation(2, &turn_bundle(1), slice)).unwrap();
    assert_eq!(validate_direct_invocation(&req), Ok(()));
    let back = serde_json::to_value(&req).unwrap();
    assert_eq!(back["slice"]["reportOnly"], json!(true), "{back}");
    assert_eq!(back["slice"]["restoreHead"], json!(HEAD), "{back}");
}

#[test]
fn i1339b_turn_complete_says_the_report_is_owed_and_a_1_89_0_body_parses_unchanged() {
    // The body of 1.89.0: no member, and it is written back without one.
    let old: TurnCompleteRequest = serde_json::from_value(turn_complete()).unwrap();
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        turn_complete(),
        "a 1.89.0 turn-complete is written as it was"
    );
    // The session owed the report: the member is there, and only then.
    let mut owed = turn_complete();
    owed["reportOwed"] = json!(true);
    let req: TurnCompleteRequest = serde_json::from_value(owed.clone()).unwrap();
    assert_eq!(serde_json::to_value(&req).unwrap(), owed);
}

fn schema(file: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas")
        .join(file);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn required(def: &Value) -> Vec<String> {
    def["required"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn i1339b_the_schemas_name_both_members_as_optional_and_the_session_cap_keeps_its_value() {
    // No limit is raised: the session cap and the report's margin and sentence keep their values.
    assert_eq!(MAX_DIRECT_TIMEOUT_S, 27_900);
    assert_eq!(harness_protocol::direct::DEADLINE_MARGIN_S, 180);
    assert_eq!(
        REPORT_SKIPPED_NO_TIME,
        "test report skipped: not enough time before the run deadline"
    );
    let runtime = schema("runtime.schema.json");
    let slice = &runtime["$defs"]["DirectSlice"];
    let only = &slice["properties"]["reportOnly"];
    assert_eq!(only["type"], json!("boolean"), "{only}");
    assert!(
        only["description"]
            .as_str()
            .unwrap_or_default()
            .contains("issue 1339"),
        "{only}"
    );
    assert!(!required(slice).contains(&"reportOnly".to_string()));
    let internal = schema("openapi-internal.json");
    let turn = &internal["components"]["schemas"]["TurnCompleteRequest"];
    let owed = &turn["properties"]["reportOwed"];
    assert!(
        owed["description"]
            .as_str()
            .unwrap_or_default()
            .contains("issue 1339"),
        "{owed}"
    );
    assert!(!required(turn).contains(&"reportOwed".to_string()));
}

#[test]
fn i1339b_the_image_row_of_1_90_0_reads_report_only_and_the_row_of_1_89_0_does_not() {
    use harness_protocol::image_rows::{row_of, unread_invocation};
    let body = invocation(
        2,
        &turn_bundle(1),
        json!({"last": true, "baseSha": BASE, "restoreHead": HEAD, "reportOnly": true}),
    );
    assert_eq!(
        unread_invocation(&body, row_of("1.89.0").unwrap()),
        vec!["slice.reportOnly".to_string()],
        "an image of 1.89.0 does not read the member, so run-session never sends it there"
    );
    let row = row_of("1.90.0").expect("the row of 1.90.0");
    assert!(unread_invocation(&body, row).is_empty());
}
