//! Issue 1193 (protocol 1.80.0): branches of the run's own repository whose history the session's clone gets.
//!
//! One thing changed on the wire: the start request takes the member `fetchBranches`, a list of branch names (`main` or
//! `refs/heads/main`). Empty (the default) is left out, so a request without it is byte for byte the request of 1.79.0.
//! [`check_fetch_branches`] is the one check of `ham`, control-api, the repo-gateway and agentd: at most [`MAX_FETCH_BRANCHES`] (what a
//! start request within its size can hold; issue 1479), each a branch by the rule of `--read` ([`read_branch`]), each once. [`check_fetch_target`] adds the target: only a run of an existing
//! repository (`--repo cc:<name>`) has a repository to fetch from.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    MAX_FETCH_BRANCHES, check_fetch_branches, check_fetch_target, fetch_ref, read_branch,
};
use harness_protocol::store::s3;
use harness_protocol::target::RunTarget;
use serde_json::{Value, json};

/// A request of 1.79.0 that keeps every default: neither `fetchBranches` nor the optional members of 1.79.0 (`contentFilterLowerEffort`)
/// are written when they are absent.
const AS_1_79_0: &str = "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({
        "prompt": "Return every word in upper case.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1193_the_protocol_is_1_91_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.91.0");
    let docs = docs();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.91.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.91.0");
}

#[test]
fn i1193_a_request_without_the_member_is_the_request_of_1_79_0() {
    let default = start(json!({})).unwrap();
    assert!(default.fetch_branches.is_empty());
    assert!(default.content_filter_lower_effort.is_none());
    assert_eq!(serde_json::to_string(&default).unwrap(), AS_1_79_0);
}

#[test]
fn i1193_the_member_goes_in_and_comes_out_as_a_list_of_branch_names() {
    let r = start(json!({"fetchBranches": ["main", "feature/login"]})).unwrap();
    assert_eq!(r.fetch_branches, names(&["main", "feature/login"]));
    let text = serde_json::to_string(&r).unwrap();
    assert!(
        text.contains("\"fetchBranches\":[\"main\",\"feature/login\"]"),
        "{text}"
    );
    let again: StartDirectRunRequest = serde_json::from_str(&text).unwrap();
    assert_eq!(again, r);
}

#[test]
fn i1193_a_list_within_the_request_bound_passes_the_check() {
    // Issue 1479: the count is what a start request within its size can hold, no count of its own.
    assert_eq!(MAX_FETCH_BRANCHES, 1_556_480);
    assert_eq!(check_fetch_branches(&[]), Ok(()));
    let eight: Vec<String> = (1..=8).map(|i| format!("feature/f{i}")).collect();
    assert_eq!(check_fetch_branches(&eight), Ok(()));
    assert_eq!(
        check_fetch_branches(&names(&["main", "refs/heads/release/5.59", "a-b_c.d"])),
        Ok(())
    );
}

#[test]
fn i1193_nine_branches_pass_and_a_list_past_the_bound_is_refused_with_words() {
    // Issue 1479: nine branches pass; only a list longer than a start request can hold is refused for its count.
    let nine: Vec<String> = (1..=9).map(|i| format!("feature/f{i}")).collect();
    assert_eq!(check_fetch_branches(&nine), Ok(()));
    let e = check_fetch_branches(&vec!["a".to_string(); MAX_FETCH_BRANCHES + 1]).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch is given 1556481 times; a start request of at most 6,225,920 bytes holds at most 1,556,480 branches"
    );
}

#[test]
fn i1193_a_branch_named_twice_is_refused_also_as_a_full_ref() {
    let e = check_fetch_branches(&names(&["main", "feature", "main"])).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch names main twice; a run fetches each branch once"
    );
    let e = check_fetch_branches(&names(&["feature", "refs/heads/feature"])).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch names refs/heads/feature twice; a run fetches each branch once"
    );
}

