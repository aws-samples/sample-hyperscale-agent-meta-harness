//! Issue 864: the plan of the session after a lost one names the read-back copy by its key, its commit and the S3 version the
//! read checked, and `start-session` invokes nothing when the object at that key is no longer that version. Such a start is one that
//! never used the copy: `next-slice` ends it with the cause `restore-failed`, the lost count unchanged, and the next session starts from
//! the saved copy. A plan without a version (written by an earlier release, or a copy whose PUT answered none) starts as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use harness_protocol::direct::s3;
use harness_protocol::target::RunTarget;
use run_session::RunSessionError;
use run_session::aws::S3Blobs;
use run_session::ops::{Op, handle};
use run_session::ports::Blobs;
use serde_json::{Value, json};
use support::fakes::*;

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

fn seeded(extra: Value) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    clear_pauses();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        extra,
    );
    mem
}

/// A run whose first session started at `T0` and saved a copy at commit `s`.
async fn started_with_copy(s: &str) -> Mem {
    let mem = seeded(json!({"maxRunS": 8_000}));
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.put_snapshot_t(1, s);
    mem
}

fn silence() -> Value {
    json!({"turn": {}, "failure": {"Error": "States.HeartbeatTimeout", "Cause": "heartbeat"}})
}

/// What a worker answers after it stored a copy at commit `head` on top of `parent`: the marker names `marker_head`, nothing is in doubt.
fn stored(head: &str, parent: &str, marker_head: &str, sum: &str) -> Value {
    json!({
        "attemptId": "<attempt>", "runId": RUN, "session": 1, "recovered": true,
        "copy": {"headSha": head, "treeSha": sha('7'), "parentSha": parent,
                 "marker": {"schemaVersion": 1, "session": 1, "count": 5, "headSha": marker_head},
                 "stable": true, "files": 12, "bytes": 3456, "bundleBytes": 60, "bundleSha256": sum},
        "comparison": {"state": "done", "sameAsBaseline": false, "regressed": 0, "rewritten": 0},
        "uptimeS": 41, "tookMs": 2300, "agentdVersion": "0.1.0"
    })
}

fn record(mem: &Mem, key: &str) -> Option<Value> {
    mem.blob(key).map(|b| serde_json::from_slice(&b).unwrap())
}

fn plan_of(mem: &Mem, n: u32) -> Value {
    record(mem, &s3::slice_record_key(RUN, n)).unwrap_or_else(|| panic!("no plan for session {n}"))
}

fn end_of(mem: &Mem, n: u32) -> Value {
    record(mem, &format!("runs/{RUN}/slices/{n}-end.json"))
        .unwrap_or_else(|| panic!("no end record of session {n}"))
}

async fn next_slice(mem: &Mem, session: Value, loop_state: Value) -> Value {
    call(
        mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": session, "loop": loop_state}),
    )
    .await
    .unwrap()
}

/// A read-back bundle whose header names `head`.
fn bundle(head: &str) -> Vec<u8> {
    format!("# v2 git bundle\n{head} refs/heads/snapshot\n\nPACK").into_bytes()
}

/// Session 1 saved a copy at `s` and was lost; the worker of the read stored a copy at `r` on top of it, as a new version of the
/// read-back key when `versioned` (the bucket answered its PUT with a version id, which the answer names), else as a plain object with
/// no version in the answer. Returns the world and the version, when there is one.
async fn lost_with_a_usable_copy(s: &str, r: &str, versioned: bool) -> (Mem, Option<String>) {
    let mem = started_with_copy(s).await;
    let key = s3::recovery_bundle_key(RUN, 1);
    let body = bundle(r);
    let sum = harness_protocol::output_pins::OutputPin::for_body(&body, None).sha256_base64();
    let version = if versioned {
        Some(mem.put_version(&key, body))
    } else {
        mem.put_blob(&key, body);
        None
    };
    let mut answer = stored(r, s, s, &sum);
    if let Some(v) = &version {
        answer["copy"]["versionId"] = json!(v);
    }
    mem.recover_answers(&answer);
    let read = call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    assert_eq!(
        read["recovery"], "copied",
        "TRIGGER PRESENT: the read stored a copy"
    );
    (mem, version)
}

/// [`lost_with_a_usable_copy`], then `next-slice` for session 1: session 2 is planned from the files read back.
async fn planned_from_the_files_read_back(
    s: &str,
    r: &str,
    versioned: bool,
) -> (Mem, Option<String>) {
    let (mem, version) = lost_with_a_usable_copy(s, r, versioned).await;
    let out = next_slice(&mem, silence(), json!({"slice": 1})).await;
    assert_eq!(
        (out["continue"].clone(), out["lost"].clone()),
        (json!(true), json!(1))
    );
    assert_eq!(
        plan_of(&mem, 2)["recovery"]["head"],
        r,
        "TRIGGER PRESENT: session 2 is planned from the files read back"
    );
    (mem, version)
}

async fn start_second(mem: &Mem) -> Result<Value, RunSessionError> {
    call(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2}),
    )
    .await
}

/// The invocations of session 2 the fake AgentCore received.
fn second_invocations(mem: &Mem) -> Vec<Value> {
    mem.invocations()
        .into_iter()
        .filter(|b| b["turn"] == 2)
        .collect()
}

/// After a start of session 2 that was refused with `err`: the machine's catch hands the failure to `recover` and then to `next-slice`.
/// The session never worked on the copy: the lost count stays 1, the cause is `restore-failed`, and session 3 starts from the saved
/// copy `s` with no read-back copy named.
async fn refused_start_costs_one_start(mem: &Mem, err: &RunSessionError, s: &str) {
    let loop2 = json!({"slice": 2, "lost": 1, "empty": 0, "continue": true});
    let refused =
        json!({"turn": {}, "failure": {"Error": err.error_type(), "Cause": err.to_string()}});
    let out = call(
        mem,
        json!({"op": "recover", "runId": RUN, "session": refused, "loop": loop2}),
    )
    .await
    .unwrap();
    assert_eq!(
        out,
        json!({"recovery": "not-needed"}),
        "a session that was never invoked has no storage to read"
    );
    let out = next_slice(mem, refused, loop2).await;
    assert_eq!(
        (out["continue"].clone(), out["lost"].clone()),
        (json!(true), json!(1)),
        "the refused start is not counted as a lost session"
    );
    assert_eq!(end_of(mem, 2)["lostCause"], "restore-failed");
    let plan = plan_of(mem, 3);
    assert_eq!(plan["restore"]["kind"], "snapshot");
    assert_eq!(plan["restore"]["key"], s3::snapshot_bundle_key_t(RUN, 1));
    assert_eq!(
        plan["restore"]["head"], s,
        "session 3 starts from the saved copy"
    );
    assert!(
        plan.get("recovery").is_none(),
        "the copy that changed is not tried again: {plan}"
    );
}

#[tokio::test]
async fn i864r1_the_next_plan_names_the_version_the_read_checked() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, version) = planned_from_the_files_read_back(&s, &r, true).await;
    let version = version.unwrap();
    let plan = plan_of(&mem, 2);
    assert_eq!(plan["recovery"]["key"], s3::recovery_bundle_key(RUN, 1));
    assert_eq!(
        plan["recovery"]["versionId"], version,
        "the plan names the version of the object the read checked: {plan}"
    );
    // `restore` stays the saved copy.
    assert_eq!(plan["restore"]["head"], s);
}

#[tokio::test]
async fn i864r1_a_start_whose_object_still_has_the_version_invokes_from_the_read_back_copy() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, _) = planned_from_the_files_read_back(&s, &r, true).await;
    start_second(&mem).await.unwrap();
    let second = second_invocations(&mem);
    assert_eq!(second.len(), 1, "session 2 is invoked once");
    assert_eq!(
        second[0]["repo"]["uri"],
        format!("s3://{BUCKET}/{}", s3::recovery_bundle_key(RUN, 1))
    );
    assert_eq!(second[0]["slice"]["restoreHead"], r);
}

#[tokio::test]
async fn i864r1_a_newer_version_at_the_key_refuses_the_start_and_the_run_goes_on_from_the_saved_copy()
 {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, version) = planned_from_the_files_read_back(&s, &r, true).await;
    let version = version.unwrap();
    let key = s3::recovery_bundle_key(RUN, 1);
    // Another writer puts a new object at the key after the plan was written.
    let newer = mem.put_version(&key, bundle(&sha('9')));
    assert_ne!(
        newer, version,
        "TRIGGER PRESENT: the key has another version now"
    );

    let err = start_second(&mem).await.unwrap_err();
    assert!(
        second_invocations(&mem).is_empty(),
        "nothing is invoked for a copy that changed"
    );
    assert_eq!(err.error_type(), "RunSessionInvalid", "{err}");
    let words = err.to_string();
    assert!(words.contains(&key), "{words}");
    assert!(words.contains(&version), "{words}");
    assert!(words.contains(&newer), "{words}");
    assert!(!words.starts_with("invocation: "), "{words}");

    refused_start_costs_one_start(&mem, &err, &s).await;
}

