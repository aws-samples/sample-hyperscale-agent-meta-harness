//! Issue 1413: a run whose push-pr failed after every try ends `complete` with its zip and its label, and says why the repository part of its
//! delivery failed: `delivery.ready` and the Run item carry `deliveryProblem` (`pull-request` with `pushedBranch` when the gateway's error
//! carries the note that the branch was pushed, `push` with no branch otherwise). The detail of `run.completed` stays `pull request not
//! opened: <reason>` as the base wrote it. A run whose pull request opened, and a run without one by design, carry no member. The real
//! `statemachines/direct.asl.json` is walked over the in-process fakes, as `machine.rs` does.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use delivery::packager::PackageRequest;
use delivery::validator::ValidateRequest;
use harness_protocol::delivery_problem::{DeliveryProblem, DeliveryStep, pushed_note};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::asl::{Lambdas, Wait, direct_definition, walk};
use support::fakes::*;

const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";

/// How the repo-gateway answers `push-pr`.
#[derive(Clone)]
enum PushPr {
    Opens,
    Fails(&'static str, String),
    /// Issue 1544: the answer for a repository that takes no further pull request.
    Full(Value),
}

struct World {
    mem: Mem,
    push_pr: PushPr,
    builder: tokio::runtime::Handle,
}

impl World {
    fn new(mem: &Mem, push_pr: PushPr) -> World {
        World {
            mem: mem.clone(),
            push_pr,
            builder: tokio::runtime::Handle::current(),
        }
    }

    fn run_op(&self, payload: Value) -> Result<Value, (String, String)> {
        let op: Op = serde_json::from_value(payload)
            .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
        let deps = self.mem.deps();
        let h = self.builder.clone();
        tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
            .map_err(|e| (e.error_type().to_string(), e.to_string()))
    }
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => self.run_op(payload),
            "repo-gateway" => {
                match serde_json::from_value(payload).expect("the gateway parses the payload") {
                    GatewayRequest::Stage(_) => Ok(staged()),
                    GatewayRequest::NewRepo(_) => Ok(json!({"repo": "hamh-e2e-new-20261013"})),
                    GatewayRequest::PushPr(_) => match &self.push_pr {
                        PushPr::Opens => Ok(json!({"url": PR})),
                        PushPr::Full(answer) => Ok(answer.clone()),
                        PushPr::Fails(kind, message) => Err((kind.to_string(), message.clone())),
                    },
                    // Issues 1336 and 1393: control-api invokes these three; the run machine never does.
                    GatewayRequest::BaseExists(_)
                    | GatewayRequest::FetchBranch(_)
                    | GatewayRequest::StageMessageBranch(_)
                    | GatewayRequest::PostReport(_) => {
                        panic!("the run machine invokes no base-exists or fetch-branch")
                    }
                    // Issue 1471: the pull request check machine asks pr-check; the run machine never does.
                    GatewayRequest::PrCheck(_) => panic!("the run machine invokes no pr-check"),
                }
            }
            "bundle-validator" => {
                serde_json::from_value::<ValidateRequest>(payload)
                    .expect("the validator parses the payload");
                Ok(json!({"pass": true, "violations": []}))
            }
            "packager" => {
                let req: PackageRequest =
                    serde_json::from_value(payload).expect("the packager parses the payload");
                Ok(
                    json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": req.pr_url}),
                )
            }
            other => panic!("unknown function {other}"),
        }
    }

    fn event(&mut self, function: &str, payload: Value) -> Result<(), (String, String)> {
        assert_eq!(function, "run-session");
        let _ = self.run_op(payload);
        Ok(())
    }

    fn wait(&mut self, _function: &str, _token: &str) -> Wait {
        let n = self
            .mem
            .invocations()
            .last()
            .and_then(|b| b["turn"].as_u64())
            .map_or(1, |t| u32::try_from(t).unwrap());
        self.mem.put_bundle_t(n);
        self.mem.put_summary_t(
            n,
            &summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true),
        );
        Wait::Success(turn_output(true))
    }
}

