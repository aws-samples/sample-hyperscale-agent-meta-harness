//! Issue 1283: the limits that can stop work, with the use the stage measured and the source of both.
//!
//! - `GET /v1/direct/models`: each row that carries a tokens-per-minute quota (issue 1212) carries the use the stage measured (`tpmQuota.use`): the
//!   highest minute of `EstimatedTPMQuotaUsage` for the row's model id in the row's Region over the last 15 minutes, with the source in words. A
//!   read that fails is `unread` with its reason; a stand-in that reads no metric leaves the member out.
//! - `GET /v1/limits`: the applied session quotas of the stage's account (AgentCore active sessions and the rate of new runtime sessions) with the count
//!   in use (AgentCore's ActiveSessionCount metric), each with its source; and the caller's active runs whose current session holds a throttled retry, with
//!   the model and the count. A value that is not read is unread with its reason and refuses nothing; another caller's runs are never named.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, OTHER, World, at, deps, get_logged, progress, request, run_item, ulid};
use control_api::handler::handle_logged;
use control_api::quota::QuotaRead;
use harness_protocol::api::v1::ModelList;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::limits::{
    AGENTCORE_SERVICE_CODE, LimitKind, LimitsResponse, SESSION_RATE_QUOTA_CODE,
    SESSIONS_QUOTA_CODE, TPM_USE_METRIC, UseState,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const GLM: &str = "us.zai.glm-5.3";
const GLM_CODE: &str = "L-4A544964";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_CODE: &str = "L-A4430697";
const THROTTLE: &str = "engine error -32603: ThrottlingException: Too many requests, please wait";

fn map(answers: &[(&str, QuotaRead)]) -> Option<BTreeMap<String, QuotaRead>> {
    Some(
        answers
            .iter()
            .map(|(k, a)| ((*k).to_string(), a.clone()))
            .collect(),
    )
}

async fn models(w: &World) -> ModelList {
    let (out, _) = handle_logged(request(ME, "GET", "/v1/direct/models", &[], ""), &deps(w)).await;
    assert_eq!(out.status, 200, "{}", out.body);
    serde_json::from_str(&out.body).unwrap()
}

async fn limits(w: &World, caller: &str) -> (u16, Value, LimitsResponse) {
    let (status, v, _) = get_logged(w, caller, "/v1/limits", &[]).await;
    let parsed = serde_json::from_value(v.clone()).unwrap_or_default();
    (status, v, parsed)
}

fn started(run: &str, n: u64, model: &str) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: ulid(n),
        run_id: run.into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: n,
        ts: at(n),
        event_type: EventType::TurnStarted,
        authority: Authority::Agent,
        payload: Payload::Inline {
            value: json!({"turn": 1, "engine": "cline", "model": model, "role": "direct", "session": 1}),
        },
    }
}

fn retry(run: &str, n: u64, detail: &str) -> Envelope {
    progress(
        run,
        &ulid(n),
        &at(n),
        json!({"turn": 1, "kind": "provider-retry", "attempt": 1, "of": 4, "class": "transient", "backoffS": 12, "detail": detail}),
    )
}

/// A run of `owner` in `status` with the events `events`.
fn run(w: &World, id: &str, owner: &str, status: &str, events: Vec<Envelope>) {
    w.runs.lock().unwrap().insert(
        id.into(),
        run_item(id, owner, status, &at(1), json!({"mode": "s3-only"})),
    );
    w.events.lock().unwrap().extend(events);
}

