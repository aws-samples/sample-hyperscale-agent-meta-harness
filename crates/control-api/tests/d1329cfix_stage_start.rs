//! Review of issue 1329, part c: the start of the control-api function, in-process. `stage_start::start_reads` is what `main.rs` builds from the
//! function's environment: the parse of `HAMH_STAGE_DEPLOYED` with its one start line, the execution client of the run routes (`StageReads`
//! over `StageValues` over the Step Functions/SSM adapter, with the lock item of the harness table) and the version header's label store.
//! These tests build it over one shared configuration whose HTTP client is a fake that answers by the operation and counts every call, and
//! check where each read goes, the lines the start writes and the words of a lock read tried more than once. They also check that every
//! method `StageValues` does not change answers what its inner client answers.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::infallible_client_fn;
use aws_smithy_types::body::SdkBody;
use control_api::handler::{DeployLock, DeployedAs, Execution, StoreError};
use control_api::quota::{AccountQuota, QuotaRead};
use control_api::stage_reads::{StageReads, Tries};
use control_api::stage_start::{StartReads, required, start_reads};
use control_api::stage_values::{LockItem, StageDeployed, StageValues};
use control_api::version::LabelStore as _;
use harness_protocol::api::v1::PromptHelpResponse;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TREE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const LOCK_TEXT: &str =
    "token=tok-1329c\nholder=laptop:4242\nroute=runner\nstarted=2026-12-14T10:00:00Z\nbuild=";

fn the_variable() -> String {
    json!({"v": 1, "digest": "ddd", "sourceTree": TREE, "label": format!("9.99 {TREE}"), "instances": true}).to_string()
}

/// The answer of each operation the fake knows, by the `x-amz-target` header: a status and a body.
type Answers = Arc<Mutex<Vec<(String, u16, Value)>>>;

