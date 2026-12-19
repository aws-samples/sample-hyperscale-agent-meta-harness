//! Issue 1176: the files of a start that keeps waiting for its uploads leave the bucket by a stated rule.
//!
//! A start whose request lists `uploads` answers `202` until every file is there, and nothing is started (issue 1146); a client that never
//! comes back leaves the files it did upload, and no end of a run comes to delete them (issue 1157 deletes at a run's end). The presigned PUT
//! of a waiting start now signs the tag `hamh-upload=waiting` (`x-amz-tagging`), which the bucket's lifecycle rule `expire-waiting-uploads`
//! expires (`infra/test/i1176-waiting-uploads.test.ts` holds the rule to the constants of `direct.rs`). When every file is there, control-api sets the
//! tag of each one to `hamh-upload=started` before it starts the run, so the files of a run that started are never expired by that rule. A
//! start that keeps its uploads (`keepUploads: true`, `--keep-uploads` or `run.keep_uploads`) signs no tag and is never expired.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use chat_support::{ME, SONNET, World, deps, request};
use control_api::aws::{S3Blobs, SfnExecution};
use control_api::direct::{
    UPLOAD_TAG_KEY, UPLOAD_TAG_STARTED, UPLOAD_TAG_WAITING, WAITING_UPLOADS_EXPIRE_DAYS,
};
use control_api::handler::{Blobs, Execution, StoreError};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::time::Duration;

/// The SHA-256 of the seven bytes `launch!`.
const SHA: &str = "304ee9ca05b8865f152893529c76c724d8fc06e3e5b8fb3403ad85e285663efd";

fn body(names: &[&str], keep: bool) -> Value {
    let mut b = json!({
        "prompt": "Read the data files and add a test for them",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": [],
        "uploads": names.iter().map(|n| json!({"name": n, "size": 7, "sha256": SHA})).collect::<Vec<_>>(),
    });
    if keep {
        b["keepUploads"] = json!(true);
    }
    b
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

/// What S3 does with the PUT `ham` sends to the URL of a 202: the object, with the tag set of its `x-amz-tagging` header when it has one.
fn client_put(w: &World, run: &str, answer: &Value) {
    let upload = &answer["upload"];
    let key = s3::upload_key(run, upload["name"].as_str().unwrap());
    w.objects
        .lock()
        .unwrap()
        .insert(key.clone(), b"launch!".to_vec());
    if let Some(tagging) = upload["headers"]["x-amz-tagging"].as_str() {
        w.object_tags
            .lock()
            .unwrap()
            .insert(key, tagging.to_string());
    }
}

fn tag_of(w: &World, run: &str, name: &str) -> Option<String> {
    w.object_tags
        .lock()
        .unwrap()
        .get(&s3::upload_key(run, name))
        .cloned()
}

/// The tag set of a file the stage still waits beside (`direct::UPLOAD_TAG_KEY`, `UPLOAD_TAG_WAITING`; the bucket's rule names the same pair).
fn waiting() -> String {
    "hamh-upload=waiting".to_string()
}

/// The tag set of a file of a run that started (`direct::UPLOAD_TAG_STARTED`), which the waiting rule never expires.
fn started() -> String {
    "hamh-upload=started".to_string()
}

#[test]
fn i1176_the_tag_and_the_days_are_the_stated_rule() {
    assert_eq!(
        (UPLOAD_TAG_KEY, UPLOAD_TAG_WAITING, UPLOAD_TAG_STARTED),
        ("hamh-upload", "waiting", "started")
    );
    assert_eq!(waiting(), format!("{UPLOAD_TAG_KEY}={UPLOAD_TAG_WAITING}"));
    assert_eq!(started(), format!("{UPLOAD_TAG_KEY}={UPLOAD_TAG_STARTED}"));
    assert_eq!(WAITING_UPLOADS_EXPIRE_DAYS, 7);
}

#[tokio::test]
async fn i1176_the_put_of_a_waiting_start_carries_the_waiting_tag() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], false);
    let (status, first) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{first}");
    assert_eq!(
        first["upload"]["headers"]["x-amz-tagging"],
        json!(waiting()),
        "{first}"
    );
    let run = first["runId"].as_str().unwrap().to_string();
    client_put(&w, &run, &first);
    // The client never comes back for the second file: the start stays waiting, nothing started, and the one file it uploaded carries the
    // tag that the bucket's rule expires.
    assert!(w.started.lock().unwrap().is_empty());
    assert_eq!(tag_of(&w, &run, "a.tgz"), Some(waiting()));
    assert_eq!(tag_of(&w, &run, "b.tgz"), None, "never uploaded");
    assert_eq!(
        w.count("tag "),
        0,
        "nothing is re-tagged while the start waits"
    );
}

