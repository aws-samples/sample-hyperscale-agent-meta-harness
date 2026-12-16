//! Issue 1357: a start whose `--read` repositories (`readRepos`) the stage does not admit is refused before the run exists, with one answer
//! that names every such repository and the command that clears it. Each `cc:` read gets the checks the target gets at the start (issue
//! 1164): the stage's repository-name rule, then the allowlist entry when the rule covers the name. Every refused read is collected and the
//! start answers one 422 `repo-not-allowed` whose message is `refused for --read: <why 1> | <why 2> | ...` in the request's order
//! (`ham_core::allowlist::refused_for_read`); a refused target comes first in the same answer. Only the idempotency claim is written, so the
//! same key after the repositories are allowed creates the run. `POST /v1/direct/runs/check` gives one reason per refusal of each read.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use control_api::repo_names::RepoNames;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const TARGET: &str = "cc:hamh-e2e-hamh";
const DEP_A: &str = "cc:hamh-e2e-dep-ddr";
const PRODUCT: &str = "cc:hamh-e2e-product";
const OUTSIDE: &str = "cc:my-lib";
const DEP_B: &str = "cc:hamh-e2e-dep-ledger";

/// The three refused reads (two off the allowlist, one outside the name rule) around one allowed read.
const FOUR: [&str; 4] = [DEP_A, PRODUCT, OUTSIDE, DEP_B];

fn off_list(repo: &str) -> String {
    format!(
        "{repo} is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow {repo}`"
    )
}

fn outside_rule() -> String {
    "cc:my-lib is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name 'my-lib,hamh-e2e-*'"
        .to_string()
}

fn body(target: Value, reads: &[&str]) -> Value {
    let reads: Vec<Value> = reads.iter().map(|r| json!({"repo": r})).collect();
    json!({
        "prompt": "Build the backlog item",
        "target": target,
        "model": SONNET,
        "rules": [],
        "readRepos": reads
    })
}

fn repo(name: &str) -> Value {
    json!({"mode": "repo", "repo": name})
}

fn s3_only() -> Value {
    json!({"mode": "s3-only"})
}

