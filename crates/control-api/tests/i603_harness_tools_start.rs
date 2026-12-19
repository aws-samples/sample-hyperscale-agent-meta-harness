//! Issue 603: `POST /v1/direct/runs` with the Cline engine key `harness_tools.enabled` in `engineConfig`. `false` is accepted and stored as
//! sent; `true` is refused with 400 `invalid-engine-config`, the words of the one shared check, which name the key and never the value, and
//! nothing is stored. On the second engine the key is unknown.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{EngineConfig, check_engine_config};
use serde_json::{Value, json};

const KEY: &str = "harness_tools.enabled";

fn body(member: Value) -> Value {
    json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": [],
        "engineConfig": member
    })
}

fn member(engine: &str, value: Value) -> Value {
    json!({"engine": engine, "schema": 1, "settings": {"harness_tools": {"enabled": value}}})
}

async fn start(w: &World, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), "k-603".into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn stored_request(w: &World) -> Value {
    let objects = w.objects.lock().unwrap();
    let (_, bytes) = objects
        .iter()
        .find(|(k, _)| k.ends_with("input/request.json"))
        .expect("the stored request");
    serde_json::from_slice(bytes).unwrap()
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert!(w.objects.lock().unwrap().is_empty(), "no object was stored");
}

#[tokio::test]
async fn i603_a_start_with_harness_tools_false_is_accepted_and_stored_as_sent() {
    let w = World::new();
    let m = member("cline", json!(false));
    let (status, v) = start(&w, &body(m.clone())).await;
    assert_eq!(status, 201, "{v}");
    let stored = stored_request(&w);
    assert_eq!(stored["engineConfig"], m, "{stored}");
    let typed: StartDirectRunRequest = serde_json::from_value(stored).unwrap();
    let cfg = typed.engine_config.unwrap();
    check_engine_config(&cfg).unwrap();
    assert_eq!(cfg.get(KEY), Some(&json!(false)));
}

#[tokio::test]
async fn i603_true_is_400_invalid_engine_config_names_the_key_and_stores_nothing() {
    let w = World::new();
    let m = member("cline", json!(true));
    let (status, v) = start(&w, &body(m.clone())).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "invalid-engine-config", "{v}");
    assert_eq!(v["key"], KEY, "{v}");
    assert_eq!(v["problem"], "out_of_range", "{v}");
    let cfg: EngineConfig = serde_json::from_value(m).unwrap();
    let expected = check_engine_config(&cfg).unwrap_err();
    assert_eq!(v["message"], expected.to_string(), "{v}");
    // The answer names the key and never the value the user sent.
    let text = v.to_string();
    assert!(!text.contains("true"), "{text}");
    untouched(&w);
}

#[tokio::test]
async fn i603_another_type_is_400_bad_type_and_the_key_is_unknown_on_the_second_engine() {
    for bad in [json!("false"), json!(0), json!(null)] {
        let w = World::new();
        let (status, v) = start(&w, &body(member("cline", bad.clone()))).await;
        assert_eq!(status, 400, "{bad}: {v}");
        assert_eq!(v["code"], "invalid-engine-config", "{bad}: {v}");
        assert_eq!(v["problem"], "bad_type", "{bad}: {v}");
        untouched(&w);
    }
    let w = World::new();
    let mut b = body(member("opencode", json!(false)));
    b["engine"] = json!("opencode");
    b["model"] = json!("us.openai.gpt-6.1-sol");
    let (status, v) = start(&w, &b).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["problem"], "unknown_key", "{v}");
    untouched(&w);
}
