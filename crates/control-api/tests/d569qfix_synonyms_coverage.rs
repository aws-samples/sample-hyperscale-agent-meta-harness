//! Issue 569, review of the coverage: the error paths of the tag synonyms that no test ran. The route over a store without a
//! dictionary (the `Store` default, a 503 with the retry words), a page token that is empty or too long (400 before any read), the
//! Event invoke's answer without an error code and the stage's execution client without a helper function (nothing sent), the stage
//! values that pass the request through to the execution client they wrap, and the log of an edit whose invoke the stage's setup refused.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use aws_smithy_http_client::test_util::{NeverClient, ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use chat_support::{ME, World, at, run_item, ulid};
use control_api::aws::{RunSessionHelper, SfnExecution};
use control_api::handler::{DeployLock, Deps, Execution, StoreError, handle_logged};
use control_api::stage_values::{LockItem, StageValues};
use control_api::tag_synonyms::{MAX_TOKEN_CHARS, decode_token};
use ham_core::run_index::RunIndexItem;
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION};
use serde_json::{Value, json};

macro_rules! client {
    ($sdk:ident, $http:expr) => {
        $sdk::Client::from_conf(
            $sdk::Config::builder()
                .behavior_version_latest()
                .region($sdk::config::Region::new(E2E_REGION))
                .credentials_provider($sdk::config::Credentials::for_tests())
                .retry_config($sdk::config::retry::RetryConfig::disabled())
                .http_client($http.clone())
                .build(),
        )
    };
}

fn execution(helper: Option<RunSessionHelper>) -> SfnExecution {
    let never = NeverClient::new();
    SfnExecution {
        client: client!(aws_sdk_sfn, never),
        state_machine_arn: format!(
            "arn:aws:states:{E2E_REGION}:{E2E_ACCOUNT}:stateMachine:hamh-direct-run"
        ),
        ssm: client!(aws_sdk_ssm, never),
        quotas: client!(aws_sdk_servicequotas, never),
        metrics: None,
        deployment_prefix: "/hamh/direct".into(),
        helper,
        gateway: None,
    }
}

fn answering(status: u16) -> StaticReplayClient {
    StaticReplayClient::new(vec![ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        http::Response::builder()
            .status(status)
            .body(SdkBody::from(""))
            .unwrap(),
    )])
}

fn helper(r: &StaticReplayClient) -> RunSessionHelper {
    RunSessionHelper {
        client: client!(aws_sdk_lambda, r),
        function: "hamh-direct-run-session".into(),
    }
}

#[tokio::test]
async fn d569qfix_an_invoke_answer_without_an_error_code_has_the_fixed_words() {
    let r = answering(500);
    let e = helper(&r)
        .request_tag_synonyms(&[ulid(1)])
        .await
        .unwrap_err();
    assert_eq!(
        e,
        StoreError::Unavailable("the helper function could not be invoked (no answer)".into())
    );
}

#[tokio::test]
async fn d569qfix_the_execution_client_without_a_helper_sends_nothing_and_with_one_sends_the_event()
{
    assert_eq!(
        execution(None).request_tag_synonyms(&[ulid(1)]).await,
        Ok(false)
    );
    let r = answering(202);
    assert_eq!(
        execution(Some(helper(&r)))
            .request_tag_synonyms(&[ulid(1)])
            .await,
        Ok(true)
    );
    assert_eq!(r.actual_requests().count(), 1);
}

/// A lock item that is never there: the stage values read no lock for these calls.
struct NoLock;

impl LockItem for NoLock {
    async fn read(&self) -> Result<Option<DeployLock>, StoreError> {
        Ok(None)
    }
}

#[tokio::test]
async fn d569qfix_the_stage_values_pass_the_request_to_the_client_they_wrap() {
    let r = answering(202);
    let values = StageValues::with(execution(Some(helper(&r))), None, NoLock, |_| {});
    assert_eq!(values.request_tag_synonyms(&[ulid(1)]).await, Ok(true));
    assert_eq!(
        r.actual_requests().count(),
        1,
        "one Event invoke, through the wrapped client"
    );
    let values = StageValues::with(execution(None), None, NoLock, |_| {});
    assert_eq!(values.request_tag_synonyms(&[ulid(1)]).await, Ok(false));
}

#[test]
fn d569qfix_an_empty_or_too_long_page_token_is_refused_before_any_read() {
    assert_eq!(decode_token(ME, ""), Err(StoreError::BadCursor));
    assert_eq!(
        decode_token(ME, &"A".repeat(MAX_TOKEN_CHARS + 1)),
        Err(StoreError::BadCursor)
    );
}

fn tagged(w: &World) -> String {
    let id = ulid(1);
    w.add_run(run_item(
        &id,
        ME,
        "complete",
        &at(1),
        json!({"mode": "s3-only"}),
    ));
    w.add_index(
        ME,
        RunIndexItem {
            run_id: id.clone(),
            created_at: at(1),
            prompt_head: "Write the parser".into(),
            repository: "s3-only".into(),
            last_activity: at(1),
            ..RunIndexItem::default()
        },
    );
    id
}

#[tokio::test]
async fn d569qfix_an_invoke_the_stage_setup_refused_is_logged_and_the_edit_answers_the_same() {
    let body =
        |id: &str| json!({"edits": [{"runId": id, "add": ["topic:log-parsing"]}]}).to_string();
    let plain = World::new();
    let id = tagged(&plain);
    let (want, _) = handle_logged(
        chat_support::request(ME, "POST", "/v1/tags/edit", &[], &body(&id)),
        &chat_support::deps(&plain),
    )
    .await;
    let w = World::new();
    tagged(&w);
    w.enable_synonym_dispatch();
    w.fail_synonym_dispatch(StoreError::NotSetUp(
        "the helper function could not be invoked (AccessDeniedException)".into(),
    ));
    let d: Deps<&World, &World, &World> = chat_support::deps(&w);
    let (got, logs) = handle_logged(
        chat_support::request(ME, "POST", "/v1/tags/edit", &[], &body(&id)),
        &d,
    )
    .await;
    assert_eq!(
        (got.status, got.body.clone()),
        (want.status, want.body.clone())
    );
    let parsed: Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(parsed["results"][0]["status"], "ok");
    assert!(
        logs.iter()
            .any(|l| l == "tag synonyms were not requested: the stage's setup refused the invoke"),
        "{logs:?}"
    );
}
