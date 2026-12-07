//! `POST /v1/direct/runs` with the `memoryGuard` member: the one check (`check_memory_guard`) that `ham` and the worker
//! also call. A number outside its bounds is a 400 `invalid-memory-guard` that names the member, the number and the bounds, before
//! anything is written; nothing is moved to the nearest bound. A good member is stored as sent, so the worker reads exactly what
//! the user set, and a request without the member is stored without it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::MemoryGuardOptions;
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body(memory_guard: Option<Value>) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    });
    if let Some(m) = memory_guard {
        b["memoryGuard"] = m;
    }
    b
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

fn stored(w: &World, run_id: &str) -> StartDirectRunRequest {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
}

#[tokio::test]
async fn b1034_a_number_outside_its_bounds_is_refused_with_a_sentence_and_nothing_is_written() {
    for (member, value, sentence) in [
        (
            "floorMib",
            127,
            "memoryGuard.floorMib is 127 MiB; it must be 128 to 2048 (leaving it out means 1024)",
        ),
        (
            "floorMib",
            2_049,
            "memoryGuard.floorMib is 2049 MiB; it must be 128 to 2048 (leaving it out means 1024)",
        ),
        (
            "floorMib",
            0,
            "memoryGuard.floorMib is 0 MiB; it must be 128 to 2048 (leaving it out means 1024)",
        ),
        (
            "intervalMs",
            49,
            "memoryGuard.intervalMs is 49 ms; it must be 50 to 500 (leaving it out means 100)",
        ),
        (
            "intervalMs",
            501,
            "memoryGuard.intervalMs is 501 ms; it must be 50 to 500 (leaving it out means 100)",
        ),
    ] {
        let w = World::new();
        let (status, v) = start(&w, "k-1", &body(Some(json!({member: value})))).await;
        assert_eq!(status, 400, "{member} {value}: {v}");
        assert_eq!(v["code"], "invalid-memory-guard", "{member} {value}: {v}");
        assert_eq!(v["message"], sentence);
        untouched(&w);
    }
    // A switched-off guard with a number outside its bounds is refused too: the number would be stored.
    let w = World::new();
    let (status, v) = start(
        &w,
        "k-2",
        &body(Some(json!({"enabled": false, "intervalMs": 5}))),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("invalid-memory-guard")),
        "{v}"
    );
    untouched(&w);
}

#[tokio::test]
async fn b1034_a_member_of_the_wrong_type_or_an_unknown_member_is_a_bad_request() {
    for member in [
        json!({"floorMib": "512"}),
        json!({"floor": 512}),
        json!(true),
    ] {
        let w = World::new();
        let (status, v) = start(&w, "k-3", &body(Some(member))).await;
        assert_eq!(status, 400, "{v}");
        assert_eq!(v["code"], "bad-request", "{v}");
        untouched(&w);
    }
}

#[tokio::test]
async fn b1034_a_good_member_is_stored_as_sent_and_a_request_without_it_is_stored_without_it() {
    let w = World::new();
    let sent = json!({"enabled": false, "floorMib": 128, "intervalMs": 500});
    let (status, v) = start(&w, "k-4", &body(Some(sent))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert_eq!(
        stored(&w, run_id).memory_guard,
        Some(MemoryGuardOptions {
            enabled: Some(false),
            floor_mib: Some(128),
            interval_ms: Some(500),
        })
    );

    let w = World::new();
    let (status, v) = start(&w, "k-5", &body(Some(json!({"floorMib": 2_048})))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    let request = stored(&w, run_id);
    assert_eq!(
        request.memory_guard,
        Some(MemoryGuardOptions {
            enabled: None,
            floor_mib: Some(2_048),
            interval_ms: None,
        })
    );
    let text = {
        let g = w.objects.lock().unwrap();
        String::from_utf8_lossy(&g[&s3::request_key(run_id)]).to_string()
    };
    assert!(
        text.contains("\"memoryGuard\":{\"floorMib\":2048}"),
        "{text}"
    );

    // No member in, no member stored: the stored request of a user who keeps the defaults is the one of the release before.
    let w = World::new();
    let (status, v) = start(&w, "k-6", &body(None)).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert_eq!(stored(&w, run_id).memory_guard, None);
    let g = w.objects.lock().unwrap();
    let text = String::from_utf8_lossy(&g[&s3::request_key(run_id)]).to_string();
    assert!(!text.contains("memoryGuard"), "{text}");
}
