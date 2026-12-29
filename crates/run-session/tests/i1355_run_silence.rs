//! Issue 1355: a run may set its own silence limit. The start request names `providerSilenceS` (protocol 1.88.0, the user's
//! `run.silence_minutes` or `--silence-minutes`, 60 to 3,600 s); run-session writes it into the invocation of every session of the run,
//! the first one and each one the run renews itself into, over the stage's `HAMH_PROVIDER_SILENCE_S`. A request that names none keeps
//! the stage's value. A stored value no request may name is refused before anything is
//! invoked, as a stored `snapshotEveryS` out of range is.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectInvocationRequest, s3, validate_direct_invocation};
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use run_session::slices::{Restore, RestoreKind, SlicePlan};
use serde_json::{Value, json};
use support::fakes::*;

const PROMPT: &str = "Add percent_change(a, b) with tests";
const SLICE_S: u32 = 600;

async fn start(mem: &Mem, slice: u32) -> Result<Value, run_session::RunSessionError> {
    let op = Op::StartSession {
        report_after: false,
        run_id: RUN.to_string(),
        task_token: "task-token".to_string(),
        staged: staged(),
        slice: Some(slice),
    };
    handle(&mem.deps(), &op).await
}

fn invocation(mem: &Mem, n: usize) -> DirectInvocationRequest {
    let req: DirectInvocationRequest =
        serde_json::from_value(mem.invocations()[n].clone()).unwrap();
    validate_direct_invocation(&req).unwrap();
    req
}

/// The record run-session reads for slice `n`: the plan `next-slice` writes when the session before it handed over.
fn plan_for(n: u32) -> Vec<u8> {
    serde_json::to_vec_pretty(&SlicePlan {
        slice: n,
        engine_s: SLICE_S,
        last: false,
        restore: Restore {
            kind: RestoreKind::Base,
            key: s3::repo_bundle_key(RUN),
            head: Some(BASE.to_string()),
        },
        recovery: None,
        base_sha: Some(BASE.to_string()),
        sessions_before: n - 1,
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
        planned_at_ms: T0,
    })
    .unwrap()
}

#[tokio::test]
async fn i1355_the_run_limit_wins_over_the_stage_value_in_every_session() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.set_provider_silence(1_800);
    mem.seed_with_members(
        RunTarget::S3Only,
        PROMPT,
        MODEL,
        json!({"maxRunS": 4_500, "providerSilenceS": 3_600}),
    );
    start(&mem, 1)
        .await
        .unwrap_or_else(|e| panic!("slice 1 starts with a stored providerSilenceS: {e}"));
    mem.put_blob(&s3::slice_record_key(RUN, 2), plan_for(2));
    start(&mem, 2)
        .await
        .unwrap_or_else(|e| panic!("slice 2 starts: {e}"));
    let bodies = mem.invocations();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[1]["turn"], json!(2));
    assert_eq!(invocation(&mem, 0).provider_silence_s, Some(3_600));
    assert_eq!(bodies[0]["providerSilenceS"], json!(3_600));
    assert_eq!(
        invocation(&mem, 1).provider_silence_s,
        Some(3_600),
        "the session a run renews itself into keeps the run's limit"
    );
}

#[tokio::test]
async fn i1355_the_ends_of_the_range_reach_the_invocation() {
    for s in [60u32, 3_600] {
        let mem = Mem::default();
        mem.set_provider_silence(1_800);
        mem.seed_with_members(
            RunTarget::S3Only,
            PROMPT,
            MODEL,
            json!({"providerSilenceS": s}),
        );
        start(&mem, 1)
            .await
            .unwrap_or_else(|e| panic!("a stored providerSilenceS {s} starts its session: {e}"));
        assert_eq!(invocation(&mem, 0).provider_silence_s, Some(s));
    }
}

/// A pin of today's behaviour: a request without the member keeps the stage's value, and a stage that sets none sends no member.
#[tokio::test]
async fn i1355_pin_a_request_without_the_member_keeps_the_stage_value() {
    let mem = Mem::default();
    mem.set_provider_silence(1_800);
    mem.seed(RunTarget::S3Only, PROMPT, MODEL);
    start(&mem, 1).await.unwrap();
    assert_eq!(invocation(&mem, 0).provider_silence_s, Some(1_800));
    let none = Mem::default();
    none.seed(RunTarget::S3Only, PROMPT, MODEL);
    start(&none, 1).await.unwrap();
    assert!(none.invocations()[0].get("providerSilenceS").is_none());
}

#[tokio::test]
async fn i1355_a_stored_limit_no_request_may_name_ends_the_start_and_invokes_nothing() {
    for s in [0u32, 59, 3_601] {
        let mem = Mem::default();
        mem.set_provider_silence(1_800);
        mem.seed_with_members(
            RunTarget::S3Only,
            PROMPT,
            MODEL,
            json!({"providerSilenceS": s}),
        );
        let e = start(&mem, 1).await.unwrap_err();
        assert_eq!(e.error_type(), "RunSessionInvalid", "{s}: {e}");
        assert!(
            e.to_string().contains("providerSilenceS") && e.to_string().contains("60 to 3600"),
            "{s}: {e}"
        );
        assert!(mem.invocations().is_empty(), "{s}: nothing was invoked");
    }
}
