//! Issue 773 part A: `POST /v1/direct/runs` with `testAccount: true` (protocol 1.90.0), a run's ask for the stage's test-account access
//! (`ham ... --direct --test-account`). control-api checks it in this order, before anything is written: beside `schedule` it answers 400
//! `invalid-request` (each run of a series asks for itself); on a stage without the authority (no `TEST_ACCOUNT_AUTHORITY=builders`, which
//! the CDK app sets only for an account-file entry with `testAuthority`) it answers 422 `test-account-not-served`; for a caller that no
//! `OPERATOR_PRINCIPALS` pattern covers it answers 403 `not-an-operator`. Otherwise the Run item stores `testAccount: true`. `false` and an
//! absent member store nothing. A resume and a retry start from the stored request and drop the member, and a follow-up never inherits it:
//! each run asks again.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{SONNET, World, deps, request, run_item};
use control_api::handler::Deps;
use control_api::test_account::{TEST_ACCOUNT_AUTHORITY_ENV, authority_from_lookup};
use harness_protocol::goal::ResumeMode;
use harness_protocol::store::s3;
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};

const REPO: &str = "cc:hamh-e2e-app";
const HEAD: &str = "4c1e0b9a8d7f6e5d4c3b2a1908f7e6d5c4b3a291";
const BASE: &str = "1111111111111111111111111111111111111111";
const SOURCE: &str = "01K6A0000000000000000000T1";

type D<'a> = Deps<&'a World, &'a World, &'a World>;

fn operator() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/StageOperator/alex")
}

fn outsider() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Developer/sam")
}

/// The world's dependencies with the stage's operator pattern and, when `authority`, the stage's test-account authority.
fn stage(w: &World, authority: bool) -> D<'_> {
    let mut d = deps(w);
    d.operators = vec![format!(
        "arn:aws:sts::{E2E_ACCOUNT}:assumed-role/StageOperator/*"
    )];
    d.test_authority = authority;
    d
}

fn body(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "repo", "repo": REPO},
        "baseRef": "main",
        "model": SONNET,
        "rules": []
    });
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

async fn post(d: &D<'_>, caller: &str, path: &str, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(caller, "POST", path, &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

fn stored(w: &World, run_id: &str) -> Value {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
}

fn item(w: &World, run_id: &str) -> Value {
    serde_json::to_value(&w.runs.lock().unwrap()[run_id]).unwrap()
}

fn in_days(days: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    harness_protocol::common::rfc3339_of_unix(i64::try_from(now / 60 * 60).unwrap() + days * 86_400)
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

/// A start of the operator with the member on a stage with the authority; the id of the run it created.
async fn granted(w: &World, d: &D<'_>, key: &str) -> String {
    let b = body(json!({"testAccount": true}));
    let (status, v) = post(d, &operator(), "/v1/direct/runs", key, &b).await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    assert_eq!(item(w, &id)["testAccount"], json!(true));
    id
}

fn series() -> Value {
    body(json!({"testAccount": true, "schedule": {"firstAt": in_days(1), "everyS": 86_400}}))
}

#[tokio::test]
async fn i773_an_operator_on_a_stage_with_the_authority_gets_a_run_whose_item_holds_test_account() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, true);
    let id = granted(&w, &d, "k-op").await;
    {
        let runs = w.runs.lock().unwrap();
        assert_eq!(runs[&id].test_account, Some(true));
        assert_eq!(runs[&id].owner_principal_arn, operator());
    }
    assert_eq!(stored(&w, &id)["testAccount"], json!(true));
}

#[tokio::test]
async fn i773_a_stage_without_the_authority_answers_422_and_writes_nothing() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, false);
    let b = body(json!({"testAccount": true}));
    let (status, v) = post(&d, &operator(), "/v1/direct/runs", "k-422", &b).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "test-account-not-served", "{v}");
    let words = v["message"].as_str().unwrap();
    assert!(words.contains("test-account access"), "{words}");
    assert!(words.contains("without --test-account"), "{words}");
    assert_eq!(words.matches(". ").count(), 0, "one sentence: {words}");
    untouched(&w);
}