fn seeded(target: RunTarget) -> Mem {
    let mem = Mem::default();
    mem.seed(target, "Add percent_change(a, b) with tests", MODEL);
    mem
}

/// The run walked to its end with `push_pr`: the run, `delivery.ready`, `run.completed` and the trace.
struct Ended {
    mem: Mem,
    ready: Value,
    completed: Value,
    trace: Vec<String>,
}

async fn walked(target: RunTarget, push_pr: PushPr) -> Ended {
    let mem = seeded(target);
    let mut w = World::new(&mem, push_pr);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    let events = mem.events();
    let ready = events
        .iter()
        .find(|(t, _)| t == "delivery.ready")
        .unwrap()
        .1
        .clone();
    let completed = events
        .iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1
        .clone();
    Ended {
        mem,
        ready,
        completed,
        trace: out.trace,
    }
}

fn pull_request_failure() -> String {
    format!(
        "unavailable: {}CodeCommit CreatePullRequest: MaximumOpenPullRequestsExceededException: 1000 open pull requests",
        pushed_note(&format!("harness/{RUN}"))
    )
}

const PUSH_FAILURE: &str = "unavailable: git push: error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429";

#[tokio::test(flavor = "multi_thread")]
async fn i1413_a_push_pr_that_fails_after_its_push_ends_complete_with_the_member_and_the_branch() {
    let reason = pull_request_failure();
    let e = walked(repo_target(), PushPr::Fails("Unavailable", reason.clone())).await;
    assert!(e.trace.contains(&"PrFailed".to_string()), "{:?}", e.trace);
    let run = e.mem.run();
    assert_eq!(run.status, GoalStatus::Complete);
    let want = DeliveryProblem {
        step: DeliveryStep::PullRequest,
        reason: "unavailable: CodeCommit CreatePullRequest: MaximumOpenPullRequestsExceededException: 1000 open pull requests".into(),
        pushed_branch: Some(format!("harness/{RUN}")),
    };
    assert_eq!(run.delivery_problem.as_deref(), Some(&want), "the Run item");
    assert_eq!(
        e.ready["deliveryProblem"],
        serde_json::to_value(&want).unwrap(),
        "delivery.ready"
    );
    assert_eq!(
        e.ready["artifactId"], "zip-0123456789abcdef0123",
        "the zip is delivered"
    );
    // The label and the detail are the base's for the same input: the detail keeps the reason as the gateway sent it.
    assert_eq!(e.completed["label"], "Cline reported done");
    assert_eq!(
        e.completed["detail"],
        format!("pull request not opened: {reason}")
    );
    assert!(!e.mem.event_types().contains(&"delivery.pr".to_string()));
}

