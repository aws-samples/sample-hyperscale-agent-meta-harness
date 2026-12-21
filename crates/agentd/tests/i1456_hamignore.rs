//! Issue 1456: the end commit leaves out the untracked files the engine never added to git that match `.hamignore` at the run's base commit.
//!
//! A session stopped in the middle of a test suite whose clean-up never ran leaves scratch folders in the checkout, and the end commit (`git add
//! -A`) put every one of their files into the branch. A repository can now name such paths in `.hamignore` at its root (gitignore syntax). The
//! file is read from the run's base commit, never from the work tree, so an edit of the engine changes nothing. The files it matches go
//! through the path of issue 1148: they stay in the work tree, the copy of the end holds them, the summary's `leftOut` names them with the
//! rule id `commit-ignore`, and a later session carries them back. The scratch names are neutral stand-ins, and the digests are made at run
//! time from a seed: no value of the tests is a secret.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::left_out_record;
use agentd::direct::records::{EARLIER_BASE, Records, is_record};
use agentd::leave_out::{COMMIT_IGNORE, CommitIgnore, Ignored, Scan, Scanned, left_out_of};
use agentd::workspace::{
    TurnAuthor, Worktree, commit_turn_as_ignoring, commit_turn_as_scanned, prepare_local,
};
use common::{git, python_calc, scratch};
use direct_support::{BUCKET, Direct, Opts, RUN, checkout_of_copy_bytes};
use harness_protocol::direct::s3 as keys;
use harness_protocol::direct::{
    DirectLeftOut, DirectOutcome, DirectSlice, DirectSummary, MAX_OBSERVATION_CHARS,
    validate_direct_invocation,
};
use harness_protocol::runtime::{InvocationResponse, RepoSource, TurnOutcome};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const AUTHOR: TurnAuthor<'static> = TurnAuthor {
    role: "direct",
    agent: "direct",
    task: None,
};

/// The allow-list of the tests: every root entry is matched, except `src/` and `tests/`.
const ALLOW_LIST: &str = "/*\n!/src/\n!/tests/\n";
/// The deny pattern of the tests: the scratch folders at the root.
const DENY: &str = "/suite-scratch-*/\n";

/// The files a stand-in suite leaves at the root when its clean-up never runs, in git's order.
const SCRATCH: [&str; 3] = [
    "suite-scratch-0001/cache/data.bin",
    "suite-scratch-0001/run.log",
    "suite-scratch-0002/run.log",
];

/// The session record of issue 1148: a file the secret scan flags.
const SESSION: &str = "records/sessions/session-0001.json";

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

/// A session record with a digest under a key-like name, as `i1148_left_out.rs` makes it.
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

fn scratch_text(path: &str) -> String {
    format!("scratch of the stand-in suite: {path}\n")
}

fn write_scratch(repo: &Path) {
    for f in SCRATCH {
        write(repo, f, &scratch_text(f));
    }
}

/// A checkout of the python-calc repository with an engine commit outside the allow-list (`docs/engine.md`), and agentd's data directory.
async fn checkout(label: &str) -> (Worktree, PathBuf) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run-hamignore", "a1", &src)
        .await
        .unwrap();
    write(&wt.repo, "docs/engine.md", "The engine's notes.\n");
    git(&wt.repo, &["add", "--", "docs/engine.md"]);
    git(&wt.repo, &["commit", "-q", "-m", "Engine commit"]);
    (wt, d.join("agent-data"))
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

fn untracked(repo: &Path) -> String {
    git(repo, &["status", "--porcelain", "--untracked-files=all"])
}

fn ignore<'a>(patterns: &'a str, data: &'a Path, records: &'a Records) -> CommitIgnore<'a> {
    CommitIgnore {
        patterns: patterns.as_bytes(),
        scratch: data,
        records,
    }
}

fn scratch_left_out() -> Ignored {
    Ignored::LeftOut {
        files: SCRATCH.iter().map(|f| (*f).to_string()).collect(),
        entries: vec![
            "suite-scratch-0001/".to_string(),
            "suite-scratch-0002/".to_string(),
        ],
    }
}

/// What the engine leaves besides the scratch: an untracked file under `src/` and under `tests/`, a tracked edit outside the allow-list, a
/// file it staged outside the allow-list, and its commit (`docs/engine.md`, made by [`checkout`]).
fn the_engine_leaves_its_work(repo: &Path) {
    write(repo, "src/new.py", "def new():\n    return 1\n");
    write(repo, "tests/test_new.py", "def test_new():\n    pass\n");
    write(repo, "docs/engine.md", "The engine's notes, edited.\n");
    write(repo, "staged.txt", "staged by the engine\n");
    git(repo, &["add", "--", "staged.txt"]);
}