#[tokio::test]
async fn i1176_every_file_is_tagged_started_before_the_run_starts() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], false);
    let (_, first) = start(&w, "k1", &b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    client_put(&w, &run, &first);
    let (status, second) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{second}");
    assert_eq!(second["upload"]["name"], "b.tgz");
    client_put(&w, &run, &second);
    let (status, third) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{third}");
    assert_eq!(w.started.lock().unwrap().clone(), vec![run.clone()]);
    for name in ["a.tgz", "b.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(started()), "{name}");
    }
    // The tags are written before the execution starts.
    let calls = w.calls.lock().unwrap().clone();
    let last_tag = calls.iter().rposition(|c| c.starts_with("tag ")).unwrap();
    let start_at = calls.iter().position(|c| c.starts_with("start ")).unwrap();
    assert!(last_tag < start_at, "{calls:?}");
}

#[tokio::test]
async fn i1176_a_tag_write_that_fails_answers_503_and_starts_nothing() {
    let w = World::default();
    let b = body(&["a.tgz"], false);
    let (_, first) = start(&w, "k1", &b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    client_put(&w, &run, &first);
    w.tag_down.store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 503, "{v}");
    assert!(w.started.lock().unwrap().is_empty());
    assert_eq!(tag_of(&w, &run, "a.tgz"), Some(waiting()));
    // The same start again, once the store answers, tags the file and starts the run.
    w.tag_down.store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(tag_of(&w, &run, "a.tgz"), Some(started()));
}

/// A file an older stage took for a start that still waits: the PUT it presigned carried no `x-amz-tagging`, so the object has no tag.
fn older_stage_put(w: &World, run: &str, name: &str) {
    w.objects
        .lock()
        .unwrap()
        .insert(s3::upload_key(run, name), b"launch!".to_vec());
}

/// Review of issue 1176: a stage before this change took `a.tgz` and `b.tgz` of a start that still waits, with no tag, and the bucket's
/// waiting rule never selects them. The next 202 gives each listed file that is there and has no `hamh-upload` tag the waiting tag.
/// A file that already has one is left as it is, and the walk stops there: `ham` uploads in the order of the request, so the files after
/// it were taken by this stage with the tag.
#[tokio::test]
async fn i1176_a_202_gives_an_older_stages_untagged_files_the_waiting_tag() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz", "c.tgz", "d.tgz"], false);
    let (status, first) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{first}");
    let run = first["runId"].as_str().unwrap().to_string();
    older_stage_put(&w, &run, "a.tgz");
    older_stage_put(&w, &run, "b.tgz");
    assert_eq!(tag_of(&w, &run, "a.tgz"), None);
    let (status, next) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{next}");
    assert_eq!(next["upload"]["name"], "c.tgz");
    for name in ["a.tgz", "b.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(waiting()), "{name}");
    }
    assert_eq!(tag_of(&w, &run, "c.tgz"), None, "not there yet");
    // This stage's PUT of c.tgz carries the tag; the next 202 finds a.tgz tagged and writes nothing.
    client_put(&w, &run, &next);
    let writes = w.count("tag ");
    let (status, last) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{last}");
    assert_eq!(last["upload"]["name"], "d.tgz");
    assert_eq!(w.count("tag "), writes, "nothing tagged twice");
    for name in ["a.tgz", "b.tgz", "c.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(waiting()), "{name}");
    }
    // Every file there: the run starts and every file is tagged started.
    client_put(&w, &run, &last);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{v}");
    for name in ["a.tgz", "b.tgz", "c.tgz", "d.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(started()), "{name}");
    }
}