#[tokio::test]
async fn i864r1_a_read_back_key_that_is_gone_refuses_the_start_and_the_run_goes_on_from_the_saved_copy()
 {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, version) = planned_from_the_files_read_back(&s, &r, true).await;
    let version = version.unwrap();
    let key = s3::recovery_bundle_key(RUN, 1);
    mem.remove_blob(&key);

    let err = start_second(&mem).await.unwrap_err();
    assert!(
        second_invocations(&mem).is_empty(),
        "nothing is invoked for a copy that is gone"
    );
    assert_eq!(err.error_type(), "RunSessionInvalid", "{err}");
    let words = err.to_string();
    assert!(words.contains(&key), "{words}");
    assert!(words.contains(&version), "{words}");
    assert!(words.contains("gone"), "{words}");
    assert!(!words.starts_with("invocation: "), "{words}");

    refused_start_costs_one_start(&mem, &err, &s).await;
}

/// An object written over the key by a PUT that S3 answered without a version id (a bucket whose versioning was suspended) is not the
/// object the read checked either.
#[tokio::test]
async fn i864r1_an_object_without_a_version_at_the_key_refuses_the_start() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, version) = planned_from_the_files_read_back(&s, &r, true).await;
    let version = version.unwrap();
    let key = s3::recovery_bundle_key(RUN, 1);
    mem.put_blob(&key, bundle(&sha('9')));

    let err = start_second(&mem).await.unwrap_err();
    assert!(
        second_invocations(&mem).is_empty(),
        "nothing is invoked for an object the read did not check"
    );
    assert_eq!(err.error_type(), "RunSessionInvalid", "{err}");
    let words = err.to_string();
    assert!(words.contains(&key), "{words}");
    assert!(words.contains(&version), "{words}");
    assert!(
        words.contains("no version id"),
        "the words say that the object there has no version id, not that it has a version named none: {words}"
    );
    assert!(!words.contains("version none"), "{words}");

    refused_start_costs_one_start(&mem, &err, &s).await;
}

#[tokio::test]
async fn i864r1_a_head_that_fails_is_unavailable_and_invokes_nothing() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, _) = planned_from_the_files_read_back(&s, &r, true).await;
    mem.fail(
        "head_version",
        RunSessionError::Unavailable("SlowDown".into()),
    );
    let err = start_second(&mem).await.unwrap_err();
    assert_eq!(err.error_type(), "RunSessionUnavailable", "{err}");
    assert!(
        second_invocations(&mem).is_empty(),
        "nothing is invoked while the object cannot be checked"
    );
    // The machine retries the state: the next attempt checks again and starts.
    start_second(&mem).await.unwrap();
    assert_eq!(second_invocations(&mem).len(), 1);
}

#[tokio::test]
async fn i864r1_a_plan_without_a_version_starts_as_before_and_heads_nothing() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, version) = planned_from_the_files_read_back(&s, &r, false).await;
    assert!(version.is_none());
    let plan = plan_of(&mem, 2);
    assert!(
        plan["recovery"].get("versionId").is_none(),
        "TRIGGER PRESENT: the plan names no version: {plan}"
    );
    let key = s3::recovery_bundle_key(RUN, 1);
    let heads_before = mem.0.version_reads.lock().unwrap().len();
    start_second(&mem).await.unwrap();
    let reads = mem.0.version_reads.lock().unwrap().clone();
    assert!(
        reads[heads_before..].iter().all(|(k, _)| *k != key),
        "no HEAD of the read-back key for a plan without a version: {reads:?}"
    );
    let second = second_invocations(&mem);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0]["repo"]["uri"], format!("s3://{BUCKET}/{key}"));
}

/// A guard: session 2 restored the copy and went to work (the marker on its storage names session 2 and the restored commit), then was
/// lost without a copy of its own. The copy it started from is carried into the plan of session 3 with the version it was checked at.
#[tokio::test]
async fn i864r1_a_carried_copy_keeps_its_version() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, version) = planned_from_the_files_read_back(&s, &r, true).await;
    let version = version.unwrap();
    start_second(&mem).await.unwrap();
    let again = sha('9');
    let sum = mem.put_recovery_bundle(2, &again);
    let mut answer = stored(&again, &r, &r, &sum);
    answer["session"] = json!(2);
    answer["copy"]["marker"] = json!({"schemaVersion": 1, "session": 2, "count": 5, "headSha": r});
    answer["comparison"] =
        json!({"state": "done", "sameAsBaseline": true, "regressed": 0, "rewritten": 0});
    mem.recover_answers(&answer);
    let loop2 = json!({"slice": 2, "lost": 1, "empty": 0, "continue": true});
    call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": loop2}),
    )
    .await
    .unwrap();
    let out = next_slice(&mem, silence(), loop2).await;
    assert_eq!(
        (out["continue"].clone(), out["lost"].clone()),
        (json!(true), json!(2)),
        "a session that worked and was lost is counted"
    );
    assert_eq!(
        plan_of(&mem, 3)["recovery"],
        json!({"key": s3::recovery_bundle_key(RUN, 1), "head": r, "versionId": version}),
        "the copy session 2 started from is carried forward with its version"
    );
}

// ---- the S3 adapter ------------------------------------------------------------------------------------------------------------------

const MADE_UP_SUM: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

fn head_answer(version: Option<&str>) -> ReplayEvent {
    let mut answer = http::Response::builder()
        .status(200)
        .header("content-length", "60")
        .header("x-amz-checksum-sha256", MADE_UP_SUM);
    if let Some(v) = version {
        answer = answer.header("x-amz-version-id", v);
    }
    ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        answer.body(SdkBody::empty()).unwrap(),
    )
}

fn s3_blobs(replay: &StaticReplayClient) -> S3Blobs {
    S3Blobs {
        client: aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_s3::config::Region::new("us-east-1"))
                .credentials_provider(aws_sdk_s3::config::Credentials::for_tests())
                .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
                .http_client(replay.clone())
                .build(),
        ),
        bucket: "example-bucket".into(),
    }
}

#[tokio::test]
async fn i864r1_the_s3_head_reads_the_version_id_of_the_object() {
    let replay = StaticReplayClient::new(vec![head_answer(Some("v-made-up-1")), head_answer(None)]);
    let blobs = s3_blobs(&replay);
    let facts = blobs
        .head_version("runs/r/slices/1-recovery.bundle", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(facts.version_id.as_deref(), Some("v-made-up-1"));
    assert_eq!(facts.sha256_base64.as_deref(), Some(MADE_UP_SUM));
    // An answer without the header (a bucket that never kept versions) names none.
    let facts = blobs
        .head_version("runs/r/slices/1-recovery.bundle", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(facts.version_id, None);
}

// ---- the review's follow-ups: delivery and the read use the version too ---------------------------------------------------------------

/// The fake store records every invoke at 2026-10-13T18:00:01Z. This keep-the-work cancel comes after it.
const CANCEL_AT: &str = "2026-10-13T18:55:22Z";

async fn plan_delivery(mem: &Mem, session: Value, loop_state: Value) -> Value {
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session, "loop": loop_state}),
    )
    .await
    .unwrap()
}

/// Session 2's start failed with `err` and the user's keep-the-work cancel is on the Run item before `next-slice` decides: the run ends
/// on session 2, and `plan-delivery` says what it delivers.
async fn cancelled_after_a_failed_start(mem: &Mem, err: &RunSessionError) -> Value {
    let loop2 = json!({"slice": 2, "lost": 1, "empty": 0, "continue": true});
    let failed =
        json!({"turn": {}, "failure": {"Error": err.error_type(), "Cause": err.to_string()}});
    call(
        mem,
        json!({"op": "recover", "runId": RUN, "session": failed, "loop": loop2}),
    )
    .await
    .unwrap();
    let out = next_slice(mem, failed.clone(), loop2).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "TRIGGER PRESENT: the cancel ends the run: {out}"
    );
    assert_ne!(
        end_of(mem, 2)["lostCause"],
        "restore-failed",
        "TRIGGER PRESENT: with the cancel recorded the end does not say that the start failed on the copy"
    );
    plan_delivery(mem, failed, out).await
}

