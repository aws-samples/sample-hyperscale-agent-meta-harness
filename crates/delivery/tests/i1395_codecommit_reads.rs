//! Issue 1395: a burst of run starts was blocked at planning by throttled CodeCommit GetRepository reads (`ThrottlingException`, "Rate
//! exceeded"), and the block text named neither the service nor the operation. A transient CodeCommit error now names both
//! (`CodeCommit <operation>: <SDK text>`), and GetRepository makes one request per call: the SDK's own retries are off for that one
//! operation, so the tries of the gateway do not multiply with the SDK's. Every other CodeCommit call keeps the SDK's standard retries.
//! The CodeCommit answers are recorded HTTP exchanges (aws-smithy StaticReplayClient, as in `aws_adapters.rs`). No network.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use aws_sdk_codecommit::config::retry::RetryConfig;
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use delivery::aws::CodeCommitApi;
use delivery::checks::codecommit_arn;
use delivery::error::DeliveryError;
use delivery::gateway::{CodeCommit, NewComment, NewPullRequest};
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION};
use serde_json::json;
use std::time::Duration;

const REPO: &str = "hamh-e2e-reads-20261216";
const J11: &str = "application/x-amz-json-1.1";
const GET_REPOSITORY: &str = "CodeCommit_20150413.GetRepository";

fn replay(responses: Vec<(u16, String)>) -> StaticReplayClient {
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
                        .header("content-type", J11)
                        .body(SdkBody::from(body))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

/// The CodeCommit adapter over `r`, with `retry` on its client.
fn cc_with(r: &StaticReplayClient, retry: RetryConfig) -> CodeCommitApi {
    CodeCommitApi {
        client: aws_sdk_codecommit::Client::from_conf(
            aws_sdk_codecommit::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_codecommit::config::Region::new(E2E_REGION))
                .credentials_provider(aws_sdk_codecommit::config::Credentials::for_tests())
                .retry_config(retry)
                .http_client(r.clone())
                .build(),
        ),
    }
}

/// The adapter with no SDK retries, as the adapter tests build it.
fn cc(r: &StaticReplayClient) -> CodeCommitApi {
    cc_with(r, RetryConfig::disabled())
}

/// The SDK's standard retries (3 attempts), as `lambda::load_aws` gives every client, with a short backoff so the test takes no time.
fn standard() -> RetryConfig {
    RetryConfig::standard()
        .with_initial_backoff(Duration::from_millis(1))
        .with_max_backoff(Duration::from_millis(2))
}

/// The `x-amz-target` of each request the replay saw.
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

/// The throttle answer of the issue: HTTP 400, `ThrottlingException`, "Rate exceeded".
fn throttle() -> (u16, String) {
    (
        400,
        json!({"__type": "ThrottlingException", "message": "Rate exceeded"}).to_string(),
    )
}

fn service_error(kind: &str) -> (u16, String) {
    (400, json!({"__type": kind, "message": kind}).to_string())
}

fn repository() -> (u16, String) {
    (
        200,
        json!({"repositoryMetadata": {
            "accountId": E2E_ACCOUNT, "repositoryName": REPO, "Arn": codecommit_arn(REPO), "defaultBranch": "main"
        }})
        .to_string(),
    )
}

fn a_pull_request() -> NewPullRequest {
    NewPullRequest {
        repository: REPO.into(),
        title: "t".into(),
        description: "d".into(),
        source_ref: "refs/heads/harness/x".into(),
        destination_ref: "refs/heads/main".into(),
        client_request_token: "t".into(),
    }
}

fn a_comment() -> NewComment {
    NewComment {
        repository: REPO.into(),
        pull_request_id: "7".into(),
        before_commit_id: "d".repeat(40),
        after_commit_id: "s".repeat(40),
        content: "c".into(),
        client_request_token: "t".into(),
    }
}

fn unavailable_text<T: std::fmt::Debug>(r: Result<T, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Unavailable(m)) => m,
        other => panic!("not Unavailable: {other:?}"),
    }
}