/// Review of issue 1176: a start that keeps its uploads never tags an older stage's files either.
#[tokio::test]
async fn i1176_a_202_of_a_start_that_keeps_its_uploads_tags_no_older_file() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], true);
    let (_, first) = start(&w, "k1", &b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    older_stage_put(&w, &run, "a.tgz");
    let (status, next) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{next}");
    assert_eq!(tag_of(&w, &run, "a.tgz"), None);
    assert_eq!(w.count("tag "), 0);
}

/// Review of issue 1176: a tag store that does not answer leaves the older files as they are and still answers the 202, so the client can
/// go on uploading; the next 202 tries again.
#[tokio::test]
async fn i1176_a_202_answers_when_the_older_files_cannot_be_tagged() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], false);
    let (_, first) = start(&w, "k1", &b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    older_stage_put(&w, &run, "a.tgz");
    w.tag_down.store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, next) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{next}");
    assert_eq!(next["upload"]["name"], "b.tgz");
    assert_eq!(tag_of(&w, &run, "a.tgz"), None);
    w.tag_down.store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, _) = start(&w, "k1", &b).await;
    assert_eq!(status, 202);
    assert_eq!(tag_of(&w, &run, "a.tgz"), Some(waiting()));
}

/// Every file is there and has its waiting tag; the start of the next call will tag them `started`.
async fn every_file_there(w: &World, key: &str, b: &Value, names: &[&str]) -> String {
    let (_, first) = start(w, key, b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    client_put(w, &run, &first);
    for _ in 1..names.len() {
        let (status, next) = start(w, key, b).await;
        assert_eq!(status, 202, "{next}");
        client_put(w, &run, &next);
    }
    for name in names {
        assert_eq!(tag_of(w, &run, name), Some(waiting()), "{name}");
    }
    run
}

/// Review of issue 1176: the second of two tag writes fails. The first file was already tagged `started`, and no run started to delete
/// it at its end; the call puts the waiting tag back on every file it tagged before it answers 503, so the bucket's rule still expires
/// them when the caller never sends the start again.
#[tokio::test]
async fn i1176_a_second_tag_write_that_fails_puts_the_waiting_tag_back_on_the_first() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], false);
    let run = every_file_there(&w, "k1", &b, &["a.tgz", "b.tgz"]).await;
    *w.tag_fail_key.lock().unwrap() = Some(s3::upload_key(&run, "b.tgz"));
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 503, "{v}");
    assert!(w.started.lock().unwrap().is_empty());
    assert!(w.held.lock().unwrap().is_empty());
    assert_eq!(tag_of(&w, &run, "a.tgz"), Some(waiting()));
    assert_eq!(tag_of(&w, &run, "b.tgz"), Some(waiting()));
    // The file whose write failed is put back too: a write that failed in its answer may have been applied.
    let calls = w.calls.lock().unwrap().clone();
    assert!(
        calls.contains(&format!(
            "tag {} {}",
            s3::upload_key(&run, "b.tgz"),
            waiting()
        )),
        "{calls:?}"
    );
    // The same start again, once the store answers, tags both files and starts the run.
    *w.tag_fail_key.lock().unwrap() = None;
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(w.started.lock().unwrap().clone(), vec![run.clone()]);
    for name in ["a.tgz", "b.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(started()), "{name}");
    }
}

/// Review of issue 1176: both tags are written and the start of the execution is refused, so no run started. The call puts the waiting
/// tag back on both files before its 503.
#[tokio::test]
async fn i1176_a_start_that_is_refused_after_both_tags_puts_the_waiting_tag_back() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], false);
    let run = every_file_there(&w, "k1", &b, &["a.tgz", "b.tgz"]).await;
    *w.start_fails.lock().unwrap() = Some(StoreError::NotSetUp(
        "the run machine refused the start".into(),
    ));
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 503, "{v}");
    assert!(w.started.lock().unwrap().is_empty());
    // Both files were tagged started, then the start was asked for, then both got the waiting tag back.
    let calls = w.calls.lock().unwrap().clone();
    let start_at = calls.iter().position(|c| c.starts_with("start ")).unwrap();
    for name in ["a.tgz", "b.tgz"] {
        let key = s3::upload_key(&run, name);
        let set = calls
            .iter()
            .position(|c| *c == format!("tag {key} {}", started()))
            .unwrap();
        assert!(set < start_at, "{calls:?}");
        assert_eq!(tag_of(&w, &run, name), Some(waiting()), "{name}");
    }
    // The same start again, once the stage takes it, tags both files and starts the run.
    *w.start_fails.lock().unwrap() = None;
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{v}");
    for name in ["a.tgz", "b.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(started()), "{name}");
    }
}

