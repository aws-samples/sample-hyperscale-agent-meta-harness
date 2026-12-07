//! Issue 1082: `prepare` passes the request's `readRepos` into the repo-gateway's stage payload as it is, and leaves the member out when the
//! request names none. The gateway parses exactly this payload.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::{GatewayRequest, StageRequest};
use harness_protocol::direct::ReadRepo;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn prepare(mem: &Mem) -> Value {
    let op: Op = serde_json::from_value(json!({"op": "prepare", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn list() -> Value {
    json!([{"repo": "cc:hamh-e2e-product"}, {"repo": "cc:hamh-e2e-notes", "ref": "release/5.47"}])
}

#[tokio::test]
async fn i1082_the_stage_payload_carries_the_repositories_the_run_reads() {
    let mem = Mem::default();
    mem.seed_with_members(repo_target(), "p", MODEL, json!({ "readRepos": list() }));
    let out = prepare(&mem).await;
    assert_eq!(out["stage"]["readRepos"], list());
}

#[tokio::test]
async fn i1082_a_request_without_the_member_gives_a_payload_without_it() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    let out = prepare(&mem).await;
    assert!(out["stage"].get("readRepos").is_none(), "{out}");
}

#[tokio::test]
async fn i1082_the_gateway_parses_the_payload_prepare_writes() {
    let mem = Mem::default();
    mem.seed_with_members(repo_target(), "p", MODEL, json!({ "readRepos": list() }));
    let out = prepare(&mem).await;
    let GatewayRequest::Stage(StageRequest { read_repos, .. }) =
        serde_json::from_value::<GatewayRequest>(out["stage"].clone()).unwrap()
    else {
        panic!("a stage request")
    };
    let want: Vec<ReadRepo> = serde_json::from_value(list()).unwrap();
    assert_eq!(read_repos, want);
}
