//! Issue 762: the model-scored part of the risk report. The op `score-risk` runs after the bundle validator wrote the fixed report
//! (`runs/<run>/deliverable/risk.json`) and before the packager: it asks the utility model once, with a pinned system text, for a score of
//! 0 to 3 and the evidence for each judged dimension, and writes `runs/<run>/evidence/risk-model.json`. The record holds the model's answer
//! as the model's: the fixed floors, the total, the disposition and the hard stops are never the model's (the packager computes them,
//! `crates/delivery/tests/i762_risk_model_report.rs`). A failed, late or malformed answer is recorded as uncertainty, never as a 0, and the op
//! never fails. The stand-in model is the scripted client of `tests/support/fakes.rs`, which refuses what the live service refuses.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::utility::{UtilityModel, UtilityModels};
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use support::fakes::*;

const CATALOG: &str = include_str!("../../ham-core/assets/utility-models.json");
const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "2222222222222222222222222222222222222222";
const OTHER_HEAD: &str = "3333333333333333333333333333333333333333";
const POLICY_SHA: &str = "4444444444444444444444444444444444444444444444444444444444444444";
const PROMPT: &str = "Add pct(a, b) to the calculator and keep the tests green";
/// The dimensions the model judges: the parts of the change that fixed rules cannot read.
const JUDGED: [&str; 5] = [
    "blast-radius",
    "reversibility",
    "spec-ambiguity",
    "verification-gaps",
    "architectural-novelty",
];
const DIMENSIONS: [&str; 8] = [
    "diff-size",
    "blast-radius",
    "reversibility",
    "spec-ambiguity",
    "verification-gaps",
    "data-sensitivity",
    "architectural-novelty",
    "dependency-ci-infra",
];

fn risk_key() -> String {
    format!("runs/{RUN}/deliverable/risk.json")
}
fn changes_key() -> String {
    format!("runs/{RUN}/deliverable/changes.json")
}
fn record_key() -> String {
    format!("runs/{RUN}/evidence/risk-model.json")
}

/// An AWS access key id, built at run time so no key-shaped text is committed.
fn fake_key() -> String {
    ["AKIA", "Q7RZ", "W2X3", "Y4Z5", "A6B7"].concat()
}

/// The shipped catalog's row with a smoke record for risk scoring, as the maintainers add one.
fn row_with_record() -> UtilityModel {
    let mut v: Value = serde_json::from_str(CATALOG).unwrap();
    v["models"][0]["purposes"]["risk-score"] = json!({
        "smokeRecordId": "s6:fixture/smoke-utility-risk-score-fixture.json",
        "smokedAt": "2026-12-10T00:00:00Z"
    });
    UtilityModels::parse(&v.to_string())
        .expect("a row may hold a smoke record for risk scoring")
        .default_model()
        .clone()
}

/// The fixed report the bundle validator writes: the eight floors, a hard stop, the model switch of the base commit's policy and the
/// redacted excerpt of the added lines the model reads.
fn fixed_report(head: &str, model: &str, lines: &[&str]) -> Value {
    let floors = [0u8, 0, 0, 2, 2, 0, 0, 0];
    let dims: Vec<Value> = DIMENSIONS
        .iter()
        .zip(floors)
        .map(|(id, f)| json!({"id": id, "floor": f, "weight": 1, "weighted": f, "anchors": ["a", "b", "c", "d"], "signals": {}}))
        .collect();
    json!({
        "schemaVersion": 1, "runId": RUN, "base": {"kind": "commit", "sha": BASE}, "headSha": head,
        "policy": {"source": "base-commit", "path": ".ham/policy/pr-risk.toml", "sha256": POLICY_SHA},
        "evaluator": "delivery-risk/1", "advisory": true, "dimensions": dims,
        "hardStops": [{"rule": "path", "path": "src/calc.py", "evidence": "`src/**` matches"}], "hardStopsOmitted": 0,
        "total": 4, "thresholds": {"agentDraft": 6, "humanLed": 11}, "disposition": "human-led",
        "verification": {"testReportRead": false, "status": null, "observed": [], "agentReported": []}, "unread": [],
        "modelScoring": model,
        "modelInput": {"files": [{"path": "src/calc.py", "lines": lines}], "cut": false}
    })
}

