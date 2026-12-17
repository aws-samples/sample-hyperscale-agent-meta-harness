//! Issue 905, item 5: the restore of a copy that needs no start bundle is all or nothing (`workspace::prepare_from_bundle_state`).
//!
//! A restore with no base (the run's own start bundle, or a copy that holds the whole history, such as the copy of a tree the engine
//! left without `.git`) was cloned straight into the place of the checkout. A clone whose checkout failed on one file, or a machine
//! that was ended between the clone and the checkout, left a repository there, and the next invocation took that half checkout for
//! the work of an earlier one (`workspace::checkout_left`). The restore is now made in the folder beside the place of the checkout
//! (`repo.restoring`), checked (every tracked file is in the tree as the commit has it) and only then renamed into place; on a failure
//! the folder is removed, the place is left as it was, and the error names the first file that failed.
//!
//! The file that fails here is one whose name has a component longer than the file system takes (255 bytes): git records it in a
//! commit with `update-index --cacheinfo` and `commit-tree`, and no checkout can write it. git 2.50 says so on its error output and
//! still ends a `checkout -B` with exit 0, so only a check of the tree finds it.
//!
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::workspace::prepare_from_bundle_state;
use common::{git, python_calc, scratch};
use std::path::{Path, PathBuf};

/// The run and the agent of these restores: made-up names.
const RUN: &str = "run905";
const AGENT: &str = "direct";

/// The names in the folder `dir`, sorted; none when it is not there.
fn entries(dir: &Path) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A path whose last component is longer than any file system here takes.
fn unwritable_path() -> String {
    format!("src/{}.py", "n".repeat(300))
}

/// A repository of the python-calc fixture and a second commit above its head that adds [`unwritable_path`]: the good commit and
/// the commit whose checkout fails on that one file.
struct Lab {
    dir: PathBuf,
    repo: PathBuf,
    good: String,
    bad: String,
}

fn lab(label: &str) -> Lab {
    let dir = scratch(label);
    let repo = python_calc(&dir);
    let good = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(dir.join("blob.txt"), "x = 1\n").unwrap();
    let blob = git(
        &repo,
        &["hash-object", "-w", dir.join("blob.txt").to_str().unwrap()],
    );
    git(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{}", unwritable_path()),
        ],
    );
    let tree = git(&repo, &["write-tree"]);
    let bad = git(
        &repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            &good,
            "-m",
            "a file no checkout can write",
        ],
    );
    // The index is put back on the good commit, so the fixture's own work tree stays as it was.
    git(&repo, &["read-tree", &good]);
    Lab {
        dir,
        repo,
        good,
        bad,
    }
}

/// A bundle of the branch `name` at `commit`, whole, with a HEAD that names that branch, as the run's own start bundle has one (a
/// bundle without HEAD clones to an unborn HEAD, and a clone of it checks nothing out whether it is asked to or not).
fn whole_bundle(l: &Lab, name: &str, commit: &str) -> PathBuf {
    git(&l.repo, &["branch", "-f", name, commit]);
    let path = l.dir.join(format!("{name}.bundle"));
    git(
        &l.repo,
        &["symbolic-ref", "HEAD", &format!("refs/heads/{name}")],
    );
    git(
        &l.repo,
        &["bundle", "create", path.to_str().unwrap(), "HEAD", name],
    );
    git(&l.repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    assert!(
        git(&l.repo, &["bundle", "list-heads", path.to_str().unwrap()])
            .lines()
            .any(|h| h.ends_with(" HEAD")),
        "the bundle holds a HEAD"
    );
    path
}

/// The folder that holds the place of the checkout (`repo`) and the stage beside it (`repo.restoring`).
fn place(root: &Path) -> PathBuf {
    root.join(RUN).join(AGENT)
}

/// A restored checkout stands at `commit` on the harness branch with the commit's own files and nothing else.
fn assert_whole(repo: &Path, commit: &str) {
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), commit);
    assert_eq!(
        git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
        format!("harness/{RUN}/{AGENT}")
    );
    assert_eq!(git(repo, &["status", "--porcelain"]), "");
    assert_eq!(git(repo, &["ls-files", "--deleted"]), "");
    assert_eq!(
        std::fs::read_to_string(repo.join("src/calc.py")).unwrap(),
        common::BASE_CALC
    );
}

/// A bundle whose checkout fails on one file: the error names that file, nothing is left in the place of the checkout or beside it,
/// and the next call with a good bundle restores.
#[tokio::test]
async fn i905_a_restore_whose_checkout_fails_on_one_file_leaves_nothing_and_names_the_file() {
    let l = lab("i905-one-file");
    let bad = whole_bundle(&l, "bad", &l.bad);
    let root = l.dir.join("ws");
    let first = prepare_from_bundle_state(&root, RUN, AGENT, &bad, None).await;
    let why = first
        .expect_err("TRIGGER PRESENT: no checkout can write a file whose name is that long")
        .to_string();
    assert!(
        why.contains(&unwritable_path()),
        "the error names the file that failed: {why}"
    );
    // The clone makes no checkout; the tree is written once, by the checkout on the harness branch.
    assert!(
        why.starts_with("git: the checkout did not finish writing"),
        "the checkout is the step that failed: {why}"
    );
    assert!(
        !place(&root).join("repo").join(".git").exists(),
        "a restore that failed leaves no repository that the next call takes for a checkout"
    );
    assert!(
        !place(&root).join("repo.restoring").exists(),
        "a restore that failed leaves no stage beside the place of the checkout"
    );
    assert!(
        entries(&place(&root)).is_empty(),
        "nothing of the restore that failed is left: {:?}",
        entries(&place(&root))
    );

    let good = whole_bundle(&l, "good", &l.good);
    let (wt, fresh) = prepare_from_bundle_state(&root, RUN, AGENT, &good, None)
        .await
        .expect("the next call restores the good bundle");
    assert!(fresh, "the next call made the checkout itself");
    assert_whole(&wt.repo, &l.good);
    assert_eq!(entries(&place(&root)), ["repo"]);
}

