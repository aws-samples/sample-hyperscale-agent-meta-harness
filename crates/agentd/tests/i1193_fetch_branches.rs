//! Issue 1193: the branches of the run's own repository that the request names in `fetchBranches`. The repo-gateway staged each one as
//! `runs/<run>/input/fetch/<i>.bundle` (the branch at `refs/hamh/fetch/<i>`, the base left out); agentd fetches each one into the session's
//! clone as `refs/remotes/origin/<branch>` before the engine starts, so the engine's own git sees the branch with its history
//! (`git merge-base --is-ancestor <tip> origin/<branch>` exits 0). A `git fetch origin` in the session ends with one sentence that the session
//! cannot fetch from the repository and that `--fetch-branch <branch>` brings a branch in, and never with a permission error of agentd's
//! private path. A bundle the bucket does not hold stops the run before the first model call. Nothing of these refs is delivered.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::TurnOutcome;
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

/// The sentence a `git fetch origin` in the session ends with (`fatal: remote error: <sentence>`). Issue 1393: it names the message that
/// brings a branch into a running session, and the start's `--fetch-branch`.
const NO_FETCH: &str = "this session cannot fetch from the repository; ham say <runId> '<text>' --fetch-branch <branch> brings a branch in as origin/<branch> while the run works, and a run started with --fetch-branch <branch> has it from the start";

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

/// The rig's source repository (`<dir>/python-calc`, whose bundle is the run's base) gains `feature/login` with two commits of its own on
/// the base, bundled the repo-gateway's way: the branch at `refs/hamh/fetch/0`, the base left out. Returns the bundle's bytes, the branch's
/// first commit and its tip.
fn feature_bundle(d: &Direct) -> (Vec<u8>, String, String) {
    let src = d.dir.join("python-calc");
    let base = git(&src, &["rev-parse", "main"]);
    git(&src, &["checkout", "-q", "-b", "feature/login", &base]);
    std::fs::write(src.join("login.py"), "def login():\n    return True\n").unwrap();
    git(&src, &["add", "login.py"]);
    git(&src, &["commit", "-q", "-m", "add login"]);
    let first = git(&src, &["rev-parse", "HEAD"]);
    std::fs::write(src.join("login.py"), "def login():\n    return 1\n").unwrap();
    git(&src, &["commit", "-q", "-am", "login returns 1"]);
    let tip = git(&src, &["rev-parse", "HEAD"]);
    git(&src, &["checkout", "-q", "main"]);
    git(&src, &["update-ref", "refs/hamh/fetch/0", &tip]);
    let out = d.dir.join("fetch-0.bundle");
    git(
        &src,
        &[
            "bundle",
            "create",
            "-q",
            out.to_str().unwrap(),
            "refs/hamh/fetch/0",
            &format!("^{base}"),
        ],
    );
    git(&src, &["update-ref", "-d", "refs/hamh/fetch/0"]);
    (std::fs::read(&out).unwrap(), first, tip)
}

fn with_members(d: &mut Direct, members: Value) {
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    for (k, val) in members.as_object().unwrap() {
        v[k] = val.clone();
    }
    let bytes = serde_json::to_vec(&v).unwrap();
    d.aws.put(&s3::request_key(RUN), bytes.clone());
    d.req.request.sha256 = direct_support::sha(&bytes);
    d.request_json = bytes;
}

fn probe(d: &Direct) -> String {
    std::fs::read_to_string(d.agent_data().join("home/git-probe.txt")).unwrap_or_default()
}

/// The options of a run whose engine wrapper runs the git probe; `tip` is the file that names the commit the probe asks about.
fn opts(tip: &Path) -> Opts {
    Opts {
        engine_env: vec![("WRAP_GIT_PROBE", tip.display().to_string())],
        ..Opts::default()
    }
}

fn members() -> Value {
    json!({"target": {"mode": "repo", "repo": "cc:hamh-e2e-python-calc"}, "fetchBranches": ["feature/login"]})
}