fn put_report(mem: &Mem, head: &str, model: &str, lines: &[&str]) {
    mem.put_blob(
        &risk_key(),
        serde_json::to_vec(&fixed_report(head, model, lines)).unwrap(),
    );
}

/// A run with its prompt, the fixed report of `head`, its change record and a stand-in model that answers `answers`.
fn world(head: &str, model: &str, answers: Vec<Scripted>) -> (Mem, Arc<ScriptedUtilityClient>) {
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, PROMPT, MODEL);
    let client = mem.enable_naming_with(answers, quick_budget());
    *mem.0.utility_cfg.lock().unwrap() = Some(row_with_record());
    put_report(
        &mem,
        head,
        model,
        &[
            "def pct(a, b):",
            "    return (b - a) / a * 100  # TODO zero",
        ],
    );
    let changes = json!({"schemaVersion": 1, "runId": RUN, "headSha": head, "base": {"kind": "commit", "sha": BASE},
        "total": 1, "omitted": 0, "files": [{"path": "src/calc.py", "status": "M"}]});
    mem.put_blob(&changes_key(), serde_json::to_vec(&changes).unwrap());
    (mem, client)
}

async fn score(mem: &Mem) -> Value {
    score_op(mem, json!({"op": "score-risk", "runId": RUN})).await
}

async fn score_op(mem: &Mem, op: Value) -> Value {
    let op: Op = serde_json::from_value(op).expect("score-risk is an op");
    handle(&mem.deps(), &op).await.expect("the op never fails")
}

fn record(mem: &Mem) -> Value {
    serde_json::from_slice(&mem.blob(&record_key()).expect("the model record")).unwrap()
}

fn dim<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["dimensions"]
        .as_array()
        .unwrap_or_else(|| panic!("no dimensions: {v:#}"))
        .iter()
        .find(|d| d["id"] == id)
        .unwrap_or_else(|| panic!("no dimension {id}: {v:#}"))
}

fn answer(dims: Value) -> Scripted {
    Scripted::Text(json!({ "dimensions": dims }).to_string())
}