#[tokio::test]
async fn i773_a_caller_no_operator_pattern_covers_answers_403_and_writes_nothing() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, true);
    let b = body(json!({"testAccount": true}));
    let (status, v) = post(&d, &outsider(), "/v1/direct/runs", "k-403", &b).await;
    assert_eq!(status, 403, "{v}");
    assert_eq!(v["code"], "not-an-operator", "{v}");
    let words = v["message"].as_str().unwrap();
    assert!(words.contains("--test-account"), "{words}");
    assert!(words.contains("operator principal"), "{words}");
    assert!(words.contains(&outsider()), "names the caller: {words}");
    assert_eq!(words.matches(". ").count(), 0, "one sentence: {words}");
    untouched(&w);
}

#[tokio::test]
async fn i773_the_stage_check_comes_before_the_operator_check() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, false);
    let b = body(json!({"testAccount": true}));
    let (status, v) = post(&d, &outsider(), "/v1/direct/runs", "k-order", &b).await;
    assert_eq!(status, 422, "{v}");
    untouched(&w);
}

#[tokio::test]
async fn i773_false_and_an_absent_member_store_nothing() {
    for (i, extra) in [json!({"testAccount": false}), json!({})]
        .into_iter()
        .enumerate()
    {
        for authority in [true, false] {
            let w = World::new();
            w.allow(REPO);
            let d = stage(&w, authority);
            for (j, caller) in [operator(), outsider()].iter().enumerate() {
                let key = format!("k-{i}-{j}");
                let (status, v) =
                    post(&d, caller, "/v1/direct/runs", &key, &body(extra.clone())).await;
                assert_eq!(status, 201, "{extra} {authority} {caller}: {v}");
                let id = v["runId"].as_str().unwrap().to_string();
                assert!(stored(&w, &id).get("testAccount").is_none(), "{extra}");
                assert!(item(&w, &id).get("testAccount").is_none(), "{extra}");
            }
        }
    }
}

#[tokio::test]
async fn i773_a_series_with_the_member_answers_400_and_writes_nothing() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, true);
    let (status, v) = post(&d, &operator(), "/v1/direct/runs", "k-series", &series()).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "invalid-request", "{v}");
    assert_eq!(
        v["message"],
        "a series cannot carry --test-account; each run asks for it when it starts"
    );
    untouched(&w);
}

#[tokio::test]
async fn i773_a_series_is_refused_before_the_stage_and_the_operator_checks() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, false);
    let (status, v) = post(&d, &outsider(), "/v1/direct/runs", "k-series-1", &series()).await;
    assert_eq!(status, 400, "{v}");
    untouched(&w);
}

#[tokio::test]
async fn i773_the_start_check_route_answers_as_the_start_does() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, false);
    let b = body(json!({"testAccount": true}));
    let (status, v) = post(&d, &operator(), "/v1/direct/runs/check", "k-check", &b).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "test-account-not-served", "{v}");
}

fn set_status(w: &World, id: &str, status: &str) {
    w.runs.lock().unwrap().get_mut(id).unwrap().status =
        serde_json::from_value(json!(status)).unwrap();
}

#[tokio::test]
async fn i773_a_resume_of_a_run_that_held_it_starts_a_run_without_it() {
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, true);
    let id = granted(&w, &d, "k-first").await;
    {
        let mut runs = w.runs.lock().unwrap();
        let run = runs.get_mut(&id).unwrap();
        run.status = serde_json::from_value(json!("paused")).unwrap();
        run.status_reason = Some("total_time: the run used the total time it was given".into());
        run.resume_mode = Some(ResumeMode::FollowUp);
        run.slice = Some(2);
    }
    w.put_object(&s3::verified_bundle_key(&id), bundle(HEAD, &id));
    let path = format!("/v1/runs/{id}/resume");
    let (status, v) = post(&d, &operator(), &path, &format!("resume-{id}"), &json!({})).await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    assert_ne!(new, id);
    let s = stored(&w, &new);
    assert!(s.get("testAccount").is_none(), "{s}");
    assert!(item(&w, &new).get("testAccount").is_none());
}

#[tokio::test]
async fn i773_a_retry_of_a_run_that_held_it_starts_a_run_without_it_and_a_repeat_returns_that_run()
{
    let w = World::new();
    w.allow(REPO);
    let d = stage(&w, true);
    let id = granted(&w, &d, "k-blocked").await;
    set_status(&w, &id, "blocked");
    let (path, key) = (format!("/v1/runs/{id}/retry"), format!("retry-{id}"));
    let (status, v) = post(&d, &operator(), &path, &key, &json!({})).await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    assert_ne!(new, id);
    let s = stored(&w, &new);
    assert!(s.get("testAccount").is_none(), "{s}");
    assert!(item(&w, &new).get("testAccount").is_none());
    // The same key again is the same retry: the claim compares the request without the member, and the answer names the run it started.
    let (status, again) = post(&d, &operator(), &path, &key, &json!({})).await;
    assert!(status == 200 || status == 201, "{status} {again}");
    assert_eq!(again["runId"], json!(new), "{again}");
    assert_eq!(w.runs.lock().unwrap().len(), 2, "the repeat started no run");
}

