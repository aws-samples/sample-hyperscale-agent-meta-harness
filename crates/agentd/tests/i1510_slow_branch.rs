//! Issue 1510: a message can bring a branch of the run's repository in, and its fetch can be slow. The driver switches a module off for the
//! whole session when one decision of it takes longer than its limit, so the branches of the messages that wait are fetched side by side and
//! a fetch is given up in time: a slow branch costs its own message the branch, and every message still goes out, once.
//!
//! The fake engine of `direct_messages_world`, the real message module on its server model, and the fake bucket of `direct_support`, whose
//! answer to a GET can be delayed.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use crate::i1257_first_prompt_message::{second_machine_with, task};
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks, Limits};
use agentd::direct::messages::{
    MemoryStore, Message, Mode, Settings, State, fetched_line, unfetched_head,
};
use direct_messages_world::*;
use direct_support::RUN;
use harness_protocol::messages::StagedMessageBranch;
use harness_protocol::runtime::InvocationResponse;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

/// The driver's limit for one decision of a module, short for the test; the product's is 120 s.
const LIMIT: Duration = Duration::from_secs(20);

pub fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

pub fn text(n: u32) -> String {
    format!("merge the work of branch number {n}")
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {said}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

pub fn key(n: u32) -> String {
    format!("runs/{RUN}/input/fetch/m-{}.bundle", mid(n))
}

/// Puts branch `feature/<n>` for message `n` into the bucket, as the repo-gateway stages it, and returns the branch with its tip.
pub fn stage(w: &World, n: u32) -> StagedMessageBranch {
    let src = w.d.dir.join("python-calc");
    let branch = format!("feature/{n}");
    git(&src, &["checkout", "-q", "-b", &branch, "main"]);
    std::fs::write(src.join(format!("f{n}.py")), format!("N = {n}\n")).unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-q", "-m", "add a file"]);
    let tip = git(&src, &["rev-parse", "HEAD"]);
    git(&src, &["checkout", "-q", "main"]);
    let at = format!("refs/hamh/fetch/m-{}", mid(n));
    git(&src, &["update-ref", &at, &tip]);
    let out = w.d.dir.join(format!("m-{n}.bundle"));
    git(
        &src,
        &["bundle", "create", "-q", out.to_str().unwrap(), &at],
    );
    w.d.aws.put(&key(n), std::fs::read(&out).unwrap());
    StagedMessageBranch {
        git_ref: format!("refs/heads/{branch}"),
        branch,
        sha: tip,
        key: key(n),
        size_bytes: 0,
        sha256: String::new(),
    }
}

/// Message `n` with `branch`, sent in the session `epoch` (empty: before the session started).
pub fn send(w: &World, n: u32, branch: Option<&StagedMessageBranch>, epoch: &str) {
    w.store
        .accept(Message {
            id: mid(n),
            text: text(n),
            mode: Mode::Next,
            epoch: epoch.into(),
            seq: u64::from(n),
        })
        .unwrap();
    if let Some(b) = branch {
        w.store.stage_branch(&mid(n), b.clone());
    }
}

pub fn settings(cap: Duration) -> Settings {
    Settings {
        decision_cap: cap,
        ..quick()
    }
}

/// The run, whose driver gives a module [`LIMIT`] for one decision.
pub fn run(w: &World) -> JoinHandle<InvocationResponse> {
    let limits = Limits {
        decision: LIMIT,
        ..Limits::default()
    };
    let hooks = Hooks::new(vec![
        w.canceller.clone() as Arc<dyn DirectHook>,
        w.hook.clone() as Arc<dyn DirectHook>,
    ]);
    let deps = Deps {
        hooks: Some(hooks.with_limits(limits)),
        ..Deps::default()
    };
    let (app, req) = (w.d.app.clone(), w.d.req.clone());
    tokio::spawn(async move { agentd::direct::run_with(&app, req, &deps).await })
}

pub fn delivered(w: &World, n: u32) -> bool {
    matches!(w.store.state(&mid(n)), Some(State::Delivered { .. }))
}

/// Three messages wait for a later session. The first one's branch does not arrive in time; the second one's does. The session's first
/// prompt carries all three: the first with one sentence about its branch.
#[tokio::test(flavor = "multi_thread")]
async fn i1510_one_slow_branch_costs_its_own_message_the_branch_and_no_other_message() {
    let d2 = second_machine_with(task(), cfg()).await;
    let cap = settings(Duration::from_secs(8));
    let w = World::around(d2, MemoryStore::new(), cap, &pid_dir());
    let (slow, quick) = (stage(&w, 1), stage(&w, 2));
    w.d.aws.delay_gets(&key(1), Duration::from_secs(45));
    send(&w, 1, Some(&slow), "");
    send(&w, 2, Some(&quick), "");
    send(&w, 3, None, "");
    let r = run(&w);
    w.pump();
    r.await.unwrap();
    let got = w.d.prompts_received();
    for n in 1..=3 {
        let times: usize = got.iter().map(|p| p.matches(&text(n)).count()).sum();
        assert_eq!(times, 1, "message {n}: {got:#?}");
        assert!(delivered(&w, n), "{n}: {:?}", w.store.calls());
    }
    assert!(got[0].contains(&unfetched_head("feature/1")), "{}", got[0]);
    assert!(
        got[0].contains(&fetched_line("feature/2", &quick.sha)),
        "{}",
        got[0]
    );
    let at = "refs/remotes/origin/feature/2";
    assert_eq!(git(&w.d.worktree(), &["rev-parse", at]), quick.sha);
}

/// Four branches that each take a part of the limit are fetched side by side, and none is given up.
#[tokio::test(flavor = "multi_thread")]
async fn i1510_the_branches_of_the_waiting_messages_are_fetched_side_by_side() {
    let d2 = second_machine_with(task(), cfg()).await;
    let cap = settings(Duration::from_secs(18));
    let w = World::around(d2, MemoryStore::new(), cap, &pid_dir());
    let staged: Vec<StagedMessageBranch> = (1..=4).map(|n| stage(&w, n)).collect();
    for (n, b) in (1..).zip(&staged) {
        w.d.aws.delay_gets(&key(n), Duration::from_secs(6));
        send(&w, n, Some(b), "");
    }
    let r = run(&w);
    w.pump();
    r.await.unwrap();
    let got = w.d.prompts_received();
    for (n, b) in (1..).zip(&staged) {
        assert!(delivered(&w, n), "{n}: {:?}", w.store.calls());
        let line = fetched_line(&b.branch, &b.sha);
        assert_eq!(got[0].matches(&line).count(), 1, "{n}: {}", got[0]);
    }
}

/// The same at a turn end: the message goes out without its branch, and the one behind it goes out after it.
#[tokio::test(flavor = "multi_thread")]
async fn i1510_a_slow_branch_at_a_turn_end_leaves_the_messages_on() {
    let cap = settings(Duration::from_secs(8));
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], cap, &pid_dir()).await;
    let slow = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(45));
    let r = run(&w);
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    send(&w, 1, Some(&slow), &epoch);
    send(&w, 2, None, &epoch);
    r.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 3, "{got:#?}");
    assert!(got[1].starts_with(&unfetched_head("feature/1")), "{got:#?}");
    assert!(got[1].ends_with(&text(1)), "{got:#?}");
    assert_eq!(got[2], text(2));
    assert!(delivered(&w, 1) && delivered(&w, 2));
}

