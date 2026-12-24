//! Issues 1336 and 1393, protocol 1.90.0: control-api's repo-gateway adapter (`aws::RepoGatewayReader`) against recorded Lambda
//! exchanges (aws-smithy `StaticReplayClient`, as `aws_adapters.rs` does): the payloads it sends and how it reads the answers. A message's
//! branch is read with `base-exists` and then staged with one asynchronous invocation of `stage-message-branch` (`InvocationType: Event`,
//! the 202 Lambda gives a queued invocation); a branch the repository lacks is the gateway's refusal and nothing is invoked. No network.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;

use control_api::aws::{RepoGatewayReader, stage_message_branch_payload};
use control_api::handler::{BaseRead, BranchStage, StoreError};
use harness_protocol::target::RepoTarget;
use serde_json::{Value, json};

const FUNCTION: &str = "hamh-direct-repo-gateway";
const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const MID: &str = "01M5A2R7K3C9XJ4D8E6F000001";
const BASE: &str = "0123456789abcdef0123456789abcdef01234567";

/// One recorded answer: the status, the function-error header when the function failed, and the body.
fn event(status: u16, function_error: Option<&str>, body: &str) -> ReplayEvent {
    let mut resp = http::Response::builder().status(status);
    if let Some(e) = function_error {
        resp = resp.header("x-amz-function-error", e);
    }
    ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        resp.body(SdkBody::from(body.to_string())).unwrap(),
    )
}

fn reader(http: &StaticReplayClient) -> RepoGatewayReader {
    let config = aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-west-2"))
        .credentials_provider(aws_sdk_lambda::config::SharedCredentialsProvider::new(
            aws_sdk_lambda::config::Credentials::for_tests(),
        ))
        .http_client(http.clone())
        .build();
    RepoGatewayReader::from_lookup(&config, |k| {
        (k == "REPO_GATEWAY_FUNCTION").then(|| FUNCTION.to_string())
    })
    .unwrap()
}

fn repo() -> RepoTarget {
    "cc:hamh-e2e-hamh".parse().unwrap()
}

/// The payloads and the invocation types of the requests the adapter sent, in order.
fn sent(http: &StaticReplayClient) -> Vec<(Value, Option<String>)> {
    http.actual_requests()
        .map(|r| {
            let body: Value = serde_json::from_slice(r.body().bytes().unwrap()).unwrap();
            let kind = r.headers().get("x-amz-invocation-type").map(str::to_string);
            (body, kind)
        })
        .collect()
}

#[tokio::test]
async fn int_p190_566fix_the_adapter_reads_the_branch_then_queues_the_stage_and_does_not_wait() {
    let http = StaticReplayClient::new(vec![
        event(200, None, r#"{"exists":true}"#),
        event(202, None, ""),
    ]);
    let got = reader(&http)
        .stage_message_branch(RUN, MID, &repo(), "feature", Some(BASE))
        .await;
    assert_eq!(got, Ok(BranchStage::Enqueued));
    let sent = sent(&http);
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0].0,
        json!({"operation": "base-exists", "target": "cc:hamh-e2e-hamh", "baseRef": "refs/heads/feature"})
    );
    assert_eq!(sent[0].1.as_deref(), Some("RequestResponse"));
    assert_eq!(
        sent[1].0,
        stage_message_branch_payload(RUN, MID, &repo(), "feature", Some(BASE))
    );
    assert_eq!(sent[1].0["baseSha"], BASE);
    assert_eq!(
        sent[1].1.as_deref(),
        Some("Event"),
        "asynchronous: Lambda queues it"
    );
}

