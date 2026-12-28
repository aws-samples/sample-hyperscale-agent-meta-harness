//! Issue 1212: the stage reads the tokens-per-minute quota of a run's model in its own account, at run time, before it creates the run.
//!
//! The three routes that start a run (`POST /v1/direct/runs`, `POST /v1/runs/{runId}/retry` and `POST /v1/runs/{runId}/resume`) end in one function, which
//! reads the quota (Service Quotas, service code `bedrock`, the code of the model's row in `engine/catalog/models.json`, the row's Region) where the start would
//! create the run. A value of 0 is a 422 `model-quota-zero` whose message names the model, the code, the account and the Region, and only the idempotency
//! claim is written. Any other outcome lets the run start and logs one line; a stand-in that reads no quota ("not asked") logs none. Nothing is kept between
//! requests, so a quota raised between two starts lets the second start. `GET /v1/direct/models` carries the state of each row (`tpmQuota`).
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones. The account is the one
//! its `Deps` name.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use control_api::handler::{V1Response, handle_logged};
use control_api::quota::{MODEL_QUOTA_ZERO, QuotaRead, READ_BOUND};
use harness_protocol::api::v1::{ModelList, ModelRow, QuotaState};
use harness_protocol::goal::ResumeMode;
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const GLM: &str = "us.zai.glm-5.3";
const GLM_CODE: &str = "L-4A544964";
const SONNET_CODE: &str = "L-31AB82D0";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_CODE: &str = "L-A4430697";
const REGION: &str = "us-east-1";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";

fn account(w: &World) -> String {
    deps(w).account
}

/// The stand-in answers `answers` for the codes it names and "not asked" for every other.
fn quotas(w: &World, answers: &[(&str, QuotaRead)]) {
    *w.quotas.lock().unwrap() = Some(
        answers
            .iter()
            .map(|(c, a)| ((*c).to_string(), a.clone()))
            .collect::<BTreeMap<_, _>>(),
    );
}

fn reads(w: &World) -> Vec<(String, String)> {
    w.quota_reads.lock().unwrap().clone()
}

fn body(model: &str) -> Value {
    json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": model, "rules": []})
}

async fn post(w: &World, path: &str, key: &str, body: &str) -> (V1Response, Value, Vec<String>) {
    let mut r = request(ME, "POST", path, &[], body);
    r.headers.insert("idempotency-key".into(), key.into());
    let (out, logs) = handle_logged(r, &deps(w)).await;
    let v = serde_json::from_str(&out.body).unwrap_or(Value::Null);
    (out, v, logs)
}

async fn start(w: &World, key: &str, model: &str) -> (V1Response, Value, Vec<String>) {
    post(w, "/v1/direct/runs", key, &body(model).to_string()).await
}

fn about_quota(logs: &[String]) -> Vec<&String> {
    logs.iter().filter(|l| l.contains("quota")).collect()
}

fn assert_zero_refusal(w: &World, out: &V1Response, v: &Value) {
    assert_eq!(out.status, 422, "{v}");
    assert_eq!(v["code"], json!(MODEL_QUOTA_ZERO), "{v}");
    assert_eq!(MODEL_QUOTA_ZERO, "model-quota-zero");
    let m = v["message"].as_str().unwrap_or_default();
    for word in [
        "GLM 5.3",
        GLM,
        GLM_CODE,
        account(w).as_str(),
        REGION,
        "throttled",
        "was not started",
        "Service Quotas",
        "another model",
    ] {
        assert!(m.contains(word), "the message names {word:?}: {m}");
    }
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

async fn list(w: &World) -> (u16, String) {
    let r = request(ME, "GET", "/v1/direct/models", &[], "");
    let (out, _) = handle_logged(r, &deps(w)).await;
    (out.status, out.body)
}

fn rows_of<'a>(l: &'a ModelList, id: &str) -> Vec<&'a ModelRow> {
    l.models.iter().filter(|r| r.id == id).collect()
}

#[tokio::test]
async fn i1212_a_zero_quota_refuses_the_start_with_a_422_and_only_the_claim_is_written() {
    let w = World::new();
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(0.0))]);
    let (out, v, logs) = start(&w, "k-1", GLM).await;
    assert_zero_refusal(&w, &out, &v);
    assert_eq!(
        reads(&w),
        [(REGION.to_string(), GLM_CODE.to_string())],
        "one read, of the row's code in the row's Region"
    );
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no request was stored");
    assert_eq!(
        w.idem.lock().unwrap().len(),
        1,
        "only the claim of the key was written"
    );
    assert_eq!(
        w.count("deploy_lock"),
        0,
        "the start is refused before the deploy lock is read"
    );
    assert_eq!(logs.len(), 1, "one line for the refusal: {logs:?}");
    assert!(
        logs[0].contains(GLM_CODE) && logs[0].contains(GLM) && logs[0].contains("is 0"),
        "{logs:?}"
    );
}