/// The bundle arrives at once and git is slow to fetch it: git is ended in time, the message goes out with the reason, the bundle is removed
/// and the message behind it goes out too.
#[tokio::test(flavor = "multi_thread")]
async fn i1510_a_slow_git_fetch_costs_its_own_message_the_branch() {
    let cap = settings(Duration::from_secs(6));
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], cap, &pid_dir()).await;
    let slow = stage(&w, 1);
    let r = run(&w);
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    // git asks this command for the refs of an alternate object store before it fetches.
    let clone = w.d.worktree();
    let objects = w.d.dir.join("python-calc/.git/objects");
    let alternates = clone.join(".git/objects/info/alternates");
    std::fs::write(alternates, format!("{}\n", objects.display())).unwrap();
    git(
        &clone,
        &["config", "core.alternateRefsCommand", "sleep 45; true"],
    );
    let epoch = w.epoch().await;
    send(&w, 1, Some(&slow), &epoch);
    send(&w, 2, None, &epoch);
    r.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 3, "{got:#?}");
    let line = got[1].lines().next().unwrap();
    assert!(line.starts_with(&unfetched_head("feature/1")), "{line}");
    assert!(line.contains("git had not fetched"), "{line}");
    assert_eq!(got[2], text(2));
    assert!(delivered(&w, 1) && delivered(&w, 2));
    let bundle = agentd::direct::fetch_branches::message_bundle_path(&w.d.agent_data(), &mid(1));
    assert!(!bundle.exists(), "the bundle is removed");
}
