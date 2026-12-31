//! Issue 1335 (protocol 1.90.0): the tokens of a turn that is still open. A worker's plain heartbeat carries the open turn's usage so far
//! (`HeartbeatRequest.usage`), worker-api keeps the newest figure on the Turn item (`TurnItem.liveUsage`, never lower and never once the
//! turn has `usage`), the run list sums a run's figures (`RunSummary.usage`) and the cost totals mark a row that holds a run still working
//! (`CostTotal.active`). Every member is optional and left out when absent, so a body of 1.89.0 parses and is written byte for byte as
//! before, and a reader of 1.89.0 skips the members (none of the four types refuses an unknown member).
#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::HeartbeatRequest;
use harness_protocol::api::v1::{CostTotal, RunSummary};
use harness_protocol::store::TurnItem;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const RUN: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J5";
const USAGE: &str = r#"{"inputTokens":1200,"outputTokens":3400,"cacheReadInputTokens":560000,"cacheWriteInputTokens":78000}"#;

/// `body` parsed as `T` and written back.
fn again<T: Serialize + DeserializeOwned>(body: &str) -> String {
    serde_json::to_string(&serde_json::from_str::<T>(body).unwrap()).unwrap()
}

fn heartbeat_1_89() -> String {
    format!(r#"{{"runId":"{RUN}","agentId":"direct","turn":3}}"#)
}

fn turn_1_89() -> String {
    format!(
        r#"{{"runId":"{RUN}","agentId":"direct","n":2,"taskTokenCiphertext":"AQID","startedAt":"2026-12-12T14:57:00Z","rulesDigest":"d","version":4}}"#
    )
}

fn summary_1_89() -> String {
    format!(
        r#"{{"runId":"{RUN}","status":"active","phase":"green","target":{{"mode":"s3-only"}},"createdAt":"2026-12-12T14:57:00Z","ownerPrincipalArn":"arn:aws:sts::{}:assumed-role/Admin/someone"}}"#,
        harness_protocol::target::E2E_ACCOUNT
    )
}

fn cost_total_1_89() -> String {
    format!(
        r#"{{"key":"{RUN}","usage":{USAGE},"usd":4.25,"cacheWriteUsd":1.5,"cacheReadUsd":0.75}}"#
    )
}

/// `body` with `member` set to `value`, inserted before the member named `before` (the place the field takes in its type), as text.
fn with_member(body: &str, before: &str, member: &str, value: &str) -> String {
    let at = body.find(&format!(r#""{before}":"#)).unwrap();
    format!(r#"{}"{member}":{value},{}"#, &body[..at], &body[at..])
}

#[test]
fn i1335_a_1_89_0_body_of_each_type_is_written_back_byte_for_byte() {
    assert_eq!(
        again::<HeartbeatRequest>(&heartbeat_1_89()),
        heartbeat_1_89()
    );
    assert_eq!(again::<TurnItem>(&turn_1_89()), turn_1_89());
    assert_eq!(again::<RunSummary>(&summary_1_89()), summary_1_89());
    assert_eq!(again::<CostTotal>(&cost_total_1_89()), cost_total_1_89());
}

#[test]
fn i1335_the_heartbeat_keeps_the_usage_of_the_open_turn() {
    let body = format!(r#"{{"runId":"{RUN}","agentId":"direct","turn":3,"usage":{USAGE}}}"#);
    assert_eq!(again::<HeartbeatRequest>(&body), body);
    let v: Value = serde_json::from_str(&again::<HeartbeatRequest>(&body)).unwrap();
    assert_eq!(v["usage"]["cacheReadInputTokens"], 560_000);
    // The notice of an end and the usage are two members; the notice is written before the usage.
    let ending = format!(r#"{{"runId":"{RUN}","agentId":"direct","turn":3,"ending":true}}"#);
    assert_eq!(again::<HeartbeatRequest>(&ending), ending);
}

#[test]
fn i1335_the_turn_item_keeps_its_live_usage() {
    let body = with_member(&turn_1_89(), "rulesDigest", "liveUsage", USAGE);
    let back = again::<TurnItem>(&body);
    let v: Value = serde_json::from_str(&back).unwrap();
    assert_eq!(
        v["liveUsage"],
        serde_json::from_str::<Value>(USAGE).unwrap(),
        "{back}"
    );
    assert!(v.get("usage").is_none(), "{back}");
}

#[test]
fn i1335_the_run_summary_keeps_its_usage() {
    let mut v: Value = serde_json::from_str(&summary_1_89()).unwrap();
    v["usage"] = serde_json::from_str(USAGE).unwrap();
    let back: Value =
        serde_json::to_value(serde_json::from_value::<RunSummary>(v.clone()).unwrap()).unwrap();
    assert_eq!(back, v);
    assert_eq!(back["usage"]["outputTokens"], 3_400);
}

#[test]
fn i1335_a_cost_row_says_active_only_when_true() {
    let active = format!(
        "{},\"active\":true}}",
        cost_total_1_89().trim_end_matches('}')
    );
    assert_eq!(again::<CostTotal>(&active), active);
    let off = format!(
        "{},\"active\":false}}",
        cost_total_1_89().trim_end_matches('}')
    );
    assert_eq!(again::<CostTotal>(&off), cost_total_1_89());
}

#[test]
fn i1335_the_schemas_name_the_four_members() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let internal = &docs["openapi-internal.json"]["components"]["schemas"];
    assert!(
        internal["HeartbeatRequest"]["properties"]["usage"].is_object(),
        "{}",
        internal["HeartbeatRequest"]
    );
    let v1 = &docs["openapi-v1.json"]["components"]["schemas"];
    assert!(v1["RunSummary"]["properties"]["usage"].is_object());
    assert!(v1["CostTotal"]["properties"]["active"].is_object());
    let items = &docs["items.schema.json"]["$defs"];
    assert!(items["TurnItem"]["properties"]["liveUsage"].is_object());
    // None of the members is required: a body without them is a body of 1.89.0.
    for (doc, name, member) in [
        (internal, "HeartbeatRequest", "usage"),
        (v1, "RunSummary", "usage"),
        (v1, "CostTotal", "active"),
        (items, "TurnItem", "liveUsage"),
    ] {
        let required = doc[name]["required"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            !required.contains(&json!(member)),
            "{name}.{member} is required"
        );
    }
}

fn usage(n: u64) -> harness_protocol::common::Usage {
    harness_protocol::common::Usage {
        input_tokens: n,
        output_tokens: n + 1,
        cache_read_input_tokens: n + 2,
        cache_write_input_tokens: n + 3,
    }
}

/// The 1.89.0 Turn item with `members` set.
fn turn_with(members: Value) -> TurnItem {
    let mut v: Value = serde_json::from_str(&turn_1_89()).unwrap();
    for (k, x) in members.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1335_the_counted_usage_is_the_reported_usage_else_the_live_figure() {
    let live = serde_json::to_value(usage(10)).unwrap();
    let done = serde_json::to_value(usage(500)).unwrap();
    assert_eq!(turn_with(json!({})).counted_usage(), None);
    assert_eq!(
        turn_with(json!({"liveUsage": live})).counted_usage(),
        Some(usage(10))
    );
    assert_eq!(
        turn_with(json!({"usage": done})).counted_usage(),
        Some(usage(500))
    );
    // A turn with both counts what it reported at its end.
    assert_eq!(
        turn_with(json!({"usage": done, "liveUsage": live})).counted_usage(),
        Some(usage(500))
    );
}

/// Issue 894: the sums by model can hold requests that no answer reported; the turn counts them.
#[test]
fn i894_the_counted_usage_is_never_less_than_the_sums_by_model() {
    let sum = |size: &str| json!({"modelId": "m", "size": size, "usage": usage(10)});
    let sums = json!([sum("short"), sum("long")]);
    let both = usage(10).plus(usage(10));
    for (members, want) in [
        (json!({"usageByModel": sums}), both),
        (json!({"usage": usage(5), "usageByModel": sums}), both),
        (
            json!({"liveUsage": usage(50), "usageByModel": sums}),
            usage(50),
        ),
    ] {
        assert_eq!(turn_with(members).counted_usage(), Some(want));
    }
}

#[test]
fn i1335_only_a_turn_with_a_live_figure_and_no_end_is_live_open() {
    let live = serde_json::to_value(usage(10)).unwrap();
    let done = serde_json::to_value(usage(500)).unwrap();
    assert!(turn_with(json!({"liveUsage": live})).live_open());
    assert!(!turn_with(json!({})).live_open(), "no figure");
    assert!(
        !turn_with(json!({"liveUsage": live, "usage": done})).live_open(),
        "reported"
    );
    assert!(
        !turn_with(json!({"liveUsage": live, "endedAt": "2026-12-12T20:30:00Z"})).live_open(),
        "ended"
    );
    assert!(
        !turn_with(json!({"liveUsage": live, "lostAt": "2026-12-12T20:30:00Z"})).live_open(),
        "lost"
    );
}
