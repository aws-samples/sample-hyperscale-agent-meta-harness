//! Issue 1399, the review of the start inputs: what a Run item keeps of its start is bounded, and the types of `startInputs` take a member
//! they do not know.
//!
//! A start request may weigh up to `MAX_REQUEST_BYTES` and `uploads` has no count of its own, while DynamoDB holds at most 400 KB in one item.
//! `StartInputs::of` keeps the first 50 file names (each cut at 256 bytes), those of the first 50 `readRepos` entries that fit in 256 bytes
//! and the container signals only while the whole list fits the same bounds, and counts what it left out in `omitted`. `startInputs` is a
//! member of a response (`RunSummary`), so its types carry no `deny_unknown_fields`: a later protocol that adds a member to a read repository
//! or a compute choice never stops a client from reading a summary.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{RunDetail, RunSummary, StartDirectRunRequest};
use harness_protocol::direct::{
    Attachment, ComputeMode, MAX_REQUEST_BYTES, check_request, event_body_bytes,
};
use harness_protocol::start_inputs::StartInputs;
use harness_protocol::store::RunItem;
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};

const RUN: &str = "01M9ZA0000000000000000Q401";

fn owner() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Builder/session")
}

fn request(extra: Value) -> StartDirectRunRequest {
    let mut v = json!({"prompt": "Add the report", "target": {"mode": "s3-only"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn upload(i: usize) -> Value {
    json!({"name": format!("upload-{i:06}.bin"), "size": 1, "sha256": "ab".repeat(32)})
}

/// A start with as many uploads as one request takes, less a margin: the case of the review (thousands of files, every name stored).
fn near_the_bound() -> (StartDirectRunRequest, usize) {
    let per = event_body_bytes(&serde_json::to_vec(&upload(0)).unwrap()) + 1;
    let base = event_body_bytes(&serde_json::to_vec(&request(json!({}))).unwrap());
    let n = (MAX_REQUEST_BYTES - base - 4096) / per;
    let uploads: Vec<Value> = (0..n).map(upload).collect();
    let r = request(json!({ "uploads": uploads }));
    assert!(check_request(&r).is_ok(), "the start fits in one request");
    (r, n)
}

fn item_with(inputs: &StartInputs) -> RunItem {
    let mut item: RunItem = serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": owner(), "promptSha256": "cd".repeat(32), "target": {"mode": "s3-only"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-12-16T10:00:00Z", "version": 1
    }))
    .unwrap();
    item.start_inputs = Some(inputs.clone());
    item
}

/// `<i>` in three digits, then `a` up to `len` bytes.
fn long(i: usize, len: usize) -> String {
    format!("{i:03}{}", "a".repeat(len - 3))
}

#[test]
fn d1399fix_a_start_near_the_request_bound_keeps_fifty_names_and_counts_the_rest() {
    let (r, n) = near_the_bound();
    assert!(n > 40_000, "{n} uploads");
    let inputs = StartInputs::of(&r);
    let v = serde_json::to_value(&inputs).unwrap();
    let names = v["attachments"].as_array().unwrap();
    assert_eq!(names.len(), 50);
    assert_eq!(names[0], "upload-000000.bin");
    assert_eq!(names[49], "upload-000049.bin");
    assert_eq!(
        v["omitted"]["attachments"],
        json!(n - 50),
        "{}",
        v["omitted"]
    );
    // DynamoDB holds at most 400 KB in one item; the Run item of this start stays far below it.
    let item = serde_json::to_vec(&item_with(&inputs)).unwrap().len();
    assert!(item < 16 * 1024, "the Run item holds {item} bytes");
}

#[test]
fn d1399fix_the_worst_of_every_list_stays_well_under_the_item_limit() {
    let attachments: Vec<Value> = (0..60)
        .map(|i| serde_json::to_value(Attachment::new(&long(i, 255), "x")).unwrap())
        .collect();
    let mut uploads: Vec<Value> = (0..60)
        .map(|i| json!({"name": long(100 + i, 255), "size": 1, "sha256": "ab".repeat(32)}))
        .collect();
    // A name longer than an attachment name may be is cut, never stored whole.
    uploads[0]["name"] = json!(long(999, 300));
    // Ten entries whose branch alone is longer than the bound, then sixty that fit: of the first fifty, those that fit are kept.
    let read_repos: Vec<Value> = (0..70)
        .map(|i| {
            let branch = if i < 10 {
                long(i, 300)
            } else {
                format!("b{i}")
            };
            json!({"repo": format!("cc:{}", long(i, 100)), "ref": branch})
        })
        .collect();
    let signals: Vec<String> = (0..200)
        .map(|i| format!("{} contains {}", long(i, 120), long(i, 150)))
        .collect();
    let r = request(json!({
        "attachments": attachments, "uploads": uploads, "readRepos": read_repos,
        "compute": {"mode": "instances", "containerSignals": signals}
    }));
    let inputs = StartInputs::of(&r);
    let v = serde_json::to_value(&inputs).unwrap();
    let names = v["attachments"].as_array().unwrap();
    assert_eq!(names.len(), 50);
    assert!(
        names.iter().all(|n| n.as_str().unwrap().len() <= 256),
        "{names:?}"
    );
    let reads = v["readRepos"].as_array().unwrap();
    assert_eq!(reads.len(), 40);
    assert_eq!(
        reads[0]["ref"], "b10",
        "an entry that does not fit is left out, not cut"
    );
    assert_eq!(
        v["compute"],
        json!({"mode": "instances"}),
        "the signals are kept whole or not at all"
    );
    assert_eq!(
        v["omitted"],
        json!({"attachments": 70, "readRepos": 30, "containerSignals": 200})
    );
    let stored = serde_json::to_vec(&inputs).unwrap().len();
    assert!(stored < 64 * 1024, "startInputs holds {stored} bytes");
    let mut cut = r.clone();
    cut.attachments.clear();
    cut.uploads.truncate(1);
    let only = StartInputs::of(&cut);
    assert_eq!(only.attachments.len(), 1);
    assert_eq!(only.attachments[0].len(), 256, "{}", only.attachments[0]);
}

#[test]
fn d1399fix_a_start_inside_the_bounds_keeps_everything_and_counts_nothing() {
    let uploads: Vec<Value> = (0..50).map(upload).collect();
    let signals: Vec<String> = (0..50).map(|i| format!("file-{i}.yml")).collect();
    let inputs = StartInputs::of(&request(json!({
        "uploads": uploads, "readRepos": [{"repo": "cc:hamh-e2e-data", "ref": "eval"}],
        "compute": {"mode": "instances", "containerSignals": signals}
    })));
    let v = serde_json::to_value(&inputs).unwrap();
    assert_eq!(v["attachments"].as_array().unwrap().len(), 50);
    assert_eq!(
        v["readRepos"],
        json!([{"repo": "cc:hamh-e2e-data", "ref": "eval"}])
    );
    assert_eq!(
        v["compute"]["containerSignals"].as_array().unwrap().len(),
        50
    );
    assert!(v.get("omitted").is_none(), "{v}");
}

fn later_inputs() -> Value {
    json!({
        "readRepos": [{"repo": "cc:hamh-e2e-harness", "ref": "eval", "depth": 1}],
        "attachments": ["notes.md"],
        "compute": {"mode": "instances", "containerSignals": ["default"], "machine": "large"},
        "omitted": {"attachments": 2, "skills": 1},
        "rules": ["10-tdd.md"]
    })
}

#[test]
fn d1399fix_a_summary_whose_start_inputs_carry_an_unknown_member_parses() {
    let summary = json!({
        "runId": RUN, "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-16T10:00:00Z", "ownerPrincipalArn": owner(), "startInputs": later_inputs()
    });
    let parsed: RunSummary = serde_json::from_value(summary.clone())
        .unwrap_or_else(|e| panic!("a summary of a later protocol: {e}"));
    let inputs = parsed.start_inputs.unwrap();
    assert_eq!(inputs.read_repos[0].branch.as_deref(), Some("eval"));
    assert_eq!(inputs.attachments, ["notes.md"]);
    assert_eq!(
        inputs.compute.as_ref().unwrap().mode,
        ComputeMode::Instances
    );
    let detail: RunDetail = serde_json::from_value(json!({
        "summary": summary, "objective": "Add the report", "tokensUsed": 0, "costUsd": 0.0
    }))
    .unwrap_or_else(|e| panic!("the answer of GET /v1/runs/{{id}}: {e}"));
    assert!(detail.summary.start_inputs.is_some());
    let item: RunItem = serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": owner(), "promptSha256": "cd".repeat(32), "target": {"mode": "s3-only"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-12-16T10:00:00Z", "version": 1,
        "startInputs": later_inputs()
    }))
    .unwrap_or_else(|e| panic!("a Run item of a later protocol: {e}"));
    assert!(item.start_inputs.is_some());
}

