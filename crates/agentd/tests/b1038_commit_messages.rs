//! The messages of a run's own commits, newest first: `workspace::commit_messages_between`, the one git call behind the walk of
//! `direct::flow::of_run`. The repositories are real and made here.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::workspace::{
    Worktree, WsError, commit_message, commit_messages_between, head, prepare_local,
};
use common::{git, python_calc, scratch};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The fixtures' date in seconds (`common::FIXTURE_DATE`).
const FIXTURE_SECONDS: u64 = 1_767_225_600;

fn commit(repo: &Path, file: &str, message: &str) -> String {
    std::fs::write(repo.join(file), "x\n").unwrap();
    git(repo, &["add", file]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

/// Git in `repo` as the fixtures' author with a commit time `after` seconds after the fixtures' date.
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

/// Git in `repo` as the fixtures' author with an author time `author_after` and a commit time `commit_after`, each in seconds after the
/// fixtures' date, so that the two times of one commit can disagree.
fn git_two_times(repo: &Path, author_after: u64, commit_after: u64, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env(
            "GIT_AUTHOR_DATE",
            format!("@{} +0000", FIXTURE_SECONDS + author_after),
        )
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env(
            "GIT_COMMITTER_DATE",
            format!("@{} +0000", FIXTURE_SECONDS + commit_after),
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

async fn start(label: &str) -> (PathBuf, Worktree, String) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run1", "a1", &src)
        .await
        .unwrap();
    let base = head(&wt).await.unwrap();
    (d, wt, base)
}

#[tokio::test]
async fn b1038_the_messages_of_the_runs_commits_come_newest_first_and_whole() {
    let (_d, wt, base) = start("b1038-messages").await;
    let messages = [
        "Add the function\n\nWhat and why.\n\nTest: python3 -m unittest (3 tests)\nFlow: full",
        // A subject alone.
        "Add a test",
        // Lines that look like the head of a record of the walk, and words that are not ASCII.
        "Repair the caf\u{e9} menu\n\ncommit 0123456789abcdef0123456789abcdef01234567\n\ncommit\n\nna\u{ef}ve \u{2713}",
        // A paragraph of trailers that are not the flow.
        "Tidy\n\nNotes.\n\nReviewed-by: t\nRefs: 12",
    ];
    let mut shas = Vec::new();
    for (i, message) in messages.iter().enumerate() {
        shas.push(commit(&wt.repo, &format!("f{i}.txt"), message));
    }
    let tip = shas.last().unwrap().clone();
    let got = commit_messages_between(&wt, &base, &tip).await.unwrap();
    let newest_first: Vec<String> = messages.iter().rev().map(|m| (*m).to_string()).collect();
    assert_eq!(got, newest_first);
    // Each is the text the read of one commit gives.
    for (sha, message) in shas.iter().rev().zip(&got) {
        assert_eq!(&commit_message(&wt, sha).await.unwrap(), message);
    }
    // A range that ends lower holds fewer, and the commit the range starts from is never in it.
    let lower = commit_messages_between(&wt, &shas[0], &shas[2])
        .await
        .unwrap();
    assert_eq!(
        lower,
        vec![messages[2].to_string(), messages[1].to_string()]
    );
}

#[tokio::test]
async fn b1038_a_range_without_a_commit_is_empty() {
    let (_d, wt, base) = start("b1038-empty").await;
    assert!(
        commit_messages_between(&wt, &base, &base)
            .await
            .unwrap()
            .is_empty()
    );
    let tip = commit(&wt.repo, "a.txt", "Add a file\n\nWhy.");
    // The head lies before the base: the head has no commit that the base has not.
    assert!(
        commit_messages_between(&wt, &tip, &base)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn b1038_a_name_that_is_no_full_commit_id_is_refused_and_an_unknown_commit_is_an_error() {
    let (_d, wt, base) = start("b1038-names").await;
    let tip = commit(&wt.repo, "a.txt", "Add a file\n\nWhy.");
    let range = format!("{base}..{tip}");
    let below = format!("{tip}~1");
    for bad in [
        "",
        "HEAD",
        "main",
        "--all",
        "--output=x",
        "abc123",
        range.as_str(),
        below.as_str(),
    ] {
        assert!(
            matches!(
                commit_messages_between(&wt, bad, &tip).await,
                Err(WsError::Git(_))
            ),
            "base {bad:?}"
        );
        assert!(
            matches!(
                commit_messages_between(&wt, &base, bad).await,
                Err(WsError::Git(_))
            ),
            "head {bad:?}"
        );
        assert!(commit_message(&wt, bad).await.is_err(), "{bad:?}");
    }
    // A commit the repository does not have is an error, never an empty list.
    let unknown = "1".repeat(40);
    assert!(commit_messages_between(&wt, &unknown, &tip).await.is_err());
    assert!(commit_messages_between(&wt, &base, &unknown).await.is_err());
}

#[tokio::test]
async fn b1038_under_a_merge_the_commits_come_by_their_commit_time() {
    for (label, side_at, main_at, want) in [
        ("b1038-order-main", 10, 20, ["merge", "main", "side"]),
        ("b1038-order-side", 20, 10, ["merge", "side", "main"]),
    ] {
        let (_d, wt, base) = start(label).await;
        git(&wt.repo, &["checkout", "-q", "-b", "side"]);
        std::fs::write(wt.repo.join("side.txt"), "x\n").unwrap();
        git_at(&wt.repo, side_at, &["add", "side.txt"]);
        git_at(&wt.repo, side_at, &["commit", "-q", "-m", "side"]);
        git(&wt.repo, &["checkout", "-q", &wt.branch]);
        std::fs::write(wt.repo.join("main.txt"), "x\n").unwrap();
        git_at(&wt.repo, main_at, &["add", "main.txt"]);
        git_at(&wt.repo, main_at, &["commit", "-q", "-m", "main"]);
        git_at(
            &wt.repo,
            100,
            &["merge", "-q", "--no-ff", "-m", "merge", "side"],
        );
        let tip = head(&wt).await.unwrap();
        let got = commit_messages_between(&wt, &base, &tip).await.unwrap();
        assert_eq!(got, want, "{label}");
    }
}

#[tokio::test]
async fn b1038_under_a_merge_the_commit_time_decides_and_the_author_time_does_not() {
    // The two commits that are not in line with each other get author times in the opposite order to their commit times: the
    // order stays the one of the commit times.
    for (label, side_at, main_at, want) in [
        ("b1038-two-times-main", 10, 20, ["merge", "main", "side"]),
        ("b1038-two-times-side", 20, 10, ["merge", "side", "main"]),
    ] {
        let (_d, wt, base) = start(label).await;
        git(&wt.repo, &["checkout", "-q", "-b", "side"]);
        std::fs::write(wt.repo.join("side.txt"), "x\n").unwrap();
        git_two_times(&wt.repo, main_at, side_at, &["add", "side.txt"]);
        git_two_times(&wt.repo, main_at, side_at, &["commit", "-q", "-m", "side"]);
        git(&wt.repo, &["checkout", "-q", &wt.branch]);
        std::fs::write(wt.repo.join("main.txt"), "x\n").unwrap();
        git_two_times(&wt.repo, side_at, main_at, &["add", "main.txt"]);
        git_two_times(&wt.repo, side_at, main_at, &["commit", "-q", "-m", "main"]);
        git_two_times(
            &wt.repo,
            100,
            100,
            &["merge", "-q", "--no-ff", "-m", "merge", "side"],
        );
        let tip = head(&wt).await.unwrap();
        let got = commit_messages_between(&wt, &base, &tip).await.unwrap();
        assert_eq!(got, want, "{label}");
    }
}

#[tokio::test]
async fn b1038_a_checkout_whose_git_directory_is_not_its_own_is_refused() {
    let (d, wt, base) = start("b1038-untrusted").await;
    let tip = commit(&wt.repo, "a.txt", "Add a\n\nFlow: full");
    // The repository's directory moves away and a file named `.git` names it: the checkout's `.git` is no longer its own directory.
    let moved = d.join("moved-git");
    std::fs::rename(wt.repo.join(".git"), &moved).unwrap();
    std::fs::write(
        wt.repo.join(".git"),
        format!("gitdir: {}\n", moved.display()),
    )
    .unwrap();
    let got = commit_messages_between(&wt, &base, &tip).await;
    assert!(matches!(got, Err(WsError::Untrusted(_))), "{got:?}");
}

#[tokio::test]
async fn b1038_the_repositorys_own_output_encoding_does_not_change_the_messages_read() {
    let (_d, wt, base) = start("b1038-encoding").await;
    let work = "Add the function\n\nWhat and why.\n\nFlow: full";
    commit(&wt.repo, "a.txt", work);
    let tip = commit(&wt.repo, "b.txt", "Tidy a name");
    // An output encoding in the repository's own configuration that writes a zero byte beside every letter.
    git(&wt.repo, &["config", "i18n.logOutputEncoding", "UTF-16LE"]);
    let got = commit_messages_between(&wt, &base, &tip).await.unwrap();
    assert_eq!(got, ["Tidy a name", work]);
}

#[tokio::test]
async fn b1038_a_commit_never_comes_before_one_that_descends_from_it_whatever_its_clock_says() {
    let (_d, wt, base) = start("b1038-skew").await;
    // `parent` at second 50; on a side branch its child `child` with a clock that runs behind, at second 10; on the run's branch
    // `later` at second 60; then the merge.
    std::fs::write(wt.repo.join("p.txt"), "x\n").unwrap();
    git_at(&wt.repo, 50, &["add", "p.txt"]);
    git_at(&wt.repo, 50, &["commit", "-q", "-m", "parent"]);
    git(&wt.repo, &["checkout", "-q", "-b", "side"]);
    std::fs::write(wt.repo.join("c.txt"), "x\n").unwrap();
    git_at(&wt.repo, 10, &["add", "c.txt"]);
    git_at(&wt.repo, 10, &["commit", "-q", "-m", "child"]);
    git(&wt.repo, &["checkout", "-q", &wt.branch]);
    std::fs::write(wt.repo.join("l.txt"), "x\n").unwrap();
    git_at(&wt.repo, 60, &["add", "l.txt"]);
    git_at(&wt.repo, 60, &["commit", "-q", "-m", "later"]);
    git_at(
        &wt.repo,
        100,
        &["merge", "-q", "--no-ff", "-m", "merge", "side"],
    );
    let tip = head(&wt).await.unwrap();
    // By the clock alone `parent` (50) would come before its own child (10).
    let got = commit_messages_between(&wt, &base, &tip).await.unwrap();
    assert_eq!(got, ["merge", "later", "child", "parent"]);
}
