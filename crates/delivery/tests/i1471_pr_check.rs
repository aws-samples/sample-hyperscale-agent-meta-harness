//! Issue 1471: the stage's pull request check starts through the machine `hamh-<stage>-prcheck`, whose state `Plan` asks the
//! repo-gateway op `pr-check` what to do. On the first call the op lists the root of the pull request's source commit (CodeCommit
//! GetFolder) and answers `start` only for a root `buildspec.yml` that is a regular file (`checks::is_build_file`), else `none`
//! with `NO_CHECKS_TO_RUN`. After a failed build it answers `pause` only for a busy source fetch (HTTP 429 or a 5xx inside the failed
//! DOWNLOAD_SOURCE phase) or a rate throttle of StartBuild, with a full-jitter pause under `GIT_TRIES.ceiling(tries)`, while
//! the pauses fit `budgetS` and the tries fit the history of one execution (`MAX_PR_CHECK_TRIES`); everything else is `fail`.
//!
//! Every Cause in this file is a synthetic fixture: no execution history of a failed `codebuild:startBuild.sync` was read. Its shape
//! (a build in PascalCase under `Build`, or bare in lower camel case) is the one the op is written to read, and the op fails closed on
//! any other. The GetFolder answers are scripted, recorded HTTP exchanges of the SDK (StaticReplayClient) or a real bare repository.
//! No network.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use common::*;
use delivery::aws::CodeCommitApi;
use delivery::codecommit_reads::{CodeCommitReads, PauseFuture, READ_TRIES};
use delivery::error::DeliveryError;
use delivery::gateway::{
    CodeCommit, Created, FolderFile, FolderListing, Gateway, NewComment, NewPullRequest,
    PullRequestInfo, RepoMeta,
};
use delivery::git::Git;
use delivery::git_tries::GIT_TRIES;
use delivery::pr_check::{MAX_PR_CHECK_TRIES, NO_CHECKS_TO_RUN, PrCheckRequest, pr_check};
use delivery::repo_names::RepoNames;
use delivery::throttle::ThrottleWait;
use harness_protocol::target::E2E_REGION;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const REPO: &str = "hamh-e2e-python-calc";

fn src() -> String {
    "a".repeat(40)
}

fn dst() -> String {
    "d".repeat(40)
}

/// The pull request of the rule's event, as the input transformer passes it.
fn pr() -> Value {
    json!({"repository": REPO, "pullRequestId": "7", "revisionId": "rev-7", "sourceCommit": src(), "destinationCommit": dst()})
}

/// The StartBuild arguments of the check: the five variables the rule passed before issue 1471, same names and values.
fn start() -> Value {
    json!({
        "SourceVersion": src(),
        "SourceTypeOverride": "CODECOMMIT",
        "SourceLocationOverride": format!("https://git-codecommit.{E2E_REGION}.amazonaws.com/v1/repos/{REPO}"),
        "EnvironmentVariablesOverride": [
            {"Name": "PR_ID", "Value": "7", "Type": "PLAINTEXT"},
            {"Name": "PR_REVISION", "Value": "rev-7", "Type": "PLAINTEXT"},
            {"Name": "SRC_COMMIT", "Value": src(), "Type": "PLAINTEXT"},
            {"Name": "DEST_COMMIT", "Value": dst(), "Type": "PLAINTEXT"},
            {"Name": "REPO", "Value": REPO, "Type": "PLAINTEXT"},
        ],
    })
}

/// The first call of the machine: no failure yet.
fn first(budget_s: u64) -> Value {
    json!({"pr": pr(), "tries": 0, "pausedS": 0, "budgetS": budget_s, "failure": null})
}

/// A call after a failed `Check`, with the failure as the machine's Catch writes it (`{Error, Cause}`).
fn after(tries: u32, paused_s: u64, budget_s: u64, error: &str, cause: &str) -> Value {
    json!({"pr": pr(), "tries": tries, "pausedS": paused_s, "budgetS": budget_s, "failure": {"Error": error, "Cause": cause}})
}

// ---- the scripted CodeCommit --------------------------------------------------------------------------------------------------------

/// GetFolder answers `listing` on every call; the op makes no other CodeCommit call.
struct Folders {
    listing: Result<FolderListing, DeliveryError>,
    calls: Mutex<Vec<String>>,
}

