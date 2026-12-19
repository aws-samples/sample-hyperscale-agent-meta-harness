//! Issue 1148: the end commit leaves out an untracked file that the engine never added to git when the delivery's secret scan flags it.
//!
//! The end of a run commits what the tree holds with `git add -A` ([`commit_turn_as_scanned`]). A test of the project can write files the engine
//! never staged (session records whose digests sit under a key-like name); the delivery's secret scan then refuses the whole delivery for a
//! commit the harness made. The end commit now scans those files with the same scanner and rules and leaves out each one it flags: the file
//! stays in the work tree (and in the copy of the end), and everything the engine staged or committed is judged by the delivery as before.
//! The digests are stand-ins made at run time from a seed: no value of the tests is a secret.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::slice::{Carry, bring_copy, carry_into_tree};
use agentd::leave_out::{Scan, Scanned};
use agentd::workspace::{
    TurnAuthor, Worktree, commit_missed_edits_except, commit_turn_as, commit_turn_as_scanned,
    prepare_local,
};
use common::{git, python_calc, scratch};
use direct_support::{BUCKET, Direct, Opts, RUN, checkout_of_copy_bytes};
use harness_protocol::direct::s3 as keys;
use harness_protocol::direct::{
    DirectLeftOut, DirectOutcome, DirectSlice, DirectSummary, validate_direct_invocation,
};
use harness_protocol::runtime::{InvocationResponse, RepoSource, TurnOutcome};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const AUTHOR: TurnAuthor<'static> = TurnAuthor {
    role: "direct",
    agent: "direct",
    task: None,
};

/// The session record a project's test writes and never adds to git.
const SESSION: &str = "records/sessions/session-0001.json";

/// The id of another run, made up.
const OTHER_RUN: &str = "01K6A0000000000000000000S7";

/// The scanner of the build host (`GITLEAKS_BIN`, else `gitleaks` on `PATH`): the pinned gitleaks of `tools.lock`, the delivery's version.
fn gitleaks() -> PathBuf {
    if let Some(p) = std::env::var_os("GITLEAKS_BIN") {
        return PathBuf::from(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("gitleaks"))
        .find(|p| p.is_file())
        .expect("gitleaks on PATH or GITLEAKS_BIN: the pinned scanner of tools.lock")
}

/// A 64-hex stand-in of a digest, made at run time from `seed`.
fn digest(seed: &str) -> String {
    Sha256::digest(seed.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A session record with a digest under a key-like name, as the project of the issue writes it.
fn session_record(seed: &str) -> String {
    format!(
        "{{\n  \"session\": \"s1\",\n  \"record_key\": \"{}\"\n}}\n",
        digest(seed)
    )
}

fn write(repo: &Path, path: &str, text: &str) {
    let p = repo.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A checkout of the python-calc repository with one commit of the engine on top, and agentd's data directory.
async fn checkout(label: &str) -> (Worktree, PathBuf, String) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run-left-out", "a1", &src)
        .await
        .unwrap();
    let base = git(&wt.repo, &["rev-parse", "HEAD"]);
    write(
        &wt.repo,
        "src/calc.py",
        "def add(a, b):\n    return a + b\n",
    );
    git(&wt.repo, &["add", "--", "src/calc.py"]);
    git(&wt.repo, &["commit", "-q", "-m", "Engine commit"]);
    (wt, d.join("agent-data"), base)
}

fn scan(data: &Path) -> Scan {
    Scan {
        gitleaks: gitleaks(),
        scratch: data.to_path_buf(),
        limit: Duration::from_secs(300),
    }
}

fn in_head(repo: &Path, path: &str) -> bool {
    !git(repo, &["ls-tree", "-r", "--name-only", "HEAD", "--", path]).is_empty()
}

/// The rule ids the scanner finds over `range` of `repo`, run as the delivery runs it.
fn findings(repo: &Path, range: &str) -> Vec<String> {
    let cwd = scratch("i1148-scan-cwd");
    let out = std::process::Command::new(gitleaks())
        .current_dir(&cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "git",
            "--no-banner",
            "--no-color",
            "--log-level=error",
            "--redact",
            "--ignore-gitleaks-allow",
            "--exit-code=0",
            "--report-format=json",
            "--report-path=-",
        ])
        .arg(format!("--log-opts={range}"))
        .arg(repo)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    if text.trim().is_empty() {
        return Vec::new();
    }
    let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|f| f["RuleID"].as_str().unwrap().to_string())
        .collect()
}

fn left_out(files: &[&str]) -> Scanned {
    Scanned::LeftOut {
        files: files.iter().map(|f| (*f).to_string()).collect(),
        rules: vec!["generic-api-key".to_string()],
    }
}

#[tokio::test]
async fn i1148_a_digest_file_the_engine_never_staged_is_left_out_of_the_end_commit() {
    let (wt, data, base) = checkout("i1148-left-out").await;
    let record = session_record("i1148-left-out");
    write(&wt.repo, SESSION, &record);
    write(&wt.repo, "notes.md", "Notes of the session.\n");
    // The trigger: the same file in a commit is what the delivery's scan refuses.
    let probe = scratch("i1148-trigger");
    git(&probe, &["init", "-q"]);
    write(&probe, SESSION, &record);
    git(&probe, &["add", "-A"]);
    git(
        &probe,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "-m",
            "probe",
        ],
    );
    assert_eq!(
        findings(&probe, "HEAD"),
        vec!["generic-api-key".to_string()]
    );
    println!("TRIGGER PRESENT: the scanner flags the session record in a commit");

    let (head, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, left_out(&[SESSION]));
    assert_eq!(head, git(&wt.repo, &["rev-parse", "HEAD"]));
    assert_eq!(
        git(&wt.repo, &["log", "-1", "--format=%s"]),
        "harness: turn 1"
    );
    assert!(
        !in_head(&wt.repo, SESSION),
        "the flagged file is not committed"
    );
    assert!(
        in_head(&wt.repo, "notes.md"),
        "a file the scan does not flag is committed"
    );
    assert_eq!(
        std::fs::read_to_string(wt.repo.join(SESSION)).unwrap(),
        record
    );
    assert_eq!(
        git(
            &wt.repo,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        format!("?? {SESSION}"),
        "the file stays in the work tree, untracked"
    );
    assert!(findings(&wt.repo, &format!("{base}..HEAD")).is_empty());
}

#[tokio::test]
async fn i1148_only_the_flagged_file_left_out_makes_no_commit() {
    let (wt, data, _) = checkout("i1148-only").await;
    let engine_head = git(&wt.repo, &["rev-parse", "HEAD"]);
    write(&wt.repo, SESSION, &session_record("i1148-only"));
    let (head, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, left_out(&[SESSION]));
    assert_eq!(
        head, engine_head,
        "nothing but the flagged file was left: no commit"
    );
    assert_eq!(
        git(
            &wt.repo,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        format!("?? {SESSION}")
    );
}

#[tokio::test]
async fn i1148_a_flagged_file_the_engine_staged_stays_in_the_commit() {
    let (wt, data, _) = checkout("i1148-staged").await;
    write(&wt.repo, SESSION, &session_record("i1148-staged"));
    git(&wt.repo, &["add", "--", SESSION]);
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, Scanned::Nothing);
    assert!(
        in_head(&wt.repo, SESSION),
        "the engine staged it: the delivery judges it as before"
    );
}

#[tokio::test]
async fn i1148_a_flagged_file_the_engine_committed_is_not_touched() {
    let (wt, data, _) = checkout("i1148-committed").await;
    write(&wt.repo, SESSION, &session_record("i1148-committed"));
    git(&wt.repo, &["add", "--", SESSION]);
    git(&wt.repo, &["commit", "-q", "-m", "Add the session"]);
    let engine_head = git(&wt.repo, &["rev-parse", "HEAD"]);
    let (head, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, Scanned::Nothing);
    assert_eq!(head, engine_head);
    assert!(in_head(&wt.repo, SESSION));
}

#[tokio::test]
async fn i1148_an_untracked_file_the_scan_does_not_flag_is_committed() {
    let (wt, data, _) = checkout("i1148-clean").await;
    write(&wt.repo, "notes.md", "Notes of the session.\n");
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, Scanned::Clean { files: 1 });
    assert!(in_head(&wt.repo, "notes.md"));
    assert!(git(&wt.repo, &["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn i1148_with_no_time_left_every_file_is_committed() {
    let (wt, data, _) = checkout("i1148-no-time").await;
    write(&wt.repo, SESSION, &session_record("i1148-no-time"));
    let mut s = scan(&data);
    s.limit = Duration::ZERO;
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&s))
        .await
        .unwrap();
    assert_eq!(
        found,
        Scanned::NotRun("the scan was given no time".to_string())
    );
    assert!(
        in_head(&wt.repo, SESSION),
        "no scan: the commit holds every file, as before"
    );
}

#[tokio::test]
async fn i1148_a_scanner_that_cannot_start_leaves_every_file_in_the_commit() {
    let (wt, data, _) = checkout("i1148-no-scanner").await;
    write(&wt.repo, SESSION, &session_record("i1148-no-scanner"));
    let mut s = scan(&data);
    s.gitleaks = data.join("no-such-scanner");
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&s))
        .await
        .unwrap();
    assert!(
        matches!(&found, Scanned::NotRun(why) if why.starts_with("the scanner: ")),
        "{found:?}"
    );
    assert!(in_head(&wt.repo, SESSION));
}

