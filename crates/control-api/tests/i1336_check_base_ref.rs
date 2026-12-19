//! Issue 1336: `--check` called a missing base branch admissible. `POST /v1/direct/runs/check` of a `cc:` target that names `baseRef` now asks
//! the repo-gateway whether the branch exists (its read-only operation `base-exists`), only after the target's and the reads' reasons came out
//! empty, so the answer says nothing about a repository the caller may not run on. A held start whose `--after` run X targets the same `cc:`
//! repository and names `harness/X` is admissible with no call: that run creates the branch. A missing branch is one `base-ref` reason with
//! the gateway's sentence; a client that does not send the query word `baseRef=1` gets 409 `base-ref-needs-update` in place of an answer it
//! cannot read; a read that fails is 503 `base-ref-unread`. The check writes nothing.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; its `base_exists` answers from
//! `branches` (a repository not named there holds `main` only).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request, run_item};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const REPO: &str = "cc:hamh-e2e-hamh";
const OTHER: &str = "cc:hamh-e2e-other";
/// A run of the caller that a held start waits for.
const AFTER: &str = "01K6A0000000000000000000A1";

fn body(repo: &str, base: Option<&str>, after: Option<&str>) -> Value {
    let mut b = json!({
        "prompt": "Build the backlog item",
        "target": {"mode": "repo", "repo": repo},
        "model": SONNET,
        "rules": []
    });
    if let Some(base) = base {
        b["baseRef"] = json!(base);
    }
    if let Some(after) = after {
        b["startWhen"] = json!({"afterRun": after});
    }
    b
}

/// The check as the new `ham` sends it: with the query word `baseRef=1`.
async fn check(w: &World, b: &Value) -> (u16, Value) {
    check_with(w, b, &[("baseRef", "1")]).await
}

async fn check_with(w: &World, b: &Value, query: &[(&str, &str)]) -> (u16, Value) {
    let (out, _) = control_api::handler::handle_logged(
        request(ME, "POST", "/v1/direct/runs/check", query, &b.to_string()),
        &deps(w),
    )
    .await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn rules(v: &Value) -> Vec<String> {
    v["reasons"]
        .as_array()
        .unwrap_or_else(|| panic!("no reasons in {v}"))
        .iter()
        .map(|r| r["rule"].as_str().unwrap().to_string())
        .collect()
}

fn world() -> World {
    let w = World::new();
    w.allow(REPO);
    w.allow(OTHER);
    w
}

fn wrote_nothing(w: &World) {
    assert_eq!(w.count("create_run"), 0, "no run written");
    assert_eq!(w.count("blob_put"), 0, "no object");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
    assert!(w.held.lock().unwrap().is_empty(), "no hold");
}

fn after_run(w: &World, repo: &str) {
    w.add_run(run_item(
        AFTER,
        ME,
        "active",
        "2026-12-16T10:00:00Z",
        json!({"mode": "repo", "repo": repo}),
    ));
}

#[tokio::test]
async fn i1336_a_missing_base_without_after_is_one_base_ref_reason_with_the_gateways_sentence() {
    let w = world();
    let (status, v) = check(&w, &body(REPO, Some("release/2"), None)).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], false, "{v}");
    assert_eq!(rules(&v), vec!["base-ref"], "{v}");
    assert_eq!(
        v["reasons"][0]["message"],
        "baseRef refs/heads/release/2 does not exist in cc:hamh-e2e-hamh",
        "{v}"
    );
    assert_eq!(w.count("base_exists"), 1);
    wrote_nothing(&w);
}

#[tokio::test]
async fn i1336_an_existing_base_is_admissible() {
    let w = world();
    w.branches.lock().unwrap().insert(
        "hamh-e2e-hamh".into(),
        vec!["main".into(), "release/2".into()],
    );
    let (status, v) = check(&w, &body(REPO, Some("release/2"), None)).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], true, "{v}");
    assert!(rules(&v).is_empty(), "{v}");
    assert_eq!(w.count("base_exists"), 1);
    wrote_nothing(&w);
}