impl Folders {
    fn new(listing: Result<FolderListing, DeliveryError>) -> Self {
        Self {
            listing,
            calls: Mutex::default(),
        }
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

fn file(path: &str, mode: &str) -> FolderFile {
    FolderFile {
        relative_path: path.into(),
        file_mode: mode.into(),
    }
}

fn listing(files: Vec<FolderFile>) -> FolderListing {
    FolderListing {
        files,
        ..FolderListing::default()
    }
}

/// Every call but GetFolder fails the test: the op makes no other CodeCommit call.
macro_rules! only_get_folder {
    () => {
        async fn get_repository(&self, name: &str) -> Result<Option<RepoMeta>, DeliveryError> {
            unreachable!("pr-check reads no repository: {name}")
        }
        async fn create_repository(
            &self,
            name: &str,
            _description: &str,
            _tags: &[(String, String)],
        ) -> Result<Created, DeliveryError> {
            unreachable!("pr-check creates no repository: {name}")
        }
        async fn create_branch(
            &self,
            repository: &str,
            _branch: &str,
            _commit_id: &str,
        ) -> Result<Created, DeliveryError> {
            unreachable!("pr-check creates no branch in {repository}")
        }
        async fn update_default_branch(
            &self,
            repository: &str,
            _branch: &str,
        ) -> Result<(), DeliveryError> {
            unreachable!("pr-check changes no default branch of {repository}")
        }
        async fn create_pull_request(
            &self,
            pr: &NewPullRequest,
        ) -> Result<PullRequestInfo, DeliveryError> {
            unreachable!("pr-check opens no pull request: {pr:?}")
        }
        async fn get_pull_request(
            &self,
            pull_request_id: &str,
        ) -> Result<PullRequestInfo, DeliveryError> {
            unreachable!("pr-check reads no pull request: {pull_request_id}")
        }
        async fn create_approval_rule(
            &self,
            pull_request_id: &str,
            _name: &str,
            _content: &str,
        ) -> Result<Created, DeliveryError> {
            unreachable!("pr-check attaches no rule to {pull_request_id}")
        }
        async fn post_comment(&self, c: &NewComment) -> Result<(), DeliveryError> {
            unreachable!("pr-check posts nothing to the pull request: {c:?}")
        }
        async fn close_pull_request(&self, pull_request_id: &str) -> Result<(), DeliveryError> {
            unreachable!("pr-check closes no pull request: {pull_request_id}")
        }
    };
}

impl CodeCommit for Folders {
    only_get_folder!();
    async fn get_folder(
        &self,
        repository: &str,
        commit: &str,
        path: &str,
    ) -> Result<FolderListing, DeliveryError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("GetFolder {repository} {commit} {path}"));
        self.listing.clone()
    }
}

/// GetFolder busy once, then answered as `inner` answers.
struct BusyOnce {
    inner: Folders,
    busy: Mutex<bool>,
}

impl CodeCommit for BusyOnce {
    only_get_folder!();
    async fn get_folder(
        &self,
        repository: &str,
        commit: &str,
        path: &str,
    ) -> Result<FolderListing, DeliveryError> {
        if std::mem::replace(&mut *self.busy.lock().unwrap(), false) {
            return Err(DeliveryError::unavailable(
                "CodeCommit GetFolder: ThrottlingException: Rate exceeded",
            ));
        }
        self.inner.get_folder(repository, commit, path).await
    }
}

// ---- the wait: a fixed draw and a recorded log ----------------------------------------------------------------------------------

/// The gateway's wait with `draw` as its jitter (milliseconds from zero to the ceiling it is given) and its log lines kept.
fn wait(draw: fn(u64) -> u64) -> (ThrottleWait, Arc<Mutex<Vec<String>>>) {
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = lines.clone();
    let w = ThrottleWait::with(
        0,
        Arc::new(|| 1_790_337_600_000),
        Arc::new(|_| Box::pin(async {})),
        Arc::new(draw),
        Arc::new(move |l| kept.lock().unwrap().push(l)),
    );
    (w, lines)
}

/// The longest draw: the pause is the ceiling.
fn longest(c: u64) -> u64 {
    c
}

/// The shortest draw: the pause is one second.
fn shortest(_: u64) -> u64 {
    0
}

async fn ask_with(
    cc: &impl CodeCommit,
    w: &ThrottleWait,
    input: Value,
) -> Result<Value, DeliveryError> {
    let r: PrCheckRequest = serde_json::from_value(input).unwrap();
    pr_check(cc, &RepoNames::default(), w, &r)
        .await
        .map(|a| serde_json::to_value(a).unwrap())
}

/// The op's answer with the longest draw, and its log lines.
async fn ask(cc: &impl CodeCommit, input: Value) -> (Value, Vec<String>) {
    let (w, lines) = wait(longest);
    let a = ask_with(cc, &w, input).await.unwrap();
    let l = lines.lock().unwrap().clone();
    (a, l)
}

fn with_buildspec() -> Folders {
    Folders::new(Ok(listing(vec![
        file("README.md", "NORMAL"),
        file("buildspec.yml", "NORMAL"),
    ])))
}