#[tokio::test]
async fn i1148_without_a_scan_the_end_commit_is_as_before() {
    let (wt, _, _) = checkout("i1148-no-scan").await;
    write(&wt.repo, SESSION, &session_record("i1148-no-scan"));
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, None).await.unwrap();
    assert_eq!(found, Scanned::Nothing);
    assert!(in_head(&wt.repo, SESSION));
}

#[tokio::test]
async fn i1148_a_name_with_pattern_characters_leaves_out_that_file_only() {
    let (wt, data, _) = checkout("i1148-pattern").await;
    let flagged = "records/sessions/*.json";
    write(&wt.repo, flagged, &session_record("i1148-pattern"));
    write(
        &wt.repo,
        "records/sessions/plain.json",
        "{\"session\": \"s2\"}\n",
    );
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, left_out(&[flagged]));
    assert!(!in_head(&wt.repo, flagged));
    assert!(
        in_head(&wt.repo, "records/sessions/plain.json"),
        "the name is taken literally: no other file is left out"
    );
}

#[tokio::test]
async fn i1148_two_flagged_files_are_both_left_out_in_git_order() {
    let (wt, data, _) = checkout("i1148-two").await;
    let second = "records/sessions/session-0002.json";
    write(&wt.repo, second, &session_record("i1148-two-b"));
    write(&wt.repo, SESSION, &session_record("i1148-two-a"));
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, left_out(&[SESSION, second]));
    assert!(!in_head(&wt.repo, SESSION) && !in_head(&wt.repo, second));
}

#[tokio::test]
async fn i1148_the_reading_by_content_does_not_commit_a_file_left_out() {
    let (wt, data, _) = checkout("i1148-by-content").await;
    write(&wt.repo, SESSION, &session_record("i1148-by-content"));
    let (head, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, left_out(&[SESSION]));
    let except: BTreeSet<Vec<u8>> = [SESSION.as_bytes().to_vec()].into_iter().collect();
    let read = commit_missed_edits_except(&wt, 1, &AUTHOR, None, &data, &except)
        .await
        .unwrap();
    assert_eq!(read.commit, None, "{read:?}");
    assert!(read.committed.is_empty());
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), head);
    assert!(!in_head(&wt.repo, SESSION));
}

#[tokio::test]
async fn i1148_a_repository_without_a_commit_leaves_the_file_out_too() {
    let d = scratch("i1148-no-commit");
    let repo = d.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let wt = Worktree {
        root: d.clone(),
        repo: repo.clone(),
        branch: "main".to_string(),
    };
    write(&repo, SESSION, &session_record("i1148-no-commit"));
    write(&repo, "notes.md", "Notes.\n");
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&d.join("data"))))
        .await
        .unwrap();
    assert_eq!(found, left_out(&[SESSION]));
    assert!(in_head(&repo, "notes.md"));
    assert!(!in_head(&repo, SESSION));
}

#[tokio::test]
async fn i1148_the_old_commit_still_takes_every_file() {
    let (wt, _, _) = checkout("i1148-old").await;
    write(&wt.repo, SESSION, &session_record("i1148-old"));
    commit_turn_as(&wt, 1, &AUTHOR).await.unwrap();
    assert!(in_head(&wt.repo, SESSION));
}

/// Whether the engine of the scenario `writes_files` has written both of its files.
fn the_scenario_is_in_the_tree(d: &Direct) -> bool {
    let engine = d.fake_engine_log();
    ["src/calc.py", "tests/test_calc.py"].iter().all(|file| {
        engine
            .lines()
            .any(|l| l.ends_with(&format!("/{file} written")))
    })
}

fn with_scanner(cfg: &mut agentd::config::Config) {
    cfg.direct.gitleaks_bin = Some(gitleaks());
}

/// A whole run: the real driver in process, the fake engine, a fake AWS; no AWS call is made. The engine commits its two files; the
/// project's test (played by the test) writes a session record the engine never adds to git. Returns the run, a clone of the delivered
/// bundle and the record.
async fn run_with_a_session_record(
    label: &str,
    timeout_s: Option<u32>,
) -> (Direct, PathBuf, String) {
    let (d, resp, clone, record) = whole_run(
        label,
        Case {
            timeout_s,
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    (d, clone, record)
}

/// How a whole run of the issue's case is set up.
struct Case {
    /// The session's prompt deadline; `None`: the support's 120 s.
    timeout_s: Option<u32>,
    /// The engine ends its turn once the record is written; else it holds until the prompt deadline.
    end_turn: bool,
    /// A change of agentd's configuration beside the scanner.
    cfg: fn(&mut agentd::config::Config),
    /// A change of the run's options.
    opts: fn(&mut Opts),
    /// A change of the run before it is invoked (the request, the bucket, agentd's data directory).
    before: fn(&mut Direct),
    /// The first PUT of the copy of the end is held in the store (`before` sets the hold): a line is added to `.git/config` while it is
    /// held, after the end commit, and then the PUT goes on.
    settings_change_at_the_held_copy: bool,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            timeout_s: None,
            end_turn: true,
            cfg: |_| {},
            opts: |_| {},
            before: |_| {},
            settings_change_at_the_held_copy: false,
        }
    }
}

