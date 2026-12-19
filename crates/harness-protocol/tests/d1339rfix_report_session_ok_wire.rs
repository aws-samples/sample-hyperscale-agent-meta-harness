//! Review of issue 1339 (finding 2): the slice member `reportSessionOk` (protocol 1.90.0). run-session sets it on the slice of every session
//! (an engine session or the repair session after a secret-scan refusal) whose run still has time for one more session after this one's
//! planned seconds, so agentd knows that a clean-checkout test report its own time is too short for is owed to a report session, not
//! skipped. The repair session keeps `last: true` (no engine session follows it), so the signal is separate from `last`. The member is
//! optional and left off the wire when false, so the slices of protocol 1.89.0 parse and are written byte for byte as they were.

#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{DirectInvocationRequest, DirectSlice, validate_direct_invocation};
use harness_protocol::target::E2E_REGION;
use serde_json::{Value, json};

const RUN: &str = "01M9ZT3B7K2QW5XE8RJ4NC6V0B";
const BASE: &str = "cccccccccccccccccccccccccccccccccccccccc";
const HEAD: &str = "dddddddddddddddddddddddddddddddddddddddd";
const BUCKET: &str = "harness-bucket";

/// A session's invocation with `slice` as its slice member.
fn invocation(turn: u32, slice: Value) -> Value {
    let key_id = ["AS", "IA", "EXAMPLEEXAMPLE"].concat();
    json!({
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
        "repo": {"kind": "s3Bundle", "uri": format!("s3://{BUCKET}/runs/{RUN}/agents/direct/turns/1/bundle")},
        "timeoutS": 600, "snapshotEveryS": 600,
        "slice": slice
    })
}

#[test]
fn d1339rfix_the_repair_slice_says_a_report_session_fits_and_a_1_89_0_slice_parses_unchanged() {
    // The repair session's slice: the run's last session (`last: true`), with time for a report session after it.
    let repair = json!({"last": true, "baseSha": BASE, "restoreHead": HEAD, "sessionsBefore": 1,
        "secretFindings": [{"ruleId": "generic-api-key", "path": "docs/a.md", "line": 3, "commit": HEAD}],
        "reportSessionOk": true});
    let req: DirectInvocationRequest =
        serde_json::from_value(invocation(2, repair.clone())).unwrap();
    assert_eq!(validate_direct_invocation(&req), Ok(()));
    let slice = req.slice.clone().unwrap();
    assert!(slice.last, "the repair session stays the run's last");
    assert!(slice.report_session_ok, "{slice:?}");
    assert_eq!(serde_json::to_value(&req).unwrap()["slice"], repair);
    // A slice of protocol 1.89.0 (and every slice with no time for a report session after it) has no member and is written as it was.
    for old in [
        json!({"last": false}),
        json!({"last": true, "baseSha": BASE, "restoreHead": HEAD, "sessionsBefore": 1}),
    ] {
        let s: DirectSlice = serde_json::from_value(old.clone()).unwrap();
        assert!(!s.report_session_ok);
        assert_eq!(serde_json::to_value(&s).unwrap(), old);
    }
}

#[test]
fn d1339rfix_the_schema_names_report_session_ok_as_optional_and_the_image_row_of_1_90_0_reads_it() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/runtime.schema.json");
    let runtime: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let slice = &runtime["$defs"]["DirectSlice"];
    let ok = &slice["properties"]["reportSessionOk"];
    assert_eq!(ok["type"], json!("boolean"), "{ok}");
    assert!(
        ok["description"]
            .as_str()
            .unwrap_or_default()
            .contains("issue 1339"),
        "{ok}"
    );
    assert_eq!(slice["required"], json!(["last"]));
    use harness_protocol::image_rows::{row_of, unread_invocation};
    let body = invocation(1, json!({"last": false, "reportSessionOk": true}));
    assert_eq!(
        unread_invocation(&body, row_of("1.89.0").unwrap()),
        vec!["slice.reportSessionOk".to_string()],
        "an image of 1.89.0 does not read the member, so run-session never sends it there"
    );
    assert!(unread_invocation(&body, row_of("1.90.0").unwrap()).is_empty());
}
