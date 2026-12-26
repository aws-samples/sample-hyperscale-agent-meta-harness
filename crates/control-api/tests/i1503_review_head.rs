//! Issue 1503: `POST /v1/direct/runs` of `ham continue <runId> --review --head <commit>`. Existing members carry it: `continueFrom` with the
//! run and the head it delivered, `baseRef` with the run's own branch `harness/<runId>` and `requiredBaseSha` with the commit, on the `s3-only`
//! target, for a prompt whose first line is the review's header. control-api takes the repository and the delivered head from the source
//! run, has the repo-gateway bundle the branch without the delivered head and reads the bundle's header: the branch must hold the commit,
//! and the delivered head must be an ancestor of it. A refusal names the commits and leaves no run and no execution.
//!
//! The gateway here writes the header that git writes for `git bundle create <file> <branch> ^<delivered>`; the test of `run-session` with the
//! same issue number runs the real gateway over real repositories.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, request, run_item};
use control_api::handler::{BranchStage, Deps, Execution, StoreError};
use harness_protocol::store::s3;
use harness_protocol::target::RepoTarget;
use serde_json::{Value, json};
use std::sync::Mutex;

const SOURCE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const REPO: &str = "cc:hamh-e2e-app";
/// The base the source run started from, the head it delivered and the merge a pipeline made on it.
const BASE: &str = "1111111111111111111111111111111111111111";
const DELIVERED: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const MERGE: &str = "4c1e0b9a8d7f6e5d4c3b2a1908f7e6d5c4b3a291";
const OTHER: &str = "3f2a9c1d5b7e4a60918273645f0e1d2c3b4a5968";

/// What the gateway's stage of the branch does.
enum Branch {
    /// The branch holds the first commit; the bundle's header names the others as the commits it leaves out.
    Holds(&'static str, Vec<&'static str>),
    /// The repository has no such branch.
    Missing,
    /// The gateway wrote its failure text at the key.
    Failed(&'static str),
    /// The gateway cannot be invoked.
    Down,
    /// An object that is no bundle git wrote.
    Garbled,
    /// The gateway took the stage and has not written the bundle yet.
    Slow,
}

/// The execution client: the world's own answers for a start, and the gateway of the test.
struct Stage<'a> {
    world: &'a World,
    branch: Branch,
    asked: Mutex<Vec<String>>,
    /// Whether the repository holds the commit of the start; `None`: the gateway cannot say.
    exists: Option<bool>,
}

impl Execution for &Stage<'_> {
    async fn start(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        self.world.start(name, input).await
    }
    async fn commit_exists(
        &self,
        repo: &RepoTarget,
        commit: &str,
        delivered: &str,
    ) -> Result<bool, StoreError> {
        let line = format!("exists {repo} {commit} {delivered}");
        self.asked.lock().unwrap().push(line);
        self.exists
            .ok_or_else(|| StoreError::Unavailable("no answer".into()))
    }
    async fn stage_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<BranchStage, StoreError> {
        // The gateway refuses a run or a message id that is no ULID.
        assert!(harness_protocol::common::is_ulid(run_id), "{run_id}");
        assert!(
            harness_protocol::common::is_ulid(message_id),
            "{message_id}"
        );
        self.asked
            .lock()
            .unwrap()
            .push(format!("{repo} {branch} {}", base.unwrap_or("-")));
        let key = s3::message_fetch_bundle_key(run_id, message_id);
        let text = match &self.branch {
            Branch::Holds(tip, needs) => {
                let needs: String = needs.iter().map(|n| format!("-{n} a subject\n")).collect();
                let at = harness_protocol::messages::message_fetch_ref(message_id);
                format!("# v2 git bundle\n{needs}{tip} {at}\n\nPACK")
            }
            Branch::Failed(why) => harness_protocol::messages::stage_failure_text(why),
            Branch::Missing => {
                return Ok(BranchStage::Refused(format!(
                    "--fetch-branch {branch}: {branch} does not exist in {repo}"
                )));
            }
            Branch::Garbled => "# v2 git bundle\nno header".to_string(),
            Branch::Slow => return Ok(BranchStage::Enqueued),
            Branch::Down => {
                return Err(StoreError::Unavailable(
                    "the repo-gateway could not be invoked".into(),
                ));
            }
        };
        self.world.put_object(&key, text.into_bytes());
        Ok(BranchStage::Enqueued)
    }
}