/// The answer's every member is present, as the machine's ResultSelector reads each of them.
fn has_every_member(a: &Value) {
    for k in ["action", "start", "pauseS", "tries", "pausedS", "message"] {
        assert!(a.get(k).is_some(), "answer without {k}: {a}");
    }
    assert!(!a["message"].as_str().unwrap().is_empty(), "{a}");
}

/// A clock that stands still and pauses that are only recorded, so every one of the reads' tries is made.
fn reads<C: CodeCommit>(inner: C) -> (CodeCommitReads<C>, Arc<Mutex<Vec<Duration>>>) {
    let pauses: Arc<Mutex<Vec<Duration>>> = Arc::default();
    let kept = pauses.clone();
    let at = Instant::now();
    let r = CodeCommitReads::with(
        inner,
        READ_TRIES,
        move || at,
        move |d: Duration| -> PauseFuture {
            kept.lock().unwrap().push(d);
            Box::pin(async {})
        },
        |_: &str| {},
    );
    (r, pauses)
}

// ---- the first call --------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1471_a_root_buildspec_starts_the_check_with_the_five_variables() {
    let cc = with_buildspec();
    let (a, lines) = ask(&cc, first(480)).await;
    has_every_member(&a);
    assert_eq!(a["action"], "start");
    assert_eq!(a["start"], start());
    assert_eq!(a["tries"], 1);
    assert_eq!(a["pausedS"], 0);
    assert_eq!(a["pauseS"], Value::Null);
    assert_eq!(cc.calls(), vec![format!("GetFolder {REPO} {} /", src())]);
    assert!(lines.is_empty(), "the first call writes no line: {lines:?}");
}

#[tokio::test]
async fn i1471_an_executable_buildspec_starts_the_check() {
    let cc = Folders::new(Ok(listing(vec![file("buildspec.yml", "EXECUTABLE")])));
    let (a, _) = ask(&cc, first(480)).await;
    assert_eq!(a["action"], "start");
    assert_eq!(a["start"], start());
}

#[tokio::test]
async fn i1471_no_root_buildspec_file_runs_no_check() {
    assert_eq!(
        NO_CHECKS_TO_RUN,
        "No checks to run: the source commit has no file named buildspec.yml at its root, so no pull request check build started."
    );
    let name = || "buildspec.yml".to_string();
    let cases: Vec<(&str, FolderListing)> = vec![
        ("an empty root", FolderListing::default()),
        ("other files", listing(vec![file("README.md", "NORMAL")])),
        (
            "a symbolic link of that name",
            FolderListing {
                symbolic_links: vec![name()],
                ..FolderListing::default()
            },
        ),
        (
            "a link listed as a file of mode SYMLINK",
            listing(vec![file("buildspec.yml", "SYMLINK")]),
        ),
        (
            "a subfolder of that name",
            FolderListing {
                sub_folders: vec![name()],
                ..FolderListing::default()
            },
        ),
        (
            "a submodule of that name",
            FolderListing {
                sub_modules: vec![name()],
                ..FolderListing::default()
            },
        ),
        (
            "only sub/buildspec.yml",
            FolderListing {
                files: vec![file("sub/buildspec.yml", "NORMAL")],
                sub_folders: vec!["sub".into()],
                ..FolderListing::default()
            },
        ),
        (
            "another spelling",
            listing(vec![
                file("Buildspec.yml", "NORMAL"),
                file("buildspec.yaml", "NORMAL"),
            ]),
        ),
    ];
    for (what, l) in cases {
        let cc = Folders::new(Ok(l));
        let (a, _) = ask(&cc, first(480)).await;
        has_every_member(&a);
        assert_eq!(a["action"], "none", "{what}");
        assert_eq!(a["message"], NO_CHECKS_TO_RUN, "{what}");
        assert_eq!(a["start"], Value::Null, "{what}");
        assert_eq!(cc.calls().len(), 1, "{what}");
    }
}

#[tokio::test]
async fn i1471_a_getfolder_busy_through_every_try_is_unavailable_for_the_machines_retry() {
    for text in [
        "CodeCommit GetFolder: ThrottlingException: Rate exceeded",
        "CodeCommit GetFolder: InternalFailure: service error (HTTP 500)",
    ] {
        let (cc, pauses) = reads(Folders::new(Err(DeliveryError::unavailable(text))));
        let (w, _) = wait(longest);
        let r = ask_with(&cc, &w, first(480)).await;
        assert!(
            matches!(&r, Err(DeliveryError::Unavailable(_))),
            "a failed listing is never an empty one: {r:?}"
        );
        assert_eq!(
            cc.inner().calls().len(),
            usize::try_from(READ_TRIES.tries).unwrap(),
            "GetFolder is tried as the GetRepository reads are"
        );
        assert_eq!(
            pauses.lock().unwrap().len(),
            usize::try_from(READ_TRIES.tries - 1).unwrap()
        );
    }
}

