//! An edit that git's index does not show still reaches the delivered head.
//!
//! The end of a run commits what the engine left with `git add -A` on the engine's own index ([`commit_turn`]). That index decides by its
//! cached stat data and its per-entry bits whether a file changed, so a file edited in place to the same size can stay out of the commit:
//! the assume-unchanged bit makes git skip the file, the skip-worktree bit does the same, and an entry whose stat data still matches (the
//! old time put back on a file of the same size, with `core.trustctime` off) reads as clean. [`commit_missed_edits`] compares the work
//! tree with HEAD by content in an index of its own and commits each such file in a commit of its own.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::workspace::{
    GitState, MissedEdits, TurnAuthor, Worktree, WsError, commit_missed_edits, commit_turn,
    prepare_local,
};
use common::{git, python_calc, scratch};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::runtime::TurnOutcome;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const AUTHOR: TurnAuthor<'static> = TurnAuthor {
    role: "direct",
    agent: "direct",
    task: None,
};

/// The file every case edits.
const FILE: &str = "src/calc.py";

/// A checkout of the python-calc repository, and the folder that stands for agentd's own data directory.
async fn checkout(label: &str) -> (Worktree, PathBuf) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run-by-content", "a1", &src)
        .await
        .unwrap();
    (wt, d.join("agent-data"))
}

/// Changes one byte of `file` in place, so its size stays: the first `a` becomes `b`. Returns the new bytes.
fn same_size_edit(repo: &Path, file: &str) -> Vec<u8> {
    let path = repo.join(file);
    let mut bytes = std::fs::read(&path).unwrap();
    let at = bytes.iter().position(|b| *b == b'a').unwrap();
    bytes[at] = b'b';
    std::fs::write(&path, &bytes).unwrap();
    bytes
}