/// Review of issue 1176: a held run's hold is refused after both tags are written; the waiting tag comes back as for a run.
#[tokio::test]
async fn i1176_a_hold_that_is_refused_after_both_tags_puts_the_waiting_tag_back() {
    let w = World::default();
    let mut b = body(&["a.tgz", "b.tgz"], false);
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30 * 86_400;
    b["startWhen"] = json!({"at": control_api::ids::rfc3339(secs)});
    let run = every_file_there(&w, "k1", &b, &["a.tgz", "b.tgz"]).await;
    *w.start_fails.lock().unwrap() = Some(StoreError::NotSetUp(
        "the run machine has no hold machine beside it".into(),
    ));
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 503, "{v}");
    assert!(w.held.lock().unwrap().is_empty());
    for name in ["a.tgz", "b.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(waiting()), "{name}");
    }
}

/// Review of issue 1176, rule (a): a start whose answer is lost (a timeout, a fault of the service) may have started the run, and a held
/// run may need its files for most of a year. The files keep `started`, which the waiting rule never expires; the bucket's rule for
/// `started` (`expire-started-uploads`, `infra/test/i1176-waiting-uploads.test.ts`) removes them after the longest hold and run.
#[tokio::test]
async fn i1176_a_start_whose_answer_is_lost_keeps_the_started_tag() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], false);
    let run = every_file_there(&w, "k1", &b, &["a.tgz", "b.tgz"]).await;
    *w.start_fails.lock().unwrap() =
        Some(StoreError::Unavailable("dispatch failure: timeout".into()));
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 503, "{v}");
    for name in ["a.tgz", "b.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(started()), "{name}");
    }
}

/// Review of issue 1176, rule (a), across calls: an earlier call tagged every file `started` and its start's answer was lost, so the run
/// may hold now. A later call of the same start whose tag write fails must not put the waiting tag back: the files were `started` before
/// it wrote anything, so they keep that tag (the 450-day rule removes them if no run came).
#[tokio::test]
async fn i1176_a_failed_tag_write_after_a_lost_start_answer_keeps_the_started_tag() {
    let w = World::default();
    let b = body(&["a.tgz", "b.tgz"], false);
    let run = every_file_there(&w, "k1", &b, &["a.tgz", "b.tgz"]).await;
    *w.start_fails.lock().unwrap() =
        Some(StoreError::Unavailable("dispatch failure: timeout".into()));
    let (status, _) = start(&w, "k1", &b).await;
    assert_eq!(status, 503);
    *w.start_fails.lock().unwrap() = None;
    *w.tag_fail_key.lock().unwrap() = Some(s3::upload_key(&run, "b.tgz"));
    let (status, v) = start(&w, "k1", &b).await;
    // The files were started already, so this call writes no tag (the write of b.tgz would fail) and starts the run again, which Step
    // Functions answers as the same execution.
    assert_ne!(status, 202, "{v}");
    assert!(
        !w.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains(&waiting())),
        "no waiting tag is written"
    );
    for name in ["a.tgz", "b.tgz"] {
        assert_eq!(tag_of(&w, &run, name), Some(started()), "{name}");
    }
}

fn replay(responses: Vec<(u16, &str)>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(status, body)| {
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    http::Response::builder()
                        .status(status)
                        .header("content-type", "application/x-amz-json-1.0")
                        .body(SdkBody::from(body.to_string()))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

fn sfn(r: &StaticReplayClient) -> SfnExecution {
    SfnExecution {
        client: aws_sdk_sfn::Client::from_conf(
            aws_sdk_sfn::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_sfn::config::Region::new("us-west-2"))
                .credentials_provider(aws_sdk_sfn::config::Credentials::for_tests())
                .retry_config(aws_sdk_sfn::config::retry::RetryConfig::disabled())
                .http_client(r.clone())
                .build(),
        ),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-run"
            .into(),
        ssm: aws_sdk_ssm::Client::from_conf(
            aws_sdk_ssm::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_ssm::config::Region::new("us-west-2"))
                .credentials_provider(aws_sdk_ssm::config::Credentials::for_tests())
                .http_client(replay(vec![]))
                .build(),
        ),
        quotas: aws_sdk_servicequotas::Client::from_conf(
            aws_sdk_servicequotas::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_servicequotas::config::Region::new("us-west-2"))
                .credentials_provider(aws_sdk_servicequotas::config::Credentials::for_tests())
                .http_client(replay(vec![]))
                .build(),
        ),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    }
}