/// Issue 1544: `push-pr` answers for a full repository with the page of its pull requests and the problem. The run is delivered as after a
/// caught failure, and nobody takes the page for a pull request, also when the packager hands it back as one of an earlier release does.
#[tokio::test(flavor = "multi_thread")]
async fn i1544_a_full_repository_ends_the_run_complete_with_the_way_out_and_no_link() {
    let page = PR.strip_suffix("/1/details").unwrap();
    let sentence = format!("cc:hamh-e2e-python-calc is full; harness/{RUN} holds the work");
    let answer = json!({"url": page, "problem": format!("{}{sentence}", pushed_note(&format!("harness/{RUN}")))});
    let e = walked(repo_target(), PushPr::Full(answer)).await;
    assert!(!e.trace.contains(&"PrFailed".to_string()), "{:?}", e.trace);
    let run = e.mem.run();
    assert_eq!(run.status, GoalStatus::Complete);
    let want = DeliveryProblem {
        step: DeliveryStep::PullRequest,
        reason: sentence.clone(),
        pushed_branch: Some(format!("harness/{RUN}")),
    };
    assert_eq!(run.delivery_problem.as_deref(), Some(&want), "the Run item");
    assert_eq!(
        e.ready["deliveryProblem"],
        serde_json::to_value(&want).unwrap()
    );
    assert!(e.ready.get("prUrl").is_none(), "{}", e.ready);
    assert_eq!(e.ready["artifactId"], "zip-0123456789abcdef0123");
    assert_eq!(e.completed["label"], "Cline reported done");
    let detail = e.completed["detail"].as_str().unwrap();
    assert!(detail.starts_with("pull request not opened: "), "{detail}");
    assert!(detail.ends_with(&sentence), "{detail}");
    assert!(!e.mem.event_types().contains(&"delivery.pr".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1413_a_push_pr_that_fails_at_or_before_its_push_carries_push_and_no_branch() {
    for (kind, reason) in [
        ("Unavailable", PUSH_FAILURE.to_string()),
        (
            "Refused",
            "delivery conflict: harness/01K5ZQ4T8M3N6P7R9S0V1W2X4Z moved".to_string(),
        ),
    ] {
        let e = walked(repo_target(), PushPr::Fails(kind, reason.clone())).await;
        let run = e.mem.run();
        assert_eq!(run.status, GoalStatus::Complete, "{kind}");
        let p = run
            .delivery_problem
            .clone()
            .expect("the Run item names the problem");
        assert_eq!(p.step, DeliveryStep::Push, "{kind}");
        assert_eq!(p.pushed_branch, None, "{kind}");
        assert_eq!(p.reason, reason, "{kind}");
        assert_eq!(e.ready["deliveryProblem"]["step"], "push", "{kind}");
        assert!(
            e.ready["deliveryProblem"].get("pushedBranch").is_none(),
            "{kind}"
        );
        assert_eq!(e.completed["label"], "Cline reported done", "{kind}");
        assert_eq!(
            e.completed["detail"],
            format!("pull request not opened: {reason}"),
            "{kind}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1413_a_run_whose_pull_request_opened_or_that_has_none_by_design_carries_no_member() {
    for (target, what) in [(repo_target(), "opened"), (RunTarget::S3Only, "s3-only")] {
        let e = walked(target, PushPr::Opens).await;
        assert_eq!(e.mem.run().status, GoalStatus::Complete, "{what}");
        assert!(e.mem.run().delivery_problem.is_none(), "{what}");
        assert!(
            e.ready.get("deliveryProblem").is_none(),
            "{what}: {}",
            e.ready
        );
    }
}

/// A walk that also keeps every payload the machine sent to run-session's finalize.
struct Recording(World, Vec<Value>);

impl Lambdas for Recording {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        if function == "run-session" && payload["op"] == "finalize" {
            self.1.push(payload.clone());
        }
        self.0.invoke(function, payload)
    }
    fn event(&mut self, function: &str, payload: Value) -> Result<(), (String, String)> {
        self.0.event(function, payload)
    }
    fn wait(&mut self, function: &str, token: &str) -> Wait {
        self.0.wait(function, token)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1413_a_second_finalize_of_the_same_input_writes_nothing_new() {
    let mem = seeded(repo_target());
    let mut w = Recording(
        World::new(&mem, PushPr::Fails("Unavailable", pull_request_failure())),
        vec![],
    );
    walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(w.1.len(), 1);
    let (run, events) = (mem.run(), mem.events());
    assert!(run.delivery_problem.is_some());
    let writes = mem.problem_writes();
    assert_eq!(writes.len(), 1, "one write of the member");
    // The machine runs one finalize at a time on the same input: a retry finds the run moved and writes the same events again.
    let again = w.0.run_op(w.1[0].clone());
    assert!(again.is_ok(), "{again:?}");
    assert_eq!(mem.run(), run, "the Run item is unchanged");
    assert_eq!(mem.events(), events, "no new event");
    assert_eq!(
        mem.problem_writes(),
        writes,
        "a run that has moved asks for no second write"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1413_a_write_of_the_member_that_finds_the_status_moved_is_no_error() {
    // The first attempt wrote the member and moved the run; a second attempt that read the run before the move finds the status moved:
    // the store answers `false` and the finalize goes on.
    let mem = seeded(repo_target());
    let mut w = Recording(
        World::new(&mem, PushPr::Fails("Unavailable", pull_request_failure())),
        vec![],
    );
    walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    let stored = mem.run();
    let earlier = harness_protocol::store::RunItem {
        status: GoalStatus::Active,
        ..stored.clone()
    };
    let deps = mem.deps();
    use run_session::ports::Store;
    let written = deps
        .store
        .set_delivery_problem(&earlier, stored.delivery_problem.as_deref().unwrap())
        .await
        .unwrap();
    assert!(!written);
    assert_eq!(mem.run(), stored);
}

// ---- the DynamoDB write ----------------------------------------------------------------------------------------------------------

const CCF: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException","message":"The conditional request failed"}"#;
const DDB_500: &str =
    r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#;

/// The adapter over recorded answers (aws-smithy `StaticReplayClient`, no network), as `aws_adapters.rs` builds it.
fn store(
    answers: Vec<(u16, &str)>,
) -> (
    run_session::aws::DynamoStore,
    aws_smithy_http_client::test_util::StaticReplayClient,
) {
    use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
    use aws_smithy_types::body::SdkBody;
    let r = StaticReplayClient::new(
        answers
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
    );
    let client = aws_sdk_dynamodb::Client::from_conf(
        aws_sdk_dynamodb::Config::builder()
            .behavior_version_latest()
            .region(aws_sdk_dynamodb::config::Region::new(
                harness_protocol::target::E2E_REGION,
            ))
            .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
            .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
            .http_client(r.clone())
            .build(),
    );
    (
        run_session::aws::DynamoStore {
            client,
            table: "hamh-direct-harness".into(),
            research_table: None,
        },
        r,
    )
}

#[tokio::test]
async fn i1413_the_adapter_writes_the_member_while_the_run_is_in_the_status_it_was_read_in() {
    use run_session::ports::Store;
    let (s, r) = store(vec![(200, "{}"), (400, CCF), (500, DDB_500)]);
    let run: harness_protocol::store::RunItem = serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": OWNER, "promptSha256": "ab".repeat(32),
        "target": {"mode": "repo", "repo": "cc:hamh-e2e-python-calc"}, "status": "active", "phase": "delivering",
        "enginePolicyVersion": 0, "createdAt": "2026-10-13T18:00:00Z", "version": 3
    }))
    .unwrap();
    let p = DeliveryProblem {
        step: DeliveryStep::PullRequest,
        reason: "unavailable: CodeCommit CreatePullRequest: ThrottlingException".into(),
        pushed_branch: Some(format!("harness/{RUN}")),
    };
    assert!(s.set_delivery_problem(&run, &p).await.unwrap());
    assert!(
        !s.set_delivery_problem(&run, &p).await.unwrap(),
        "a failed condition is false"
    );
    assert_eq!(
        s.set_delivery_problem(&run, &p)
            .await
            .unwrap_err()
            .error_type(),
        "RunSessionUnavailable"
    );
    let req = r.actual_requests().next().unwrap();
    assert_eq!(
        req.headers().get("x-amz-target"),
        Some("DynamoDB_20120810.UpdateItem")
    );
    let b: Value = serde_json::from_slice(req.body().bytes().unwrap()).unwrap();
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}})
    );
    assert_eq!(
        b["UpdateExpression"],
        "SET deliveryProblem = :p, #v = #v + :one"
    );
    assert_eq!(b["ConditionExpression"], "#status = :from");
    assert_eq!(
        b["ExpressionAttributeValues"][":from"],
        json!({"S": "active"})
    );
    assert_eq!(
        b["ExpressionAttributeValues"][":p"],
        json!({"M": {"step": {"S": "pull-request"}, "reason": {"S": p.reason}, "pushedBranch": {"S": format!("harness/{RUN}")}}})
    );
}
