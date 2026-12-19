//! Issue 1413 (protocol 1.90.0): the answer about a run, `GET /v1/runs/{runId}`, and the run list, `GET /v1/runs`, carry `deliveryProblem`
//! from the Run item, the member finalize writes for a run whose push-pr failed. A run without it answers as before: no member.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, at, deps, request, run_item, ulid};
use harness_protocol::store::RunItem;
use serde_json::{Value, json};

fn problem(n: u64) -> Value {
    json!({"step": "pull-request", "reason": "unavailable: CodeCommit CreatePullRequest: ThrottlingException: Rate exceeded",
           "pushedBranch": format!("harness/{}", ulid(n))})
}

fn stored(n: u64, with: Option<Value>) -> RunItem {
    let plain = run_item(
        &ulid(n),
        ME,
        "complete",
        &at(n),
        json!({"mode": "repo", "repo": "cc:hamh-e2e-app"}),
    );
    let mut v = serde_json::to_value(plain).unwrap();
    if let Some(p) = with {
        v["deliveryProblem"] = p;
    }
    serde_json::from_value(v).unwrap()
}

async fn read(w: &World, path: &str) -> Value {
    let out = control_api::handler::handle(request(ME, "GET", path, &[], ""), &deps(w)).await;
    assert_eq!(out.status, 200, "{path}: {}", out.body);
    serde_json::from_str(&out.body).unwrap()
}

#[tokio::test]
async fn i1413_the_run_and_the_list_carry_the_member_from_the_run_item() {
    let w = World::new();
    w.add_run(stored(1, Some(problem(1))));
    let one = read(&w, &format!("/v1/runs/{}", ulid(1))).await;
    assert_eq!(one["summary"]["deliveryProblem"], problem(1), "{one}");
    let list = read(&w, "/v1/runs").await;
    assert_eq!(list["runs"][0]["deliveryProblem"], problem(1), "{list}");
}

#[tokio::test]
async fn i1413_a_run_without_the_member_answers_without_it() {
    let w = World::new();
    w.add_run(stored(2, None));
    let one = read(&w, &format!("/v1/runs/{}", ulid(2))).await;
    assert!(one["summary"].get("deliveryProblem").is_none(), "{one}");
    let list = read(&w, "/v1/runs").await;
    assert!(list["runs"][0].get("deliveryProblem").is_none(), "{list}");
}
