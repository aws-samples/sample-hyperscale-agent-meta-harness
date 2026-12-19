//! Prompt help: the route `POST /v1/prompt-help` and its port on the `Execution` trait.
//!
//! The route checks the caller as every route does, reads a `PromptHelpRequest`, and answers 200 with the port's answer: a suggestion or
//! none, with one of the words `ok`, `off` and `failed`. A blank prompt, a bad body and a body over the bound of a start request are a
//! 400. A prompt the helper is not asked about (a credential shape) or cannot read whole (over 2,000 characters) is `ok` with no
//! suggestion and no call. A port that fails answers 200 with `failed`. The route reads and writes no item and no object, and its one
//! diagnostic line holds no word of the prompt. The port's AWS adapter invokes one function with the fixed op `help-prompt` and the
//! prompt, once, and waits 9 s at the most.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use aws_smithy_http_client::test_util::{NeverClient, ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::{
    HELP_PROMPT_TIMEOUT, RunSessionHelper, SfnExecution, help_prompt_payload, run_session_function,
};
use control_api::handler::{Deps, Execution, StoreError, V1Request, handle_logged};
use harness_protocol::api::v1::PromptHelpResponse;
use harness_protocol::direct::MAX_REQUEST_BYTES;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;
use support::{Bucket, NoExecution, Tables};

const ME: &str = "arn:aws:sts::123456789012:assumed-role/Admin/someone";
/// The prompt of the tests. Its words `zebra` and `quagga` stand nowhere else, so a line that holds one of them holds the prompt.
const PROMPT: &str = "make the zebra parser accept a quagga";
const CLEARER: &str =
    "Change the parser so that it accepts the other animal too, and keep its tests green.";

/// What the stand-in of the port does when it is asked.
enum Script {
    Answer(Option<&'static str>, &'static str),
    Unavailable,
    NotSetUp,
}

/// A stand-in of the port: it records every prompt it was asked about and answers by its script.
struct Helper {
    script: Script,
    asked: Mutex<Vec<String>>,
}