#[tokio::test]
async fn i1283_each_quota_carries_the_use_the_stage_measured_and_its_source() {
    let w = World::new();
    let account = deps(&w).account;
    *w.quotas.lock().unwrap() = map(&[
        (GLM_CODE, QuotaRead::Value(2_000_000.0)),
        (OPUS_CODE, QuotaRead::Value(4_000_000.0)),
    ]);
    *w.tpm_use.lock().unwrap() = map(&[
        (GLM, QuotaRead::Value(1_250_000.4)),
        (OPUS, QuotaRead::Unread("CloudWatch refused the read: the stage's role lacks cloudwatch:GetMetricData (AccessDenied)".into())),
    ]);
    let l = models(&w).await;
    let glm = l.models.iter().find(|r| r.id == GLM).unwrap();
    let q = glm.tpm_quota.as_ref().unwrap();
    assert_eq!(
        q.value,
        Some(2_000_000),
        "the quota stays as it was read: {q:?}"
    );
    let used = q
        .used
        .as_ref()
        .expect("TRIGGER PRESENT: the read quota carries its measured use");
    assert_eq!(
        (used.state, used.tokens_per_minute, used.window_minutes),
        (UseState::Read, Some(1_250_000), 15)
    );
    for word in [
        TPM_USE_METRIC,
        "AWS/Bedrock",
        GLM,
        "us-east-1",
        account.as_str(),
    ] {
        assert!(
            used.source.contains(word),
            "the source names {word}: {}",
            used.source
        );
    }
    let opus = l.models.iter().find(|r| r.id == OPUS).unwrap();
    let used = opus.tpm_quota.as_ref().unwrap().used.as_ref().unwrap();
    assert_eq!(
        (used.state, used.tokens_per_minute),
        (UseState::Unread, None)
    );
    assert!(
        used.reason
            .as_deref()
            .unwrap_or_default()
            .contains("AccessDenied"),
        "{used:?}"
    );
    // The use is read once per model id and Region, with the window of 15 minutes.
    let calls = w.calls.lock().unwrap().clone();
    let reads: Vec<&String> = calls.iter().filter(|c| c.starts_with("tpm_use ")).collect();
    assert!(
        reads.contains(&&format!("tpm_use us-east-1 {GLM} 15")),
        "{reads:?}"
    );
    let mut once = reads.clone();
    once.sort();
    once.dedup();
    assert_eq!(
        once.len(),
        reads.len(),
        "each model is read once: {reads:?}"
    );
}

#[tokio::test]
async fn i1283_a_use_that_is_not_read_or_not_asked_never_changes_the_list() {
    // No quota read: no use either.
    let w = World::new();
    *w.tpm_use.lock().unwrap() = map(&[(GLM, QuotaRead::Value(10.0))]);
    let body = serde_json::to_string(&models(&w).await).unwrap();
    assert!(!body.contains("\"use\""), "{body}");
    // A quota read with no metric client: the quota of 1.84.0, without the member.
    let w = World::new();
    *w.quotas.lock().unwrap() = map(&[(GLM_CODE, QuotaRead::Value(2_000_000.0))]);
    let l = models(&w).await;
    assert_eq!(
        l.models
            .iter()
            .find(|r| r.id == GLM)
            .unwrap()
            .tpm_quota
            .as_ref()
            .unwrap()
            .used,
        None
    );
    // A metric read that never answers is unread within the bound, and the list still answers.
    let w = World::new();
    *w.quotas.lock().unwrap() = map(&[(GLM_CODE, QuotaRead::Value(2_000_000.0))]);
    *w.tpm_use.lock().unwrap() = map(&[(GLM, QuotaRead::Value(10.0))]);
    w.use_hangs.store(true, Ordering::SeqCst);
    let begun = Instant::now();
    let l = models(&w).await;
    assert!(
        begun.elapsed() < Duration::from_secs(30),
        "{:?}",
        begun.elapsed()
    );
    let used = l
        .models
        .iter()
        .find(|r| r.id == GLM)
        .unwrap()
        .tpm_quota
        .as_ref()
        .unwrap()
        .used
        .clone();
    assert_eq!(used.map(|u| u.state), Some(UseState::Unread));
}