/// The whole run of [`run_with_a_session_record`] for `case`. Returns the run, its answer, a clone of the delivered bundle and the record.
async fn whole_run(label: &str, case: Case) -> (Direct, InvocationResponse, PathBuf, String) {
    let steps = scratch(label).join("engine-steps");
    std::fs::write(&steps, "6\n").unwrap();
    let record = session_record(label);
    let cfg = case.cfg;
    let mut opts = Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        edit_cfg: Some(Box::new(move |c: &mut agentd::config::Config| {
            with_scanner(c);
            cfg(c);
        })),
        ..Opts::default()
    };
    if let Some(t) = case.timeout_s {
        opts.timeout_s = t;
    }
    (case.opts)(&mut opts);
    let mut d = Direct::start(opts).await;
    (case.before)(&mut d);
    let end_turn = case.end_turn;
    let settings_change = case.settings_change_at_the_held_copy;
    let gate = async {
        let until = Instant::now() + Duration::from_secs(60);
        while !the_scenario_is_in_the_tree(&d) {
            assert!(
                Instant::now() < until,
                "the engine did not write its two files within 60 s; its log:\n{}",
                d.fake_engine_log()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let repo = d.worktree();
        git(&repo, &["add", "--", "src/calc.py", "tests/test_calc.py"]);
        git(&repo, &["commit", "-q", "-m", "Add percent_change"]);
        write(&repo, SESSION, &record);
        if end_turn {
            std::fs::write(&steps, "1000000\n").unwrap();
        }
        if settings_change {
            let until = Instant::now() + Duration::from_secs(120);
            while !d.aws.put_body_held() {
                assert!(
                    Instant::now() < until,
                    "the copy of the end was not held within 120 s"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                d.log
                    .lines()
                    .iter()
                    .any(|l| l.starts_with("direct turn commit left out: ")),
                "TRIGGER PRESENT: the end commit left the file out before the copy of the end was held: {:?}",
                d.log.lines()
            );
            let config = repo.join(".git").join("config");
            let mut text = std::fs::read_to_string(&config).unwrap();
            text.push_str("[ham-test]\n\tnote = changed after the end commit\n");
            std::fs::write(&config, text).unwrap();
            d.aws.release_put_body();
        }
    };
    let ((_, resp), ()) = tokio::join!(d.invoke(), gate);
    let bundle = d.bundle_file().expect("the bundle was uploaded");
    let clone = scratch(&format!("{label}-clone")).join("clone");
    git(
        clone.parent().unwrap(),
        &[
            "clone",
            "-q",
            "-b",
            &format!("harness/{RUN}/direct"),
            bundle.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    (d, resp, clone, record)
}

/// Root invariant 9: the copy of the end holds the record.
fn the_copy_of_the_end_holds(d: &Direct, record: &str, label: &str) {
    let copy = d
        .aws
        .get(&keys::snapshot_bundle_key(RUN))
        .expect("the bundle of the copy of the end");
    let copied = checkout_of_copy_bytes(&d.aws, &d.dir, &copy, label);
    assert_eq!(
        git(&copied, &["show", &format!("snapshot:{SESSION}")]),
        record.trim_end(),
        "root invariant 9: the copy of the end holds the file"
    );
}

/// The run's deadline leaves the scan its time after the end's margin (180 s): the delivered head does not hold the flagged file, the copy
/// of the end does, the summary names it, and the worker's log says which file was left out and why.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_run_delivers_without_the_flagged_file_and_its_copy_holds_it() {
    let (d, clone, record) = run_with_a_session_record("i1148-run", Some(600)).await;
    assert!(
        !clone.join(SESSION).exists(),
        "the delivered head does not hold the flagged file"
    );
    assert!(clone.join("tests/test_calc.py").is_file());
    let copy = d
        .aws
        .get(&keys::snapshot_bundle_key(RUN))
        .expect("the bundle of the copy of the end");
    let copied = checkout_of_copy_bytes(&d.aws, &d.dir, &copy, "i1148-copy");
    assert_eq!(
        git(&copied, &["show", &format!("snapshot:{SESSION}")]),
        record.trim_end(),
        "root invariant 9: the copy of the end holds the file"
    );
    let s = d.summary();
    assert_eq!(
        s.left_out,
        Some(DirectLeftOut {
            files: 1,
            first: SESSION.to_string(),
            rules: vec!["generic-api-key".to_string()],
            copied: true,
        })
    );
    assert!(
        d.log.lines().iter().any(|l| l
            == &format!(
                "direct turn commit left out: 1 untracked file the engine never added to git, which the secret scan flags (generic-api-key): {SESSION}"
            )),
        "{:?}",
        d.log.lines()
    );
}

/// The scan may take as long as the copy of the end may take; a budget of 1 ms leaves it no time: the scan does not end, the commit holds
/// every file as before, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_run_without_time_for_the_scan_commits_every_file() {
    let (d, resp, clone, record) = whole_run(
        "i1148-run-no-time",
        Case {
            cfg: |c| c.direct.final_copy_budget = Duration::from_millis(1),
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        std::fs::read_to_string(clone.join(SESSION)).unwrap(),
        record
    );
    assert_eq!(d.summary().left_out, None);
    assert!(
        d.log.lines().iter().any(|l| l
            == "direct turn commit secret scan not run: the scanner did not end within 1 ms, the time the copy of the end may take"),
        "{:?}",
        d.log.lines()
    );
}

#[tokio::test]
async fn i1148_a_name_that_is_not_utf8_stays_in_the_commit() {
    use std::os::unix::ffi::OsStrExt;
    let (wt, data, _) = checkout("i1148-not-utf8").await;
    let p = wt
        .repo
        .join("records")
        .join(std::ffi::OsStr::from_bytes(b"session-\xff.json"));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, session_record("i1148-not-utf8")).unwrap();
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert!(
        matches!(&found, Scanned::NotRun(why) if why.contains("could not be matched")),
        "{found:?}"
    );
    assert!(
        !git(
            &wt.repo,
            &["ls-tree", "-r", "--name-only", "HEAD", "--", "records"]
        )
        .is_empty(),
        "a name that cannot be matched stays in the commit; the delivery judges it as before"
    );
}

#[tokio::test]
async fn i1148_a_scan_that_does_not_end_within_its_limit_leaves_every_file_in_the_commit() {
    let (wt, data, _) = checkout("i1148-limit").await;
    write(&wt.repo, SESSION, &session_record("i1148-limit"));
    let mut s = scan(&data);
    s.limit = Duration::from_nanos(1);
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&s))
        .await
        .unwrap();
    assert!(
        matches!(&found, Scanned::NotRun(why) if why.starts_with("the scanner did not end within")),
        "{found:?}"
    );
    assert!(in_head(&wt.repo, SESSION));
}

#[test]
fn i1148_the_scanner_setting_reads_its_variable() {
    use agentd::config::DirectConfig;
    let with = |v: Option<&'static str>| {
        move |k: &str| {
            if k == "AGENTD_GITLEAKS_BIN" {
                v.map(str::to_string)
            } else {
                None
            }
        }
    };
    assert_eq!(
        DirectConfig::from_vars(&with(None)).gitleaks_bin,
        Some(PathBuf::from(agentd::leave_out::DEFAULT_GITLEAKS_BIN))
    );
    assert_eq!(DirectConfig::from_vars(&with(Some(""))).gitleaks_bin, None);
    assert_eq!(
        DirectConfig::from_vars(&with(Some(" /opt/x/gitleaks "))).gitleaks_bin,
        Some(PathBuf::from("/opt/x/gitleaks"))
    );
}

/// The check's M1: a session that stops on its prompt deadline scans too. The scan's time is the budget of the copy of the end, which the
/// session keeps after its deadline, so the delivered head holds no flagged file and the copy of the end holds it.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_run_stopped_on_its_deadline_leaves_the_flagged_file_out() {
    let (d, resp, clone, record) = whole_run(
        "i1148-deadline",
        Case {
            timeout_s: Some(40),
            end_turn: false,
            ..Case::default()
        },
    )
    .await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::TimedOut,
        "TRIGGER PRESENT: the run stopped on its deadline: {resp:?}"
    );
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedTimeout);
    assert!(
        !clone.join(SESSION).exists(),
        "the delivered head does not hold the flagged file"
    );
    assert!(clone.join("tests/test_calc.py").is_file());
    let base = s.git.base_sha.clone().expect("the run's base");
    assert_eq!(
        findings(&clone, &format!("{base}..HEAD")),
        Vec::<String>::new(),
        "the delivery's scan finds nothing in what the run delivers"
    );
    the_copy_of_the_end_holds(&d, &record, "i1148-deadline-copy");
    assert!(
        s.left_out
            .as_ref()
            .is_some_and(|l| l.files == 1 && l.copied),
        "{:?}",
        s.left_out
    );
}

/// Session 1 of a run that hands over (its prompt deadline, run time left): its bundle's head does not hold the flagged file, its copy of
/// the end does, and its summary names it. Returns the run, its base, its head, its bundle and the record.
async fn session_that_hands_over(label: &str) -> (Direct, String, String, Vec<u8>, String) {
    let (d1, resp, clone, record) = whole_run(
        label,
        Case {
            timeout_s: Some(40),
            end_turn: false,
            before: |d| {
                d.req.slice = Some(DirectSlice {
                    last: false,
                    base_sha: None,
                    restore_head: None,
                    sessions_before: None,
                    brief: None,
                    secret_findings: Vec::new(),
                    secret_findings_left_out: 0,
                    report_only: false,
                    report_session_ok: false,
                });
            },
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::TimedOut, "{resp:?}");
    assert_eq!(
        d1.aws.complete()[0].handoff,
        Some(true),
        "TRIGGER PRESENT: the session hands the run over"
    );
    assert!(
        !clone.join(SESSION).exists(),
        "the head the next session starts from does not hold the flagged file"
    );
    the_copy_of_the_end_holds(&d1, &record, &format!("{label}-copy"));
    let s1 = d1.summary();
    assert!(
        s1.left_out
            .as_ref()
            .is_some_and(|l| l.files == 1 && l.copied),
        "{:?}",
        s1.left_out
    );
    let head = s1.git.head_sha.clone().expect("session 1 delivered a head");
    let base = s1.git.base_sha.clone().expect("session 1 has a base");
    let bundle = d1
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("session 1's bundle");
    (d1, base, head, bundle, record)
}

/// What session 1 stored, as the stage's one bucket holds it for session 2: its final bundle and, when `copy`, its summary and the bundle
/// and the record of its copy of the end.
fn the_bucket_of_session_2(d1: &Direct, d2: &Direct, bundle: &[u8], copy: bool) {
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle.to_vec());
    if copy {
        for key in [
            keys::summary_key_t(RUN, 1),
            keys::snapshot_bundle_key_t(RUN, 1),
            keys::snapshot_json_key_t(RUN, 1),
        ] {
            d2.aws.put(
                &key,
                d1.aws
                    .get(&key)
                    .expect("session 1 stored its summary, its copy and its record"),
            );
        }
    }
}