/// A finished run of `ME` that delivered `DELIVERED` to `target`.
fn world(target: Value) -> World {
    let w = World::new();
    w.allow(REPO);
    let at = "2026-10-15T13:00:00Z";
    w.add_run(run_item(SOURCE, ME, "complete", at, target));
    w.put_object(
        &s3::verified_bundle_key(SOURCE),
        format!("# v2 git bundle\n{DELIVERED} refs/heads/harness/{SOURCE}\n\nPACK").into_bytes(),
    );
    w
}

fn on_repo() -> World {
    world(json!({"mode": "repo", "repo": REPO}))
}

fn stage(world: &World, branch: Branch) -> Stage<'_> {
    Stage {
        world,
        branch,
        asked: Mutex::default(),
        exists: Some(true),
    }
}

/// The start `ham` sends for `--review --head <head>`.
fn review(head: &str) -> Value {
    json!({
        "prompt": format!("Review of run {SOURCE}: base {BASE}, proposed head {head}.\nThe contract."),
        "target": {"mode": "s3-only"},
        "baseRef": format!("harness/{SOURCE}"),
        "requiredBaseSha": head,
        "continueFrom": {"runId": SOURCE, "headSha": DELIVERED},
        "model": SONNET,
        "rules": [],
        "review": {"mode": "off"}
    })
}

fn with(mut body: Value, extra: Value) -> Value {
    for (k, v) in extra.as_object().unwrap() {
        if v.is_null() {
            body.as_object_mut().unwrap().remove(k);
        } else {
            body[k] = v.clone();
        }
    }
    body
}