// ---- the reads of the gateway, tried again ------------------------------------------------

use delivery::codecommit_reads::{CodeCommitReads, PauseFuture, Tries};
use delivery::gateway::{Created, FolderListing, PullRequestInfo, RepoMeta};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A clock that the test moves by hand: each read of it moves it on by `step` (the time a try takes), and each pause moves it on by its
/// length. The pauses are recorded and take no time.
struct Time {
    start: Instant,
    now: Mutex<Duration>,
    step: Duration,
    pauses: Mutex<Vec<Duration>>,
    lines: Mutex<Vec<String>>,
}

impl Time {
    fn new(step: Duration) -> Arc<Time> {
        Arc::new(Time {
            start: Instant::now(),
            now: Mutex::new(Duration::ZERO),
            step,
            pauses: Mutex::default(),
            lines: Mutex::default(),
        })
    }
    fn pauses(&self) -> Vec<Duration> {
        self.pauses.lock().unwrap().clone()
    }
    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

/// `inner` behind the reads, with `tries` and the clock, pause and log of `t`.
fn reads<C: CodeCommit>(inner: C, tries: Tries, t: &Arc<Time>) -> CodeCommitReads<C> {
    let (c, p, l) = (t.clone(), t.clone(), t.clone());
    CodeCommitReads::with(
        inner,
        tries,
        move || {
            let mut now = c.now.lock().unwrap();
            let at = c.start + *now;
            *now += c.step;
            at
        },
        move |d: Duration| -> PauseFuture {
            p.pauses.lock().unwrap().push(d);
            *p.now.lock().unwrap() += d;
            Box::pin(async {})
        },
        move |line: &str| l.lines.lock().unwrap().push(line.to_string()),
    )
}

/// Each recorded pause is at most the ceiling of its try.
fn under_ceilings(tries: &Tries, pauses: &[Duration]) {
    for (n, p) in pauses.iter().enumerate() {
        let failed = u32::try_from(n + 1).unwrap();
        assert!(*p <= tries.ceiling(failed), "pause {failed}: {p:?}");
    }
}

#[test]
fn i1395_the_standard_tries_are_8_with_pauses_from_0_2_s_doubling_to_5_s_inside_30_s() {
    let t = Tries::STANDARD;
    assert_eq!(t.tries, 8);
    let ceilings: Vec<u128> = (1..t.tries).map(|n| t.ceiling(n).as_millis()).collect();
    assert_eq!(ceilings, [200, 400, 800, 1_600, 3_200, 5_000, 5_000]);
    assert_eq!(t.bound, Duration::from_secs(30));
    // Nine reads of one stage try, each with every pause at its ceiling, end far inside the function's 900 s.
    assert!(9 * ceilings.iter().sum::<u128>() < 900_000 / 4);
    assert_eq!(t.ceiling(40), t.max_pause);
}

#[tokio::test]
async fn i1395_get_repository_throttled_twice_is_answered_on_the_third_request() {
    let r = replay(vec![throttle(), throttle(), repository()]);
    let t = Time::new(Duration::ZERO);
    let tries = Tries::STANDARD;
    let api = reads(cc(&r), tries, &t);
    let meta = api.get_repository(REPO).await.unwrap().unwrap();
    assert_eq!(meta.name, REPO);
    assert_eq!(meta.arn.as_deref(), Some(codecommit_arn(REPO).as_str()));
    assert_eq!(meta.account_id.as_deref(), Some(E2E_ACCOUNT));
    assert_eq!(targets(&r), vec![GET_REPOSITORY.to_string(); 3]);
    let pauses = t.pauses();
    assert_eq!(pauses.len(), 2);
    under_ceilings(&tries, &pauses);
    let lines = t.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(line["codecommitRead"], "GetRepository");
    assert_eq!(line["repository"], REPO);
    assert_eq!(line["codecommitReadTries"], 3);
    assert_eq!(line["codecommitReadOutcome"], "answered");
}

#[tokio::test]
async fn i1395_a_throttle_on_every_try_stops_at_the_bound_and_answers_unavailable_naming_the_operation()
 {
    // Each read of the clock moves it on by 10 s: the pause after the third try would end past the bound of 30 s, so no fourth try starts.
    let r = replay(vec![throttle(); 8]);
    let t = Time::new(Duration::from_secs(10));
    let tries = Tries::STANDARD;
    let api = reads(cc(&r), tries, &t);
    let text = unavailable_text(api.get_repository(REPO).await);
    assert!(text.contains("CodeCommit GetRepository"), "{text}");
    assert!(text.contains("ThrottlingException"), "{text}");
    assert_eq!(targets(&r), vec![GET_REPOSITORY.to_string(); 3]);
    assert!(3 < tries.tries);
    let pauses = t.pauses();
    assert_eq!(pauses.len(), 2);
    under_ceilings(&tries, &pauses);
    let lines = t.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(!lines[0].contains("Rate exceeded"), "{}", lines[0]);
    assert!(!lines[0].contains("ThrottlingException"), "{}", lines[0]);
    let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(line["codecommitRead"], "GetRepository");
    assert_eq!(line["repository"], REPO);
    assert_eq!(line["codecommitReadTries"], 3);
    assert_eq!(line["codecommitReadOutcome"], "unavailable");
}

#[tokio::test]
async fn i1395_a_throttle_on_all_8_tries_inside_the_bound_answers_the_last_error() {
    let r = replay(vec![throttle(); 9]);
    let t = Time::new(Duration::ZERO);
    let tries = Tries::STANDARD;
    let api = reads(cc(&r), tries, &t);
    let text = unavailable_text(api.get_repository(REPO).await);
    assert!(text.starts_with("CodeCommit GetRepository: "), "{text}");
    assert_eq!(targets(&r).len(), 8);
    let pauses = t.pauses();
    assert_eq!(pauses.len(), 7);
    under_ceilings(&tries, &pauses);
    let line: serde_json::Value = serde_json::from_str(&t.lines()[0]).unwrap();
    assert_eq!(line["codecommitReadTries"], 8);
    assert_eq!(line["codecommitReadOutcome"], "unavailable");
}

#[tokio::test]
async fn i1395_a_missing_repository_and_an_invalid_name_are_asked_once() {
    let r = replay(vec![
        service_error("RepositoryDoesNotExistException"),
        service_error("InvalidRepositoryNameException"),
    ]);
    let t = Time::new(Duration::ZERO);
    let api = reads(cc(&r), Tries::STANDARD, &t);
    assert_eq!(api.get_repository(REPO).await.unwrap(), None);
    assert_eq!(targets(&r).len(), 1);
    let got = api.get_repository(REPO).await;
    assert!(
        matches!(&got, Err(DeliveryError::Invalid(m)) if m.starts_with("CodeCommit GetRepository: InvalidRepositoryNameException")),
        "{got:?}"
    );
    assert_eq!(targets(&r).len(), 2);
    assert!(t.pauses().is_empty());
    assert!(t.lines().is_empty(), "{:?}", t.lines());
}

#[tokio::test]
async fn i1395_under_the_sdks_standard_retries_a_throttle_is_one_request_per_try() {
    let r = replay(vec![throttle(); 6]);
    let t = Time::new(Duration::ZERO);
    let tries = Tries {
        tries: 2,
        ..Tries::STANDARD
    };
    let api = reads(cc_with(&r, standard()), tries, &t);
    let text = unavailable_text(api.get_repository(REPO).await);
    assert!(text.contains("CodeCommit GetRepository"), "{text}");
    assert_eq!(targets(&r), vec![GET_REPOSITORY.to_string(); 2]);
    assert_eq!(t.pauses().len(), 1);
}

#[tokio::test]
async fn i1395_get_repository_makes_one_request_per_call_under_the_sdks_standard_retries() {
    // The adapter alone, on a client with the SDK's standard retries, as every client of the Lambda has.
    let r = replay(vec![throttle(), throttle(), throttle(), repository()]);
    let text = unavailable_text(cc_with(&r, standard()).get_repository(REPO).await);
    assert!(text.contains("CodeCommit GetRepository"), "{text}");
    assert_eq!(targets(&r), vec![GET_REPOSITORY.to_string()]);
}

#[tokio::test]
async fn i1395_every_other_codecommit_call_keeps_the_sdks_standard_retries() {
    // A guard: only GetRepository leaves the SDK's retries; CreateBranch is answered on its third attempt inside one call.
    let r = replay(vec![throttle(), throttle(), (200, "{}".to_string())]);
    let got = cc_with(&r, standard())
        .create_branch(REPO, "main", &"a".repeat(40))
        .await;
    assert_eq!(got, Ok(Created::Created));
    assert_eq!(targets(&r).len(), 3);
}

#[tokio::test]
async fn i1395_a_transient_codecommit_error_names_the_service_and_the_operation() {
    // Each CodeCommit call of the adapter answered with a throttle: `Unavailable`, whose text begins with the service and the operation, so
    // the block text the run machine records reads `unavailable: CodeCommit <operation>: ...`.
    let r = replay(vec![throttle(); 8]);
    let api = cc(&r);
    let texts: Vec<(&str, String)> = vec![
        (
            "GetRepository",
            unavailable_text(api.get_repository(REPO).await),
        ),
        (
            "CreateRepository",
            unavailable_text(api.create_repository(REPO, "d", &[]).await),
        ),
        (
            "CreateBranch",
            unavailable_text(api.create_branch(REPO, "main", &"a".repeat(40)).await),
        ),
        (
            "UpdateDefaultBranch",
            unavailable_text(api.update_default_branch(REPO, "main").await),
        ),
        (
            "CreatePullRequest",
            unavailable_text(api.create_pull_request(&a_pull_request()).await),
        ),
        (
            "GetPullRequest",
            unavailable_text(api.get_pull_request("7").await),
        ),
        (
            "CreatePullRequestApprovalRule",
            unavailable_text(api.create_approval_rule("7", "rule", "{}").await),
        ),
        (
            "PostCommentForPullRequest",
            unavailable_text(api.post_comment(&a_comment()).await),
        ),
    ];
    for (op, text) in texts {
        assert!(
            text.starts_with(&format!("CodeCommit {op}: ")),
            "{op}: {text}"
        );
        assert!(text.contains("ThrottlingException"), "{op}: {text}");
        assert!(
            DeliveryError::Unavailable(text.clone())
                .to_string()
                .starts_with(&format!("unavailable: CodeCommit {op}: ")),
            "{op}: {text}"
        );
    }
    assert_eq!(targets(&r).len(), 8);
}

/// A CodeCommit that records each call with its arguments and answers each with a canned answer or a throttle.
#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<String>>,
    throttled: bool,
    /// Calls throttled before the recorder answers, besides `throttled`.
    throttles: Mutex<u32>,
}