#[tokio::test]
async fn i1283_the_limits_name_the_session_quotas_with_the_count_in_use_and_their_sources() {
    let w = World::new();
    let account = deps(&w).account;
    *w.account_quotas.lock().unwrap() = map(&[
        (SESSIONS_QUOTA_CODE, QuotaRead::Value(5000.0)),
        (
            SESSION_RATE_QUOTA_CODE,
            QuotaRead::Unread("Service Quotas asked to slow down (too many requests at once); wait a minute, then try again".into()),
        ),
    ]);
    *w.sessions.lock().unwrap() = Some(QuotaRead::Value(3.0));
    let (status, v, a) = limits(&w, ME).await;
    assert_eq!(status, 200, "TRIGGER PRESENT: the route answers: {v}");
    let sessions = a
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::Sessions)
        .expect("the session limit");
    assert_eq!(
        (
            sessions.service.as_str(),
            sessions.code.as_str(),
            sessions.state,
            sessions.value
        ),
        (
            AGENTCORE_SERVICE_CODE,
            SESSIONS_QUOTA_CODE,
            UseState::Read,
            Some(5000)
        )
    );
    assert_eq!(sessions.account, account);
    let used = sessions.in_use.as_ref().unwrap();
    assert_eq!(
        (used.state, used.count, used.at_least),
        (UseState::Read, Some(3), false)
    );
    for word in [
        "ActiveSessionCount",
        "AWS/Bedrock-AgentCore",
        "AgentCore.Runtime",
        account.as_str(),
    ] {
        assert!(
            used.source.contains(word),
            "the source names {word}: {}",
            used.source
        );
    }
    assert!(
        w.calls
            .lock()
            .unwrap()
            .contains(&"sessions_in_use 5".to_string()),
        "a window of 5 minutes"
    );
    let rate = a
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::SessionStarts)
        .unwrap();
    assert_eq!((rate.state, rate.value), (UseState::Unread, None));
    assert!(
        rate.reason
            .as_deref()
            .unwrap_or_default()
            .contains("Service Quotas asked to slow down"),
        "{rate:?}"
    );
    // The count that cannot be read is unread with its reason; the limit stays.
    *w.sessions.lock().unwrap() = Some(QuotaRead::Unread(
        "the read was throttled (Throttling)".into(),
    ));
    let (_, _, a) = limits(&w, ME).await;
    let used = a
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::Sessions)
        .unwrap()
        .in_use
        .clone()
        .unwrap();
    assert_eq!((used.state, used.count), (UseState::Unread, None));
    assert!(used.reason.unwrap_or_default().contains("throttled"));
    // A stand-in that reads no quota and counts nothing names no limit, and still answers.
    let (status, _, a) = limits(&World::new(), ME).await;
    assert_eq!((status, a.limits.len()), (200, 0));
}

#[tokio::test]
async fn i1283_the_limits_name_the_callers_runs_a_throttled_retry_holds_back() {
    let w = World::new();
    let (mine, quiet, done, theirs) = (ulid(901), ulid(902), ulid(903), ulid(904));
    run(
        &w,
        &mine,
        ME,
        "active",
        vec![
            started(&mine, 10, OPUS),
            retry(&mine, 11, THROTTLE),
            retry(&mine, 12, THROTTLE),
        ],
    );
    run(
        &w,
        &quiet,
        ME,
        "active",
        vec![
            started(&quiet, 20, OPUS),
            retry(&quiet, 21, "The operation timed out."),
        ],
    );
    run(
        &w,
        &done,
        ME,
        "complete",
        vec![started(&done, 30, OPUS), retry(&done, 31, THROTTLE)],
    );
    run(
        &w,
        &theirs,
        OTHER,
        "active",
        vec![started(&theirs, 40, GLM), retry(&theirs, 41, THROTTLE)],
    );
    let (status, v, a) = limits(&w, ME).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        a.throttled.len(),
        1,
        "only the caller's active run with a throttle: {v}"
    );
    let t = &a.throttled[0];
    assert_eq!(
        (t.run_id.as_str(), t.model.as_deref(), t.retries),
        (mine.as_str(), Some(OPUS), 2)
    );
    assert!(
        !v.to_string().contains(&theirs),
        "another caller's run is never named: {v}"
    );
    let (_, v, a) = limits(&w, OTHER).await;
    assert_eq!(
        a.throttled
            .iter()
            .map(|t| t.run_id.clone())
            .collect::<Vec<_>>(),
        vec![theirs.clone()],
        "{v}"
    );
}