#[tokio::test]
async fn i1212_a_quota_above_zero_or_one_that_was_not_read_starts_the_run_and_logs_one_line() {
    let cases = [
        (QuotaRead::Value(10_000_000.0), "10000000"),
        (
            QuotaRead::Unread("Service Quotas refused the read (AccessDeniedException)".into()),
            "AccessDeniedException",
        ),
        (
            QuotaRead::Unread("Service Quotas asked to slow down (too many requests at once); wait a minute, then try again".into()),
            "Service Quotas asked to slow down",
        ),
        (
            QuotaRead::Unread(
                "Service Quotas did not return the quota: it holds no such quota code, or the quota's applied value is not available (NoSuchResourceException)"
                    .into(),
            ),
            "NoSuchResourceException",
        ),
    ];
    for (answer, word) in cases {
        let w = World::new();
        quotas(&w, &[(GLM_CODE, answer.clone())]);
        let (out, v, logs) = start(&w, "k-1", GLM).await;
        assert_eq!(out.status, 201, "{answer:?}: {v}");
        assert_eq!(
            w.started.lock().unwrap().len(),
            1,
            "{answer:?}: the run started"
        );
        let about = about_quota(&logs);
        assert_eq!(
            about.len(),
            1,
            "{answer:?}: one line about the quota: {logs:?}"
        );
        assert!(
            about[0].contains(GLM_CODE)
                && about[0].contains(word)
                && about[0].contains(&account(&w)),
            "{answer:?}: {logs:?}"
        );
    }
}

#[tokio::test]
async fn i1212_a_stand_in_that_reads_no_quota_starts_the_run_and_logs_nothing_about_it() {
    let w = World::new();
    let (out, v, logs) = start(&w, "k-1", GLM).await;
    assert_eq!(out.status, 201, "{v}");
    assert!(about_quota(&logs).is_empty(), "{logs:?}");
    // A model whose code the stand-in has no answer for is not asked either.
    let w = World::new();
    quotas(&w, &[(OPUS_CODE, QuotaRead::Value(0.0))]);
    let (out, v, logs) = start(&w, "k-1", SONNET).await;
    assert_eq!(out.status, 201, "{v}");
    assert!(about_quota(&logs).is_empty(), "{logs:?}");
    assert!(reads(&w).is_empty(), "{:?}", reads(&w));
}

#[tokio::test]
async fn i1212_a_quota_raised_after_a_refusal_lets_the_same_start_create_the_run() {
    let w = World::new();
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(0.0))]);
    let (out, v, _) = start(&w, "k-1", GLM).await;
    assert_zero_refusal(&w, &out, &v);
    // The account owner raised the quota: the same request with the same key is read again, and starts.
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(10_000_000.0))]);
    let (out, v, _) = start(&w, "k-1", GLM).await;
    assert_eq!(out.status, 201, "{v}");
    assert_eq!(reads(&w).len(), 2, "the second start read the quota again");
    let run = v["runId"].as_str().unwrap().to_string();
    // A repeat of the start whose run exists returns that run without another read, whatever the quota says now.
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(0.0))]);
    let (out, v, _) = start(&w, "k-1", GLM).await;
    assert_eq!(out.status, 201, "{v}");
    assert_eq!(v["runId"], json!(run));
    assert_eq!(
        reads(&w).len(),
        2,
        "a repeat of a created run reads no quota"
    );
}

#[tokio::test]
async fn i1212_a_retry_and_a_resume_on_a_model_whose_quota_is_zero_are_refused_too() {
    let w = World::new();
    let (out, v, _) = start(&w, "k-blocked", GLM).await;
    assert_eq!(out.status, 201, "{v}");
    let blocked = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&blocked).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    let (out, v, _) = start(&w, "k-paused", GLM).await;
    assert_eq!(out.status, 201, "{v}");
    let paused = v["runId"].as_str().unwrap().to_string();
    {
        let mut runs = w.runs.lock().unwrap();
        let run = runs.get_mut(&paused).unwrap();
        run.status = serde_json::from_value(json!("paused")).unwrap();
        run.resume_mode = Some(ResumeMode::FollowUp);
    }
    w.put_object(&s3::verified_bundle_key(&paused), bundle(HEAD, &paused));
    let before = w.runs.lock().unwrap().len();
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(0.0))]);
    let (out, v, _) = post(&w, &format!("/v1/runs/{blocked}/retry"), "k-retry", "{}").await;
    assert_zero_refusal(&w, &out, &v);
    let (out, v, _) = post(&w, &format!("/v1/runs/{paused}/resume"), "k-resume", "{}").await;
    assert_zero_refusal(&w, &out, &v);
    assert_eq!(w.runs.lock().unwrap().len(), before, "no run was created");
    // Raised: the same retry and resume start their runs.
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(10_000_000.0))]);
    let (out, v, _) = post(&w, &format!("/v1/runs/{blocked}/retry"), "k-retry", "{}").await;
    assert_eq!(out.status, 201, "{v}");
    let (out, v, _) = post(&w, &format!("/v1/runs/{paused}/resume"), "k-resume", "{}").await;
    assert_eq!(out.status, 201, "{v}");
    assert_eq!(w.runs.lock().unwrap().len(), before + 2);
}

