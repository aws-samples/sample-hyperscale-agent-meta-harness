//! Issues 1402 and 1420, the callback pause: what shipped text the run-label check reads, and plain issue wording in shipped text.
//! The check reads the files git tracks when the tree is a git work tree, so an untracked or ignored file (a local log, a run's zip)
//! never fails it; a tree without git is walked as before.
#![allow(clippy::unwrap_used)]

use crate::d1402fixfixfixfix_run_labels::{git_in, shipped_files};
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    let out = git_in(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn names(root: &Path, files: &[PathBuf]) -> Vec<String> {
    let mut v: Vec<String> = files
        .iter()
        .map(|f| {
            f.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    v.sort();
    v
}

#[test]
fn d1402fix5_the_run_label_check_reads_only_the_files_git_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    git(&root, &["init", "-q"]);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "// issue 1420\n").unwrap();
    std::fs::write(root.join("tests/t.rs"), "// a test\n").unwrap();
    std::fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    git(&root, &["add", "src/lib.rs", "tests/t.rs", ".gitignore"]);
    // A local log (ignored) and a note nobody added (untracked) that name a run are no shipped text.
    std::fs::write(root.join("answer.log"), "the review of run D1402\n").unwrap();
    std::fs::write(root.join("check.stdout"), "run D1420 ended\n").unwrap();
    assert_eq!(
        names(&root, &shipped_files(&root)),
        [".gitignore", "src/lib.rs"],
        "an untracked or ignored file is read, or a test folder is not left out"
    );
}

/// A git hook exports `GIT_DIR` and `GIT_INDEX_FILE`; the check's git runs on the tree it names, never on the caller's repository.
#[test]
fn d1402fix5_the_check_runs_git_without_the_callers_repository_variables() {
    let cmd = git_in(Path::new("."));
    let removed: Vec<String> = cmd
        .get_envs()
        .filter(|(_, v)| v.is_none())
        .map(|(k, _)| k.to_string_lossy().to_string())
        .collect();
    for v in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        assert!(
            removed.iter().any(|r| r == v),
            "{v} is passed to git: {removed:?}"
        );
    }
}

#[test]
fn d1402fix5_a_tree_without_git_is_walked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "// issue 1420\n").unwrap();
    std::fs::write(root.join("notes.md"), "issue 1420\n").unwrap();
    std::fs::write(root.join("target/out.txt"), "run D1402\n").unwrap();
    assert_eq!(
        names(&root, &shipped_files(&root)),
        ["notes.md", "src/lib.rs"]
    );
}

/// Shipped text names the issue, not the round of review that asked for a change.
#[test]
fn d1402fix5_shipped_text_names_issue_1420_without_a_round_of_review() {
    let root = repo_root();
    let mut found = vec![];
    for rel in [
        "crates/run-session/src/slices.rs",
        "crates/run-session/AGENTS.md",
        "crates/harness-protocol/AGENTS.md",
    ] {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        for (i, line) in text.lines().enumerate() {
            if line.contains("round of review") {
                found.push(format!("{rel}:{}", i + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "a round of review in shipped text: {found:?}"
    );
}

/// The doc comment of `risk_model::EVALUATOR` in `text` (the source of `risk_model.rs`), its lines joined by a space.
fn evaluator_comment(text: &str) -> String {
    let at = text.find("pub const EVALUATOR").unwrap();
    text[..at]
        .lines()
        .rev()
        .take_while(|l| l.trim_start().starts_with("///"))
        .map(|l| l.trim_start().trim_start_matches("///").trim())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" ")
}

fn check_evaluator_comment(comment: &str) {
    assert!(
        comment.matches("review of issue 762").count() <= 1,
        "the comment names the review more than once: {comment}"
    );
    for version in ["risk-model/2", "risk-model/3"] {
        assert_eq!(comment.matches(version).count(), 1, "{version}: {comment}");
    }
}

#[test]
fn d1402fix5_the_evaluator_comment_names_the_review_of_issue_762_once() {
    let text =
        std::fs::read_to_string(repo_root().join("crates/run-session/src/risk_model.rs")).unwrap();
    check_evaluator_comment(&evaluator_comment(&text));
}

/// Issue 1402: the public export drops the sentence that names the review from the comment; the check holds on that text too.
#[test]
fn d1402fix5_the_evaluator_comment_check_holds_on_the_public_text() {
    let text =
        std::fs::read_to_string(repo_root().join("crates/run-session/src/risk_model.rs")).unwrap();
    let public = text.replace(" Both come from the review of issue 762.", "");
    let comment = evaluator_comment(&public);
    assert!(
        !comment.contains("Both come from"),
        "the public text still holds the sentence: {comment}"
    );
    check_evaluator_comment(&comment);
}
