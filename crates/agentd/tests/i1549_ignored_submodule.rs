//! Issue 1549: git obeys `ignore = all` of a submodule in `.gitmodules` and then lists nothing for a submodule whose commit moved. The move
//! is the run's work all the same: each place where the worker asks git what differs says so. Real git in a scratch directory, and one whole
//! run (the real driver in process, the fake engine, a fake AWS).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::goal::tree::TreeFp;
use agentd::direct::slice::carry_into_tree;
use agentd::direct::snapshot::{ScratchRepo, Snapshotter};
use agentd::workspace::{
    TurnAuthor, Worktree, changed_between, commit_missed_edits, commit_turn, prepare_local,
};
use common::{git, python_calc, scratch};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{DirectOutcome, s3 as keys};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const AUTHOR: TurnAuthor<'static> = TurnAuthor {
    role: "direct",
    agent: "direct",
    task: None,
};
const FILE: &str = "src/calc.py";

fn ignored(path: &str) -> String {
    format!("[submodule \"sub\"]\n\tpath = {path}\n\turl = ./sub\n\tignore = all\n")
}

/// A new commit in the repository at `sub`, which is made when it is not there. Returns its id.
fn commit_in(sub: &Path) -> String {
    std::fs::create_dir_all(sub).unwrap();
    git(sub, &["init", "-q"]);
    let n = git(sub, &["rev-list", "--all", "--count"]);
    git(sub, &["commit", "-q", "--allow-empty", "-m", &n]);
    git(sub, &["rev-parse", "HEAD"])
}

/// A checkout whose base holds the submodule `sub` with `ignore = all`, the base, and the folder that stands for agentd's data directory.
async fn checkout(label: &str) -> (Worktree, String, PathBuf) {
    let dir = scratch(label);
    let src = python_calc(&dir);
    commit_in(&src.join("sub"));
    std::fs::write(src.join(".gitmodules"), ignored("sub")).unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "a submodule"]);
    let base = git(&src, &["rev-parse", "HEAD"]);
    let wt = prepare_local(&dir.join("ws"), "run", "a1", &src)
        .await
        .unwrap();
    let data = dir.join("agent-data");
    std::fs::create_dir(&data).unwrap();
    (wt, base, data)
}

/// The turn commit takes the move (this part pins what stays), and the paths of the run name it, alone and beside another change.
#[tokio::test]
async fn i1549_the_paths_of_the_turn_commit_name_the_moved_submodule() {
    let (wt, base, _) = checkout("i1549-paths").await;
    let moved = commit_in(&wt.repo.join("sub"));
    commit_turn(&wt, 1).await.unwrap();
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD:sub"]), moved);
    let set = changed_between(&wt, &base).await.unwrap();
    assert_eq!(Vec::from_iter(set), ["sub"]);
    std::fs::write(wt.repo.join(FILE), "b = 2\n").unwrap();
    commit_turn(&wt, 2).await.unwrap();
    let set = changed_between(&wt, &base).await.unwrap();
    assert_eq!(Vec::from_iter(set), [FILE, "sub"]);
}

/// What stays: an edit inside the submodule that no commit of it holds is nothing the turn commit can take, and it does not fail on it.
/// `git status` is asked without `--ignore-submodules=none` for this reason.
#[tokio::test]
async fn i1549_an_uncommitted_edit_inside_the_submodule_asks_for_no_turn_commit() {
    let (wt, base, _) = checkout("i1549-dirty").await;
    std::fs::write(wt.repo.join("sub/new.txt"), "new\n").unwrap();
    assert_eq!(commit_turn(&wt, 1).await.unwrap(), base);
}

/// The facts of a stop: the list and the count.
#[tokio::test]
async fn i1549_the_facts_of_a_stop_name_the_moved_submodule() {
    let (wt, base, data) = checkout("i1549-facts").await;
    let facts = ScratchRepo::facts(&data, &wt.repo, &base).await.unwrap();
    commit_in(&wt.repo.join("sub"));
    let f = facts.git_facts(&base, &base).await;
    assert_eq!((f.changed_files, f.files_total), (vec!["sub".into()], 1));
    std::fs::write(wt.repo.join(FILE), "b = 2\n").unwrap();
    let f = facts.git_facts(&base, &base).await;
    assert_eq!(f.changed_files, [FILE, "sub"]);
}