#[tokio::test]
async fn i1336_the_branch_of_the_after_run_on_the_same_repository_is_admissible_and_calls_no_gateway()
 {
    let w = world();
    after_run(&w, REPO);
    let b = body(REPO, Some(&format!("harness/{AFTER}")), Some(AFTER));
    let (status, v) = check(&w, &b).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], true, "{v}");
    assert_eq!(
        w.count("base_exists"),
        0,
        "the after run creates the branch"
    );
    wrote_nothing(&w);
}

#[tokio::test]
async fn i1336_the_branch_of_an_after_run_on_another_repository_is_read_and_its_absence_is_the_reason()
 {
    let w = world();
    after_run(&w, OTHER);
    let b = body(REPO, Some(&format!("harness/{AFTER}")), Some(AFTER));
    let (status, v) = check(&w, &b).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], false, "{v}");
    assert_eq!(rules(&v), vec!["base-ref"], "{v}");
    assert_eq!(
        v["reasons"][0]["message"],
        format!("baseRef refs/heads/harness/{AFTER} does not exist in cc:hamh-e2e-hamh"),
        "{v}"
    );
    assert_eq!(w.count("base_exists"), 1);
}

#[tokio::test]
async fn i1336_a_target_with_an_allowlist_reason_calls_no_gateway() {
    let w = World::new();
    let (status, v) = check(&w, &body(REPO, Some("release/2"), None)).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(rules(&v), vec!["allowlist"], "{v}");
    assert_eq!(
        w.count("base_exists"),
        0,
        "no read of a repository the caller may not run on"
    );
}

#[tokio::test]
async fn i1336_a_check_without_the_query_word_and_a_missing_base_is_answered_409() {
    let w = world();
    let (status, v) = check_with(&w, &body(REPO, Some("release/2"), None), &[]).await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(v["code"], "base-ref-needs-update", "{v}");
    assert_eq!(
        v["message"],
        harness_protocol::api::v1::CHECK_BASE_NEEDS_UPDATE,
        "{v}"
    );
    wrote_nothing(&w);
    // An existing base answers an older client as before.
    let (status, v) = check_with(&w, &body(REPO, Some("main"), None), &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], true, "{v}");
}

#[tokio::test]
async fn i1336_a_read_of_the_base_that_fails_is_503_and_writes_nothing() {
    let w = world();
    w.base_read_down.store(true, Ordering::SeqCst);
    let (status, v) = check(&w, &body(REPO, Some("release/2"), None)).await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(v["code"], "base-ref-unread", "{v}");
    assert!(!v["message"].as_str().unwrap().is_empty(), "{v}");
    wrote_nothing(&w);
}

#[tokio::test]
async fn i1336_a_check_that_names_no_base_or_no_cc_target_reads_no_base() {
    let w = world();
    let (status, v) = check(&w, &body(REPO, None, None)).await;
    assert_eq!((status, v["admissible"].clone()), (200, json!(true)), "{v}");
    let mut s3 = body(REPO, None, None);
    s3["target"] = json!({"mode": "s3-only"});
    let (status, v) = check(&w, &s3).await;
    assert_eq!((status, v["admissible"].clone()), (200, json!(true)), "{v}");
    assert_eq!(w.count("base_exists"), 0);
}

/// The base of a follow-up is not read: it starts from the head the earlier run delivered, whatever has become of the branch.
#[tokio::test]
async fn int_p190_566fix_a_follow_up_reads_no_base() {
    let w = world();
    let mut follow = body(REPO, Some("release/2"), None);
    follow["continueFrom"] = json!({"runId": AFTER});
    let _ = check(&w, &follow).await;
    assert_eq!(w.count("base_exists"), 0, "a follow-up reads no base");
}