async fn call(s: &Stage<'_>, path: &str, key: &str, body: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], &body.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let base = chat_support::deps(s.world);
    let deps = Deps {
        store: s.world,
        blobs: s.world,
        execution: s,
        account: base.account,
        operators: base.operators,
        controllers: base.controllers,
        repo_names: base.repo_names,
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    };
    let out = control_api::handler::handle(r, &deps).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

async fn post(s: &Stage<'_>, body: &Value) -> (u16, Value) {
    call(s, "/v1/direct/runs", "k-1", body).await
}

fn stored(w: &World, run_id: &str) -> Value {
    serde_json::from_slice(&w.objects.lock().unwrap()[&s3::request_key(run_id)]).unwrap()
}

/// The source run alone is there, and nothing was started.
fn nothing_started(w: &World) {
    assert_eq!(w.runs.lock().unwrap().len(), 1, "no run was created");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no request was stored");
}

#[tokio::test]
async fn i1503_a_review_of_the_merge_on_the_runs_branch_starts_on_the_merge() {
    for mode in ["repo", "new-repo"] {
        let w = world(json!({"mode": mode, "repo": REPO}));
        let s = stage(&w, Branch::Holds(MERGE, vec![DELIVERED, BASE]));
        let (status, v) = post(&s, &review(MERGE)).await;
        assert_eq!(status, 201, "{v}");
        let run = v["runId"].as_str().unwrap().to_string();
        // The seed is the merge: run-session stages it and the worker holds its checkout to it.
        let kept = stored(&w, &run);
        let seed = json!({"runId": SOURCE, "headSha": MERGE});
        assert_eq!(kept["continueFrom"], seed, "{kept}");
        assert_eq!(kept["baseRef"], format!("harness/{SOURCE}"), "{kept}");
        assert_eq!(kept["requiredBaseSha"], MERGE, "{kept}");
        assert_eq!(kept["target"], json!({"mode": "s3-only"}), "{kept}");
        // The gateway was asked for the source run's branch in the source run's repository, without the head it delivered.
        let asked = [format!("{REPO} harness/{SOURCE} {DELIVERED}")];
        assert_eq!(*s.asked.lock().unwrap(), asked);
        assert_eq!(*w.started.lock().unwrap(), [run]);
        // A repeat of the start returns the run and asks nothing again.
        let (status, again) = post(&s, &review(MERGE)).await;
        assert_eq!((status, &again["runId"]), (201, &v["runId"]), "{again}");
        assert_eq!(s.asked.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn i1503_a_commit_the_delivered_head_is_no_ancestor_of_is_refused_with_both_commits() {
    // Another line of work, a line that shares nothing, and the parents of a commit before the delivery.
    for needs in [vec![BASE], vec![], vec![OTHER]] {
        let w = on_repo();
        let s = stage(&w, Branch::Holds(MERGE, needs));
        let (status, v) = post(&s, &review(MERGE)).await;
        assert_eq!(status, 409, "{v}");
        assert_eq!(v["code"], "review-head-not-later", "{v}");
        let m = v["message"].as_str().unwrap();
        for words in [MERGE, DELIVERED, "ancestor", REPO] {
            assert!(m.contains(words), "{words}: {m}");
        }
        nothing_started(&w);
    }
}

#[tokio::test]
async fn i1503_a_commit_the_runs_branch_does_not_hold_is_refused_with_the_commits() {
    let w = on_repo();
    let s = stage(&w, Branch::Holds(OTHER, vec![DELIVERED]));
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(v["code"], "review-head-not-the-tip", "{v}");
    let m = v["message"].as_str().unwrap();
    let branch = format!("harness/{SOURCE}");
    for words in [MERGE, DELIVERED, OTHER, REPO, &branch] {
        assert!(m.contains(words), "{words}: {m}");
    }
    // An earlier commit of the branch is refused too, so the words name its newest commit and not what the branch holds.
    assert!(
        m.starts_with(&format!(
            "the newest commit of {branch} in {REPO} is {OTHER}, not commit {MERGE};"
        )),
        "{m}"
    );
    assert!(!m.contains("holds"), "{m}");
    nothing_started(&w);
}

#[tokio::test]
async fn i1503_a_branch_that_is_gone_or_cannot_be_staged_is_refused_and_says_so() {
    for (branch, words) in [
        (Branch::Missing, "does not exist in cc:hamh-e2e-app"),
        (Branch::Failed("refused: no entry"), "refused: no entry"),
        (Branch::Garbled, "no header that can be read"),
    ] {
        let w = on_repo();
        let (status, v) = post(&stage(&w, branch), &review(MERGE)).await;
        assert_eq!(status, 422, "{v}");
        assert_eq!(v["code"], "review-head-unread", "{v}");
        let m = v["message"].as_str().unwrap();
        assert!(m.contains(MERGE) && m.contains(words), "{m}");
        assert!(!m.contains("--fetch-branch"), "{m}");
        nothing_started(&w);
    }
    // A gateway that does not answer is no refusal: the same key may be sent again.
    let w = on_repo();
    let (status, v) = post(&stage(&w, Branch::Down), &review(MERGE)).await;
    assert_eq!(status, 503, "{v}");
    nothing_started(&w);
    let up = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
    let (status, v) = post(&up, &review(MERGE)).await;
    assert_eq!(status, 201, "{v}");
}

#[tokio::test]
async fn i1503_the_repository_is_the_source_runs_and_the_stage_must_still_admit_it() {
    let w = world(json!({"mode": "s3-only"}));
    let s = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "invalid-continue-from", "{v}");
    let m = v["message"].as_str().unwrap();
    assert!(m.contains(SOURCE) && m.contains("no repository"), "{m}");
    assert!(s.asked.lock().unwrap().is_empty(), "no gateway was asked");
    nothing_started(&w);
    // The operator took the repository off the allowlist since the run delivered.
    let w = on_repo();
    w.allow.lock().unwrap().clear();
    let s = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], ham_core::allowlist::REPO_NOT_ALLOWED, "{v}");
    assert!(s.asked.lock().unwrap().is_empty(), "no gateway was asked");
    nothing_started(&w);
}

#[tokio::test]
async fn i1503_only_a_review_of_that_run_and_that_commit_takes_the_members_together() {
    let header =
        |run: &str, head: &str| format!("Review of run {run}: base {BASE}, proposed head {head}.");
    let every_day = json!({"firstAt": in_days(1), "everyS": 86_400});
    for (extra, words) in [
        (json!({"prompt": "add the docs"}), "--review"),
        (
            json!({"prompt": header("01K5ZQ4T8M3N6P7R9S0V1W2X5A", MERGE)}),
            "--review",
        ),
        (json!({"prompt": header(SOURCE, OTHER)}), "--review"),
        (json!({"requiredBaseSha": &MERGE[..12]}), "40 lowercase hex"),
        (
            json!({"requiredBaseSha": MERGE.to_uppercase()}),
            "40 lowercase hex",
        ),
        (json!({"baseRef": "main"}), "continueFrom"),
        (json!({"schedule": every_day}), "schedule"),
    ] {
        let w = on_repo();
        let s = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
        let (status, v) = post(&s, &with(review(MERGE), extra)).await;
        assert_eq!(status, 400, "{v}");
        assert_eq!(v["code"], "invalid-base", "{v}");
        assert!(
            v["message"].as_str().unwrap().contains(words),
            "{words}: {v}"
        );
        assert!(s.asked.lock().unwrap().is_empty());
        nothing_started(&w);
    }
    // A client whose delivered head is not the run's is refused as every follow-up is.
    let w = on_repo();
    let s = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
    let stale = json!({"continueFrom": {"runId": SOURCE, "headSha": OTHER}});
    let (status, v) = post(&s, &with(review(MERGE), stale)).await;
    assert_eq!((status, &v["code"]), (409, &json!("head-mismatch")), "{v}");
    nothing_started(&w);
}

fn in_days(days: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    harness_protocol::common::rfc3339_of_unix(i64::try_from(now / 60 * 60).unwrap() + days * 86_400)
}

/// The stored request names the merge as its seed. A retry of the blocked review starts from that request and is checked again.
#[tokio::test]
async fn i1503_a_retry_of_a_blocked_review_is_checked_again() {
    let w = on_repo();
    let s = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&id).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    let path = format!("/v1/runs/{id}/retry");
    let moved = stage(&w, Branch::Holds(OTHER, vec![DELIVERED]));
    let (status, v) = call(&moved, &path, "retry-a", &json!({})).await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(v["code"], "review-head-not-the-tip", "{v}");
    let (status, v) = call(&s, &path, "retry-b", &json!({})).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(stored(&w, v["runId"].as_str().unwrap()), stored(&w, &id));
}