#[tokio::test]
async fn i1471_a_getfolder_busy_once_is_tried_again_and_the_check_starts() {
    let (cc, pauses) = reads(BusyOnce {
        inner: with_buildspec(),
        busy: Mutex::new(true),
    });
    let (w, _) = wait(longest);
    let a = ask_with(&cc, &w, first(480)).await.unwrap();
    assert_eq!(a["action"], "start");
    assert_eq!(pauses.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn i1471_a_refused_listing_or_a_repository_outside_the_rule_fails() {
    for refusal in [
        DeliveryError::AccessDenied(
            "CodeCommit GetFolder: AccessDeniedException: not authorized".into(),
        ),
        DeliveryError::invalid("CodeCommit GetFolder: CommitDoesNotExistException: no such commit"),
        DeliveryError::invalid(
            "CodeCommit GetFolder: RepositoryDoesNotExistException: no such repository",
        ),
    ] {
        let cc = Folders::new(Err(refusal.clone()));
        let (a, _) = ask(&cc, first(480)).await;
        has_every_member(&a);
        assert_eq!(a["action"], "fail", "{refusal:?}");
        assert_eq!(a["start"], Value::Null);
    }
    let cc = with_buildspec();
    let mut outside = first(480);
    outside["pr"]["repository"] = json!("another-team-repo");
    let (a, _) = ask(&cc, outside).await;
    assert_eq!(a["action"], "fail");
    assert!(
        a["message"].as_str().unwrap().contains("another-team-repo"),
        "{a}"
    );
    assert!(
        cc.calls().is_empty(),
        "a repository outside the rule is never read"
    );
}

// ---- after a failed build: synthetic Causes --------------------------------------------------------------------------------------

/// One phase of a synthetic build: its type, its status and the messages of its contexts.
type Phase = (&'static str, &'static str, Vec<String>);

/// Synthetic fixture: the Cause of a failed `startBuild.sync` as the op reads it, PascalCase under `Build`.
fn wrapped(phases: &[Phase]) -> String {
    let ps: Vec<Value> = phases
        .iter()
        .map(|(t, s, msgs)| {
            json!({"PhaseType": t, "PhaseStatus": s,
                   "Contexts": msgs.iter().map(|m| json!({"StatusCode": "CLIENT_ERROR", "Message": m})).collect::<Vec<_>>()})
        })
        .collect();
    json!({"Build": {"Id": "hamh-direct-prcheck:0f0e0d0c", "BuildStatus": "FAILED", "Phases": ps}})
        .to_string()
}

/// Synthetic fixture: the same build bare (no wrapper) in lower camel case.
fn bare(phases: &[Phase]) -> String {
    let ps: Vec<Value> = phases
        .iter()
        .map(|(t, s, msgs)| {
            json!({"phaseType": t, "phaseStatus": s,
                   "contexts": msgs.iter().map(|m| json!({"statusCode": "CLIENT_ERROR", "message": m})).collect::<Vec<_>>()})
        })
        .collect();
    json!({"id": "hamh-direct-prcheck:0f0e0d0c", "buildStatus": "FAILED", "phases": ps}).to_string()
}

/// Synthetic fixture: the words of the burst of the issue.
const RPC_429: &str = "RPC failed; HTTP 429 curl 22 The requested URL returned error: 429";

/// Synthetic fixture: the Error name of a failed build task.
const BUILD_FAILED: &str = "States.TaskFailed";

/// The phases of a build whose source fetch failed with `message`.
fn fetch_failed(message: &str) -> Vec<Phase> {
    vec![
        ("SUBMITTED", "SUCCEEDED", vec![]),
        ("QUEUED", "SUCCEEDED", vec![]),
        ("PROVISIONING", "SUCCEEDED", vec![]),
        ("DOWNLOAD_SOURCE", "FAILED", vec![message.to_string()]),
    ]
}

fn one_line(lines: &[String]) -> Value {
    assert_eq!(
        lines.len(),
        1,
        "one line per answer after a failure: {lines:?}"
    );
    serde_json::from_str(&lines[0]).unwrap()
}

#[tokio::test]
async fn i1471_a_busy_download_with_the_build_wrapper_pauses() {
    let cc = with_buildspec();
    let cause = wrapped(&fetch_failed(&format!(
        "CLIENT_ERROR: error while downloading source: {RPC_429}"
    )));
    let (a, lines) = ask(&cc, after(1, 0, 480, BUILD_FAILED, &cause)).await;
    has_every_member(&a);
    assert_eq!(a["action"], "pause", "{a}");
    assert_eq!(a["pauseS"], 1, "the ceiling after one failed try is 1 s");
    assert_eq!(a["tries"], 2);
    assert_eq!(a["pausedS"], 1);
    assert_eq!(
        a["start"],
        start(),
        "every try starts the same pinned commit and revision"
    );
    assert!(cc.calls().is_empty(), "a later call lists nothing");
    let line = one_line(&lines);
    assert_eq!(line["prCheckTries"], 1);
    assert_eq!(line["prCheckOutcome"], "pause");
    assert_eq!(line["repository"], REPO);
    assert!(
        !lines[0].contains("RPC failed") && !lines[0].contains("downloading"),
        "never the Cause text: {}",
        lines[0]
    );
    // A later try pauses within its own ceiling.
    let (a, _) = ask(&cc, after(3, 3, 480, BUILD_FAILED, &cause)).await;
    assert_eq!(a["action"], "pause");
    let p = a["pauseS"].as_u64().unwrap();
    assert!((1..=GIT_TRIES.ceiling(3).as_secs()).contains(&p), "{p}");
    assert_eq!(a["tries"], 4);
    assert_eq!(a["pausedS"], 3 + p);
}

#[tokio::test]
async fn i1471_the_same_bare_with_lower_camel_keys_pauses() {
    let cc = with_buildspec();
    let cause = bare(&fetch_failed(RPC_429));
    let (a, _) = ask(&cc, after(1, 0, 480, BUILD_FAILED, &cause)).await;
    assert_eq!(a["action"], "pause", "{a}");
    assert_eq!(a["start"], start());
}

#[tokio::test]
async fn i1471_a_download_source_5xx_in_curl_or_git_words_pauses() {
    let cc = with_buildspec();
    for code in ["500", "502", "503", "504"] {
        for message in [
            format!(
                "fatal: unable to access 'https://git-codecommit.{E2E_REGION}.amazonaws.com/v1/repos/{REPO}/': The requested URL returned error: {code}"
            ),
            format!(
                "error: RPC failed; HTTP {code} curl 22 | fatal: the remote end hung up unexpectedly"
            ),
        ] {
            let cause = wrapped(&fetch_failed(&message));
            let (a, _) = ask(&cc, after(1, 0, 480, BUILD_FAILED, &cause)).await;
            assert_eq!(a["action"], "pause", "{message}");
        }
    }
}

#[tokio::test]
async fn i1471_yaml_file_error_or_401_403_at_the_fetch_fails() {
    let cc = with_buildspec();
    for message in [
        "YAML_FILE_ERROR: stat /codebuild/output/src123/src/buildspec.yml: no such file or directory".to_string(),
        format!(
            "fatal: unable to access 'https://git-codecommit.{E2E_REGION}.amazonaws.com/v1/repos/{REPO}/': The requested URL returned error: 403"
        ),
        "error: RPC failed; HTTP 401 curl 22 The requested URL returned error: 401".to_string(),
    ] {
        let cause = wrapped(&fetch_failed(&message));
        let (a, lines) = ask(&cc, after(1, 0, 480, BUILD_FAILED, &cause)).await;
        has_every_member(&a);
        assert_eq!(a["action"], "fail", "{message}");
        assert_eq!(a["pauseS"], Value::Null);
        let line = one_line(&lines);
        assert_eq!(line["prCheckOutcome"], "fail");
        assert_eq!(line["prCheckTries"], 1);
    }
}

#[tokio::test]
async fn i1471_a_build_phase_quoting_http_429_fails() {
    let cc = with_buildspec();
    let phases: Vec<Phase> = vec![
        ("DOWNLOAD_SOURCE", "SUCCEEDED", vec![]),
        ("INSTALL", "SUCCEEDED", vec![]),
        (
            "BUILD",
            "FAILED",
            vec![format!(
                "COMMAND_EXECUTION_ERROR: Error while executing command: pytest. Reason: exit status 1 (a test printed {RPC_429}; HTTP 429)"
            )],
        ),
    ];
    for cause in [wrapped(&phases), bare(&phases)] {
        let (a, _) = ask(&cc, after(1, 0, 480, BUILD_FAILED, &cause)).await;
        assert_eq!(
            a["action"], "fail",
            "a test failure is never tried again, whatever it prints"
        );
    }
    // The busy words anywhere else in the Cause do not count either: only the failed DOWNLOAD_SOURCE phase is read.
    let elsewhere = json!({"Build": {"BuildStatus": "FAILED", "Logs": {"Message": RPC_429},
        "Phases": [{"PhaseType": "DOWNLOAD_SOURCE", "PhaseStatus": "FAILED", "Contexts": [{"Message": "CLIENT_ERROR: repository not found"}]}]}})
    .to_string();
    let (a, _) = ask(&cc, after(1, 0, 480, BUILD_FAILED, &elsewhere)).await;
    assert_eq!(a["action"], "fail");
    // A busy message in a DOWNLOAD_SOURCE phase that did not fail counts neither.
    let succeeded: Vec<Phase> = vec![
        ("DOWNLOAD_SOURCE", "SUCCEEDED", vec![RPC_429.to_string()]),
        (
            "BUILD",
            "FAILED",
            vec!["COMMAND_EXECUTION_ERROR: exit status 1".to_string()],
        ),
    ];
    let (a, _) = ask(&cc, after(1, 0, 480, BUILD_FAILED, &wrapped(&succeeded))).await;
    assert_eq!(a["action"], "fail");
}

#[tokio::test]
async fn i1471_a_start_build_rate_throttle_without_a_build_pauses() {
    let cc = with_buildspec();
    for error in [
        "CodeBuild.ThrottlingException",
        "CodeBuild.TooManyRequestsException",
    ] {
        // Synthetic fixture: the text StartBuild answers when the account's rate is exceeded.
        let cause = "Rate exceeded (Service: CodeBuild, Status Code: 400)";
        let (a, lines) = ask(&cc, after(1, 0, 480, error, cause)).await;
        assert_eq!(a["action"], "pause", "{error}");
        assert_eq!(a["start"], start());
        assert_eq!(one_line(&lines)["prCheckOutcome"], "pause");
    }
}

#[tokio::test]
async fn i1471_an_account_limit_or_a_cause_that_is_not_json_fails() {
    let cc = with_buildspec();
    for (error, cause) in [
        (
            "CodeBuild.AccountLimitExceededException",
            "Cannot have more than 60 builds in queue for the account",
        ),
        (BUILD_FAILED, "the build failed (no JSON here)"),
        (BUILD_FAILED, "{\"truncated\": "),
        (BUILD_FAILED, "{\"Build\": {\"BuildStatus\": \"FAILED\"}}"),
        ("States.Timeout", ""),
        // A rate throttle's name whose Cause holds a build is read as a build, which here failed in no download.
        (
            "CodeBuild.ThrottlingException",
            "{\"Build\": {\"BuildStatus\": \"STOPPED\", \"Phases\": []}}",
        ),
    ] {
        let (a, _) = ask(&cc, after(1, 0, 480, error, cause)).await;
        assert_eq!(a["action"], "fail", "{error}: {cause}");
    }
}

#[tokio::test]
async fn i1471_a_pause_past_the_budget_fails_and_names_the_setting() {
    let cc = with_buildspec();
    let cause = wrapped(&fetch_failed(RPC_429));
    // tries 2: the ceiling is 2 s, the longest draw pauses 2 s.
    let (a, _) = ask(&cc, after(2, 478, 480, BUILD_FAILED, &cause)).await;
    assert_eq!(
        (a["action"].as_str(), a["pausedS"].as_u64()),
        (Some("pause"), Some(480)),
        "a pause that ends at the budget is made: {a}"
    );
    let (a, lines) = ask(&cc, after(2, 479, 480, BUILD_FAILED, &cause)).await;
    assert_eq!(a["action"], "fail", "{a}");
    assert!(
        a["message"]
            .as_str()
            .unwrap()
            .contains("HAMH_PR_CHECK_THROTTLE_WAIT_S"),
        "{a}"
    );
    assert_eq!(a["pausedS"], 479);
    assert_eq!(one_line(&lines)["prCheckOutcome"], "fail");
    // 0 means no build retry: the first failure fails at once.
    let (a, _) = ask(&cc, after(1, 0, 0, BUILD_FAILED, &cause)).await;
    assert_eq!(a["action"], "fail");
    assert!(
        a["message"]
            .as_str()
            .unwrap()
            .contains("HAMH_PR_CHECK_THROTTLE_WAIT_S"),
        "{a}"
    );
}

#[tokio::test]
async fn i1471_no_try_past_max_pr_check_tries() {
    let cc = with_buildspec();
    let cause = wrapped(&fetch_failed(RPC_429));
    let (w, _) = wait(shortest);
    let last = after(MAX_PR_CHECK_TRIES - 1, 0, 28_800, BUILD_FAILED, &cause);
    let a = ask_with(&cc, &w, last).await.unwrap();
    assert_eq!(a["action"], "pause");
    assert_eq!(a["tries"], MAX_PR_CHECK_TRIES);
    let past = after(MAX_PR_CHECK_TRIES, 0, 28_800, BUILD_FAILED, &cause);
    let a = ask_with(&cc, &w, past).await.unwrap();
    assert_eq!(a["action"], "fail", "{a}");
    assert!(
        a["message"]
            .as_str()
            .unwrap()
            .contains(&MAX_PR_CHECK_TRIES.to_string()),
        "the message says which bound ended the check: {a}"
    );
}

#[tokio::test]
async fn i1471_the_ceilings_double_from_one_to_twenty_seconds() {
    let ceilings: Vec<u64> = (1..=8).map(|n| GIT_TRIES.ceiling(n).as_secs()).collect();
    assert_eq!(ceilings, vec![1, 2, 4, 8, 16, 20, 20, 20]);
    let cc = with_buildspec();
    let cause = wrapped(&fetch_failed(RPC_429));
    for (n, ceiling) in (1..=8).zip(ceilings) {
        let (a, _) = ask(&cc, after(n, 0, 28_800, BUILD_FAILED, &cause)).await;
        assert_eq!(
            a["pauseS"], ceiling,
            "the longest draw after {n} failed tries"
        );
        let (w, _) = wait(shortest);
        let a = ask_with(&cc, &w, after(n, 0, 28_800, BUILD_FAILED, &cause))
            .await
            .unwrap();
        assert_eq!(a["pauseS"], 1, "the shortest draw is one second");
    }
}

#[tokio::test]
async fn i1471_the_lambdas_own_draw_is_a_whole_number_from_one_to_the_ceiling() {
    let cc = with_buildspec();
    let cause = wrapped(&fetch_failed(RPC_429));
    let w = ThrottleWait::with(
        0,
        Arc::new(|| 0),
        Arc::new(|_| Box::pin(async {})),
        Arc::new(delivery::throttle::random_upto),
        Arc::new(|_| {}),
    );
    for n in 1..=8 {
        for _ in 0..40 {
            let a = ask_with(&cc, &w, after(n, 0, 28_800, BUILD_FAILED, &cause))
                .await
                .unwrap();
            let p = a["pauseS"].as_u64().unwrap();
            assert!(
                (1..=GIT_TRIES.ceiling(n).as_secs()).contains(&p),
                "{n}: {p}"
            );
        }
    }
}

// ---- the gateway routes the op ---------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1471_the_gateway_routes_pr_check_and_lists_a_real_commit() {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (with, shas) = work_repo(
        &root,
        "with-work",
        &[&[
            ("buildspec.yml", "version: 0.2\n"),
            ("app.py", "print(1)\n"),
        ]],
    );
    publish(&with, &remotes_dir, REPO);
    let (without, other) = work_repo(
        &root,
        "without-work",
        &[&[("sub/buildspec.yml", "version: 0.2\n")]],
    );
    publish(&without, &remotes_dir, "hamh-e2e-no-check");
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new("git", &home),
        stage: "direct".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    let input = |repo: &str, sha: &str| {
        json!({"operation": "pr-check", "pr": {"repository": repo, "pullRequestId": "7", "revisionId": "rev-7",
               "sourceCommit": sha, "destinationCommit": dst()}, "tries": 0, "pausedS": 0, "budgetS": 480, "failure": null})
    };
    let a = delivery::lambda::gateway_event(&gw, input(REPO, &shas[0]))
        .await
        .unwrap();
    assert_eq!(a["action"], "start", "{a}");
    assert_eq!(a["start"]["SourceVersion"], shas[0]);
    let a = delivery::lambda::gateway_event(&gw, input("hamh-e2e-no-check", &other[0]))
        .await
        .unwrap();
    assert_eq!(a["action"], "none", "{a}");
    assert_eq!(a["message"], NO_CHECKS_TO_RUN);
    let calls = gw.codecommit.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(
        calls.iter().all(|c| c.starts_with("GetFolder ")),
        "{calls:?}"
    );
    // A commit the repository does not hold is a refusal, never an empty listing.
    let a = delivery::lambda::gateway_event(&gw, input(REPO, &"e".repeat(40)))
        .await
        .unwrap();
    assert_eq!(a["action"], "fail", "{a}");
    // A request the op cannot read is refused before any call.
    let bad = json!({"operation": "pr-check", "pr": {"repository": REPO}, "tries": 0, "pausedS": 0, "budgetS": 480, "failure": null});
    assert!(matches!(
        delivery::lambda::gateway_event(&gw, bad).await,
        Err(DeliveryError::Invalid(_))
    ));
}

