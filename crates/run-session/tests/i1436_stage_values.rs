//! Issue 1436: run-session reads the stage's deploy-only values the way control-api does on a stage whose deploy wrote them. The deploy writes the
//! function's own variable `HAMH_STAGE_DEPLOYED` (`{"v":1,"runtimeArn":..,"instancesRuntimeArn":..,"capacityProvider":..,"protocols":{..}}`), and the
//! deploy lock is the harness table item `STAGE#deploy-lock` / `META`, read with one consistent GetItem. These tests drive the wired Lambda
//! (`wiring::wire` over recorded exchanges, as `i1429_stage_reads.rs` does, and `wiring::wire_with` where a test reads the lines) through the
//! `Sessions` calls alone: with the variable a burst of session starts and hold looks makes no `GetParameter` call; without it, or with a value of
//! another form, the reads are the parameters' as before, one `stageValuesFrom` line each.
#![allow(clippy::unwrap_used)]

use super::i1429_stage_reads::{
    ARN, INSTANCES_ARN, INSTANCES_PARAMETER, LOCK_PARAMETER, PROVIDER, PROVIDER_PARAMETER,
    RUNTIME_PARAMETER, env, lock_at_work, not_found, now_epoch_s, value,
};
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use run_session::ports::{Sessions, StageLock};
use run_session::wiring::{LambdaDeps, wire, wire_with};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const SSM: &str = "application/x-amz-json-1.1";
const DYNAMODB: &str = "application/x-amz-json-1.0";
const GET_ITEM: &str = "DynamoDB_20120810.GetItem";
const GET_PARAMETER: &str = "AmazonSSM.GetParameter";
const P7: &str = "/hamh/direct/worker-python-protocol/v7";
const P8: &str = "/hamh/direct/worker-python-protocol/v8";
const I3: &str = "/hamh/direct/worker-python-instances-protocol/v3";
const LOCK_TEXT: &str = "token=tok-1436\nholder=laptop:4242\nroute=runner\nbuild=";

