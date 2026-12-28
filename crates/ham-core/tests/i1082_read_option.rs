//! Issue 1082: `--read cc:<name>[@<branch>]` gives a run a read-only copy of another CodeCommit repository of the stage. The option is
//! repeatable, takes a branch after the first `@`, goes into the request's `readRepos` in the order given, and is checked with the
//! protocol's one check before anything is sent.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse, value_positions};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};
use harness_protocol::direct::ReadRepo;

fn direct(args: &[&str]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

fn usage(args: &[&str]) -> String {
    let e = parse(args).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

fn read(repo: &str, branch: Option<&str>) -> ReadRepo {
    ReadRepo {
        repo: repo.parse().unwrap(),
        branch: branch.map(str::to_string),
    }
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

#[test]
fn i1082_a_run_takes_repositories_to_read_in_the_order_given() {
    let d = direct(&[
        "Fix the loader",
        "--repo",
        "cc:app",
        "--direct",
        "--read",
        "cc:product",
        "--read",
        "cc:notes@release/5.47",
    ]);
    assert_eq!(
        d.read,
        vec![
            read("cc:product", None),
            read("cc:notes", Some("release/5.47"))
        ]
    );
    assert!(
        direct(&["Fix the loader", "--s3-only", "--direct"])
            .read
            .is_empty()
    );
    let inv = parse(&[
        "Fix the loader",
        "--s3-only",
        "--direct",
        "--read",
        "cc:product@main",
    ])
    .unwrap();
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{:?}", inv.to_argv());
}

#[test]
fn i1082_a_follow_up_takes_repositories_to_read_too() {
    let inv = parse(&[
        "continue",
        "01K6A0000000000000000000S7",
        "--read",
        "cc:product",
    ])
    .unwrap();
    match &inv.command {
        Command::Continue(c, _) => assert_eq!(c.read, vec![read("cc:product", None)]),
        other => panic!("{other:?}"),
    }
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{:?}", inv.to_argv());
}

#[test]
fn i1082_a_read_the_check_refuses_is_a_usage_error_with_the_checks_words() {
    let other = usage(&["x", "--s3-only", "--direct", "--read", "gh:octo/repo"]);
    assert!(
        other.contains("--read takes a CodeCommit repository (cc:<name>); gh:octo/repo is not one"),
        "{other}"
    );
    let twice = usage(&[
        "x",
        "--s3-only",
        "--direct",
        "--read",
        "cc:a",
        "--read",
        "cc:a@dev",
    ]);
    assert!(
        twice.contains("--read names cc:a twice; a run reads each repository once"),
        "{twice}"
    );
    let branch = usage(&["x", "--s3-only", "--direct", "--read", "cc:a@a..b"]);
    assert!(
        branch.contains("--read cc:a@a..b: \"a..b\" is not a branch name"),
        "{branch}"
    );
    let empty = usage(&["x", "--s3-only", "--direct", "--read", "cc:a@"]);
    assert!(empty.contains("is not a branch name"), "{empty}");
    let word = usage(&["x", "--s3-only", "--direct", "--read", "product"]);
    assert!(word.starts_with("usage: --read product:"), "{word}");
}

#[test]
fn i1082_the_word_after_read_is_its_value_so_a_json_there_is_no_flag() {
    assert_eq!(
        value_positions(&["x", "--read", "--json", "--json"]),
        [false, false, true, false]
    );
}

#[test]
fn i1082_a_mistyped_command_with_read_and_its_value_after_it_names_the_closest_command() {
    let e = parse(&["pul", "--read", "cc:hamh-e2e-notes"])
        .unwrap_err()
        .to_string();
    assert!(e.contains("no command \"pul\"; closest: pull"), "{e}");
}

#[test]
fn i1082_read_is_an_option_of_a_direct_run() {
    let e = usage(&["x", "--s3-only", "--read", "cc:product"]);
    assert!(
        e.contains("--read is an option of a direct run; add --direct"),
        "{e}"
    );
}

#[test]
fn i1082_the_request_carries_the_list_and_leaves_the_member_out_without_it() {
    let d = direct(&[
        "Fix the loader",
        "--s3-only",
        "--direct",
        "--read",
        "cc:product",
        "--read",
        "cc:notes@main",
    ]);
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &d,
        inputs(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert_eq!(
        r.read_repos,
        vec![read("cc:product", None), read("cc:notes", Some("main"))]
    );
    let plain = direct(&["Fix the loader", "--s3-only", "--direct"]);
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &plain,
        inputs(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert!(r.read_repos.is_empty());
    assert!(!serde_json::to_string(&r).unwrap().contains("readRepos"));
}

#[test]
fn i1082_the_help_names_the_option_and_points_to_attach_for_a_few_files() {
    let help = ham_core::help::top_text();
    let at = help
        .find("--read cc:<name>[@<branch>]")
        .unwrap_or_else(|| panic!("no --read row in the help:\n{help}"));
    // The row runs to the next option row; its text wraps in a column.
    let row = help[at..].split("\n  --").next().unwrap();
    let row = row.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(row.contains("read-only"), "{row}");
    assert!(
        row.contains("--attach"),
        "the --read row does not point to --attach: {row}"
    );
}
