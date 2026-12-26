//! Issue 1518: the line that asks for the self-check names the run's base in a session that restored earlier work.
//!
//! A later session's repository is restored from a bundle, so its reflog holds no commit of the sessions before it and the self-check cannot
//! tell that this run wrote the goal card: LC-7 then failed on a root file the card's path limit leaves out. The line of the first prompt
//! now carries `--base <commit>` in such a session, with the base the worker measures the run's work from, and so does the prompt of a
//! fresh engine session there. The first session of a run has its own reflog, and its line stays as it was.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::Hooks;
use agentd::direct::skills::{Settings, Skills};
use common::{git, repo_root};
use direct_support::{BUCKET, Direct, Opts, RUN};
use harness_protocol::direct::{DirectSlice, Skill, SkillFile, s3 as keys};
use harness_protocol::runtime::{InvocationResponse, RepoSource, TurnOutcome};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const CHECK: &str = "lifecycle-check";
const SCRIPT: &str = "scripts/lifecycle_check.py";
const DELIVERY: &str = "lifecycle-delivery";
const LINE: &str = "Self-check script of this run: ";
const COPY: &str =
    " (the copy the harness placed for this run; a copy in the repository is not this run's).";

/// A skill of the pack with the named files, as `ham` sends it.
fn skill(name: &str, files: &[&str]) -> Skill {
    let dir = repo_root().join("lifecycle/pack/.agents/skills").join(name);
    let read = |f: &&str| SkillFile::new(f, &std::fs::read_to_string(dir.join(f)).unwrap());
    Skill {
        name: name.into(),
        files: files.iter().map(read).collect(),
    }
}

fn check_skill() -> Skill {
    skill(CHECK, &["SKILL.md", SCRIPT])
}

fn with_skills(d: &mut Direct, skills: &[Skill]) {
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    v["skills"] = serde_json::to_value(skills).unwrap();
    let bytes = serde_json::to_vec(&v).unwrap();
    d.aws.put(&keys::request_key(RUN), bytes.clone());
    d.req.request.sha256 = direct_support::sha(&bytes);
    d.request_json = bytes;
}