/// Session 2 of that run, restoring session 1's final bundle as the service names it; `scanner`: agentd runs the end scan.
async fn second_session(base: &str, head: &str, scanner: bool) -> Direct {
    let mut d2 = Direct::start(Opts {
        edit_cfg: if scanner {
            Some(Box::new(with_scanner))
        } else {
            None
        },
        ..Opts::default()
    })
    .await;
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base.to_string()),
        restore_head: Some(head.to_string()),
        sessions_before: Some(1),
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    validate_direct_invocation(&d2.req).expect("the invocation of session 2 is valid");
    d2
}

/// The summary session 2 stored.
fn summary_2(d2: &Direct) -> DirectSummary {
    serde_json::from_slice(
        &d2.aws
            .get(&keys::summary_key_t(RUN, 2))
            .expect("session 2's summary"),
    )
    .unwrap()
}

/// The bundle `bytes` as a file `<label>.bundle` in `dir`, and a clone of the run's branch in it.
fn clone_of_bundle(dir: &Path, bytes: &[u8], label: &str) -> (PathBuf, PathBuf) {
    let file = dir.join(format!("{label}.bundle"));
    std::fs::write(&file, bytes).unwrap();
    let clone = scratch(label).join("clone");
    git(
        clone.parent().unwrap(),
        &[
            "clone",
            "-q",
            "-b",
            &format!("harness/{RUN}/direct"),
            file.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    (file, clone)
}

/// The text of `path` in the copy `copy` (a bundle of `refs/heads/snapshot`), read in a fresh clone of the bundle file `prior` that holds the
/// commits the copy stands on; `None` when the copy does not hold the path.
fn in_copy(prior: &Path, copy: &[u8], label: &str, path: &str) -> Option<String> {
    let dir = scratch(&format!("{label}-copy"));
    let file = dir.join("copy.bundle");
    std::fs::write(&file, copy).unwrap();
    let repo = dir.join("repo");
    git(
        &dir,
        &[
            "clone",
            "-q",
            "--bare",
            prior.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    git(
        &repo,
        &[
            "fetch",
            "-q",
            file.to_str().unwrap(),
            "refs/heads/snapshot:refs/heads/i1148-snap",
        ],
    );
    let out = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["show", &format!("i1148-snap:{path}")])
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// The check of the fix round's major (root invariant 9): a session that hands the run over leaves the flagged file out of its bundle, and
/// the next session puts it back into its work tree from that session's copy of the end, untracked, before the engine starts. Its own end
/// scan leaves it out again: its bundle's head does not hold it, the delivery's scan finds nothing, its copy of the end (the run's newest)
/// holds it, and its summary names it, which is what the run's card shows.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_session_that_hands_over_leaves_the_file_out_and_the_next_session_carries_it() {
    let (d1, base, head, bundle, record) = session_that_hands_over("i1148-carry").await;
    let d2 = second_session(&base, &head, true).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, true);
    let (_, resp2) = d2.invoke().await;
    assert_eq!(resp2.outcome, TurnOutcome::Completed, "{resp2:?}");
    let tree = d2.worktree();
    assert_eq!(
        std::fs::read_to_string(tree.join(SESSION)).ok().as_deref(),
        Some(record.as_str()),
        "the next session's tree holds the file"
    );
    assert_eq!(
        git(&tree, &["ls-files", "--", SESSION]),
        "",
        "the file is untracked in the next session's tree"
    );
    assert!(
        d2.log.lines().iter().any(|l| l
            .contains("direct turn carried from the copy of an earlier session's end: 1 file(s)")
            && l.contains("session 1")
            && l.contains("1 written, 0 there already")),
        "{:?}",
        d2.log.lines()
    );
    let (bundle2, clone2) = clone_of_bundle(
        &d2.dir,
        &d2.aws
            .get(&keys::bundle_key_t(RUN, 2))
            .expect("session 2's bundle"),
        "i1148-carry-2",
    );
    assert!(
        !clone2.join(SESSION).exists(),
        "session 2's head does not hold the file"
    );
    let found = findings(&clone2, &format!("{base}..HEAD"));
    assert!(
        found.is_empty(),
        "the delivery's scan over the run's commits finds nothing: {found:?}"
    );
    let copy2 = d2
        .aws
        .get(&keys::snapshot_bundle_key_t(RUN, 2))
        .expect("session 2's copy of the end");
    assert_eq!(
        in_copy(&bundle2, &copy2, "i1148-carry-2", SESSION).as_deref(),
        Some(record.as_str()),
        "root invariant 9: the run's newest copy holds the file"
    );
    let left = summary_2(&d2)
        .left_out
        .expect("session 2's summary names the file left out");
    assert_eq!(
        (left.files, left.first.as_str(), left.copied),
        (1, SESSION, true),
        "{left:?}"
    );
}

/// The check's own case: session 2 starts from session 1's bundle and saves its own copy of the end, which is then the newest copy (`ham
/// pull <run> --snapshot` serves the newest session's copy). The file the run wrote must still be where ham can fetch it: in session 2's copy,
/// or named by session 2's summary. Session 2 runs without the scanner's setting here.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_after_a_hand_over_the_newest_copy_still_holds_the_file() {
    let (d1, base, head, bundle, record) = session_that_hands_over("i1148-newest").await;
    let d2 = second_session(&base, &head, false).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, true);
    let (_, resp2) = d2.invoke().await;
    let s2 = summary_2(&d2);
    let prior = d2.dir.join("i1148-newest-1.bundle");
    std::fs::write(&prior, &bundle).unwrap();
    let copy2 = d2.aws.get(&keys::snapshot_bundle_key_t(RUN, 2));
    let in2 = copy2
        .as_deref()
        .and_then(|c| in_copy(&prior, c, "i1148-newest-2", SESSION));
    println!(
        "session 2 outcome={:?} tree-holds-file={} copy2-present={} copy2-holds-file={} leftOut={:?}",
        resp2.outcome,
        d2.worktree().join(SESSION).exists(),
        copy2.is_some(),
        in2.as_deref() == Some(record.as_str()),
        s2.left_out
    );
    assert!(
        copy2.is_some(),
        "TRIGGER PRESENT: session 2 saved a copy of its own, now the newest copy"
    );
    assert!(
        in2.as_deref() == Some(record.as_str()) || s2.left_out.is_some(),
        "root invariant 9: after the hand-over the newest copy no longer holds the file the run wrote, and nothing names it"
    );
}

/// A later session that must put files back and cannot (here the bucket holds session 1's summary, which names the file left out and
/// copied, and not the copy) does not start: the engine gets no prompt, and the session writes no bundle and no copy of its own, so
/// the service starts it again from the same bundle, or delivers session 1's work with session 1's copy still the run's newest.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_later_session_that_cannot_carry_the_left_out_file_does_not_start() {
    let (d1, base, head, bundle, _) = session_that_hands_over("i1148-nocarry").await;
    let d2 = second_session(&base, &head, true).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, false);
    d2.aws.put(
        &keys::summary_key_t(RUN, 1),
        d1.aws
            .get(&keys::summary_key_t(RUN, 1))
            .expect("session 1's summary"),
    );
    let (_, resp2) = d2.invoke().await;
    assert_eq!(resp2.outcome, TurnOutcome::Failed, "{resp2:?}");
    assert!(d2.prompts_received().is_empty(), "the engine got no prompt");
    let s2 = summary_2(&d2);
    assert_eq!(s2.outcome, DirectOutcome::StoppedSetupFailed);
    assert!(
        s2.detail
            .as_deref()
            .is_some_and(|d| d.contains("carry: the copy of session 1's end could not be read")),
        "{:?}",
        s2.detail
    );
    assert!(
        d2.aws.get(&keys::bundle_key_t(RUN, 2)).is_none(),
        "no bundle of session 2: the service restores session 1's again"
    );
    assert!(
        d2.aws.get(&keys::snapshot_bundle_key_t(RUN, 2)).is_none(),
        "no copy of session 2: session 1's copy stays the run's newest"
    );
}