/// One fake HTTP client for every service of the shared configuration: it answers by the operation and keeps the operation of every call.
#[derive(Clone, Default)]
struct Services {
    answers: Answers,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Services {
    fn answer(&self, target: &str, status: u16, body: Value) {
        self.answers
            .lock()
            .unwrap()
            .push((target.into(), status, body));
    }

    fn config(&self) -> aws_config::SdkConfig {
        let answers = self.answers.clone();
        let seen = self.seen.clone();
        let http = infallible_client_fn(move |req: http::Request<SdkBody>| {
            let target = req
                .headers()
                .get("x-amz-target")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            seen.lock().unwrap().push(target.clone());
            let (status, body) = answers
                .lock()
                .unwrap()
                .iter()
                .find(|(t, _, _)| *t == target)
                .map(|(_, s, b)| (*s, b.clone()))
                .unwrap_or((
                    400,
                    json!({"__type": "UnknownOperationException", "message": "not in this fake"}),
                ));
            http::Response::builder()
                .status(status)
                .header("content-type", "application/x-amz-json-1.1")
                .body(body.to_string())
                .unwrap()
        });
        aws_config::SdkConfig::builder()
            .behavior_version(aws_config::BehaviorVersion::latest())
            .region(aws_config::Region::new("us-west-2"))
            .credentials_provider(aws_sdk_ssm::config::SharedCredentialsProvider::new(
                aws_sdk_ssm::config::Credentials::for_tests(),
            ))
            // The Lambda's shared configuration retries; the clients of the start's reads make one attempt per call all the same.
            .retry_config(
                aws_config::retry::RetryConfig::standard()
                    .with_max_attempts(3)
                    .with_initial_backoff(Duration::from_millis(1)),
            )
            .http_client(http)
            .build()
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    fn ssm_calls(&self) -> usize {
        self.seen()
            .iter()
            .filter(|t| t.starts_with("AmazonSSM."))
            .count()
    }
}

/// The function's environment: the three required variables, and `deployed` as HAMH_STAGE_DEPLOYED when given.
fn environment(deployed: Option<String>) -> impl Fn(&str) -> Option<String> {
    move |k: &str| match k {
        "RUN_STATE_MACHINE_ARN" => {
            Some("arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run".into())
        }
        "DEPLOYMENT_PARAMETER_PREFIX" => Some("/hamh/direct".into()),
        "TABLE_NAME" => Some("hamh-direct-harness".into()),
        "HAMH_STAGE_DEPLOYED" => deployed.clone(),
        _ => None,
    }
}

type Lines = Arc<Mutex<Vec<String>>>;

fn built(services: &Services, deployed: Option<String>) -> (StartReads, Vec<String>) {
    let lines: Lines = Arc::default();
    let kept = lines.clone();
    let reads = start_reads(&services.config(), environment(deployed), move |l: &str| {
        kept.lock().unwrap().push(l.to_string())
    })
    .expect("the start builds its reads");
    let out = lines.lock().unwrap().clone();
    (reads, out)
}

#[tokio::test]
async fn d1329cfix_the_start_with_the_variable_reads_no_parameter_store() {
    // The deploy's variable is there: no start line, the deployment, the Instances answer and the header's label come from it with no call, and
    // the lock is the one consistent GetItem of the harness table item.
    let services = Services::default();
    services.answer("DynamoDB_20120810.GetItem", 200, json!({}));
    let (reads, lines) = built(&services, Some(the_variable()));
    assert!(reads.from_variable);
    assert_eq!(
        lines,
        Vec::<String>::new(),
        "a value that parses says nothing at start"
    );
    let x = &reads.execution;
    assert_eq!(
        x.deployment().await,
        Ok(DeployedAs {
            digest: Some("ddd".into()),
            source_tree: Some(TREE.into()),
            label: Some(format!("9.99 {TREE}")),
        })
    );
    assert_eq!(x.instances_available().await, Ok(true));
    assert_eq!(x.deploy_lock().await, Ok(None), "no item is no lock");
    let label = reads.label.read().await.unwrap();
    assert_eq!(
        (label.label, label.tree),
        (Some(format!("9.99 {TREE}")), Some(TREE.into()))
    );
    assert_eq!(services.ssm_calls(), 0, "{:?}", services.seen());
    assert_eq!(
        services.seen(),
        ["DynamoDB_20120810.GetItem"],
        "one item read"
    );
    assert!(
        format!("{:?}", x.inner()).contains("fromVariable: true"),
        "{:?}",
        x.inner()
    );
    assert!(
        format!("{:?}", reads.label).contains("fromVariable: true"),
        "{:?}",
        reads.label
    );
}

#[tokio::test]
async fn d1329cfix_the_start_without_the_variable_says_so_once_and_reads_the_parameters() {
    // A missing value, and one that does not parse: one line at start, and the start's reads and the header go to Parameter Store as before.
    for deployed in [None, Some("{\"v\":1}".to_string())] {
        let services = Services::default();
        services.answer(
            "AmazonSSM.GetParameters",
            200,
            json!({"Parameters": [
                {"Name": "/hamh/direct/deployment-digest", "Type": "String", "Value": "ssm-digest"},
                {"Name": "/hamh/direct/deployed-source-tree", "Type": "String", "Value": TREE},
                {"Name": "/hamh/direct/release-version", "Type": "String", "Value": format!("9.98 {TREE}")}],
                "InvalidParameters": []}),
        );
        services.answer(
            "AmazonSSM.GetParameter",
            200,
            json!({"Parameter": {"Name": "/hamh/direct/deploy-lock", "Type": "String", "Value": LOCK_TEXT, "Version": 3}}),
        );
        let (reads, lines) = built(&services, deployed.clone());
        assert!(!reads.from_variable, "{deployed:?}");
        assert_eq!(lines.len(), 1, "{deployed:?}: one line at start: {lines:?}");
        let line: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(line["stageValuesFrom"], "parameter-store", "{line}");
        assert!(
            line["diagnostic"]
                .as_str()
                .unwrap()
                .contains("HAMH_STAGE_DEPLOYED"),
            "{line}"
        );
        let x = &reads.execution;
        assert_eq!(
            x.deployment().await.unwrap().digest.as_deref(),
            Some("ssm-digest")
        );
        assert_eq!(
            x.deploy_lock().await,
            Ok(Some(DeployLock {
                value: LOCK_TEXT.into(),
                written_epoch_s: None
            })),
            "the lock parameter"
        );
        assert_eq!(
            reads.label.read().await.unwrap().label,
            Some(format!("9.98 {TREE}"))
        );
        let seen = services.seen();
        assert!(
            !seen.iter().any(|t| t.starts_with("DynamoDB")),
            "no item read: {seen:?}"
        );
        assert_eq!(
            seen,
            [
                "AmazonSSM.GetParameters",
                "AmazonSSM.GetParameter",
                "AmazonSSM.GetParameters"
            ],
            "the deployment, the lock and the header, one call each"
        );
        assert!(format!("{:?}", x.inner()).contains("fromVariable: false"));
    }
}

#[tokio::test]
async fn d1329cfix_the_start_needs_its_three_variables() {
    for missing in [
        "RUN_STATE_MACHINE_ARN",
        "DEPLOYMENT_PARAMETER_PREFIX",
        "TABLE_NAME",
    ] {
        let env = environment(Some(the_variable()));
        let lookup = move |k: &str| if k == missing { None } else { env(k) };
        let err = start_reads(&Services::default().config(), lookup, |_: &str| {}).unwrap_err();
        assert_eq!(err, format!("missing environment variable {missing}"));
    }
    assert_eq!(
        required(&|_: &str| Some("x".to_string()), "ANY"),
        Ok("x".to_string())
    );
}

#[tokio::test]
async fn d1329cfix_the_lock_item_client_makes_one_attempt_per_call() {
    // The shared configuration retries 3 times; the client of the item read makes one attempt, so StageReads alone decides the tries.
    let services = Services::default();
    services.answer(
        "DynamoDB_20120810.GetItem",
        400,
        json!({"__type": "com.amazonaws.dynamodb.v20120810#ThrottlingException", "message": "Rate exceeded"}),
    );
    let config = services.config();
    let plain = aws_sdk_dynamodb::Client::new(&config);
    assert!(plain.get_item().table_name("t").send().await.is_err());
    assert_eq!(
        services.seen().len(),
        3,
        "TRIGGER PRESENT: a plain client of this configuration tries 3 times"
    );
    let one = control_api::stage_values::dynamodb_client(&config);
    assert!(one.get_item().table_name("t").send().await.is_err());
    assert_eq!(
        services.seen().len(),
        4,
        "one attempt: {:?}",
        services.seen()
    );
}

#[tokio::test]
async fn d1329cfix_a_tried_lock_read_of_the_lambda_says_which_store_it_read() {
    // With the variable a lock read tried more than once is the item's, in its own words; without it the same read is the lock parameter's,
    // in the words of the SSM reads.
    let quick = Tries {
        first_pause: Duration::from_millis(1),
        max_pause: Duration::from_millis(2),
        ..Tries::STANDARD
    };
    for deployed in [StageDeployed::parse(&the_variable()), None] {
        let inner = Answering::default();
        inner.lock_answers.lock().unwrap().extend([
            Err(StoreError::Unavailable("throttled".into())),
            Ok(Some(DeployLock {
                value: LOCK_TEXT.into(),
                written_epoch_s: None,
            })),
        ]);
        let item = Flaky::default();
        let from_item = deployed.is_some();
        let values = StageValues::with(inner, deployed, item.clone(), |_: &str| {});
        let lines: Lines = Arc::default();
        let kept = lines.clone();
        let x = StageReads::of_stage_values_with(values, quick, Instant::now, move |l: &str| {
            kept.lock().unwrap().push(l.into())
        });
        assert_eq!(
            x.deploy_lock().await.unwrap().map(|l| l.value),
            Some(LOCK_TEXT.into())
        );
        let all = lines.lock().unwrap().clone();
        assert_eq!(all.len(), 1, "one line for the tried read: {all:?}");
        let line: Value = serde_json::from_str(&all[0]).unwrap();
        if from_item {
            assert_eq!(*item.calls.lock().unwrap(), 2, "the item was read twice");
            assert_eq!(
                (line["stageRead"].as_str(), line["stageReadStore"].as_str()),
                (Some("deploy-lock-item"), Some("dynamodb")),
                "{line}"
            );
            assert_eq!(line["stageReadTries"], 2, "{line}");
            assert!(
                !all[0].contains("ssmRead") && !all[0].contains("Parameter Store"),
                "{line}"
            );
        } else {
            assert_eq!(
                *item.calls.lock().unwrap(),
                0,
                "no item read without the variable"
            );
            assert_eq!(
                (line["ssmRead"].as_str(), line["ssmReadTries"].as_u64()),
                (Some("deploy-lock"), Some(2)),
                "{line}"
            );
        }
    }
    // The Lambda's own constructor (the standard tries) reads the item again after a read that may pass.
    let item = Flaky::default();
    let values = StageValues::with(
        Answering::default(),
        StageDeployed::parse(&the_variable()),
        item.clone(),
        |_: &str| {},
    );
    let x = StageReads::of_stage_values(values);
    assert_eq!(
        x.deploy_lock().await.unwrap().map(|l| l.value),
        Some(LOCK_TEXT.into())
    );
    assert_eq!(
        *item.calls.lock().unwrap(),
        2,
        "tried again after the first failure"
    );
    assert_eq!(
        *x.inner().inner().calls.lock().unwrap(),
        Vec::<String>::new(),
        "the lock parameter is never read"
    );
}

/// A lock item reader that answers no item.
struct NoItem;

impl LockItem for NoItem {
    async fn read(&self) -> Result<Option<DeployLock>, StoreError> {
        Ok(None)
    }
}

/// A lock item reader that fails once with a read that may pass, then answers the lock.
#[derive(Clone, Default)]
struct Flaky {
    calls: Arc<Mutex<u32>>,
}

impl LockItem for Flaky {
    async fn read(&self) -> Result<Option<DeployLock>, StoreError> {
        let mut n = self.calls.lock().unwrap();
        *n += 1;
        if *n == 1 {
            return Err(StoreError::Unavailable("throttled".into()));
        }
        Ok(Some(DeployLock {
            value: LOCK_TEXT.into(),
            written_epoch_s: None,
        }))
    }
}

/// An execution client with a distinct answer of its own for each method; each call is recorded with its arguments.
#[derive(Default)]
struct Answering {
    calls: Mutex<Vec<String>>,
    lock_answers: Mutex<Vec<Result<Option<DeployLock>, StoreError>>>,
}

impl Answering {
    fn called(&self, what: String) {
        self.calls.lock().unwrap().push(what);
    }
}

impl Execution for Answering {
    async fn start(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        self.called(format!("start {name} {input}"));
        Err(StoreError::Refused("start-answer".into()))
    }

    async fn deploy_lock(&self) -> Result<Option<DeployLock>, StoreError> {
        self.called("deploy_lock".into());
        let mut answers = self.lock_answers.lock().unwrap();
        if answers.is_empty() {
            Ok(None)
        } else {
            answers.remove(0)
        }
    }

    async fn tpm_quota(&self, region: &str, code: &str) -> QuotaRead {
        self.called(format!("tpm_quota {region} {code}"));
        QuotaRead::Value(11.0)
    }

    async fn tpm_use(&self, region: &str, model: &str, window_min: u32) -> QuotaRead {
        self.called(format!("tpm_use {region} {model} {window_min}"));
        QuotaRead::Unread("tpm-use-answer".into())
    }

    async fn account_quota(&self, service: &str, code: &str) -> QuotaRead {
        self.called(format!("account_quota {service} {code}"));
        QuotaRead::Value(13.0)
    }

    async fn account_quota_of(&self, service: &str, code: &str) -> AccountQuota {
        self.called(format!("account_quota_of {service} {code}"));
        AccountQuota::Value {
            value: 14.0,
            unit: Some("none".into()),
            period: Some((1, "minute".into())),
        }
    }

    async fn sessions_in_use(&self, window_min: u32) -> QuotaRead {
        self.called(format!("sessions_in_use {window_min}"));
        QuotaRead::Value(15.0)
    }

    fn region(&self) -> Option<String> {
        self.called("region".into());
        Some("region-answer".into())
    }

    async fn help_prompt(&self, prompt: &str) -> Result<PromptHelpResponse, StoreError> {
        self.called(format!("help_prompt {prompt}"));
        Ok(PromptHelpResponse {
            suggestion: Some("help-answer".into()),
            state: PromptHelpResponse::OK.into(),
        })
    }

    async fn start_hold(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        self.called(format!("start_hold {name} {input}"));
        Err(StoreError::Refused("hold-answer".into()))
    }

    async fn stop_hold(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        self.called(format!("stop_hold {name} {cause}"));
        Err(StoreError::Unavailable("stop-hold-answer".into()))
    }

    async fn stop(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        self.called(format!("stop {name} {cause}"));
        Err(StoreError::NotSetUp("stop-answer".into()))
    }
}

#[tokio::test]
async fn d1329cfix_every_other_method_of_the_stage_values_answers_what_the_inner_client_answers() {
    // With the variable and without it: the methods StageValues does not change pass to the inner client with their arguments, and answer
    // the inner client's own answer.
    for deployed in [StageDeployed::parse(&the_variable()), None] {
        let x = StageValues::with(Answering::default(), deployed.clone(), NoItem, |_: &str| {});
        let input = json!({"k": 1});
        assert_eq!(
            x.start("n1", &input).await,
            Err(StoreError::Refused("start-answer".into()))
        );
        assert_eq!(
            x.tpm_quota("us-east-1", "L-1").await,
            QuotaRead::Value(11.0)
        );
        assert_eq!(
            x.tpm_use("us-east-2", "m", 5).await,
            QuotaRead::Unread("tpm-use-answer".into())
        );
        assert_eq!(
            x.account_quota("bedrock", "L-2").await,
            QuotaRead::Value(13.0)
        );
        assert_eq!(
            x.account_quota_of("bedrock", "L-3").await,
            AccountQuota::Value {
                value: 14.0,
                unit: Some("none".into()),
                period: Some((1, "minute".into()))
            }
        );
        assert_eq!(x.sessions_in_use(7).await, QuotaRead::Value(15.0));
        assert_eq!(x.region(), Some("region-answer".into()));
        assert_eq!(
            x.help_prompt("p").await.unwrap().suggestion.as_deref(),
            Some("help-answer")
        );
        assert_eq!(
            x.start_hold("h1", &input).await,
            Err(StoreError::Refused("hold-answer".into()))
        );
        assert_eq!(
            x.stop_hold("h2", "c1").await,
            Err(StoreError::Unavailable("stop-hold-answer".into()))
        );
        assert_eq!(
            x.stop("n2", "c2").await,
            Err(StoreError::NotSetUp("stop-answer".into()))
        );
        assert_eq!(
            *x.inner().calls.lock().unwrap(),
            [
                "start n1 {\"k\":1}",
                "tpm_quota us-east-1 L-1",
                "tpm_use us-east-2 m 5",
                "account_quota bedrock L-2",
                "account_quota_of bedrock L-3",
                "sessions_in_use 7",
                "region",
                "help_prompt p",
                "start_hold h1 {\"k\":1}",
                "stop_hold h2 c1",
                "stop n2 c2",
            ],
            "{deployed:?}"
        );
        assert_eq!(x.reads_item(), deployed.is_some());
    }
}
