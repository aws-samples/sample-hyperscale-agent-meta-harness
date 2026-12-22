//! Issue 1193: `prepare` passes the request's `fetchBranches` on to the repo-gateway's stage step, and leaves the payload as it was when the
//! request names none. The gateway parses exactly this payload. Issue 1479: the names go in the object `runs/<run>/input/fetch-branches.json`
//! as the request holds them, and the payload carries their count and the object's SHA-256 (`i1479_prepare_fetch_list.rs`).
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
    let body: Value = serde_json::from_slice(
        &mem.blob(&harness_protocol::store::s3::fetch_branches_key(RUN))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["fetchBranches"], list());
    assert_eq!(out["stage"]["fetchBranchCount"], 2);
    assert!(out["stage"].get("fetchBranches").is_none(), "{out}");
}

#[tokio::test]
async fn i1193_a_request_without_the_member_gives_a_payload_without_it() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    let out = prepare(&mem).await;
    assert!(out["stage"].get("fetchBranches").is_none(), "{out}");
    assert!(out["stage"].get("fetchBranchCount").is_none(), "{out}");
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
    // Issue 1479: no inline names; the gateway reads them from the object by count and digest.
    assert!(fetch_branches.is_empty());
    assert_eq!(out["stage"]["fetchBranchCount"], 2);
}
