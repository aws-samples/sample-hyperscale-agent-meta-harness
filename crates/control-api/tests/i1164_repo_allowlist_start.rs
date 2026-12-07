//! Issue 1164: a start for a CodeCommit repository that the stage has not allowed is refused at the start, not 20 to 40 seconds later in the
//! run's planning. `POST /v1/direct/runs` (and the retry and the resume, which end in the same write) reads the target's allowlist entry and the
//! stage's repository-name rule, in the order the repo-gateway checks them, and answers 422 `repo-not-allowed` with the gateway's own sentence.
//! No run record, request object, event or execution exists afterwards, and the runs the stage already holds are not touched. An allowed
//! repository starts as before, and an `--s3-only` or `--new-repo` start never reads the allowlist.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request, run_item};
use control_api::repo_names::RepoNames;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const REPO: &str = "cc:hamh-e2e-hamh";
const REFUSAL: &str = "refused: cc:hamh-e2e-hamh is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-hamh`";
/// One of the runs that were blocked in planning before the refusal existed.
const BLOCKED_RUN: &str = "01KBR8Q4ZB0000000000000001";

fn body(target: Value) -> Value {
    json!({
        "prompt": "Build the backlog item",
        "target": target,
        "model": SONNET,
        "rules": []
    })
}

fn repo(name: &str) -> Value {
    json!({"mode": "repo", "repo": name})
}

async fn start_with(
    w: &World,
    names: RepoNames,
    key: &str,
    b: &Value,
) -> (u16, Value, Vec<String>) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let mut d = deps(w);
    d.repo_names = names;
    let (out, logs) = control_api::handler::handle_logged(r, &d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    let (s, v, _) = start_with(w, RepoNames::default(), key, b).await;
    (s, v)
}

/// Nothing of a run exists: no Run item, no request object, no event and no execution.
fn no_run(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run record");
    assert!(w.goals.lock().unwrap().is_empty(), "no goal record");
    assert!(w.events.lock().unwrap().is_empty(), "no event");
    assert_eq!(w.count("blob_put"), 0, "no request object");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
    assert!(w.held.lock().unwrap().is_empty(), "no hold");
}

#[tokio::test]
async fn i1164_a_start_for_a_repository_outside_the_allowlist_is_refused_and_no_run_is_made() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body(repo(REPO))).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    assert_eq!(v["message"], REFUSAL, "{v}");
    no_run(&w);
}

#[tokio::test]
async fn i1164_the_refusal_names_the_repository_of_the_start() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body(repo("cc:hamh-e2e-python-calc"))).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(
        v["message"],
        "refused: cc:hamh-e2e-python-calc is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-python-calc`",
        "{v}"
    );
    no_run(&w);
}

#[tokio::test]
async fn i1164_the_runs_the_stage_holds_are_left_as_they_are() {
    let w = World::new();
    w.add_run(run_item(
        BLOCKED_RUN,
        ME,
        "blocked",
        "2026-12-05T19:36:10Z",
        repo(REPO),
    ));
    let before = serde_json::to_value(w.runs.lock().unwrap().clone()).unwrap();
    for key in ["k-1", "k-2", "k-3", "k-4", "k-5", "k-6"] {
        let (status, v) = start(&w, key, &body(repo(REPO))).await;
        assert_eq!(status, 422, "{key}: {v}");
    }
    let after = serde_json::to_value(w.runs.lock().unwrap().clone()).unwrap();
    assert_eq!(
        before, after,
        "the blocked run is unchanged and no run was added"
    );
    assert!(w.events.lock().unwrap().is_empty(), "no event");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
}

