//! Issue 1239: two runs from one base each commit their lifecycle records at the same paths (`.ham/lifecycle/GOAL.md`, `LOG.md`, the red
//! records and `.ham/context/INDEX.md`), so a merge of one run's branch into the other conflicts on those paths. A run started with
//! `--fetch-branch` gets the supported step from the harness, one line before its first prompt: it merges the branch, keeps this run's
//! records as HEAD has them, and puts the merged branch's records, unchanged and taken from the branch's tip, in
//! `<records>/lifecycle/runs/<its run id>/`. These tests run the step's exact commands (`fetch_branches::merged_records_step`, the text the
//! line holds) in plain git repositories, with and without the record files in the base, and check the line of a whole run.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::fetch_branches::{
    MERGED_RECORDS_NAME, merged_records_line, merged_records_step, merged_run_folder,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ENV: [(&str, &str); 6] = [
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
];

fn git_out(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .envs(ENV)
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

fn write(repo: &Path, path: &str, bytes: &[u8]) {
    let p = repo.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// The files of `rev` below `prefix`, path relative to `prefix` -> bytes.
fn files_at(repo: &Path, rev: &str, prefix: &str) -> BTreeMap<String, Vec<u8>> {
    let listing = git_out(
        repo,
        &["ls-tree", "-r", "-z", "--name-only", rev, "--", prefix],
    );
    assert!(listing.status.success());
    let mut out = BTreeMap::new();
    for path in listing.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8(path.to_vec()).unwrap();
        let blob = git_out(repo, &["cat-file", "blob", &format!("{rev}:{path}")]);
        assert!(blob.status.success());
        let rel = path
            .strip_prefix(&format!("{prefix}/"))
            .unwrap()
            .to_string();
        out.insert(rel, blob.stdout);
    }
    out
}

/// The records of one run: its card, log, context index, a research note and red records of the numbers 01 and 02 (01 with the same name in
/// both runs and other bytes). `who` makes the bytes differ; the log has CRLF line ends and no newline at its end.
fn records(repo: &Path, who: &str, slug: &str) {
    write(
        repo,
        ".ham/lifecycle/GOAL.md",
        format!("# Goal of {who}\nSPECIFIC: {who}\n").as_bytes(),
    );
    write(
        repo,
        ".ham/lifecycle/LOG.md",
        format!("RUN | pytest -q | exit 1 | pass 0 fail 1 | {who} red\r\nRUN | pytest -q | exit 0 | pass 1 fail 0 | {who} green").as_bytes(),
    );
    write(
        repo,
        ".ham/context/INDEX.md",
        format!("| file | {who} |\n").as_bytes(),
    );
    write(
        repo,
        ".ham/research/01-notes.md",
        format!("# Notes of {who}\n").as_bytes(),
    );
    write(
        repo,
        ".ham/lifecycle/red/01-first.txt",
        format!("command: pytest -q\nexit: 1\nfailure: {who}\n").as_bytes(),
    );
    write(
        repo,
        &format!(".ham/lifecycle/red/02-{slug}.txt"),
        format!("command: pytest -q\nexit: 1\nfailure: {who} 2\n").as_bytes(),
    );
}

/// A repository with `main` (the base) and two runs from it: this run on `main`, and the other run's branch fetched as
/// `refs/remotes/origin/<branch>`. With `base_records` the base already holds the card, the log and the context index. Returns the
/// repository, this run's head and the other run's head.
fn two_runs(dir: &Path, branch: &str, base_records: bool) -> (PathBuf, String, String) {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    write(&repo, "src/calc.py", b"def add(a, b):\n    return a + b\n");
    if base_records {
        write(&repo, ".ham/lifecycle/GOAL.md", b"# Goal of the base\n");
        write(
            &repo,
            ".ham/lifecycle/LOG.md",
            b"RUN | pytest -q | exit 0 | pass 1 fail 0 | base\n",
        );
        write(&repo, ".ham/context/INDEX.md", b"| file | base |\n");
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    git(&repo, &["checkout", "-q", "-b", "other"]);
    records(&repo, "the other run", "other");
    write(&repo, "src/billing.py", b"def bill():\n    return 1\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "the other run"]);
    let theirs = git(&repo, &["rev-parse", "HEAD"]);
    git(
        &repo,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            &theirs,
        ],
    );
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["branch", "-q", "-D", "other"]);
    records(&repo, "this run", "this");
    write(&repo, "src/login.py", b"def login():\n    return True\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "this run"]);
    let ours = git(&repo, &["rev-parse", "HEAD"]);
    (repo, ours, theirs)
}

const THREE: [&str; 3] = [
    ".ham/context/INDEX.md",
    ".ham/lifecycle/GOAL.md",
    ".ham/lifecycle/LOG.md",
];

fn unmerged(repo: &Path) -> String {
    git(repo, &["diff", "--name-only", "--diff-filter=U"])
}

/// Runs the step exactly as the line gives it: `sh -c '<step>' <name> <branch>`.
fn run_step(repo: &Path, branch: &str) -> Output {
    Command::new("sh")
        .args([
            "-c",
            &merged_records_step(".ham"),
            MERGED_RECORDS_NAME,
            branch,
        ])
        .current_dir(repo)
        .envs(ENV)
        .output()
        .unwrap()
}

/// The red records directly in the red folder of `rev`, as the self-check reads them (`red/*.txt`, no folder below).
fn red_records_at(repo: &Path, rev: &str) -> BTreeMap<String, Vec<u8>> {
    files_at(repo, rev, ".ham/lifecycle/red")
        .into_iter()
        .filter(|(p, _)| !p.contains('/') && p.ends_with(".txt"))
        .collect()
}

/// Two runs of one base, merged by the step: a merge commit of both heads, none of the three paths unmerged, both record sets byte for
/// byte, the merged set in the folder named by the run id, and this run's red folder holding only this run's red records.
fn merges_both_record_sets(base_records: bool) {
    let dir = tempfile::tempdir().unwrap();
    let run = "01M9CW15B2752R5Z5S12OTHER1";
    let branch = format!("harness/{run}");
    let (repo, ours, theirs) = two_runs(dir.path(), &branch, base_records);
    // TRIGGER PRESENT: a plain merge of the two runs leaves the three record paths unmerged.
    let plain = git_out(
        &repo,
        &[
            "merge",
            "--no-commit",
            "--no-ff",
            &format!("origin/{branch}"),
        ],
    );
    assert!(!plain.status.success());
    let conflicts = unmerged(&repo);
    for path in THREE {
        assert!(
            conflicts.lines().any(|l| l == path),
            "{base_records}: {conflicts}"
        );
    }
    git(&repo, &["merge", "--abort"]);
    // The step, then the commit the line asks for.
    let out = run_step(&repo, &branch);
    assert!(
        out.status.success(),
        "{base_records}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(unmerged(&repo), "", "{base_records}");
    git(&repo, &["commit", "-q", "--no-edit"]);
    let parents = git(&repo, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(
        parents,
        format!("{} {ours} {theirs}", git(&repo, &["rev-parse", "HEAD"]))
    );
    let folder = format!(".ham/lifecycle/runs/{run}");
    assert_eq!(merged_run_folder(&branch), run);
    for sub in ["lifecycle", "research", "context"] {
        // This run's records stay where they are, as its own head had them; the merged set leaves this run's lifecycle folder as it was.
        let mine: BTreeMap<_, _> = files_at(&repo, "HEAD", &format!(".ham/{sub}"))
            .into_iter()
            .filter(|(p, _)| !p.starts_with("runs/"))
            .collect();
        assert_eq!(
            mine,
            files_at(&repo, &ours, &format!(".ham/{sub}")),
            "{base_records}: {sub}"
        );
        // The merged branch's records, byte for byte as its tip had them, below the folder of its run id.
        assert_eq!(
            files_at(&repo, "HEAD", &format!("{folder}/{sub}")),
            files_at(&repo, &theirs, &format!(".ham/{sub}")),
            "{base_records}: {sub}"
        );
    }
    // The red records of equal numbers did not join: this run's red folder holds this run's own.
    assert_eq!(red_records_at(&repo, "HEAD"), red_records_at(&repo, &ours));
    assert_eq!(red_records_at(&repo, "HEAD").len(), 2);
    // The product files of both runs are in the merge.
    for f in ["src/login.py", "src/billing.py", "src/calc.py"] {
        assert!(repo.join(f).is_file(), "{f}");
    }
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}

#[test]
fn i1239_two_runs_from_a_base_that_holds_the_three_files_merge_without_a_record_conflict() {
    merges_both_record_sets(true);
}

#[test]
fn i1239_two_runs_from_a_base_without_records_merge_without_a_record_conflict() {
    merges_both_record_sets(false);
}

/// A branch of another name is filed under its name, each `/` as `-`; a conflict of a product file is left for the engine.
#[test]
fn i1239_a_branch_of_another_name_is_filed_by_its_name_and_a_product_conflict_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, _, theirs) = two_runs(dir.path(), "feature/billing", true);
    assert_eq!(merged_run_folder("feature/billing"), "feature-billing");
    assert_eq!(merged_run_folder("refs/heads/harness/01X"), "01X");
    // Both runs change one product line: that conflict is the engine's to resolve.
    write(&repo, "src/calc.py", b"def add(a, b):\n    return b + a\n");
    git(&repo, &["commit", "-q", "-am", "this run changes add"]);
    git(&repo, &["checkout", "-q", "-b", "tmp", &theirs]);
    write(
        &repo,
        "src/calc.py",
        b"def add(a, b):\n    return a + b + 0\n",
    );
    git(&repo, &["commit", "-q", "-am", "the other run changes add"]);
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/feature/billing", &tip],
    );
    git(&repo, &["checkout", "-q", "main"]);
    let out = run_step(&repo, "feature/billing");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(unmerged(&repo), "src/calc.py");
    assert_eq!(
        git(
            &repo,
            &[
                "ls-files",
                "--",
                ".ham/lifecycle/runs/feature-billing/lifecycle/GOAL.md"
            ]
        ),
        ".ham/lifecycle/runs/feature-billing/lifecycle/GOAL.md"
    );
}

/// The step refuses (exit 2) while this run's records hold a change that is not committed: it starts no merge and leaves the records as they are.
#[test]
fn i1239_the_step_refuses_while_the_records_of_this_run_are_not_committed() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, ours, _) = two_runs(dir.path(), "harness/01RUNOTHER", true);
    write(
        &repo,
        ".ham/lifecycle/LOG.md",
        b"RUN | pytest -q | exit 0 | pass 1 fail 0 | not committed\n",
    );
    let out = run_step(&repo, "harness/01RUNOTHER");
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains(MERGED_RECORDS_NAME));
    assert!(
        !git_out(&repo, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
            .status
            .success(),
        "no merge was started"
    );
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), ours);
    assert_eq!(
        std::fs::read(repo.join(".ham/lifecycle/LOG.md")).unwrap(),
        b"RUN | pytest -q | exit 0 | pass 1 fail 0 | not committed\n"
    );
}