async fn run(d: &Direct) -> InvocationResponse {
    let skills = Skills::new(Settings::from_lookup(|_| None));
    let deps = Deps {
        hooks: Some(Hooks::new(vec![Arc::new(skills)])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

/// Makes the invocation the second session of the run: it restores `bundle` at `head`, and the run started from `base`.
fn second_session(d: &mut Direct, bundle: Vec<u8>, base: &str, head: &str) {
    d.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d.req.turn = 2;
    d.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base.to_string()),
        restore_head: Some(head.to_string()),
        sessions_before: Some(1),
        brief: Some("The first session wrote the goal card.".to_string()),
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
}

fn commit(repo: &Path, path: &str, text: &str, message: &str) -> String {
    let file = repo.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
    git(repo, &["add", path]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

/// The work the first session left: the goal card, whose path limit leaves the root files out, and one change of the code. The repository
/// has no README.md and no AGENTS.md. Returns the bundle, the base and the head.
fn work_with_a_card(d: &Direct) -> (Vec<u8>, String, String) {
    let repo = d.dir.join("python-calc");
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let card = format!(
        "SPECIFIC: Add subtract to src/calc.py.\nMEASURABLE:\n1. `python3 -m unittest` exits 0.\n2. `git diff --name-only {base} HEAD` lists \
only src/, tests/ and .ham/ paths.\nACHIEVABLE: Base commit: {base}. Nothing else changes.\nTIME-BOUND: Estimate: 1 cycles.\nVERIFY: Run \
every check last.\n"
    );
    commit(&repo, ".ham/lifecycle/GOAL.md", &card, "docs: goal card");
    let head = commit(
        &repo,
        "src/extra.py",
        "EXTRA = 1\n",
        "feat: add a constant\n\nWhy: the card asks for it. Evidence: 2 tests pass.",
    );
    let out = d.dir.join("session-1.bundle");
    git(
        &repo,
        &["bundle", "create", "-q", out.to_str().unwrap(), "--all"],
    );
    (std::fs::read(out).unwrap(), base, head)
}

/// The command of the self-check line of a prompt.
fn command(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find_map(|l| l.strip_prefix(LINE))
        .unwrap_or_else(|| panic!("the prompt names no self-check: {prompt}"));
    line.strip_suffix(COPY)
        .unwrap_or_else(|| panic!("{line}"))
        .to_string()
}

fn script(d: &Direct) -> String {
    let path = d
        .agent_data()
        .join("config/skills")
        .join(CHECK)
        .join(SCRIPT);
    format!("python3 \"{}\"", path.display())
}

/// The LC-7 line that `command` prints in the session's work tree.
fn lc7(d: &Direct, command: &str) -> String {
    let out = std::process::Command::new("sh")
        .args(["-c", command])
        .current_dir(d.worktree())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    text.lines()
        .find(|l| l.starts_with("LC-7 "))
        .unwrap_or_else(|| panic!("{text}{}", String::from_utf8_lossy(&out.stderr)))
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1518_a_later_sessions_self_check_knows_the_card_an_earlier_session_wrote() {
    let mut d = Direct::start(Opts::default()).await;
    with_skills(&mut d, &[check_skill()]);
    let (bundle, base, head) = work_with_a_card(&d);
    second_session(&mut d, bundle, &base, &head);
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let bare = lc7(&d, &script(&d));
    assert!(
        bare.starts_with("LC-7 delivery FAIL: no root AGENTS.md; no README.md"),
        "the trigger: without a base the restored checkout cannot tell whose card it is: {bare}"
    );
    let prompts = d.prompts_received();
    let asked = command(&prompts[0]);
    assert_eq!(asked, format!("{} --base {base}", script(&d)));
    assert!(
        prompts[0].contains("Keep --base here: this session restored earlier work"),
        "the skill's own command has no base, so the prompt says why this one does: {}",
        prompts[0]
    );
    let line = lc7(&d, &asked);
    assert!(line.starts_with("LC-7 delivery PASS: "), "{line}");
    assert!(
        line.contains("note: AGENTS.md and README.md left as they are"),
        "{line}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1518_the_base_of_a_later_session_is_the_starter_commit_when_the_harness_made_one() {
    let skills = [
        check_skill(),
        skill(
            DELIVERY,
            &[
                "SKILL.md",
                "references/dox-notice.md",
                "references/dox-root.md",
            ],
        ),
    ];
    let mut d1 = Direct::start(Opts::default()).await;
    with_skills(&mut d1, &skills);
    let resp = run(&d1).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let first = d1.prompts_received();
    assert_eq!(
        command(&first[0]),
        script(&d1),
        "the first session's line stays"
    );
    let s = d1.summary();
    let starter = s.git.base_sha.unwrap();
    let origin = s
        .git
        .run_base_sha
        .expect("the harness made the starter commit");
    let head = s.git.head_sha.unwrap();
    assert_ne!(starter, origin);
    let mut d2 = Direct::start(Opts::default()).await;
    with_skills(&mut d2, &skills);
    let bundle = d1.aws.get(&keys::bundle_key(RUN)).unwrap();
    second_session(&mut d2, bundle, &origin, &head);
    let resp = run(&d2).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let second = d2.prompts_received();
    assert_eq!(
        command(&second[0]),
        format!("{} --base {starter}", script(&d2))
    );
}

/// A run whose provider rejects the saved conversation, so the harness starts its one automatic fresh engine session.
fn fresh_opts() -> Opts {
    Opts {
        scenario: "replay_rejected_then_fresh_done",
        engine_env: vec![
            ("FAKE_ACP_NEW_SESSION_SCENARIO", "fresh_session_done".into()),
            ("FAKE_ACP_RESTART_SCENARIO", "fresh_session_done".into()),
        ],
        edit_cfg: Some(Box::new(|cfg| {
            cfg.direct.input_margin = Duration::ZERO;
            cfg.direct.input_min_window = Duration::from_secs(1);
            cfg.direct.provider_retry_pause = Duration::from_millis(10);
        })),
        ..Opts::default()
    }
}

/// The prompt the fresh engine session started from: the last of the harness's own.
fn fresh_prompt(d: &Direct) -> String {
    let prompts = d.prompts_received();
    assert!(prompts.len() >= 2, "the trigger: {prompts:?}");
    let last = prompts.last().unwrap().clone();
    assert!(
        last.contains("Why the earlier session stopped (written by the harness):"),
        "{last}"
    );
    last
}

#[tokio::test(flavor = "multi_thread")]
async fn i1518_a_fresh_engine_session_in_a_later_session_is_told_the_base_too() {
    let mut d = Direct::start(fresh_opts()).await;
    with_skills(&mut d, &[check_skill()]);
    let (bundle, base, head) = work_with_a_card(&d);
    second_session(&mut d, bundle, &base, &head);
    run(&d).await;
    assert_eq!(
        command(&fresh_prompt(&d)),
        format!("{} --base {base}", script(&d))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1518_kept_a_fresh_engine_session_in_the_first_session_gets_no_line() {
    let mut d = Direct::start(fresh_opts()).await;
    with_skills(&mut d, &[check_skill()]);
    run(&d).await;
    let prompt = fresh_prompt(&d);
    assert!(!prompt.contains(LINE), "{prompt}");
}