/// Ruling 1 of the review: a start refused because the object at the read-back key was replaced, then a keep-the-work cancel before
/// `next-slice`. The end cause is not `restore-failed`, so the delivery looks at the read-back copy the plan names: it takes it only
/// while the object at the key is still the version the plan names, and otherwise the saved copy.
#[tokio::test]
async fn d864r1fix_delivery_skips_a_read_back_copy_whose_object_was_replaced() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);

    // TRIGGER PRESENT: the start is refused for the cancel and the object is still the version the plan names: the delivery takes it.
    let (mem, _) = planned_from_the_files_read_back(&s, &r, true).await;
    mem.set_cancel(CANCEL_AT);
    let err = start_second(&mem).await.unwrap_err();
    assert!(second_invocations(&mem).is_empty());
    let p = cancelled_after_a_failed_start(&mem, &err).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["headSha"], json!(r), "the files read back: {p}");
    assert_eq!(
        record(&mem, &s3::evidence_key(RUN)).unwrap()["sourceKey"],
        json!(key)
    );

    // The object at the key was replaced, the start refused it, and the cancel landed before next-slice.
    let (mem, version) = planned_from_the_files_read_back(&s, &r, true).await;
    let newer = mem.put_version(&key, bundle(&sha('9')));
    assert_ne!(Some(newer), version);
    let err = start_second(&mem).await.unwrap_err();
    assert_eq!(err.error_type(), "RunSessionInvalid", "{err}");
    mem.set_cancel(CANCEL_AT);
    let p = cancelled_after_a_failed_start(&mem, &err).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(s),
        "the saved copy, never the object the start had just refused: {p}"
    );
    assert_ne!(
        record(&mem, &s3::evidence_key(RUN)).unwrap()["sourceKey"],
        json!(key),
        "the replaced object is not delivered as the read-back copy"
    );
    assert!(
        mem.blob(&key).is_some(),
        "nothing is removed: the object stays in the bucket"
    );
}

/// Ruling 2 of the review: the worker's PUT made version V, and another version with the same bytes is current when the service's
/// HEAD checks the object. The service checked that other object, not V: the copy is not stored as read back.
#[tokio::test]
async fn d864r1fix_a_read_whose_head_sees_another_version_is_not_whole() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);
    let mem = started_with_copy(&s).await;
    let body = bundle(&r);
    let sum = harness_protocol::output_pins::OutputPin::for_body(&body, None).sha256_base64();
    let put = mem.put_version(&key, body.clone());
    let current = mem.put_version(&key, body);
    assert_ne!(
        put, current,
        "TRIGGER PRESENT: the HEAD sees another version"
    );
    let mut answer = stored(&r, &s, &s, &sum);
    answer["copy"]["versionId"] = json!(put);
    mem.recover_answers(&answer);
    let read = call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    assert_eq!(
        read,
        json!({"recovery": "missed", "reason": "not-whole"}),
        "a version the service's HEAD did not see is not stored as read back"
    );
    let res: run_session::recover::RecoveryResult =
        serde_json::from_slice(&mem.blob(&s3::recovery_result_key(RUN, 1)).unwrap()).unwrap();
    assert!(
        res.copy.is_none(),
        "a result that is not whole names no copy"
    );
    assert!(
        mem.blob(&key).is_some(),
        "a check that fails deletes nothing: the object stays in the bucket"
    );
}

/// Ruling 1, the object gone: a plan that names a version and a key with no object delivers the saved copy, never a source that is not
/// in the bucket. A plan without a version keeps its rule: the copy is delivered only while an object is at the key.
#[tokio::test]
async fn d864r1fix_delivery_skips_a_read_back_copy_whose_object_is_gone() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);
    for versioned in [true, false] {
        let (mem, version) = planned_from_the_files_read_back(&s, &r, versioned).await;
        assert_eq!(version.is_some(), versioned, "TRIGGER PRESENT");
        mem.set_cancel(CANCEL_AT);
        let err = start_second(&mem).await.unwrap_err();
        assert!(second_invocations(&mem).is_empty());
        mem.remove_blob(&key);
        let p = cancelled_after_a_failed_start(&mem, &err).await;
        assert_eq!(p["deliver"], json!(true), "{p}");
        assert_eq!(
            p["headSha"],
            json!(s),
            "the saved copy when the read-back object is gone (versioned: {versioned}): {p}"
        );
        assert_ne!(
            record(&mem, &s3::evidence_key(RUN)).unwrap()["sourceKey"],
            json!(key)
        );
    }
}

// ---- the second review's follow-ups: the end record's copy, the blocked reason and the word of a skipped copy -------------------------

/// The sentence the delivery detail carries when it skipped the read-back copy of session 1 because its object was written over.
const WRITTEN_OVER_1: &str = "The read-back copy of session 1 was written over after its check, so the run's saved copy was delivered.";

/// [`lost_with_a_usable_copy`], then `next-slice` for the third lost session in a row with no time left (issue 1402): the end record of
/// session 1 says `used`, and the run ends on that session.
async fn ended_on_its_read_back_slice(
    s: &str,
    r: &str,
    versioned: bool,
) -> (Mem, Value, Option<String>) {
    let (mem, version) = lost_with_a_usable_copy(s, r, versioned).await;
    // Issue 1402: no count of lost sessions ends a run, the time does: the run has no time left for another session.
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(
        &mem,
        silence(),
        json!({"slice": 1, "lost": 2, "empty": 0, "continue": true}),
    )
    .await;
    assert_eq!(
        out["continue"],
        json!(false),
        "TRIGGER PRESENT: the third lost session in a row with no time left ends the run: {out}"
    );
    assert_eq!(end_of(&mem, 1)["recovery"]["used"], json!(true));
    (mem, out, version)
}

/// Ruling 1 of the second review: a run that ends on the session whose storage was read back delivers the copy the end record names
/// only while the object at the key is the version the read checked. After the object was replaced, the saved copy is delivered.
#[tokio::test]
async fn d864r1fixfix_a_run_that_ends_on_its_read_back_slice_does_not_deliver_a_replaced_object() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);

    // TRIGGER PRESENT: the object is still the version the read checked: the files read back are delivered.
    let (mem, out, version) = ended_on_its_read_back_slice(&s, &r, true).await;
    assert!(version.is_some());
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["headSha"], json!(r), "the files read back: {p}");
    assert_eq!(
        record(&mem, &s3::evidence_key(RUN)).unwrap()["sourceKey"],
        json!(key)
    );

    // A newer version was written over the key after the read's check: the saved copy is delivered, never the replaced object.
    let (mem, out, version) = ended_on_its_read_back_slice(&s, &r, true).await;
    let newer = mem.put_version(&key, bundle(&sha('9')));
    assert_ne!(Some(newer), version);
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(s),
        "the saved copy, never the object written over the read-back copy: {p}"
    );
    let evidence = record(&mem, &s3::evidence_key(RUN)).unwrap();
    assert_ne!(evidence["sourceKey"], json!(key), "{evidence}");
    assert_ne!(evidence["readBack"], json!(true), "{evidence}");
    assert!(mem.blob(&key).is_some(), "nothing is removed");

    // A read whose PUT named no version keeps the rule it had: the copy is delivered while an object is at the key.
    let (mem, out, version) = ended_on_its_read_back_slice(&s, &r, false).await;
    assert!(version.is_none());
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["headSha"], json!(r), "{p}");
}

/// Ruling 2 of the second review: the blocked reason names the read-back copy and `ham pull --read-back` only while the object at its
/// key is the version the service chose (or the Run item names no version); otherwise it names the saved copy, as for a gone object.
#[tokio::test]
async fn d864r1fixfix_a_blocked_reason_names_the_read_back_copy_only_while_its_version_is_current()
{
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);
    let names_it = format!(
        "The run's newest copy is what the service read back from the storage of session 1 after that session ended. Download it with \
         `ham pull {RUN} --read-back 1`."
    );
    let blocked = |mem: Mem| async move {
        let refused = json!({"runId": RUN, "validated": {"result": {"pass": false, "violations":
            [{"rule": "secret", "path": "src/a.py", "detail": "a detected secret"}]}}});
        let out = call(
            &mem,
            json!({"op": "mark-blocked", "runId": RUN, "state": refused}),
        )
        .await
        .unwrap();
        assert_eq!(
            mem.run().status,
            harness_protocol::goal::GoalStatus::Blocked
        );
        out["reason"].as_str().unwrap().to_string()
    };

    // TRIGGER PRESENT: the version the service chose is current: the reason names the read-back copy.
    let (mem, _, version) = ended_on_its_read_back_slice(&s, &r, true).await;
    assert_eq!(
        serde_json::to_value(mem.run()).unwrap()["recoveredCopy"]["versionId"],
        json!(version),
        "TRIGGER PRESENT: the Run item names the version"
    );
    let reason = blocked(mem).await;
    assert!(reason.ends_with(&names_it), "{reason}");

    // The object was written over after the check: the reason names the saved copy, never a command that downloads the newer object.
    let (mem, _, _) = ended_on_its_read_back_slice(&s, &r, true).await;
    mem.put_version(&key, bundle(&sha('9')));
    let reason = blocked(mem).await;
    assert!(!reason.contains("--read-back"), "{reason}");
    assert!(reason.contains("--snapshot"), "{reason}");

    // A Run item that names no version keeps the rule it had: the copy is named while an object is at the key.
    let (mem, _, version) = ended_on_its_read_back_slice(&s, &r, false).await;
    assert!(version.is_none());
    let reason = blocked(mem).await;
    assert!(reason.ends_with(&names_it), "{reason}");
}