/// A later session whose earlier session left no summary and no record of a copy in the bucket starts as before: nothing is carried, and
/// the copy is not read.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_later_session_without_the_earlier_summary_starts_as_before() {
    let (d1, base, head, bundle, _) = session_that_hands_over("i1148-nosummary").await;
    let d2 = second_session(&base, &head, true).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, false);
    let (_, resp2) = d2.invoke().await;
    assert_eq!(resp2.outcome, TurnOutcome::Completed, "{resp2:?}");
    assert!(!d2.worktree().join(SESSION).exists(), "nothing is carried");
    assert!(
        !d2.log
            .lines()
            .iter()
            .any(|l| l.contains("direct turn carried")),
        "{:?}",
        d2.log.lines()
    );
}

/// The later session `d2` did not start: its answer is a failure, the engine got no prompt, its summary is a failed setup whose detail holds
/// `detail`, and it wrote no bundle and no copy of its own, so the run's newest copy is still session 1's.
fn setup_stopped(d2: &Direct, resp2: &InvocationResponse, detail: &str) {
    assert_eq!(resp2.outcome, TurnOutcome::Failed, "{resp2:?}");
    assert!(d2.prompts_received().is_empty(), "the engine got no prompt");
    let s2 = summary_2(d2);
    assert_eq!(s2.outcome, DirectOutcome::StoppedSetupFailed);
    assert!(
        s2.detail.as_deref().is_some_and(|d| d.contains(detail)),
        "{:?}",
        s2.detail
    );
    assert!(
        d2.aws.get(&keys::bundle_key_t(RUN, 2)).is_none(),
        "no bundle of session 2"
    );
    assert!(
        d2.aws.get(&keys::snapshot_bundle_key_t(RUN, 2)).is_none(),
        "no copy of session 2: session 1's copy stays the run's newest"
    );
}

/// The check's m1 (root invariant 9): session 1's summary is not in the bucket (its upload failed after its bundle and its copy of the end
/// were stored), and the service still hands the run over. The record of session 1's copy of the end names a copy on top of the head that
/// session 2 restored, so session 2 cannot tell that nothing is to be carried: it does not start, and the run's newest copy is still
/// session 1's, which holds the file.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_hand_over_whose_summary_is_missing_keeps_the_file_in_the_newest_copy() {
    let (d1, base, head, bundle, record) = session_that_hands_over("i1148-no-summary").await;
    let d2 = second_session(&base, &head, true).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, true);
    d2.aws.remove(&keys::summary_key_t(RUN, 1));
    assert!(
        d2.aws.get(&keys::summary_key_t(RUN, 1)).is_none()
            && d2.aws.get(&keys::snapshot_json_key_t(RUN, 1)).is_some(),
        "TRIGGER PRESENT: the bucket holds session 1's copy and its record, and not its summary"
    );
    let (_, resp2) = d2.invoke().await;
    let prior = d2.dir.join("i1148-no-summary-1.bundle");
    std::fs::write(&prior, &bundle).unwrap();
    // The run's newest copy, which `ham pull <run> --snapshot` serves: session 2's when it saved one, else session 1's.
    let copy2 = d2.aws.get(&keys::snapshot_bundle_key_t(RUN, 2));
    let newest = copy2
        .clone()
        .or_else(|| d2.aws.get(&keys::snapshot_bundle_key_t(RUN, 1)))
        .expect("a copy of the run");
    let held = in_copy(&prior, &newest, "i1148-no-summary-newest", SESSION);
    let named = d2
        .aws
        .get(&keys::summary_key_t(RUN, 2))
        .and_then(|b| serde_json::from_slice::<DirectSummary>(&b).ok())
        .and_then(|s| s.left_out);
    println!(
        "session 2 outcome={:?} copy2-present={} newest-holds-file={} leftOut={named:?}",
        resp2.outcome,
        copy2.is_some(),
        held.as_deref() == Some(record.as_str())
    );
    assert!(
        held.as_deref() == Some(record.as_str()) || named.is_some(),
        "root invariant 9: after the hand-over the newest copy no longer holds the file the run wrote, and nothing names it"
    );
    setup_stopped(
        &d2,
        &resp2,
        "carry: the summary of session 1 is missing, and its copy of the end is of another commit than the one this session started on",
    );
}

