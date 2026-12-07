//! The flow of a run is the flow of the newest of its own commits that carries the `Flow:` line.
//!
//! A run that follows the lifecycle contract ends the message of its last work commit with the line. The same run can make commits
//! afterwards that carry none: the repairs of the review round, or the commit the harness makes at the end of an earlier session. The worker
//! once read the newest commit alone, so such a run recorded `none` although its work declared a flow. It now walks the run's own commits,
//! newest first, down to the commit the run started from, and takes the first whose message declares `quick` or `full`. The commit the run
//! started from and everything before it never count, and a word the reader does not know is no declaration, as it never was.
//!
//! Every case here is a real small repository made by the test.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::flow::of_run;
use agentd::workspace::{Worktree, commit_message, head, prepare_local};
use common::{git, python_calc, scratch};
use harness_protocol::direct::DirectFlow;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The last work commit of a run that took the eight steps.
const WORK_FULL: &str = "Add count_vowels and dedupe\n\nThe two functions and their tests.\n\nTest: python3 -m unittest (123 tests)\nFlow: full";
/// The last work commit of a run that took the quick path.
const WORK_QUICK: &str =
    "Fix the rounding of percent_change\n\nOne line and its test.\n\nFlow: quick";
/// Commits like the three a review round made in the run that showed the defect: none carries the line.
const REVIEW: [&str; 3] = [
    "Add a failing test for a capital dotted I\n\ncount_vowels counted it as a vowel.",
    "Repair count_vowels for a capital dotted I\n\nOne line.",
    "Add a test for the unhashable path of dedupe",
];
/// A last message that declares nothing, as the review round's is.
const REVIEW_SAYS: &str =
    "I reviewed the delivery and repaired one defect. python3 -m unittest: exit 0, 125 tests.";
/// The fixtures' date in seconds (`common::FIXTURE_DATE`).
const FIXTURE_SECONDS: u64 = 1_767_225_600;