/// Ruling 3 of the second review: a delivery that skipped a read-back copy because its object was written over says so in one sentence
/// of the detail, on both ways a delivery names such a copy (the end record of the ending session, and the plan of a session that
/// worked on it). A copy that was used, and a gone object, add no such sentence.
#[tokio::test]
async fn d864r1fixfix_delivery_says_when_it_skipped_a_written_over_read_back_copy() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);
    let detail = |p: &Value| p["detail"].as_str().unwrap_or_default().to_string();

    // The plan's copy of session 2, written over after the check; the start was refused and a cancel ended the run.
    let (mem, _) = planned_from_the_files_read_back(&s, &r, true).await;
    mem.put_version(&key, bundle(&sha('9')));
    let err = start_second(&mem).await.unwrap_err();
    mem.set_cancel(CANCEL_AT);
    let p = cancelled_after_a_failed_start(&mem, &err).await;
    assert_eq!(p["headSha"], json!(s), "{p}");
    assert_eq!(detail(&p).matches(WRITTEN_OVER_1).count(), 1, "{p}");

    // The end record's copy, written over after the check.
    let (mem, out, _) = ended_on_its_read_back_slice(&s, &r, true).await;
    mem.put_version(&key, bundle(&sha('9')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["headSha"], json!(s), "{p}");
    assert_eq!(detail(&p).matches(WRITTEN_OVER_1).count(), 1, "{p}");
    assert!(detail(&p).contains("last saved snapshot"), "{p}");

    // Trigger: the copy that is used, and a gone object, say nothing of a written-over copy.
    let (mem, out, _) = ended_on_its_read_back_slice(&s, &r, true).await;
    let p = plan_delivery(&mem, silence(), out).await;
    assert!(!detail(&p).contains("written over"), "{p}");
    let (mem, out, _) = ended_on_its_read_back_slice(&s, &r, true).await;
    mem.remove_blob(&key);
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["headSha"], json!(s), "{p}");
    assert!(!detail(&p).contains("written over"), "{p}");
}

// ---- the third review: the command a blocked run names reaches a copy --------------------------------------------------------------

/// control-api's snapshot route over the same bucket and Run item as `run-session` (the route's own ports, on the fake world), so a
/// test can ask what the command a blocked reason names downloads.
struct Route(Mem);

fn not_used<T>() -> Result<T, control_api::handler::StoreError> {
    Err(control_api::handler::StoreError::Unavailable(
        "not used by the snapshot route".into(),
    ))
}

impl control_api::handler::Store for Route {
    async fn decisions_of(
        &self,
        _: &str,
    ) -> Result<Option<harness_protocol::decisions::DecisionsItem>, control_api::handler::StoreError>
    {
        Ok(None)
    }
    async fn claim_idempotency(
        &self,
        _: &harness_protocol::store::IdempotencyItem,
    ) -> Result<harness_protocol::store::IdempotencyItem, control_api::handler::StoreError> {
        not_used()
    }
    async fn create_run(
        &self,
        _: &harness_protocol::store::RunItem,
        _: &harness_protocol::store::GoalItem,
        _: &harness_protocol::envelope::Envelope,
    ) -> Result<(), control_api::handler::StoreError> {
        not_used()
    }
    async fn get_run(
        &self,
        run_id: &str,
    ) -> Result<Option<harness_protocol::store::RunItem>, control_api::handler::StoreError> {
        Ok(self.0.0.runs.lock().unwrap().get(run_id).cloned())
    }
    async fn get_root_goal(
        &self,
        _: &str,
    ) -> Result<Option<harness_protocol::store::GoalItem>, control_api::handler::StoreError> {
        not_used()
    }
    async fn list_runs(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<
        (Vec<harness_protocol::store::RunItem>, Option<String>),
        control_api::handler::StoreError,
    > {
        not_used()
    }
    async fn events(
        &self,
        _: &str,
        _: u8,
        _: Option<&str>,
        _: usize,
    ) -> Result<Vec<harness_protocol::envelope::Envelope>, control_api::handler::StoreError> {
        not_used()
    }
    async fn list_artifacts(
        &self,
        _: &str,
    ) -> Result<Vec<harness_protocol::store::ArtifactItem>, control_api::handler::StoreError> {
        not_used()
    }
    async fn get_artifact(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<harness_protocol::store::ArtifactItem>, control_api::handler::StoreError>
    {
        not_used()
    }
    async fn put_control(
        &self,
        _: &harness_protocol::store::ControlItem,
    ) -> Result<(), control_api::handler::StoreError> {
        not_used()
    }
}

impl control_api::handler::Blobs for Route {
    async fn put(&self, _: &str, _: &[u8]) -> Result<String, control_api::handler::StoreError> {
        not_used()
    }
    fn bucket(&self) -> &str {
        BUCKET
    }
    async fn presign_get(
        &self,
        key: &str,
        _: std::time::Duration,
    ) -> Result<harness_protocol::api::v1::DownloadUrlResponse, control_api::handler::StoreError>
    {
        Ok(harness_protocol::api::v1::DownloadUrlResponse {
            url: format!("https://example.invalid/{key}"),
            expires_at: "2026-10-13T19:15:00Z".into(),
            credential_expires_at: None,
        })
    }
    /// A ranged GET of the current object, with the version `put_version` made current (none for a plain write).
    async fn read_prefix(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<Option<control_api::handler::ObjectPrefix>, control_api::handler::StoreError> {
        let Some(bytes) = self.0.blob(key) else {
            return Ok(None);
        };
        let take = usize::try_from(max_bytes)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        Ok(Some(control_api::handler::ObjectPrefix {
            bytes: bytes[..take].to_vec(),
            size: bytes.len() as u64,
            etag: Some("\"made-up-etag\"".into()),
            version_id: self.0.0.current_versions.lock().unwrap().get(key).cloned(),
            last_modified: Some("2026-10-13T18:50:00Z".into()),
        }))
    }
}

impl control_api::handler::Execution for Route {
    async fn start(&self, _: &str, _: &Value) -> Result<(), control_api::handler::StoreError> {
        not_used()
    }
}

/// What `ham pull <run> --snapshot` (no query) or `ham pull <run> --read-back <n>` (`readBack`) is answered by control-api's route.
async fn pulled(mem: &Mem, read_back: Option<u32>) -> (u16, Value) {
    let deps = control_api::handler::Deps {
        store: Route(mem.clone()),
        blobs: Route(mem.clone()),
        execution: Route(mem.clone()),
        account: "111122223333".into(),
        operators: vec![],
        controllers: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    };
    let req = control_api::handler::V1Request {
        method: "POST".into(),
        path: format!("/v1/runs/{RUN}/snapshot/download-url"),
        caller_arn: Some(OWNER.into()),
        source_ip: None,
        headers: Default::default(),
        query: read_back
            .map(|n| ("readBack".to_string(), n.to_string()))
            .into_iter()
            .collect(),
        body: String::new(),
    };
    let out = control_api::handler::handle(req, &deps).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

/// The blocked reason of a run whose delivery the validator refused for a secret.
async fn blocked_reason(mem: &Mem) -> String {
    let refused = json!({"runId": RUN, "validated": {"result": {"pass": false, "violations":
        [{"rule": "secret", "path": "src/a.py", "detail": "a detected secret"}]}}});
    let out = call(
        mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": refused}),
    )
    .await
    .unwrap();
    out["reason"].as_str().unwrap().to_string()
}

/// A run whose first session saved no copy and was lost; the read stored a copy at `r` on top of the base as a new version of the
/// read-back key, and `next-slice` ended the run on that session (the third lost session in a row) with the copy used.
async fn ended_with_only_the_files_read_back(r: &str) -> (Mem, Value) {
    let mem = seeded(json!({"maxRunS": 8_000}));
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let key = s3::recovery_bundle_key(RUN, 1);
    let body = bundle(r);
    let sum = harness_protocol::output_pins::OutputPin::for_body(&body, None).sha256_base64();
    let version = mem.put_version(&key, body);
    let mut answer = stored(r, BASE, BASE, &sum);
    answer["copy"]["versionId"] = json!(version);
    mem.recover_answers(&answer);
    let read = call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    assert_eq!(read["recovery"], "copied", "TRIGGER PRESENT: {read}");
    // Issue 1402: no count of lost sessions ends a run, the time does: the run has no time left for another session.
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(
        &mem,
        silence(),
        json!({"slice": 1, "lost": 2, "empty": 0, "continue": true}),
    )
    .await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(
        end_of(&mem, 1)["recovery"]["used"],
        json!(true),
        "TRIGGER PRESENT: the files read back are the run's only copy"
    );
    (mem, out)
}

/// Ruling 1 of the third review: the command a blocked reason names is answered with a copy by control-api's route, and the reason
/// names `--snapshot` only where the plain route serves one. The read-back copy the service chose was written over after its check:
/// the reason names the saved copy, and the plain route serves that copy (it answered 422 `snapshot-unreadable` before).
#[tokio::test]
async fn d864r1fixfixfix_the_blocked_reason_and_the_snapshot_route_agree() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);
    // The saved copy of session 1 as agentd writes it (the fixture's stand-in bytes are no bundle).
    let saved_bundle = |mem: &Mem| mem.put_blob(&s3::snapshot_bundle_key_t(RUN, 1), bundle(&s));

    // TRIGGER PRESENT: the chosen copy is current. The reason names `--read-back 1`, which answers with it, and so does the plain route.
    let (mem, _, _) = ended_on_its_read_back_slice(&s, &r, true).await;
    saved_bundle(&mem);
    let reason = blocked_reason(&mem).await;
    assert!(
        reason.contains(&format!("`ham pull {RUN} --read-back 1`")),
        "{reason}"
    );
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(r)), "{body}");
    let (code, body) = pulled(&mem, None).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(r)), "{body}");

    // The chosen copy was written over after its check, and session 1 saved a copy: the reason names `--snapshot`, and the plain
    // route answers with that saved copy.
    let (mem, _, _) = ended_on_its_read_back_slice(&s, &r, true).await;
    saved_bundle(&mem);
    mem.put_version(&key, bundle(&sha('9')));
    let reason = blocked_reason(&mem).await;
    assert!(
        reason.contains(&format!("`ham pull {RUN} --snapshot`")),
        "{reason}"
    );
    assert!(!reason.contains("--read-back"), "{reason}");
    let (code, body) = pulled(&mem, None).await;
    assert_eq!(
        code, 200,
        "the command of the reason downloads a copy: {body}"
    );
    assert_eq!(body["headSha"], json!(s), "the saved copy: {body}");
    assert!(body.get("recovered").is_none(), "{body}");

    // The chosen copy was written over and no copy was saved: the reason names no `--snapshot`, and the plain route has none to
    // serve. `--read-back 1`, which the delivery detail names, answers with the object that is there now.
    let (mem, _) = ended_with_only_the_files_read_back(&r).await;
    mem.put_version(&key, bundle(&sha('9')));
    let reason = blocked_reason(&mem).await;
    assert!(!reason.contains("--snapshot"), "{reason}");
    let (code, body) = pulled(&mem, None).await;
    assert_eq!(code, 404, "{body}");
    assert_eq!(body["code"], "no-snapshot", "{body}");
    // The reason of the same run as the machine marks it (the plan of a delivery with no head) names `--read-back 1`, and that
    // command answers with the object that is there now.
    let (mem, out) = ended_with_only_the_files_read_back(&r).await;
    mem.put_version(&key, bundle(&sha('9')));
    let plan = plan_delivery(&mem, silence(), out.clone()).await;
    assert_eq!(plan["deliver"], json!(false), "TRIGGER PRESENT: {plan}");
    let state = json!({"runId": RUN, "session": silence(), "loop": out, "plan": {"result": plan}});
    let marked = call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": state}),
    )
    .await
    .unwrap();
    let reason = marked["reason"].as_str().unwrap().to_string();
    assert!(
        reason.contains(&format!("`ham pull {RUN} --read-back 1`")),
        "{reason}"
    );
    assert!(!reason.contains("--snapshot"), "{reason}");
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!(
        (code, body["headSha"].clone()),
        (200, json!(sha('9'))),
        "{body}"
    );
}