/// A record file of the branch that is executable keeps its mode in the copy, and a file whose name `git ls-tree` quotes (a name with a
/// character outside ASCII) is left out, while the other files of the set are copied.
#[test]
fn i1239_the_copy_keeps_an_executable_mode_and_leaves_out_a_quoted_name() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, _, _) = two_runs(dir.path(), "harness/01RUNOTHER", false);
    git(
        &repo,
        &["checkout", "-q", "-b", "tip", "origin/harness/01RUNOTHER"],
    );
    write(
        &repo,
        ".ham/lifecycle/red/03-run.sh",
        b"#!/bin/sh\necho red\n",
    );
    let mut perm = std::fs::metadata(repo.join(".ham/lifecycle/red/03-run.sh"))
        .unwrap()
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
    std::fs::set_permissions(repo.join(".ham/lifecycle/red/03-run.sh"), perm).unwrap();
    write(
        &repo,
        ".ham/lifecycle/red/04-caf\u{e9}.txt",
        b"command: x\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "more records"]);
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/harness/01RUNOTHER", &tip],
    );
    git(&repo, &["checkout", "-q", "main"]);
    let out = run_step(&repo, "harness/01RUNOTHER");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(unmerged(&repo), "");
    let staged = git(
        &repo,
        &[
            "ls-files",
            "-s",
            "--",
            ".ham/lifecycle/runs/01RUNOTHER/lifecycle/red",
        ],
    );
    assert!(
        staged
            .lines()
            .any(|l| l.starts_with("100755 ") && l.ends_with("/red/03-run.sh")),
        "{staged}"
    );
    let copied: Vec<String> = git(
        &repo,
        &[
            "-c",
            "core.quotePath=false",
            "ls-files",
            "--",
            ".ham/lifecycle/runs/",
        ],
    )
    .lines()
    .map(str::to_string)
    .collect();
    let mut expected: Vec<String> = files_at(&repo, &tip, ".ham")
        .into_keys()
        .filter(|p| !p.contains('\u{e9}'))
        .map(|p| format!(".ham/lifecycle/runs/01RUNOTHER/{p}"))
        .collect();
    expected.sort();
    assert_eq!(copied, expected);
    git(&repo, &["commit", "-q", "--no-edit"]);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}

