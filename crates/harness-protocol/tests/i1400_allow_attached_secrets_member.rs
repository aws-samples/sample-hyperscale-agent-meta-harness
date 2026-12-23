//! Issue 1400 (protocol 1.90.0): the start member `allowAttachedSecrets`. Before the engine starts, agentd scans the files of `attachments`
//! and `uploads` with the delivery's scanner and rules; a finding ends the run before any model call unless the request holds
//! `allowAttachedSecrets: true` (`ham ... --allow-attached-secrets`). The member is optional and left out when false, so a request without it
//! is byte for byte one of 1.89.0. A worker image of 1.89.0 does not read the member, so the image row of 1.90.0 reads it and the row of
//! 1.89.0 reports it unread.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::image_rows::{row_of, this_build, unread_request};
use serde_json::{Value, json};

/// A body of protocol 1.89.0 as `ham` sends it: an attachment, no member of 1.90.0, members in the order the type writes them.
const BODY_1_89: &str = r#"{"prompt":"Add percent_change(a, b) with tests","target":{"mode":"repo","repo":"cc:hamh-e2e-app"},"baseRef":"main","model":"global.anthropic.claude-sonnet-5-5","rules":[],"thirdParty":"allow","attachments":[{"name":"notes.md","sha256":"f63e34a034f19a24438f2d74b242bc96682abd843ecc4ea63fefed4006d860a3","size":6,"content":"a note"}]}"#;

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v: Value = serde_json::from_str(BODY_1_89).unwrap();
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

#[test]
fn i1400_a_1_89_0_body_round_trips_byte_for_byte_and_the_member_is_read_and_written_back() {
    let plain: StartDirectRunRequest = serde_json::from_str(BODY_1_89).unwrap();
    assert_eq!(
        serde_json::to_string(&plain).unwrap(),
        BODY_1_89,
        "a body of 1.89.0 is written back byte for byte"
    );
    let allowed = start(json!({"allowAttachedSecrets": true}))
        .expect("TRIGGER: the start request takes allowAttachedSecrets");
    let back = serde_json::to_value(&allowed).unwrap();
    assert_eq!(back["allowAttachedSecrets"], json!(true), "{back}");
}

#[test]
fn i1400_the_member_is_left_out_when_false_and_false_reads_as_absent() {
    let off = start(json!({"allowAttachedSecrets": false}))
        .expect("TRIGGER: the start request takes allowAttachedSecrets");
    assert_eq!(serde_json::to_string(&off).unwrap(), BODY_1_89);
    let on = start(json!({"allowAttachedSecrets": true})).unwrap();
    let wire = serde_json::to_string(&on).unwrap();
    assert_eq!(
        wire.matches("\"allowAttachedSecrets\":true").count(),
        1,
        "{wire}"
    );
    assert!(!wire.contains("allow_attached_secrets"), "{wire}");
}

#[test]
fn i1400_the_image_row_of_1_90_0_reads_the_member_and_the_row_of_1_89_0_reports_it_unread() {
    let stored = serde_json::to_value(
        start(json!({"allowAttachedSecrets": true}))
            .expect("TRIGGER: the start request takes allowAttachedSecrets"),
    )
    .unwrap();
    assert_eq!(this_build().protocol, "1.92.0");
    assert!(
        unread_request(&stored, this_build()).is_empty(),
        "{:?}",
        unread_request(&stored, this_build())
    );
    let older = row_of("1.89.0").unwrap();
    assert!(
        unread_request(&stored, older)
            .iter()
            .any(|m| m.contains("allowAttachedSecrets")),
        "{:?}",
        unread_request(&stored, older)
    );
}

#[test]
fn i1400_the_schema_names_the_member_and_the_issue() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.92.0");
    let start = &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"];
    let text = start["properties"]["allowAttachedSecrets"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("1.90.0") && text.contains("issue 1400"),
        "{}",
        start["properties"]
    );
}
