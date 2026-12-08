//! Issue 1193: `prepare` passes the request's `fetchBranches` into the repo-gateway's stage payload as it is, and leaves the member out when
//! the request names none. The gateway parses exactly this payload.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::{GatewayRequest, StageRequest};
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn prepare(mem: &Mem) -> Value {
    let op: Op = serde_json::from_value(json!({"op": "prepare", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn list() -> Value {
    json!(["feature/login", "refs/heads/release/5.59"])
}

#[tokio::test]
async fn i1193_the_stage_payload_carries_the_branches_to_fetch() {
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "p",
        MODEL,
        json!({ "fetchBranches": list() }),
    );
    let out = prepare(&mem).await;
    assert_eq!(out["stage"]["fetchBranches"], list());
}

#[tokio::test]
async fn i1193_a_request_without_the_member_gives_a_payload_without_it() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    let out = prepare(&mem).await;
    assert!(out["stage"].get("fetchBranches").is_none(), "{out}");
}

#[tokio::test]
async fn i1193_the_gateway_parses_the_payload_prepare_writes() {
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "p",
        MODEL,
        json!({ "fetchBranches": list() }),
    );
    let out = prepare(&mem).await;
    let GatewayRequest::Stage(StageRequest { fetch_branches, .. }) =
        serde_json::from_value::<GatewayRequest>(out["stage"].clone()).unwrap()
    else {
        panic!("a stage request")
    };
    assert_eq!(
        fetch_branches,
        vec![
            "feature/login".to_string(),
            "refs/heads/release/5.59".to_string()
        ]
    );
}
