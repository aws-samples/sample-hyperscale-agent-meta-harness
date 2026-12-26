//! Issue 277 (protocol 1.85.0): the step to the next vendor's model after the provider's content filter blocked every model of the first.
//! The start request gains the optional `contentFilterOtherVendor` (only `false` is ever sent or stored: the user's
//! `run.content_filter_other_vendor`), and the invocation gains the optional `contentFilterChain`, the routes of the chain in order, each with
//! the ids of the routes of the failover list that the session leaves out once it is on that route's model. A worker image that predates a
//! member refuses a body that holds it, so the image table (`image_rows`) has a 1.85.0 row that reads both.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DirectInvocationRequest, MAX_DIRECT_ROUTES, validate_direct_invocation,
};
use harness_protocol::image_rows::{row_of, unread_invocation, unread_request};
use serde_json::{Value, json};

const RUN: &str = "01M4XAB0CDEFGHJKMNPQRSTVWX";
const BUCKET: &str = "hamh-direct-harness-111122223333";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({"prompt": "Count to ten.", "target": {"mode": "s3-only"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn route(id: &str) -> Value {
    json!({"id": id, "region": "us-east-1", "protocol": "converse", "contextTokens": 920_000, "maxOutputTokens": 128_000})
}

fn chain_entry(id: &str, leaves_out: &[&str]) -> Value {
    json!({"route": route(id), "leavesOut": leaves_out})
}

fn body(chain: Option<Value>) -> Value {
    let mut v = json!({
        "kind": "direct",
        "runId": RUN,
        "agentId": "direct",
        "turn": 1,
        "runtimeSessionId": format!("{RUN}-direct-g1"),
        "credentials": {
            "Version": 1,
            "AccessKeyId": "ASIA-test-0123456789",
            "SecretAccessKey": "test-secret-not-real",
            "SessionToken": "test-session-token-not-real",
            "Expiration": "2026-12-11T19:10:00Z"
        },
        "nonce": "test-nonce-not-real",
        "internalApiUrl": "https://abc.execute-api.us-east-1.amazonaws.com/direct",
        "region": "us-east-1",
        "engine": "cline",
        "model": route("us.anthropic.claude-opus-5-5"),
        "failover": [route("global.anthropic.claude-opus-5-5"), route("global.anthropic.claude-sonnet-5-5"), route("us.zai.glm-5.3")],
        "request": {
            "uri": format!("s3://{BUCKET}/runs/{RUN}/input/request.json"),
            "sha256": "9f".repeat(32)
        },
        "repo": {"kind": "s3Bundle", "uri": format!("s3://{BUCKET}/runs/{RUN}/input/repo.bundle")},
        "timeoutS": 27_900
    });
    if let Some(c) = chain {
        v["contentFilterChain"] = c;
    }
    v
}

fn with_chain(chain: Value) -> Result<DirectInvocationRequest, serde_json::Error> {
    serde_json::from_value(body(Some(chain)))
}

#[test]
fn i277v_the_protocol_is_1_92_0() {
    assert_eq!(PROTOCOL_VERSION, "1.93.0");
}

#[test]
fn i277v_a_start_request_takes_the_switch_and_a_default_request_has_no_member() {
    let off = start(json!({"contentFilterOtherVendor": false})).unwrap();
    assert_eq!(
        serde_json::to_value(&off).unwrap()["contentFilterOtherVendor"],
        false
    );
    let default = start(json!({})).unwrap();
    assert!(
        serde_json::to_value(&default)
            .unwrap()
            .get("contentFilterOtherVendor")
            .is_none()
    );
    for bad in [json!("off"), json!(0), json!({"enabled": false})] {
        assert!(
            start(json!({"contentFilterOtherVendor": bad})).is_err(),
            "a value that is no boolean is refused"
        );
    }
}

#[test]
fn i277v_an_invocation_takes_the_chain_and_one_without_it_is_the_body_of_1_84_0() {
    let chain = json!([
        chain_entry("us.openai.gpt-6.2-sol", &["us.zai.glm-5.3"]),
        chain_entry("global.openai.gpt-6.2-sol", &["us.zai.glm-5.3"])
    ]);
    let req = with_chain(chain.clone()).unwrap();
    validate_direct_invocation(&req).unwrap();
    assert_eq!(
        serde_json::to_value(&req).unwrap()["contentFilterChain"],
        chain
    );
    let plain: DirectInvocationRequest = serde_json::from_value(body(None)).unwrap();
    validate_direct_invocation(&plain).unwrap();
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("contentFilterChain")
            .is_none(),
        "an empty chain is left out of the body"
    );
    assert_eq!(serde_json::to_value(&plain).unwrap(), body(None));
    // An entry holds a route and its list and nothing else.
    assert!(
        with_chain(json!([{"route": route("us.openai.gpt-6.2-sol"), "leavesOut": [], "x": 1}]))
            .is_err()
    );
}

#[test]
fn i277v_the_chain_is_checked_before_a_session_starts() {
    let refused = |chain: Value| {
        let req = with_chain(chain).unwrap();
        validate_direct_invocation(&req)
            .expect_err("the chain breaks a rule")
            .to_string()
    };
    // A route that repeats the model or another chain route. A route of the failover list may be a chain route too: the OpenCode lists
    // hold GPT-6.2 Sol already, and the worker then has one route for both.
    assert!(refused(json!([chain_entry("us.anthropic.claude-opus-5-5", &[])])).contains("repeats"));
    let overlap = with_chain(json!([chain_entry(
        "global.anthropic.claude-sonnet-5-5",
        &[]
    )]))
    .unwrap();
    validate_direct_invocation(&overlap).unwrap();
    let twice = json!([
        chain_entry("us.openai.gpt-6.2-sol", &[]),
        chain_entry("us.openai.gpt-6.2-sol", &[])
    ]);
    assert!(refused(twice).contains("repeats"));
    // More routes than a failover list may hold.
    let many: Vec<Value> = (0..=MAX_DIRECT_ROUTES)
        .map(|i| chain_entry(&format!("us.openai.model-{i}"), &[]))
        .collect();
    assert!(refused(json!(many)).contains(&MAX_DIRECT_ROUTES.to_string()));
    // A route with a bad id, and a leavesOut with a bad id.
    let mut bad = chain_entry("us.openai.gpt-6.2-sol", &[]);
    bad["route"]["id"] = json!("us.openai gpt");
    assert!(refused(json!([bad])).contains("chain"));
    assert!(
        refused(json!([chain_entry(
            "us.openai.gpt-6.2-sol",
            &["not an id"]
        )]))
        .contains("chain")
    );
}

#[test]
fn i277v_the_image_table_has_the_1_85_0_row_that_reads_both_members() {
    let row = row_of("1.85.0").expect("the table has a row for 1.85.0");
    assert!(row.invocation.contains(&"contentFilterChain"));
    assert!(row.request.contains(&"contentFilterOtherVendor"));
    let older = row_of("1.84.0").unwrap();
    assert!(!older.invocation.contains(&"contentFilterChain"));
    assert!(!older.request.contains(&"contentFilterOtherVendor"));
    let chain = json!([chain_entry("us.openai.gpt-6.2-sol", &[])]);
    assert_eq!(
        unread_invocation(&body(Some(chain.clone())), older),
        ["contentFilterChain"]
    );
    assert!(unread_invocation(&body(Some(chain)), row).is_empty());
    let stored = json!({"prompt": "p", "contentFilterOtherVendor": false});
    assert_eq!(unread_request(&stored, older), ["contentFilterOtherVendor"]);
    assert!(unread_request(&stored, row).is_empty());
}

#[test]
fn i277v_the_contract_files_name_the_members_and_the_key() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let v1 = docs["openapi-v1.json"].to_string();
    assert!(v1.contains("contentFilterOtherVendor"));
    assert!(
        v1.contains("run.content_filter_other_vendor"),
        "the description of contentFilterOtherVendor names the key"
    );
    let runtime = docs["runtime.schema.json"].to_string();
    assert!(runtime.contains("contentFilterChain"));
    assert!(runtime.contains("leavesOut"));
}