// ---- the adapter: GetFolder over the SDK, one request per try ----------------------------------------------------------------------

const J11: &str = "application/x-amz-json-1.1";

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

/// The adapter with the SDK's standard retries, as `lambda::load_aws` gives every client: GetFolder turns them off for itself.
fn adapter(r: &StaticReplayClient) -> CodeCommitApi {
    CodeCommitApi {
        client: aws_sdk_codecommit::Client::from_conf(
            aws_sdk_codecommit::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_codecommit::config::Region::new(E2E_REGION))
                .credentials_provider(aws_sdk_codecommit::config::Credentials::for_tests())
                .retry_config(
                    aws_sdk_codecommit::config::retry::RetryConfig::standard()
                        .with_initial_backoff(Duration::from_millis(1))
                        .with_max_backoff(Duration::from_millis(2)),
                )
                .http_client(r.clone())
                .build(),
        ),
    }
}

#[tokio::test]
async fn i1471_the_adapter_reads_the_root_listing() {
    let body = json!({
        "commitId": src(), "folderPath": "/", "treeId": "t".repeat(40),
        "subFolders": [{"treeId": "1".repeat(40), "absolutePath": "src", "relativePath": "src"}],
        "files": [
            {"blobId": "2".repeat(40), "absolutePath": "buildspec.yml", "relativePath": "buildspec.yml", "fileMode": "NORMAL"},
            {"blobId": "3".repeat(40), "absolutePath": "run.sh", "relativePath": "run.sh", "fileMode": "EXECUTABLE"},
        ],
        "symbolicLinks": [{"blobId": "4".repeat(40), "absolutePath": "link", "relativePath": "link", "fileMode": "SYMLINK"}],
        "subModules": [{"commitId": "5".repeat(40), "absolutePath": "vendor", "relativePath": "vendor"}],
    });
    let r = replay(vec![(200, body.to_string())]);
    let got = adapter(&r).get_folder(REPO, &src(), "/").await.unwrap();
    assert_eq!(
        got,
        FolderListing {
            files: vec![
                file("buildspec.yml", "NORMAL"),
                file("run.sh", "EXECUTABLE")
            ],
            sub_folders: vec!["src".into()],
            symbolic_links: vec!["link".into()],
            sub_modules: vec!["vendor".into()],
        }
    );
    let req = r.actual_requests().next().unwrap();
    assert_eq!(
        req.headers().get("x-amz-target"),
        Some("CodeCommit_20150413.GetFolder")
    );
    let sent: Value = serde_json::from_slice(req.body().bytes().unwrap()).unwrap();
    assert_eq!(
        sent,
        json!({"repositoryName": REPO, "commitSpecifier": src(), "folderPath": "/"})
    );
}