fn good_answer() -> Scripted {
    answer(json!([
        {"id": "spec-ambiguity", "score": 2, "evidence": ["The request does not say what pct(0, b) returns."], "paths": ["src/calc.py"]},
        {"id": "verification-gaps", "score": 3, "evidence": ["pct is added with no test."], "paths": ["src/calc.py"]},
        {"id": "architectural-novelty", "score": 0, "evidence": ["One function in an existing module."], "paths": ["src/calc.py"]},
        {"id": "blast-radius", "score": 1, "evidence": ["Only the calculator module changes."], "paths": ["src/calc.py"]},
        {"id": "reversibility", "score": 0, "evidence": ["A pure function; reverting the commit undoes it."], "paths": ["src/calc.py"]}
    ]))
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn is_hex64(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn ids(v: &Value) -> Vec<String> {
    v["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn i762_the_record_is_bound_to_base_head_policy_prompt_model_and_evaluator() {
    let (mem, client) = world(HEAD, "on", vec![good_answer()]);
    let out = score(&mem).await;
    assert_eq!(out["scored"], "scored", "{out}");
    let v = record(&mem);
    assert_eq!(v["schemaVersion"], 1, "{v:#}");
    assert_eq!(v["runId"], RUN);
    assert_eq!(v["base"], json!({"kind": "commit", "sha": BASE}));
    assert_eq!(v["headSha"], HEAD);
    assert_eq!(v["policySha256"], POLICY_SHA);
    assert_eq!(v["fixedEvaluator"], "delivery-risk/1");
    assert!(
        v["evaluator"]
            .as_str()
            .is_some_and(|e| e.starts_with("risk-model/")),
        "{v:#}"
    );
    assert_eq!(v["advisory"], true);
    assert_eq!(v["state"], "scored");
    // The pinned prompt: its SHA-256 is that of the system text the request carried; the answer schema has its own.
    let sent = client.requests();
    assert_eq!(sent.len(), 1, "one call");
    let system = sent[0].body["system"][0]["text"].as_str().unwrap();
    assert_eq!(v["prompt"]["sha256"], sha256(system), "{v:#}");
    assert!(is_hex64(&v["answerSchemaSha256"]), "{v:#}");
    // The model configuration.
    let model = row_with_record();
    assert_eq!(v["model"]["id"], model.id.as_str());
    assert_eq!(v["model"]["region"], model.region.as_str());
    assert_eq!(sent[0].route, model.id);
    assert_eq!(
        v["model"]["maxTokens"],
        sent[0].body["inferenceConfig"]["maxTokens"]
    );
    assert_eq!(v["judged"], json!(JUDGED));
    assert_eq!(ids(&v), JUDGED, "one entry per judged dimension, no other");
    // The model's answer, as the model's.
    for (id, s) in [
        ("spec-ambiguity", 2),
        ("verification-gaps", 3),
        ("architectural-novelty", 0),
        ("blast-radius", 1),
        ("reversibility", 0),
    ] {
        let d = dim(&v, id);
        assert_eq!(d["score"], s, "{d}");
        assert_eq!(d["uncertain"], false, "{d}");
        assert!(!d["evidence"].as_array().unwrap().is_empty(), "{d}");
    }
    // One JSON line, with no word of the prompt or of the change.
    let logs = mem.0.name_logs.lock().unwrap().clone();
    let line = logs
        .iter()
        .find(|l| l.contains("score-risk"))
        .expect("a log line");
    assert!(
        !line.contains("pct") && !line.contains("calculator"),
        "{line}"
    );
}

#[tokio::test]
async fn i762_the_request_holds_no_secret_no_worker_credential_and_no_self_report() {
    let key = fake_key();
    let (mem, client) = world(HEAD, "on", vec![good_answer()]);
    // The added lines and the prompt hold an access key id; the agent's own message holds a marker the request must not carry.
    let line = format!("AWS_KEY = \"{key}\"");
    put_report(&mem, HEAD, "on", &["def pct(a, b):", line.as_str()]);
    mem.seed(
        RunTarget::S3Only,
        &format!("{PROMPT} with key {key}"),
        MODEL,
    );
    mem.put_blob(
        &format!("runs/{RUN}/evidence/direct.json"),
        serde_json::to_vec(&json!({"clineMessage": "SELF-REPORT-MARKER everything passes"}))
            .unwrap(),
    );
    let out = score(&mem).await;
    assert_eq!(out["scored"], "scored", "{out}");
    let sent = client.requests();
    assert_eq!(sent.len(), 1);
    let body = sent[0].body.to_string();
    assert!(!body.contains(&key), "the key reached the model: {body}");
    assert!(!body.contains("SELF-REPORT-MARKER"), "{body}");
    assert!(body.contains("pct"), "the change is in the request: {body}");
    assert!(
        mem.0.minted.lock().unwrap().is_empty(),
        "no worker credential was minted"
    );
    assert_eq!(
        sent[0].body["inferenceConfig"]["stopSequences"],
        json!(["</scores>"])
    );
    assert!(client.rejections().is_empty(), "{:?}", client.rejections());
    let stored = String::from_utf8(mem.blob(&record_key()).unwrap()).unwrap();
    assert!(!stored.contains(&key), "{stored}");
}

#[tokio::test]
async fn i762_a_missing_malformed_out_of_range_or_unsupported_answer_is_uncertainty_never_zero() {
    let (mem, _) = world(
        HEAD,
        "on",
        vec![answer(json!([
            {"id": "spec-ambiguity", "score": 7, "evidence": ["out of range"], "paths": ["src/calc.py"]},
            {"id": "verification-gaps", "score": "two", "evidence": ["not a number"], "paths": ["src/calc.py"]},
            {"id": "blast-radius", "score": 1, "evidence": [], "paths": ["src/calc.py"]},
            {"id": "reversibility", "score": 0, "evidence": ["drops a table"], "paths": ["db/migrate/001.sql"]}
        ]))],
    );
    let out = score(&mem).await;
    assert_eq!(out["scored"], "scored", "{out}");
    let v = record(&mem);
    // Out of range, not a number, and left out (architectural-novelty): no score is made up, and each is uncertain.
    for id in [
        "spec-ambiguity",
        "verification-gaps",
        "architectural-novelty",
    ] {
        let d = dim(&v, id);
        assert!(d["score"].is_null(), "no score is made up: {d}");
        assert_eq!(d["uncertain"], true, "{d}");
    }
    // A score with no evidence, and evidence that names a path the change does not hold, are unsupported: uncertain, never a fact.
    for id in ["blast-radius", "reversibility"] {
        assert_eq!(dim(&v, id)["uncertain"], true, "{v:#}");
        assert_eq!(dim(&v, id)["supported"], false, "{v:#}");
    }
    assert_eq!(v["uncertainFloor"], 1, "{v:#}");
    for d in v["dimensions"].as_array().unwrap() {
        if d["uncertain"] == true {
            assert!(d["why"].as_str().is_some_and(|w| !w.is_empty()), "{d}");
        }
    }
}

#[tokio::test]
async fn i762_a_reply_that_is_not_json_is_uncertainty_for_every_judged_dimension() {
    let (mem, _) = world(
        HEAD,
        "on",
        vec![Scripted::Text("It all looks fine to me.".into())],
    );
    let out = score(&mem).await;
    assert_eq!(out["scored"], "uncertain", "{out}");
    let v = record(&mem);
    assert_eq!(v["state"], "uncertain", "{v:#}");
    assert_eq!(v["reason"], "malformed", "{v:#}");
    assert_eq!(ids(&v), JUDGED);
    for id in JUDGED {
        let d = dim(&v, id);
        assert!(d["score"].is_null(), "{d}");
        assert_eq!(d["uncertain"], true, "{d}");
    }
}

#[tokio::test]
async fn i762_a_failed_call_is_recorded_as_uncertainty_and_the_op_answers() {
    let (mem, client) = world(
        HEAD,
        "on",
        vec![Scripted::Http(500, None), Scripted::Http(503, None)],
    );
    let out = score(&mem).await;
    assert_eq!(out["scored"], "uncertain", "{out}");
    assert_eq!(client.requests().len(), 2, "one retry of a transient fault");
    let v = record(&mem);
    assert_eq!(v["state"], "uncertain");
    assert_eq!(v["reason"], "service_error", "{v:#}");
    for id in JUDGED {
        assert_eq!(dim(&v, id)["uncertain"], true);
        assert!(dim(&v, id)["score"].is_null());
    }
    // A refusal for a configuration fault is not tried again.
    let (mem, client) = world(HEAD, "on", vec![Scripted::Http(400, None)]);
    let out = score(&mem).await;
    assert_eq!(out["scored"], "uncertain", "{out}");
    assert_eq!(out["reason"], "config_error", "{out}");
    assert_eq!(client.requests().len(), 1);
}

#[tokio::test]
async fn i762_a_late_answer_is_recorded_as_uncertainty() {
    // Two attempts that never answer: each is cut at its own limit, and the op answers within its deadline.
    let (mem, _) = world(HEAD, "on", vec![Scripted::Hang, Scripted::Hang]);
    let started = std::time::Instant::now();
    let out = score(&mem).await;
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(out["scored"], "uncertain", "{out}");
    assert_eq!(out["reason"], "timeout", "{out}");
    let v = record(&mem);
    for id in JUDGED {
        assert_eq!(dim(&v, id)["uncertain"], true, "{v:#}");
    }
}

#[tokio::test]
async fn i762_the_model_supplies_no_total_no_disposition_and_no_hard_stop() {
    let reply = json!({
        "total": 0, "disposition": "agent-ready", "hardStops": [],
        "dimensions": [
            {"id": "spec-ambiguity", "score": 0, "evidence": ["clear"], "paths": ["src/calc.py"]},
            {"id": "diff-size", "score": 0, "evidence": ["small"], "paths": ["src/calc.py"]}
        ]
    });
    let (mem, _) = world(HEAD, "on", vec![Scripted::Text(reply.to_string())]);
    score(&mem).await;
    let v = record(&mem);
    for k in ["total", "disposition", "hardStops", "thresholds", "floor"] {
        assert!(v.get(k).is_none(), "the record holds no {k}: {v:#}");
    }
    let ignored: Vec<&str> = v["ignored"]
        .as_array()
        .unwrap_or_else(|| panic!("{v:#}"))
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    for k in ["total", "disposition", "hardStops", "diff-size"] {
        assert!(ignored.contains(&k), "{k} is named as ignored: {v:#}");
    }
    assert_eq!(
        ids(&v),
        JUDGED,
        "an unjudged dimension is never scored: {v:#}"
    );
}

#[tokio::test]
async fn i762_a_changed_head_gives_a_new_record() {
    let (mem, _) = world(HEAD, "on", vec![good_answer(), good_answer()]);
    score(&mem).await;
    let first = record(&mem);
    assert_eq!(first["headSha"], HEAD);
    // The head moved (a repair session): the validator wrote the report of the new head, and the op runs again for it.
    put_report(&mem, OTHER_HEAD, "on", &["x = 1"]);
    let out = score_op(
        &mem,
        json!({"op": "score-risk", "runId": RUN, "headSha": OTHER_HEAD}),
    )
    .await;
    assert_eq!(out["scored"], "scored", "{out}");
    let second = record(&mem);
    assert_eq!(second["headSha"], OTHER_HEAD);
    assert_ne!(first, second);
}

#[tokio::test]
async fn i762_the_switch_off_a_model_without_its_record_or_no_fixed_report_make_no_call() {
    // The base commit's policy says `model = "off"`: no call and no record.
    let (mem, client) = world(HEAD, "off", vec![]);
    let out = score(&mem).await;
    assert_eq!(out["scored"], "off", "{out}");
    assert_eq!(out["reason"], "policy_off", "{out}");
    assert!(client.requests().is_empty());
    assert!(mem.blob(&record_key()).is_none());
    // The shipped catalog's row holds no smoke record for risk scoring: the purpose is not served (root invariant 6).
    let (mem, client) = world(HEAD, "on", vec![]);
    *mem.0.utility_cfg.lock().unwrap() = Some(UtilityModels::builtin().default_model().clone());
    let out = score(&mem).await;
    assert_eq!(out["scored"], "off", "{out}");
    assert_eq!(out["reason"], "no_smoke_record", "{out}");
    assert!(client.requests().is_empty());
    // No utility model at all.
    let (mem, client) = world(HEAD, "on", vec![]);
    *mem.0.utility_cfg.lock().unwrap() = None;
    assert_eq!(score(&mem).await["scored"], "off");
    assert!(client.requests().is_empty());
    // No fixed report (the policy said `report = "off"`, or the write was refused): nothing to judge.
    let (mem, client) = world(HEAD, "on", vec![]);
    mem.remove_blob(&risk_key());
    let out = score(&mem).await;
    assert_eq!(out["scored"], "skipped", "{out}");
    assert_eq!(out["reason"], "no_report", "{out}");
    assert!(client.requests().is_empty());
    // A report of another head than the one the machine delivers.
    let (mem, client) = world(HEAD, "on", vec![]);
    let out = score_op(
        &mem,
        json!({"op": "score-risk", "runId": RUN, "headSha": OTHER_HEAD}),
    )
    .await;
    assert_eq!(out["scored"], "skipped", "{out}");
    assert_eq!(out["reason"], "head_mismatch", "{out}");
    assert!(client.requests().is_empty());
    assert!(mem.blob(&record_key()).is_none());
}

/// The record the real op writes is the file the packager's test reads (`crates/delivery/tests/fixtures/i762-risk-model-record.json`): the
/// two halves of the model part are held to one wire shape. The binding members (base, head, policy SHA-256, fixed rules) are the
/// placeholders the delivery test replaces with its own repository's. Regenerate with `UPDATE_GOLDEN=1`.
#[tokio::test]
async fn i762_the_record_the_op_writes_is_the_one_the_packager_reads() {
    let (mem, _) = world(HEAD, "on", vec![good_answer()]);
    score(&mem).await;
    let v = record(&mem);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../delivery/tests/fixtures/i762-risk-model-record.json"
    );
    let text = format!("{}\n", serde_json::to_string_pretty(&v).unwrap());
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(path, &text).unwrap();
    }
    let golden = std::fs::read_to_string(path).unwrap_or_default();
    assert_eq!(
        text, golden,
        "the record changed: run with UPDATE_GOLDEN=1 and review the packager's test"
    );
}
