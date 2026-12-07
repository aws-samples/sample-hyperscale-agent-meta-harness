//! Which commits the packager reads as copies of the work tree when it looks for the engine's last commit below a delivered
//! copy (`delivery::copy_differs`). A copy is told by its whole subject, and the subjects are the ones the worker writes. The read of
//! the chain stays small: git cuts a long subject, and no more commits are read than asked for.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::copy_differs::{COPY_SUBJECTS, START_SUBJECTS, is_copy, is_start};
use delivery::git::Git;

#[test]
fn b1035_a_copy_is_told_by_its_whole_subject() {
    for subject in [
        "harness: snapshot 1",
        "harness: snapshot 14",
        "harness: snapshot 4294967295",
        "harness: read back 2",
        "harness: turn 1",
    ] {
        assert!(is_copy(subject), "{subject}");
    }
    for subject in [
        "",
        "Add primes",
        "harness: snapshot",
        "harness: snapshot ",
        "harness: snapshot 14 of the notes",
        "harness: snapshot 4294967296",
        "harness: snapshot 1..",
        "harness: snapshot -1",
        "harness: DOX starter",
        "harness: base",
        " harness: snapshot 14",
        "Harness: snapshot 14",
    ] {
        assert!(!is_copy(subject), "{subject:?}");
    }
}

#[test]
fn b1035_the_subjects_are_the_ones_the_worker_writes() {
    // The worker writes the copies; the packager reads them. A change of a subject there moves the line between a copy and a commit here.
    let snapshot = include_str!("../../agentd/src/direct/snapshot.rs");
    let workspace = include_str!("../../agentd/src/workspace.rs");
    assert_eq!(
        COPY_SUBJECTS,
        [
            "harness: snapshot ",
            "harness: read back ",
            "harness: turn "
        ]
    );
    assert!(snapshot.contains("&format!(\"harness: snapshot {n}\")"));
    assert!(snapshot.contains("&format!(\"harness: read back {session}\")"));
    assert!(workspace.contains("format!(\"harness: turn {turn}\")"));
}

#[test]
fn b1035_the_start_subjects_are_the_ones_the_worker_writes() {
    // The worker's commits at the start of a run. A change of a subject there moves the line between the run's start and the
    // engine's commit here.
    let dox = include_str!("../../agentd/src/direct/dox.rs");
    let earlier = include_str!("../../agentd/src/direct/earlier_records.rs");
    let workspace = include_str!("../../agentd/src/workspace.rs");
    assert_eq!(
        START_SUBJECTS,
        [
            "harness: base",
            "harness: DOX starter",
            "harness: earlier request's records removed from the work tree"
        ]
    );
    assert!(workspace.contains("\"--allow-empty\", \"-m\", \"harness: base\"]"));
    assert!(dox.contains("pub const SEED_SUBJECT: &str = \"harness: DOX starter\";"));
    assert!(earlier.contains(
        "pub const SUBJECT: &str = \"harness: earlier request's records removed from the work tree\";"
    ));
}

#[test]
fn b1035_a_start_is_told_by_its_whole_subject_and_any_other_subject_is_the_engines() {
    for subject in [
        "harness: base",
        "harness: DOX starter",
        "harness: earlier request's ..",
    ] {
        assert!(is_start(subject), "{subject:?}");
    }
    for subject in [
        "harness: add a retry to the test runner",
        "harness: base of the parser",
        "harness: DOX starter and more",
        "harness: earlier request's records removed from the work tree",
        "harness: snapshot 3",
        "Harness: base",
        "Add primes",
        "",
    ] {
        assert!(!is_start(subject), "{subject:?}");
    }
}

#[tokio::test]
async fn b1035_the_read_of_a_chain_cuts_a_long_subject_and_ends_at_the_most_commits() {
    let tmp = tmp();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(tmp.path(), "work", &[&[("a.txt", "a\n")]]);
    let long = commit(&work, &[("a.txt", Some("b\n"))], &"s".repeat(5_000));
    let head = commit(&work, &[("a.txt", Some("c\n"))], "harness: snapshot 14");
    let git = Git::new("git", &home);
    let chain = git.first_parents(&work, &head, 3, 29).await.unwrap();
    assert_eq!(chain.len(), 3, "{chain:?}");
    assert_eq!(chain[0], (head.clone(), "harness: snapshot 14".to_string()));
    assert_eq!(chain[1].0, long);
    // A subject of 5,000 characters comes back at the length asked for and ends with git's mark of a cut.
    assert_eq!(chain[1].1.chars().count(), 29, "{:?}", chain[1].1);
    assert!(
        chain[1].1.starts_with("sss") && chain[1].1.ends_with(".."),
        "{:?}",
        chain[1].1
    );
    assert!(!is_copy(&chain[1].1));
    assert_eq!(chain[2], (shas[0].clone(), "commit 0".to_string()));
    // No more commits than asked for, the newest first.
    let two = git.first_parents(&work, &head, 2, 29).await.unwrap();
    assert_eq!(two, chain[..2]);
}
