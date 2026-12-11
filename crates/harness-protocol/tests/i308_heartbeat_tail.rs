//! Issue 308 (protocol 1.84.0): the answer of `POST /internal/heartbeat` carries the optional `shardTail`, the newest stored event id of
//! the caller's own shard, so a new session's agentd raises its event id generator above it before it names its first event. Absent, the
//! answer is the text it always was, and an answer of an older worker-api reads as before.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::HeartbeatResponse;
use serde_json::{Value, json};

const TAIL: &str = "01M9EYJH50ERGRKMC35MXKNVPN";

#[test]
fn i308_the_heartbeat_answer_keeps_the_shard_tail_member() {
    let with: HeartbeatResponse =
        serde_json::from_value(json!({"ok": true, "shardTail": TAIL})).unwrap();
    assert_eq!(
        serde_json::to_value(&with).unwrap(),
        json!({"ok": true, "shardTail": TAIL}),
        "the member survives a read and a write"
    );
}

#[test]
fn i308_an_answer_without_the_member_is_the_text_it_always_was() {
    let old: HeartbeatResponse = serde_json::from_str(r#"{"ok":true}"#).unwrap();
    assert_eq!(serde_json::to_string(&old).unwrap(), r#"{"ok":true}"#);
}

#[test]
fn i308_the_internal_contract_describes_the_optional_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let answer = &docs["openapi-internal.json"]["components"]["schemas"]["HeartbeatResponse"];
    // An optional member is written as the export writes every one (the heartbeat's own `ending` is `["boolean", "null"]`).
    assert_eq!(
        answer["properties"]["shardTail"]["type"],
        json!(["string", "null"]),
        "{answer}"
    );
    assert_eq!(
        answer["required"],
        json!(["ok"]),
        "the member is optional: {answer}"
    );
}

/// The answer as an agentd of 1.83.0 reads it: the type then had `ok` alone and no `deny_unknown_fields`, so an older agentd ignores
/// the member. A new answer must stay readable for that shape.
#[test]
fn i308_an_answer_with_the_member_is_read_by_the_shape_of_an_older_agentd() {
    #[derive(serde::Deserialize)]
    struct Before {
        ok: bool,
    }
    let new = serde_json::to_string(&HeartbeatResponse {
        ok: true,
        shard_tail: Some(TAIL.into()),
    })
    .unwrap();
    let read: Before = serde_json::from_str(&new).unwrap();
    assert!(read.ok);
    // The type itself takes members it does not know, as it always did: a worker-api of a later release may add one.
    let later: HeartbeatResponse =
        serde_json::from_value(json!({"ok": true, "shardTail": TAIL, "later": 1})).unwrap();
    assert_eq!(later.shard_tail.as_deref(), Some(TAIL));
}