/// The bytes HEAD holds for `file`.
fn at_head(repo: &Path, file: &str) -> Vec<u8> {
    let out = std::process::Command::new("git")
        .args(["show", &format!("HEAD:{file}")])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn set_mtime(path: &Path, at: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

/// The edit is in the tree and git does not show it: `git status` is empty, and the turn commit makes no commit and leaves the edit out
/// of HEAD. Returns HEAD.
async fn hidden_from_the_turn_commit(wt: &Worktree, edited: &[u8]) -> String {
    assert_eq!(std::fs::read(wt.repo.join(FILE)).unwrap(), edited);
    let shown = git(&wt.repo, &["status", "--porcelain"]);
    assert!(
        shown.is_empty(),
        "TRIGGER PRESENT is not shown: git status shows the edit: {shown}"
    );
    let before = git(&wt.repo, &["rev-parse", "HEAD"]);
    assert_eq!(
        commit_turn(wt, 1).await.unwrap(),
        before,
        "TRIGGER PRESENT is not shown: the turn commit took the edit"
    );
    assert_ne!(at_head(&wt.repo, FILE), edited);
    println!(
        "TRIGGER PRESENT: the work tree holds a same-size edit that git status and the turn commit do not show"
    );
    before
}

/// What a check that found the one edit leaves: one commit of its own on top of `before`, with the subject `harness: turn 1`, the agent
/// as author and a message that names the file; HEAD holds the edit; the engine's index equals HEAD, shows nothing and keeps no bit of
/// the old entry.
fn committed_by_content(wt: &Worktree, before: &str, edited: &[u8], found: &MissedEdits) {
    assert_eq!(found.committed, vec![FILE.to_string()], "{found:?}");
    assert!(found.left.is_empty(), "{found:?}");
    let head = git(&wt.repo, &["rev-parse", "HEAD"]);
    assert_eq!(found.commit.as_deref(), Some(head.as_str()), "{found:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), before);
    assert_eq!(at_head(&wt.repo, FILE), edited);
    assert_eq!(
        git(&wt.repo, &["log", "-1", "--format=%s"]),
        "harness: turn 1"
    );
    let body = git(&wt.repo, &["log", "-1", "--format=%b"]);
    assert!(body.contains(&format!("\n- {FILE}\n")), "{body}");
    assert!(
        body.ends_with("Ham-Role: direct\nHam-Agent: direct\nHam-Turn: 1"),
        "{body}"
    );
    assert_eq!(
        git(&wt.repo, &["log", "-1", "--format=%an <%ae>"]),
        "ham agent <agent@harness.invalid>"
    );
    assert!(git(&wt.repo, &["diff", "--cached", "--name-only"]).is_empty());
    assert!(git(&wt.repo, &["status", "--porcelain"]).is_empty());
    assert_eq!(
        git(&wt.repo, &["ls-files", "-v", FILE]),
        format!("H {FILE}")
    );
}

#[tokio::test]
async fn i1119_a_same_size_edit_behind_the_assume_unchanged_bit_is_committed_by_content() {
    let (wt, data) = checkout("i1119-assume").await;
    let edited = same_size_edit(&wt.repo, FILE);
    git(&wt.repo, &["update-index", "--assume-unchanged", FILE]);
    let before = hidden_from_the_turn_commit(&wt, &edited).await;
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    committed_by_content(&wt, &before, &edited, &found);
}

#[tokio::test]
async fn i1119_a_same_size_edit_behind_the_skip_worktree_bit_is_committed_by_content() {
    let (wt, data) = checkout("i1119-skip").await;
    let edited = same_size_edit(&wt.repo, FILE);
    git(&wt.repo, &["update-index", "--skip-worktree", FILE]);
    let before = hidden_from_the_turn_commit(&wt, &edited).await;
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    committed_by_content(&wt, &before, &edited, &found);
}

/// The pilot's own reading: the size and the time of the file matched the index entry. The entry records a time well before the index
/// file was written, so git takes the entry as clean by its stat data alone; the edit keeps the size and gets that time back, and with
/// `core.trustctime` off the changed inode time is not compared.
#[tokio::test]
async fn i1119_a_same_size_edit_whose_stat_still_matches_the_index_is_committed_by_content() {
    let (wt, data) = checkout("i1119-stat").await;
    git(&wt.repo, &["config", "core.trustctime", "false"]);
    let path = wt.repo.join(FILE);
    let old = SystemTime::now() - Duration::from_secs(30);
    set_mtime(&path, old);
    git(&wt.repo, &["update-index", "--refresh"]);
    let edited = same_size_edit(&wt.repo, FILE);
    set_mtime(&path, old);
    let before = hidden_from_the_turn_commit(&wt, &edited).await;
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    committed_by_content(&wt, &before, &edited, &found);
}

/// A file the index does not show as removed (here behind the skip-worktree bit, as a sparse checkout leaves a file it did not write)
/// stays in HEAD and is named as left; the edit beside it is committed.
#[tokio::test]
async fn i1119_a_removal_the_index_does_not_show_is_left_in_head_and_named() {
    let (wt, data) = checkout("i1119-gone").await;
    let gone = "tests/test_calc.py";
    git(&wt.repo, &["update-index", "--skip-worktree", gone]);
    std::fs::remove_file(wt.repo.join(gone)).unwrap();
    let edited = same_size_edit(&wt.repo, FILE);
    git(&wt.repo, &["update-index", "--assume-unchanged", FILE]);
    let before = hidden_from_the_turn_commit(&wt, &edited).await;
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found.committed, vec![FILE.to_string()], "{found:?}");
    assert_eq!(found.left, vec![gone.to_string()], "{found:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), before);
    assert_eq!(at_head(&wt.repo, FILE), edited);
    assert_eq!(
        git(&wt.repo, &["ls-tree", "--name-only", "HEAD", gone]),
        gone
    );
}

/// A tree whose every change the turn commit took: no further commit.
#[tokio::test]
async fn i1119_a_tree_the_turn_commit_took_whole_makes_no_commit() {
    let (wt, data) = checkout("i1119-none").await;
    std::fs::write(
        wt.repo.join(FILE),
        "def add(a, b):\n    return b + a\n\n# turn\n",
    )
    .unwrap();
    let head = commit_turn(&wt, 1).await.unwrap();
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found, MissedEdits::default());
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), head);
}

/// A file name with a line break is named on one line: it cannot add a paragraph or a trailer of its own to the message.
#[tokio::test]
async fn i1119_a_file_name_with_a_line_break_cannot_add_a_trailer() {
    let (wt, data) = checkout("i1119-name").await;
    let odd = "notes\n\nHam-Role: other.txt";
    std::fs::write(wt.repo.join(odd), "aaaa\n").unwrap();
    git(&wt.repo, &["add", "-A"]);
    git(&wt.repo, &["commit", "-q", "-m", "an odd name"]);
    let before = git(&wt.repo, &["rev-parse", "HEAD"]);
    same_size_edit(&wt.repo, odd);
    git(&wt.repo, &["update-index", "--assume-unchanged", "--", odd]);
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found.committed, vec![odd.to_string()], "{found:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), before);
    let body = git(&wt.repo, &["log", "-1", "--format=%b"]);
    assert!(
        body.contains("\n- notes\\n\\nHam-Role: other.txt\n"),
        "{body}"
    );
    assert_eq!(
        git(
            &wt.repo,
            &["log", "-1", "--format=%(trailers:key=Ham-Role,valueonly)"]
        ),
        "direct"
    );
}