/// What stays: a review without the option asks no gateway and stores the delivered head as its seed.
#[tokio::test]
async fn i1503_a_review_of_the_delivered_head_is_stored_as_before() {
    let w = on_repo();
    let s = stage(&w, Branch::Down);
    let none = json!({"baseRef": null, "requiredBaseSha": null});
    let plain = with(review(DELIVERED), none);
    let (status, v) = post(&s, &plain).await;
    assert_eq!(status, 201, "{v}");
    let kept = stored(&w, v["runId"].as_str().unwrap());
    assert_eq!(kept["continueFrom"], plain["continueFrom"], "{kept}");
    assert!(kept.get("baseRef").is_none(), "{kept}");
    assert!(kept.get("requiredBaseSha").is_none(), "{kept}");
    assert!(s.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1503_a_commit_the_repository_does_not_hold_is_refused_in_its_own_words() {
    let w = on_repo();
    let mut s = stage(&w, Branch::Holds(DELIVERED, vec![BASE]));
    s.exists = Some(false);
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "review-head-not-found", "{v}");
    let m = v["message"].as_str().unwrap();
    let words = format!("commit {MERGE} does not exist in {REPO}");
    assert!(m.contains(&words), "{m}");
    let asked = format!("exists {REPO} {MERGE} {DELIVERED}");
    assert_eq!(s.asked.lock().unwrap().last(), Some(&asked));
    nothing_started(&w);
    // A gateway that cannot say leaves the refusal that is known already.
    let w = on_repo();
    let mut s = stage(&w, Branch::Holds(DELIVERED, vec![BASE]));
    s.exists = None;
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(
        (status, &v["code"]),
        (409, &json!("review-head-not-the-tip")),
        "{v}"
    );
    nothing_started(&w);
}

/// The key of a retry is fixed for a blocked run, so a refused one is sent again with the same key once the branch is right. A bundle of the
/// same start written a moment ago is read as it is: a branch that takes longer than one call to fetch is there for the next try.
#[tokio::test]
async fn i1503_the_same_key_reads_a_fresh_bundle_and_replaces_an_old_refusal() {
    let w = on_repo();
    let (status, v) = post(
        &stage(&w, Branch::Holds(OTHER, vec![DELIVERED])),
        &review(MERGE),
    )
    .await;
    assert_eq!(status, 409, "{v}");
    let key = {
        let objects = w.objects.lock().unwrap();
        objects
            .keys()
            .find(|k| k.contains("/input/fetch/m-"))
            .cloned()
            .unwrap()
    };
    let at = |s: i64| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        harness_protocol::common::rfc3339_of_unix(i64::try_from(now).unwrap() - s)
    };
    let bytes = w.objects.lock().unwrap()[&key].clone();
    // Written 5 s ago: this start's own bundle, read and not asked for again.
    w.put_object_at(&key, bytes.clone(), &at(5));
    let s = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(status, 409, "{v}");
    assert!(
        !s.asked
            .lock()
            .unwrap()
            .iter()
            .any(|a| a.contains("harness/"))
    );
    // Written an hour ago: the branch is read again.
    w.put_object_at(&key, bytes, &at(3_600));
    let (status, v) = post(&s, &review(MERGE)).await;
    assert_eq!(status, 201, "{v}");
}

