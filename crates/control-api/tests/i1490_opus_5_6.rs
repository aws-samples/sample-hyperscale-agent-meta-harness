//! Issue 1490, step 2: the control plane and the two rows of Claude Opus 5.6. The rows name no tokens-per-minute quota code, because Service Quotas
//! lists no such quota for the model, so a start on it reads no quota and logs no line about one, and the model list leaves `tpmQuota` out of its
//! rows; a row with a code (Claude Opus 5.5) is read as before. A start without `providerSharing: true` is the 400 `provider-sharing-required` of
//! every model that needs provider data sharing. The pinned price table has the row of the model, from the AWS Pricing API.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, deps, request};
use control_api::cost::{pinned, round_usd};
use control_api::handler::{V1Response, handle_logged};
use control_api::quota::QuotaRead;
use harness_protocol::api::v1::ModelList;
use harness_protocol::common::Usage;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const OPUS_56: &str = "us.anthropic.claude-opus-5-6";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_CODE: &str = "L-A4430697";
const REGION: &str = "us-east-1";

/// The stand-in answers a quota above 0 for every code a row of the shipped catalog names, so any read the start or the list makes is seen.
fn every_code_answers(w: &World) {
    let mut m = BTreeMap::new();
    let cat = ham_core::models::builtin_catalog();
    for e in cat.engines() {
        for row in cat.for_engine(e).unwrap().models() {
            if let Some(c) = &row.tpm_quota_code {
                m.insert(c.clone(), QuotaRead::Value(10_000_000.0));
            }
        }
    }
    assert!(m.contains_key(OPUS_CODE), "{m:?}");
    *w.quotas.lock().unwrap() = Some(m);
}

fn reads(w: &World) -> Vec<(String, String)> {
    w.quota_reads.lock().unwrap().clone()
}

fn body(model: &str, engine: Option<&str>, sharing: Option<bool>) -> Value {
    let mut b = json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": model, "rules": []});
    if let Some(e) = engine {
        b["engine"] = json!(e);
    }
    if let Some(s) = sharing {
        b["providerSharing"] = json!(s);
    }
    b
}

async fn start(w: &World, key: &str, b: &Value) -> (V1Response, Value, Vec<String>) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let (out, logs) = handle_logged(r, &deps(w)).await;
    let v = serde_json::from_str(&out.body).unwrap_or(Value::Null);
    (out, v, logs)
}

fn about_quota(logs: &[String]) -> Vec<&String> {
    logs.iter().filter(|l| l.contains("quota")).collect()
}

#[tokio::test]
async fn i1490_a_start_on_opus_5_6_reads_no_quota_and_logs_no_quota_line() {
    for engine in [None, Some("opencode")] {
        let w = World::new();
        every_code_answers(&w);
        let (out, v, logs) = start(&w, "k-1", &body(OPUS_56, engine, Some(true))).await;
        assert_eq!(out.status, 201, "{engine:?}: {v}");
        assert_eq!(
            w.started.lock().unwrap().len(),
            1,
            "{engine:?}: the run started"
        );
        assert!(reads(&w).is_empty(), "{engine:?}: {:?}", reads(&w));
        assert!(about_quota(&logs).is_empty(), "{engine:?}: {logs:?}");
    }
    // The control: a start on Claude Opus 5.5, whose row names a code, reads its quota once and logs one line.
    let w = World::new();
    every_code_answers(&w);
    let (out, v, logs) = start(&w, "k-1", &body(OPUS, None, None)).await;
    assert_eq!(out.status, 201, "{v}");
    assert_eq!(reads(&w), [(REGION.to_string(), OPUS_CODE.to_string())]);
    assert_eq!(about_quota(&logs).len(), 1, "{logs:?}");
}

#[tokio::test]
async fn i1490_a_start_on_opus_5_6_without_the_agreement_is_400_provider_sharing_required() {
    for engine in [None, Some("opencode")] {
        for sharing in [None, Some(false)] {
            let w = World::new();
            let (out, v, _) = start(&w, "k-1", &body(OPUS_56, engine, sharing)).await;
            assert_eq!(out.status, 400, "{engine:?} {sharing:?}: {v}");
            assert_eq!(v["code"], "provider-sharing-required", "{v}");
            let message = v["message"].as_str().unwrap_or_default();
            for want in ["Claude Opus 5.6", OPUS_56, "providerSharing"] {
                assert!(message.contains(want), "{want:?} missing: {message}");
            }
            assert!(w.runs.lock().unwrap().is_empty(), "{engine:?} {sharing:?}");
            assert!(
                w.started.lock().unwrap().is_empty(),
                "{engine:?} {sharing:?}"
            );
        }
    }
}

#[tokio::test]
async fn i1490_the_model_list_leaves_the_quota_out_of_the_opus_5_6_rows() {
    let w = World::new();
    every_code_answers(&w);
    let r = request(ME, "GET", "/v1/direct/models", &[], "");
    let (out, _) = handle_logged(r, &deps(&w)).await;
    assert_eq!(out.status, 200, "{}", out.body);
    let l: ModelList = serde_json::from_str(&out.body).unwrap();
    let rows: Vec<_> = l.models.iter().filter(|r| r.id == OPUS_56).collect();
    assert_eq!(rows.len(), 2, "a row of Cline and a row of OpenCode");
    for r in &rows {
        assert_eq!(r.tpm_quota, None, "{r:?}");
    }
    // The control: the rows of Claude Opus 5.5 carry the state of their quota.
    let opus: Vec<_> = l.models.iter().filter(|r| r.id == OPUS).collect();
    assert_eq!(opus.len(), 2);
    for r in opus {
        assert!(r.tpm_quota.is_some(), "{r:?}");
    }
    let v: Value = serde_json::from_str(&out.body).unwrap();
    let raw: Vec<_> = v["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["id"] == OPUS_56)
        .collect();
    assert_eq!(raw.len(), 2);
    for row in raw {
        assert!(row.get("tpmQuota").is_none(), "{row}");
    }
}

#[test]
fn i1490_the_price_table_has_the_opus_5_6_row_from_the_pricing_api() {
    let p = pinned();
    let row = p
        .price(OPUS_56)
        .unwrap_or_else(|| panic!("{OPUS_56} has no row in cost/prices.json"));
    assert_eq!(row.model_id, OPUS_56);
    assert_eq!(
        (row.input, row.cache_write, row.cache_read, row.output),
        (4.4, 5.5, 0.22, 22.0)
    );
    assert_eq!(row.tier, None);
    assert_eq!(
        row.source,
        "AmazonBedrockFoundationModels, Claude Opus 5.6 (Amazon Bedrock Edition), USW2-MP:USW2_*_tokens_standard-Units; cacheWrite is the 5-minute TTL"
    );
    let million = Usage {
        input_tokens: 1_000_000,
        output_tokens: 1_000_000,
        cache_read_input_tokens: 1_000_000,
        cache_write_input_tokens: 1_000_000,
    };
    assert_eq!(round_usd(p.usd(OPUS_56, &million).unwrap()), 32.12);
    // The table's source names where the figures of the model came from.
    assert!(
        p.source.contains("Claude Opus 5.6") && p.source.contains("(issue 1490)"),
        "{}",
        p.source
    );
}