impl Recorder {
    fn saw(&self, call: String) -> Result<(), DeliveryError> {
        self.calls.lock().unwrap().push(call.clone());
        let mut left = self.throttles.lock().unwrap();
        let once = *left > 0;
        *left = left.saturating_sub(1);
        if self.throttled || once {
            Err(DeliveryError::unavailable(format!(
                "CodeCommit {call}: ThrottlingException"
            )))
        } else {
            Ok(())
        }
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

fn info() -> PullRequestInfo {
    PullRequestInfo {
        pull_request_id: "7".into(),
        revision_id: "r".into(),
        source_commit: "s".repeat(40),
        destination_commit: "d".repeat(40),
        repository: REPO.into(),
        source_ref: "refs/heads/harness/x".into(),
        destination_ref: "refs/heads/main".into(),
        merge_base: "d".repeat(40),
        merged: false,
        open: true,
        approval_rules: vec![("rule".into(), "{}".into())],
    }
}

impl CodeCommit for Recorder {
    async fn get_repository(&self, name: &str) -> Result<Option<RepoMeta>, DeliveryError> {
        self.saw(format!("GetRepository {name}"))?;
        Ok(None)
    }
    async fn create_repository(
        &self,
        name: &str,
        description: &str,
        tags: &[(String, String)],
    ) -> Result<Created, DeliveryError> {
        self.saw(format!("CreateRepository {name} {description} {tags:?}"))?;
        Ok(Created::Existed)
    }
    async fn create_branch(
        &self,
        repository: &str,
        branch: &str,
        commit_id: &str,
    ) -> Result<Created, DeliveryError> {
        self.saw(format!("CreateBranch {repository} {branch} {commit_id}"))?;
        Ok(Created::Created)
    }
    async fn update_default_branch(
        &self,
        repository: &str,
        branch: &str,
    ) -> Result<(), DeliveryError> {
        self.saw(format!("UpdateDefaultBranch {repository} {branch}"))
    }
    async fn create_pull_request(
        &self,
        pr: &NewPullRequest,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.saw(format!("CreatePullRequest {pr:?}"))?;
        Ok(info())
    }
    async fn get_pull_request(
        &self,
        pull_request_id: &str,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.saw(format!("GetPullRequest {pull_request_id}"))?;
        Ok(PullRequestInfo {
            merged: true,
            open: false,
            ..info()
        })
    }
    async fn create_approval_rule(
        &self,
        pull_request_id: &str,
        name: &str,
        content: &str,
    ) -> Result<Created, DeliveryError> {
        self.saw(format!(
            "CreatePullRequestApprovalRule {pull_request_id} {name} {content}"
        ))?;
        Ok(Created::Existed)
    }
    async fn post_comment(&self, c: &NewComment) -> Result<(), DeliveryError> {
        self.saw(format!("PostCommentForPullRequest {c:?}"))
    }
    async fn close_pull_request(&self, pull_request_id: &str) -> Result<(), DeliveryError> {
        self.saw(format!("UpdatePullRequestStatus {pull_request_id} CLOSED"))
    }
    // Issue 1471: the listing of the op pr-check, tried inside the call as GetRepository is (tests/i1471_pr_check.rs).
    async fn get_folder(
        &self,
        repository: &str,
        commit: &str,
        path: &str,
    ) -> Result<FolderListing, DeliveryError> {
        self.saw(format!("GetFolder {repository} {commit} {path}"))?;
        Ok(FolderListing::default())
    }
}

/// Every call but GetRepository, made through `api`, with the answers.
async fn every_other_call<C: CodeCommit>(api: &C) -> Vec<String> {
    let tags = vec![("owner".to_string(), "team-a".to_string())];
    vec![
        format!("{:?}", api.create_repository(REPO, "desc", &tags).await),
        format!(
            "{:?}",
            api.create_branch(REPO, "main", &"a".repeat(40)).await
        ),
        format!("{:?}", api.update_default_branch(REPO, "main").await),
        format!("{:?}", api.create_pull_request(&a_pull_request()).await),
        format!("{:?}", api.get_pull_request("7").await),
        format!("{:?}", api.create_approval_rule("7", "rule", "{}").await),
        format!("{:?}", api.post_comment(&a_comment()).await),
    ]
}

#[tokio::test]
async fn i1395_every_other_codecommit_call_passes_through_once_with_its_arguments_and_its_answer() {
    for throttled in [false, true] {
        let direct = Recorder {
            throttled,
            ..Recorder::default()
        };
        let want = every_other_call(&direct).await;
        let t = Time::new(Duration::ZERO);
        let api = reads(
            Recorder {
                throttled,
                ..Recorder::default()
            },
            Tries::STANDARD,
            &t,
        );
        assert_eq!(every_other_call(&api).await, want, "throttled {throttled}");
        assert_eq!(api.inner().calls(), direct.calls(), "throttled {throttled}");
        assert_eq!(api.inner().calls().len(), 7);
        assert!(t.pauses().is_empty());
        assert!(t.lines().is_empty());
    }
}

/// Issue 1403 adds `close_pull_request` (UpdatePullRequestStatus) to the trait: it passes through once, unchanged, as every call but
/// GetRepository does, with no try of its own and no log line.
#[tokio::test]
async fn i1395_close_pull_request_passes_through_once_with_its_argument_and_its_answer() {
    for throttled in [false, true] {
        let direct = Recorder {
            throttled,
            ..Recorder::default()
        };
        let want = format!("{:?}", direct.close_pull_request("7").await);
        let t = Time::new(Duration::ZERO);
        let api = reads(
            Recorder {
                throttled,
                ..Recorder::default()
            },
            Tries::STANDARD,
            &t,
        );
        assert_eq!(
            format!("{:?}", api.close_pull_request("7").await),
            want,
            "throttled {throttled}"
        );
        assert_eq!(api.inner().calls(), direct.calls(), "throttled {throttled}");
        assert_eq!(
            api.inner().calls(),
            vec!["UpdatePullRequestStatus 7 CLOSED".to_string()]
        );
        assert!(t.pauses().is_empty());
        assert!(t.lines().is_empty());
    }
}

// ---- a stage with 8 reads -----------------------------------------------------------------

#[allow(unused_imports)]
use crate::common;

use common::{
    BUCKET, FIXTURE, FakeAllowlist, FakeCodeCommit, LocalRemotes, MemBlobs, RUN as COMMON_RUN,
    common_gitleaks_bin, publish, tmp, work_repo,
};
use delivery::gateway::{Gateway, StageRequest, StageTarget};
use delivery::git::Git;
use harness_protocol::direct::ReadRepo;

/// The CodeCommit fake of the gateway tests, whose first GetRepository is throttled once.
struct FirstThrottled {
    inner: FakeCodeCommit,
    first: Mutex<bool>,
}

impl CodeCommit for FirstThrottled {
    async fn get_repository(&self, name: &str) -> Result<Option<RepoMeta>, DeliveryError> {
        let first = std::mem::replace(&mut *self.first.lock().unwrap(), false);
        if first {
            return Err(DeliveryError::unavailable(
                "CodeCommit GetRepository: service error: ThrottlingException: Rate exceeded",
            ));
        }
        self.inner.get_repository(name).await
    }
    async fn create_repository(
        &self,
        name: &str,
        description: &str,
        tags: &[(String, String)],
    ) -> Result<Created, DeliveryError> {
        self.inner.create_repository(name, description, tags).await
    }
    async fn create_branch(
        &self,
        repository: &str,
        branch: &str,
        commit_id: &str,
    ) -> Result<Created, DeliveryError> {
        self.inner
            .create_branch(repository, branch, commit_id)
            .await
    }
    async fn update_default_branch(
        &self,
        repository: &str,
        branch: &str,
    ) -> Result<(), DeliveryError> {
        self.inner.update_default_branch(repository, branch).await
    }
    async fn create_pull_request(
        &self,
        pr: &NewPullRequest,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.inner.create_pull_request(pr).await
    }
    async fn get_pull_request(
        &self,
        pull_request_id: &str,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.inner.get_pull_request(pull_request_id).await
    }
    async fn create_approval_rule(
        &self,
        pull_request_id: &str,
        name: &str,
        content: &str,
    ) -> Result<Created, DeliveryError> {
        self.inner
            .create_approval_rule(pull_request_id, name, content)
            .await
    }
    async fn post_comment(&self, c: &NewComment) -> Result<(), DeliveryError> {
        self.inner.post_comment(c).await
    }
    async fn close_pull_request(&self, pull_request_id: &str) -> Result<(), DeliveryError> {
        self.inner.close_pull_request(pull_request_id).await
    }
    async fn get_folder(
        &self,
        repository: &str,
        commit: &str,
        path: &str,
    ) -> Result<FolderListing, DeliveryError> {
        self.inner.get_folder(repository, commit, path).await
    }
}

#[tokio::test]
async fn i1395_a_stage_with_8_reads_whose_first_get_repository_is_throttled_is_staged() {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let names: Vec<String> = (1..=8).map(|i| format!("hamh-e2e-read-{i}")).collect();
    let (target, _) = work_repo(&root, "target-work", &[&[("app.py", "print('app')\n")]]);
    publish(&target, &remotes_dir, FIXTURE);
    for name in &names {
        let (w, _) = work_repo(
            &root,
            &format!("{name}-work"),
            &[&[("README.md", "read\n")]],
        );
        publish(&w, &remotes_dir, name);
    }
    let mut allowed = vec![format!("cc:{FIXTURE}")];
    allowed.extend(names.iter().map(|n| format!("cc:{n}")));
    let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
    let t = Time::new(Duration::ZERO);
    let gw = Gateway {
        codecommit: reads(
            FirstThrottled {
                inner: FakeCodeCommit::new(&remotes_dir),
                first: Mutex::new(true),
            },
            Tries::STANDARD,
            &t,
        ),
        allowlist: FakeAllowlist::with(&allowed),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new("git", &home),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    let req = StageRequest {
        required_base_sha: None,
        run_id: COMMON_RUN.into(),
        target: StageTarget::Repo(format!("cc:{FIXTURE}").parse().unwrap()),
        base_ref: None,
        from_run: None,
        container_signals: None,
        read_repos: names
            .iter()
            .map(|n| ReadRepo {
                repo: format!("cc:{n}").parse().unwrap(),
                branch: None,
            })
            .collect(),
        fetch_branches: Vec::new(),
        fetch_branch_count: None,
        fetch_branches_sha256: None,
    };
    let out = gw.stage(&req).await.unwrap();
    let staged: Vec<String> = out.read_repos.iter().map(|s| s.repo.to_string()).collect();
    let want: Vec<String> = names.iter().map(|n| format!("cc:{n}")).collect();
    assert_eq!(staged, want);
    // The throttled read was asked twice, every other repository once.
    let gets: Vec<String> = gw
        .codecommit
        .inner()
        .inner
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("GetRepository "))
        .collect();
    assert_eq!(gets.len(), 9, "{gets:?}");
    assert_eq!(t.pauses().len(), 1);
    let lines = t.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(line["repository"], names[0].as_str());
    assert_eq!(line["codecommitReadTries"], 2);
    assert_eq!(line["codecommitReadOutcome"], "answered");
}

#[tokio::test]
async fn i1395_a_ceiling_too_long_to_add_to_the_clock_ends_the_tries_without_a_panic() {
    // A pause of Duration::MAX cannot be added to the time since the first try: no further try starts, and the read answers its error.
    let r = replay(vec![throttle(); 3]);
    let t = Time::new(Duration::from_secs(1));
    let tries = Tries {
        tries: 3,
        first_pause: Duration::MAX,
        max_pause: Duration::MAX,
        bound: Duration::from_secs(30),
    };
    let api = reads(cc(&r), tries, &t);
    let text = unavailable_text(api.get_repository(REPO).await);
    assert!(text.starts_with("CodeCommit GetRepository: "), "{text}");
    assert_eq!(targets(&r).len(), 1);
    assert!(t.pauses().is_empty());
    assert!(t.lines().is_empty());
}

#[tokio::test]
async fn i1395_the_pauses_are_drawn_under_their_ceilings_not_set_to_them() {
    // Full jitter: 7 pauses drawn from zero to their ceilings in nanoseconds are not all at their ceilings, and not all alike.
    let r = replay(vec![throttle(); 8]);
    let t = Time::new(Duration::ZERO);
    let tries = Tries::STANDARD;
    let api = reads(cc(&r), tries, &t);
    assert!(api.get_repository(REPO).await.is_err());
    let pauses = t.pauses();
    assert_eq!(pauses.len(), 7);
    under_ceilings(&tries, &pauses);
    let ceilings: Vec<Duration> = (1..tries.tries).map(|n| tries.ceiling(n)).collect();
    assert_ne!(pauses, ceilings);
    assert!(pauses.iter().any(|p| *p != pauses[0]), "{pauses:?}");
}

#[tokio::test]
async fn i1395_a_refusal_after_a_throttle_is_answered_at_once_and_logged_as_refused() {
    let r = replay(vec![
        throttle(),
        service_error("InvalidRepositoryNameException"),
        repository(),
    ]);
    let t = Time::new(Duration::ZERO);
    let api = reads(cc(&r), Tries::STANDARD, &t);
    let got = api.get_repository(REPO).await;
    assert!(matches!(&got, Err(DeliveryError::Invalid(_))), "{got:?}");
    assert_eq!(targets(&r).len(), 2);
    assert_eq!(t.pauses().len(), 1);
    let line: serde_json::Value = serde_json::from_str(&t.lines()[0]).unwrap();
    assert_eq!(line["codecommitReadTries"], 2);
    assert_eq!(line["codecommitReadOutcome"], "refused");
    assert!(format!("{api:?}").starts_with("CodeCommitReads"), "{api:?}");
}

#[tokio::test]
async fn i1395_the_lambdas_reads_pause_for_real_and_answer_after_a_throttle() {
    // The reads of the Lambda (`CodeCommitReads::new`): the system clock, tokio's sleep (at most 0.2 s here) and the line on standard output.
    let api = CodeCommitReads::new(Recorder {
        throttles: Mutex::new(1),
        ..Recorder::default()
    });
    let started = Instant::now();
    assert_eq!(api.get_repository(REPO).await, Ok(None));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(api.inner().calls().len(), 2);
}

// ---- the Lambda's gateway -----------------------------------------------------------------

/// The SDK configuration of the Lambda over the replay `r`: the SDK's standard retries, as `lambda::load_aws` gives every client, with a
/// short backoff so the test takes no time.
fn lambda_sdk(r: &StaticReplayClient) -> aws_config::SdkConfig {
    aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new(E2E_REGION))
        .credentials_provider(
            aws_credential_types::provider::SharedCredentialsProvider::new(
                aws_sdk_codecommit::config::Credentials::for_tests(),
            ),
        )
        .retry_config(standard())
        .http_client(r.clone())
        .build()
}

#[tokio::test]
async fn i1395_the_lambdas_gateway_tries_a_throttled_get_repository_again() {
    // `lambda::gateway` puts the reads over the real adapter: GetRepository throttled twice is answered on the third request, one request
    // per try, with the pauses of `Tries::STANDARD` (at most 0.2 s and 0.4 s here).
    let t = tmp();
    let env = [
        ("BUCKET_NAME", "hamh-reads-harness"),
        ("TABLE_NAME", "hamh-reads-harness"),
        ("HAMH_STAGE", "direct"),
        ("HAMH_OWNER", "team-a"),
    ];
    let work = t.path().join("w");
    let cfg = delivery::lambda::Config::from_lookup(|k| {
        if k == "WORK_ROOT" {
            return Some(work.to_str().unwrap().to_string());
        }
        env.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_string())
    })
    .unwrap();
    let r = replay(vec![throttle(), throttle(), repository()]);
    let gw = delivery::lambda::gateway(&cfg, &lambda_sdk(&r)).unwrap();
    let meta = gw.codecommit.get_repository(REPO).await.unwrap().unwrap();
    assert_eq!(meta.arn.as_deref(), Some(codecommit_arn(REPO).as_str()));
    assert_eq!(targets(&r), vec![GET_REPOSITORY.to_string(); 3]);
}

#[test]
fn i1395_the_standard_pauses_are_at_most_16_2_s_in_all() {
    // The sum of the ceilings that `Tries::STANDARD` documents: 0.2 + 0.4 + 0.8 + 1.6 + 3.2 + 5 + 5 s.
    let t = Tries::STANDARD;
    let sum: Duration = (1..t.tries).map(|n| t.ceiling(n)).sum();
    assert_eq!(sum, Duration::from_millis(16_200));
    assert!(sum < t.bound);
}