#[tokio::test]
async fn i1471_the_adapter_answers_a_busy_getfolder_unavailable_and_a_refusal_not() {
    let busy = [
        (
            400,
            json!({"__type": "ThrottlingException", "message": "Rate exceeded"}).to_string(),
        ),
        (
            500,
            json!({"__type": "InternalFailure", "message": "internal"}).to_string(),
        ),
        (
            503,
            json!({"__type": "ServiceUnavailable", "message": "unavailable"}).to_string(),
        ),
    ];
    for (status, body) in busy {
        let r = replay(vec![(status, body.clone())]);
        let got = adapter(&r).get_folder(REPO, &src(), "/").await;
        assert!(
            matches!(&got, Err(DeliveryError::Unavailable(m)) if m.starts_with("CodeCommit GetFolder: ")),
            "{status} {body}: {got:?}"
        );
        assert_eq!(
            r.actual_requests().count(),
            1,
            "one request per try: the SDK's own retries are off for GetFolder"
        );
    }
    for kind in [
        "AccessDeniedException",
        "CommitDoesNotExistException",
        "RepositoryDoesNotExistException",
        "FolderDoesNotExistException",
        // A key problem is no busy answer: the check ends PrCheckFailed, not PrCheckNotStarted (issues 1465 and 1471).
        "EncryptionKeyAccessDeniedException",
    ] {
        let r = replay(vec![(
            400,
            json!({"__type": kind, "message": kind}).to_string(),
        )]);
        let got = adapter(&r).get_folder(REPO, &src(), "/").await;
        assert!(
            matches!(
                &got,
                Err(DeliveryError::AccessDenied(_) | DeliveryError::Invalid(_))
            ),
            "{kind} is a refusal, never tried again: {got:?}"
        );
        assert!(
            format!("{got:?}").contains(kind),
            "the text names the answer: {got:?}"
        );
    }
}

/// Issue 1525: the sentence that tells a person to try again comes when the check has stopped, never while it pauses and goes on by itself.
#[tokio::test]
async fn i1525_only_a_check_that_stopped_tells_the_person_to_try_again() {
    let cc = with_buildspec();
    let error = "CodeBuild.ThrottlingException";
    let cause = "Rate exceeded (Service: CodeBuild, Status Code: 400)";
    let said =
        "CodeBuild asked to slow down (too many requests at once); wait a minute, then try again.";
    let (pause, _) = ask(&cc, after(1, 0, 480, error, cause)).await;
    let (stopped, _) = ask(&cc, after(2, 480, 480, error, cause)).await;
    let (most, _) = ask(&cc, after(MAX_PR_CHECK_TRIES, 0, 28_800, error, cause)).await;
    assert_eq!(
        (&pause["action"], &stopped["action"]),
        (&json!("pause"), &json!("fail"))
    );
    let words = |a: &Value| a["message"].as_str().unwrap().to_string();
    assert!(!words(&pause).contains("try again"), "{}", words(&pause));
    assert!(words(&stopped).ends_with(said), "{}", words(&stopped));
    assert!(words(&most).ends_with(said), "{}", words(&most));
}