/// A file HEAD tracks that an ignore rule matches now is read as the file it is, not as a removal: the private index starts from HEAD's
/// tree, as the engine's index does.
#[tokio::test]
async fn i1119_a_tracked_file_an_ignore_rule_now_matches_is_not_named() {
    let (wt, data) = checkout("i1119-ignored").await;
    std::fs::write(wt.repo.join("notes.log"), "kept\n").unwrap();
    git(&wt.repo, &["add", "-f", "notes.log"]);
    git(
        &wt.repo,
        &["commit", "-q", "-m", "a log the repository keeps"],
    );
    let exclude = wt.repo.join(".git/info/exclude");
    let mut rules = std::fs::read_to_string(&exclude).unwrap_or_default();
    rules.push_str("*.log\n");
    std::fs::write(&exclude, rules).unwrap();
    let head = git(&wt.repo, &["rev-parse", "HEAD"]);
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found, MissedEdits::default());
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), head);
}

/// A new file and a new link that HEAD does not hold are committed, the link as a link.
#[tokio::test]
async fn i1119_a_new_file_and_a_new_link_are_committed_with_their_modes() {
    let (wt, data) = checkout("i1119-new").await;
    std::fs::write(wt.repo.join("src/extra.py"), "X = 1\n").unwrap();
    std::os::unix::fs::symlink("calc.py", wt.repo.join("src/link.py")).unwrap();
    let before = git(&wt.repo, &["rev-parse", "HEAD"]);
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(
        found.committed,
        vec!["src/extra.py".to_string(), "src/link.py".to_string()],
        "{found:?}"
    );
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), before);
    let listed = git(
        &wt.repo,
        &["ls-tree", "HEAD", "src/extra.py", "src/link.py"],
    );
    let modes: Vec<&str> = listed.lines().map(|l| &l[..6]).collect();
    assert_eq!(modes, ["100644", "120000"], "{listed}");
    assert!(git(&wt.repo, &["status", "--porcelain"]).is_empty());
}

/// A file the engine turned into a folder behind the skip-worktree bit: the file in the folder cannot be committed without the removal
/// of the file, which the check does not make. Nothing is committed, and the engine's index stands as HEAD's tree.
/// It calls the check without the turn commit, on purpose: in the end sequence's order the turn commit takes the folder (the test
/// i1119_a_folder_beside_a_hidden_edit_after_the_turn_commit), so only this call reaches the guard of the staged set.
#[tokio::test]
async fn i1119_an_edit_that_needs_a_removal_is_not_committed() {
    let (wt, data) = checkout("i1119-folder").await;
    std::fs::write(wt.repo.join("doc"), "a file\n").unwrap();
    git(&wt.repo, &["add", "doc"]);
    git(&wt.repo, &["commit", "-q", "-m", "a file named doc"]);
    git(&wt.repo, &["update-index", "--skip-worktree", "doc"]);
    std::fs::remove_file(wt.repo.join("doc")).unwrap();
    std::fs::create_dir(wt.repo.join("doc")).unwrap();
    std::fs::write(wt.repo.join("doc/a.txt"), "in a folder\n").unwrap();
    let before = git(&wt.repo, &["rev-parse", "HEAD"]);
    let result = commit_missed_edits(&wt, 1, &AUTHOR, None, &data).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        git(&wt.repo, &["ls-tree", "--name-only", "HEAD", "doc"]),
        "doc"
    );
    assert!(git(&wt.repo, &["diff", "--cached", "--name-only"]).is_empty());
}

/// A repository with no commit has nothing to compare with.
#[tokio::test]
async fn i1119_a_repository_without_a_commit_is_not_compared() {
    let d = scratch("i1119-unborn");
    let repo = d.join("root/repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "aaaa\n").unwrap();
    let wt = Worktree {
        root: d.join("root"),
        repo: repo.clone(),
        branch: "main".into(),
    };
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &d.join("agent-data"))
        .await
        .unwrap();
    assert_eq!(found, MissedEdits::default());
}

