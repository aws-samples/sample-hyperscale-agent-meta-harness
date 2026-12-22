//! Issue 1479: `fetchBranches` has no count of its own. The one bound on the list is the start request's size
//! ([`MAX_REQUEST_BYTES`]); [`MAX_FETCH_BRANCHES`] is the count that bound allows, the shortest element of the list in the request's JSON
//! being [`MIN_FETCH_BRANCH_JSON_BYTES`] bytes (quote, one character, quote, comma). Every other rule of the list stays as it was.

#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    FetchBranchError, MAX_FETCH_BRANCHES, MAX_REQUEST_BYTES, MIN_FETCH_BRANCH_JSON_BYTES,
    check_fetch_branches, check_fetch_run, check_fetch_target,
};
use harness_protocol::target::RunTarget;

fn many(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("pkg/base-{i:02}")).collect()
}

fn repo() -> RunTarget {
    RunTarget::Repo {
        repo: "cc:hamh-e2e-app".parse().unwrap(),
    }
}

#[test]
fn i1479_nine_and_eighteen_branches_pass_the_list_and_the_target_check() {
    for n in [9, 18] {
        let list = many(n);
        assert_eq!(check_fetch_branches(&list), Ok(()), "{n}");
        assert_eq!(check_fetch_target(&repo(), &list), Ok(()), "{n}");
        assert_eq!(check_fetch_run(&repo(), Some("main"), &list), Ok(()), "{n}");
    }
}

#[test]
fn i1479_the_count_is_what_the_request_bound_allows() {
    assert_eq!(MAX_FETCH_BRANCHES, 1_556_480);
    assert_eq!(MAX_REQUEST_BYTES, 6_225_920);
}

#[test]
fn i1479_the_count_is_the_request_bound_over_the_shortest_element() {
    assert_eq!(MIN_FETCH_BRANCH_JSON_BYTES, 4);
    assert_eq!(
        MAX_FETCH_BRANCHES,
        MAX_REQUEST_BYTES / MIN_FETCH_BRANCH_JSON_BYTES
    );
    // The shortest element of the list in the request's JSON: `"a",`.
    assert_eq!(
        serde_json::to_string(&vec!["a".to_string(), "b".to_string()])
            .unwrap()
            .len(),
        2 * MIN_FETCH_BRANCH_JSON_BYTES - 1 + 2
    );
}

#[test]
fn i1479_a_list_one_longer_than_the_request_can_hold_is_refused_with_the_bound_in_words() {
    let n = MAX_FETCH_BRANCHES + 1;
    // The count comes first, so the names need not be distinct for this refusal.
    let list = vec!["a".to_string(); n];
    let e = check_fetch_branches(&list).unwrap_err();
    assert_eq!(e, FetchBranchError::TooMany(n));
    assert_eq!(
        e.to_string(),
        "--fetch-branch is given 1556481 times; a start request of at most 6,225,920 bytes holds at most 1,556,480 branches"
    );
}

#[test]
fn i1479_the_other_rules_keep_their_sentences_on_a_long_list() {
    let mut list = many(18);
    list.push("pkg/base-03".into());
    assert_eq!(
        check_fetch_branches(&list).unwrap_err().to_string(),
        "--fetch-branch names pkg/base-03 twice; a run fetches each branch once"
    );
    let mut list = many(18);
    list.push("a..b".into());
    assert_eq!(
        check_fetch_branches(&list).unwrap_err().to_string(),
        "--fetch-branch a..b: \"a..b\" is not a branch name"
    );
    let mut list = many(18);
    list.push("HEAD".into());
    assert_eq!(
        check_fetch_branches(&list).unwrap_err().to_string(),
        "--fetch-branch HEAD: HEAD is no branch the session's clone can hold as origin/HEAD"
    );
    let mut list = many(18);
    list.push("HEAD/x".into());
    assert!(
        check_fetch_branches(&list)
            .unwrap_err()
            .to_string()
            .contains("nests with origin/HEAD"),
    );
    // A branch beside a branch inside its folder: the earlier one named first, whichever side the folder is on.
    let mut list = many(18);
    list.push("pkg/base-07/x".into());
    assert_eq!(
        check_fetch_branches(&list).unwrap_err().to_string(),
        "--fetch-branch names pkg/base-07 and pkg/base-07/x; a branch and a branch inside its folder cannot both be fetched"
    );
    let mut list = vec!["pkg/b/x".to_string(), "pkg/b/y".to_string()];
    list.extend(many(18));
    list.push("pkg/b".into());
    assert_eq!(
        check_fetch_branches(&list).unwrap_err().to_string(),
        "--fetch-branch names pkg/b/x and pkg/b; a branch and a branch inside its folder cannot both be fetched"
    );
    let list = many(18);
    assert_eq!(
        check_fetch_target(&RunTarget::S3Only, &list)
            .unwrap_err()
            .to_string(),
        "--fetch-branch brings in a branch of the run's own repository; an --s3-only run has none (use --repo cc:<name>)"
    );
    let mut list = many(18);
    list.push("main/x".into());
    assert_eq!(
        check_fetch_run(&repo(), Some("main"), &list)
            .unwrap_err()
            .to_string(),
        "--fetch-branch main/x nests with the run's base branch main; a branch and a branch inside its folder cannot both be in the session's clone"
    );
}

#[test]
fn i1479_a_list_of_many_thousand_branches_passes_and_its_nesting_is_still_found() {
    // A request near its bound carries hundreds of thousands of names; the check takes every one of them (a check that compares each name
    // with every earlier one would not end within a test's time).
    let mut list: Vec<String> = (0..200_000).map(|i| format!("pkg/{i}/b")).collect();
    assert_eq!(check_fetch_branches(&list), Ok(()));
    // The earlier branch of a pair is named first, in the order of the list, whichever of the two is the folder.
    list.push("pkg/150000".into());
    assert_eq!(
        check_fetch_branches(&list).unwrap_err(),
        FetchBranchError::Nested("pkg/150000/b".into(), "pkg/150000".into())
    );
    list.pop();
    list.push("pkg/7/b/c".into());
    assert_eq!(
        check_fetch_branches(&list).unwrap_err(),
        FetchBranchError::Nested("pkg/7/b".into(), "pkg/7/b/c".into())
    );
}

#[test]
fn i1479_of_several_branches_inside_a_folder_the_first_in_the_list_is_named() {
    let list: Vec<String> = ["z/y", "z/a", "z/m", "z"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        check_fetch_branches(&list).unwrap_err(),
        FetchBranchError::Nested("z/y".into(), "z".into())
    );
    // A full ref and a short name of the same folder are one folder.
    let list: Vec<String> = ["refs/heads/q/r", "q"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        check_fetch_branches(&list).unwrap_err(),
        FetchBranchError::Nested("refs/heads/q/r".into(), "q".into())
    );
}