/// A stage that a restore cut short left (a machine ended between two steps) is removed, and the restore is made again.
#[tokio::test]
async fn i905_a_stage_left_by_a_cut_restore_is_removed_and_the_restore_made_again() {
    let l = lab("i905-cut-stage");
    let good = whole_bundle(&l, "good", &l.good);
    let root = l.dir.join("ws");
    let stage = place(&root).join("repo.restoring");
    // What a restore cut short leaves: a repository, and a file of a tree half written.
    std::fs::create_dir_all(stage.join("src")).unwrap();
    git(&stage, &["init", "-q", "-b", "main"]);
    std::fs::write(stage.join("src/calc.py"), "half").unwrap();
    let (wt, fresh) = prepare_from_bundle_state(&root, RUN, AGENT, &good, None)
        .await
        .expect("the restore is made again");
    assert!(fresh, "the call made the checkout itself");
    assert_whole(&wt.repo, &l.good);
    assert_eq!(
        entries(&place(&root)),
        ["repo"],
        "the stage the cut restore left is gone"
    );
}

/// A good bundle restored with no base: the harness branch, one checkout in the reflog, the commit's files; and a second call finds
/// that checkout and returns it as it is.
#[tokio::test]
async fn i905_a_good_bundle_is_restored_on_the_harness_branch_with_one_checkout() {
    let l = lab("i905-good");
    let good = whole_bundle(&l, "good", &l.good);
    let root = l.dir.join("ws");
    let (wt, fresh) = prepare_from_bundle_state(&root, RUN, AGENT, &good, None)
        .await
        .expect("a good bundle restores");
    assert!(fresh, "the call made the checkout itself");
    assert_whole(&wt.repo, &l.good);
    let moves = git(&wt.repo, &["reflog", "show", "--format=%gs", "HEAD"]);
    let checkouts: Vec<&str> = moves
        .lines()
        .filter(|m| m.starts_with("checkout:"))
        .collect();
    assert_eq!(checkouts.len(), 1, "{moves}");
    assert!(
        checkouts[0].ends_with(&format!("to harness/{RUN}/{AGENT}")),
        "{moves}"
    );
    std::fs::write(wt.repo.join("src/work.py"), "w = 1\n").unwrap();
    let (again, fresh) = prepare_from_bundle_state(&root, RUN, AGENT, &l.dir.join("ignored"), None)
        .await
        .expect("the checkout left is returned");
    assert!(
        !fresh,
        "the checkout of an earlier invocation is returned as it is"
    );
    assert_eq!(
        std::fs::read_to_string(again.repo.join("src/work.py")).unwrap(),
        "w = 1\n"
    );
}

/// The restore that takes the base first runs the same check: a copy above the base whose checkout fails on one file leaves nothing
/// behind and names the file.
#[tokio::test]
async fn i905_a_restore_above_the_base_whose_checkout_fails_on_one_file_leaves_nothing() {
    let l = lab("i905-above-base");
    let base = whole_bundle(&l, "base", &l.good);
    git(&l.repo, &["branch", "-f", "copy", &l.bad]);
    let copy = l.dir.join("copy.bundle");
    let range = format!("{}..copy", l.good);
    git(
        &l.repo,
        &["bundle", "create", copy.to_str().unwrap(), &range],
    );
    let root = l.dir.join("ws");
    let first = prepare_from_bundle_state(&root, RUN, AGENT, &copy, Some(&base)).await;
    let why = first
        .expect_err("TRIGGER PRESENT: no checkout can write a file whose name is that long")
        .to_string();
    assert!(
        why.contains(&unwritable_path()),
        "the error names the file that failed: {why}"
    );
    assert!(
        entries(&place(&root)).is_empty(),
        "nothing of the restore that failed is left: {:?}",
        entries(&place(&root))
    );
}

/// A rename that fails (a folder that is no repository already stands in the place of the checkout) removes the stage and leaves that
/// folder as it was.
#[tokio::test]
async fn i905_a_restore_whose_rename_fails_removes_the_stage_and_leaves_the_place_as_it_was() {
    let l = lab("i905-rename");
    let good = whole_bundle(&l, "good", &l.good);
    let root = l.dir.join("ws");
    let repo = place(&root).join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("kept.txt"), "kept\n").unwrap();
    let first = prepare_from_bundle_state(&root, RUN, AGENT, &good, None).await;
    let why = first
        .expect_err("TRIGGER PRESENT: a folder that is not empty cannot be renamed over")
        .to_string();
    assert!(why.contains("could not be moved"), "{why}");
    assert_eq!(
        entries(&place(&root)),
        ["repo"],
        "the stage of the restore whose rename failed is gone"
    );
    assert_eq!(entries(&repo), ["kept.txt"], "the place is as it was");
}