/// The check runs no git in a checkout whose settings are not what the run started with: it reads no file and makes no commit. The
/// settings now name a clean filter for the edited file that cannot start, so a reading of the tree would end in git's own error.
#[tokio::test]
async fn i1119_a_checkout_whose_settings_changed_is_not_compared() {
    let (wt, data) = checkout("i1119-untrusted").await;
    let state = GitState::snapshot(&wt).unwrap();
    let edited = same_size_edit(&wt.repo, FILE);
    git(&wt.repo, &["update-index", "--assume-unchanged", FILE]);
    let missing = data.with_file_name("no-such-filter");
    git(
        &wt.repo,
        &["config", "filter.mark.clean", missing.to_str().unwrap()],
    );
    git(&wt.repo, &["config", "filter.mark.required", "true"]);
    std::fs::create_dir_all(wt.repo.join(".git/info")).unwrap();
    std::fs::write(wt.repo.join(".git/info/attributes"), "*.py filter=mark\n").unwrap();
    let before = git(&wt.repo, &["rev-parse", "HEAD"]);
    let err = commit_missed_edits(&wt, 1, &AUTHOR, Some(&state), &data)
        .await
        .unwrap_err();
    assert!(matches!(err, WsError::Untrusted(_)), "{err:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), before);
    assert_ne!(at_head(&wt.repo, FILE), edited);
}

/// Whether the engine of the scenario `writes_files` has written both of its files: its log names each edit as written.
fn the_scenario_is_in_the_tree(d: &Direct) -> bool {
    let engine = d.fake_engine_log();
    ["src/calc.py", "tests/test_calc.py"].iter().all(|file| {
        engine
            .lines()
            .any(|l| l.ends_with(&format!("/{file} written")))
    })
}

/// A whole run: the real driver in process, the fake engine, a fake AWS; no AWS call is made. The engine is held by its step file after
/// its two edits. Meanwhile the engine's own git use is played by the test: it commits the work, then edits one file to the same size
/// and marks it unchanged in the engine's index. The delivered bundle holds the edit, in the harness's commit of its own, and the worker
/// says which file it committed.
#[tokio::test(flavor = "multi_thread")]
async fn i1119_a_run_delivers_an_edit_the_engines_index_does_not_show() {
    let steps = scratch("i1119-run").join("engine-steps");
    // The first six messages of the reply are the two edits (a tool call and its update each), the engine's words and its usage
    // figure; the seventh, its answer to the prompt, waits until this file holds a larger number.
    std::fs::write(&steps, "6\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        ..Opts::default()
    })
    .await;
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
        // The engine commits the two files it wrote; the paths the harness hides for the turn stay as the index has them.
        git(&repo, &["add", "--", "src/calc.py", "tests/test_calc.py"]);
        git(&repo, &["commit", "-q", "-m", "Add percent_change"]);
        let edited = same_size_edit(&repo, FILE);
        git(&repo, &["update-index", "--assume-unchanged", FILE]);
        // A removal the index does not show either: it is left in the delivered head and named.
        git(
            &repo,
            &["update-index", "--skip-worktree", "tests/test_calc.py"],
        );
        std::fs::remove_file(repo.join("tests/test_calc.py")).unwrap();
        // Asked of the one file: the paths the harness hides for the turn read as removed until the end sequence puts them back.
        let shown = git(&repo, &["status", "--porcelain", "--", FILE]);
        let hidden = shown.is_empty() && at_head(&repo, FILE) != edited;
        std::fs::write(&steps, "1000000\n").unwrap();
        (edited, hidden, shown)
    };
    let ((_, resp), (edited, hidden, shown)) = tokio::join!(d.invoke(), gate);
    assert!(
        hidden,
        "TRIGGER PRESENT is not shown: git status showed the edit: {shown}"
    );
    println!("TRIGGER PRESENT: the engine's index hid a same-size edit before the run ended");
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let bundle = d.bundle_file().expect("the bundle was uploaded");
    let clone = scratch("i1119-run-clone").join("clone");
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
    assert_eq!(std::fs::read(clone.join(FILE)).unwrap(), edited);
    assert_eq!(
        git(&clone, &["log", "-1", "--format=%s"]),
        "harness: turn 1"
    );
    assert_eq!(
        git(&clone, &["log", "-1", "--format=%s", "HEAD~1"]),
        "Add percent_change"
    );
    let said: Vec<String> = d
        .log
        .lines()
        .into_iter()
        .filter(|l| l.starts_with("direct turn commit by content: "))
        .collect();
    assert!(clone.join("tests/test_calc.py").is_file());
    assert_eq!(said.len(), 2, "{:?}", d.log.lines());
    assert!(
        said[0].contains("1 file that the engine's index showed as unchanged committed in ")
            && said[0].ends_with(&format!(": {FILE}")),
        "{said:?}"
    );
    assert_eq!(
        said[1],
        "direct turn commit by content: left as the commit holds them: tests/test_calc.py"
    );
    let s = d.summary();
    assert!(s.git.committed_by_harness, "{:?}", s.git);
    assert_eq!(
        s.git.head_sha.as_deref(),
        Some(git(&clone, &["rev-parse", "HEAD"]).as_str())
    );
}