/// Ruling 2 of the third review: the skip of a written-over read-back copy is said in the delivery detail also when what follows is
/// not the run's saved copy, with an ending that is true there: the files read back from an earlier session, or nothing.
#[tokio::test]
async fn d864r1fixfixfix_delivery_says_the_skip_when_no_saved_copy_follows() {
    let (s, r) = (sha('5'), sha('6'));
    let detail = |p: &Value| p["detail"].as_str().unwrap_or_default().to_string();

    // No head at all: the read-back copy of session 1 was the run's only copy and was written over.
    let (mem, out) = ended_with_only_the_files_read_back(&r).await;
    mem.put_version(&s3::recovery_bundle_key(RUN, 1), bundle(&sha('9')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(false), "TRIGGER PRESENT: {p}");
    assert!(
        detail(&p).ends_with(&format!(
            "The read-back copy of session 1 was written over after its check, and no other copy is there to deliver, so \
             nothing was delivered; `ham pull {RUN} --read-back 1` downloads the object that is there now."
        )),
        "{p}"
    );
    assert!(!detail(&p).contains("saved copy was delivered"), "{p}");

    // A copy was saved, but the object the plan names for it is gone too: the sentence makes no claim that none was saved.
    let (s1, r1) = (sha('5'), sha('6'));
    let (mem, out, _) = ended_on_its_read_back_slice(&s1, &r1, true).await;
    mem.put_version(&s3::recovery_bundle_key(RUN, 1), bundle(&sha('9')));
    mem.remove_blob(&s3::snapshot_bundle_key_t(RUN, 1));
    mem.remove_blob(&s3::snapshot_json_key_t(RUN, 1));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(false), "TRIGGER PRESENT: {p}");
    assert!(
        detail(&p).contains("no other copy is there to deliver"),
        "{p}"
    );
    assert!(!detail(&p).contains("no other copy was saved"), "{p}");

    // The read-back copy of session 2 was written over, and session 2 had started from the files read back from session 1.
    let (mem, _) = planned_from_the_files_read_back(&s, &r, true).await;
    start_second(&mem).await.unwrap();
    let again = sha('8');
    let key2 = s3::recovery_bundle_key(RUN, 2);
    let body = bundle(&again);
    let sum = harness_protocol::output_pins::OutputPin::for_body(&body, None).sha256_base64();
    let version = mem.put_version(&key2, body);
    let mut answer = stored(&again, &r, &r, &sum);
    answer["session"] = json!(2);
    answer["copy"]["versionId"] = json!(version);
    answer["copy"]["marker"] = json!({"schemaVersion": 1, "session": 2, "count": 5, "headSha": r});
    mem.recover_answers(&answer);
    let ending = json!({"slice": 2, "lost": 2, "empty": 0, "continue": true});
    call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": ending}),
    )
    .await
    .unwrap();
    // Issue 1402: no count of lost sessions ends a run, the time does: the run has no time left for another session.
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(&mem, silence(), ending).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(
        end_of(&mem, 2)["recovery"]["used"],
        json!(true),
        "TRIGGER PRESENT: the copy of session 2 was used"
    );
    mem.put_version(&key2, bundle(&sha('4')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(
        p["headSha"],
        json!(r),
        "the files read back from session 1: {p}"
    );
    assert_eq!(
        detail(&p).matches("The read-back copy of session 2 was written over after its check, so the files read back from \
             session 1 were delivered.").count(),
        1,
        "{p}"
    );
    assert!(
        detail(&p).ends_with(run_session::plan_delivery::READ_BACK_SENTENCE),
        "{p}"
    );
    assert!(!detail(&p).contains("saved copy was delivered"), "{p}");
}

// ---- the fourth review: the copy the run went on from, after a written-over read-back copy -------------------------------------------

/// Session 1 saved a copy at `s` (a bundle the route can read) and was lost; the files read back at `r` were used, and session 2 went on
/// from them. Session 2 was lost too and saved nothing; the read of its storage stored a copy at another commit as a new version of its
/// key, which was used, and the run ended on session 2. The Run item names session 2's copy (`recoveredCopy`).
async fn second_read_back_used(s: &str, r: &str) -> (Mem, Value) {
    let (mem, _) = planned_from_the_files_read_back(s, r, true).await;
    mem.put_blob(&s3::snapshot_bundle_key_t(RUN, 1), bundle(s));
    start_second(&mem).await.unwrap();
    let again = sha('8');
    let key2 = s3::recovery_bundle_key(RUN, 2);
    let body = bundle(&again);
    let sum = harness_protocol::output_pins::OutputPin::for_body(&body, None).sha256_base64();
    let version = mem.put_version(&key2, body);
    let mut answer = stored(&again, r, r, &sum);
    answer["session"] = json!(2);
    answer["copy"]["versionId"] = json!(version);
    answer["copy"]["marker"] = json!({"schemaVersion": 1, "session": 2, "count": 5, "headSha": r});
    mem.recover_answers(&answer);
    let ending = json!({"slice": 2, "lost": 2, "empty": 0, "continue": true});
    call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": ending}),
    )
    .await
    .unwrap();
    // Issue 1402: no count of lost sessions ends a run, the time does: the run has no time left for another session.
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(&mem, silence(), ending).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(
        end_of(&mem, 2)["recovery"]["used"],
        json!(true),
        "TRIGGER PRESENT: the copy of session 2 was used"
    );
    assert_eq!(
        serde_json::to_value(mem.run()).unwrap()["recoveredCopy"]["session"],
        json!(2),
        "TRIGGER PRESENT: the Run item names the copy of session 2"
    );
    (mem, out)
}

