//! Issue 1365: `--base <branch>@<commit>` pins the commit a run starts from. The option's value goes through the protocol's one parse
//! (`harness_protocol::direct::parse_base_pin`): 40 hex characters after the last `@` are the required commit (sent in lower case as
//! `requiredBaseSha`) and the text before it is the branch (`baseRef`); 7 to 39 hex characters are refused before anything is sent, in one
//! sentence that asks for the full commit; any other text is the branch, `@` included, as before. A pinned base needs a run of an existing
//! repository: `--s3-only` and `--new-repo` have no branch tip to compare, and `--every` starts each later run from the branch as it is then.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};

const SHA: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn args(target: &[&str], base: &str) -> Vec<String> {
    ["Add percent_change(a, b) with tests"]
        .iter()
        .chain(target)
        .chain(&["--direct", "--base", base])
        .map(|s| s.to_string())
        .collect()
}

fn repo(base: &str) -> Vec<String> {
    args(&["--repo", "cc:hamh-e2e-app"], base)
}

fn direct(argv: &[String]) -> DirectArgs {
    match parse(argv).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

fn usage(argv: &[String]) -> String {
    let e = parse(argv).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

#[test]
fn i1365_a_pinned_base_sends_the_branch_and_the_required_commit() {
    let d = direct(&repo(&format!("main@{SHA}")));
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &d,
        DirectInputs::default(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert_eq!(r.base_ref.as_deref(), Some("main"));
    assert_eq!(r.required_base_sha.as_deref(), Some(SHA));
    let wire = serde_json::to_value(&r).unwrap();
    assert_eq!(wire["baseRef"], "main");
    assert_eq!(wire["requiredBaseSha"], SHA);
    // The value as typed survives the round trip of the command line.
    let inv = parse(&repo(&format!("main@{SHA}"))).unwrap();
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{:?}", inv.to_argv());
}

#[test]
fn i1365_an_upper_case_commit_is_sent_in_lower_case() {
    let d = direct(&repo(&format!("release/5.72@{}", SHA.to_uppercase())));
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &d,
        DirectInputs::default(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert_eq!(r.base_ref.as_deref(), Some("release/5.72"));
    assert_eq!(r.required_base_sha.as_deref(), Some(SHA));
}

#[test]
fn i1365_a_base_without_a_full_commit_is_a_branch_as_before() {
    for base in ["main", "feature@x", "team@abc"] {
        let d = direct(&repo(base));
        let r = direct_run_request_in(
            ham_core::models::builtin(),
            &d,
            DirectInputs::default(),
            &ModelPrefs::default(),
        )
        .unwrap();
        assert_eq!(r.base_ref.as_deref(), Some(base));
        assert_eq!(r.required_base_sha, None);
        let wire = serde_json::to_string(&r).unwrap();
        assert!(!wire.contains("requiredBaseSha"), "{wire}");
    }
}

#[test]
fn i1365_a_short_commit_is_refused_before_anything_is_sent() {
    let e = usage(&repo(&format!("main@{}", &SHA[..12])));
    assert!(
        e.contains(&format!("--base main@{}", &SHA[..12]))
            && e.contains("the full 40-character commit"),
        "{e}"
    );
}

#[test]
fn i1365_a_pinned_base_needs_a_run_of_an_existing_repository() {
    for target in [
        vec!["--s3-only"],
        vec!["--new-repo", "cc:hamh-e2e-new-20261214"],
    ] {
        let e = usage(&args(&target, &format!("main@{SHA}")));
        assert!(
            e.contains("--base main@") && e.contains("--repo cc:<name>"),
            "{target:?}: {e}"
        );
    }
    let mut every = repo(&format!("main@{SHA}"));
    every.extend(["--every".to_string(), "1d".to_string()]);
    let e = usage(&every);
    assert!(e.contains("--every"), "{e}");
}
