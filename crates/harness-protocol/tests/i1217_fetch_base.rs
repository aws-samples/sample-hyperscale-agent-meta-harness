//! Issue 1217: the one check of `--fetch-branch` also takes the run's base branch. The session's clone holds the base as
//! `refs/remotes/origin/<base>`, so git cannot also hold a fetched branch that nests with it (base `main` and `main/x`, or base `main/x`
//! and `main`): the fetch failed in agentd's setup with git's `cannot lock ref`. [`check_fetch_run`] is [`check_fetch_target`] and then
//! [`check_fetch_base`], which refuses that nesting with one sentence that names both branches. [`clone_base`] is the base a caller knows:
//! `main` for a follow-up (the repo-gateway puts the delivered head on `main`), the request's `baseRef` otherwise, and none for a run that
//! starts from the repository's default branch, which only the repo-gateway reads.

#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{check_fetch_base, check_fetch_run, clone_base};
use harness_protocol::target::RunTarget;

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn repo() -> RunTarget {
    RunTarget::Repo {
        repo: "cc:hamh-e2e-app".parse().unwrap(),
    }
}

#[test]
fn i1217_a_fetch_branch_inside_the_base_branchs_folder_is_refused_with_both_names() {
    let e = check_fetch_run(&repo(), Some("main"), &names(&["main/x"])).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch main/x nests with the run's base branch main; a branch and a branch inside its folder cannot both be in the session's clone"
    );
}

#[test]
fn i1217_a_fetch_branch_whose_folder_holds_the_base_branch_is_refused_with_both_names() {
    let e = check_fetch_run(&repo(), Some("main/x"), &names(&["feature", "main"])).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch main nests with the run's base branch main/x; a branch and a branch inside its folder cannot both be in the session's clone"
    );
    // Written as full refs, the names stay as the user wrote them.
    let e = check_fetch_base(
        Some("refs/heads/release"),
        &names(&["refs/heads/release/5.60"]),
    )
    .unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch refs/heads/release/5.60 nests with the run's base branch refs/heads/release; a branch and a branch inside its folder cannot both be in the session's clone"
    );
}

#[test]
fn i1217_the_base_itself_a_common_start_and_an_unknown_base_pass() {
    // The base itself is one ref: the clone holds it already, and the fetch moves it to the same commit.
    assert_eq!(
        check_fetch_run(&repo(), Some("main"), &names(&["main"])),
        Ok(())
    );
    assert_eq!(
        check_fetch_run(&repo(), Some("refs/heads/main"), &names(&["main"])),
        Ok(())
    );
    // A common start of the name that is no folder is no conflict.
    assert_eq!(
        check_fetch_run(&repo(), Some("main"), &names(&["mainline", "main-x/y"])),
        Ok(())
    );
    // Without a base the list's own rules decide; the repo-gateway checks the default branch when it stages the run.
    assert_eq!(check_fetch_run(&repo(), None, &names(&["main/x"])), Ok(()));
    // No branch to fetch: nothing nests.
    assert_eq!(check_fetch_base(Some("main"), &[]), Ok(()));
}

#[test]
fn i1217_the_list_and_the_target_are_checked_before_the_base() {
    let e = check_fetch_run(&repo(), Some("main"), &names(&["main/x", "main/x"])).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch names main/x twice; a run fetches each branch once"
    );
    let e = check_fetch_run(&RunTarget::S3Only, Some("main"), &names(&["main/x"])).unwrap_err();
    assert!(e.to_string().contains("an --s3-only run has none"), "{e}");
}

#[test]
fn i1217_a_branch_inside_a_folder_named_head_is_refused_because_the_clone_holds_origin_head() {
    // `git fetch <bundle> +refs/hamh/fetch/0:refs/remotes/origin/HEAD/x` in a clone of the base bundle: "cannot lock ref
    // 'refs/remotes/origin/HEAD/x': 'refs/remotes/origin/HEAD' exists" (git 2.50.1 in this session), whatever the base is.
    for b in ["HEAD/x", "refs/heads/HEAD/a/b"] {
        let e = check_fetch_run(&repo(), None, &names(&["feature", b])).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "--fetch-branch {b} nests with origin/HEAD, which the session's clone holds; a branch inside the folder HEAD cannot be fetched"
            ),
            "{b}"
        );
    }
    // HEAD below another folder, and a name that only starts with HEAD, are ordinary branches.
    assert_eq!(
        check_fetch_run(
            &repo(),
            Some("main"),
            &names(&["feature/HEAD", "HEADS/x", "HEAD-x"])
        ),
        Ok(())
    );
}

#[test]
fn i1217_the_base_a_caller_knows() {
    assert_eq!(
        clone_base(Some("release/5.60"), false),
        Some("release/5.60")
    );
    assert_eq!(clone_base(None, false), None);
    // A follow-up's clone holds the delivered head on main, whatever baseRef it names.
    assert_eq!(clone_base(None, true), Some("main"));
    assert_eq!(
        clone_base(Some("harness/01K6A0000000000000000000S7"), true),
        Some("main")
    );
}