/// Ruling 1 of the fourth review: the read-back copy the service chose (session 2's) was written over after its check, or is gone. The
/// run went on from the files read back from session 1, which session 2's plan names and which are still the version the read
/// checked: the delivery delivers them, the blocked reason names `ham pull <run> --read-back 1` and not the older saved copy of
/// `--snapshot`, and control-api's route answers that command with them. Once session 1's copy is written over too, the reason names
/// the saved copy, which the plain route serves.
#[tokio::test]
async fn d864r1fixfixfixfix_a_blocked_reason_names_the_copy_the_run_went_on_from() {
    let (s, r) = (sha('5'), sha('6'));
    let names_r = format!(
        "The run's newest copy is what the service read back from the storage of session 1 after that session ended. Download it with \
         `ham pull {RUN} --read-back 1`."
    );
    let key1 = s3::recovery_bundle_key(RUN, 1);
    let key2 = s3::recovery_bundle_key(RUN, 2);

    // Session 2's copy was written over: the run delivers r, the reason names r's command, and that command downloads r.
    let (mem, out) = second_read_back_used(&s, &r).await;
    mem.put_version(&key2, bundle(&sha('4')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["headSha"], json!(r), "TRIGGER PRESENT: {p}");
    let reason = blocked_reason(&mem).await;
    assert!(reason.ends_with(&names_r), "{reason}");
    assert!(!reason.contains("--snapshot"), "{reason}");
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(r)), "{body}");

    // Session 2's object is gone: the same.
    let (mem, out) = second_read_back_used(&s, &r).await;
    mem.remove_blob(&key2);
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["headSha"], json!(r), "TRIGGER PRESENT: {p}");
    let reason = blocked_reason(&mem).await;
    assert!(reason.ends_with(&names_r), "{reason}");
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(r)), "{body}");

    // Session 1's copy was written over too: the run's newest intact copy is the saved one, and the plain route serves it.
    let (mem, _) = second_read_back_used(&s, &r).await;
    mem.put_version(&key2, bundle(&sha('4')));
    mem.put_version(&key1, bundle(&sha('3')));
    let reason = blocked_reason(&mem).await;
    assert!(!reason.contains("--read-back"), "{reason}");
    assert!(
        reason.contains(&format!("`ham pull {RUN} --snapshot`")),
        "{reason}"
    );
    let (code, body) = pulled(&mem, None).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(s)), "{body}");
}

/// Ruling 2 of the fourth review: the Run item stores no version of the chosen copy, and its object now names another commit. The
/// plain route treats it as gone and serves the saved copy, `?readBack=<n>` answers 422 for the commit it does not expect, and the
/// blocked reason names `--snapshot`, never the `--read-back` command that is refused.
#[tokio::test]
async fn d864r1fixfixfixfix_a_chosen_copy_of_another_commit_with_no_version_is_treated_as_gone() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);
    let (mem, _, version) = ended_on_its_read_back_slice(&s, &r, false).await;
    assert!(version.is_none(), "TRIGGER PRESENT: no version is stored");
    mem.put_blob(&s3::snapshot_bundle_key_t(RUN, 1), bundle(&s));
    mem.put_blob(&key, bundle(&sha('9')));
    let reason = blocked_reason(&mem).await;
    assert!(!reason.contains("--read-back"), "{reason}");
    assert!(
        reason.contains(&format!("`ham pull {RUN} --snapshot`")),
        "{reason}"
    );
    let (code, body) = pulled(&mem, None).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(s)), "{body}");
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!(
        (code, body["code"].clone()),
        (422, json!("snapshot-unreadable")),
        "{body}"
    );
}

/// Review of the fourth follow-up: the Run item stores no version of the chosen copy, and the object at its key is no bundle (the read
/// stores a copy only when its header names the chosen commit, so this object was written over). The reason names `--snapshot`, never
/// `--read-back 1`, whose route answers 422 for such an object, and the plain route serves the saved copy the reason names.
#[tokio::test]
async fn d864r1fixfixfixfix_a_chosen_copy_that_is_no_bundle_with_no_version_is_treated_as_gone() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, _, version) = ended_on_its_read_back_slice(&s, &r, false).await;
    assert!(version.is_none(), "TRIGGER PRESENT: no version is stored");
    mem.put_blob(&s3::snapshot_bundle_key_t(RUN, 1), bundle(&s));
    mem.put_blob(&s3::recovery_bundle_key(RUN, 1), b"not a bundle".to_vec());
    let reason = blocked_reason(&mem).await;
    assert!(!reason.contains("--read-back"), "{reason}");
    assert!(
        reason.contains(&format!("`ham pull {RUN} --snapshot`")),
        "{reason}"
    );
    let (code, body) = pulled(&mem, None).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(s)), "{body}");
}

// ---- the fifth review: the delivery takes the copy the reason names, in a run of three sessions ------------------------------------

/// Session 1 saved a copy at `s` and was lost; the files read back at `r` were used, and session 2 went on from them. Session 2 was lost
/// with `saved2` as its own saved copy (none when `None`); the read of its storage stored a copy at another commit as a new version of its
/// key, which was used, and session 3 started from it. Session 3 was lost too and saved nothing, its read stored no copy, and the third
/// lost session in a row ended the run on session 3. The Run item names session 2's copy (`recoveredCopy`).
async fn third_session_lost_after_two_reads(
    s: &str,
    r: &str,
    saved2: Option<&str>,
) -> (Mem, Value) {
    let mem = third_session_planned(s, r, saved2, true).await;
    third_lost(&mem).await
}

/// [`third_session_lost_after_two_reads`] up to the plan of session 3, before session 3 starts. With `versioned2` false the read of
/// session 2's storage stored its copy as a plain object and its answer names no version, so plan 3's `recovery` and the Run item's
/// `recoveredCopy` name none (a plan from an earlier release, or a PUT that answered no version).
async fn third_session_planned(s: &str, r: &str, saved2: Option<&str>, versioned2: bool) -> Mem {
    let (mem, _) = planned_from_the_files_read_back(s, r, true).await;
    mem.put_blob(&s3::snapshot_bundle_key_t(RUN, 1), bundle(s));
    start_second(&mem).await.unwrap();
    // The commit the read of session 2 must find on its storage's marker: its own saved copy, else the files it started from.
    let below = saved2.unwrap_or(r);
    if let Some(s2) = saved2 {
        mem.put_snapshot_t(2, s2);
        mem.put_blob(&s3::snapshot_bundle_key_t(RUN, 2), bundle(s2));
    }
    let again = sha('8');
    let key2 = s3::recovery_bundle_key(RUN, 2);
    let body = bundle(&again);
    let sum = harness_protocol::output_pins::OutputPin::for_body(&body, None).sha256_base64();
    let version = if versioned2 {
        Some(mem.put_version(&key2, body))
    } else {
        mem.put_blob(&key2, body);
        None
    };
    let mut answer = stored(&again, below, below, &sum);
    answer["session"] = json!(2);
    if let Some(v) = version {
        answer["copy"]["versionId"] = json!(v);
    }
    answer["copy"]["marker"] =
        json!({"schemaVersion": 1, "session": 2, "count": 5, "headSha": below});
    mem.recover_answers(&answer);
    let loop2 = json!({"slice": 2, "lost": 1, "empty": 0, "continue": true});
    call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": loop2}),
    )
    .await
    .unwrap();
    let out = next_slice(&mem, silence(), loop2).await;
    assert_eq!(
        (out["continue"].clone(), out["lost"].clone()),
        (json!(true), json!(2)),
        "TRIGGER PRESENT: session 3 is planned: {out}"
    );
    assert_eq!(
        end_of(&mem, 2)["recovery"]["used"],
        json!(true),
        "TRIGGER PRESENT: the copy of session 2 was used"
    );
    let plan3 = plan_of(&mem, 3);
    assert_eq!(
        plan3["recovery"]["key"],
        json!(key2),
        "TRIGGER PRESENT: session 3 starts from the files read back from session 2: {plan3}"
    );
    assert_eq!(
        plan3["restore"]["head"],
        json!(saved2.unwrap_or(s)),
        "TRIGGER PRESENT: the saved copy plan 3 names: {plan3}"
    );
    mem
}

