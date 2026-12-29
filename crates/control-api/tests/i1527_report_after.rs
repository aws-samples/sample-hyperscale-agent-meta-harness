//! Issue 1527: a start may ask for the delivery before the clean-checkout test report with the query word `reportAfter=1`. The Run item keeps the
//! choice, a retry and a resume carry it to the new run, and every other start writes the item it always wrote.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, agent_item, deps, request};
use harness_protocol::direct::{REPORT_AFTER_ON, REPORT_AFTER_QUERY};
use harness_protocol::store::s3;
use serde_json::{Value, json};

async fn post(w: &World, path: &str, query: &[(&str, &str)], body: &Value) -> String {
    let mut r = request(ME, "POST", path, query, &body.to_string());
    let key = format!("k-{}", w.runs.lock().unwrap().len());
    r.headers.insert("idempotency-key".into(), key);
    let out = control_api::handler::handle(r, &deps(w)).await;
    assert_eq!(out.status, 201, "{}", out.body);
    let v: Value = serde_json::from_str(&out.body).unwrap();
    v["runId"].as_str().unwrap().to_string()
}

async fn start(w: &World, query: &[(&str, &str)]) -> String {
    let body = json!({"prompt": "Repair the parser", "target": {"mode": "s3-only"}, "model": SONNET, "rules": []});
    post(w, "/v1/direct/runs", query, &body).await
}

/// The member of the Run item as it is stored.
fn stored(w: &World, id: &str) -> Option<Value> {
    let item = serde_json::to_value(&w.runs.lock().unwrap()[id]).unwrap();
    item.get("reportAfter").cloned()
}

#[tokio::test]
async fn i1527_only_the_word_of_the_start_sets_the_choice() {
    let w = World::new();
    let on = start(&w, &[(REPORT_AFTER_QUERY, REPORT_AFTER_ON)]).await;
    assert_eq!(stored(&w, &on), Some(json!(true)));
    for query in [
        &[][..],
        &[(REPORT_AFTER_QUERY, "0")],
        &[(REPORT_AFTER_QUERY, "")],
    ] {
        let off = start(&w, query).await;
        assert_eq!(stored(&w, &off), None, "{query:?}");
    }
    // The request, which older parts of the stage read, is the same either way.
    let objects = w.objects.lock().unwrap();
    let requests: Vec<&Vec<u8>> = w
        .runs
        .lock()
        .unwrap()
        .keys()
        .map(|id| &objects[&s3::request_key(id)])
        .collect();
    assert!(requests.windows(2).all(|p| p[0] == p[1]));
}

#[tokio::test]
async fn i1527_a_retry_and_a_resume_keep_the_choice_of_the_run_they_go_on_from() {
    let w = World::new();
    for (query, want) in [
        (
            &[(REPORT_AFTER_QUERY, REPORT_AFTER_ON)][..],
            Some(json!(true)),
        ),
        (&[], None),
    ] {
        for (route, status) in [("retry", "blocked"), ("resume", "stalled")] {
            let id = start(&w, query).await;
            w.runs.lock().unwrap().get_mut(&id).unwrap().status =
                serde_json::from_value(json!(status)).unwrap();
            let head = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
            let mut bundle =
                format!("# v2 git bundle\n{head} refs/heads/harness/{id}\n\nPACK").into_bytes();
            bundle.extend([7u8; 3000]);
            w.put_object(&s3::verified_bundle_key(&id), bundle);
            let new = post(&w, &format!("/v1/runs/{id}/{route}"), &[], &json!({})).await;
            assert_ne!(new, id);
            assert_eq!(stored(&w, &new), want, "{route}");
        }
    }
}

/// A cancel of a delivered run whose report still runs is refused as for every delivered run, and records nothing: a recorded cancel would keep
/// the runs that wait for this one from starting.
#[tokio::test]
async fn i1527_a_cancel_after_the_delivery_is_refused_and_records_nothing() {
    let w = World::new();
    let id = start(&w, &[(REPORT_AFTER_QUERY, REPORT_AFTER_ON)]).await;
    w.runs.lock().unwrap().get_mut(&id).unwrap().status =
        serde_json::from_value(json!("complete")).unwrap();
    let mut agent = agent_item(&id, SONNET, "running");
    agent.report_open = true;
    w.agents.lock().unwrap().push(agent);
    let r = request(ME, "POST", &format!("/v1/runs/{id}/cancel"), &[], "");
    let out = control_api::handler::handle(r, &deps(&w)).await;
    assert_eq!(out.status, 409, "{}", out.body);
    assert!(out.body.contains("run-finished"), "{}", out.body);
    assert_eq!(w.runs.lock().unwrap()[&id].cancel_requested_at, None);
}