#[tokio::test]
async fn i1164_an_allowed_repository_starts_and_the_same_key_after_the_allow_creates_the_run() {
    let w = World::new();
    let b = body(repo(REPO));
    let (status, _) = start(&w, "k-1", &b).await;
    assert_eq!(status, 422);
    // The operator allows it; the same start again (the same key and body) now creates the run.
    w.allow(REPO);
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(v["status"], "active", "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert!(w.runs.lock().unwrap().contains_key(&run));
    assert_eq!(*w.started.lock().unwrap(), vec![run]);
}

#[tokio::test]
async fn i1164_a_repeat_of_a_launched_start_returns_its_run_after_the_entry_is_removed() {
    let w = World::new();
    w.allow(REPO);
    let b = body(repo(REPO));
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    // The first session pinned the worker runtime: the run was launched.
    w.runs
        .lock()
        .unwrap()
        .get_mut(&run)
        .unwrap()
        .runtime_endpoint = Some("v3".into());
    w.allow.lock().unwrap().clear();
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(
        (status, v["runId"].as_str()),
        (201, Some(run.as_str())),
        "{v}"
    );
}

#[tokio::test]
async fn i1164_a_repeat_of_a_start_whose_run_exists_unpinned_returns_its_run_after_the_entry_is_removed()
 {
    // The start was allowed, its Run item written and its execution started, and no session has pinned a runtime yet. An operator removes the
    // entry; the same start again is a repeat of a run that exists, not a new run, so it returns that run and is not refused.
    let w = World::new();
    w.allow(REPO);
    let b = body(repo(REPO));
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert!(w.runs.lock().unwrap()[&run].runtime_endpoint.is_none());
    w.allow.lock().unwrap().clear();
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(
        (status, v["runId"].as_str()),
        (201, Some(run.as_str())),
        "{v}"
    );
    assert_eq!(w.runs.lock().unwrap().len(), 1, "one run for one key");
}

#[tokio::test]
async fn i1164_a_repeat_of_a_start_that_waits_for_an_upload_returns_its_202_after_the_entry_is_removed()
 {
    // A start with an upload answered 202 and waits for the file; the Run item exists. The entry is removed before the client sends the start
    // again: the answer is the same run's 202, not a refusal that says there is no run.
    let w = World::new();
    w.allow(REPO);
    let mut b = body(repo(REPO));
    b["uploads"] = json!([{
        "name": "launch.tgz",
        "size": 7,
        "sha256": "304ee9ca05b8865f152893529c76c724d8fc06e3e5b8fb3403ad85e285663efd"
    }]);
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(status, 202, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    w.allow.lock().unwrap().clear();
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(
        (status, v["runId"].as_str()),
        (202, Some(run.as_str())),
        "{v}"
    );
    assert_eq!(v["upload"]["name"], "launch.tgz", "{v}");
    assert!(w.started.lock().unwrap().is_empty(), "no execution yet");
}

#[tokio::test]
async fn i1164_a_name_outside_the_stages_repository_names_gets_the_rules_own_sentence() {
    let w = World::new();
    // The gateway checks the rule before the allowlist; the start says what the gateway would say.
    let (status, v) = start(&w, "k-1", &body(repo("cc:my-app"))).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    assert_eq!(
        v["message"],
        "refused: cc:my-app is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name 'my-app,hamh-e2e-*'",
        "{v}"
    );
    no_run(&w);
    // A rule that covers the name leaves the allowlist to decide.
    let names = RepoNames::parse("my-app,hamh-e2e-*").unwrap();
    let (status, v, _) = start_with(&w, names.clone(), "k-2", &body(repo("cc:my-app"))).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(
        v["message"],
        "refused: cc:my-app is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:my-app`",
        "{v}"
    );
    w.allow("cc:my-app");
    let (status, v, _) = start_with(&w, names, "k-3", &body(repo("cc:my-app"))).await;
    assert_eq!(status, 201, "{v}");
}

#[tokio::test]
async fn i1164_an_allowlist_that_cannot_be_read_is_a_503_and_no_run_is_made() {
    let w = World::new();
    w.allow(REPO);
    w.allow_down.store(true, Ordering::SeqCst);
    let (status, v, logs) = start_with(&w, RepoNames::default(), "k-1", &body(repo(REPO))).await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(v["code"], "unavailable", "{v}");
    assert!(logs.iter().any(|l| l.contains("allowlist")), "{logs:?}");
    no_run(&w);
}

#[tokio::test]
async fn i1164_s3_only_and_new_repository_starts_never_read_the_allowlist() {
    let w = World::new();
    w.allow_down.store(true, Ordering::SeqCst);
    let (status, v) = start(&w, "k-1", &body(json!({"mode": "s3-only"}))).await;
    assert_eq!(status, 201, "{v}");
    let new_repo = json!({"mode": "new-repo", "repo": "cc:hamh-e2e-new-20261205"});
    let (status, v) = start(&w, "k-2", &body(new_repo)).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(w.count("repo_allow"), 0, "{:?}", w.calls.lock().unwrap());
}

#[tokio::test]
async fn i1164_the_retry_of_a_blocked_run_is_refused_the_same_way_and_the_blocked_run_stays() {
    let w = World::new();
    w.allow(REPO);
    let (status, v) = start(&w, "k-1", &body(repo(REPO))).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&run).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    w.allow.lock().unwrap().clear();
    let runs_before = serde_json::to_value(w.runs.lock().unwrap().clone()).unwrap();
    let started_before = w.started.lock().unwrap().len();
    let mut r = request(ME, "POST", &format!("/v1/runs/{run}/retry"), &[], "{}");
    r.headers
        .insert("idempotency-key".into(), format!("retry-{run}"));
    let out = control_api::handler::handle(r, &deps(&w)).await;
    let v: Value = serde_json::from_str(&out.body).unwrap();
    assert_eq!(out.status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    assert_eq!(v["message"], REFUSAL, "{v}");
    let runs_after = serde_json::to_value(w.runs.lock().unwrap().clone()).unwrap();
    assert_eq!(
        runs_before, runs_after,
        "no run added and the blocked run unchanged"
    );
    assert_eq!(w.started.lock().unwrap().len(), started_before);
}

#[tokio::test]
async fn i1164_a_repository_the_harness_made_is_covered_under_a_rule_that_does_not_list_it() {
    // A `--new-repo` run made `hamh-e2e-new-20261205` and its entry; a later `--repo` start on it is decided by the entry alone, as the gateway
    // decides it, also on a stage whose rule lists only its own names.
    let w = World::new();
    let made = "cc:hamh-e2e-new-20261205";
    w.allow(made);
    let names = RepoNames::parse("my-app").unwrap();
    let (status, v, _) = start_with(&w, names.clone(), "k-1", &body(repo(made))).await;
    assert_eq!(status, 201, "{v}");
    // Without the entry the refusal names the allowlist, not the rule.
    w.allow.lock().unwrap().clear();
    let (status, v, _) = start_with(&w, names, "k-2", &body(repo(made))).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(
        v["message"],
        "refused: cc:hamh-e2e-new-20261205 is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-new-20261205`",
        "{v}"
    );
}

#[tokio::test]
async fn i1164_a_repository_under_the_earlier_prefix_is_decided_by_its_entry_while_the_rule_holds_the_default()
 {
    // COMPAT-CAH-DATA: the gateway serves a repository the earlier release made (`cah-e2e-*`) under a rule that lists `hamh-e2e-*`; the start agrees.
    let w = World::new();
    let earlier = format!("cc:{}calc", control_api::repo_names::EARLIER_DEFAULT_PREFIX);
    w.allow(&earlier);
    let (status, v) = start(&w, "k-1", &body(repo(&earlier))).await;
    assert_eq!(status, 201, "{v}");
    // A rule without the default entry covers exactly what it lists, so the same start is refused by the rule.
    let (status, v, _) = start_with(
        &w,
        RepoNames::parse("my-app").unwrap(),
        "k-2",
        &body(repo(&earlier)),
    )
    .await;
    assert_eq!(status, 422, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("is outside the repository names this stage allows"),
        "{v}"
    );
}

#[tokio::test]
async fn i1164_an_entry_that_names_another_target_is_refused_with_the_gateways_words() {
    // The gateway refuses an entry under the target's key that names a different target; the start does the same.
    let w = World::new();
    let item = harness_protocol::store::RepoAllowItem {
        target: "cc:hamh-e2e-other".parse().unwrap(),
        added_by: ME.into(),
        added_at: "2026-12-05T19:37:43Z".into(),
    };
    w.allow.lock().unwrap().insert(REPO.into(), item);
    let (status, v) = start(&w, "k-1", &body(repo(REPO))).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .starts_with("refused: the allowlist entry "),
        "{v}"
    );
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .ends_with(" names cc:hamh-e2e-other"),
        "{v}"
    );
    no_run(&w);
}