/// The check's m1: without session 1's summary, the record of session 1's newest copy decides. A record of a periodic copy, or of a copy of
/// the end at the head this session restored, shows that the end commit left nothing out: the session starts. A record that cannot be read,
/// or not read as the record of a copy, shows nothing: the setup stops, and no copy of session 2 replaces session 1's.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_without_the_earlier_summary_the_record_of_its_copy_decides() {
    const UNREAD: &str = "carry: the summary of session 1 is missing, and the record of its copy of the end cannot be read as one";
    let (d1, base, head, bundle, _) = session_that_hands_over("i1148-record-decides").await;
    let record: serde_json::Value = serde_json::from_slice(
        &d1.aws
            .get(&keys::snapshot_json_key_t(RUN, 1))
            .expect("session 1's record"),
    )
    .unwrap();
    assert!(
        record["final"] == true && record["headSha"].as_str().is_some_and(|c| c != head),
        "TRIGGER PRESENT: session 1's record is the record of its copy of the end, a commit on top of its head: {record}"
    );
    let mut periodic = record.clone();
    periodic.as_object_mut().unwrap().remove("final");
    let mut at_head = record.clone();
    at_head["headSha"] = serde_json::Value::String(head.clone());
    let mut no_commit = record.clone();
    no_commit.as_object_mut().unwrap().remove("headSha");
    let mut odd = record.clone();
    odd["final"] = serde_json::Value::String("yes".to_string());
    let bytes = |v: &serde_json::Value| serde_json::to_vec(v).unwrap();
    let cases: Vec<(&str, Vec<u8>, bool, Option<&str>)> = vec![
        ("a periodic copy", bytes(&periodic), false, None),
        (
            "a copy of the end at the head",
            bytes(&at_head),
            false,
            None,
        ),
        (
            "a record that is no JSON",
            b"not a record".to_vec(),
            false,
            Some(UNREAD),
        ),
        (
            "a copy of the end without its commit",
            bytes(&no_commit),
            false,
            Some(UNREAD),
        ),
        (
            "a final member that is no boolean",
            bytes(&odd),
            false,
            Some(UNREAD),
        ),
        (
            "a record that is null",
            b"null".to_vec(),
            false,
            Some(UNREAD),
        ),
        (
            "a record that is an empty list",
            b"[]".to_vec(),
            false,
            Some(UNREAD),
        ),
        (
            "a record the bucket does not give",
            bytes(&record),
            true,
            Some(
                "carry: the summary of session 1 is missing, and the record of its copy of the end could not be read",
            ),
        ),
    ];
    let mut wrong = Vec::new();
    for (case, rec, unreadable, stops) in cases {
        let d2 = second_session(&base, &head, true).await;
        the_bucket_of_session_2(&d1, &d2, &bundle, true);
        d2.aws.remove(&keys::summary_key_t(RUN, 1));
        d2.aws.put(&keys::snapshot_json_key_t(RUN, 1), rec);
        if unreadable {
            d2.aws.fail_gets(&keys::snapshot_json_key_t(RUN, 1), 1000);
        }
        let (_, resp2) = d2.invoke().await;
        let detail = d2
            .aws
            .get(&keys::summary_key_t(RUN, 2))
            .and_then(|b| serde_json::from_slice::<DirectSummary>(&b).ok())
            .and_then(|s| s.detail);
        let copy2 = d2.aws.get(&keys::snapshot_bundle_key_t(RUN, 2)).is_some();
        match stops {
            None if resp2.outcome != TurnOutcome::Completed => {
                wrong.push(format!(
                    "{case}: the session did not start: {:?} {detail:?}",
                    resp2.outcome
                ));
            }
            Some(text)
                if resp2.outcome != TurnOutcome::Failed
                    || !detail.as_deref().is_some_and(|d| d.contains(text))
                    || copy2 =>
            {
                wrong.push(format!(
                    "{case}: the setup did not stop with its reason: {:?} {detail:?} copy2={copy2}",
                    resp2.outcome
                ));
            }
            _ => {}
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The check's m5: a session that saves no copies scans nothing, because a file left out would then be kept nowhere: the commit holds every
/// file as before, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_session_that_saves_no_copies_leaves_every_file_in_the_commit() {
    let (d, resp, clone, record) = whole_run(
        "i1148-no-copies",
        Case {
            timeout_s: Some(600),
            before: |d| {
                // The place of the private repository of the copies is taken by a file, so the session saves no copies.
                let agent_data = d.app.cfg.data_root.join(RUN).join("direct");
                std::fs::create_dir_all(&agent_data).unwrap();
                std::fs::write(agent_data.join("snapshot.git"), b"in the way").unwrap();
            },
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert!(
        s.snapshots.failures >= 1,
        "TRIGGER PRESENT: the session saves no copies: {:?}",
        s.snapshots
    );
    assert_eq!(
        std::fs::read_to_string(clone.join(SESSION)).unwrap(),
        record,
        "nothing is left out when no copy can hold it"
    );
    assert_eq!(s.left_out, None);
    assert!(
        d.log.lines().iter().any(|l| l
            == "direct turn commit secret scan not run: this session saves no copies, so the commit holds every file"),
        "{:?}",
        d.log.lines()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_copy_of_the_end_that_is_not_saved_puts_the_left_out_files_back_in_the_commit() {
    let (d, resp, clone, record) = whole_run(
        "i1148-copy-fails",
        Case {
            timeout_s: Some(600),
            cfg: |c| c.direct.upload_retry_pause = Duration::from_millis(100),
            opts: |o| o.snapshot_every_s = Some(0),
            before: |d| d.aws.fail_puts("snapshot.bundle", 4),
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(
        d.aws.put_attempts(&keys::snapshot_bundle_key(RUN)) >= 4,
        "TRIGGER PRESENT: the first try of the copy of the end failed"
    );
    assert_eq!(
        std::fs::read_to_string(clone.join(SESSION)).unwrap(),
        record,
        "the bundle holds the file the copy of the end could not keep"
    );
    let s = d.summary();
    assert!(
        s.git.committed_by_harness,
        "the files committed after all are a commit of the harness"
    );
    assert_eq!(
        s.git.head_sha.as_deref(),
        Some(git(&clone, &["rev-parse", "HEAD"]).as_str()),
        "the summary names the head the bundle holds"
    );
    the_copy_of_the_end_holds(&d, &record, "i1148-copy-fails-copy");
    assert_eq!(d.summary().left_out, None);
    assert!(
        d.log.lines().iter().any(|l| l
            == &format!(
                "direct turn commit left out undone: the copy of the end was not saved, so 1 file the secret scan flags is committed after all: {SESSION}"
            )),
        "{:?}",
        d.log.lines()
    );
}

/// The earlier check's m3: the commit that puts the left-out files back checks the git settings as the end commit does. Settings that changed
/// after the end commit (a line added to `.git/config` while the first try of the copy of the end is held in the store, which then refuses
/// it) end that commit: the file stays out of the bundle, the log says why, and the second try of the copy of the end holds the file.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_the_commit_that_puts_files_back_checks_the_git_settings() {
    let (d, resp, clone, record) = whole_run(
        "i1148-put-back-settings",
        Case {
            timeout_s: Some(600),
            cfg: |c| c.direct.upload_retry_pause = Duration::from_millis(100),
            opts: |o| o.snapshot_every_s = Some(0),
            before: |d| {
                d.aws.hold_put_body("snapshot.bundle", 0);
                d.aws.fail_puts("snapshot.bundle", 4);
            },
            settings_change_at_the_held_copy: true,
            ..Case::default()
        },
    )
    .await;
    println!("outcome={:?}", resp.outcome);
    assert!(
        d.aws.put_attempts(&keys::snapshot_bundle_key(RUN)) >= 4,
        "TRIGGER PRESENT: the first try of the copy of the end failed"
    );
    assert!(
        d.log.lines().iter().any(
            |l| l.starts_with("direct turn commit left out not undone: ")
                && l.contains(".git/config is not what the run started with")
        ),
        "{:?}",
        d.log.lines()
    );
    assert!(
        !clone.join(SESSION).exists(),
        "the bundle does not hold the file the settings check kept out of the commit"
    );
    the_copy_of_the_end_holds(&d, &record, "i1148-put-back-settings-copy");
}

/// The check's m4 (R1): the delivery ignores `gitleaks:allow`, so the scan of the end commit judges such a file as the delivery does.
#[tokio::test]
async fn i1148_an_allow_comment_does_not_hide_a_file_from_the_end_scan() {
    let (wt, data, _) = checkout("i1148-allow").await;
    let text = format!(
        "{{\n  \"record_key\": \"{}\" #gitleaks:allow\n}}\n",
        digest("i1148-allow")
    );
    write(&wt.repo, SESSION, &text);
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert!(matches!(&found, Scanned::LeftOut { .. }), "{found:?}");
    assert!(!in_head(&wt.repo, SESSION));
}

/// The check's m4: a configuration file of the work tree does not change the rules: an untracked `.gitleaks.toml` that allows the folder
/// hides nothing from the scan, as it hides nothing from the delivery.
#[tokio::test]
async fn i1148_a_gitleaks_config_in_the_tree_does_not_change_the_rules() {
    let (wt, data, _) = checkout("i1148-config").await;
    write(
        &wt.repo,
        ".gitleaks.toml",
        "[extend]\nuseDefault = true\n\n[allowlist]\npaths = ['''records/''']\n",
    );
    write(&wt.repo, SESSION, &session_record("i1148-config"));
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert!(
        matches!(&found, Scanned::LeftOut { files, .. } if files.contains(&SESSION.to_string())),
        "{found:?}"
    );
}

/// The check's m4: a flagged file the engine staged and a tracked file it changed but never staged stay in the commit beside an untracked
/// flagged file that is left out: the scan takes only untracked files.
#[tokio::test]
async fn i1148_staged_and_tracked_flagged_files_stay_beside_a_left_out_one() {
    let (wt, data, _) = checkout("i1148-mixed").await;
    write(
        &wt.repo,
        "fixtures/staged.json",
        &session_record("i1148-staged"),
    );
    git(&wt.repo, &["add", "--", "fixtures/staged.json"]);
    write(
        &wt.repo,
        "src/calc.py",
        &format!("record_key = \"{}\"\n", digest("i1148-tracked")),
    );
    write(&wt.repo, SESSION, &session_record("i1148-untracked"));
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(found, left_out(&[SESSION]));
    assert!(
        in_head(&wt.repo, "fixtures/staged.json"),
        "a staged file is not left out"
    );
    assert!(
        git(&wt.repo, &["show", "HEAD:src/calc.py"]).contains("record_key"),
        "a tracked change is committed"
    );
    assert!(!in_head(&wt.repo, SESSION));
}

/// An entry of a copy in the carry's tests: a path, its text (the target, for a symbolic link) and its mode; mode `0o160000` is a
/// submodule's commit, which the copy records without files.
type Entry<'a> = (&'a str, &'a str, u32);

fn put_entry(repo: &Path, path: &str, text: &str, mode: u32) {
    let p = repo.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    if mode == 0o120000 {
        std::os::unix::fs::symlink(text, &p).unwrap();
    } else {
        std::fs::write(&p, text).unwrap();
        if mode == 0o100755 {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

/// The copy of an earlier session's end as the next session meets it: a repository whose `main` is at `H` and whose `snapshot` is one
/// commit on top of `H` that adds `entries`, the bundle of `snapshot` without the commits of `main`, and a clone of `main` only, as the next
/// session restores it. Returns the clone, `H`, the copy's commit and the bundle.
fn copy_above_head(label: &str, entries: &[Entry]) -> (PathBuf, String, String, PathBuf) {
    let dir = scratch(label);
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    git(&a, &["init", "-q"]);
    git(&a, &["checkout", "-q", "-b", "main"]);
    write(&a, "README.md", "carry\n");
    git(&a, &["add", "--", "README.md"]);
    git(&a, &["commit", "-q", "-m", "base"]);
    let h = git(&a, &["rev-parse", "HEAD"]).trim().to_string();
    git(&a, &["checkout", "-q", "-b", "snapshot"]);
    for (path, text, mode) in entries {
        if *mode != 0o160000 {
            put_entry(&a, path, text, *mode);
        }
    }
    git(&a, &["add", "-A"]);
    for (path, _, mode) in entries {
        if *mode == 0o160000 {
            git(
                &a,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("160000,{h},{path}"),
                ],
            );
        }
    }
    git(&a, &["commit", "-q", "-m", "harness: snapshot 1"]);
    let c = git(&a, &["rev-parse", "HEAD"]).trim().to_string();
    let bundle = dir.join("copy.bundle");
    git(
        &a,
        &[
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "snapshot",
            "^main",
        ],
    );
    let b = dir.join("b");
    git(
        &dir,
        &[
            "clone",
            "-q",
            "--single-branch",
            "-b",
            "main",
            a.to_str().unwrap(),
            b.to_str().unwrap(),
        ],
    );
    (b, h, c, bundle)
}

/// The fix round's carry: the files a copy of an earlier session's end adds to the head the next session restored are put into its work
/// tree as they were (a file, an executable file, a symbolic link), untracked; HEAD, the index and the refs stay as they are, and the copy
/// is brought in without a ref and without `FETCH_HEAD`.
#[tokio::test]
async fn i1148_the_files_a_copy_adds_to_the_head_go_into_the_tree_untracked() {
    let (b, h, c, bundle) = copy_above_head(
        "i1148-carry-files",
        &[
            ("records/sessions/a.json", "{\"a\": 1}\n", 0o100644),
            ("tools/run.sh", "#!/bin/sh\necho carried\n", 0o100755),
            ("records/latest", "sessions/a.json", 0o120000),
        ],
    );
    let refs = git(&b, &["for-each-ref"]);
    assert_eq!(bring_copy(&b, &bundle).await.unwrap(), c);
    assert_eq!(git(&b, &["for-each-ref"]), refs, "no ref names the copy");
    assert!(
        !b.join(".git/FETCH_HEAD").exists(),
        "no FETCH_HEAD names the copy"
    );
    assert_eq!(
        carry_into_tree(&b, &h, &c).await.unwrap(),
        Carry::Carried {
            written: 3,
            there: 0
        }
    );
    assert_eq!(
        std::fs::read_to_string(b.join("records/sessions/a.json")).unwrap(),
        "{\"a\": 1}\n"
    );
    assert_ne!(
        std::fs::metadata(b.join("tools/run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0,
        "the executable bit is kept"
    );
    assert_eq!(
        std::fs::read_link(b.join("records/latest")).unwrap(),
        Path::new("sessions/a.json")
    );
    assert_eq!(git(&b, &["rev-parse", "HEAD"]).trim(), h, "HEAD stays");
    assert_eq!(
        git(&b, &["diff", "--cached", "--name-only"]),
        "",
        "the index stays"
    );
    assert_eq!(
        git(&b, &["status", "--porcelain", "--untracked-files=all"])
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>(),
        [
            "?? records/latest",
            "?? records/sessions/a.json",
            "?? tools/run.sh"
        ],
        "the three are untracked"
    );
}

/// A file that is there with exactly the copy's content (an earlier invocation of the session on the same machine wrote it) counts as
/// carried, and the others are written.
#[tokio::test]
async fn i1148_a_file_there_with_the_copys_content_counts_as_carried() {
    let (b, h, c, bundle) = copy_above_head(
        "i1148-carry-there",
        &[
            ("records/sessions/a.json", "{\"a\": 1}\n", 0o100644),
            ("records/sessions/b.json", "{\"b\": 2}\n", 0o100644),
        ],
    );
    bring_copy(&b, &bundle).await.unwrap();
    write(&b, "records/sessions/a.json", "{\"a\": 1}\n");
    assert_eq!(
        carry_into_tree(&b, &h, &c).await.unwrap(),
        Carry::Carried {
            written: 1,
            there: 1
        }
    );
    assert_eq!(
        std::fs::read_to_string(b.join("records/sessions/b.json")).unwrap(),
        "{\"b\": 2}\n"
    );
}

/// A file that is there with other content stops the carry before anything is written: the file there is kept, and the file before it in
/// git's order is not written either.
#[tokio::test]
async fn i1148_a_file_there_with_other_content_stops_the_carry_before_any_write() {
    let (b, h, c, bundle) = copy_above_head(
        "i1148-carry-other-content",
        &[
            ("records/sessions/a.json", "{\"a\": 1}\n", 0o100644),
            ("records/sessions/b.json", "{\"b\": 2}\n", 0o100644),
        ],
    );
    bring_copy(&b, &bundle).await.unwrap();
    write(&b, "records/sessions/b.json", "{\"b\": 0}\n");
    let e = carry_into_tree(&b, &h, &c).await.unwrap_err();
    assert!(e.contains("records/sessions/b.json"), "{e}");
    assert_eq!(
        std::fs::read_to_string(b.join("records/sessions/b.json")).unwrap(),
        "{\"b\": 0}\n",
        "the file there is kept"
    );
    assert!(
        !b.join("records/sessions/a.json").exists(),
        "nothing is written"
    );
}

/// A folder on the way that is a symbolic link stops the carry: nothing is written through it.
#[tokio::test]
async fn i1148_a_folder_on_the_way_that_is_a_symbolic_link_stops_the_carry() {
    let (b, h, c, bundle) = copy_above_head(
        "i1148-carry-link",
        &[("records/sessions/a.json", "{\"a\": 1}\n", 0o100644)],
    );
    bring_copy(&b, &bundle).await.unwrap();
    let outside = scratch("i1148-carry-link-outside");
    std::os::unix::fs::symlink(&outside, b.join("records")).unwrap();
    let e = carry_into_tree(&b, &h, &c).await.unwrap_err();
    assert!(e.contains("records is on the way"), "{e}");
    assert_eq!(
        std::fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing is written through the link"
    );
}

/// A submodule's commit among the entries the copy adds stops the carry: its files are not in the copy. Nothing is written.
#[tokio::test]
async fn i1148_a_submodule_entry_in_the_copy_stops_the_carry() {
    let (b, h, c, bundle) = copy_above_head(
        "i1148-carry-gitlink",
        &[
            ("records/sessions/a.json", "{\"a\": 1}\n", 0o100644),
            ("vendor/tool", "", 0o160000),
        ],
    );
    bring_copy(&b, &bundle).await.unwrap();
    let e = carry_into_tree(&b, &h, &c).await.unwrap_err();
    assert!(e.contains("vendor/tool") && e.contains("160000"), "{e}");
    assert!(
        !b.join("records/sessions/a.json").exists(),
        "nothing is written"
    );
}

/// A copy that is not on top of the head this session started on is no copy of that head's end commit: nothing is carried.
#[tokio::test]
async fn i1148_a_copy_that_is_not_on_the_head_carries_nothing() {
    let (b, _, c, bundle) = copy_above_head(
        "i1148-carry-not-on-head",
        &[("records/sessions/a.json", "{\"a\": 1}\n", 0o100644)],
    );
    bring_copy(&b, &bundle).await.unwrap();
    write(&b, "NOTES.md", "later\n");
    git(&b, &["add", "--", "NOTES.md"]);
    git(&b, &["commit", "-q", "-m", "later"]);
    let later = git(&b, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(
        carry_into_tree(&b, &later, &c).await.unwrap(),
        Carry::NotOnHead
    );
    assert!(!b.join("records/sessions/a.json").exists());
}

/// A copy of the end that is the head itself (the end commit left nothing out) carries nothing.
#[tokio::test]
async fn i1148_a_copy_that_is_the_head_carries_nothing() {
    let (b, h, _, _) = copy_above_head(
        "i1148-carry-head",
        &[("records/sessions/a.json", "{\"a\": 1}\n", 0o100644)],
    );
    assert_eq!(carry_into_tree(&b, &h, &h).await.unwrap(), Carry::Nothing);
}

/// Session 1's summary decides whether anything is carried. `change` edits the summary as session 2's bucket holds it; the session then
/// starts as before and carries nothing.
async fn the_summary_decides(label: &str, change: fn(&mut DirectSummary)) {
    let (d1, base, head, bundle, _) = session_that_hands_over(label).await;
    let d2 = second_session(&base, &head, true).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, true);
    let key = keys::summary_key_t(RUN, 1);
    let mut s1: DirectSummary =
        serde_json::from_slice(&d2.aws.get(&key).expect("session 1's summary")).unwrap();
    assert!(
        s1.left_out.as_ref().is_some_and(|l| l.copied),
        "TRIGGER PRESENT: session 1's summary names the file left out and copied"
    );
    change(&mut s1);
    d2.aws.put(&key, serde_json::to_vec(&s1).unwrap());
    let (_, resp2) = d2.invoke().await;
    assert_eq!(resp2.outcome, TurnOutcome::Completed, "{resp2:?}");
    assert!(!d2.worktree().join(SESSION).exists(), "nothing is carried");
}

/// A summary that names no file left out carries nothing (the copy of the end then holds no file the head lacks).
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_summary_that_names_no_file_left_out_carries_nothing() {
    the_summary_decides("i1148-no-left-out", |s| s.left_out = None).await;
}

/// A summary whose files left out were not copied carries nothing: that session's newest copy is no copy of its end commit.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_summary_whose_left_out_files_were_not_copied_carries_nothing() {
    the_summary_decides("i1148-not-copied", |s| {
        if let Some(l) = s.left_out.as_mut() {
            l.copied = false;
        }
    })
    .await;
}

/// A bundle of `refs/heads/snapshot` at `commit`, made in a bare clone of the bundle `prior`; with `above_parent_of_head`, at a new commit
/// on top of the parent of `commit` instead (no copy on top of the head).
fn copy_bundle_at(prior: &[u8], label: &str, commit: &str, above_parent_of_head: bool) -> Vec<u8> {
    let dir = scratch(label);
    let file = dir.join("prior.bundle");
    std::fs::write(&file, prior).unwrap();
    let repo = dir.join("repo");
    git(
        &dir,
        &[
            "clone",
            "-q",
            "--bare",
            file.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    let at = if above_parent_of_head {
        let parent = git(&repo, &["rev-parse", &format!("{commit}^")])
            .trim()
            .to_string();
        let tree = git(&repo, &["rev-parse", &format!("{parent}^{{tree}}")])
            .trim()
            .to_string();
        git(
            &repo,
            &[
                "commit-tree",
                &tree,
                "-p",
                &parent,
                "-m",
                "harness: snapshot 9",
            ],
        )
        .trim()
        .to_string()
    } else {
        commit.to_string()
    };
    git(&repo, &["branch", "snapshot", &at]);
    let out = dir.join("copy.bundle");
    git(
        &repo,
        &["bundle", "create", out.to_str().unwrap(), "snapshot"],
    );
    std::fs::read(&out).unwrap()
}

/// A later session whose earlier session's summary names files left out and copied, but whose copy is `copy` (in place of the real one):
/// that copy cannot hold the files the summary names, so the session does not start, writes no bundle and no copy (session 1's copy, which
/// holds them, stays the run's newest), and its detail says why.
async fn carry_with_copy(label: &str, above_parent_of_head: bool, says: &str) {
    let (d1, base, head, bundle, _) = session_that_hands_over(label).await;
    let d2 = second_session(&base, &head, true).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, true);
    d2.aws.put(
        &keys::snapshot_bundle_key_t(RUN, 1),
        copy_bundle_at(
            &bundle,
            &format!("{label}-copy"),
            &head,
            above_parent_of_head,
        ),
    );
    let (_, resp2) = d2.invoke().await;
    setup_stopped(&d2, &resp2, says);
}

/// The summary names a file left out and copied, and the copy of the end is the head itself: nothing can be carried, and the setup stops
/// and says so.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_copy_of_the_end_at_the_head_carries_nothing_and_says_so() {
    carry_with_copy(
        "i1148-copy-at-head",
        false,
        "carry: the summary of session 1 names 1 file(s) left out, and its copy of the end adds none to the commit this session started on",
    )
    .await;
}

/// The summary names a file left out and copied, and the copy is not on top of the head this session started on: nothing can be carried,
/// and the setup stops and says so.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_copy_of_the_end_not_on_the_head_carries_nothing_and_says_so() {
    carry_with_copy(
        "i1148-copy-not-on-head",
        true,
        "carry: the copy of session 1's end is not on top of the commit this session started on, so the 1 file(s) its summary names cannot be put back",
    )
    .await;
}

/// A later session whose setup must stop: `prepare` sets up session 2's bucket beside session 1's bundle, summary and copy; the session does
/// not start, its summary's detail holds `detail`, and it writes no bundle and no copy ([`setup_stopped`]).
async fn carry_stops(label: &str, prepare: fn(&Direct), detail: &str) {
    let (d1, base, head, bundle, _) = session_that_hands_over(label).await;
    let d2 = second_session(&base, &head, true).await;
    the_bucket_of_session_2(&d1, &d2, &bundle, true);
    prepare(&d2);
    let (_, resp2) = d2.invoke().await;
    setup_stopped(&d2, &resp2, detail);
}

/// A summary that the bucket does not give (every read answers 500) is not taken as nothing to carry: the setup stops.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_summary_that_cannot_be_read_stops_the_setup() {
    carry_stops(
        "i1148-summary-500",
        |d2| d2.aws.fail_gets(&keys::summary_key_t(RUN, 1), 1000),
        "carry: the summary of session 1 could not be read",
    )
    .await;
}

/// A summary that is no summary of the run is not taken as nothing to carry: the setup stops.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_summary_that_is_no_summary_of_the_run_stops_the_setup() {
    carry_stops(
        "i1148-summary-garbled",
        |d2| d2.aws.put(&keys::summary_key_t(RUN, 1), b"{}".to_vec()),
        "carry: the summary of session 1 is no summary of this run",
    )
    .await;
}

/// The check's m4: a well-formed summary of another run at this run's key is not taken for this run's: the setup stops.
#[tokio::test(flavor = "multi_thread")]
async fn i1148_a_summary_of_another_run_stops_the_setup() {
    carry_stops(
        "i1148-summary-other-run",
        |d2| {
            let key = keys::summary_key_t(RUN, 1);
            let mut s: DirectSummary =
                serde_json::from_slice(&d2.aws.get(&key).expect("session 1's summary")).unwrap();
            assert!(
                s.left_out.as_ref().is_some_and(|l| l.copied),
                "TRIGGER PRESENT: the summary names the file left out and copied"
            );
            s.run_id = OTHER_RUN.to_string();
            d2.aws.put(&key, serde_json::to_vec(&s).unwrap());
        },
        "carry: the summary of session 1 is no summary of this run",
    )
    .await;
}

/// A copy on top of the head that only changes a file of the head adds nothing to carry.
#[tokio::test]
async fn i1148_a_copy_that_only_changes_files_of_the_head_carries_nothing() {
    let (b, h, c, bundle) = copy_above_head(
        "i1148-carry-changes",
        &[("README.md", "changed\n", 0o100644)],
    );
    bring_copy(&b, &bundle).await.unwrap();
    assert_eq!(carry_into_tree(&b, &h, &c).await.unwrap(), Carry::Nothing);
    assert_eq!(
        std::fs::read_to_string(b.join("README.md")).unwrap(),
        "carry\n"
    );
}

/// `git <args>` in `repo` with `input` on its standard input; its output, trimmed.
fn git_with_input(repo: &Path, args: &[&str], input: &str) -> String {
    use std::io::Write as _;
    let mut child = std::process::Command::new("git")
        .current_dir(repo)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// The check's m4: a copy that adds a file on a path git does not write (a folder named `.GIT` on the way) stops the carry before any write.
/// The copy's trees are made with `mktree`, which writes such a name.
#[tokio::test]
async fn i1148_a_copy_that_names_a_path_git_does_not_write_stops_the_carry() {
    let (b, h, _, _) = copy_above_head(
        "i1148-carry-plain-path",
        &[("records/kept.json", "{}\n", 0o100644)],
    );
    let blob = git_with_input(&b, &["hash-object", "-w", "--stdin"], "kept\n");
    let inner = git_with_input(&b, &["mktree"], &format!("100644 blob {blob}\tkept.json\n"));
    let dot = git_with_input(&b, &["mktree"], &format!("040000 tree {inner}\t.GIT\n"));
    let readme = git(&b, &["rev-parse", &format!("{h}:README.md")])
        .trim()
        .to_string();
    let root = git_with_input(
        &b,
        &["mktree"],
        &format!("100644 blob {readme}\tREADME.md\n040000 tree {dot}\trecords\n"),
    );
    let c = git(
        &b,
        &["commit-tree", &root, "-p", &h, "-m", "harness: snapshot 1"],
    )
    .trim()
    .to_string();
    let e = carry_into_tree(&b, &h, &c).await.unwrap_err();
    assert!(
        e.contains("records/.GIT/kept.json") && e.contains("which git does not write"),
        "{e}"
    );
    assert!(!b.join("records").exists(), "nothing is written");
}

/// A regular file where the copy adds a symbolic link is other content: the carry stops, and the file is kept.
#[tokio::test]
async fn i1148_a_regular_file_where_the_copy_has_a_link_stops_the_carry() {
    let (b, h, c, bundle) = copy_above_head(
        "i1148-carry-link-file",
        &[("records/latest", "sessions/a.json", 0o120000)],
    );
    bring_copy(&b, &bundle).await.unwrap();
    write(&b, "records/latest", "plain\n");
    let e = carry_into_tree(&b, &h, &c).await.unwrap_err();
    assert!(e.contains("records/latest"), "{e}");
    assert_eq!(
        std::fs::read_to_string(b.join("records/latest")).unwrap(),
        "plain\n"
    );
}