impl Helper {
    fn new(script: Script) -> Self {
        Helper {
            script,
            asked: Mutex::new(Vec::new()),
        }
    }
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Execution for &Helper {
    async fn start(&self, _name: &str, _input: &Value) -> Result<(), StoreError> {
        Err(StoreError::Unavailable("not used".into()))
    }
    async fn help_prompt(&self, prompt: &str) -> Result<PromptHelpResponse, StoreError> {
        self.asked.lock().unwrap().push(prompt.to_string());
        match &self.script {
            Script::Answer(suggestion, state) => Ok(PromptHelpResponse {
                suggestion: suggestion.map(str::to_string),
                state: (*state).to_string(),
            }),
            // The stand-in's error texts hold the prompt on purpose: the route must not pass them on.
            Script::Unavailable => Err(StoreError::Unavailable(format!("no answer for {prompt}"))),
            Script::NotSetUp => Err(StoreError::NotSetUp(format!("no grant for {prompt}"))),
        }
    }
}

fn request(caller: Option<&str>, method: &str, body: &str) -> V1Request {
    V1Request {
        method: method.into(),
        path: "/v1/prompt-help".into(),
        caller_arn: caller.map(str::to_string),
        source_ip: None,
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: body.into(),
    }
}

/// One request over empty tables and an empty bucket: the status, the body, the diagnostic lines, and the stores for a look afterwards.
async fn send<E: Execution>(execution: E, req: V1Request) -> (u16, Value, Vec<String>) {
    let (tables, bucket) = (Tables::default(), Bucket::default());
    let deps = Deps {
        store: &tables,
        blobs: &bucket,
        execution,
        account: "123456789012".into(),
        operators: vec![],
        controllers: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    };
    let (out, logs) = handle_logged(req, &deps).await;
    // Nothing is stored and nothing is read: no item, no object, no call of the object store, no search read.
    assert!(tables.runs.lock().unwrap().is_empty());
    assert!(tables.facts.lock().unwrap().is_empty());
    assert!(tables.search.lock().unwrap().is_empty());
    assert!(tables.search_calls.lock().unwrap().is_empty());
    assert_eq!((bucket.len(), bucket.calls()), (0, 0));
    assert!(bucket.touched().is_empty());
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

async fn ask(helper: &Helper, prompt: &str) -> (u16, Value, Vec<String>) {
    send(
        helper,
        request(Some(ME), "POST", &json!({"prompt": prompt}).to_string()),
    )
    .await
}

fn answer(suggestion: Option<&str>, state: &str) -> Value {
    json!({"suggestion": suggestion, "state": state})
}

fn holds_the_prompt(text: &str) -> bool {
    text.contains("zebra") || text.contains("quagga")
}

#[tokio::test]
async fn b668_a_request_without_a_caller_is_refused_and_the_port_is_not_asked() {
    let helper = Helper::new(Script::Answer(Some(CLEARER), "ok"));
    let body = json!({"prompt": PROMPT}).to_string();
    let (status, reply, logs) = send(&helper, request(None, "POST", &body)).await;
    assert_eq!(status, 403, "{reply}");
    assert_eq!(reply["code"], "forbidden");
    assert!(helper.asked().is_empty());
    assert!(logs.is_empty(), "{logs:?}");
}

#[tokio::test]
async fn b668_the_ports_answer_is_the_routes_answer() {
    let helper = Helper::new(Script::Answer(Some(CLEARER), "ok"));
    let (status, reply, logs) = ask(&helper, PROMPT).await;
    assert_eq!((status, reply), (200, answer(Some(CLEARER), "ok")));
    assert_eq!(
        helper.asked(),
        [PROMPT],
        "asked once, with the prompt as sent"
    );
    assert!(logs.is_empty(), "an answer writes no line: {logs:?}");

    for (script, want) in [
        (Script::Answer(None, "ok"), answer(None, "ok")),
        (Script::Answer(None, "off"), answer(None, "off")),
        (Script::Answer(None, "failed"), answer(None, "failed")),
    ] {
        let helper = Helper::new(script);
        let (status, reply, logs) = ask(&helper, PROMPT).await;
        assert_eq!((status, &reply), (200, &want));
        assert_eq!(helper.asked().len(), 1);
        assert!(logs.is_empty(), "{logs:?}");
    }
}

#[tokio::test]
async fn b668_a_suggestion_needs_the_word_ok_and_an_unknown_word_is_a_failure() {
    for (script, want) in [
        // A suggestion beside `off` or `failed` is dropped.
        (Script::Answer(Some(CLEARER), "off"), answer(None, "off")),
        (
            Script::Answer(Some(CLEARER), "failed"),
            answer(None, "failed"),
        ),
        // A word the contract does not hold is a failure, with no suggestion.
        (
            Script::Answer(Some(CLEARER), "done"),
            answer(None, "failed"),
        ),
        (Script::Answer(None, ""), answer(None, "failed")),
        (Script::Answer(Some(CLEARER), "OK"), answer(None, "failed")),
        // A blank suggestion is none.
        (Script::Answer(Some("  \n"), "ok"), answer(None, "ok")),
    ] {
        let helper = Helper::new(script);
        let (status, reply, _logs) = ask(&helper, PROMPT).await;
        assert_eq!((status, &reply), (200, &want));
    }
}

#[tokio::test]
async fn b668_a_failing_port_answers_200_with_failed_and_one_line_without_a_word_of_the_prompt() {
    for (script, reason) in [
        (Script::Unavailable, "unavailable"),
        (Script::NotSetUp, "not_set_up"),
    ] {
        let helper = Helper::new(script);
        let (status, reply, logs) = ask(&helper, PROMPT).await;
        assert_eq!((status, reply), (200, answer(None, "failed")));
        assert_eq!(helper.asked().len(), 1, "one call, no second attempt");
        assert_eq!(
            logs,
            [format!("prompt-help: the helper call failed ({reason})")]
        );
        assert!(!holds_the_prompt(&logs[0]), "{logs:?}");
    }
}

#[tokio::test]
async fn b668_a_blank_prompt_a_bad_body_and_a_body_over_the_bound_are_a_400_with_no_call() {
    let long = "zebra ".repeat(MAX_REQUEST_BYTES / 6 + 1);
    let over = json!({"prompt": long}).to_string();
    assert!(
        over.len() > MAX_REQUEST_BYTES,
        "TRIGGER PRESENT: the body is over the bound of a start request"
    );
    for body in [
        json!({"prompt": ""}).to_string(),
        json!({"prompt": "  \n\t"}).to_string(),
        String::new(),
        "{".to_string(),
        json!({"prompt": PROMPT, "model": "x"}).to_string(),
        json!({"prompt": 7}).to_string(),
        json!({"text": PROMPT}).to_string(),
        over,
    ] {
        let helper = Helper::new(Script::Answer(Some(CLEARER), "ok"));
        let (status, reply, logs) = send(&helper, request(Some(ME), "POST", &body)).await;
        let head: String = body.chars().take(60).collect();
        assert_eq!(status, 400, "{head}: {reply}");
        assert_eq!(reply["code"], "bad-request", "{head}");
        assert!(helper.asked().is_empty(), "{head}");
        assert!(!holds_the_prompt(&reply.to_string()), "{reply}");
        assert!(logs.is_empty(), "{logs:?}");
    }
}

#[tokio::test]
async fn b668_a_prompt_not_asked_about_or_too_long_to_read_is_ok_and_null_with_no_call() {
    // A word shaped like an access key id, built at run time so that no such word stands in the repository.
    let key = ["AK", "IA", "ABCDEFGHIJKLMNOP"].concat();
    let with_key = format!("deploy the zebra with the key {key} and report");
    let too_long = "zebra ".repeat(334);
    assert!(
        too_long.trim().chars().count() > 2_000,
        "TRIGGER PRESENT: over 2,000 characters"
    );
    let just_fits = "a".repeat(2_000);
    for (prompt, calls) in [(with_key, 0), (too_long, 0), (just_fits, 1)] {
        let helper = Helper::new(Script::Answer(None, "ok"));
        let (status, reply, logs) = ask(&helper, &prompt).await;
        assert_eq!((status, reply), (200, answer(None, "ok")));
        assert_eq!(helper.asked().len(), calls);
        assert!(logs.is_empty(), "{logs:?}");
    }
}

#[tokio::test]
async fn b668_another_method_is_405_and_a_port_without_the_helper_answers_off() {
    let helper = Helper::new(Script::Answer(Some(CLEARER), "ok"));
    for method in ["GET", "PUT", "DELETE"] {
        let (status, reply, _logs) = send(&helper, request(Some(ME), method, "")).await;
        assert_eq!(status, 405, "{method}: {reply}");
    }
    assert!(helper.asked().is_empty());

    // The default of the port: an execution client that has no helper serves no prompt help.
    let body = json!({"prompt": PROMPT}).to_string();
    let (status, reply, logs) = send(NoExecution, request(Some(ME), "POST", &body)).await;
    assert_eq!((status, reply), (200, answer(None, "off")));
    assert!(logs.is_empty(), "{logs:?}");
}

// ---- The AWS adapter.

/// One scripted answer of the service: the status, the headers and the body.
type Scripted<'a> = (u16, Vec<(&'a str, &'a str)>, &'a str);

fn replay(responses: Vec<Scripted<'_>>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(status, headers, body)| {
                let mut response = http::Response::builder().status(status);
                for (k, v) in headers {
                    response = response.header(k, v);
                }
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    response.body(SdkBody::from(body.to_string())).unwrap(),
                )
            })
            .collect(),
    )
}