#[tokio::test(flavor = "multi_thread")]
async fn i1193_the_engine_sees_origin_feature_with_its_commits_and_fetch_says_why_it_cannot() {
    let scratch = tempfile::tempdir().unwrap();
    let tip_path = scratch.path().join("tip.txt");
    std::fs::write(&tip_path, "unset").unwrap();
    let mut d = Direct::start(opts(&tip_path)).await;
    let (bytes, first, tip) = feature_bundle(&d);
    std::fs::write(&tip_path, &tip).unwrap();
    d.aws.put(&s3::fetch_bundle_key(RUN, 0), bytes);
    with_members(&mut d, members());
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    let seen = probe(&d);
    // The rig starts the engine as agentd's own user (an empty `AGENTD_ENGINE_USER`), which is this test's user: the probe says so, so a
    // run that put the engine under another user would show here. `i1217_the_engine_user_...` below runs it as another user.
    let own_uid = rustix::process::geteuid().as_raw();
    assert!(
        seen.lines().any(|l| l == format!("uid={own_uid}")),
        "the engine ran as agentd's uid {own_uid}: {seen}"
    );
    // The engine's own git sees the branch at its tip, with its history.
    assert!(
        seen.contains(&format!("ref refs/remotes/origin/feature/login {tip}")),
        "{seen}"
    );
    assert!(seen.contains("is-ancestor=0"), "{seen}");
    let wt = d.worktree();
    assert_eq!(
        git(&wt, &["rev-parse", "refs/remotes/origin/feature/login"]),
        tip
    );
    git(
        &wt,
        &[
            "merge-base",
            "--is-ancestor",
            &first,
            "refs/remotes/origin/feature/login",
        ],
    );
    // A fetch the session cannot do says so and names the option; no permission error of agentd's path.
    assert!(seen.contains(NO_FETCH), "{seen}");
    assert!(!seen.contains("Permission denied"), "{seen}");
    assert!(!seen.contains("input.bundle"), "{seen}");
    assert!(seen.contains("fetch=128"), "{seen}");
    assert!(
        !d.agent_data().join("fetch").join("0.bundle").exists(),
        "the downloaded bundle is gone"
    );
    // Nothing of the branch is delivered: the run's bundle names no ref of it.
    let bundle = d.bundle_file().unwrap();
    let heads = git(&d.dir, &["bundle", "list-heads", bundle.to_str().unwrap()]);
    assert!(
        !heads.contains("origin") && !heads.contains("feature") && !heads.contains(&tip),
        "{heads}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1193_a_run_without_the_member_still_says_why_a_fetch_cannot_work() {
    let scratch = tempfile::tempdir().unwrap();
    let tip_path = scratch.path().join("tip.txt");
    std::fs::write(&tip_path, "0000000000000000000000000000000000000000").unwrap();
    let d = Direct::start(opts(&tip_path)).await;
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let seen = probe(&d);
    assert!(seen.contains(NO_FETCH), "{seen}");
    assert!(!seen.contains("Permission denied"), "{seen}");
    assert!(!seen.contains("ref refs/remotes/origin/feature"), "{seen}");
    assert!(!d.agent_data().join("fetch").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1193_a_branch_bundle_the_bucket_does_not_hold_stops_the_run_before_any_model_call() {
    let mut d = Direct::start(Opts::default()).await;
    with_members(&mut d, members());
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(d.prompts_received().is_empty(), "no model call");
    let detail = s.detail.unwrap();
    assert!(detail.contains("feature/login"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1217_a_fetch_branch_that_nests_with_the_base_stops_the_setup_before_any_download() {
    // Issue 1217: the stored request names base main and fetches main/x; agentd's setup checks the list with that base before it reads a
    // bundle, so the run ends with the sentence that names both branches and no model call (the bucket holds no bundle for it either).
    let mut d = Direct::start(Opts::default()).await;
    with_members(
        &mut d,
        json!({"target": {"mode": "repo", "repo": "cc:hamh-e2e-python-calc"}, "baseRef": "main", "fetchBranches": ["main/x"]}),
    );
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(d.prompts_received().is_empty(), "no model call");
    let detail = s.detail.unwrap();
    assert!(
        detail.contains("--fetch-branch main/x nests with the run's base branch main"),
        "{detail}"
    );
}

/// Why a run with the engine as another user than agentd's (the uid split: agentd as root, the engine through `setpriv` as `nobody`)
/// cannot happen here, or `None` when it can: `/usr/bin/setpriv`, a process that holds CAP_SETUID, CAP_SETGID and CAP_CHOWN (a root that
/// keeps its capabilities), and a scratch folder whose parents the engine user may search.
fn uid_split_missing() -> Option<String> {
    const CHOWN: u64 = 1 << 0;
    const SETGID: u64 = 1 << 6;
    const SETUID: u64 = 1 << 7;
    if !Path::new("/usr/bin/setpriv").is_file() {
        return Some("/usr/bin/setpriv is not installed".into());
    }
    let euid = rustix::process::geteuid().as_raw();
    let caps = std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("CapEff:"))
        .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
        .unwrap_or(0);
    if euid != 0 || caps & (CHOWN | SETGID | SETUID) != CHOWN | SETGID | SETUID {
        return Some(format!(
            "agentd must run as root with CAP_SETUID, CAP_SETGID and CAP_CHOWN to start the engine as another user (euid {euid}, CapEff {caps:016x}); run it as root in a container (crates/agentd/AGENTS.md)"
        ));
    }
    for dir in std::env::temp_dir().ancestors() {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir).map_or(0, |m| m.permissions().mode());
        if mode & 0o001 == 0 {
            return Some(format!(
                "the engine user may not search {} (mode {mode:o}); point TMPDIR at a folder whose parents others may search",
                dir.display()
            ));
        }
    }
    None
}

/// Issue 1217 (the gap of issue 1193's review): the whole run with the engine as another user than agentd's. agentd runs as root, step 8 of
/// the setup gives the engine user (`nobody`, 65534) the clone with the fetched refs (`chown_tree`), and the engine's own git, as that user,
/// sees `origin/feature/login` with its history (`git merge-base --is-ancestor <tip> origin/feature/login` exits 0) and its `git fetch
/// origin` ends with the session's sentence, never with a permission error of agentd's private bundle. Where the rights are missing the test
/// prints one `NOT RUN:` line with the reason and passes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1217_the_engine_user_reads_the_fetched_branch_as_another_user_than_agentd() {
    if let Some(why) = uid_split_missing() {
        eprintln!("NOT RUN: the fetch with the engine as another user than agentd's: {why}");
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tip_path = scratch.path().join("tip.txt");
    std::fs::write(&tip_path, "unset").unwrap();
    let mut d = Direct::start(Opts {
        edit_cfg: Some(Box::new(|c| c.engine_user = Some("nobody".into()))),
        ..opts(&tip_path)
    })
    .await;
    {
        // The engine user passes through the rig's folder to its own folders, as through `/var/lib/agentd/<run>/direct`.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&d.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (bytes, first, tip) = feature_bundle(&d);
    std::fs::write(&tip_path, &tip).unwrap();
    d.aws.put(&s3::fetch_bundle_key(RUN, 0), bytes);
    with_members(&mut d, members());
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    let seen = probe(&d);
    // TRIGGER PRESENT: the engine ran as the engine user, not as agentd (root).
    let engine_uid = Command::new("id")
        .args(["-u", "nobody"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap();
    assert_ne!(engine_uid, "0");
    assert!(
        seen.lines().any(|l| l == format!("uid={engine_uid}")),
        "the engine ran as {engine_uid}: {seen}"
    );
    // The engine user's own git reads the fetched refs and their objects.
    assert!(
        seen.contains(&format!("ref refs/remotes/origin/feature/login {tip}")),
        "{seen}"
    );
    assert!(seen.contains("is-ancestor=0"), "{seen}");
    // Its fetch says why it cannot, and no permission error of agentd's path.
    assert!(seen.contains(NO_FETCH), "{seen}");
    assert!(!seen.contains("Permission denied"), "{seen}");
    assert!(!seen.contains("input.bundle"), "{seen}");
    assert!(seen.contains("fetch=128"), "{seen}");
    // The clone the engine user was given holds the branch with its first commit.
    git(
        &d.worktree(),
        &[
            "-c",
            "safe.directory=*",
            "merge-base",
            "--is-ancestor",
            &first,
            "refs/remotes/origin/feature/login",
        ],
    );
}
