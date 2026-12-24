//! Issue 1503: a review of a later commit of the run's own repository needs nothing new of the worker. The stored request names the commit
//! as the seed (`continueFrom.headSha`), beside the source run's branch (`baseRef`) and the commit again (`requiredBaseSha`), on the
//! `s3-only` target, and the staged bundle has that commit checked out: the session starts on it and measures its own work from it, and a
//! bundle at the head the source run delivered is refused before any prompt. This pins what the worker did before the issue.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::continue_from::ContinueFromHook;
use agentd::direct::hooks::Hooks;
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::s3 as keys;
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::{InvocationResponse, TurnOutcome};
use serde_json::{Value, json};
use std::sync::Arc;

const SOURCE_RUN: &str = "01M4XSOURCERUN000000000001";

/// A session whose staged bundle holds the source run's branch at `at`: the delivered head, or the merge made on it. Returns the session,
/// the delivered head and the merge; the request names the merge.
async fn session(at_merge: bool) -> (Direct, String, String) {
    let mut d = Direct::start(Opts::default()).await;
    let repo = d.dir.join("python-calc");
    let git = |args: &[&str]| common::git(&repo, args);
    let branch = format!("harness/{SOURCE_RUN}");
    let delivered = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "-b", "package", "HEAD^"]);
    git(&["commit", "-q", "--allow-empty", "-m", "the package"]);
    git(&["checkout", "-q", "-b", &branch, &delivered]);
    git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "merge the package",
        "package",
    ]);
    let merge = git(&["rev-parse", "HEAD"]);
    if !at_merge {
        git(&["reset", "-q", "--hard", &delivered]);
    }
    let bundle = d.dir.join("staged.bundle");
    git(&[
        "bundle",
        "create",
        "-q",
        bundle.to_str().unwrap(),
        "HEAD",
        &branch,
    ]);
    d.aws
        .put(&keys::repo_bundle_key(RUN), std::fs::read(bundle).unwrap());
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    v["target"] = json!({"mode": "s3-only"});
    v["continueFrom"] = json!({"runId": SOURCE_RUN, "headSha": merge});
    v["baseRef"] = json!(branch);
    v["requiredBaseSha"] = json!(merge);
    let bytes = serde_json::to_vec(&v).unwrap();
    d.req.request.sha256 = direct_support::sha(&bytes);
    d.aws.put(&keys::request_key(RUN), bytes);
    (d, delivered, merge)
}

async fn run(d: &Direct) -> InvocationResponse {
    let deps = Deps {
        hooks: Some(Hooks::new(vec![Arc::new(ContinueFromHook::new())])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

#[tokio::test(flavor = "multi_thread")]
async fn i1503_the_session_starts_on_the_later_commit() {
    let (d, delivered, merge) = session(true).await;
    assert_ne!(delivered, merge);
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().git.base_sha.as_deref(), Some(merge.as_str()));
    let seeds: Vec<Value> = d
        .events_of(EventType::TurnProgress)
        .into_iter()
        .filter(|e| e["kind"] == "continue-from")
        .map(|e| e["seed"].clone())
        .collect();
    assert_eq!(seeds, [json!(merge)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1503_a_checkout_at_the_delivered_head_starts_no_review_of_the_later_commit() {
    let (d, _, _) = session(false).await;
    let resp = run(&d).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(d.prompts_received().is_empty());
}

/// A follow-up of a run that reported done starts on the harness's commit that takes that run's records out. On a merge made on top of the
/// delivered head it is one commit whose parent is the merge, without the records and with what was merged, and the start accepts it.
#[tokio::test]
async fn i1503_the_records_of_the_reviewed_run_go_from_a_merge_too() {
    use agentd::direct::continue_from::fresh_check;
    use agentd::direct::earlier_records::{Request, settle};
    let dir = common::scratch("i1503-records");
    let repo = dir.join("workspace/repo");
    let agent_data = dir.join("agent-data");
    for d in [&repo, &agent_data] {
        std::fs::create_dir_all(d).unwrap();
    }
    let git = |args: &[&str]| common::git(&repo, args);
    // The author is in the variables of git: they outrank the configuration, and `common::git` sets a person there.
    let commit = |who: (&str, &str), file: &str| {
        let path = repo.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, file).unwrap();
        git(&["add", "-A"]);
        let done = std::process::Command::new("git")
            .args(["commit", "-q", "-m", file])
            .current_dir(&repo)
            .envs([("GIT_AUTHOR_NAME", who.0), ("GIT_AUTHOR_EMAIL", who.1)])
            .envs([
                ("GIT_COMMITTER_NAME", who.0),
                ("GIT_COMMITTER_EMAIL", who.1),
            ])
            .status();
        assert!(done.unwrap().success());
    };
    let person = ("A person", "person@example.invalid");
    let engine = agentd::workspace::AGENT_AUTHOR;
    git(&["init", "-q", "-b", "main"]);
    commit(person, "app.py");
    git(&["checkout", "-q", "-b", "package"]);
    commit(person, "pkg.txt");
    git(&["checkout", "-q", "-b", "run", "main"]);
    commit(engine, ".ham/lifecycle/GOAL.md");
    git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "merge the package",
        "package",
    ]);
    let merge = git(&["rev-parse", "HEAD"]);
    let wt = agentd::workspace::Worktree {
        root: dir.join("workspace"),
        repo: repo.clone(),
        branch: "run".into(),
    };
    let request = Request {
        head_sha: Some(&merge),
        remove: true,
        folder: ".ham",
        agent_data: &agent_data,
        follow_up: true,
    };
    let out = settle(&wt, &request, &merge, true).await.unwrap();
    let made = out.commit.clone();
    let made = made.unwrap_or_else(|| panic!("the step computes a commit: {out:?}"));
    assert_eq!(git(&["rev-parse", "HEAD"]), made);
    assert_eq!(git(&["log", "-1", "--format=%P"]), merge);
    assert_eq!(
        git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "app.py\npkg.txt"
    );
    fresh_check(&repo, &merge, Some(&merge), Some(&made))
        .await
        .unwrap();
}