/// Review of issue 1176: Step Functions refuses a start with one of the errors StartExecution lists (the execution quota, a machine that
/// does not exist): nothing started, and the adapter says so, so the route puts the waiting tag back. A throttle and a fault of the
/// service stay `Unavailable`: an earlier attempt of the SDK may have started the execution.
#[tokio::test]
async fn i1176_the_step_functions_adapter_tells_a_refused_start_from_a_lost_answer() {
    let limit = r#"{"__type": "ExecutionLimitExceeded", "message": "too many executions"}"#;
    let missing = r#"{"__type": "StateMachineDoesNotExist", "message": "no such machine"}"#;
    let throttled = r#"{"__type": "ThrottlingException", "message": "Rate exceeded"}"#;
    let fault = r#"{"__type": "InternalFailure", "message": "try again"}"#;
    let r = replay(vec![
        (400, limit),
        (400, missing),
        (400, throttled),
        (500, fault),
    ]);
    let x = sfn(&r);
    let input = json!({"runId": "R1"});
    let e = x.start("R1", &input).await.unwrap_err();
    assert!(
        !matches!(e, StoreError::Unavailable(_))
            && e.to_string().contains("ExecutionLimitExceeded"),
        "a refused start is not a store that did not answer: {e:?}"
    );
    let e = x.start_hold("R1", &input).await.unwrap_err();
    assert!(
        !matches!(e, StoreError::Unavailable(_))
            && e.to_string().contains("StateMachineDoesNotExist"),
        "a refused hold is not a store that did not answer: {e:?}"
    );
    let e = x.start("R1", &input).await.unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
    let e = x.start("R1", &input).await.unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
}

#[tokio::test]
async fn i1176_a_start_that_keeps_its_uploads_signs_no_tag_and_rewrites_none() {
    let w = World::default();
    let b = body(&["a.tgz"], true);
    let (status, first) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{first}");
    assert!(
        first["upload"]["headers"].get("x-amz-tagging").is_none(),
        "{first}"
    );
    let run = first["runId"].as_str().unwrap().to_string();
    client_put(&w, &run, &first);
    assert_eq!(tag_of(&w, &run, "a.tgz"), None);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(w.count("tag "), 0);
}

#[tokio::test]
async fn i1176_the_presigned_put_signs_the_tag() {
    let creds = aws_sdk_s3::config::Credentials::new(
        "AKIDTESTONLY",
        "test-secret-not-a-key",
        None,
        None,
        "test",
    );
    let b = S3Blobs {
        client: aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_s3::config::Region::new("us-west-2"))
                .credentials_provider(creds.clone())
                .build(),
        ),
        bucket: "hamh-test-harness-bucket".into(),
        credentials: Some(aws_sdk_s3::config::SharedCredentialsProvider::new(creds)),
        signer: None,
    };
    let key = "runs/01K6A0000000000000000000S7/input/upload/launch.tgz";
    let hash = "ME7pygW4hl8VKJNSnHbHJNj8BuPluPs0A62F4oVmPv0=";
    let out = b
        .presign_put(key, 7, hash, Some(&waiting()), Duration::from_secs(900))
        .await
        .unwrap();
    assert_eq!(
        out.headers.get("x-amz-tagging").map(String::as_str),
        Some("hamh-upload=waiting")
    );
    let signed = out
        .url
        .split_once('?')
        .unwrap()
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix("X-Amz-SignedHeaders="))
        .unwrap()
        .to_string();
    assert!(
        signed.split("%3B").any(|h| h == "x-amz-tagging"),
        "the tag is signed: {signed}"
    );
    // Without a tag the PUT is the one of before.
    let plain = b
        .presign_put(key, 7, hash, None, Duration::from_secs(900))
        .await
        .unwrap();
    assert!(!plain.headers.contains_key("x-amz-tagging"));
}