async fn send(
    w: &World,
    names: &RepoNames,
    r: control_api::handler::V1Request,
) -> (u16, Value, Vec<String>) {
    let mut d = deps(w);
    d.repo_names = names.clone();
    let (out, logs) = control_api::handler::handle_logged(r, &d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

async fn start(w: &World, names: &RepoNames, key: &str, b: &Value) -> (u16, Value, Vec<String>) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    send(w, names, r).await
}

async fn check(w: &World, names: &RepoNames, b: &Value) -> (u16, Value, Vec<String>) {
    send(
        w,
        names,
        request(ME, "POST", "/v1/direct/runs/check", &[], &b.to_string()),
    )
    .await
}

/// Only the idempotency claim exists: no Run item, goal, event, object, execution or hold.
fn only_the_claim(w: &World) {
    assert_eq!(w.idem.lock().unwrap().len(), 1, "the claim was written");
    assert!(w.runs.lock().unwrap().is_empty(), "no run record");
    assert!(w.goals.lock().unwrap().is_empty(), "no goal record");
    assert!(w.events.lock().unwrap().is_empty(), "no event");
    assert_eq!(w.count("blob_put"), 0, "no object");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
    assert!(w.held.lock().unwrap().is_empty(), "no hold");
}

fn reasons(v: &Value) -> Vec<(String, String)> {
    v["reasons"]
        .as_array()
        .unwrap_or_else(|| panic!("no reasons in {v}"))
        .iter()
        .map(|r| {
            (
                r["rule"].as_str().unwrap().to_string(),
                r["message"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn i1357_a_start_with_three_refused_reads_names_all_three_in_order_and_writes_only_the_claim()
{
    let w = World::new();
    w.allow(TARGET);
    w.allow(PRODUCT);
    let names = RepoNames::default();
    let (status, v, logs) = start(&w, &names, "k-1", &body(repo(TARGET), &FOUR)).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    let want = format!(
        "refused for --read: {} | {} | {}",
        off_list(DEP_A),
        outside_rule(),
        off_list(DEP_B)
    );
    assert_eq!(v["message"].as_str().unwrap(), want, "{v}");
    only_the_claim(&w);
    assert!(
        logs.iter()
            .any(|l| l == &format!("start refused for --read: {want}")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn i1357_the_same_key_after_the_reads_are_allowed_creates_the_run() {
    let w = World::new();
    w.allow(TARGET);
    w.allow(PRODUCT);
    let b = body(repo(TARGET), &FOUR);
    let (status, v, _) = start(&w, &RepoNames::default(), "k-1", &b).await;
    assert_eq!(status, 422, "{v}");
    // One ham-admin pass for the two off the allowlist, and the stage maintainer rule and entry for the third; then the same start again.
    w.allow(DEP_A);
    w.allow(DEP_B);
    w.allow(OUTSIDE);
    let names = RepoNames::parse("my-lib,hamh-e2e-*").unwrap();
    let (status, v, _) = start(&w, &names, "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert!(w.runs.lock().unwrap().contains_key(&run));
    assert_eq!(*w.started.lock().unwrap(), vec![run]);
}

#[tokio::test]
async fn i1357_one_refused_read_gives_the_single_sentence_of_the_gateway() {
    let w = World::new();
    let (status, v, _) = start(&w, &RepoNames::default(), "k-1", &body(s3_only(), &[DEP_A])).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    assert_eq!(
        v["message"],
        "refused for --read: cc:hamh-e2e-dep-ddr is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-dep-ddr`",
        "{v}"
    );
    only_the_claim(&w);
}

#[tokio::test]
async fn i1357_a_refused_target_and_a_refused_read_are_named_in_one_answer_target_first() {
    let w = World::new();
    let b = body(repo(TARGET), &[DEP_A]);
    let (status, v, logs) = start(&w, &RepoNames::default(), "k-1", &b).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    assert_eq!(
        v["message"].as_str().unwrap(),
        format!(
            "refused: {} | refused for --read: {}",
            off_list(TARGET),
            off_list(DEP_A)
        ),
        "{v}"
    );
    only_the_claim(&w);
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("start refused for {TARGET}: "))),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .any(|l| l.starts_with("start refused for --read: ")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn i1357_a_refused_target_with_every_read_allowed_keeps_its_own_answer() {
    let w = World::new();
    w.allow(PRODUCT);
    let b = body(repo(TARGET), &[PRODUCT]);
    let (status, v, _) = start(&w, &RepoNames::default(), "k-1", &b).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(
        v["message"].as_str().unwrap(),
        format!("refused: {}", off_list(TARGET)),
        "{v}"
    );
}

#[tokio::test]
async fn i1357_an_allowlist_read_that_fails_for_a_read_is_a_503_and_no_run_is_made() {
    let w = World::new();
    w.allow(PRODUCT);
    w.allow_down.store(true, Ordering::SeqCst);
    let b = body(s3_only(), &[PRODUCT]);
    let (status, v, _) = start(&w, &RepoNames::default(), "k-1", &b).await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(v["code"], "unavailable", "{v}");
    assert!(w.runs.lock().unwrap().is_empty(), "no run record");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
}

#[tokio::test]
async fn i1357_a_repeat_whose_run_exists_returns_it_after_a_read_entry_is_removed() {
    let w = World::new();
    w.allow(TARGET);
    w.allow(DEP_A);
    let b = body(repo(TARGET), &[DEP_A]);
    let (status, v, _) = start(&w, &RepoNames::default(), "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    w.allow.lock().unwrap().remove(DEP_A);
    let (status, v, _) = start(&w, &RepoNames::default(), "k-1", &b).await;
    assert_eq!(
        (status, v["runId"].as_str()),
        (201, Some(run.as_str())),
        "{v}"
    );
    assert_eq!(w.runs.lock().unwrap().len(), 1, "one run for one key");
}

#[tokio::test]
async fn i1357_the_check_gives_one_reason_per_refusal_of_each_read_and_writes_nothing() {
    let w = World::new();
    w.allow(TARGET);
    w.allow(PRODUCT);
    let b = body(repo(TARGET), &FOUR);
    let (status, v, logs) = check(&w, &RepoNames::default(), &b).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], false, "{v}");
    // A read outside the rule also gets its entry's reason, as a target does in the check (issue 1201).
    let read = |why: String| format!("refused for --read: {why}");
    assert_eq!(
        reasons(&v),
        vec![
            ("allowlist".to_string(), read(off_list(DEP_A))),
            ("repo-names".to_string(), read(outside_rule())),
            ("allowlist".to_string(), read(off_list(OUTSIDE))),
            ("allowlist".to_string(), read(off_list(DEP_B))),
        ],
        "{v}"
    );
    assert!(w.idem.lock().unwrap().is_empty(), "no idempotency claim");
    assert!(w.runs.lock().unwrap().is_empty(), "no run record");
    assert_eq!(w.count("blob_put"), 0, "no object");
    let line = format!(
        "start check for {TARGET}: refused: {}",
        read(off_list(DEP_A))
    );
    assert!(logs.iter().any(|l| l.starts_with(&line)), "{logs:?}");
    // Once every read is admitted, the check says admissible and the start creates the run.
    w.allow(DEP_A);
    w.allow(DEP_B);
    w.allow(OUTSIDE);
    let names = RepoNames::parse("my-lib,hamh-e2e-*").unwrap();
    let (status, v, _) = check(&w, &names, &b).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], true, "{v}");
    let (status, v, _) = start(&w, &names, "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
}

#[tokio::test]
async fn i1357_the_check_lists_the_targets_reasons_before_the_reads() {
    let w = World::new();
    let b = body(repo(TARGET), &[DEP_A]);
    let (status, v, _) = check(&w, &RepoNames::default(), &b).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], false, "{v}");
    assert_eq!(
        reasons(&v),
        vec![
            (
                "allowlist".to_string(),
                format!("refused: {}", off_list(TARGET))
            ),
            (
                "allowlist".to_string(),
                format!("refused for --read: {}", off_list(DEP_A))
            ),
        ],
        "{v}"
    );
}

#[tokio::test]
async fn i1357_the_check_gives_a_read_whose_entry_names_another_target_its_own_rule() {
    let w = World::new();
    let item = harness_protocol::store::RepoAllowItem {
        target: "cc:hamh-e2e-other".parse().unwrap(),
        added_by: ME.into(),
        added_at: "2026-12-05T19:37:43Z".into(),
    };
    w.allow.lock().unwrap().insert(DEP_A.into(), item);
    let (status, v, _) = check(&w, &RepoNames::default(), &body(s3_only(), &[DEP_A])).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], false, "{v}");
    let got = reasons(&v);
    assert_eq!(got.len(), 1, "{v}");
    assert_eq!(got[0].0, "allowlist-target", "{v}");
    assert!(
        got[0]
            .1
            .starts_with("refused for --read: the allowlist entry ")
            && got[0].1.ends_with(" names cc:hamh-e2e-other"),
        "{v}"
    );
}

#[tokio::test]
async fn i1357_the_check_of_a_read_whose_allowlist_cannot_be_read_is_a_503() {
    let w = World::new();
    w.allow(PRODUCT);
    w.allow_down.store(true, Ordering::SeqCst);
    let (status, v, _) = check(&w, &RepoNames::default(), &body(s3_only(), &[PRODUCT])).await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(v["code"], "unavailable", "{v}");
}