fn the_engine_work_is_committed(repo: &Path) {
    for f in [
        "src/new.py",
        "tests/test_new.py",
        "staged.txt",
        "docs/engine.md",
    ] {
        assert!(in_head(repo, f), "{f} is committed");
    }
    assert_eq!(
        git(repo, &["show", "HEAD:docs/engine.md"]),
        "The engine's notes, edited.",
        "the tracked edit outside the allow-list is committed"
    );
    assert!(
        git(repo, &["log", "--format=%s"]).contains("Engine commit"),
        "the engine's commit stays in the history"
    );
}

fn the_scratch_stays_out_and_in_the_tree(repo: &Path) {
    for f in SCRATCH {
        assert!(!in_head(repo, f), "{f} is not committed");
        assert_eq!(
            std::fs::read_to_string(repo.join(f)).unwrap(),
            scratch_text(f),
            "{f} stays in the work tree"
        );
    }
    assert_eq!(
        untracked(repo),
        SCRATCH
            .iter()
            .map(|f| format!("?? {f}"))
            .collect::<Vec<_>>()
            .join("\n"),
        "the files left out stay untracked, and nothing else is"
    );
}

#[tokio::test]
async fn i1456_an_allow_list_leaves_the_scratch_out_and_commits_the_engine_work() {
    let (wt, data) = checkout("i1456-allow").await;
    write_scratch(&wt.repo);
    the_engine_leaves_its_work(&wt.repo);
    let records = Records::Default;
    let (head, found, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        None,
        Some(&ignore(ALLOW_LIST, &data, &records)),
    )
    .await
    .unwrap();
    assert_eq!(ignored, scratch_left_out());
    assert_eq!(found, Scanned::Nothing, "no scan was asked for");
    assert_eq!(head, git(&wt.repo, &["rev-parse", "HEAD"]));
    assert_eq!(
        git(&wt.repo, &["log", "-1", "--format=%s"]),
        "harness: turn 1"
    );
    the_engine_work_is_committed(&wt.repo);
    the_scratch_stays_out_and_in_the_tree(&wt.repo);
}