#[tokio::test]
async fn i1212_a_read_that_does_not_answer_within_the_bound_is_unread() {
    assert_eq!(READ_BOUND, Duration::from_secs(2), "the bound of one read");
    let w = World::new();
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(0.0))]);
    w.quota_hangs.store(true, Ordering::SeqCst);
    let started = Instant::now();
    let q = control_api::quota::read(
        &&w,
        &account(&w),
        REGION,
        GLM_CODE,
        Duration::from_millis(50),
    )
    .await
    .expect("a read that was asked has a state");
    assert_eq!(q.state, QuotaState::Unread, "{q:?}");
    assert_eq!(q.value, None);
    assert!(
        q.reason
            .as_deref()
            .unwrap_or_default()
            .contains("no answer"),
        "{q:?}"
    );
    assert_eq!((q.code.as_str(), q.region.as_str()), (GLM_CODE, REGION));
    assert_eq!(q.account, account(&w));
    // The bound was given: the read did not wait for the stand-in, which never answers.
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn i1212_the_model_list_carries_the_state_of_each_row_and_reads_each_code_once() {
    let w = World::new();
    quotas(
        &w,
        &[
            (GLM_CODE, QuotaRead::Value(0.0)),
            (SONNET_CODE, QuotaRead::Value(30_000_000.0)),
            (
                OPUS_CODE,
                QuotaRead::Unread("Service Quotas asked to slow down (too many requests at once); wait a minute, then try again".into()),
            ),
        ],
    );
    let (status, body) = list(&w).await;
    assert_eq!(status, 200, "{body}");
    let l: ModelList = serde_json::from_str(&body).unwrap();
    let glm = rows_of(&l, GLM);
    assert!(!glm.is_empty());
    for r in glm {
        let q = r.tpm_quota.as_ref().unwrap();
        assert_eq!((q.state, q.value), (QuotaState::Zero, Some(0)));
        assert_eq!((q.code.as_str(), q.region.as_str()), (GLM_CODE, REGION));
        assert_eq!(q.account, account(&w));
    }
    let sonnet = rows_of(&l, SONNET);
    assert_eq!(sonnet.len(), 2, "a row of each engine");
    for r in sonnet {
        let q = r.tpm_quota.as_ref().unwrap();
        assert_eq!(
            (q.state, q.value),
            (QuotaState::Available, Some(30_000_000))
        );
    }
    for r in rows_of(&l, OPUS) {
        let q = r.tpm_quota.as_ref().unwrap();
        assert_eq!(q.state, QuotaState::Unread);
        assert!(
            q.reason
                .as_deref()
                .unwrap_or_default()
                .contains("Service Quotas asked to slow down"),
            "{q:?}"
        );
    }
    // A row whose code the stand-in was not asked about carries no member.
    for r in rows_of(&l, "us.openai.gpt-6.1-sol") {
        assert_eq!(r.tpm_quota, None, "{r:?}");
    }
    let mut codes: Vec<String> = reads(&w).into_iter().map(|(_, c)| c).collect();
    let n = codes.len();
    codes.sort();
    codes.dedup();
    assert_eq!(
        codes.len(),
        n,
        "each distinct code is read once: {:?}",
        reads(&w)
    );
    assert_eq!(n, 3, "{:?}", reads(&w));
    assert!(reads(&w).iter().all(|(r, _)| r == REGION));
}

#[tokio::test]
async fn i1212_a_stand_in_that_reads_no_quota_serves_the_list_it_always_served() {
    let w = World::new();
    let (status, body) = list(&w).await;
    assert_eq!(status, 200);
    assert!(!body.contains("tpmQuota"), "{body}");
    assert_eq!(
        body,
        serde_json::to_string(&control_api::direct_models::stage_list_of(None, None, None))
            .unwrap(),
        "the bytes of the list are the bytes it had"
    );
}

#[tokio::test]
async fn i1212_a_quota_changed_between_two_list_calls_is_seen_by_the_second() {
    let w = World::new();
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(0.0))]);
    let state = |body: &str| {
        let l: ModelList = serde_json::from_str(body).unwrap();
        rows_of(&l, GLM)[0].tpm_quota.as_ref().map(|q| q.state)
    };
    let (_, first) = list(&w).await;
    assert_eq!(state(&first), Some(QuotaState::Zero));
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(10_000_000.0))]);
    let (_, second) = list(&w).await;
    assert_eq!(state(&second), Some(QuotaState::Available));
}

#[tokio::test]
async fn i1212_a_read_that_never_answers_never_fails_the_list_or_the_start() {
    let w = World::new();
    quotas(&w, &[(GLM_CODE, QuotaRead::Value(0.0))]);
    w.quota_hangs.store(true, Ordering::SeqCst);
    let (status, body) = list(&w).await;
    assert_eq!(status, 200, "{body}");
    let l: ModelList = serde_json::from_str(&body).unwrap();
    let q = rows_of(&l, GLM)[0].tpm_quota.clone().unwrap();
    assert_eq!(q.state, QuotaState::Unread, "{q:?}");
    // An unread quota refuses nothing.
    let (out, v, logs) = start(&w, "k-1", GLM).await;
    assert_eq!(out.status, 201, "{v}");
    assert_eq!(about_quota(&logs).len(), 1, "{logs:?}");
}
