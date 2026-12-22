//! `POST /v1/direct/runs` with the `fetchBranches` member (issue 1193, protocol 1.80.0): branches of the run's own repository whose
//! history the session's clone gets. The one check that `ham`, the repo-gateway and the worker also call refuses a list it cannot take with
//! a 400 `invalid-fetch-branches` that names the branch and the rule, before anything is written: a branch named twice, a name that is no
//! branch name, and any branch beside an `--s3-only` or a `--new-repo` target. The list has no count of its own (issue 1479): nine branches are
//! accepted, and a list longer than a start request can hold is refused by the request's size first. A good list is stored as sent (the
//! repo-gateway asks the repository for each branch when it stages the run), and a request without the member is stored without it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const REPO: &str = "cc:hamh-e2e-app";

fn body(target: Value, branches: Option<Value>) -> Value {
    let mut b = json!({
        "prompt": "Merge the feature branch into the work",
        "target": target,
        "model": SONNET,
        "rules": []
    });
    if let Some(list) = branches {
        b["fetchBranches"] = list;
    }
    b
}

fn repo() -> Value {
    json!({"mode": "repo", "repo": REPO})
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

fn nine() -> Value {
    json!((1..=9).map(|i| format!("feature/f{i}")).collect::<Vec<_>>())
}

#[tokio::test]
async fn i1193_a_list_the_check_refuses_is_refused_and_nothing_is_written() {
    for (i, (target, branches, words)) in [
        (
            repo(),
            json!(["feature", "main", "feature"]),
            "--fetch-branch names feature twice; a run fetches each branch once".to_string(),
        ),
        (
            repo(),
            json!(["main", "a..b"]),
            "--fetch-branch a..b: \"a..b\" is not a branch name".to_string(),
        ),
        (
            json!({"mode": "s3-only"}),
            json!(["feature"]),
            "--fetch-branch brings in a branch of the run's own repository; an --s3-only run has none (use --repo cc:<name>)".to_string(),
        ),
        (
            json!({"mode": "new-repo", "repo": "cc:hamh-e2e-new-20261207"}),
            json!(["feature"]),
            "--fetch-branch brings in a branch of the run's own repository; a --new-repo run has none yet (use --repo cc:<name>)".to_string(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let w = World::new();
        w.allow(REPO);
        let (status, v) = start(&w, &format!("k-{i}"), &body(target, Some(branches))).await;
        assert_eq!(status, 400, "{v}");
        assert_eq!(v["code"], "invalid-fetch-branches", "{v}");
        assert_eq!(v["message"].as_str().unwrap(), words, "{v}");
        untouched(&w);
    }
    // Issue 1479: nine branches are no refusal.
    let w = World::new();
    w.allow(REPO);
    let (status, v) = start(&w, "k-nine", &body(repo(), Some(nine()))).await;
    assert_eq!(status, 201, "{v}");
}

#[tokio::test]
async fn i1193_a_good_list_is_stored_as_sent_and_a_request_without_it_is_stored_without_it() {
    let w = World::new();
    w.allow(REPO);
    let list = json!(["feature/login", "refs/heads/release/5.59"]);
    let (status, v) = start(&w, "k-good", &body(repo(), Some(list))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert_eq!(
        stored(&w, run_id).fetch_branches,
        vec![
            "feature/login".to_string(),
            "refs/heads/release/5.59".to_string()
        ]
    );

    let w = World::new();
    w.allow(REPO);
    let (status, v) = start(&w, "k-none", &body(repo(), None)).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert!(stored(&w, run_id).fetch_branches.is_empty());
    let text = {
        let g = w.objects.lock().unwrap();
        String::from_utf8_lossy(&g[&s3::request_key(run_id)]).to_string()
    };
    assert!(!text.contains("fetchBranches"), "{text}");
}