/// The mode of `file` in HEAD, as `git ls-tree` gives it.
fn mode_at_head(repo: &Path, file: &str) -> String {
    let listed = git(repo, &["ls-tree", "HEAD", file]);
    listed.split(' ').next().unwrap_or("").to_string()
}

/// A hidden same-size edit of an executable file is committed and keeps mode 100755.
#[tokio::test]
async fn i1119_a_hidden_edit_of_an_executable_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let (wt, data) = checkout("i1119-exec").await;
    let tool = wt.repo.join("tool.sh");
    std::fs::write(&tool, "#!/bin/sh\necho aaaa\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&wt.repo, &["add", "tool.sh"]);
    git(&wt.repo, &["commit", "-q", "-m", "a tool"]);
    let edited = same_size_edit(&wt.repo, "tool.sh");
    git(&wt.repo, &["update-index", "--assume-unchanged", "tool.sh"]);
    let before = commit_turn(&wt, 1).await.unwrap();
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found.committed, vec!["tool.sh".to_string()], "{found:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), before);
    assert_eq!(mode_at_head(&wt.repo, "tool.sh"), "100755");
    assert_eq!(
        git(&wt.repo, &["show", "HEAD:tool.sh"]).into_bytes(),
        edited[..edited.len() - 1].to_vec()
    );
}

/// A file turned into a link behind the assume-unchanged bit (status T) is committed as a link.
#[tokio::test]
async fn i1119_a_hidden_type_change_is_committed_as_a_link() {
    let (wt, data) = checkout("i1119-type").await;
    git(&wt.repo, &["update-index", "--assume-unchanged", FILE]);
    std::fs::remove_file(wt.repo.join(FILE)).unwrap();
    std::os::unix::fs::symlink("other.py", wt.repo.join(FILE)).unwrap();
    let before = commit_turn(&wt, 1).await.unwrap();
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found.committed, vec![FILE.to_string()], "{found:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), before);
    assert_eq!(mode_at_head(&wt.repo, FILE), "120000");
}

/// A file turned into a folder behind the skip-worktree bit, beside a hidden edit, in the order of the end sequence (the turn commit
/// first): the turn commit takes the folder, and the check commits the hidden edit.
#[tokio::test]
async fn i1119_a_folder_beside_a_hidden_edit_after_the_turn_commit() {
    let (wt, data) = checkout("i1119-folder-order").await;
    std::fs::write(wt.repo.join("doc"), "a file\n").unwrap();
    git(&wt.repo, &["add", "doc"]);
    git(&wt.repo, &["commit", "-q", "-m", "a file named doc"]);
    git(&wt.repo, &["update-index", "--skip-worktree", "doc"]);
    std::fs::remove_file(wt.repo.join("doc")).unwrap();
    std::fs::create_dir(wt.repo.join("doc")).unwrap();
    std::fs::write(wt.repo.join("doc/a.txt"), "in a folder\n").unwrap();
    same_size_edit(&wt.repo, FILE);
    git(&wt.repo, &["update-index", "--assume-unchanged", FILE]);
    let before = commit_turn(&wt, 1).await.unwrap();
    let found = commit_missed_edits(&wt, 1, &AUTHOR, None, &data)
        .await
        .unwrap();
    assert_eq!(found.committed, vec![FILE.to_string()], "{found:?}");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), before);
    assert_eq!(git(&wt.repo, &["show", "HEAD:doc/a.txt"]), "in a folder");
    assert_ne!(
        git(&wt.repo, &["show", &format!("HEAD:{FILE}")]),
        git(&wt.repo, &["show", &format!("HEAD~1:{FILE}")]),
        "the hidden edit is in the check's own commit"
    );
}