/// The line names the step and the folder, for the run's records folder, and holds no single quote inside the quoted step.
#[test]
fn i1239_the_line_carries_the_step_for_the_records_folder() {
    let line = merged_records_line("docs");
    let step = merged_records_step("docs");
    assert!(
        line.contains(&format!("sh -c '{step}' {MERGED_RECORDS_NAME} <branch>")),
        "{line}"
    );
    assert!(!step.contains('\''), "{step}");
    assert!(step.contains("R=\"docs\""), "{step}");
    assert!(line.contains("docs/lifecycle/runs/<run id>/"), "{line}");
    assert_eq!(harness_protocol::direct::banned_claim_word(&line), None);
}

// ---- the line of a whole run, against the fake engine ----------------------------------------------------------------------------

use direct_support::{Direct, Opts, RUN};
use harness_protocol::store::s3;
use serde_json::{Value, json};

/// The rig's source repository gains `feature/login` with one commit on the base, bundled the repo-gateway's way (the branch at
/// `refs/hamh/fetch/0`, the base left out).
fn feature_bundle(d: &Direct) -> Vec<u8> {
    let src = d.dir.join("python-calc");
    let base = git(&src, &["rev-parse", "main"]);
    git(&src, &["checkout", "-q", "-b", "feature/login", &base]);
    write(&src, "login.py", b"def login():\n    return True\n");
    git(&src, &["add", "login.py"]);
    git(&src, &["commit", "-q", "-m", "add login"]);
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
    std::fs::read(&out).unwrap()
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

#[tokio::test(flavor = "multi_thread")]
async fn i1239_a_run_with_fetch_branch_gets_the_step_before_its_first_prompt() {
    let mut d = Direct::start(Opts::default()).await;
    let bytes = feature_bundle(&d);
    d.aws.put(&s3::fetch_bundle_key(RUN, 0), bytes);
    with_members(
        &mut d,
        json!({"target": {"mode": "repo", "repo": "cc:hamh-e2e-python-calc"}, "fetchBranches": ["feature/login"]}),
    );
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_eq!(
        resp.outcome,
        harness_protocol::runtime::TurnOutcome::Completed,
        "{resp:?}"
    );
    let prompts = d.prompts_received();
    let first = prompts.first().expect("a first prompt");
    assert!(first.contains(&merged_records_line(".ham")), "{first}");
    assert_eq!(
        first.matches(&merged_records_line(".ham")).count(),
        1,
        "{first}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1239_a_run_without_fetch_branch_gets_no_such_line() {
    let d = Direct::start(Opts::default()).await;
    let resp = agentd::direct::run(&d.app, d.req.clone()).await;
    assert_eq!(
        resp.outcome,
        harness_protocol::runtime::TurnOutcome::Completed,
        "{resp:?}"
    );
    let prompts = d.prompts_received();
    let first = prompts.first().expect("a first prompt");
    assert!(!first.contains("lifecycle/runs/"), "{first}");
    assert!(!first.contains(MERGED_RECORDS_NAME), "{first}");
}

/// Issue 1549: a submodule below the records whose commit moved is such a change too, also when `.gitmodules` says `ignore = all`: the step
/// takes the folder out, and the moved commit with it.
#[test]
fn i1549_the_step_refuses_while_a_submodule_below_the_records_moved() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, _, _) = two_runs(dir.path(), "harness/01RUNOTHER", true);
    let sub = repo.join(".ham/research/sub");
    std::fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    git(&sub, &["commit", "-q", "--allow-empty", "-m", "one"]);
    write(
        &repo,
        ".gitmodules",
        b"[submodule \"sub\"]\n\tpath = .ham/research/sub\n\turl = ./sub\n\tignore = all\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "a submodule"]);
    git(&sub, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let moved = git(&sub, &["rev-parse", "HEAD"]);
    assert_eq!(run_step(&repo, "harness/01RUNOTHER").status.code(), Some(2));
    assert_eq!(git(&sub, &["rev-parse", "HEAD"]), moved);
}
