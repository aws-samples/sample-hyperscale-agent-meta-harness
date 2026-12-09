//! Issue 1207: a repository the run reads (`--read cc:<name>[@<branch>]`, the request's `readRepos`) comes with its history. The repo-gateway
//! staged it as `runs/<run>/input/read/<name>.bundle` (the whole branch, `HEAD` on it, no prerequisite); before the engine starts, agentd's
//! setup fetches that branch into the session's clone as `refs/remotes/read/<name>/<branch>`, beside the read-only folder copy of issue 1082.
//! The engine's own git sees the branch at its tip with its history, and a merge or a cherry-pick from it works in the clone. Nothing of the
//! ref is delivered: the run's bundle names only the harness's branch, and only what the engine merged into that branch reaches it. The
//! attachments index names each copy's ref. A session without room for the copy's objects stops the run before the engine starts.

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
use std::process::{Command, Output};

const NAME: &str = "hamh-e2e-zoocode-upstream";

fn git_out(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "safe.directory=*",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_out(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// The repository the run reads: a clone of the rig's base (`<dir>/python-calc` at `main`, whose bundle is the run's base) with two commits
/// of its own on `branch`, each adding a file, bundled the repo-gateway's way (`stage_read` in crates/delivery/src/gateway.rs): `HEAD` on the
/// branch and the branch, with no prerequisite. Returns the bundle's bytes, the first commit and the tip.
fn upstream_bundle(d: &Direct, branch: &str) -> (Vec<u8>, String, String) {
    let src = d.dir.join(format!("upstream-{branch}"));
    let base = d.dir.join("python-calc");
    git(
        &d.dir,
        &[
            "clone",
            "-q",
            "-b",
            "main",
            base.to_str().unwrap(),
            src.to_str().unwrap(),
        ],
    );
    if branch != "main" {
        git(&src, &["checkout", "-q", "-b", branch]);
    }
    std::fs::write(src.join("upstream_one.py"), "ONE = 1\n").unwrap();
    git(&src, &["add", "upstream_one.py"]);
    git(&src, &["commit", "-q", "-m", "upstream: add one"]);
    let first = git(&src, &["rev-parse", "HEAD"]);
    std::fs::write(src.join("upstream_two.py"), "TWO = 2\n").unwrap();
    git(&src, &["add", "upstream_two.py"]);
    git(&src, &["commit", "-q", "-m", "upstream: add two"]);
    let tip = git(&src, &["rev-parse", "HEAD"]);
    let out = d.dir.join(format!("read-{branch}.bundle"));
    git(
        &src,
        &[
            "bundle",
            "create",
            "-q",
            out.to_str().unwrap(),
            "HEAD",
            &format!("refs/heads/{branch}"),
        ],
    );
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

fn read_member(branch: Option<&str>) -> Value {
    match branch {
        Some(b) => json!({"readRepos": [{"repo": format!("cc:{NAME}"), "ref": b}]}),
        None => json!({"readRepos": [{"repo": format!("cc:{NAME}")}]}),
    }
}

/// Writes the file the probe reads: the ref, the commit to look for in it, and the action (`merge`, `pick:<commit>` or nothing).
fn probe_input(file: &Path, git_ref: &str, first: &str, action: &str) {
    std::fs::write(file, format!("{git_ref}\n{first}\n{action}\n")).unwrap();
}

/// The options of a run whose engine wrapper runs the read probe on the file `input`.
fn opts(input: &Path) -> Opts {
    Opts {
        engine_env: vec![("WRAP_READ_PROBE", input.display().to_string())],
        ..Opts::default()
    }
}

fn probe(d: &Direct) -> String {
    std::fs::read_to_string(d.agent_data().join("home/read-probe.txt")).unwrap_or_default()
}

/// A run that reads the upstream bundle of `branch` (named in the request when `named`) with a probe of `action` (`<first>` in it stands for
/// the first commit), run to its end. Returns the rig, the first commit and the tip.
async fn read_run(
    scratch: &Path,
    branch: &str,
    named: Option<&str>,
    action: &str,
) -> (Direct, String, String) {
    let input = scratch.join("read-probe-input.txt");
    probe_input(&input, "unset", "unset", "");
    let mut d = Direct::start(opts(&input)).await;
    let (bytes, first, tip) = upstream_bundle(&d, branch);
    probe_input(
        &input,
        &format!("refs/remotes/read/{NAME}/{branch}"),
        &first,
        &action.replace("<first>", &first),
    );
    d.aws.put(&s3::read_bundle_key(RUN, NAME), bytes);
    with_members(&mut d, read_member(named));
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{:?}\n{}",
        d.summary().detail,
        d.engine_trace()
    );
    (d, first, tip)
}

/// What the run delivered: the refs of its bundle (`git bundle list-heads`) and, for each of `commits`, whether the head of the bundle's
/// one branch reaches it.
fn delivered(d: &Direct, commits: &[&str]) -> (String, Vec<bool>) {
    let bundle = d.bundle_file().unwrap();
    let heads = git(&d.dir, &["bundle", "list-heads", bundle.to_str().unwrap()]);
    let look = tempfile::tempdir().unwrap();
    git(look.path(), &["init", "-q", "--bare"]);
    git(
        look.path(),
        &[
            "fetch",
            "-q",
            "--no-tags",
            bundle.to_str().unwrap(),
            "+refs/heads/*:refs/heads/*",
        ],
    );
    let branches = git(
        look.path(),
        &["for-each-ref", "--format=%(refname)", "refs/heads"],
    );
    assert_eq!(branches.lines().count(), 1, "{branches}");
    let reaches = commits
        .iter()
        .map(|c| {
            git_out(look.path(), &["merge-base", "--is-ancestor", c, &branches])
                .status
                .success()
        })
        .collect();
    (heads, reaches)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_the_engine_sees_read_name_main_at_its_tip_with_its_history() {
    let scratch = tempfile::tempdir().unwrap();
    let (d, first, tip) = read_run(scratch.path(), "main", None, "").await;
    let seen = probe(&d);
    // The engine's own git sees the branch at its tip, and the first commit as its ancestor.
    assert!(
        seen.contains(&format!("ref refs/remotes/read/{NAME}/main {tip}")),
        "{seen}"
    );
    assert!(seen.contains("is-ancestor=0"), "{seen}");
    let wt = d.worktree();
    assert_eq!(
        git(
            &wt,
            &["rev-parse", &format!("refs/remotes/read/{NAME}/main")]
        ),
        tip
    );
    git(
        &wt,
        &[
            "merge-base",
            "--is-ancestor",
            &first,
            &format!("read/{NAME}/main"),
        ],
    );
    // The folder copy is there as it was, without `.git`, and its bundle stays where the hook read it.
    let copy = d.agent_data().join("context/read-repos").join(NAME);
    assert_eq!(
        std::fs::read_to_string(copy.join("upstream_two.py")).unwrap(),
        "TWO = 2\n"
    );
    assert!(!copy.join(".git").exists());
    assert!(
        d.agent_data()
            .join("read-bundles")
            .join(format!("{NAME}.bundle"))
            .is_file()
    );
    // No remote was added: the clone's one remote is the sealed origin.
    assert_eq!(git(&wt, &["remote"]), "origin");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_the_run_s_bundle_names_no_read_ref_and_its_head_does_not_reach_the_tip() {
    let scratch = tempfile::tempdir().unwrap();
    let (d, first, tip) = read_run(scratch.path(), "main", None, "").await;
    // TRIGGER PRESENT: the engine saw the read branch in its clone.
    let seen = probe(&d);
    assert!(
        seen.contains(&format!("ref refs/remotes/read/{NAME}/main {tip}")),
        "{seen}"
    );
    let (heads, reaches) = delivered(&d, &[&tip, &first]);
    assert!(
        !heads.contains("read/") && !heads.contains("remotes") && !heads.contains(&tip),
        "{heads}"
    );
    assert_eq!(
        reaches,
        [false, false],
        "the delivered branch holds no read commit"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_a_merge_of_the_read_ref_works_and_is_delivered_as_the_engine_s_own_commit() {
    let scratch = tempfile::tempdir().unwrap();
    let (d, _first, tip) = read_run(scratch.path(), "main", None, "merge").await;
    let seen = probe(&d);
    assert!(seen.contains("merge=0"), "{seen}");
    assert_eq!(
        std::fs::read_to_string(d.worktree().join("upstream_two.py")).unwrap(),
        "TWO = 2\n"
    );
    // What the engine merged into its own branch is delivered; the read ref itself is not named.
    let (heads, reaches) = delivered(&d, &[&tip]);
    assert!(
        !heads.contains("read/") && !heads.contains("remotes"),
        "{heads}"
    );
    assert_eq!(reaches, [true], "the merge brings the read branch in");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_a_cherry_pick_from_the_read_ref_works_in_the_clone() {
    let scratch = tempfile::tempdir().unwrap();
    let (d, first, tip) = read_run(scratch.path(), "main", None, "pick:<first>").await;
    let seen = probe(&d);
    assert!(seen.contains("pick=0"), "{seen}");
    let wt = d.worktree();
    assert_eq!(
        std::fs::read_to_string(wt.join("upstream_one.py")).unwrap(),
        "ONE = 1\n"
    );
    assert!(!wt.join("upstream_two.py").exists(), "only the one commit");
    // A cherry-pick is a new commit of the engine's: the delivered branch holds its change and neither read commit.
    let (_, reaches) = delivered(&d, &[&tip, &first]);
    assert_eq!(reaches, [false, false]);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_a_named_branch_lands_at_read_name_release() {
    let scratch = tempfile::tempdir().unwrap();
    let (d, _first, tip) = read_run(scratch.path(), "release", Some("release"), "").await;
    let seen = probe(&d);
    assert!(
        seen.contains(&format!("ref refs/remotes/read/{NAME}/release {tip}")),
        "{seen}"
    );
    assert!(
        !seen.contains(&format!("refs/remotes/read/{NAME}/main")),
        "{seen}"
    );
    assert!(seen.contains("is-ancestor=0"), "{seen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_the_index_names_each_copy_s_ref_in_the_clone() {
    let scratch = tempfile::tempdir().unwrap();
    let (d, _first, tip) = read_run(scratch.path(), "main", None, "").await;
    let dir = d.agent_data().join("context/attachments");
    let index: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("INDEX.json")).unwrap()).unwrap();
    assert_eq!(index["repos"][0]["repo"], format!("cc:{NAME}"));
    assert_eq!(index["repos"][0]["commit"], tip);
    assert_eq!(
        index["repos"][0]["cloneRef"],
        format!("refs/remotes/read/{NAME}/main")
    );
    let md = std::fs::read_to_string(dir.join("INDEX.md")).unwrap();
    let row = md
        .lines()
        .find(|l| l.contains(&format!("cc:{NAME}")))
        .unwrap();
    assert!(row.contains(&format!("read/{NAME}/main")), "{row}");
    assert!(!md.contains("without its history"), "{md}");
    assert!(
        md.contains("read/<name>/<branch>")
            && md.contains("only what you merge into your own branch is delivered"),
        "{md}"
    );
    // The event of the copies is the one it was: no member for the ref.
    let ev: Vec<Value> = d
        .aws
        .progress("read-repos")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert!(ev[0]["repos"][0].get("cloneRef").is_none(), "{ev:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_a_run_without_read_has_no_refs_remotes_read() {
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join("read-probe-input.txt");
    // The probe asks about `HEAD`, so its own words name no read ref.
    probe_input(&input, "HEAD", "HEAD", "");
    let d = Direct::start(opts(&input)).await;
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let seen = probe(&d);
    // TRIGGER PRESENT: the probe ran in the engine's process.
    assert!(seen.contains("uid="), "{seen}");
    assert!(!seen.contains("refs/remotes/read"), "{seen}");
    assert_eq!(
        git(
            &d.worktree(),
            &["for-each-ref", "--format=%(refname)", "refs/remotes/read"]
        ),
        ""
    );
    assert!(!d.agent_data().join("read-bundles").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1207_a_session_without_room_for_the_copy_stops_the_run_before_the_engine_starts() {
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join("read-probe-input.txt");
    probe_input(&input, "unset", "unset", "");
    let mut d = Direct::start(Opts {
        // The low-room mark at its ceiling (16 TiB): no disk keeps that much free beside the copy.
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.disk_low_mb = agentd::direct::disk::MAX_MB;
        })),
        ..opts(&input)
    })
    .await;
    let (bytes, _first, _tip) = upstream_bundle(&d, "main");
    let size = bytes.len();
    d.aws.put(&s3::read_bundle_key(RUN, NAME), bytes);
    with_members(&mut d, read_member(None));
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(d.prompts_received().is_empty(), "no model call");
    let detail = s.detail.unwrap();
    assert!(
        detail.contains(&format!("read repositories: cc:{NAME}: "))
            && detail.contains("bytes free")
            && detail.contains(&format!("{size} bytes")),
        "{detail}"
    );
    assert!(probe(&d).is_empty(), "the engine never started");
    assert_eq!(
        git(
            &d.worktree(),
            &["for-each-ref", "--format=%(refname)", "refs/remotes/read"]
        ),
        "",
        "nothing was fetched"
    );
}

/// Why a run with the engine as another user than agentd's (the uid split: agentd as root, the engine through `setpriv` as `nobody`)
/// cannot happen here, or `None` when it can: the rule of `i1193_fetch_branches::uid_split_missing`.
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
                "{} cannot be searched by the engine user (mode {mode:o}); point TMPDIR at a folder whose parents others may search",
                dir.display()
            ));
        }
    }
    None
}

/// The whole run with the engine as another user than agentd's: agentd runs as root, step 8 of the setup gives the engine user (`nobody`)
/// the clone with the read ref and its objects (`chown_tree`), and the engine's own git, as that user, sees `read/<name>/main` with its
/// history and merges it into its branch. Where the rights are missing the test prints one `NOT RUN:` line with the reason and passes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1207_the_engine_user_merges_the_read_branch_as_another_user_than_agentd() {
    if let Some(why) = uid_split_missing() {
        eprintln!(
            "NOT RUN: the read branch merged with the engine as another user than agentd's: {why}"
        );
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let input = scratch.path().join("read-probe-input.txt");
    probe_input(&input, "unset", "unset", "");
    let mut d = Direct::start(Opts {
        edit_cfg: Some(Box::new(|c| c.engine_user = Some("nobody".into()))),
        ..opts(&input)
    })
    .await;
    {
        // The engine user passes through the rig's folder to its own folders, as through `/var/lib/agentd/<run>/direct`.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&d.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (bytes, first, tip) = upstream_bundle(&d, "main");
    probe_input(
        &input,
        &format!("refs/remotes/read/{NAME}/main"),
        &first,
        "merge",
    );
    d.aws.put(&s3::read_bundle_key(RUN, NAME), bytes);
    with_members(&mut d, read_member(None));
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
    // The engine user's own git reads the ref and its objects and merges them into its own branch.
    assert!(
        seen.contains(&format!("ref refs/remotes/read/{NAME}/main {tip}")),
        "{seen}"
    );
    assert!(seen.contains("is-ancestor=0"), "{seen}");
    assert!(seen.contains("merge=0"), "{seen}");
    assert!(!seen.contains("Permission denied"), "{seen}");
    let (heads, reaches) = delivered(&d, &[&tip]);
    assert!(!heads.contains("read/"), "{heads}");
    assert_eq!(reaches, [true], "the engine user's merge is delivered");
}

#[test]
fn i1207_one_rule_picks_the_branch_and_the_clone_ref_and_the_room_keeps_the_low_mark() {
    use agentd::direct::attachments::repos::{branch_in, clone_ref, room_for};
    use harness_protocol::direct::ReadRepo;
    let item = |b: Option<&str>| -> ReadRepo {
        serde_json::from_value(match b {
            Some(b) => json!({"repo": format!("cc:{NAME}"), "ref": b}),
            None => json!({"repo": format!("cc:{NAME}")}),
        })
        .unwrap()
    };
    let heads = "aaa HEAD\nbbb refs/heads/main\naaa refs/heads/release\n";
    // No branch named: the branch HEAD stands on, never the first one listed.
    assert_eq!(
        branch_in(&item(None), heads).unwrap(),
        ("refs/heads/release".to_string(), "aaa".to_string())
    );
    assert_eq!(
        branch_in(&item(Some("main")), heads).unwrap(),
        ("refs/heads/main".to_string(), "bbb".to_string())
    );
    assert!(
        branch_in(&item(Some("gone")), heads)
            .unwrap_err()
            .contains("refs/heads/gone")
    );
    assert_eq!(
        clone_ref(NAME, "refs/heads/feature/x"),
        format!("refs/remotes/read/{NAME}/feature/x")
    );
    const MIB: u64 = 1024 * 1024;
    assert!(room_for(10, 512 * MIB + 10, 512).is_ok());
    let e = room_for(11, 512 * MIB + 10, 512).unwrap_err();
    assert!(e.contains("11 bytes") && e.contains("bytes free"), "{e}");
    assert!(
        room_for(u64::MAX, u64::MAX, 1).is_err(),
        "a sum past the largest number is no room"
    );
}

/// [`upstream_bundle`] of `main` whose first commit adds `size` bytes that do not compress (a xorshift stream), so the bundle is larger
/// than `size`.
fn large_upstream_bundle(d: &Direct, size: usize) -> Vec<u8> {
    let src = d.dir.join("upstream-large");
    let base = d.dir.join("python-calc");
    git(
        &d.dir,
        &[
            "clone",
            "-q",
            "-b",
            "main",
            base.to_str().unwrap(),
            src.to_str().unwrap(),
        ],
    );
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let data: Vec<u8> = (0..size)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect();
    std::fs::write(src.join("data.bin"), data).unwrap();
    git(&src, &["add", "data.bin"]);
    git(&src, &["commit", "-q", "-m", "upstream: add data"]);
    let out = d.dir.join("read-large.bundle");
    git(
        &src,
        &[
            "bundle",
            "create",
            "-q",
            out.to_str().unwrap(),
            "HEAD",
            "refs/heads/main",
        ],
    );
    std::fs::read(&out).unwrap()
}

/// The session's storage of a microVM shows no use to `statvfs`, so agentd measures its files against `AGENTD_WORKSPACE_LIMIT_MB` (the
/// mount's hard limit less a margin). A read history that would take the files past that mark stops the run before the engine starts,
/// however much `statvfs` says is free.
#[tokio::test(flavor = "multi_thread")]
async fn i1207_a_history_that_would_fill_the_session_storage_stops_the_run_before_the_engine_starts()
 {
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join("read-probe-input.txt");
    probe_input(&input, "unset", "unset", "");
    let mut d = Direct::start(Opts {
        // The storage counts as full at 2 MiB; the root volume's low mark is off, so only the storage's mark can refuse.
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.workspace_limit_mb = 2;
            c.direct.disk_low_mb = 0;
        })),
        ..opts(&input)
    })
    .await;
    let bytes = large_upstream_bundle(&d, 3 * 1024 * 1024);
    d.aws.put(&s3::read_bundle_key(RUN, NAME), bytes);
    with_members(&mut d, read_member(None));
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(d.prompts_received().is_empty(), "no model call");
    let detail = s.detail.unwrap();
    assert!(
        detail.contains(&format!("read repositories: cc:{NAME}: ")) && detail.contains("2 MiB"),
        "{detail}"
    );
    assert!(probe(&d).is_empty(), "the engine never started");
    assert_eq!(
        git(
            &d.worktree(),
            &["for-each-ref", "--format=%(refname)", "refs/remotes/read"]
        ),
        "",
        "nothing was fetched"
    );
}

#[test]
fn i1207_the_storage_rule_counts_the_files_and_the_history_below_the_limit() {
    use agentd::direct::attachments::repos::storage_room_for;
    const MIB: u64 = 1024 * 1024;
    assert!(storage_room_for(MIB - 1, Some(1), 2).is_ok());
    let e = storage_room_for(MIB, Some(1), 2).unwrap_err();
    assert!(
        e.contains("1 MiB of files") && e.contains("limit of 2 MiB"),
        "{e}"
    );
    // 0 switches the rule off, and a storage that was not measured is never read as full.
    assert!(storage_room_for(u64::MAX, Some(u64::MAX), 0).is_ok());
    assert!(storage_room_for(u64::MAX, None, 2).is_ok());
    assert!(
        storage_room_for(u64::MAX, Some(u64::MAX), 2).is_err(),
        "a sum past the largest number is no room"
    );
}