/// Review of issue 1283: the route checks the owner of each run again, whatever the store hands it, so a store page that holds another caller's
/// run (as `run_index` guards against) never names that run.
#[tokio::test]
async fn i1283_a_run_of_another_caller_in_the_page_is_never_named() {
    let w = World::new();
    let theirs = ulid(905);
    run(
        &w,
        &theirs,
        OTHER,
        "active",
        vec![started(&theirs, 50, GLM), retry(&theirs, 51, THROTTLE)],
    );
    w.list_any_owner.store(true, Ordering::SeqCst);
    let (status, v, a) = limits(&w, ME).await;
    assert_eq!(status, 200, "{v}");
    assert!(
        a.throttled.is_empty(),
        "another caller's run is never named: {v}"
    );
    assert_eq!(
        w.count(&format!("latest_events {theirs}")),
        0,
        "its events are never read"
    );
}

/// Issue 1283: the limit of new runtime sessions is read by its code, `L-8EE2AEA2`, and carries the unit and the period
/// Service Quotas answered, as the quota itself names them; the kind says no period of its own.
#[tokio::test]
async fn dnew_r48fix_the_session_creation_limit_is_l_8ee2aea2_with_the_period_service_quotas_answered()
 {
    use control_api::quota::AccountQuota;
    let w = World::new();
    *w.account_quotas_of.lock().unwrap() = Some(
        [
            (
                SESSIONS_QUOTA_CODE.to_string(),
                AccountQuota::Value {
                    value: 5000.0,
                    unit: None,
                    period: None,
                },
            ),
            (
                "L-8EE2AEA2".to_string(),
                AccountQuota::Value {
                    value: 25.0,
                    unit: Some("None".into()),
                    period: Some((1, "second".into())),
                },
            ),
        ]
        .into_iter()
        .collect(),
    );
    let (status, v, a) = limits(&w, ME).await;
    assert_eq!(status, 200, "{v}");
    let rate = a
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::SessionStarts)
        .expect("TRIGGER PRESENT: the session-creation limit");
    assert_eq!((rate.code.as_str(), rate.value), ("L-8EE2AEA2", Some(25)));
    let p = rate
        .period
        .as_ref()
        .expect("the period Service Quotas answered");
    assert_eq!((p.value, p.unit.as_str()), (1, "second"));
    assert_eq!(rate.unit.as_deref(), Some("None"));
    assert!(
        w.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "account_quota bedrock-agentcore L-8EE2AEA2"),
        "{:?}",
        w.calls.lock().unwrap()
    );
    assert!(!v.to_string().contains("L-0B3AF7ED"), "{v}");
}

/// Issue 1283: `GET /v1/limits?only=throttled`, the read of the terminal app, answers the throttled runs and reads no
/// account quota and no metric; another value of the word is a 400.
#[tokio::test]
async fn dnew_r48fix_only_throttled_skips_the_account_reads() {
    let w = World::new();
    *w.account_quotas.lock().unwrap() = map(&[(SESSIONS_QUOTA_CODE, QuotaRead::Value(5000.0))]);
    *w.sessions.lock().unwrap() = Some(QuotaRead::Value(3.0));
    let mine = ulid(906);
    run(
        &w,
        &mine,
        ME,
        "active",
        vec![started(&mine, 60, OPUS), retry(&mine, 61, THROTTLE)],
    );
    let (status, v, _) = get_logged(&w, ME, "/v1/limits", &[("only", "throttled")]).await;
    assert_eq!(status, 200, "{v}");
    let a: LimitsResponse = serde_json::from_value(v.clone()).unwrap();
    assert!(a.limits.is_empty(), "no account limit: {v}");
    assert_eq!(
        a.throttled.len(),
        1,
        "TRIGGER PRESENT: the throttled run: {v}"
    );
    assert_eq!(w.count("account_quota"), 0, "no Service Quotas read");
    assert_eq!(w.count("sessions_in_use"), 0, "no CloudWatch read");
    let (status, v, _) = get_logged(&w, ME, "/v1/limits", &[("only", "everything")]).await;
    assert_eq!(status, 400, "{v}");
    // Without the word the answer reads the account limits as before.
    let (_, _, a) = limits(&w, ME).await;
    assert!(!a.limits.is_empty());
    assert_eq!(w.count("account_quota"), 2);
}
