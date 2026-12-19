//! Issue 54 (protocol 1.90.0): a download link did not say when the credentials it was signed with expire. `DownloadUrlResponse` gains
//! the optional `credentialExpiresAt` (RFC 3339 UTC), left out when the signing credentials report no expiry, so an answer of 1.89.0
//! reads and writes back byte for byte.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::DownloadUrlResponse;
use serde_json::{Value, json};

#[test]
fn i54_an_answer_of_1_89_0_reads_and_writes_back_byte_for_byte() {
    let old = json!({"url": "https://b.s3.us-west-2.amazonaws.com/runs/R/deliverable/a.zip?X-Amz-Signature=0", "expiresAt": "2026-12-16T10:15:00Z"});
    let r: DownloadUrlResponse = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(r.credential_expires_at, None);
    assert_eq!(serde_json::to_value(&r).unwrap(), old);
}

#[test]
fn i54_the_answer_carries_the_expiry_of_the_signing_credentials() {
    let new = json!({"url": "https://b.s3.us-west-2.amazonaws.com/runs/R/deliverable/a.zip?X-Amz-Signature=0",
        "expiresAt": "2026-12-16T10:15:00Z", "credentialExpiresAt": "2026-12-16T10:55:00Z"});
    let r: DownloadUrlResponse =
        serde_json::from_value(new.clone()).expect("TRIGGER: the answer takes credentialExpiresAt");
    assert_eq!(
        r.credential_expires_at.as_deref(),
        Some("2026-12-16T10:55:00Z")
    );
    assert_eq!(serde_json::to_value(&r).unwrap(), new);
}

#[test]
fn i54_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let answer = &docs["openapi-v1.json"]["components"]["schemas"]["DownloadUrlResponse"];
    let member = &answer["properties"]["credentialExpiresAt"];
    assert_eq!(member["type"], json!(["string", "null"]), "{answer}");
    let text = member["description"].as_str().unwrap_or_default();
    assert!(
        text.contains("1.90.0") && text.contains("issue 54"),
        "{text}"
    );
    assert!(
        !answer["required"]
            .as_array()
            .unwrap()
            .contains(&json!("credentialExpiresAt"))
    );
}
