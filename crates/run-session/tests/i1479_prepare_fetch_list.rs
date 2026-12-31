//! Issue 1479: the branches of `fetchBranches` leave the run machine's state. For a request that names branches, `prepare` writes the list as
//! `runs/<run>/input/fetch-branches.json` (`{"fetchBranches":[...]}`, the request's order, compact) and the repo-gateway's stage payload carries
//! `fetchBranchCount` and `fetchBranchesSha256` (the SHA-256 of that body) in place of the names, so no branch name is in prepare's result. A
//! request without branches writes no object and gets the payload of the base, byte for byte.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const KEY: &str = "runs/01M4X3Q7R9S0V1W2X3Y4Z5A6B7/input/fetch-branches.json";

/// The stage payload of a repository run without branches, as the base wrote it (captured once from prepare at the base commit), with the
/// question whether the work is Rust.
const BASE_STAGE: &str = r#"{"operation":"stage","runId":"01M4X3Q7R9S0V1W2X3Y4Z5A6B7","target":"cc:hamh-e2e-python-calc","containerSignals":["rust-repository","default","rust-repository"]}"#;

async fn prepare(mem: &Mem) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(json!({"op": "prepare", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await
}

fn eighteen() -> Vec<String> {
    (1..=18)
        .map(|i| {
            if i % 3 == 0 {
                format!("refs/heads/base/pkg-{i:02}")
            } else {
                format!("base/pkg-{i:02}")
            }
        })
        .collect()
}

fn seeded(list: &[String]) -> Mem {
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "Check the kit against each base",
        MODEL,
        json!({ "fetchBranches": list }),
    );
    mem
}

#[tokio::test]
async fn i1479_prepare_writes_the_list_as_an_object_and_the_payload_carries_its_count_and_digest() {
    let list = eighteen();
    let mem = seeded(&list);
    let out = prepare(&mem).await.unwrap();
    let body = mem.blob(KEY).expect("the list object");
    assert_eq!(
        body,
        serde_json::to_vec(&json!({ "fetchBranches": list })).unwrap()
    );
    assert_eq!(
        String::from_utf8(body.clone()).unwrap(),
        format!(
            "{{\"fetchBranches\":[{}]}}",
            list.iter()
                .map(|b| format!("\"{b}\""))
                .collect::<Vec<_>>()
                .join(",")
        )
    );
    let stage = &out["stage"];
    assert_eq!(stage["fetchBranchCount"], 18, "{stage}");
    assert_eq!(stage["fetchBranchesSha256"], hex(&body), "{stage}");
    assert!(stage.get("fetchBranches").is_none(), "{stage}");
    // The gateway parses the payload as its stage request.
    assert!(matches!(
        serde_json::from_value::<GatewayRequest>(stage.clone()).unwrap(),
        GatewayRequest::Stage(_)
    ));
    // No branch name anywhere in what prepare answers, which the run machine keeps in its state.
    let text = out.to_string();
    for b in &list {
        let short = b.trim_start_matches("refs/heads/");
        assert!(!text.contains(short), "{short} in {text}");
    }
}

#[tokio::test]
async fn i1479_prepare_run_again_writes_the_same_bytes_and_the_same_payload() {
    let list = eighteen();
    let mem = seeded(&list);
    let first = prepare(&mem).await.unwrap();
    let body = mem.blob(KEY).unwrap();
    let again = prepare(&mem).await.unwrap();
    assert_eq!(mem.blob(KEY).unwrap(), body);
    assert_eq!(first["stage"], again["stage"]);
}

#[tokio::test]
async fn i1479_a_request_without_branches_writes_no_object_and_keeps_the_base_payload() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    let out = prepare(&mem).await.unwrap();
    assert!(mem.blob(KEY).is_none());
    assert_eq!(serde_json::to_string(&out["stage"]).unwrap(), BASE_STAGE);
}

#[tokio::test]
async fn i1479_a_put_that_fails_fails_prepare() {
    let mem = seeded(&eighteen());
    mem.fail(
        "put",
        RunSessionError::Unavailable("s3 put: SlowDown".into()),
    );
    let e = prepare(&mem).await.unwrap_err();
    assert!(e.to_string().contains("SlowDown"), "{e}");
    assert!(mem.blob(KEY).is_none());
}

#[tokio::test]
async fn i1479_two_branches_go_through_the_object_too() {
    let list = vec!["feature/login".to_string(), "main".to_string()];
    let mem = seeded(&list);
    let out = prepare(&mem).await.unwrap();
    assert_eq!(out["stage"]["fetchBranchCount"], 2);
    assert_eq!(
        mem.blob(KEY).unwrap(),
        br#"{"fetchBranches":["feature/login","main"]}"#.to_vec()
    );
}
