//! Issue 1111 (protocol 1.75.0): the session summary names the run's base beside the commit it counts its changed files from.
//!
//! `DirectGit.baseSha` is the commit the summary measures from. When the harness made its own commit on the run's base before the first
//! prompt (the DOX starter, or the commit that takes a follow-up's earlier records out of the work tree), that commit is `baseSha`, and
//! `DirectGit.runBaseSha` names the run's base: the commit the pull request and `EVIDENCE.md` call Base. `filesChanged` counts the range
//! `baseSha..headSha`. In a summary of a run whose base is its measured commit, the git block has no such member and is byte for byte the
//! git block of 1.74.0. The whole summary is not always so: 1.75.0 also gives a round of `goalRounds` its `changedFiles` (issue 1110).

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::DirectGit;
use serde_json::{Value, json};

const BASE: &str = "521813dd0000000000000000000000000000aaaa";
const MEASURED: &str = "69f388910000000000000000000000000000bbbb";
const HEAD: &str = "efef695e0000000000000000000000000000cccc";

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

fn block(extra: Value) -> Value {
    let mut v = json!({
        "baseSha": MEASURED,
        "headSha": HEAD,
        "committedByHarness": false,
        "filesChanged": 11,
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

#[test]
fn i1111_the_protocol_is_1_84_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.84.0");
    let d = docs();
    assert_eq!(d["openapi-v1.json"]["info"]["version"], "1.84.0");
    assert_eq!(d["openapi-internal.json"]["info"]["version"], "1.84.0");
}

#[test]
fn i1111_a_git_block_with_the_runs_base_keeps_it() {
    let v = block(json!({"runBaseSha": BASE}));
    let git: DirectGit = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&git).unwrap(), v);
}

#[test]
fn i1111_a_git_block_without_it_is_the_block_of_1_74_0() {
    let v = block(json!({}));
    let git: DirectGit = serde_json::from_value(v.clone()).unwrap();
    let back = serde_json::to_value(&git).unwrap();
    assert_eq!(back, v);
    assert!(back.get("runBaseSha").is_none());
}

#[test]
fn i1111_the_runtime_schema_describes_the_runs_base() {
    let d = docs();
    let git = &d["runtime.schema.json"]["$defs"]["DirectGit"]["properties"];
    let text = git["runBaseSha"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(text.contains("baseSha..headSha"), "{git}");
    assert!(text.contains("EVIDENCE.md"), "{text}");
}