#[test]
fn d1399fix_the_contract_files_leave_the_start_input_types_open() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    for (file, defs) in [
        (
            "openapi-v1.json",
            &docs["openapi-v1.json"]["components"]["schemas"],
        ),
        ("items.schema.json", &docs["items.schema.json"]["$defs"]),
    ] {
        let mut open = vec!["StartInputs".to_string()];
        let mut seen: Vec<String> = Vec::new();
        while let Some(name) = open.pop() {
            if seen.contains(&name) {
                continue;
            }
            let schema = &defs[name.as_str()];
            assert!(schema.is_object(), "{file}: no schema {name}");
            assert_ne!(
                schema.get("additionalProperties"),
                Some(&json!(false)),
                "{file}: {name} refuses a member it does not know"
            );
            open.extend(
                refs(schema)
                    .iter()
                    .filter_map(|r| r.rsplit('/').next().map(str::to_string)),
            );
            seen.push(name);
        }
        assert!(seen.len() >= 3, "{file}: {seen:?}");
    }
}

fn refs(v: &Value) -> Vec<String> {
    match v {
        Value::Object(m) => m
            .iter()
            .flat_map(|(k, x)| match (k.as_str(), x) {
                ("$ref", Value::String(s)) => vec![s.clone()],
                _ => refs(x),
            })
            .collect(),
        Value::Array(a) => a.iter().flat_map(refs).collect(),
        _ => Vec::new(),
    }
}