/// Session 3 was started and lost with nothing saved; the read of its storage stored no copy, and the third lost session in a row ends
/// the run on session 3.
async fn third_lost(mem: &Mem) -> (Mem, Value) {
    call(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t3", "staged": staged(), "slice": 3}),
    )
    .await
    .unwrap();
    mem.recover_answers(
        &json!({"attemptId": "<attempt>", "runId": RUN, "session": 3, "recovered": false,
        "reason": "no-tree", "tookMs": 9, "agentdVersion": "0.1.0"}),
    );
    let loop3 = json!({"slice": 3, "lost": 2, "empty": 0, "continue": true});
    call(
        mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": loop3}),
    )
    .await
    .unwrap();
    // Issue 1402: no count of lost sessions ends a run, the time does: the run has no time left for another session.
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(mem, silence(), loop3).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "TRIGGER PRESENT: the third lost session in a row with no time left ends the run: {out}"
    );
    assert_ne!(end_of(mem, 3)["lostCause"], "restore-failed");
    assert_eq!(
        serde_json::to_value(mem.run()).unwrap()["recoveredCopy"]["session"],
        json!(2),
        "TRIGGER PRESENT: the Run item names the copy of session 2"
    );
    (mem.clone(), out)
}

/// Ruling 1 of the fifth review: a run of three sessions ends on session 3, which started from session 2's read-back copy, and that copy
/// was written over after its check. Session 2 had gone on from the files read back from session 1, which are still the version the
/// read checked: the delivery delivers them, as the blocked reason names them with `ham pull <run> --read-back 1`, and the route answers
/// that command with them. The detail says which copy was skipped and which was delivered.
#[tokio::test]
async fn d864r1fixfixfixfixfix_delivery_takes_the_copy_the_reason_names_after_three_sessions() {
    let (s, r) = (sha('5'), sha('6'));
    let names_r = format!(
        "The run's newest copy is what the service read back from the storage of session 1 after that session ended. Download it with \
         `ham pull {RUN} --read-back 1`."
    );
    let (mem, out) = third_session_lost_after_two_reads(&s, &r, None).await;
    mem.put_version(&s3::recovery_bundle_key(RUN, 2), bundle(&sha('4')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(r),
        "the files read back from session 1, which the reason names: {p}"
    );
    assert_eq!(
        record(&mem, &s3::evidence_key(RUN)).unwrap()["sourceKey"],
        json!(s3::recovery_bundle_key(RUN, 1))
    );
    let detail = p["detail"].as_str().unwrap_or_default().to_string();
    assert_eq!(
        detail
            .matches(
                "The read-back copy of session 2 was written over after its check, so the files read back from \
                 session 1 were delivered."
            )
            .count(),
        1,
        "{p}"
    );
    assert!(
        detail.ends_with(run_session::plan_delivery::READ_BACK_SENTENCE),
        "{p}"
    );
    assert!(!detail.contains("saved copy was delivered"), "{p}");
    let reason = blocked_reason(&mem).await;
    assert!(reason.ends_with(&names_r), "{reason}");
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(r)), "{body}");
}

/// Ruling 1 of the fifth review, a guard: when session 2 saved a copy of its own before its read-back copy was used, the run never went
/// on from the files read back from session 1 by the plan alone; the delivery and the reason agree on the saved copy.
#[tokio::test]
async fn d864r1fixfixfixfixfix_a_saved_copy_of_session_two_is_delivered_and_named() {
    let (s, r, s2) = (sha('5'), sha('6'), sha('7'));
    let (mem, out) = third_session_lost_after_two_reads(&s, &r, Some(&s2)).await;
    mem.put_version(&s3::recovery_bundle_key(RUN, 2), bundle(&sha('4')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["headSha"], json!(s2), "the saved copy of session 2: {p}");
    let reason = blocked_reason(&mem).await;
    assert!(!reason.contains("--read-back"), "{reason}");
    assert!(
        reason.contains(&format!("`ham pull {RUN} --snapshot`")),
        "{reason}"
    );
}

/// Ruling 1 of the fifth review, the object gone: the read-back object of session 2 is no longer in the bucket. The blocked reason then
/// names `--read-back 1` by the same rule as for an object written over, and the delivery delivers those files too, never the older
/// saved copy.
#[tokio::test]
async fn d864r1fixfixfixfixfix_delivery_takes_the_copy_the_reason_names_when_the_object_is_gone() {
    let (s, r) = (sha('5'), sha('6'));
    let (mem, out) = third_session_lost_after_two_reads(&s, &r, None).await;
    mem.remove_blob(&s3::recovery_bundle_key(RUN, 2));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(r),
        "the files read back from session 1, which the reason names: {p}"
    );
    let reason = blocked_reason(&mem).await;
    assert!(
        reason.ends_with(&format!("`ham pull {RUN} --read-back 1`.")),
        "{reason}"
    );
}

// ---- the sixth review: one integrity rule for the chosen copy, a refused start that ends the run, four sessions -------------------

/// The sentence of a delivery detail when session 2's read-back copy was skipped and the files read back from session 1 delivered.
const WRITTEN_OVER_2_FROM_1: &str = "The read-back copy of session 2 was written over after its check, so the files read back from \
                                     session 1 were delivered.";

/// The end of the blocked reason that names the files read back from session 1.
fn names_read_back_1() -> String {
    format!(
        "The run's newest copy is what the service read back from the storage of session 1 after that session ended. Download it with \
         `ham pull {RUN} --read-back 1`."
    )
}

/// Ruling 1 of the sixth review: the three-session case with no version stored for session 2's copy (plan 3's `recovery` and the Run
/// item's `recoveredCopy` name none), and that object written over with a bundle of another commit. The delivery checks the header
/// commit, as the blocked reason does, so it never takes the replaced object: it delivers r, the files read back from session 1, which
/// the reason names with `--read-back 1` and which that command downloads.
#[tokio::test]
async fn d864r1fix6_no_version_written_over() {
    let (s, r) = (sha('5'), sha('6'));
    let key2 = s3::recovery_bundle_key(RUN, 2);
    let mem = third_session_planned(&s, &r, None, false).await;
    assert!(
        plan_of(&mem, 3)["recovery"].get("versionId").is_none(),
        "TRIGGER PRESENT: plan 3 names no version"
    );
    let (mem, out) = third_lost(&mem).await;
    assert!(
        serde_json::to_value(mem.run()).unwrap()["recoveredCopy"]
            .get("versionId")
            .is_none(),
        "TRIGGER PRESENT: the Run item names no version"
    );
    mem.put_blob(&key2, bundle(&sha('4')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(r),
        "the files read back from session 1, never the object written over session 2's copy: {p}"
    );
    let evidence = record(&mem, &s3::evidence_key(RUN)).unwrap();
    assert_eq!(
        evidence["sourceKey"],
        json!(s3::recovery_bundle_key(RUN, 1)),
        "{evidence}"
    );
    let detail = p["detail"].as_str().unwrap_or_default().to_string();
    assert_eq!(detail.matches(WRITTEN_OVER_2_FROM_1).count(), 1, "{p}");
    let reason = blocked_reason(&mem).await;
    assert!(reason.ends_with(&names_read_back_1()), "{reason}");
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(r)), "{body}");
}