/// A retry on a stage that has lost the authority starts the blocked run again without it, and is not refused for it.
#[tokio::test]
async fn i773_a_retry_on_a_stage_without_the_authority_starts_without_it() {
    let w = World::new();
    w.allow(REPO);
    let id = granted(&w, &stage(&w, true), "k-lost").await;
    set_status(&w, &id, "blocked");
    let path = format!("/v1/runs/{id}/retry");
    let (status, v) = post(
        &stage(&w, false),
        &outsider(),
        &path,
        "retry-lost",
        &json!({}),
    )
    .await;
    // The run is the operator's: another caller reads it as absent, as on every run route.
    assert_eq!(status, 404, "{v}");
    let (status, v) = post(
        &stage(&w, false),
        &operator(),
        &path,
        "retry-lost",
        &json!({}),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    assert!(item(&w, &new).get("testAccount").is_none());
}

#[tokio::test]
async fn i773_a_follow_up_without_the_member_gets_none_although_its_source_run_held_it() {
    let w = World::new();
    let mut source = run_item(
        SOURCE,
        &operator(),
        "complete",
        "2026-12-15T13:00:00Z",
        json!({"mode": "s3-only"}),
    );
    source.test_account = Some(true);
    w.add_run(source);
    w.put_object(&s3::verified_bundle_key(SOURCE), bundle(HEAD, SOURCE));
    let d = stage(&w, true);
    let b = json!({"prompt": "Add a test", "target": {"mode": "s3-only"}, "model": SONNET,
                   "continueFrom": {"runId": SOURCE}});
    let (status, v) = post(&d, &operator(), "/v1/direct/runs", "k-follow", &b).await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    assert!(stored(&w, &new).get("testAccount").is_none());
    assert!(item(&w, &new).get("testAccount").is_none());
    // A follow-up that asks gets it, as any start of an operator does.
    let mut asks = b.clone();
    asks["testAccount"] = json!(true);
    let (status, v) = post(&d, &operator(), "/v1/direct/runs", "k-follow-asks", &asks).await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    assert_eq!(item(&w, &new)["testAccount"], json!(true));
}

#[tokio::test]
async fn i773_without_the_variable_a_start_answers_as_before() {
    let w = World::new();
    w.allow(REPO);
    // The dependencies every other test builds: no authority.
    let d = deps(&w);
    assert!(!d.test_authority);
    let (status, v) = post(
        &d,
        &operator(),
        "/v1/direct/runs",
        "k-plain",
        &body(json!({})),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap();
    assert!(stored(&w, id).get("testAccount").is_none());
    assert!(item(&w, id).get("testAccount").is_none());
}

#[test]
fn i773_the_variable_reads_absent_as_no_authority_and_builders_as_the_authority() {
    assert_eq!(TEST_ACCOUNT_AUTHORITY_ENV, "TEST_ACCOUNT_AUTHORITY");
    assert_eq!(authority_from_lookup(|_| None), Ok(false));
    let builders = |k: &str| (k == TEST_ACCOUNT_AUTHORITY_ENV).then(|| "builders".to_string());
    assert_eq!(authority_from_lookup(builders), Ok(true));
    // A variable of another name is not read.
    let other = |k: &str| (k == "TEST_AUTHORITY").then(|| "builders".to_string());
    assert_eq!(authority_from_lookup(other), Ok(false));
}

#[test]
fn i773_another_word_in_the_variable_stops_the_start_with_one_sentence_that_names_it() {
    for word in ["on", "Builders", "", "builders,instances", " builders"] {
        let e =
            authority_from_lookup(|k| (k == TEST_ACCOUNT_AUTHORITY_ENV).then(|| word.to_string()))
                .unwrap_err();
        assert!(e.starts_with("TEST_ACCOUNT_AUTHORITY: "), "{e}");
        assert!(e.contains(&format!("{word:?}")), "names the value: {e}");
        assert!(e.contains("builders"), "{e}");
        assert_eq!(e.matches(". ").count(), 0, "one sentence: {e}");
    }
}