macro_rules! client {
    ($sdk:ident, $http:expr) => {
        $sdk::Client::from_conf(
            $sdk::Config::builder()
                .behavior_version_latest()
                .region($sdk::config::Region::new("us-west-2"))
                .credentials_provider($sdk::config::Credentials::for_tests())
                .retry_config($sdk::config::retry::RetryConfig::disabled())
                .http_client($http.clone())
                .build(),
        )
    };
}

const FUNCTION: &str = "hamh-direct-run-session";

fn helper_over(r: &StaticReplayClient) -> RunSessionHelper {
    RunSessionHelper {
        client: client!(aws_sdk_lambda, r),
        function: FUNCTION.into(),
    }
}

#[test]
fn b668_the_payload_is_the_one_op_and_the_prompt_and_nothing_else() {
    assert_eq!(
        help_prompt_payload(PROMPT),
        json!({"op": "help-prompt", "prompt": PROMPT})
    );
    assert_eq!(help_prompt_payload("").as_object().unwrap().len(), 2);
    assert_eq!(HELP_PROMPT_TIMEOUT, Duration::from_secs(9));
}

#[tokio::test]
async fn b668_the_adapter_invokes_the_function_once_with_the_op_and_reads_the_answer() {
    let r = replay(vec![(
        200,
        vec![],
        r#"{"suggestion": "Change the parser.", "state": "ok"}"#,
    )]);
    let got = helper_over(&r).help_prompt(PROMPT).await.unwrap();
    assert_eq!(
        got,
        PromptHelpResponse {
            suggestion: Some("Change the parser.".into()),
            state: "ok".into()
        }
    );
    let sent = r.actual_requests().collect::<Vec<_>>();
    assert_eq!(sent.len(), 1, "one invocation");
    let q = sent[0];
    assert_eq!(q.method(), "POST");
    assert!(
        q.uri()
            .contains(&format!("/functions/{FUNCTION}/invocations")),
        "{}",
        q.uri()
    );
    assert_eq!(
        q.headers().get("x-amz-invocation-type"),
        Some("RequestResponse"),
        "the call waits for the answer"
    );
    let body: Value = serde_json::from_slice(q.body().bytes().unwrap()).unwrap();
    assert_eq!(body, json!({"op": "help-prompt", "prompt": PROMPT}));

    // The answers `off` and nothing to add come back as they are.
    for text in [
        r#"{"suggestion": null, "state": "off"}"#,
        r#"{"suggestion": null, "state": "ok"}"#,
    ] {
        let r = replay(vec![(200, vec![], text)]);
        let got = helper_over(&r).help_prompt(PROMPT).await.unwrap();
        assert_eq!(
            serde_json::to_value(&got).unwrap(),
            serde_json::from_str::<Value>(text).unwrap()
        );
    }
}