/// Session 3's start, refused because the object at session 2's read-back key (the copy the service chose) was written over; the
/// machine's catch hands the failure to `recover`. Returns the failed session and the loop state of session 3.
async fn third_start_refused(mem: &Mem) -> (Value, Value) {
    mem.put_version(&s3::recovery_bundle_key(RUN, 2), bundle(&sha('4')));
    let err = call(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t3", "staged": staged(), "slice": 3}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.error_type(), "RunSessionInvalid", "{err}");
    let refused =
        json!({"turn": {}, "failure": {"Error": err.error_type(), "Cause": err.to_string()}});
    let loop3 = json!({"slice": 3, "lost": 2, "empty": 0, "continue": true});
    call(
        mem,
        json!({"op": "recover", "runId": RUN, "session": refused, "loop": loop3}),
    )
    .await
    .unwrap();
    (refused, loop3)
}

/// Ruling 2 of the sixth review: session 3's start is refused because session 2's read-back copy, the one the service chose, was
/// written over; no time is left, so the run ends on session 3 with the cause `restore-failed`, and the user's keep-the-work cancel
/// lands before the delivery. The delivery gives r, the files read back from session 1, the reason names `--read-back 1`, and the detail
/// says that the read-back copy of session 2 was written over, as on every other path.
#[tokio::test]
async fn d864r1fix6_refused_start_then_cancel() {
    let (s, r) = (sha('5'), sha('6'));
    let mem = third_session_planned(&s, &r, None, true).await;
    let (refused, loop3) = third_start_refused(&mem).await;
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(&mem, refused.clone(), loop3).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "TRIGGER PRESENT: no time is left: {out}"
    );
    assert_eq!(
        end_of(&mem, 3)["lostCause"],
        json!("restore-failed"),
        "TRIGGER PRESENT: the refused start is a start that could not use the copy"
    );
    mem.set_cancel(CANCEL_AT);
    let p = plan_delivery(&mem, refused, out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(r),
        "the files read back from session 1: {p}"
    );
    let detail = p["detail"].as_str().unwrap_or_default().to_string();
    assert_eq!(detail.matches(WRITTEN_OVER_2_FROM_1).count(), 1, "{p}");
    assert!(
        detail.ends_with(run_session::plan_delivery::READ_BACK_SENTENCE),
        "{p}"
    );
    let reason = blocked_reason(&mem).await;
    assert!(reason.ends_with(&names_read_back_1()), "{reason}");
    let (code, body) = pulled(&mem, Some(1)).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(r)), "{body}");
}

/// Ruling 3 of the sixth review: four sessions. Session 2's read-back copy, the one the service chose, was written over, so session 3's
/// start was refused (`restore-failed`) and session 4 started from the saved copy s alone (its plan names no `recovery`). Session 4 was
/// lost before it saved anything, and the third lost session in a row ends the run on session 4. The delivery gives s, the copy session
/// 4 started from, and the blocked reason names that same copy (`--snapshot`, which the plain route answers with s), never
/// `--read-back 1`.
#[tokio::test]
async fn d864r1fix6_four_sessions_restore_failed_between() {
    let (s, r) = (sha('5'), sha('6'));
    let mem = third_session_planned(&s, &r, None, true).await;
    let (refused, loop3) = third_start_refused(&mem).await;
    let out = next_slice(&mem, refused, loop3).await;
    assert_eq!(
        (out["continue"].clone(), out["lost"].clone()),
        (json!(true), json!(2)),
        "TRIGGER PRESENT: session 4 is planned: {out}"
    );
    assert_eq!(end_of(&mem, 3)["lostCause"], json!("restore-failed"));
    let plan4 = plan_of(&mem, 4);
    assert!(plan4.get("recovery").is_none(), "TRIGGER PRESENT: {plan4}");
    assert_eq!(
        plan4["restore"]["head"],
        json!(s),
        "TRIGGER PRESENT: {plan4}"
    );
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t4", "staged": staged(), "slice": 4}),
    )
    .await
    .unwrap();
    mem.recover_answers(
        &json!({"attemptId": "<attempt>", "runId": RUN, "session": 4, "recovered": false,
        "reason": "no-tree", "tookMs": 9, "agentdVersion": "0.1.0"}),
    );
    let loop4 = json!({"slice": 4, "lost": 2, "empty": 0, "continue": true});
    call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": loop4}),
    )
    .await
    .unwrap();
    // Issue 1402: no count of lost sessions ends a run, the time does: the run has no time left for another session.
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(&mem, silence(), loop4).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "TRIGGER PRESENT: the run ends on session 4: {out}"
    );
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(s),
        "the copy session 4 started from: {p}"
    );
    let reason = blocked_reason(&mem).await;
    assert!(!reason.contains("--read-back"), "{reason}");
    assert!(
        reason.contains(&format!("`ham pull {RUN} --snapshot`")),
        "{reason}"
    );
    let (code, body) = pulled(&mem, None).await;
    assert_eq!((code, body["headSha"].clone()), (200, json!(s)), "{body}");
}

/// Review of the sixth follow-up, ruling 1 on the other route: the run ends on session 1, whose own read is the copy the service chose,
/// with no version stored, and that object was written over with a bundle of another commit. The delivery judges it by the same rule
/// as the blocked reason: it is not delivered as the read-back copy; the saved copy s is, which the reason names with `--snapshot`.
#[tokio::test]
async fn d864r1fix6_ending_read_no_version_written_over() {
    let (s, r) = (sha('5'), sha('6'));
    let key = s3::recovery_bundle_key(RUN, 1);
    let (mem, out, version) = ended_on_its_read_back_slice(&s, &r, false).await;
    assert!(version.is_none(), "TRIGGER PRESENT: no version is stored");
    mem.put_blob(&s3::snapshot_bundle_key_t(RUN, 1), bundle(&s));
    mem.put_blob(&key, bundle(&sha('9')));
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["headSha"],
        json!(s),
        "the saved copy, never the object written over the chosen copy: {p}"
    );
    let evidence = record(&mem, &s3::evidence_key(RUN)).unwrap();
    assert_ne!(evidence["sourceKey"], json!(key), "{evidence}");
    assert_eq!(
        p["detail"]
            .as_str()
            .unwrap_or_default()
            .matches(WRITTEN_OVER_1)
            .count(),
        1,
        "{p}"
    );
    let reason = blocked_reason(&mem).await;
    assert!(
        reason.contains(&format!("`ham pull {RUN} --snapshot`")),
        "{reason}"
    );
}

/// The payloads of the events that announce a lost session.
fn lost_events(mem: &Mem) -> Vec<Value> {
    mem.events()
        .into_iter()
        .filter(|(t, v)| t == "run.waiting" && v["kind"] == "session-lost")
        .map(|(_, v)| v)
        .collect()
}

/// Issue 864 (R1): the event of the lost session names what the delivery delivers. Plan 3 names session 2's read-back copy with no
/// version, and that object is written over with a bundle of another commit after session 3 started and before `next-slice` 3. The
/// delivery's chooser (`restored_or_went_on_from`, the header rule of `copy_intact` and the `went_on_from` fallback) delivers r, the files
/// read back from session 1, so the event's `readBackSession` must name session 1, never session 2, whose object only exists.
#[tokio::test]
async fn i864r1_the_lost_event_names_the_session_whose_files_the_delivery_takes() {
    let (s, r) = (sha('5'), sha('6'));
    let key2 = s3::recovery_bundle_key(RUN, 2);
    let mem = third_session_planned(&s, &r, None, false).await;
    assert!(
        plan_of(&mem, 3)["recovery"].get("versionId").is_none(),
        "TRIGGER PRESENT: plan 3 names no version"
    );
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t3", "staged": staged(), "slice": 3}),
    )
    .await
    .unwrap();
    mem.recover_answers(
        &json!({"attemptId": "<attempt>", "runId": RUN, "session": 3, "recovered": false,
        "reason": "no-tree", "tookMs": 9, "agentdVersion": "0.1.0"}),
    );
    let loop3 = json!({"slice": 3, "lost": 2, "empty": 0, "continue": true});
    call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": loop3}),
    )
    .await
    .unwrap();
    mem.put_blob(&key2, bundle(&sha('4')));
    mem.set_now_ms(mem.now_ms() + 8_000_000);
    let out = next_slice(&mem, silence(), loop3).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "TRIGGER PRESENT: the run ends on session 3: {out}"
    );
    let p = plan_delivery(&mem, silence(), out).await;
    assert_eq!(
        p["headSha"],
        json!(r),
        "TRIGGER PRESENT: the delivery takes the files read back from session 1: {p}"
    );
    let events = lost_events(&mem);
    let e = events
        .iter()
        .find(|e| e["session"] == 3)
        .unwrap_or_else(|| panic!("no event of session 3: {events:?}"));
    assert_eq!(
        e["delivers"],
        json!(ham_core::lost_session::DELIVERS_COPY),
        "{e}"
    );
    assert_eq!(
        e["readBackSession"],
        json!(1),
        "the event names the session whose files the delivery takes: {e}"
    );
}