#[tokio::test]
async fn int_p190_566fix_a_missing_branch_is_refused_and_nothing_is_queued() {
    let http = StaticReplayClient::new(vec![event(
        200,
        None,
        r#"{"exists":false,"message":"baseRef refs/heads/release/2 does not exist in cc:hamh-e2e-hamh"}"#,
    )]);
    let got = reader(&http)
        .stage_message_branch(RUN, MID, &repo(), "release/2", None)
        .await;
    assert_eq!(
        got,
        Ok(BranchStage::Refused(
            "--fetch-branch release/2: release/2 does not exist in cc:hamh-e2e-hamh".into()
        ))
    );
    assert_eq!(sent(&http).len(), 1, "no stage is queued");
    // Without a base the payload names none.
    assert!(
        stage_message_branch_payload(RUN, MID, &repo(), "feature", None)
            .get("baseSha")
            .is_none()
    );
}

#[tokio::test]
async fn int_p190_566fix_an_invoke_lambda_does_not_take_is_an_error_with_fixed_words() {
    // The queue answered with another status than 202.
    let http = StaticReplayClient::new(vec![
        event(200, None, r#"{"exists":true}"#),
        event(200, None, "{}"),
    ]);
    let got = reader(&http)
        .stage_message_branch(RUN, MID, &repo(), "feature", None)
        .await;
    assert!(
        matches!(&got, Err(StoreError::Unavailable(m)) if m.contains("did not take the stage (status 200)")),
        "{got:?}"
    );
    // Lambda refused the invocation (a throttle): the service's code, never its message.
    let http = StaticReplayClient::new(vec![
        event(200, None, r#"{"exists":true}"#),
        event(
            429,
            None,
            r#"{"Type":"User","message":"Rate exceeded secret-ish words"}"#,
        ),
    ]);
    let got = reader(&http)
        .stage_message_branch(RUN, MID, &repo(), "feature", None)
        .await;
    match got {
        Err(StoreError::Unavailable(m)) => {
            assert!(m.contains("could not be invoked"), "{m}");
            assert!(!m.contains("secret-ish"), "{m}");
        }
        other => panic!("{other:?}"),
    }
    // A read of the branch that ends with a function error is an error too; nothing is queued.
    let http = StaticReplayClient::new(vec![event(200, Some("Unhandled"), "{}")]);
    let got = reader(&http)
        .stage_message_branch(RUN, MID, &repo(), "feature", None)
        .await;
    assert!(matches!(got, Err(StoreError::Unavailable(_))), "{got:?}");
    assert_eq!(sent(&http).len(), 1);
}

#[tokio::test]
async fn int_p190_566fix_the_start_check_reads_a_base_through_the_same_adapter() {
    let http = StaticReplayClient::new(vec![
        event(200, None, r#"{"exists":true}"#),
        event(
            200,
            None,
            r#"{"exists":false,"message":"baseRef refs/heads/x does not exist in cc:hamh-e2e-hamh"}"#,
        ),
        event(200, None, r#"{"exists":false}"#),
        event(200, None, "not json"),
    ]);
    let r = reader(&http);
    assert_eq!(r.base_exists(&repo(), "main").await, Ok(BaseRead::Exists));
    assert_eq!(
        r.base_exists(&repo(), "x").await,
        Ok(BaseRead::Missing(
            "baseRef refs/heads/x does not exist in cc:hamh-e2e-hamh".into()
        ))
    );
    // An answer without its sentence, and one that is no answer, are errors.
    assert!(r.base_exists(&repo(), "y").await.is_err());
    assert!(r.base_exists(&repo(), "z").await.is_err());
    // A stage that names no gateway function reads nothing.
    let none = aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .build();
    assert!(RepoGatewayReader::from_lookup(&none, |_| None).is_none());
    assert!(RepoGatewayReader::from_lookup(&none, |_| Some("  ".into())).is_none());
}

/// The Lambda's execution client: `SfnExecution` with the stage's values and reads around it, as `main.rs` builds it. A stage that names a
/// repo-gateway reads the branch and queues its stage through it; one that names none answers the stage's own sentence for a message's
/// branch (the on-failure path: the message is stored with its stage failed) and reads no base for the start check.
#[tokio::test]
async fn int_p190_566fix_the_lambdas_execution_client_stages_through_the_gateway_it_names() {
    use control_api::aws::SfnExecution;
    use control_api::handler::Execution;
    use control_api::stage_reads::StageReads;
    use control_api::stage_values::StageValues;
    let sfn = |gateway: Option<RepoGatewayReader>| {
        let none = StaticReplayClient::new(vec![]);
        let config = |c: &StaticReplayClient| {
            aws_config::SdkConfig::builder()
                .behavior_version(aws_config::BehaviorVersion::latest())
                .region(aws_config::Region::new("us-west-2"))
                .credentials_provider(aws_sdk_lambda::config::SharedCredentialsProvider::new(
                    aws_sdk_lambda::config::Credentials::for_tests(),
                ))
                .http_client(c.clone())
                .build()
        };
        SfnExecution {
            client: aws_sdk_sfn::Client::new(&config(&none)),
            state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run"
                .into(),
            ssm: aws_sdk_ssm::Client::new(&config(&none)),
            quotas: aws_sdk_servicequotas::Client::new(&config(&none)),
            metrics: None,
            deployment_prefix: "/hamh/direct".into(),
            helper: None,
            gateway,
        }
    };
    let wrap = |x: SfnExecution| {
        StageReads::with(
            StageValues::with(x, None, NoItem, |_: &str| {}),
            control_api::stage_reads::Tries::STANDARD,
            std::time::Instant::now,
            |_: &str| {},
        )
    };
    let http = StaticReplayClient::new(vec![
        event(200, None, r#"{"exists":true}"#),
        event(202, None, ""),
        event(200, None, r#"{"exists":true}"#),
    ]);
    let x = wrap(sfn(Some(reader(&http))));
    assert_eq!(
        x.stage_message_branch(RUN, MID, &repo(), "feature", Some(BASE))
            .await,
        Ok(BranchStage::Enqueued)
    );
    assert_eq!(x.base_exists(&repo(), "main").await, Ok(BaseRead::Exists));
    assert_eq!(sent(&http).len(), 3);
    let x = wrap(sfn(None));
    assert!(matches!(
        x.stage_message_branch(RUN, MID, &repo(), "feature", None)
            .await,
        Err(StoreError::NotSetUp(_))
    ));
    assert!(matches!(
        x.fetch_message_branch(RUN, MID, &repo(), "feature").await,
        Err(StoreError::NotSetUp(_))
    ));
    assert_eq!(x.base_exists(&repo(), "main").await, Ok(BaseRead::NotAsked));
}

/// A lock item reader that answers no item (the stage values never read it here).
struct NoItem;

impl control_api::stage_values::LockItem for NoItem {
    async fn read(&self) -> Result<Option<control_api::handler::DeployLock>, StoreError> {
        Ok(None)
    }
}

/// The defaults of the store and the execution client, for one that implements neither the message ledger's branch calls nor a
/// repo-gateway: no branch and no stage are kept, an admission with either is a plain admission (which such a store answers as it answers
/// any), and a message's branch is never staged.
#[tokio::test]
async fn int_p190_566fix_the_defaults_keep_no_branch_and_stage_none() {
    use control_api::handler::{Execution, Store};
    use harness_protocol::messages::{
        FetchStageState, MessageFetchStage, MessageMode, SendMessageRequest,
    };
    let tables = crate::support::Tables::default();
    let store = &tables;
    let req = SendMessageRequest {
        message_id: MID.into(),
        text: "go".into(),
        mode: MessageMode::Next,
        confirms: None,
        model: None,
        fetch_branch: Some("feature".into()),
        check: None,
    };
    assert_eq!(store.message_staged_branch(RUN, MID).await.unwrap(), None);
    assert_eq!(store.message_stage(RUN, MID).await.unwrap(), None);
    let plain = store.message_admit(RUN, "me", &req).await.is_ok();
    let stage = MessageFetchStage {
        branch: "feature".into(),
        key: "k".into(),
        state: FetchStageState::Pending,
        detail: None,
    };
    assert_eq!(
        store
            .message_admit_with_stage(RUN, "me", &req, stage)
            .await
            .is_ok(),
        plain
    );
    assert_eq!(
        store
            .message_admit_staged(RUN, "me", &req, None)
            .await
            .is_ok(),
        plain
    );
    let x = crate::support::NoExecution;
    assert!(matches!(
        x.stage_message_branch(RUN, MID, &repo(), "feature", Some(BASE))
            .await,
        Err(StoreError::NotSetUp(_))
    ));
    assert_eq!(x.base_exists(&repo(), "main").await, Ok(BaseRead::NotAsked));
}

/// Protocol 1.90.0 (issue 1393): the request path asks the gateway for the branch's ref once. `admit` reads the ref (`base_exists`) and then
/// only invokes the stage asynchronously (`enqueue_message_branch`): two calls in all, the read synchronous and the invoke of the `Event`
/// kind. A second read inside the stage would give two reads of 20 s each on a function that has 28 s.
#[tokio::test]
async fn int_p190_566fixfix_enqueue_sends_only_the_asynchronous_invoke_and_reads_nothing() {
    let http = StaticReplayClient::new(vec![event(202, None, "")]);
    let got = reader(&http)
        .enqueue_message_branch(RUN, MID, &repo(), "feature", Some(BASE))
        .await;
    assert_eq!(got, Ok(BranchStage::Enqueued));
    let sent = sent(&http);
    assert_eq!(sent.len(), 1, "one call, no read of the ref");
    assert_eq!(sent[0].1.as_deref(), Some("Event"));
    assert_eq!(
        sent[0].0,
        stage_message_branch_payload(RUN, MID, &repo(), "feature", Some(BASE))
    );
}

/// Issue 1503: the read of a commit is the gateway's read-only operation `pr-check`; only CodeCommit's own word for a commit that does not
/// exist is a no, and every other answer says nothing about the commit.
#[tokio::test]
async fn i1503_the_adapter_asks_for_a_commit_and_reads_only_a_clear_answer() {
    let absent = r#"{"action":"fail","message":"The root of the source commit could not be listed: CodeCommit GetFolder: CommitDoesNotExistException: no"}"#;
    let http = StaticReplayClient::new(vec![
        event(200, None, r#"{"action":"start","message":"m"}"#),
        event(200, None, r#"{"action":"none","message":"m"}"#),
        event(200, None, absent),
        event(
            200,
            None,
            r#"{"action":"fail","message":"refused: the rule"}"#,
        ),
        event(200, Some("Unhandled"), r#"{"errorMessage":"unavailable"}"#),
        event(200, None, "no JSON"),
    ]);
    let r = reader(&http);
    let head = "4c1e0b9a8d7f6e5d4c3b2a1908f7e6d5c4b3a291";
    assert_eq!(r.commit_exists(&repo(), head, BASE).await, Ok(true));
    assert_eq!(r.commit_exists(&repo(), head, BASE).await, Ok(true));
    assert_eq!(r.commit_exists(&repo(), head, BASE).await, Ok(false));
    for _ in 0..3 {
        assert!(r.commit_exists(&repo(), head, BASE).await.is_err());
    }
    let sent = sent(&http);
    assert_eq!(sent.len(), 6);
    assert_eq!(
        sent[0].0,
        json!({"operation": "pr-check", "pr": {"repository": "hamh-e2e-hamh", "pullRequestId": "none", "revisionId": "none",
               "sourceCommit": head, "destinationCommit": BASE}, "tries": 0, "pausedS": 0, "budgetS": 0, "failure": null})
    );
    assert_eq!(sent[0].1.as_deref(), Some("RequestResponse"));
    // Another kind of repository is never asked about.
    let other: RepoTarget = "gh:owner/name".parse().unwrap();
    assert!(r.commit_exists(&other, head, BASE).await.is_err());
}
