//! Issue 1393: a running session can receive another branch of its own repository. A message `ham say <runId> '<text>' --fetch-branch <branch>`
//! sent carries the branch the repo-gateway staged (`runs/<run>/input/fetch/m-<messageId>.bundle`, the branch at
//! `refs/hamh/fetch/m-<messageId>`). When the message module takes such a message, it downloads the bundle, fetches it into the session's
//! clone as `refs/remotes/origin/<branch>` with agentd's git guards, and submits the message's text with one harness line before it that
//! names the branch and its commit. A fetch that fails is said in one sentence before the text, and the text still goes out. A message
//! without a branch goes out byte for byte as before. The sealed origin's sentence names `ham say <runId> '<text>' --fetch-branch <branch>` as a route.
//!
//! The fake engine of `direct_messages_world` (`FAKE_ACP_CLINE=1`), the real message module on its server model, and the fake bucket of
//! `direct_support`.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::{Message, Mode, State};
use direct_messages_world::*;
use direct_support::RUN;
use harness_protocol::messages::StagedMessageBranch;
use std::path::Path;
use std::process::Command;

const MID: &str = "01M5A2R7K3C9XJ4D8E6F000001";
const TEXT: &str = "merge origin/feature/login into the work";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// `feature/login` on the rig's source repository, bundled the repo-gateway's way for a message: the branch at
/// `refs/hamh/fetch/m-<MID>`, the base left out. Returns the bundle's bytes and the branch's tip.
fn message_bundle(w: &World) -> (Vec<u8>, String) {
    let src = w.d.dir.join("python-calc");
    let base = git(&src, &["rev-parse", "main"]);
    git(&src, &["checkout", "-q", "-b", "feature/login", &base]);
    std::fs::write(src.join("login.py"), "def login():\n    return True\n").unwrap();
    git(&src, &["add", "login.py"]);
    git(&src, &["commit", "-q", "-m", "add login"]);
    let tip = git(&src, &["rev-parse", "HEAD"]);
    git(&src, &["checkout", "-q", "main"]);
    let at = format!("refs/hamh/fetch/m-{MID}");
    git(&src, &["update-ref", &at, &tip]);
    let out = w.d.dir.join("m.bundle");
    git(
        &src,
        &[
            "bundle",
            "create",
            "-q",
            out.to_str().unwrap(),
            &at,
            &format!("^{base}"),
        ],
    );
    git(&src, &["update-ref", "-d", &at]);
    (std::fs::read(&out).unwrap(), tip)
}

fn staged(tip: &str) -> StagedMessageBranch {
    StagedMessageBranch {
        branch: "feature/login".into(),
        git_ref: "refs/heads/feature/login".into(),
        sha: tip.into(),
        key: format!("runs/{RUN}/input/fetch/m-{MID}.bundle"),
        size_bytes: 0,
        sha256: String::new(),
    }
}

async fn send_with_branch(w: &World, branch: StagedMessageBranch) {
    let epoch = w.epoch().await;
    w.store
        .accept(Message {
            id: MID.into(),
            text: TEXT.into(),
            mode: Mode::Next,
            epoch,
            seq: 0,
        })
        .unwrap();
    w.store.stage_branch(MID, branch);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1393_a_message_with_a_branch_fetches_it_into_the_clone_before_its_text() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    w.d.aws
        .put(&format!("runs/{RUN}/input/fetch/m-{MID}.bundle"), bytes);
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    send_with_branch(&w, staged(&tip)).await;
    let resp = run.await.unwrap();
    w.assert_serial();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 2, "{got:?}\n{resp:?}");
    assert_eq!(
        got[1],
        format!(
            "{}\n\n{TEXT}",
            agentd::direct::messages::fetched_line("feature/login", &tip)
        )
    );
    assert_eq!(
        git(
            &w.d.worktree(),
            &["rev-parse", "refs/remotes/origin/feature/login"]
        ),
        tip
    );
    assert_eq!(w.store.state(MID), Some(State::Delivered { turn: 2 }));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1393_a_fetch_that_fails_is_said_in_one_sentence_and_the_text_still_goes_out() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    // No bundle in the bucket: the download fails.
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    send_with_branch(&w, staged("0123456789abcdef0123456789abcdef01234567")).await;
    let resp = run.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 2, "{got:?}\n{resp:?}");
    let (line, text) = got[1].split_once("\n\n").unwrap();
    assert!(
        line.starts_with(&agentd::direct::messages::unfetched_head("feature/login")),
        "{line}"
    );
    assert!(!line.contains('\n'), "one sentence: {line}");
    assert_eq!(text, TEXT);
    assert_eq!(w.store.state(MID), Some(State::Delivered { turn: 2 }));
}

#[test]
fn i1393_the_sealed_origin_names_the_message_route() {
    let s = agentd::direct::fetch_branches::NO_FETCH;
    assert!(
        s.contains("ham say <runId> '<text>' --fetch-branch <branch>"),
        "{s}"
    );
    assert!(s.contains("--fetch-branch <branch>"), "{s}");
}

/// Issue 1393: `ham say` refuses a message without its text, so the route the sealed origin names carries the text as every
/// message does: `ham say <runId> '<text>' --fetch-branch <branch>`.
#[test]
fn int_p190_566fix_the_sealed_origin_names_the_message_route_with_its_text() {
    let s = agentd::direct::fetch_branches::NO_FETCH;
    assert!(
        s.contains("ham say <runId> '<text>' --fetch-branch <branch>"),
        "{s}"
    );
}
