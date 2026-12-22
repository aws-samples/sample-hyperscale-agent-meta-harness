//! Issue 1479: `POST /v1/direct/runs` takes every branch a run needs in `fetchBranches`. A start with 9 or with 18 branches is accepted (no
//! 400 `invalid-fetch-branches`, which a list of more than 8 got before) and the stored request holds them in the order sent.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const REPO: &str = "cc:hamh-e2e-app";

fn body(branches: &[String]) -> Value {
    json!({
        "prompt": "Check the kit against the base of each package",
        "target": {"mode": "repo", "repo": REPO},
        "model": SONNET,
        "rules": [],
        "fetchBranches": branches,
    })
}

#[tokio::test]
async fn i1479_a_start_with_nine_or_eighteen_branches_is_stored_with_all_of_them_in_order() {
    for n in [9usize, 18] {
        let list: Vec<String> = (1..=n).map(|i| format!("base/pkg-{i:02}")).collect();
        let w = World::new();
        w.allow(REPO);
        let mut r = request(ME, "POST", "/v1/direct/runs", &[], &body(&list).to_string());
        r.headers.insert("idempotency-key".into(), format!("k-{n}"));
        let out = control_api::handler::handle(r, &deps(&w)).await;
        let v: Value = serde_json::from_str(&out.body).unwrap_or(Value::Null);
        assert_eq!(out.status, 201, "{n}: {v}");
        assert_ne!(v["code"], "invalid-fetch-branches", "{v}");
        let run_id = v["runId"].as_str().unwrap();
        let stored: StartDirectRunRequest = {
            let g = w.objects.lock().unwrap();
            serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
        };
        assert_eq!(stored.fetch_branches, list, "{n}");
    }
}