/// An answer of the replay client: its status, its content type and its body.
type Answer = (u16, &'static str, String);

fn replay(answers: Vec<Answer>) -> StaticReplayClient {
    StaticReplayClient::new(
        answers
            .into_iter()
            .map(|(status, kind, body)| {
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    http::Response::builder()
                        .status(status)
                        .header("content-type", kind)
                        .body(SdkBody::from(body))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

fn ssm((status, body): (u16, String)) -> Answer {
    (status, SSM, body)
}

/// GetItem finds no item at the lock key: no lock.
fn no_item() -> Answer {
    (200, DYNAMODB, "{}".into())
}

/// GetItem finds the lock item with its text and the whole seconds SSM wrote the parameter at.
fn item(text: &str, written: u64) -> Answer {
    (
        200,
        DYNAMODB,
        json!({"Item": {"lockText": {"S": text}, "writtenEpochS": {"N": written.to_string()}}})
            .to_string(),
    )
}

fn dynamodb_error(status: u16, kind: &str) -> Answer {
    let kind = format!("com.amazonaws.dynamodb.v20120810#{kind}");
    (
        status,
        DYNAMODB,
        json!({"__type": kind, "message": "SENTINEL-detail-1436"}).to_string(),
    )
}

/// The value the deploy writes for the stage of `env()`: both runtimes, the provider and the protocols of the versions `live` serves.
fn deployed() -> String {
    json!({
        "v": 1,
        "runtimeArn": ARN,
        "instancesRuntimeArn": INSTANCES_ARN,
        "capacityProvider": PROVIDER,
        "protocols": {P7: "1.81.0", I3: "1.88.0"},
    })
    .to_string()
}

/// The function's variables of `env()` with `HAMH_STAGE_DEPLOYED` set to `value` (none for `None`).
fn variables(value: Option<String>) -> BTreeMap<String, String> {
    let mut v: BTreeMap<String, String> = env()
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    if let Some(value) = value {
        v.insert("HAMH_STAGE_DEPLOYED".into(), value);
    }
    v
}

fn config(r: &StaticReplayClient) -> aws_config::SdkConfig {
    aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-west-2"))
        .credentials_provider(
            aws_credential_types::provider::SharedCredentialsProvider::new(
                aws_credential_types::Credentials::for_tests(),
            ),
        )
        .retry_config(aws_config::retry::RetryConfig::disabled())
        .http_client(r.clone())
        .build()
}

/// One copy of the Lambda: its dependencies over `r`, built by `wiring::wire` from the variables `vars`, as the function builds them.
async fn wired(r: &StaticReplayClient, vars: BTreeMap<String, String>) -> LambdaDeps {
    wire(&config(r), move |k| vars.get(k).cloned())
        .await
        .unwrap()
}

/// The lines one copy wrote.
type Lines = Arc<Mutex<Vec<String>>>;

/// [`wired`] through `wiring::wire_with`, which takes the writer of the lines, and the lines the copy wrote.
async fn wired_logged(
    r: &StaticReplayClient,
    vars: BTreeMap<String, String>,
) -> (LambdaDeps, Lines) {
    let lines: Lines = Arc::default();
    let sink = Arc::clone(&lines);
    let deps = wire_with(
        &config(r),
        move |k| vars.get(k).cloned(),
        move |line: &str| sink.lock().unwrap().push(line.to_string()),
    )
    .await
    .unwrap();
    (deps, lines)
}

/// The `x-amz-target` of every request, in order.
fn targets(r: &StaticReplayClient) -> Vec<String> {
    r.actual_requests()
        .map(|q| {
            q.headers()
                .get("x-amz-target")
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap_or_default())
        .collect()
}

/// The `Name` of every GetParameter request, in order.
fn names(r: &StaticReplayClient) -> Vec<String> {
    targets(r)
        .iter()
        .zip(bodies(r))
        .filter(|(t, _)| *t == GET_PARAMETER)
        .map(|(_, b)| b["Name"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// The `read` of each `stageValuesFrom` line, in order, and how many of those lines name no read (the start line).
fn parameter_lines(lines: &Lines) -> (Vec<String>, usize) {
    let mut reads = Vec::new();
    let mut starts = 0;
    for l in lines.lock().unwrap().iter() {
        let v: Value = serde_json::from_str(l).unwrap_or_default();
        if v["stageValuesFrom"] != "parameter-store" {
            continue;
        }
        match v["read"].as_str() {
            Some(read) => reads.push(read.to_string()),
            None => starts += 1,
        }
    }
    (reads, starts)
}

// ---- with the variable: no Parameter Store call -----------------------------------------------------------------------------

#[tokio::test]
async fn i1436_a_burst_of_starts_and_hold_looks_on_fresh_copies_makes_no_get_parameter_call() {
    // 50 copies of the function (one wiring each, as each new execution environment builds its own), each making the reads of a session
    // start on either runtime and of a hold's look: the runtime ARNs, the capacity provider, the protocol of the version `live` serves and
    // the deploy lock. Every request is a GetItem of the lock item; none is a GetParameter.
    let r = replay((0..50).map(|_| no_item()).collect());
    let mut answers = Vec::new();
    for _ in 0..50 {
        let deps = wired(&r, variables(Some(deployed()))).await;
        let s = &deps.sessions;
        answers.push((
            s.runtime_arn().await.ok().flatten(),
            s.instances_runtime_arn().await.ok().flatten(),
            s.capacity_provider_id().await.ok().flatten(),
            s.image_protocol(false, "7").await.ok().flatten(),
            s.image_protocol(true, "3").await.ok().flatten(),
            s.deploy_lock().await.ok(),
        ));
    }
    let asked = targets(&r);
    assert!(
        !asked.iter().any(|t| t == GET_PARAMETER),
        "no GetParameter request on a stage whose deploy wrote the variable: {:?}",
        names(&r)
    );
    assert_eq!(asked.len(), 50, "one lock item read per copy: {asked:?}");
    assert!(asked.iter().all(|t| t == GET_ITEM), "{asked:?}");
    for b in bodies(&r) {
        assert_eq!(b["TableName"], "hamh-direct-harness", "{b}");
        assert_eq!(b["Key"]["PK"]["S"], "STAGE#deploy-lock", "{b}");
        assert_eq!(b["Key"]["SK"]["S"], "META", "{b}");
        assert_eq!(b["ConsistentRead"], true, "{b}");
    }
    let want = (
        Some(ARN.to_string()),
        Some(INSTANCES_ARN.to_string()),
        Some(PROVIDER.to_string()),
        Some("1.81.0".to_string()),
        Some("1.88.0".to_string()),
        Some(StageLock::Absent),
    );
    assert!(answers.iter().all(|a| *a == want), "{:?}", answers[0]);
}

#[tokio::test]
async fn i1436_with_the_variable_a_copy_writes_no_parameter_store_line() {
    let r = replay(vec![no_item()]);
    let (deps, lines) = wired_logged(&r, variables(Some(deployed()))).await;
    let s = &deps.sessions;
    s.runtime_arn().await.unwrap();
    s.instances_runtime_arn().await.unwrap();
    s.capacity_provider_id().await.unwrap();
    s.image_protocol(false, "7").await.unwrap();
    s.deploy_lock().await.unwrap();
    assert_eq!(parameter_lines(&lines), (Vec::new(), 0), "{lines:?}");
}

#[tokio::test]
async fn i1436_the_lock_item_is_held_with_its_text_and_write_time_and_kept_for_the_lock_keep() {
    let written = now_epoch_s() - 60;
    let r = replay(vec![item(LOCK_TEXT, written), no_item()]);
    let deps = wired(&r, variables(Some(deployed()))).await;
    let held = StageLock::Held(control_api::handler::DeployLock {
        value: LOCK_TEXT.into(),
        written_epoch_s: Some(i64::try_from(written).unwrap()),
    });
    assert_eq!(deps.sessions.deploy_lock().await.unwrap(), held);
    assert_eq!(deps.sessions.deploy_lock().await.unwrap(), held);
    assert_eq!(
        targets(&r),
        [GET_ITEM],
        "the second look is inside the 2 s keep"
    );
    tokio::time::sleep(control_api::stage_reads::LOCK_KEEP + std::time::Duration::from_millis(100))
        .await;
    assert_eq!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Absent,
        "no item is no lock"
    );
    assert_eq!(targets(&r), [GET_ITEM, GET_ITEM]);
}

#[tokio::test]
async fn i1436_a_throttled_lock_item_read_is_tried_again_and_six_throttles_answer_unavailable() {
    let r = replay(vec![
        dynamodb_error(400, "ThrottlingException"),
        dynamodb_error(500, "InternalServerError"),
        item(LOCK_TEXT, now_epoch_s()),
    ]);
    let (deps, lines) = wired_logged(&r, variables(Some(deployed()))).await;
    assert!(matches!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Held(_)
    ));
    assert_eq!(targets(&r), [GET_ITEM, GET_ITEM, GET_ITEM]);
    let said: Vec<Value> = lines
        .lock()
        .unwrap()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        said.len(),
        1,
        "one line for the read tried more than once: {said:?}"
    );
    assert_eq!(said[0]["stageRead"], "deploy-lock-item");
    assert_eq!(said[0]["stageReadStore"], "dynamodb");
    assert_eq!(said[0]["stageReadTries"], 3);
    assert_eq!(said[0]["stageReadOutcome"], "answered");
    assert!(!said[0].to_string().contains("SENTINEL"), "{said:?}");
    let r = replay(
        (0..6)
            .map(|_| dynamodb_error(400, "ProvisionedThroughputExceededException"))
            .collect(),
    );
    let deps = wired(&r, variables(Some(deployed()))).await;
    let e = deps.sessions.deploy_lock().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert_eq!(targets(&r), vec![GET_ITEM; 6], "six tries in all");
}

#[tokio::test]
async fn i1436_a_harness_table_that_does_not_exist_is_an_unreadable_lock_after_one_call() {
    let r = replay(vec![dynamodb_error(400, "ResourceNotFoundException")]);
    let deps = wired(&r, variables(Some(deployed()))).await;
    assert!(matches!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Unreadable(_)
    ));
    assert_eq!(targets(&r), [GET_ITEM]);
    // An item that holds no text is no lock this function can judge: unavailable, never taken for no lock.
    let r = replay(vec![(
        200,
        DYNAMODB,
        json!({"Item": {"writtenEpochS": {"N": "1"}}}).to_string(),
    )]);
    let deps = wired(&r, variables(Some(deployed()))).await;
    let e = deps.sessions.deploy_lock().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
}

#[tokio::test]
async fn i1436_a_protocol_not_in_the_variable_is_read_from_its_parameter_and_a_deploy_at_work_drops_it()
 {
    let r = replay(vec![
        ssm(value(P8, "1.82.0")),
        item(LOCK_TEXT, now_epoch_s()),
        ssm(value(P8, "1.82.0")),
        ssm(value(RUNTIME_PARAMETER, ARN)),
    ]);
    let (deps, lines) = wired_logged(&r, variables(Some(deployed()))).await;
    let s = &deps.sessions;
    assert_eq!(
        s.image_protocol(false, "7").await.unwrap().as_deref(),
        Some("1.81.0"),
        "a protocol the variable holds"
    );
    assert_eq!(names(&r), Vec::<String>::new(), "is no call");
    for _ in 0..2 {
        assert_eq!(
            s.image_protocol(false, "8").await.unwrap().as_deref(),
            Some("1.82.0")
        );
    }
    assert_eq!(
        names(&r),
        [P8],
        "a version the variable does not name is read from its parameter, then kept"
    );
    // The lock item of a deploy at work: what was kept from the parameters is dropped and read again.
    assert!(matches!(s.deploy_lock().await.unwrap(), StageLock::Held(_)));
    assert_eq!(
        s.image_protocol(false, "8").await.unwrap().as_deref(),
        Some("1.82.0")
    );
    assert_eq!(names(&r), [P8, P8]);
    assert_eq!(targets(&r), [GET_PARAMETER, GET_ITEM, GET_PARAMETER]);
    // The review of issue 1436 (ruling 1b): under the lock of a deploy at work the runtime ARN is read from its parameter, not the variable.
    assert_eq!(s.runtime_arn().await.unwrap().as_deref(), Some(ARN));
    assert_eq!(names(&r), [P8, P8, RUNTIME_PARAMETER]);
    assert_eq!(
        parameter_lines(&lines),
        (
            vec![
                "image-protocol".to_string(),
                "image-protocol".to_string(),
                "runtime-arn".to_string()
            ],
            0
        ),
        "each read from its parameter is counted"
    );
}

/// The capacity provider of a shape change: the runtimes stack replaced the provider, and its parameter names the new one.
const NEW_PROVIDER: &str = "hamh_direct_instances-ZyXwVuTsRq";
const NEW_ARN: &str = "arn:aws:bedrock-agentcore:us-west-2:123456789012:runtime/hamh_direct_harness_worker_python-NeWaRn";

#[tokio::test]
async fn d1436fix_under_the_lock_of_a_deploy_at_work_the_runtime_values_are_read_from_their_parameters()
 {
    // A deploy at work may replace the capacity provider and the runtimes (a shape change makes a new provider and a new id in its parameter)
    // before it writes the variable again. A session started then must be ended against the provider that started it, so while a look at the
    // lock item found a deploy at work, the runtime ARNs and the provider id come from their parameters, as on a stage without the variable.
    let r = replay(vec![
        item(LOCK_TEXT, now_epoch_s()),
        ssm(value(PROVIDER_PARAMETER, NEW_PROVIDER)),
        ssm(value(RUNTIME_PARAMETER, NEW_ARN)),
        ssm(value(INSTANCES_PARAMETER, INSTANCES_ARN)),
        ssm(value(PROVIDER_PARAMETER, NEW_PROVIDER)),
        no_item(),
    ]);
    let (deps, lines) = wired_logged(&r, variables(Some(deployed()))).await;
    let s = &deps.sessions;
    assert_eq!(
        s.capacity_provider_id().await.unwrap().as_deref(),
        Some(PROVIDER),
        "before any look, the variable"
    );
    assert_eq!(targets(&r), Vec::<String>::new());
    assert!(matches!(s.deploy_lock().await.unwrap(), StageLock::Held(_)));
    assert_eq!(
        s.capacity_provider_id().await.unwrap().as_deref(),
        Some(NEW_PROVIDER),
        "the provider id of its parameter, not the variable's"
    );
    assert_eq!(names(&r), [PROVIDER_PARAMETER]);
    assert_eq!(
        s.runtime_arn().await.unwrap().as_deref(),
        Some(NEW_ARN),
        "the runtime ARN of its parameter"
    );
    assert_eq!(
        s.instances_runtime_arn().await.unwrap().as_deref(),
        Some(INSTANCES_ARN)
    );
    assert_eq!(
        s.capacity_provider_id().await.unwrap().as_deref(),
        Some(NEW_PROVIDER),
        "read again each time, never kept"
    );
    assert_eq!(
        names(&r),
        [
            PROVIDER_PARAMETER,
            RUNTIME_PARAMETER,
            INSTANCES_PARAMETER,
            PROVIDER_PARAMETER
        ]
    );
    // The protocol of a version the variable names stays: the deploy writes each `protocol/v<N>` once.
    assert_eq!(
        s.image_protocol(false, "7").await.unwrap().as_deref(),
        Some("1.81.0")
    );
    assert_eq!(targets(&r).len(), 5, "no call for that protocol");
    assert_eq!(
        parameter_lines(&lines),
        (
            [
                "capacity-provider",
                "runtime-arn",
                "instances-runtime-arn",
                "capacity-provider"
            ]
            .map(str::to_string)
            .to_vec(),
            0
        ),
        "each read from a parameter is counted"
    );
    // Once a look finds no lock, the variable answers again with no call.
    tokio::time::sleep(control_api::stage_reads::LOCK_KEEP + std::time::Duration::from_millis(100))
        .await;
    assert_eq!(s.deploy_lock().await.unwrap(), StageLock::Absent);
    assert_eq!(
        s.capacity_provider_id().await.unwrap().as_deref(),
        Some(PROVIDER)
    );
    assert_eq!(s.runtime_arn().await.unwrap().as_deref(), Some(ARN));
    assert_eq!(targets(&r).len(), 6, "only the look");
}

/// The text of an error up to its first `:`: the words that say what is missing, without the parameter's name or the SDK's text.
fn head(e: &run_session::RunSessionError) -> String {
    e.to_string()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn i1436_a_null_value_answers_what_a_parameter_that_is_not_found_answers_with_no_call() {
    let none = json!({"v": 1, "runtimeArn": null, "instancesRuntimeArn": null, "capacityProvider": null, "protocols": {}})
        .to_string();
    // The protocol of v7 is not in the value's `protocols`, so it alone is read from its parameter (not found).
    let r = replay(vec![ssm(not_found())]);
    let deps = wired(&r, variables(Some(none))).await;
    let s = &deps.sessions;
    // The same stage without the variable, whose parameters are not found: the answers to match.
    let p = replay(vec![
        ssm(not_found()),
        ssm(not_found()),
        ssm(not_found()),
        ssm(not_found()),
    ]);
    let older = wired(&p, variables(None)).await;
    let o = &older.sessions;
    let pairs = [
        (
            s.runtime_arn().await.unwrap_err(),
            o.runtime_arn().await.unwrap_err(),
        ),
        (
            s.instances_runtime_arn().await.unwrap_err(),
            o.instances_runtime_arn().await.unwrap_err(),
        ),
        (
            s.capacity_provider_id().await.unwrap_err(),
            o.capacity_provider_id().await.unwrap_err(),
        ),
    ];
    for (got, want) in &pairs {
        assert_eq!(got.error_type(), "RunSessionInvalid", "{got}");
        assert_eq!(got.error_type(), want.error_type(), "{got} / {want}");
        assert_eq!(head(got), head(want), "the same words: {got} / {want}");
        assert!(got.to_string().contains("does not exist"), "{got}");
    }
    assert_eq!(
        s.image_protocol(false, "7").await.unwrap(),
        o.image_protocol(false, "7").await.unwrap(),
        "no protocol"
    );
    assert_eq!(
        names(&r),
        [P7],
        "no call for the null values; the protocol of a version the value does not name is read from its parameter"
    );
}

#[tokio::test]
async fn i1436_a_value_that_is_no_runtime_arn_or_provider_id_answers_as_such_a_parameter() {
    let wrong = json!({"v": 1, "runtimeArn": "arn:aws:s3:::not-a-runtime", "instancesRuntimeArn": "runtime/x",
        "capacityProvider": "no provider", "protocols": {P7: "seven"}})
    .to_string();
    let r = replay(vec![]);
    let deps = wired(&r, variables(Some(wrong))).await;
    let s = &deps.sessions;
    let e = s.runtime_arn().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionInvalid", "{e}");
    assert!(e.to_string().contains("holds no runtime ARN"), "{e}");
    assert!(
        e.to_string()
            .starts_with("the worker runtime is not deployed"),
        "{e}"
    );
    let e = s.instances_runtime_arn().await.unwrap_err();
    assert!(e.to_string().contains("holds no runtime ARN"), "{e}");
    assert!(
        e.to_string()
            .starts_with("the Instances worker runtime is not deployed"),
        "{e}"
    );
    let e = s.capacity_provider_id().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionInvalid", "{e}");
    assert!(
        e.to_string().contains("holds no capacity provider id"),
        "{e}"
    );
    assert_eq!(
        s.image_protocol(false, "7").await.unwrap(),
        None,
        "a value that is no protocol"
    );
    assert_eq!(targets(&r), Vec::<String>::new());
}

// ---- without the variable: the parameters, as before ----------------------------------------------------------------------------

#[tokio::test]
async fn i1436_without_the_variable_or_with_a_value_of_another_form_the_reads_are_the_parameters() {
    let forms = [
        None,
        Some("not json".to_string()),
        Some("[1]".to_string()),
        // control-api's own form of the same variable
        Some(json!({"v": 1, "digest": null, "sourceTree": null, "label": null, "instances": false}).to_string()),
        Some(deployed().replace("\"v\":1", "\"v\":2")),
        Some(json!({"v": 1, "runtimeArn": ARN, "instancesRuntimeArn": INSTANCES_ARN, "capacityProvider": PROVIDER}).to_string()),
        Some(json!({"v": 1, "runtimeArn": 7, "instancesRuntimeArn": INSTANCES_ARN, "capacityProvider": PROVIDER, "protocols": {}}).to_string()),
        Some(json!({"v": 1, "runtimeArn": ARN, "instancesRuntimeArn": INSTANCES_ARN, "capacityProvider": PROVIDER, "protocols": {P7: 1}}).to_string()),
        Some(json!({"v": 1, "runtimeArn": ARN, "instancesRuntimeArn": INSTANCES_ARN, "capacityProvider": PROVIDER, "protocols": []}).to_string()),
    ];
    for form in forms {
        let r = replay(vec![
            ssm(value(RUNTIME_PARAMETER, ARN)),
            ssm(value(INSTANCES_PARAMETER, INSTANCES_ARN)),
            ssm(value(PROVIDER_PARAMETER, PROVIDER)),
            ssm(value(P7, "1.81.0")),
            ssm(lock_at_work()),
        ]);
        let (deps, lines) = wired_logged(&r, variables(form.clone())).await;
        let s = &deps.sessions;
        assert_eq!(
            s.runtime_arn().await.unwrap().as_deref(),
            Some(ARN),
            "{form:?}"
        );
        let instances = s.instances_runtime_arn().await.unwrap();
        assert_eq!(instances.as_deref(), Some(INSTANCES_ARN));
        let provider = s.capacity_provider_id().await.unwrap();
        assert_eq!(provider.as_deref(), Some(PROVIDER));
        let protocol = s.image_protocol(false, "7").await.unwrap();
        assert_eq!(protocol.as_deref(), Some("1.81.0"));
        assert!(matches!(s.deploy_lock().await.unwrap(), StageLock::Held(_)));
        let want = [
            RUNTIME_PARAMETER,
            INSTANCES_PARAMETER,
            PROVIDER_PARAMETER,
            P7,
            LOCK_PARAMETER,
        ];
        assert_eq!(names(&r), want, "{form:?}");
        assert_eq!(targets(&r), vec![GET_PARAMETER; 5], "{form:?}");
        let reads = [
            "runtime-arn",
            "instances-runtime-arn",
            "capacity-provider",
            "image-protocol",
            "deploy-lock",
        ];
        assert_eq!(
            parameter_lines(&lines),
            (reads.map(str::to_string).to_vec(), 1),
            "one line per Parameter Store read and one start line: {form:?}"
        );
        assert!(
            lines
                .lock()
                .unwrap()
                .iter()
                .all(|l| !l.contains("SENTINEL") && !l.contains(ARN)),
            "the lines never quote a value: {lines:?}"
        );
    }
}
