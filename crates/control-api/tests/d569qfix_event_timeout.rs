//! Issue 569, review finding 6: the asynchronous invoke (InvocationType `Event`) that asks run-session for tag synonyms after a tag edit
//! has a time limit of its own, 2 seconds: Lambda takes an event in milliseconds, so a stalled or throttled Invoke API never holds a tag edit
//! for the 9 s a person waits on prompt help. When the limit runs out the edit logs the fixed words and its answer is the same bytes as a
//! stage that names no function. The stalled invoke is the SDK's own `NeverClient`; the edit runs through the real handler over the
//! in-memory world of `tests/chat_support`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use aws_smithy_http_client::test_util::NeverClient;
use chat_support::{ME, World, at, run_item, ulid};
use control_api::aws::{RunSessionHelper, SfnExecution};
use control_api::handler::Deps;
use ham_core::run_index::RunIndexItem;
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION};
use serde_json::json;
use std::time::{Duration, Instant};

/// The limit of the ruling: the Event invoke waits 2 seconds at the most.
const EVENT_LIMIT: Duration = Duration::from_secs(2);
/// Room for the handler's own work and a busy test host on top of the limit; far below the 9 s of the limit of prompt help.
const MARGIN: Duration = Duration::from_millis(2_500);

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

/// The stage's execution client with a helper function whose Invoke never answers.
fn stalled(never: &NeverClient) -> SfnExecution {
    SfnExecution {
        client: client!(aws_sdk_sfn, never),
        state_machine_arn: format!(
            "arn:aws:states:{E2E_REGION}:{E2E_ACCOUNT}:stateMachine:hamh-direct-run"
        ),
        ssm: client!(aws_sdk_ssm, never),
        quotas: client!(aws_sdk_servicequotas, never),
        metrics: None,
        deployment_prefix: "/hamh/direct".into(),
        helper: Some(RunSessionHelper {
            client: client!(aws_sdk_lambda, never),
            function: "hamh-direct-run-session".into(),
        }),
        gateway: None,
    }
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

fn add(id: &str) -> String {
    json!({"edits": [{"runId": id, "add": ["topic:log-parsing"]}]}).to_string()
}

#[tokio::test]
async fn d569qfix_a_stalled_event_invoke_does_not_hold_the_edit_past_its_own_limit() {
    // The answer of a stage that names no function: the bytes the edit must keep.
    let plain = World::new();
    let id = tagged(&plain);
    let (want, _) = control_api::handler::handle_logged(
        chat_support::request(ME, "POST", "/v1/tags/edit", &[], &add(&id)),
        &chat_support::deps(&plain),
    )
    .await;
    assert_eq!(want.status, 200);

    let w = World::new();
    assert_eq!(tagged(&w), id);
    let never = NeverClient::new();
    let base = chat_support::deps(&w);
    let deps = Deps {
        store: &w,
        blobs: &w,
        execution: stalled(&never),
        account: base.account.clone(),
        operators: base.operators.clone(),
        controllers: base.controllers.clone(),
        repo_names: base.repo_names.clone(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    };
    let started = Instant::now();
    let (got, logs) = control_api::handler::handle_logged(
        chat_support::request(ME, "POST", "/v1/tags/edit", &[], &add(&id)),
        &deps,
    )
    .await;
    let took = started.elapsed();
    assert_eq!(never.num_calls(), 1, "the edit sent its one Event invoke");
    assert!(
        took < EVENT_LIMIT + MARGIN,
        "a stalled Event invoke held the edit for {took:?}, past its own limit of {EVENT_LIMIT:?}"
    );
    assert!(
        took >= EVENT_LIMIT,
        "the invoke had its {EVENT_LIMIT:?}: {took:?}"
    );
    assert_eq!(
        (got.status, &got.body),
        (want.status, &want.body),
        "the edit's answer does not move"
    );
    assert!(
        logs.iter()
            .any(|l| l.starts_with("tag synonyms were not requested: ")),
        "the fixed words are logged: {logs:?}"
    );
    assert!(logs.iter().all(|l| !l.contains("log-parsing")), "{logs:?}");
}

#[tokio::test]
async fn d569qfix_the_helper_gives_up_a_stalled_event_invoke_with_fixed_words() {
    let never = NeverClient::new();
    let helper = RunSessionHelper {
        client: client!(aws_sdk_lambda, never),
        function: "hamh-direct-run-session".into(),
    };
    let started = Instant::now();
    let e = helper.request_tag_synonyms(&[ulid(1)]).await.unwrap_err();
    let took = started.elapsed();
    assert!(took < EVENT_LIMIT + MARGIN, "{took:?}");
    assert_eq!(
        e,
        control_api::handler::StoreError::Unavailable(
            "the helper function did not take the event in time".into()
        )
    );
}
