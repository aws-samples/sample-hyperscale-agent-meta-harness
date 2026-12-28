//! Issue 1193: `--fetch-branch <branch>` gives the session's clone the history of a branch of the run's own repository (`--repo cc:<name>`) as
//! `origin/<branch>`. The option is repeatable, goes into the request's `fetchBranches` in the order given, and is checked with the protocol's
//! one check before anything is sent: each once, each a branch name by the rule of `--read`, and only beside `--repo` (no count of its own since
//! issue 1479: the start request's size bounds the list).

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse, value_positions};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};

fn direct<S: AsRef<str>>(args: &[S]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

fn usage<S: AsRef<str>>(args: &[S]) -> String {
    let e = parse(args).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

fn inputs() -> DirectInputs {
    DirectInputs {
        rules: vec![],
        nudge: None,
        skills: vec![],
        attachments: vec![],
        uploads: Vec::new(),
        review: None,
        engine_config: None,
        test_command: None,
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

const START: [&str; 4] = [
    "Merge the login branch",
    "--repo",
    "cc:hamh-e2e-app",
    "--direct",
];

fn with(extra: &[&str]) -> Vec<String> {
    START.iter().chain(extra).map(|s| s.to_string()).collect()
}

#[test]
fn i1193_a_run_takes_branches_to_fetch_in_the_order_given() {
    let d = direct(&with(&[
        "--fetch-branch",
        "feature/login",
        "--fetch-branch",
        "refs/heads/release/5.59",
    ]));
    assert_eq!(
        d.fetch_branches,
        names(&["feature/login", "refs/heads/release/5.59"])
    );
    assert!(direct(&START).fetch_branches.is_empty());
    let inv = parse(&with(&["--fetch-branch", "feature/login"])).unwrap();
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{:?}", inv.to_argv());
}

#[test]
fn i1193_the_request_carries_the_list_and_leaves_the_member_out_without_it() {
    let d = direct(&with(&[
        "--fetch-branch",
        "feature",
        "--fetch-branch",
        "main",
    ]));
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &d,
        inputs(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert_eq!(r.fetch_branches, names(&["feature", "main"]));
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &direct(&START),
        inputs(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert!(r.fetch_branches.is_empty());
    assert!(!serde_json::to_string(&r).unwrap().contains("fetchBranches"));
}

#[test]
fn i1193_a_list_the_check_refuses_is_a_usage_error_with_the_checks_words() {
    let twice = usage(&with(&[
        "--fetch-branch",
        "feature",
        "--fetch-branch",
        "feature",
    ]));
    assert!(
        twice.contains("--fetch-branch names feature twice; a run fetches each branch once"),
        "{twice}"
    );
    let bad = usage(&with(&["--fetch-branch", "a..b"]));
    assert!(
        bad.contains("--fetch-branch a..b: \"a..b\" is not a branch name"),
        "{bad}"
    );
    let mut nine = Vec::new();
    for i in 1..=9 {
        nine.push("--fetch-branch".to_string());
        nine.push(format!("feature/f{i}"));
    }
    let nine: Vec<&str> = nine.iter().map(String::as_str).collect();
    // Issue 1479: nine branches are no usage error.
    assert_eq!(direct(&with(&nine)).fetch_branches.len(), 9);
    let mut eight = nine.clone();
    eight.truncate(16);
    assert_eq!(direct(&with(&eight)).fetch_branches.len(), 8);
}

#[test]
fn i1193_s3_only_and_new_repo_refuse_the_option() {
    let s3 = usage(&["x", "--s3-only", "--direct", "--fetch-branch", "feature"]);
    assert!(
        s3.contains("--fetch-branch brings in a branch of the run's own repository; an --s3-only run has none (use --repo cc:<name>)"),
        "{s3}"
    );
    let new = usage(&[
        "x",
        "--new-repo",
        "cc:hamh-e2e-new",
        "--direct",
        "--fetch-branch",
        "feature",
    ]);
    assert!(
        new.contains("--fetch-branch brings in a branch of the run's own repository; a --new-repo run has none yet (use --repo cc:<name>)"),
        "{new}"
    );
}

#[test]
fn i1193_fetch_branch_is_an_option_of_a_direct_run() {
    let e = usage(&[
        "x",
        "--repo",
        "cc:hamh-e2e-app",
        "--fetch-branch",
        "feature",
    ]);
    assert!(
        e.contains("--fetch-branch is an option of a direct run; add --direct"),
        "{e}"
    );
}

#[test]
fn i1193_the_word_after_fetch_branch_is_its_value_so_a_json_there_is_no_flag() {
    assert_eq!(
        value_positions(&["x", "--fetch-branch", "--json", "--json"]),
        [false, false, true, false]
    );
}

#[test]
fn i1193_the_help_names_the_option_and_origin() {
    let help = ham_core::help::top_text();
    let at = help
        .find("--fetch-branch <branch>")
        .unwrap_or_else(|| panic!("no --fetch-branch row in the help:\n{help}"));
    let row = help[at..].split("\n  --").next().unwrap();
    let row = row.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(row.contains("origin/<branch>"), "{row}");
    assert!(row.contains("--repo"), "{row}");
}