#[tokio::test]
async fn i1549_the_stat_of_a_stop_names_the_moved_submodule() {
    let (wt, base, data) = checkout("i1549-stat").await;
    let facts = ScratchRepo::facts(&data, &wt.repo, &base).await.unwrap();
    commit_in(&wt.repo.join("sub"));
    let stat = facts.git_facts(&base, &base).await.diff_stat;
    assert!(
        stat.as_ref().is_some_and(|s| s.contains("1 file changed")),
        "{stat:?}"
    );
    std::fs::write(wt.repo.join(FILE), "b = 2\n").unwrap();
    let stat = facts.git_facts(&base, &base).await.diff_stat.unwrap();
    assert!(stat.contains("2 files changed"), "{stat}");
}

/// A round of the goal loop that moved the submodule changed one file, not none.
#[tokio::test]
async fn i1549_a_round_of_the_goal_loop_counts_the_moved_submodule() {
    let (wt, _, data) = checkout("i1549-round").await;
    let tree = TreeFp::open(&data, &wt.repo, &[]).await.unwrap();
    let (before, _) = tree.fingerprint_since(None).await.unwrap();
    commit_in(&wt.repo.join("sub"));
    let (after, count) = tree.fingerprint_since(Some(&before)).await.unwrap();
    assert_ne!(after, before);
    assert_eq!(count, Some(1));
    std::fs::write(wt.repo.join(FILE), "b = 2\n").unwrap();
    let (_, count) = tree.fingerprint_since(Some(&before)).await.unwrap();
    assert_eq!(count, Some(2));
}

/// A submodule the engine committed under a folder that the exclude file lists is in the copy, as a file there is (issue 1345).
#[tokio::test]
async fn i1549_a_copy_holds_a_submodule_committed_under_a_listed_folder() {
    let dir = scratch("i1549-listed");
    let repo = python_calc(&dir);
    std::fs::write(repo.join(".git/info/exclude"), "node_modules/\n").unwrap();
    let data = dir.join("agent-data");
    std::fs::create_dir(&data).unwrap();
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let mut snap = Snapshotter::new(&data, &repo, &base).await.unwrap();
    let path = "node_modules/tool";
    let id = commit_in(&repo.join(path));
    std::fs::write(repo.join(".gitmodules"), ignored(path)).unwrap();
    git(&repo, &["add", "-f", path, ".gitmodules"]);
    git(&repo, &["commit", "-q", "-m", "a submodule"]);
    std::fs::write(repo.join(FILE), "b = 2\n").unwrap();
    let made = snap.snapshot().await.unwrap().expect("the tree changed");
    let bundle = made.bundle.to_str().unwrap();
    git(&dir, &["clone", "-q", "-b", "snapshot", bundle, "copy"]);
    assert_eq!(
        git(&dir.join("copy"), &["ls-tree", "HEAD", path]),
        format!("160000 commit {id}\t{path}")
    );
}

/// A listed submodule whose folder is empty (a clone that fetched none) has no commit to read. It keeps no file beside it out of the copy.
#[tokio::test]
async fn i1549_an_empty_submodule_keeps_no_file_of_its_listed_folder_out_of_a_copy() {
    for modules in ["".to_string(), ignored("node_modules/tool")] {
        let dir = scratch("i1549-empty");
        let repo = python_calc(&dir);
        std::fs::write(repo.join(".git/info/exclude"), "node_modules/\n").unwrap();
        let data = dir.join("agent-data");
        std::fs::create_dir(&data).unwrap();
        let base = git(&repo, &["rev-parse", "HEAD"]);
        let mut snap = Snapshotter::new(&data, &repo, &base).await.unwrap();
        std::fs::create_dir_all(repo.join("node_modules/tool")).unwrap();
        std::fs::write(repo.join("node_modules/kept.js"), "kept\n").unwrap();
        std::fs::write(repo.join(".gitmodules"), &modules).unwrap();
        git(&repo, &["add", "-f", "node_modules/kept.js", ".gitmodules"]);
        let entry = format!("160000,{base},node_modules/tool");
        git(&repo, &["update-index", "--add", "--cacheinfo", &entry]);
        git(&repo, &["commit", "-q", "-m", "a package and a submodule"]);
        let made = snap.snapshot().await.unwrap().expect("the tree changed");
        let bundle = made.bundle.to_str().unwrap();
        git(&dir, &["clone", "-q", "-b", "snapshot", bundle, "copy"]);
        assert!(
            dir.join("copy/node_modules/kept.js").is_file(),
            "the copy lost the file beside the submodule ({modules:?})"
        );
    }
}

