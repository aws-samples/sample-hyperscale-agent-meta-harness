//! Issue 1082 (protocol 1.71.0): repositories a run reads besides its own.
//!
//! One thing changed on the wire: the start request takes the member `readRepos`, a list of `{"repo": "cc:<name>", "ref": "<branch>"}`
//! (`ref` optional). Empty (the default) is left out, so a request without it is byte for byte the request of 1.70.0.
//! [`check_read_repos`] is the one check of `ham`, control-api, the repo-gateway and agentd.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{ReadRepo, check_read_repos, read_branch};
use harness_protocol::store::s3;
use harness_protocol::target::RepoTarget;
use serde_json::{Value, json};

const AS_1_70_0: &str = "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}";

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

fn read(repo: &str, branch: Option<&str>) -> ReadRepo {
    ReadRepo {
        repo: repo.parse().unwrap(),
        branch: branch.map(str::to_string),
    }
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1082_the_protocol_is_1_84_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.84.0");
    let docs = docs();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.84.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.84.0");
}

#[test]
fn i1082_a_request_without_the_member_is_the_request_of_1_70_0() {
    let default = start(json!({})).unwrap();
    assert!(default.read_repos.is_empty());
    assert_eq!(serde_json::to_string(&default).unwrap(), AS_1_70_0);
}

#[test]
fn i1082_the_member_goes_in_and_comes_out_as_the_last_member_of_the_request() {
    let r =
        start(json!({"readRepos": [{"repo": "cc:product", "ref": "main"}, {"repo": "cc:notes"}]}))
            .unwrap();
    assert_eq!(
        r.read_repos,
        vec![read("cc:product", Some("main")), read("cc:notes", None)]
    );
    let text = serde_json::to_string(&r).unwrap();
    assert_eq!(
        text,
        format!(
            "{},\"readRepos\":[{{\"repo\":\"cc:product\",\"ref\":\"main\"}},{{\"repo\":\"cc:notes\"}}]}}",
            &AS_1_70_0[..AS_1_70_0.len() - 1]
        )
    );
    let again: StartDirectRunRequest = serde_json::from_str(&text).unwrap();
    assert_eq!(again, r);
}

#[test]
fn i1082_an_item_with_a_member_it_does_not_know_is_refused() {
    assert!(start(json!({"readRepos": [{"repo": "cc:product", "path": "src"}]})).is_err());
    assert!(start(json!({"readRepos": [{"ref": "main"}]})).is_err());
}

#[test]
fn i1082_codecommit_repositories_with_branches_pass_the_check() {
    let items = vec![
        read("cc:product", None),
        read("cc:notes", Some("main")),
        read("cc:tools", Some("refs/heads/release/5.47")),
        read("cc:Product_2.x-y", Some("feature/a-b_c.d")),
    ];
    assert_eq!(check_read_repos(&items), Ok(()));
    assert_eq!(check_read_repos(&[]), Ok(()));
}

#[test]
fn i1082_a_repository_of_another_host_is_refused_with_words() {
    let e = check_read_repos(&[read("gh:octo/repo", None)]).unwrap_err();
    assert_eq!(
        e.to_string(),
        "--read takes a CodeCommit repository (cc:<name>); gh:octo/repo is not one"
    );
    let e = check_read_repos(&[read("gl:group/project", None)]).unwrap_err();
    assert!(e.to_string().contains("gl:group/project is not one"), "{e}");
}

#[test]
fn i1082_a_name_that_starts_with_a_dot_is_refused() {
    // `.` and `..` are no CodeCommit name at all: a request cannot hold them. The check refuses them all the same.
    assert!("cc:.".parse::<RepoTarget>().is_err());
    assert!("cc:..".parse::<RepoTarget>().is_err());
    for name in [".", "..", ".hidden"] {
        let item = ReadRepo {
            repo: RepoTarget::CodeCommit {
                name: name.to_string(),
            },
            branch: None,
        };
        let e = check_read_repos(&[item]).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("--read cc:{name}: a repository name here may not start with a dot"),
            "{name}"
        );
    }
}

#[test]
fn i1082_a_repository_named_twice_is_refused_even_with_two_branches() {
    let e = check_read_repos(&[
        read("cc:product", Some("main")),
        read("cc:product", Some("dev")),
    ])
    .unwrap_err();
    assert_eq!(
        e.to_string(),
        "--read names cc:product twice; a run reads each repository once"
    );
}

#[test]
fn i1082_a_ref_that_is_no_branch_name_is_refused() {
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
        "a|b",
        "a~1",
        "a^",
        "a:b",
        "a@{1}",
    ] {
        let e = check_read_repos(&[read("cc:product", Some(b))]).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("--read cc:product@{b}: {b:?} is not a branch name"),
            "{b}"
        );
    }
}

#[test]
fn i1082_read_branch_gives_the_full_ref_of_a_branch() {
    assert_eq!(read_branch("main").as_deref(), Some("refs/heads/main"));
    assert_eq!(
        read_branch("refs/heads/main").as_deref(),
        Some("refs/heads/main")
    );
    assert_eq!(
        read_branch("release/5.47").as_deref(),
        Some("refs/heads/release/5.47")
    );
    assert_eq!(read_branch("refs/remotes/x"), None);
    assert_eq!(read_branch("a..b"), None);
}

#[test]
fn i1082_each_copy_has_its_own_key_under_the_runs_input_prefix() {
    assert_eq!(
        s3::read_bundle_key("01K6A0000000000000000000S7", "product"),
        "runs/01K6A0000000000000000000S7/input/read/product.bundle"
    );
    assert!(
        s3::read_bundle_key("01K6A0000000000000000000S7", "product")
            .starts_with(&s3::input_prefix("01K6A0000000000000000000S7"))
    );
}

#[test]
fn i1082_the_start_request_schema_names_the_member() {
    let docs = docs();
    let text = docs["openapi-v1.json"].to_string();
    assert!(
        text.contains("\"readRepos\""),
        "openapi-v1.json has no readRepos"
    );
}
