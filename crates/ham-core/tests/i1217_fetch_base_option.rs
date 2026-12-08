//! Issue 1217: `--fetch-branch` refuses a branch that nests with the run's base branch before any request: the session's clone holds the
//! base as `origin/<base>`, and git cannot hold a branch inside its folder beside it. The base is `--base`, and `main` for `ham continue`
//! (a follow-up's clone holds the delivered head on `main`). Without `--base` a new run starts from the repository's default branch, which
//! `ham` does not know: the stage checks that one when it stages the run.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};

const RUN: &str = "01K6A0000000000000000000S7";
const NESTS: &str = "a branch and a branch inside its folder cannot both be in the session's clone";

fn usage(args: &[&str]) -> String {
    let e = parse(args).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

fn start(extra: &[&str]) -> Vec<String> {
    [
        "Merge the login branch",
        "--repo",
        "cc:hamh-e2e-app",
        "--direct",
    ]
    .iter()
    .chain(extra)
    .map(|s| s.to_string())
    .collect()
}

#[test]
fn i1217_a_branch_that_nests_with_base_is_refused_before_any_request() {
    let a = start(&["--base", "main", "--fetch-branch", "main/x"]);
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let e = usage(&a);
    assert!(
        e.contains(&format!(
            "--fetch-branch main/x nests with the run's base branch main; {NESTS}"
        )),
        "{e}"
    );
    let b = start(&["--fetch-branch", "main", "--base", "main/x"]);
    let b: Vec<&str> = b.iter().map(String::as_str).collect();
    let e = usage(&b);
    assert!(
        e.contains(&format!(
            "--fetch-branch main nests with the run's base branch main/x; {NESTS}"
        )),
        "{e}"
    );
}

#[test]
fn i1217_a_follow_up_checks_its_branches_against_main() {
    for args in [
        vec!["continue", RUN, "Go on", "--fetch-branch", "main/x"],
        vec![
            "continue",
            RUN,
            "Go on",
            "--repo",
            "cc:hamh-e2e-app",
            "--fetch-branch",
            "main/x",
        ],
    ] {
        let e = usage(&args);
        assert!(
            e.contains(&format!(
                "--fetch-branch main/x nests with the run's base branch main; {NESTS}"
            )),
            "{args:?}: {e}"
        );
    }
}

#[test]
fn i1217_the_base_itself_and_a_run_without_base_parse() {
    for extra in [
        &["--base", "main", "--fetch-branch", "main"][..],
        &["--base", "main", "--fetch-branch", "mainline"][..],
        &["--fetch-branch", "main/x"][..],
    ] {
        let a = start(extra);
        assert!(
            matches!(parse(&a).unwrap().command, Command::StartDirect(_)),
            "{extra:?}"
        );
    }
}