/// A submodule's commit that only the copy of an earlier session holds stops the carry (issue 1148); it is not passed over in silence.
#[tokio::test]
async fn i1549_a_submodule_only_the_copy_holds_stops_the_carry() {
    let repo = python_calc(&scratch("i1549-carry"));
    std::fs::write(repo.join(".gitmodules"), ignored("vendor")).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "the head"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("left.txt"), "left out\n").unwrap();
    git(&repo, &["add", "left.txt"]);
    let entry = format!("160000,{head},vendor");
    git(&repo, &["update-index", "--add", "--cacheinfo", &entry]);
    git(&repo, &["commit", "-q", "-m", "the copy"]);
    let copy = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["reset", "-q", "--hard", &head]);
    let why = carry_into_tree(&repo, &head, &copy).await.unwrap_err();
    assert!(why.contains("vendor") && why.contains("160000"), "{why}");
    assert!(!repo.join("left.txt").exists(), "nothing is written");
}

/// A whole run whose only work is the move: it delivers the move, counts it and is reported done, not as a stop that changed nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1549_a_run_that_only_moved_the_submodule_is_reported_done() {
    let steps = scratch("i1549-run").join("engine-steps");
    std::fs::write(&steps, "0\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        ..Opts::default()
    })
    .await;
    let origin = d.dir.join("python-calc");
    commit_in(&origin.join("sub"));
    std::fs::write(origin.join(".gitmodules"), ignored("sub")).unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-q", "-m", "a submodule"]);
    let bundle = d.dir.join("with-submodule.bundle");
    let path = bundle.to_str().unwrap();
    git(&origin, &["bundle", "create", "-q", path, "--all"]);
    d.aws
        .put(&keys::repo_bundle_key(RUN), std::fs::read(&bundle).unwrap());
    let engine = async {
        let until = Instant::now() + Duration::from_secs(60);
        while !d.fake_engine_log().contains("session/prompt") {
            assert!(Instant::now() < until, "the engine got no prompt");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // The clone has an empty folder for the submodule. Its first commit is the one the base names; the second is the move.
        let sub = d.worktree().join("sub");
        commit_in(&sub);
        let moved = commit_in(&sub);
        std::fs::write(&steps, "1000000\n").unwrap();
        moved
    };
    let (_, moved) = tokio::join!(d.invoke(), engine);
    let delivered = d.bundle_file().expect("the bundle was uploaded");
    let branch = format!("harness/{RUN}/direct");
    let clone = ["clone", "-q", "-b", &branch, delivered.to_str().unwrap()];
    git(&d.dir, &[&clone[..], &["delivered"]].concat());
    let clone = d.dir.join("delivered");
    assert_eq!(git(&clone, &["rev-parse", "HEAD:sub"]), moved);
    let s = d.summary();
    assert_eq!(
        (s.outcome, s.git.files_changed),
        (DirectOutcome::ReportedDone, 1)
    );
}

/// A move behind a bit of the index is in no turn commit. The commit by content takes it, as it takes a file there (issue 1119), alone and
/// beside a file.
#[tokio::test]
async fn i1549_a_move_the_index_does_not_show_is_committed_by_content() {
    for bit in ["--assume-unchanged", "--skip-worktree"] {
        let (wt, base, data) = checkout("i1549-hidden").await;
        let mut before = base;
        for want in [vec!["sub"], vec![FILE, "sub"]] {
            for path in &want {
                git(&wt.repo, &["update-index", bit, path]);
            }
            if want.contains(&FILE) {
                std::fs::write(wt.repo.join(FILE), "b = 2\n").unwrap();
            }
            let moved = commit_in(&wt.repo.join("sub"));
            assert_eq!(commit_turn(&wt, 1).await.unwrap(), before);
            let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
                .await
                .unwrap();
            assert_eq!(found.committed, want, "{bit}: {found:?}");
            assert!(found.left.is_empty(), "{found:?}");
            assert_eq!(git(&wt.repo, &["rev-parse", "HEAD:sub"]), moved);
            before = git(&wt.repo, &["rev-parse", "HEAD"]);
        }
    }
}

/// The commit by content holds exactly the paths its message names. A staged move that the work tree shows too is named with the file beside
/// it; a staged commit of the submodule that the work tree does not have stops it, as any other staged path.
#[tokio::test]
async fn i1549_a_staged_move_is_not_committed_under_a_message_that_does_not_name_it() {
    let (wt, base, data) = checkout("i1549-staged").await;
    git(&wt.repo, &["update-index", "--assume-unchanged", FILE]);
    std::fs::write(wt.repo.join(FILE), "b = 2\n").unwrap();
    let entry = format!("160000,{base},sub");
    git(&wt.repo, &["update-index", "--cacheinfo", &entry]);
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data).await;
    let why = found.expect_err("the move was committed and not named");
    assert!(
        why.to_string().contains("the index held other changes"),
        "{why}"
    );
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), base);

    git(&wt.repo, &["update-index", "--assume-unchanged", FILE]);
    commit_in(&wt.repo.join("sub"));
    git(&wt.repo, &["add", "sub"]);
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found.committed, [FILE, "sub"]);
}