/// One new file and one commit with `message`; the commit's id.
fn commit(repo: &Path, file: &str, message: &str) -> String {
    std::fs::write(repo.join(file), format!("{message}\n")).unwrap();
    git(repo, &["add", file]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

/// Git in `repo` as the fixtures' author, with a commit time `after` seconds after the fixtures' date, so that the order in time of two
/// commits that are not in line with each other is known.
fn git_at(repo: &Path, after: u64, args: &[&str]) -> String {
    let date = format!("@{} +0000", FIXTURE_SECONDS + after);
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// [`commit`] at a known commit time.
fn commit_at(repo: &Path, file: &str, message: &str, after: u64) -> String {
    std::fs::write(repo.join(file), format!("{message}\n")).unwrap();
    git_at(repo, after, &["add", file]);
    git_at(repo, after, &["commit", "-q", "-m", message]);
    git_at(repo, after, &["rev-parse", "HEAD"])
}

/// A checkout of the python-calc fixture as a run gets it, and the commit the run starts from.
async fn start(label: &str) -> (PathBuf, Worktree, String) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run1", "a1", &src)
        .await
        .unwrap();
    let base = head(&wt).await.unwrap();
    (d, wt, base)
}

/// [`start`] over a repository whose own history ends with `earlier`, oldest first: the last of them is the commit the run starts from.
async fn start_after(label: &str, earlier: &[&str]) -> (PathBuf, Worktree, String) {
    let d = scratch(label);
    let src = python_calc(&d);
    for message in earlier {
        git(&src, &["commit", "-q", "--allow-empty", "-m", message]);
    }
    let wt = prepare_local(&d.join("ws"), "run1", "a1", &src)
        .await
        .unwrap();
    let base = head(&wt).await.unwrap();
    (d, wt, base)
}

/// Whether the message of commit `sha` declares a flow by itself.
async fn declares(wt: &Worktree, sha: &str) -> Option<DirectFlow> {
    DirectFlow::from_commit_message(&commit_message(wt, sha).await.unwrap())
}

// ---- the defect: later commits of the same run without the line -------------------------------------------------------------

#[tokio::test]
async fn b1038_a_work_commit_with_the_line_and_three_later_commits_without_it_reads_full() {
    let (_d, wt, base) = start("b1038-review").await;
    let work = commit(&wt.repo, "work.txt", WORK_FULL);
    let mut last = work.clone();
    for (i, message) in REVIEW.iter().enumerate() {
        last = commit(&wt.repo, &format!("review{i}.txt"), message);
    }
    // TRIGGER PRESENT: the newest commit carries no line, the work commit carries `full` and lies three commits under it.
    assert_eq!(declares(&wt, &last).await, None);
    assert_eq!(declares(&wt, &work).await, Some(DirectFlow::Full));
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~3"]), work);
    assert_eq!(
        of_run(&wt, Some(&last), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Full
    );
}

#[tokio::test]
async fn b1038_full_at_the_bottom_of_four_hundred_and_one_commits_of_the_run_counts() {
    // The commit the run started from carries an earlier run's quick; the run's first commit says full; 400 commits without the
    // line follow. The walk has no count of its own, so it reaches the bottom.
    let (_d, wt, base) = start_after("b1038-many", &[WORK_QUICK]).await;
    let work = commit(&wt.repo, "work.txt", WORK_FULL);
    for i in 0..400 {
        git(
            &wt.repo,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("Review repair {i}\n\nWhy {i}."),
            ],
        );
    }
    let tip = head(&wt).await.unwrap();
    let count = git(
        &wt.repo,
        &["rev-list", "--count", &format!("{base}..{tip}")],
    );
    assert_eq!(count, "401");
    assert_eq!(
        of_run(&wt, Some(&tip), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Full
    );
    // The same 400 above a start that is the work commit: none of them carries the line, and the start never counts.
    assert_eq!(
        of_run(&wt, Some(&tip), Some(&work), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
}

#[tokio::test]
async fn b1038_the_newest_commit_that_carries_the_line_counts_not_an_older_one() {
    let (_d, wt, base) = start("b1038-newest").await;
    commit(&wt.repo, "a.txt", WORK_FULL);
    commit(&wt.repo, "b.txt", WORK_QUICK);
    let plain = commit(&wt.repo, "c.txt", REVIEW[0]);
    // `full` is older than `quick`, and a commit without the line is above both.
    assert_eq!(
        of_run(&wt, Some(&plain), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Quick
    );
    // The other way round on top of it: `full` is now the newest that carries the line.
    commit(&wt.repo, "d.txt", WORK_FULL);
    let plain = commit(&wt.repo, "e.txt", REVIEW[1]);
    assert_eq!(
        of_run(&wt, Some(&plain), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Full
    );
}

#[tokio::test]
async fn b1038_an_older_commit_of_the_run_beats_the_first_line_of_the_last_message() {
    let (_d, wt, base) = start("b1038-message").await;
    commit(&wt.repo, "a.txt", WORK_FULL);
    let plain = commit(&wt.repo, "b.txt", REVIEW[0]);
    // The run's commits are asked first, whichever of them declares; the last message is asked only when none does.
    assert_eq!(
        of_run(&wt, Some(&plain), Some(&base), "Flow: quick\n\nDone.").await,
        DirectFlow::Full
    );
}

#[tokio::test]
async fn b1038_the_walk_reads_a_very_long_message_from_its_end() {
    let (d, wt, base) = start("b1038-long").await;
    // A message over the size of one argument, so it goes in through a file; the line is at its very end.
    let body = "x".repeat(300_000);
    std::fs::write(wt.repo.join("a.txt"), "a\n").unwrap();
    git(&wt.repo, &["add", "a.txt"]);
    let msg = d.join("long-message.txt");
    std::fs::write(&msg, format!("Big change\n\n{body}\n\nFlow: quick\n")).unwrap();
    git(&wt.repo, &["commit", "-q", "-F", msg.to_str().unwrap()]);
    let plain = commit(&wt.repo, "b.txt", REVIEW[0]);
    assert_eq!(
        of_run(&wt, Some(&plain), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Quick
    );
}

// ---- the commit the run started from, and everything before it -----------------------------------------------------------------

#[tokio::test]
async fn b1038_a_line_at_or_before_the_runs_start_never_counts() {
    // An earlier run left `full` in the history, and the commit this run starts from carries `quick`.
    let (_d, wt, base) = start_after(
        "b1038-before",
        &[WORK_FULL, "Release\n\nNotes.\n\nFlow: quick"],
    )
    .await;
    // TRIGGER PRESENT: both lines are in the history the run starts on.
    assert_eq!(declares(&wt, &base).await, Some(DirectFlow::Quick));
    let under = git(&wt.repo, &["rev-parse", "HEAD~1"]);
    assert_eq!(declares(&wt, &under).await, Some(DirectFlow::Full));
    let mut last = base.clone();
    for (i, message) in REVIEW.iter().enumerate() {
        last = commit(&wt.repo, &format!("own{i}.txt"), message);
    }
    assert_eq!(
        of_run(&wt, Some(&last), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
    // The last message still speaks when no commit of the run's own does.
    assert_eq!(
        of_run(&wt, Some(&last), Some(&base), "Flow: full\n\nDone.").await,
        DirectFlow::Full
    );
}

#[tokio::test]
async fn b1038_a_run_without_a_commit_of_its_own_is_none() {
    let (_d, wt, base) = start_after("b1038-nocommit", &[WORK_FULL]).await;
    assert_eq!(declares(&wt, &base).await, Some(DirectFlow::Full));
    assert_eq!(
        of_run(&wt, Some(&base), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
    assert_eq!(
        of_run(&wt, None, Some(&base), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
}

#[tokio::test]
async fn b1038_a_checkout_set_back_before_the_runs_start_has_no_commit_of_the_run() {
    // The history ends with an earlier run's `full` and then a plain commit, which the run starts from.
    let (_d, wt, base) =
        start_after("b1038-setback", &[WORK_FULL, "Bump the version\n\nNotes."]).await;
    git(&wt.repo, &["reset", "-q", "--hard", "HEAD~1"]);
    let set_back = head(&wt).await.unwrap();
    // TRIGGER PRESENT: the checkout stands on a commit that is not the base, lies before it and carries the line.
    assert_ne!(set_back, base);
    assert_eq!(declares(&wt, &set_back).await, Some(DirectFlow::Full));
    assert_eq!(
        of_run(&wt, Some(&set_back), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
}

// ---- a merge in the run's own history ----------------------------------------------------------------------------------------------

/// A run that works on a side branch and on its own branch and then merges the two: the commit of the side branch and of the run's branch
/// carry `side` and `main` at the commit times `side_at` and `main_at`, and the merge commit carries no line. Returns the checkout, the
/// base and the merge commit.
async fn merged(
    label: &str,
    side: (&str, u64),
    main: (&str, u64),
) -> (PathBuf, Worktree, String, String) {
    let (d, wt, base) = start(label).await;
    git(&wt.repo, &["checkout", "-q", "-b", "side"]);
    commit_at(&wt.repo, "side.txt", side.0, side.1);
    git(&wt.repo, &["checkout", "-q", &wt.branch]);
    commit_at(&wt.repo, "main.txt", main.0, main.1);
    git_at(
        &wt.repo,
        100,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge the side branch",
            "side",
        ],
    );
    let merge = head(&wt).await.unwrap();
    // TRIGGER PRESENT: the newest commit is a merge of two parents and carries no line.
    let parents = git(&wt.repo, &["rev-list", "--parents", "-n", "1", &merge]);
    assert_eq!(parents.split_whitespace().count(), 3, "{parents}");
    assert_eq!(declares(&wt, &merge).await, None);
    (d, wt, base, merge)
}

#[tokio::test]
async fn b1038_a_commit_the_run_merged_from_its_own_side_branch_counts() {
    let (_d, wt, base, merge) = merged("b1038-merge-side", (WORK_FULL, 10), (REVIEW[0], 20)).await;
    assert_eq!(
        of_run(&wt, Some(&merge), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Full
    );
}

#[tokio::test]
async fn b1038_under_a_merge_the_commit_made_later_counts_whichever_parent_it_is_on() {
    // The run's branch carries the later commit.
    let (_d, wt, base, merge) =
        merged("b1038-merge-main-later", (WORK_FULL, 10), (WORK_QUICK, 20)).await;
    assert_eq!(
        of_run(&wt, Some(&merge), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Quick
    );
    // The side branch carries the later commit.
    let (_d, wt, base, merge) =
        merged("b1038-merge-side-later", (WORK_FULL, 20), (WORK_QUICK, 10)).await;
    assert_eq!(
        of_run(&wt, Some(&merge), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Full
    );
}

// ---- a word the reader does not know ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1038_a_word_the_reader_does_not_know_is_no_line_and_an_older_known_one_counts() {
    let (_d, wt, base) = start("b1038-unknown").await;
    commit(&wt.repo, "a.txt", WORK_FULL);
    for (i, word) in ["sideways", "none", ""].iter().enumerate() {
        let odd = commit(
            &wt.repo,
            &format!("odd{i}.txt"),
            &format!("Tidy the notes\n\nWhy.\n\nFlow: {word}"),
        );
        // TRIGGER PRESENT: the newest commit has the line with a word that is neither `quick` nor `full`.
        assert_eq!(declares(&wt, &odd).await, None, "{word:?}");
        assert_eq!(
            of_run(&wt, Some(&odd), Some(&base), REVIEW_SAYS).await,
            DirectFlow::Full,
            "{word:?}"
        );
    }
}

#[tokio::test]
async fn b1038_only_a_word_the_reader_does_not_know_is_none_as_before() {
    let (_d, wt, base) = start("b1038-unknown-only").await;
    let odd = commit(
        &wt.repo,
        "a.txt",
        "Tidy the notes\n\nWhy.\n\nFlow: sideways",
    );
    assert_eq!(
        of_run(&wt, Some(&odd), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
    assert_eq!(
        of_run(&wt, Some(&odd), Some(&base), "Flow: quick\n\nDone.").await,
        DirectFlow::Quick
    );
}

// ---- what does not change ------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn b1038_a_run_the_review_round_did_not_touch_reads_as_before() {
    let (_d, wt, base) = start("b1038-untouched").await;
    let plain = commit(&wt.repo, "a.txt", REVIEW[0]);
    // No line in the run's one commit: the last message is asked, and says nothing or says the flow.
    assert_eq!(
        of_run(&wt, Some(&plain), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
    assert_eq!(
        of_run(&wt, Some(&plain), Some(&base), "Flow: quick\n\nDone.").await,
        DirectFlow::Quick
    );
    // The line in the newest commit: it is the flow, whatever the last message says.
    let work = commit(&wt.repo, "b.txt", WORK_FULL);
    assert_eq!(
        of_run(&wt, Some(&work), Some(&base), "Flow: quick\n\nDone.").await,
        DirectFlow::Full
    );
}
#[tokio::test]
async fn b1038_without_a_known_start_no_commit_counts() {
    // A session that failed before the run's start was settled ends with a checkout and no base. Its newest commit is then the commit
    // the run started from, here with an earlier run's line, or a commit of an earlier session: which of the two cannot be told.
    let (_d, wt, base) = start_after("b1038-nobase", &[WORK_FULL]).await;
    // TRIGGER PRESENT: the newest commit of the checkout carries the line.
    assert_eq!(declares(&wt, &base).await, Some(DirectFlow::Full));
    assert_eq!(
        of_run(&wt, Some(&base), None, REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
    // The same with a commit on top of it, and the last message still speaks.
    let work = commit(&wt.repo, "a.txt", WORK_QUICK);
    assert_eq!(
        of_run(&wt, Some(&work), None, REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
    assert_eq!(
        of_run(&wt, Some(&work), None, "Flow: full\n\nDone.").await,
        DirectFlow::Full
    );
}

#[tokio::test]
async fn b1038_a_walk_git_refuses_leaves_the_last_message_in_charge() {
    let (_d, wt, base) = start("b1038-refused").await;
    let work = commit(&wt.repo, "a.txt", WORK_QUICK);
    let unknown = "1".repeat(40);
    // TRIGGER PRESENT: the newest commit carries the line, and with the base the repository has it is the flow.
    assert_eq!(
        of_run(&wt, Some(&work), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Quick
    );
    // A base the repository does not have: git refuses the walk, and no commit is read.
    assert_eq!(
        of_run(&wt, Some(&work), Some(&unknown), REVIEW_SAYS).await,
        DirectFlow::Undeclared
    );
    assert_eq!(
        of_run(&wt, Some(&work), Some(&unknown), "Flow: full").await,
        DirectFlow::Full
    );
    // A head the repository does not have: the same.
    assert_eq!(
        of_run(&wt, Some(&unknown), Some(&base), "Flow: full").await,
        DirectFlow::Full
    );
}

#[tokio::test]
async fn b1038_a_line_above_the_last_characters_that_are_read_is_no_declaration_as_before() {
    let (d, wt, base) = start("b1038-tail").await;
    commit(&wt.repo, "a.txt", WORK_FULL);
    // A block of trailers longer than the 16,384 characters that are read of a message, with the line as its first trailer.
    let mut block = String::from("Flow: quick\n");
    for i in 0..1_000 {
        block.push_str(&format!("Refs: item-{i:04}-of-a-long-list\n"));
    }
    assert!(block.len() > 30_000, "{}", block.len());
    std::fs::write(wt.repo.join("b.txt"), "b\n").unwrap();
    git(&wt.repo, &["add", "b.txt"]);
    let msg = d.join("long-block.txt");
    std::fs::write(&msg, format!("Tidy the references\n\nWhy.\n\n{block}")).unwrap();
    git(&wt.repo, &["commit", "-q", "-F", msg.to_str().unwrap()]);
    let long = head(&wt).await.unwrap();
    // TRIGGER PRESENT: read whole, the newest message declares `quick`.
    assert_eq!(declares(&wt, &long).await, Some(DirectFlow::Quick));
    // Its end alone declares nothing, so the older commit of the run is the newest that declares.
    assert_eq!(
        of_run(&wt, Some(&long), Some(&base), REVIEW_SAYS).await,
        DirectFlow::Full
    );
}
