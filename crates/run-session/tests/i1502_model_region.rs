//! Issue 1502: the Region a run's model is called in. It is the one the stored request names, for every session of the run, else the row's first.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::models::Catalog;
use harness_protocol::common::Engine;
use harness_protocol::direct::s3;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use run_session::prepare::model_spec_in;
use run_session::slices::{Restore, RestoreKind, SlicePlan};
use serde_json::{Value, json};
use support::fakes::*;

const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");
const OPUS: &str = "us.anthropic.claude-opus-5-5";

/// The shipped list with a second Region on Claude Opus 5.5.
fn two_regions() -> Catalog {
    let mut v: Value = serde_json::from_str(MODELS_JSON).unwrap();
    let rows = v["models"].as_array_mut().unwrap();
    let row = rows.iter_mut().find(|m| m["id"] == OPUS).unwrap();
    row["moreRegions"] = json!([{"region": "us-west-2", "smokeRecordId": "test:west"}]);
    Catalog::parse(&v.to_string()).unwrap()
}

async fn session(mem: &Mem, n: u32) -> Result<(), String> {
    let mut op = json!({"op": "start-session", "runId": RUN, "taskToken": format!("t{n}"), "staged": staged()});
    if n > 1 {
        op["slice"] = json!(n);
        let plan = SlicePlan {
            slice: n,
            engine_s: 600,
            last: false,
            restore: Restore {
                kind: RestoreKind::Base,
                key: s3::repo_bundle_key(RUN),
                head: Some(HEAD.to_string()),
            },
            recovery: None,
            base_sha: Some(BASE.to_string()),
            sessions_before: n - 1,
            brief: None,
            secret_findings: vec![],
            secret_findings_left_out: 0,
            report_only: false,
            report_session_ok: false,
            planned_at_ms: T0,
        };
        let body = serde_json::to_vec(&plan).unwrap();
        mem.put_blob(&s3::slice_record_key(RUN, n), body);
    }
    let op: Op = serde_json::from_value(op).unwrap();
    handle(&mem.deps(), &op)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn i1502_a_run_that_names_no_region_uses_the_first_of_the_row() {
    let spec = model_spec_in(&two_regions(), Engine::CLINE, OPUS).unwrap();
    assert_eq!(spec, run_session::prepare::model_spec(OPUS).unwrap());
    assert_eq!(spec.region, "us-east-1");
}

#[tokio::test]
async fn i1502_the_named_region_stays_for_every_session_of_the_run() {
    let mem = Mem::default();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"modelRegion": "us-east-1"}),
    );
    session(&mem, 1).await.unwrap();
    session(&mem, 2).await.unwrap();
    let regions: Vec<Value> = mem
        .invocations()
        .iter()
        .map(|i| i["model"]["region"].clone())
        .collect();
    assert_eq!(regions, ["us-east-1", "us-east-1"]);
    // The shipped list has one Region in each row, so a second one is asked of the function that every session reads it with.
    let west = json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": OPUS, "modelRegion": "us-west-2"});
    let west = serde_json::from_value(west).unwrap();
    let spec = run_session::prepare::model_spec_of(&two_regions(), &west).unwrap();
    assert_eq!(spec.region, "us-west-2");
}

/// Each session reads the Region of the stored request: one that the shipped list does not offer stops the first session and a later one alike.
#[tokio::test]
async fn i1502_every_session_reads_the_region_of_the_stored_request() {
    for n in [1, 2] {
        let mem = Mem::default();
        let region = json!({"modelRegion": "eu-west-1"});
        mem.seed_with_members(RunTarget::S3Only, "Add percent_change(a, b)", MODEL, region);
        let e = session(&mem, n).await.unwrap_err();
        assert!(
            e.contains("no passing smoke record in Region \"eu-west-1\""),
            "{n}: {e}"
        );
        assert!(mem.invocations().is_empty(), "session {n} started");
    }
}

/// The session may call models in the Region of the run and in no other: a profile or a model without a record there is no route.
#[test]
fn i1502_the_session_policy_covers_the_named_region_of_the_model_and_no_other() {
    let catalog = two_regions();
    let profiles = |region: Option<&str>| {
        let mut r = json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": OPUS});
        if let Some(region) = region {
            r["modelRegion"] = json!(region);
        }
        let request = serde_json::from_value(r).unwrap();
        let mut routes = vec![run_session::prepare::model_spec_of(&catalog, &request).unwrap()];
        routes.extend(catalog.failover_of(&request));
        let refs: Vec<(&str, &str)> = routes
            .iter()
            .map(|r| (r.id.as_str(), r.region.as_str()))
            .collect();
        dispatcher::policy::bedrock_resources_for_routes(&refs).unwrap()
    };
    let has = |list: &[String], region: &str, id: &str| {
        let (head, tail) = (
            format!(":bedrock:{region}:"),
            format!(":inference-profile/{id}"),
        );
        list.iter().any(|a| a.contains(&head) && a.ends_with(&tail))
    };
    let global = "global.anthropic.claude-opus-5-5";
    let west = profiles(Some("us-west-2"));
    assert!(has(&west, "us-west-2", OPUS), "{west:?}");
    assert!(
        !west.iter().any(|a| a.contains(":bedrock:us-east-1:")),
        "no profile of another Region, for no model: {west:?}"
    );
    let plain = profiles(None);
    assert!(
        has(&plain, "us-east-1", OPUS) && has(&plain, "us-east-1", global),
        "{plain:?}"
    );
    assert!(
        !plain.iter().any(|a| a.contains(":bedrock:us-west-2:")),
        "{plain:?}"
    );
}
