//! The files a run was started with that `ham` uploaded leave the stage's bucket at the run's end, unless its start asked to keep them.
// Issue 1157, point 6: before, they stayed under runs/<run>/input/upload/ until the stage's teardown. The ends are the delivery
// (finalize), the move to blocked (mark-blocked) and the end of an execution the run did not finish (run-ended).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::DirectOutcome;
use harness_protocol::store::s3;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::run_ended::{parse_run_end, reap};
use serde_json::{Value, json};
use support::fakes::*;

const PROMPT: &str = "Read the data file and add a test for it";
/// Another run of the stage, whose own uploaded file must stay.
const OTHER: &str = "01K6A0000000000000000000S7";
const MACHINE: &str = "arn:aws:states:us-east-1:000000000000:stateMachine:hamh-direct-run";
const NAMES: [&str; 2] = ["data.bin", "big.csv"];

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A repository run started with two files `ham` uploaded (the Run item names their number), with the members `extra` in its stored
/// request, and a file of another run under that run's own upload prefix.
fn with_uploads(extra: Value) -> Mem {
    let mem = Mem::default();
    mem.seed_with_members(repo_target(), PROMPT, MODEL, extra);
    mem.set_run_uploads(2);
    for (i, name) in NAMES.iter().enumerate() {
        mem.put_blob(
            &s3::upload_key(RUN, name),
            vec![u8::try_from(i).unwrap(); 16],
        );
    }
    mem.put_blob(&s3::upload_key(OTHER, "data.bin"), vec![9; 16]);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("Done."), true));
    mem
}

fn left(mem: &Mem) -> usize {
    NAMES
        .iter()
        .filter(|n| mem.blob(&s3::upload_key(RUN, n)).is_some())
        .count()
}

/// The rest of the bucket is untouched: the stored request and the other run's upload.
fn assert_the_rest_stays(mem: &Mem) {
    assert!(
        mem.blob(&s3::request_key(RUN)).is_some(),
        "the stored request stays"
    );
    assert!(
        mem.blob(&s3::upload_key(OTHER, "data.bin")).is_some(),
        "another run's upload stays"
    );
}

async fn delivered(mem: &Mem) {
    let plan = call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    call(
        mem,
        json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": {"pass": true, "violations": []},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}}),
    )
    .await
    .unwrap();
}

async fn blocked(mem: &Mem) {
    call(
        mem,
        json!({"op": "mark-blocked", "runId": RUN,
            "state": {"failure": {"Error": "States.TaskFailed", "Cause": "boom"}}}),
    )
    .await
    .unwrap();
}

async fn aborted(mem: &Mem) {
    let end = parse_run_end(
        &json!({"source": "aws.states", "detail-type": "Step Functions Execution Status Change",
            "detail": {"status": "ABORTED", "name": RUN, "stateMachineArn": MACHINE, "executionArn": "x"}}),
        MACHINE,
    )
    .unwrap();
    reap(&mem.deps(), &end).await.unwrap();
}

#[tokio::test]
async fn i1157_a_delivered_run_leaves_no_uploaded_file() {
    let mem = with_uploads(json!({}));
    assert_eq!(left(&mem), 2);
    delivered(&mem).await;
    assert_eq!(
        left(&mem),
        0,
        "TRIGGER PRESENT: the delivered run's uploads are deleted"
    );
    assert_the_rest_stays(&mem);
}

#[tokio::test]
async fn i1157_a_blocked_run_leaves_no_uploaded_file() {
    let mem = with_uploads(json!({}));
    blocked(&mem).await;
    assert_eq!(left(&mem), 0);
    assert_the_rest_stays(&mem);
}

#[tokio::test]
async fn i1157_a_run_whose_execution_ended_leaves_no_uploaded_file() {
    let mem = with_uploads(json!({}));
    aborted(&mem).await;
    assert_eq!(left(&mem), 0);
    assert_the_rest_stays(&mem);
}

// Issue 1157, point 6: the deletion lists the run's upload prefix page by page, so a run with more files than one listing page leaves
// none.
#[tokio::test]
async fn i1157_a_delivered_run_with_more_uploads_than_one_listing_page_leaves_none() {
    let mem = Mem::default();
    mem.seed_with_members(repo_target(), PROMPT, MODEL, json!({}));
    let n: u32 = 1005;
    mem.set_run_uploads(n);
    for i in 0..n {
        mem.put_blob(&s3::upload_key(RUN, &format!("f{i:04}.bin")), vec![1; 4]);
    }
    mem.put_blob(&s3::upload_key(OTHER, "data.bin"), vec![9; 16]);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("Done."), true));
    delivered(&mem).await;
    let left = (0..n)
        .filter(|i| {
            mem.blob(&s3::upload_key(RUN, &format!("f{i:04}.bin")))
                .is_some()
        })
        .count();
    assert_eq!(left, 0, "every page of the listing is deleted");
    assert_the_rest_stays(&mem);
}