#[tokio::test]
async fn b668_every_failure_of_the_invocation_is_an_error_with_fixed_words() {
    let denied =
        r#"{"__type": "AccessDeniedException", "Message": "not allowed to invoke for the zebra"}"#;
    let missing = r#"{"__type": "ResourceNotFoundException", "Message": "no such function"}"#;
    let throttled = r#"{"__type": "TooManyRequestsException", "message": "slow down"}"#;
    let fault = r#"{"__type": "ServiceException", "message": "boom"}"#;
    let crashed =
        r#"{"errorMessage": "the zebra broke the function", "errorType": "Runtime.ExitError"}"#;
    for (status, headers, body, set_up) in [
        (
            403,
            vec![("x-amzn-errortype", "AccessDeniedException")],
            denied,
            false,
        ),
        (
            404,
            vec![("x-amzn-errortype", "ResourceNotFoundException")],
            missing,
            false,
        ),
        (
            429,
            vec![("x-amzn-errortype", "TooManyRequestsException")],
            throttled,
            true,
        ),
        (
            500,
            vec![("x-amzn-errortype", "ServiceException")],
            fault,
            true,
        ),
        // The function itself failed: HTTP 200 with the function-error header.
        (
            200,
            vec![("x-amz-function-error", "Unhandled")],
            crashed,
            true,
        ),
        // An answer that is no prompt-help answer.
        (200, vec![], r#"{"zebra": true}"#, true),
        (200, vec![], "not json about the zebra", true),
        (200, vec![], "", true),
    ] {
        let r = replay(vec![(status, headers, body)]);
        let e = helper_over(&r).help_prompt(PROMPT).await.unwrap_err();
        match (&e, set_up) {
            (StoreError::Unavailable(_), true) | (StoreError::NotSetUp(_), false) => {}
            other => panic!("{status} {body}: {other:?}"),
        }
        assert!(
            !holds_the_prompt(&e.to_string()),
            "the error holds no word of the prompt or of the service's text: {e}"
        );
        assert_eq!(r.actual_requests().count(), 1, "no second attempt");
    }
}

#[tokio::test]
async fn b668_an_invocation_that_never_answers_ends_at_the_adapters_limit() {
    let never = NeverClient::new();
    let helper = RunSessionHelper {
        client: client!(aws_sdk_lambda, never),
        function: FUNCTION.into(),
    };
    let started = std::time::Instant::now();
    let e = helper
        .help_prompt_within(PROMPT, Duration::from_millis(80))
        .await
        .unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
    assert!(e.to_string().contains("in time"), "{e}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the limit cut the wait: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn b668_the_stage_adapter_answers_off_without_a_helper_and_asks_the_helper_it_has() {
    let none = replay(vec![]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, none),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, none),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    assert_eq!(
        x.help_prompt(PROMPT).await.unwrap(),
        PromptHelpResponse {
            suggestion: None,
            state: "off".into()
        }
    );
    assert_eq!(none.actual_requests().count(), 0, "no call of any service");

    let r = replay(vec![(
        200,
        vec![],
        r#"{"suggestion": null, "state": "ok"}"#,
    )]);
    let x = SfnExecution {
        helper: Some(helper_over(&r)),
        gateway: None,
        ..x
    };
    assert_eq!(x.help_prompt(PROMPT).await.unwrap().state, "ok");
    assert_eq!(r.actual_requests().count(), 1);
}

#[test]
fn b668_the_helper_function_is_the_one_the_environment_names_or_none() {
    let with = |value: Option<&'static str>| {
        run_session_function(move |name| {
            assert_eq!(name, "RUN_SESSION_FUNCTION");
            value.map(str::to_string)
        })
    };
    assert_eq!(with(Some(FUNCTION)), Some(FUNCTION.to_string()));
    assert_eq!(
        with(Some("  hamh-x-run-session \n")),
        Some("hamh-x-run-session".to_string())
    );
    assert_eq!(
        with(None),
        None,
        "a stage without the variable serves no prompt help"
    );
    assert_eq!(with(Some("")), None);
    assert_eq!(with(Some("   ")), None);
}