#[tokio::test]
async fn i1456_a_deny_pattern_leaves_the_scratch_out_and_commits_the_rest() {
    let (wt, data) = checkout("i1456-deny").await;
    write_scratch(&wt.repo);
    the_engine_leaves_its_work(&wt.repo);
    write(&wt.repo, "top.txt", "a file at the root\n");
    let records = Records::Default;
    let (_, found, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    assert_eq!(ignored, scratch_left_out());
    assert_eq!(found, Scanned::Nothing);
    the_engine_work_is_committed(&wt.repo);
    assert!(
        in_head(&wt.repo, "top.txt"),
        "a file the pattern does not match is committed"
    );
    the_scratch_stays_out_and_in_the_tree(&wt.repo);
}

/// A folder whose untracked files were not all left out is named file by file.
#[tokio::test]
async fn i1456_a_folder_partly_matched_is_named_file_by_file() {
    let (wt, data) = checkout("i1456-partly").await;
    write(&wt.repo, "suite-scratch-0001/keep.txt", "kept\n");
    write(&wt.repo, "suite-scratch-0001/run.log", "log\n");
    let records = Records::Default;
    let (_, _, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        None,
        Some(&ignore("*.log\n", &data, &records)),
    )
    .await
    .unwrap();
    assert_eq!(
        ignored,
        Ignored::LeftOut {
            files: vec!["suite-scratch-0001/run.log".to_string()],
            entries: vec!["suite-scratch-0001/run.log".to_string()],
        }
    );
    assert!(in_head(&wt.repo, "suite-scratch-0001/keep.txt"));
}

#[tokio::test]
async fn i1456_the_run_records_are_committed_whatever_hamignore_says() {
    let (wt, data) = checkout("i1456-records").await;
    write(&wt.repo, ".ham/lifecycle/red/01-first.txt", "command: x\n");
    write(&wt.repo, ".ham/lifecycle/LOG.md", "RUN | x | exit 1\n");
    write(&wt.repo, ".ham/research/01-topic.md", "Question.\n");
    write(&wt.repo, ".ham/context/INDEX.md", "None: nothing read.\n");
    write(&wt.repo, ".ham/scratch.txt", "no record\n");
    let records = Records::Default;
    let (_, _, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        None,
        Some(&ignore(ALLOW_LIST, &data, &records)),
    )
    .await
    .unwrap();
    for f in [
        ".ham/lifecycle/red/01-first.txt",
        ".ham/lifecycle/LOG.md",
        ".ham/research/01-topic.md",
        ".ham/context/INDEX.md",
    ] {
        assert!(in_head(&wt.repo, f), "the record {f} is committed");
    }
    assert_eq!(
        ignored,
        Ignored::LeftOut {
            files: vec![".ham/scratch.txt".to_string()],
            entries: vec![".ham/scratch.txt".to_string()],
        },
        "only the file that is no record is left out"
    );
}

#[test]
fn i1456_the_records_predicate_keeps_the_state_folders_in_every_case() {
    let moved = Records::Moved("docs".to_string());
    for records in [
        &Records::Default,
        &Records::Off,
        &moved,
        &Records::Invalid("x".into()),
    ] {
        let earlier_log = format!("{EARLIER_BASE}/lifecycle/LOG.md");
        for p in [
            ".ham/lifecycle/GOAL.md",
            ".ham/research/01.md",
            ".ham/context/INDEX.md",
            ".ham/records",
            earlier_log.as_str(),
        ] {
            assert!(is_record(p, records), "{p} under {records:?}");
        }
        for p in [
            "src/a.py",
            ".ham/test-command",
            ".ham/scratch.txt",
            ".hamx/lifecycle/a",
        ] {
            assert!(!is_record(p, records), "{p} under {records:?}");
        }
    }
    assert!(is_record("docs/lifecycle/LOG.md", &moved));
    assert!(!is_record("docs/lifecycle/LOG.md", &Records::Default));
}

/// No `.hamignore`: the head's tree and the scan's result are those of `commit_turn_as_scanned` on the same checkout.
#[tokio::test]
async fn i1456_without_hamignore_the_commit_is_that_of_the_scanned_commit() {
    let (a, data_a) = checkout("i1456-none-a").await;
    let (b, data_b) = checkout("i1456-none-b").await;
    for wt in [&a, &b] {
        write(&wt.repo, SESSION, &session_record("i1456-none"));
        write_scratch(&wt.repo);
        the_engine_leaves_its_work(&wt.repo);
    }
    let (_, found_a, ignored) = commit_turn_as_ignoring(&a, 1, &AUTHOR, Some(&scan(&data_a)), None)
        .await
        .unwrap();
    let (_, found_b) = commit_turn_as_scanned(&b, 1, &AUTHOR, Some(&scan(&data_b)))
        .await
        .unwrap();
    assert_eq!(ignored, Ignored::Nothing);
    assert_eq!(found_a, found_b);
    assert_eq!(
        git(&a.repo, &["rev-parse", "HEAD^{tree}"]),
        git(&b.repo, &["rev-parse", "HEAD^{tree}"])
    );
    assert!(in_head(&a.repo, SCRATCH[0]), "nothing names the scratch");
}

/// A `.gitignore` that the stand-in suite writes into its scratch folder with `!*` does not keep the folder's files in the commit:
/// `.hamignore` decides alone which untracked files it matches.
#[tokio::test]
async fn i1456_a_gitignore_the_suite_writes_does_not_keep_matched_files() {
    let (wt, data) = checkout("i1456-nested-negation").await;
    write(&wt.repo, "suite-scratch-0001/.gitignore", "!*\n");
    write(&wt.repo, "suite-scratch-0001/run.log", "log\n");
    let records = Records::Default;
    let (_, _, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    assert_eq!(
        ignored,
        Ignored::LeftOut {
            files: vec![
                "suite-scratch-0001/.gitignore".to_string(),
                "suite-scratch-0001/run.log".to_string(),
            ],
            entries: vec!["suite-scratch-0001/".to_string()],
        }
    );
    assert!(!in_head(&wt.repo, "suite-scratch-0001/run.log"));
}

/// A negation in the repository's own `.gitignore` re-includes a file for git; an allow-list in `.hamignore` still leaves that file out
/// when it is untracked, and the file stays in the tree.
#[tokio::test]
async fn i1456_a_gitignore_negation_does_not_override_the_allow_list() {
    let (wt, data) = checkout("i1456-root-negation").await;
    write(&wt.repo, ".gitignore", "*.env\n!example.env\n");
    git(&wt.repo, &["add", "--", ".gitignore"]);
    git(&wt.repo, &["commit", "-q", "-m", "Ignore env files"]);
    write(&wt.repo, "example.env", "NAME=value\n");
    write(&wt.repo, "src/new.py", "def new():\n    return 1\n");
    let records = Records::Default;
    let (_, _, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        None,
        Some(&ignore(ALLOW_LIST, &data, &records)),
    )
    .await
    .unwrap();
    assert_eq!(
        ignored,
        Ignored::LeftOut {
            files: vec!["example.env".to_string()],
            entries: vec!["example.env".to_string()],
        }
    );
    assert!(!in_head(&wt.repo, "example.env"));
    assert!(wt.repo.join("example.env").is_file());
    assert!(in_head(&wt.repo, "src/new.py"));
}

/// The scanner never reads a matched file: a matched file with a digest under a key-like name and one clean file the pattern does not
/// match give `Clean { files: 1 }`.
#[tokio::test]
async fn i1456_the_scanner_never_reads_a_matched_file() {
    let (wt, data) = checkout("i1456-not-scanned").await;
    let matched = "suite-scratch-0001/session.json";
    write(&wt.repo, matched, &session_record("i1456-not-scanned"));
    write(&wt.repo, "src/new.py", "def new():\n    return 1\n");
    let records = Records::Default;
    let (_, found, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        Some(&scan(&data)),
        Some(&ignore(DENY, &data, &records)),
    )
    .await
    .unwrap();
    assert_eq!(found, Scanned::Clean { files: 1 });
    assert_eq!(
        ignored,
        Ignored::LeftOut {
            files: vec![matched.to_string()],
            entries: vec!["suite-scratch-0001/".to_string()],
        }
    );
    assert!(!in_head(&wt.repo, matched));
    assert!(in_head(&wt.repo, "src/new.py"));
}

/// A matched file and a flagged file the pattern does not match are both left out; the one value of the end has both, with the rules
/// `commit-ignore` and the scanner's.
#[tokio::test]
async fn i1456_a_matched_file_and_a_flagged_file_are_both_left_out() {
    let (wt, data) = checkout("i1456-both").await;
    write(&wt.repo, "suite-scratch-0001/run.log", "log\n");
    write(&wt.repo, SESSION, &session_record("i1456-both"));
    let records = Records::Default;
    let (_, found, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        Some(&scan(&data)),
        Some(&ignore(DENY, &data, &records)),
    )
    .await
    .unwrap();
    assert_eq!(
        found,
        Scanned::LeftOut {
            files: vec![SESSION.to_string()],
            rules: vec!["generic-api-key".to_string()],
        }
    );
    assert!(!in_head(&wt.repo, SESSION) && !in_head(&wt.repo, "suite-scratch-0001/run.log"));
    assert_eq!(
        left_out_of(&found, &ignored),
        Scanned::LeftOut {
            files: vec![
                SESSION.to_string(),
                "suite-scratch-0001/run.log".to_string()
            ],
            rules: vec![COMMIT_IGNORE.to_string(), "generic-api-key".to_string()],
        }
    );
    assert_eq!(COMMIT_IGNORE, "commit-ignore");
}

#[tokio::test]
async fn i1456_a_scanner_that_cannot_start_keeps_the_matched_files_out() {
    let (wt, data) = checkout("i1456-no-start").await;
    write_scratch(&wt.repo);
    write(&wt.repo, "src/new.py", "def new():\n    return 1\n");
    let mut s = scan(&data);
    s.gitleaks = data.join("no-such-scanner");
    let records = Records::Default;
    let (_, found, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        Some(&s),
        Some(&ignore(DENY, &data, &records)),
    )
    .await
    .unwrap();
    assert!(matches!(found, Scanned::NotRun(_)), "{found:?}");
    assert_eq!(ignored, scratch_left_out());
    the_scratch_stays_out_and_in_the_tree(&wt.repo);
    assert!(in_head(&wt.repo, "src/new.py"));
    assert_eq!(
        left_out_of(&found, &ignored),
        Scanned::LeftOut {
            files: SCRATCH.iter().map(|f| (*f).to_string()).collect(),
            rules: vec![COMMIT_IGNORE.to_string()],
        }
    );
}

#[tokio::test]
async fn i1456_with_no_scanner_the_matched_files_are_left_out_too() {
    let (wt, data) = checkout("i1456-no-scanner").await;
    write_scratch(&wt.repo);
    let records = Records::Default;
    let (_, found, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    assert_eq!(found, Scanned::Nothing);
    assert_eq!(ignored, scratch_left_out());
    the_scratch_stays_out_and_in_the_tree(&wt.repo);
}

/// The patterns cannot be written to agentd's data directory: nothing is left out, the commit holds every file, and the result says why.
#[tokio::test]
async fn i1456_a_pattern_file_that_cannot_be_written_commits_every_file() {
    let (wt, data) = checkout("i1456-no-write").await;
    write_scratch(&wt.repo);
    std::fs::create_dir_all(data.parent().unwrap()).unwrap();
    std::fs::write(&data, b"a file where the data directory should be").unwrap();
    let records = Records::Default;
    let (_, _, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    assert!(matches!(&ignored, Ignored::NotApplied(_)), "{ignored:?}");
    for f in SCRATCH {
        assert!(in_head(&wt.repo, f), "{f} is committed");
    }
}

/// A pattern that matches nothing leaves nothing out.
#[tokio::test]
async fn i1456_a_hamignore_that_matches_nothing_changes_nothing() {
    let (wt, data) = checkout("i1456-nothing").await;
    write(&wt.repo, "src/new.py", "def new():\n    return 1\n");
    let records = Records::Default;
    let (_, _, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    assert_eq!(ignored, Ignored::Nothing);
    assert!(in_head(&wt.repo, "src/new.py"));
}

/// The summary's record keeps `commit-ignore` when the scanner's rules alone would fill its 300 characters, and the record is valid.
#[test]
fn i1456_the_record_keeps_commit_ignore_when_the_scanner_rules_fill_it() {
    // Rules that sort before `commit-ignore` and after it, each 24 characters: together far more than 300.
    let mut rules: Vec<String> = (0..20)
        .map(|i| format!("aa-rule-of-the-scan-{i:04}"))
        .chain((0..20).map(|i| format!("zz-rule-of-the-scan-{i:04}")))
        .collect();
    rules.push(COMMIT_IGNORE.to_string());
    rules.sort();
    let found = Scanned::LeftOut {
        files: vec!["suite-scratch-0001/run.log".to_string()],
        rules,
    };
    let record = left_out_record(&found, true).expect("a record");
    assert!(record.is_valid(), "{record:?}");
    assert!(
        record.rules.iter().any(|r| r == COMMIT_IGNORE),
        "{:?}",
        record.rules
    );
    assert!(record.rules.join(", ").chars().count() <= MAX_OBSERVATION_CHARS);
    let mut sorted = record.rules.clone();
    sorted.sort();
    assert_eq!(record.rules, sorted, "the rules are sorted");
    assert!(record.rules.len() > 2, "scanner rules fill the rest");
}

/// A record with no `commit-ignore` is cut as before: the rules in their order while they fit.
#[test]
fn i1456_a_record_without_commit_ignore_is_cut_as_before() {
    let rules: Vec<String> = (0..40)
        .map(|i| format!("aa-rule-of-the-scan-{i:04}"))
        .collect();
    let found = Scanned::LeftOut {
        files: vec![SESSION.to_string()],
        rules: rules.clone(),
    };
    let record = left_out_record(&found, false).expect("a record");
    let mut kept: Vec<String> = Vec::new();
    for r in &rules {
        kept.push(r.clone());
        if kept.join(", ").chars().count() > MAX_OBSERVATION_CHARS {
            kept.pop();
            break;
        }
    }
    assert_eq!(record.rules, kept);
}

// ---- whole sessions -------------------------------------------------------------------------------------------------------------------

/// What the engine does with `.hamignore` while it works.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EngineEdit {
    /// It commits an emptied `.hamignore` (the base holds the deny pattern).
    Empties,
    /// It writes `.hamignore` with the deny pattern into the tree and never adds it (the base holds none).
    WritesUntracked,
    /// It leaves `.hamignore` as the base holds it.
    Leaves,
}

/// How a whole session of the issue's case is set up.
struct Case {
    /// The base commit holds `.hamignore` with the deny pattern.
    base_hamignore: bool,
    edit: EngineEdit,
    /// The session's prompt deadline; `None`: the support's 120 s.
    timeout_s: Option<u32>,
    /// The engine ends its turn once the scratch is written; else it holds until the prompt deadline.
    end_turn: bool,
    cfg: fn(&mut agentd::config::Config),
    opts: fn(&mut Opts),
    before: fn(&mut Direct),
}

impl Default for Case {
    fn default() -> Self {
        Self {
            base_hamignore: true,
            edit: EngineEdit::Empties,
            timeout_s: None,
            end_turn: true,
            cfg: |_| {},
            opts: |_| {},
            before: |_| {},
        }
    }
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

fn base_files(base_hamignore: bool) -> Vec<(&'static str, &'static str)> {
    if base_hamignore {
        vec![(".hamignore", DENY)]
    } else {
        Vec::new()
    }
}

/// A whole session: the real driver in process, the fake engine, a fake AWS; no AWS call is made. The engine commits its two files; the
/// stand-in suite (played by the test) writes [`SCRATCH`] and never cleans up. Returns the session, its answer and a clone of the delivered
/// bundle.
async fn whole_run(label: &str, case: Case) -> (Direct, InvocationResponse, PathBuf) {
    let steps = scratch(label).join("engine-steps");
    std::fs::write(&steps, "6\n").unwrap();
    let cfg = case.cfg;
    let mut opts = Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        edit_cfg: Some(Box::new(move |c: &mut agentd::config::Config| {
            with_scanner(c);
            cfg(c);
        })),
        repo_files: base_files(case.base_hamignore),
        ..Opts::default()
    };
    if let Some(t) = case.timeout_s {
        opts.timeout_s = t;
    }
    (case.opts)(&mut opts);
    let mut d = Direct::start(opts).await;
    (case.before)(&mut d);
    let end_turn = case.end_turn;
    let edit = case.edit;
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
        match edit {
            EngineEdit::Empties => {
                std::fs::write(repo.join(".hamignore"), "").unwrap();
                git(&repo, &["add", "--", ".hamignore"]);
                git(&repo, &["commit", "-q", "-m", "Empty .hamignore"]);
            }
            EngineEdit::WritesUntracked => std::fs::write(repo.join(".hamignore"), DENY).unwrap(),
            EngineEdit::Leaves => {}
        }
        // The stand-in suite, stopped before its clean-up.
        write_scratch(&repo);
        if end_turn {
            std::fs::write(&steps, "1000000\n").unwrap();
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
    (d, resp, clone)
}

fn the_line(d: &Direct, prefix: &str) -> Option<String> {
    d.log.lines().into_iter().find(|l| l.starts_with(prefix))
}

const HAMIGNORE_LINE: &str = "direct turn commit .hamignore: 3 untracked files the engine never added to git matched .hamignore and are left out: suite-scratch-0001/, suite-scratch-0002/";

/// Root invariant 9: the copy of the end holds the scratch.
fn the_copy_of_the_end_holds_the_scratch(d: &Direct, label: &str) {
    let copy = d
        .aws
        .get(&keys::snapshot_bundle_key(RUN))
        .expect("the bundle of the copy of the end");
    let copied = checkout_of_copy_bytes(&d.aws, &d.dir, &copy, label);
    for f in SCRATCH {
        assert_eq!(
            std::fs::read_to_string(copied.join(f)).ok().as_deref(),
            Some(scratch_text(f).as_str()),
            "root invariant 9: the copy of the end holds {f}"
        );
    }
}

fn the_clone_holds_the_engine_files(clone: &Path) {
    assert!(clone.join("src/calc.py").is_file());
    assert!(clone.join("tests/test_calc.py").is_file());
}

/// THE CASE OF THE ISSUE: a session stopped by its deadline in the middle of a stand-in suite. The delivered head lacks the scratch folders
/// and holds the engine's files, the copy of the end holds the folders, the summary counts them with the rule `commit-ignore`, and the log
/// names the folders. The engine committed an emptied `.hamignore`, which changes nothing: the file is read from the base.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_a_session_stopped_mid_suite_delivers_without_the_scratch() {
    let (d, resp, clone) = whole_run(
        "i1456-deadline",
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
        "the session stopped on its deadline: {resp:?}"
    );
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedTimeout);
    for dir in ["suite-scratch-0001", "suite-scratch-0002"] {
        assert!(
            !clone.join(dir).exists(),
            "the delivered head does not hold {dir}"
        );
    }
    the_clone_holds_the_engine_files(&clone);
    assert_eq!(
        std::fs::read_to_string(clone.join(".hamignore")).unwrap(),
        "",
        "the engine's own commit of .hamignore is delivered as it made it"
    );
    the_copy_of_the_end_holds_the_scratch(&d, "i1456-deadline-copy");
    let line = the_line(&d, "direct turn commit .hamignore: ");
    println!("{}", line.as_deref().unwrap_or("(no .hamignore line)"));
    println!("leftOut: {}", serde_json::to_string(&s.left_out).unwrap());
    assert_eq!(line.as_deref(), Some(HAMIGNORE_LINE), "{:?}", d.log.lines());
    assert_eq!(
        s.left_out,
        Some(DirectLeftOut {
            files: 3,
            first: SCRATCH[0].to_string(),
            rules: vec![COMMIT_IGNORE.to_string()],
            copied: true,
        })
    );
}

/// The control arm: the same session on a base without `.hamignore`; the engine writes one with the pattern into the tree. The folders are
/// delivered.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_without_hamignore_at_the_base_the_scratch_is_delivered() {
    let (d, resp, clone) = whole_run(
        "i1456-control",
        Case {
            base_hamignore: false,
            edit: EngineEdit::WritesUntracked,
            timeout_s: Some(40),
            end_turn: false,
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::TimedOut, "{resp:?}");
    for f in SCRATCH {
        assert_eq!(
            std::fs::read_to_string(clone.join(f)).ok().as_deref(),
            Some(scratch_text(f).as_str()),
            "{f} is delivered"
        );
    }
    println!(
        "TRIGGER PRESENT: without .hamignore at the base the delivered head holds {} scratch files; the engine's own .hamignore in the tree changed nothing",
        SCRATCH.len()
    );
    assert_eq!(d.summary().left_out, None);
    assert!(the_line(&d, "direct turn commit .hamignore").is_none());
}

/// No scanner configured: the leave-out by pattern needs none.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_a_session_with_no_scanner_leaves_the_scratch_out() {
    let (d, resp, clone) = whole_run(
        "i1456-no-scanner-run",
        Case {
            timeout_s: Some(600),
            cfg: |c| c.direct.gitleaks_bin = None,
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(!clone.join("suite-scratch-0001").exists());
    the_clone_holds_the_engine_files(&clone);
    assert_eq!(
        the_line(&d, "direct turn commit .hamignore: ").as_deref(),
        Some(HAMIGNORE_LINE)
    );
    assert!(
        the_line(&d, "direct turn commit secret scan").is_none(),
        "{:?}",
        d.log.lines()
    );
    let left = d.summary().left_out.expect("leftOut");
    assert_eq!(
        (left.files, left.rules, left.copied),
        (3, vec![COMMIT_IGNORE.to_string()], true)
    );
}

/// A copy of the end that was not saved: the files left out are committed after all, and the log line names `.hamignore`.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_a_copy_of_the_end_that_is_not_saved_commits_the_scratch_after_all() {
    let (d, resp, clone) = whole_run(
        "i1456-copy-fails",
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
        "the first try of the copy of the end failed"
    );
    for f in SCRATCH {
        assert!(clone.join(f).is_file(), "the bundle holds {f}");
    }
    assert_eq!(d.summary().left_out, None);
    let want = format!(
        "direct turn commit left out undone: the copy of the end was not saved, so 3 files left out (3 matched .hamignore) are committed after all: {}",
        SCRATCH.join(", ")
    );
    assert!(
        d.log.lines().iter().any(|l| l == &want),
        "{:?}",
        d.log.lines()
    );
}

/// A session that saves no copies leaves nothing out, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_a_session_that_saves_no_copies_leaves_nothing_out() {
    let (d, resp, clone) = whole_run(
        "i1456-no-copies",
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
    for f in SCRATCH {
        assert!(clone.join(f).is_file(), "{f} is committed");
    }
    assert_eq!(d.summary().left_out, None);
    assert!(
        d.log.lines().iter().any(|l| l
            == "direct turn commit .hamignore not applied: this session saves no copies, so the commit holds every file"),
        "{:?}",
        d.log.lines()
    );
}

/// A `.hamignore` at the base that is a symbolic link is not applied, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_a_hamignore_that_is_a_link_is_not_applied() {
    let (d, resp, clone) = whole_run(
        "i1456-link",
        Case {
            base_hamignore: false,
            edit: EngineEdit::Leaves,
            timeout_s: Some(600),
            before: |d| {
                // The base of the run gets `.hamignore` as a link to a file with the deny pattern.
                let repo = d.dir.join("python-calc");
                std::fs::write(repo.join("patterns.txt"), DENY).unwrap();
                std::os::unix::fs::symlink("patterns.txt", repo.join(".hamignore")).unwrap();
                git(&repo, &["add", "-A"]);
                git(&repo, &["commit", "-q", "-m", ".hamignore as a link"]);
                let bundle = d.dir.join("repo-link.bundle");
                git(
                    &repo,
                    &["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"],
                );
                d.aws
                    .put(&keys::repo_bundle_key(RUN), std::fs::read(&bundle).unwrap());
            },
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        git(&clone, &["ls-tree", "HEAD", "--", ".hamignore"])
            .split_whitespace()
            .next(),
        Some("120000"),
        "the base holds .hamignore as a link"
    );
    for f in SCRATCH {
        assert!(clone.join(f).is_file(), "{f} is committed");
    }
    assert_eq!(d.summary().left_out, None);
    assert!(
        d.log.lines().iter().any(|l| l
            == "direct turn commit .hamignore not applied: the base commit holds .hamignore as a symbolic link, not as a file"),
        "{:?}",
        d.log.lines()
    );
}

/// A `.hamignore` at the base that is a folder is not applied, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_a_hamignore_that_is_a_folder_is_not_applied() {
    let (d, resp, clone) = whole_run(
        "i1456-folder",
        Case {
            base_hamignore: false,
            edit: EngineEdit::Leaves,
            timeout_s: Some(600),
            opts: |o| o.repo_files = vec![(".hamignore/patterns", DENY)],
            ..Case::default()
        },
    )
    .await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    for f in SCRATCH {
        assert!(clone.join(f).is_file(), "{f} is committed");
    }
    assert_eq!(d.summary().left_out, None);
    assert!(
        d.log.lines().iter().any(|l| l
            == "direct turn commit .hamignore not applied: the base commit holds .hamignore as a folder, not as a file"),
        "{:?}",
        d.log.lines()
    );
}

// ---- a later session ------------------------------------------------------------------------------------------------------------------

/// Session 2 of that run, restoring session 1's final bundle as the service names it.
async fn second_session(base: &str, head: &str) -> Direct {
    let mut d2 = Direct::start(Opts {
        edit_cfg: Some(Box::new(with_scanner)),
        repo_files: base_files(true),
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

fn summary_2(d2: &Direct) -> DirectSummary {
    serde_json::from_slice(
        &d2.aws
            .get(&keys::summary_key_t(RUN, 2))
            .expect("session 2's summary"),
    )
    .unwrap()
}

/// A session that hands the run over leaves the scratch out of its bundle; the next session carries it back from that session's copy of
/// the end and leaves it out again, because it reads `.hamignore` from the same base.
#[tokio::test(flavor = "multi_thread")]
async fn i1456_a_later_session_carries_the_scratch_back_and_leaves_it_out_again() {
    let (d1, resp, clone) = whole_run(
        "i1456-carry",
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
        "session 1 hands over"
    );
    assert!(!clone.join("suite-scratch-0001").exists());
    let s1 = d1.summary();
    let head = s1.git.head_sha.clone().expect("session 1 delivered a head");
    let base = s1.git.base_sha.clone().expect("session 1 has a base");
    let bundle = d1
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("session 1's bundle");
    let d2 = second_session(&base, &head).await;
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    for key in [
        keys::summary_key_t(RUN, 1),
        keys::snapshot_bundle_key_t(RUN, 1),
        keys::snapshot_json_key_t(RUN, 1),
    ] {
        d2.aws
            .put(&key, d1.aws.get(&key).expect("session 1 stored it"));
    }
    let (_, resp2) = d2.invoke().await;
    assert_eq!(resp2.outcome, TurnOutcome::Completed, "{resp2:?}");
    let tree = d2.worktree();
    for f in SCRATCH {
        assert_eq!(
            std::fs::read_to_string(tree.join(f)).ok().as_deref(),
            Some(scratch_text(f).as_str()),
            "the next session's tree holds {f}"
        );
        assert_eq!(git(&tree, &["ls-files", "--", f]), "", "{f} is untracked");
    }
    assert!(
        d2.log.lines().iter().any(|l| l.starts_with(
            "direct turn carried from the copy of an earlier session's end: 3 file(s)"
        )),
        "{:?}",
        d2.log.lines()
    );
    let file2 = d2.dir.join("i1456-carry-2.bundle");
    std::fs::write(
        &file2,
        d2.aws
            .get(&keys::bundle_key_t(RUN, 2))
            .expect("session 2's bundle"),
    )
    .unwrap();
    let clone2 = scratch("i1456-carry-2").join("clone");
    git(
        clone2.parent().unwrap(),
        &[
            "clone",
            "-q",
            "-b",
            &format!("harness/{RUN}/direct"),
            file2.to_str().unwrap(),
            clone2.to_str().unwrap(),
        ],
    );
    assert!(
        !clone2.join("suite-scratch-0001").exists(),
        "session 2's head does not hold the scratch"
    );
    assert!(
        d2.log.lines().iter().any(|l| l == HAMIGNORE_LINE),
        "{:?}",
        d2.log.lines()
    );
    let left = summary_2(&d2).left_out.expect("session 2 names the files");
    assert_eq!(
        (left.files, left.first.as_str(), left.rules, left.copied),
        (3, SCRATCH[0], vec![COMMIT_IGNORE.to_string()], true)
    );
}
