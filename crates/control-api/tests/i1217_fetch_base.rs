//! Issue 1217: `POST /v1/direct/runs` refuses a `fetchBranches` item that nests with the run's base branch with 400
//! `invalid-fetch-branches` and one sentence that names both branches, before anything is written: the session's clone holds the base as
//! `refs/remotes/origin/<base>` and git cannot hold a branch inside its folder beside it. The base is the request's `baseRef`, and `main` for
//! a follow-up (`continueFrom`), whose clone holds the delivered head on `main`. A request without `baseRef` starts from the repository's
//! default branch, which the repo-gateway reads when it stages the run.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use serde_json::{Value, json};

const REPO: &str = "cc:hamh-e2e-app";

fn body(base: Option<&str>, branches: &[&str]) -> Value {
    let mut b = json!({
        "prompt": "Merge the feature branch into the work",
        "target": {"mode": "repo", "repo": REPO},
        "model": SONNET,
        "rules": [],
        "fetchBranches": branches,
    });
    if let Some(base) = base {
        b["baseRef"] = json!(base);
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

const NESTS: &str = "a branch and a branch inside its folder cannot both be in the session's clone";

#[tokio::test]
async fn i1217_a_fetch_branch_that_nests_with_the_base_is_refused_and_nothing_is_written() {
    for (i, (base, branches, words)) in [
        (
            "main",
            vec!["main/x"],
            format!("--fetch-branch main/x nests with the run's base branch main; {NESTS}"),
        ),
        (
            "main/x",
            vec!["feature", "main"],
            format!("--fetch-branch main nests with the run's base branch main/x; {NESTS}"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let w = World::new();
        w.allow(REPO);
        let (status, v) = start(&w, &format!("k-{i}"), &body(Some(base), &branches)).await;
        assert_eq!(status, 400, "{v}");
        assert_eq!(v["code"], "invalid-fetch-branches", "{v}");
        assert_eq!(v["message"].as_str().unwrap(), words, "{v}");
        untouched(&w);
    }
}

#[tokio::test]
async fn i1217_a_follow_up_checks_its_branches_against_main() {
    let w = World::new();
    w.allow(REPO);
    let mut b = body(None, &["main/x"]);
    b["continueFrom"] = json!({"runId": "01K5ZQ4T8M3N6P7R9S0V1W2X3Y"});
    let (status, v) = start(&w, "k-follow", &b).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "invalid-fetch-branches", "{v}");
    assert_eq!(
        v["message"].as_str().unwrap(),
        format!("--fetch-branch main/x nests with the run's base branch main; {NESTS}"),
        "{v}"
    );
    untouched(&w);
}

#[tokio::test]
async fn i1217_the_base_itself_and_a_run_without_a_base_are_stored() {
    for (i, base) in [Some("main"), None].into_iter().enumerate() {
        let w = World::new();
        w.allow(REPO);
        let branches: &[&str] = if base.is_some() {
            &["main"]
        } else {
            &["main/x"]
        };
        let (status, v) = start(&w, &format!("k-ok-{i}"), &body(base, branches)).await;
        assert_eq!(status, 201, "{base:?}: {v}");
    }
}