#[test]
fn i1193_a_name_the_read_rule_refuses_is_refused() {
    for b in [
        "",
        "a..b",
        "-x",
        "x.lock",
        "x.",
        ".x",
        "a//b",
        "refs/tags/v1",
        "a b",
        "a~1",
        "a^",
        "a:b",
        "a@{1}",
    ] {
        assert_eq!(read_branch(b), None, "{b}");
        let e = check_fetch_branches(&names(&["main", b])).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("--fetch-branch {b}: {b:?} is not a branch name"),
            "{b}"
        );
    }
}

#[test]
fn i1193_only_a_run_of_an_existing_repository_takes_the_member() {
    let one = names(&["feature"]);
    let repo = RunTarget::Repo {
        repo: "cc:hamh-e2e-app".parse().unwrap(),
    };
    assert_eq!(check_fetch_target(&repo, &one), Ok(()));
    let e = check_fetch_target(&RunTarget::S3Only, &one).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch brings in a branch of the run's own repository; an --s3-only run has none (use --repo cc:<name>)"
    );
    let new_repo = RunTarget::NewRepo {
        repo: "cc:hamh-e2e-new".parse().unwrap(),
    };
    let e = check_fetch_target(&new_repo, &one).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch brings in a branch of the run's own repository; a --new-repo run has none yet (use --repo cc:<name>)"
    );
    // Without branches every target passes, and the list's own check comes first.
    assert_eq!(check_fetch_target(&RunTarget::S3Only, &[]), Ok(()));
    let e = check_fetch_target(&repo, &names(&["a..b"])).unwrap_err();
    assert!(e.to_string().contains("is not a branch name"), "{e}");
}

#[test]
fn i1193_each_branch_has_a_key_and_a_ref_of_its_place_in_the_list() {
    assert_eq!(
        s3::fetch_bundle_key("01K6A0000000000000000000S7", 0),
        "runs/01K6A0000000000000000000S7/input/fetch/0.bundle"
    );
    assert!(
        s3::fetch_bundle_key("01K6A0000000000000000000S7", 7)
            .starts_with(&s3::input_prefix("01K6A0000000000000000000S7"))
    );
    assert_eq!(fetch_ref(3), "refs/hamh/fetch/3");
}

#[test]
fn i1193_the_start_request_schema_names_the_member() {
    let docs = docs();
    let props =
        &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"]["properties"];
    assert!(props["fetchBranches"].is_object(), "{props}");
}

#[test]
fn i1193_a_branch_named_head_is_refused_because_origin_head_names_another_branch() {
    // In the session's clone `refs/remotes/origin/HEAD` is a symbolic ref to the base branch: a fetch into it would move that branch.
    for b in ["HEAD", "refs/heads/HEAD"] {
        let e = check_fetch_branches(&names(&[b])).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "--fetch-branch {b}: HEAD is no branch the session's clone can hold as origin/HEAD"
            ),
            "{b}"
        );
    }
    // A part named HEAD below a folder is an ordinary branch.
    assert_eq!(check_fetch_branches(&names(&["feature/HEAD"])), Ok(()));
}

#[test]
fn i1193_a_branch_and_a_branch_in_its_folder_are_refused_together() {
    // git cannot hold `origin/feature` and `origin/feature/login` side by side, and no repository holds both branches.
    let e = check_fetch_branches(&names(&["feature", "feature/login"])).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--fetch-branch names feature and feature/login; a branch and a branch inside its folder cannot both be fetched"
    );
    let e = check_fetch_branches(&names(&["refs/heads/a/b/c", "a/b"])).unwrap_err();
    assert!(
        e.to_string()
            .contains("a branch and a branch inside its folder"),
        "{e}"
    );
    // A common start of the name that is no folder is no conflict.
    assert_eq!(
        check_fetch_branches(&names(&["feature", "feature-2", "features/x"])),
        Ok(())
    );
}