// Issue 1157, point 6: only `true` keeps the files; a stored request that holds `keepUploads: false` keeps nothing.
#[tokio::test]
async fn i1157_keep_uploads_false_in_the_stored_request_deletes_them() {
    let mem = with_uploads(json!({"keepUploads": false}));
    delivered(&mem).await;
    assert_eq!(left(&mem), 0, "false is no keep");
    assert_the_rest_stays(&mem);
}

#[tokio::test]
async fn i1157_a_run_whose_start_kept_its_uploads_keeps_them() {
    let mem = with_uploads(json!({"keepUploads": true}));
    blocked(&mem).await;
    assert_eq!(left(&mem), 2, "--keep-uploads keeps them");
    let mem = with_uploads(json!({"keepUploads": true}));
    delivered(&mem).await;
    assert_eq!(left(&mem), 2);
}

#[tokio::test]
async fn i1157_a_run_without_uploads_has_nothing_deleted() {
    let mem = Mem::default();
    mem.seed(repo_target(), PROMPT, MODEL);
    mem.put_blob(&s3::upload_key(RUN, "data.bin"), vec![1; 16]);
    mem.put_bundle();
    blocked(&mem).await;
    assert!(
        mem.blob(&s3::upload_key(RUN, "data.bin")).is_some(),
        "a Run item that names no uploads deletes nothing"
    );
}

#[tokio::test]
async fn i1157_a_delete_that_fails_never_fails_the_end() {
    let mem = with_uploads(json!({}));
    mem.fail(
        "delete",
        RunSessionError::Unavailable("AccessDenied".into()),
    );
    blocked(&mem).await;
    assert_eq!(
        mem.run().status,
        harness_protocol::goal::GoalStatus::Blocked
    );
    assert_eq!(
        left(&mem),
        1,
        "the other file is deleted; the end itself succeeded"
    );
}

#[tokio::test]
async fn i1157_a_listing_that_fails_keeps_the_files_and_never_fails_the_end() {
    let mem = with_uploads(json!({}));
    mem.fail("list", RunSessionError::Unavailable("AccessDenied".into()));
    aborted(&mem).await;
    assert_eq!(
        mem.run().status,
        harness_protocol::goal::GoalStatus::Cleared
    );
    assert_eq!(
        left(&mem),
        2,
        "nothing could be listed, so nothing was deleted"
    );
}

/// What decides at a run's end whether its uploads stay, from the read of the stored request: the request's own `keepUploads`, and a
/// request that is missing or cannot be read keeps them, with the words of the log line.
#[test]
fn i1157_the_uploads_stay_when_the_request_asks_or_cannot_be_read() {
    use run_session::finalize::uploads_stay;
    let plain = br#"{"prompt": "p", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-sonnet-5-5", "rules": []}"#;
    let kept = br#"{"prompt": "p", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-sonnet-5-5", "rules": [], "keepUploads": true}"#;
    assert_eq!(uploads_stay(Ok(Some(plain.to_vec()))), (false, None));
    assert_eq!(uploads_stay(Ok(Some(kept.to_vec()))), (true, None));
    let (stay, why) = uploads_stay(Ok(Some(b"not a request".to_vec())));
    assert!(
        stay && why.as_deref().is_some_and(|w| w.contains("cannot be read")),
        "{why:?}"
    );
    let (stay, why) = uploads_stay(Ok(None));
    assert!(
        stay && why.as_deref().is_some_and(|w| w.contains("missing")),
        "{why:?}"
    );
    let (stay, why) = uploads_stay(Err(RunSessionError::Unavailable("AccessDenied".into())));
    assert!(
        stay && why.as_deref().is_some_and(|w| w.contains("AccessDenied")),
        "{why:?}"
    );
}

/// A store with only the methods every store has: its delete reports it cannot delete.
struct Bare;

impl run_session::ports::Blobs for Bare {
    async fn get(&self, _key: &str) -> run_session::ports::Res<Option<Vec<u8>>> {
        Ok(None)
    }
    async fn exists(&self, _key: &str) -> run_session::ports::Res<bool> {
        Ok(false)
    }
    async fn put_if_absent(&self, _key: &str, _body: &[u8]) -> run_session::ports::Res<bool> {
        Ok(true)
    }
}

#[tokio::test]
async fn i1157_a_store_that_cannot_delete_says_so() {
    use run_session::ports::Blobs;
    let e = Bare
        .delete("runs/x/input/upload/data.bin")
        .await
        .unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable");
}