/// A branch that takes longer than one call to fetch: the answer is one the client sends again with the same key, and nothing is written.
#[tokio::test]
async fn i1503_a_bundle_that_is_not_there_yet_is_asked_for_again() {
    let w = on_repo();
    let s = stage(&w, Branch::Slow);
    let deps = chat_support::deps(&w);
    let deps = Deps {
        store: deps.store,
        blobs: deps.blobs,
        execution: &s,
        account: deps.account,
        operators: deps.operators,
        controllers: deps.controllers,
        repo_names: deps.repo_names,
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    };
    let later = control_api::review_head::Later {
        run_id: SOURCE.into(),
        repo: REPO.parse().unwrap(),
        delivered: DELIVERED.into(),
        commit: MERGE.into(),
    };
    let run = "01K5ZQ4T8M3N6P7R9S0V1W2X6B";
    let wait = std::time::Duration::from_millis(400);
    let (answer, _) = control_api::review_head::refusal(&later, run, &deps, wait)
        .await
        .unwrap();
    assert_eq!(answer.status, 503, "{}", answer.body);
    assert!(
        answer.body.contains("review-head-pending"),
        "{}",
        answer.body
    );
    assert!(
        answer.body.contains("same Idempotency-Key"),
        "{}",
        answer.body
    );
}

/// A branch that takes longer to fetch than the tries of one command: the bundle is there when the person sends the same start again, however
/// much later. A bundle that says yes stays good (an ancestor stays one, and the stage pins the branch to the commit again), so it is read and
/// the repository is not fetched another time.
#[tokio::test]
async fn i1503_an_old_bundle_that_holds_the_commit_is_used_as_it_is() {
    let w = on_repo();
    w.start_fails
        .lock()
        .unwrap()
        .replace(StoreError::Unavailable("no start".into()));
    let first = stage(&w, Branch::Holds(MERGE, vec![DELIVERED]));
    post(&first, &review(MERGE)).await;
    let key = {
        let objects = w.objects.lock().unwrap();
        let mut keys = objects.keys();
        keys.find(|k| k.contains("/input/fetch/m-"))
            .cloned()
            .unwrap()
    };
    let run = key.split('/').nth(1).unwrap().to_string();
    let bytes = w.objects.lock().unwrap()[&key].clone();
    // The first try ended before the run was written, an hour ago.
    w.runs.lock().unwrap().remove(&run);
    w.put_object_at(&key, bytes, "2026-10-15T14:00:00Z");
    *w.start_fails.lock().unwrap() = None;
    let s = stage(&w, Branch::Slow);
    let start = review(MERGE);
    let answer = tokio::time::timeout(std::time::Duration::from_secs(3), post(&s, &start));
    let (status, v) = answer.await.expect("the bundle that is there was not used");
    assert_eq!((status, &v["runId"]), (201, &json!(run)), "{v}");
    assert!(s.asked.lock().unwrap().is_empty());
}

/// The delivered head is the commit itself: `ham` sends no pin then, but another client may. git leaves out the parents of such a tip, so the
/// header does not list the delivered head, and the start is still right.
#[tokio::test]
async fn i1503_the_delivered_head_itself_may_be_the_pinned_commit() {
    let w = on_repo();
    let s = stage(&w, Branch::Holds(DELIVERED, vec![BASE]));
    let (status, v) = post(&s, &review(DELIVERED)).await;
    assert_eq!(status, 201, "{v}");
    let kept = stored(&w, v["runId"].as_str().unwrap());
    assert_eq!(kept["continueFrom"]["headSha"], DELIVERED, "{kept}");
}
