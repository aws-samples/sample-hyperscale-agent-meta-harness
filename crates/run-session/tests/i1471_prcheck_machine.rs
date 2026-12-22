//! Issue 1471: `statemachines/prcheck.asl.json`, the machine the pull request rule starts, walked over the real repo-gateway op
//! `pr-check` (`delivery::pr_check`) and a scripted CodeBuild. The rule passes `{pr, tries: 0, pausedS: 0, budgetS, failure: null}`;
//! `Plan` asks the op, `Carry` keeps its counts, `Route` follows its word, `Pause` sleeps its pause and `Check` runs the build and
//! waits for it; a failed build goes back to `Plan` with the failure. Every Cause here is a synthetic fixture: no execution history
//! of a failed `codebuild:startBuild.sync` was read. The history budget of one execution (25,000 events) bounds the tries:
//! `MAX_PR_CHECK_TRIES` is computed here from the definition. No network.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::error::DeliveryError;
use delivery::gateway::{
    CodeCommit, Created, FolderFile, FolderListing, GatewayRequest, NewComment, NewPullRequest,
    PullRequestInfo, RepoMeta,
};
use delivery::pr_check::{MAX_PR_CHECK_TRIES, NO_CHECKS_TO_RUN, pr_check};
use delivery::repo_names::RepoNames;
use delivery::throttle::ThrottleWait;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use support::asl::{
    ATTEMPT_EVENTS, BUILD_SYNC, Lambdas, OTHER_STATE_EVENTS, SYNC_EVENTS, TASK_EVENTS, Wait,
    Walked, prcheck_definition, walk,
};

const REPO: &str = "hamh-e2e-python-calc";
/// The 25,000 events Step Functions keeps of one Standard execution.
const HISTORY_EVENTS_MAX: u64 = 25_000;

/// Synthetic fixture: a build whose source fetch the endpoint throttled, as the op reads a Cause.
fn busy_fetch() -> (String, String) {
    let cause = json!({"Build": {"BuildStatus": "FAILED", "Phases": [
        {"PhaseType": "PROVISIONING", "PhaseStatus": "SUCCEEDED"},
        {"PhaseType": "DOWNLOAD_SOURCE", "PhaseStatus": "FAILED", "Contexts": [
            {"StatusCode": "CLIENT_ERROR", "Message": "RPC failed; HTTP 429 curl 22 The requested URL returned error: 429"}]}]}});
    ("States.TaskFailed".into(), cause.to_string())
}

/// Synthetic fixture: a build whose tests failed.
fn test_failure() -> (String, String) {
    let cause = json!({"Build": {"BuildStatus": "FAILED", "Phases": [
        {"PhaseType": "DOWNLOAD_SOURCE", "PhaseStatus": "SUCCEEDED"},
        {"PhaseType": "BUILD", "PhaseStatus": "FAILED", "Contexts": [
            {"StatusCode": "COMMAND_EXECUTION_ERROR", "Message": "Error while executing command: pytest. Reason: exit status 1"}]}]}});
    ("States.TaskFailed".into(), cause.to_string())
}

/// The execution's input as the rule's input transformer writes it.
fn input(budget_s: u64) -> Value {
    json!({
        "pr": {"repository": REPO, "pullRequestId": "7", "revisionId": "rev-7", "sourceCommit": "a".repeat(40), "destinationCommit": "d".repeat(40)},
        "tries": 0, "pausedS": 0, "budgetS": budget_s, "failure": null,
    })
}

/// The root of the source commit as GetFolder lists it, or the error it answers on every call.
struct Root(Result<FolderListing, DeliveryError>);

impl CodeCommit for Root {
    async fn get_repository(&self, name: &str) -> Result<Option<RepoMeta>, DeliveryError> {
        unreachable!("{name}")
    }
    async fn create_repository(
        &self,
        name: &str,
        _: &str,
        _: &[(String, String)],
    ) -> Result<Created, DeliveryError> {
        unreachable!("{name}")
    }
    async fn create_branch(&self, r: &str, _: &str, _: &str) -> Result<Created, DeliveryError> {
        unreachable!("{r}")
    }
    async fn update_default_branch(&self, r: &str, _: &str) -> Result<(), DeliveryError> {
        unreachable!("{r}")
    }
    async fn create_pull_request(
        &self,
        pr: &NewPullRequest,
    ) -> Result<PullRequestInfo, DeliveryError> {
        unreachable!("the machine opens no pull request: {pr:?}")
    }
    async fn get_pull_request(&self, id: &str) -> Result<PullRequestInfo, DeliveryError> {
        unreachable!("{id}")
    }
    async fn create_approval_rule(
        &self,
        id: &str,
        _: &str,
        _: &str,
    ) -> Result<Created, DeliveryError> {
        unreachable!("the machine attaches no rule: {id}")
    }
    async fn post_comment(&self, c: &NewComment) -> Result<(), DeliveryError> {
        unreachable!("the machine posts nothing to the pull request: {c:?}")
    }
    async fn close_pull_request(&self, id: &str) -> Result<(), DeliveryError> {
        unreachable!("{id}")
    }
    async fn get_folder(&self, _: &str, _: &str, _: &str) -> Result<FolderListing, DeliveryError> {
        self.0.clone()
    }
}

fn with_buildspec() -> Root {
    Root(Ok(FolderListing {
        files: vec![FolderFile {
            relative_path: "buildspec.yml".into(),
            file_mode: "NORMAL".into(),
        }],
        ..FolderListing::default()
    }))
}

/// The machine's world: the op over `root`, a draw of `draw`, and the scripted builds (the last outcome repeats).
struct World {
    root: Root,
    wait: ThrottleWait,
    rt: tokio::runtime::Runtime,
    outcomes: VecDeque<Result<Value, (String, String)>>,
    /// The payload of every call of the op, in order.
    plans: Vec<Value>,
    /// The parameters of every build, in order.
    builds: Vec<Value>,
    /// Every sleep of the Wait state, in seconds.
    slept: Vec<u64>,
}

impl World {
    fn new(
        root: Root,
        draw: fn(u64) -> u64,
        outcomes: Vec<Result<Value, (String, String)>>,
    ) -> World {
        World {
            root,
            wait: ThrottleWait::with(
                0,
                Arc::new(|| 0),
                Arc::new(|_| Box::pin(async {})),
                Arc::new(draw),
                Arc::new(|_| {}),
            ),
            rt: tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap(),
            outcomes: outcomes.into(),
            plans: vec![],
            builds: vec![],
            slept: vec![],
        }
    }
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        assert_eq!(
            function, "repo-gateway",
            "the machine invokes the gateway alone"
        );
        self.plans.push(payload.clone());
        let req: GatewayRequest =
            serde_json::from_value(payload).expect("the gateway parses the payload");
        let GatewayRequest::PrCheck(r) = req else {
            panic!("the machine asks pr-check alone")
        };
        let answer = self
            .rt
            .block_on(pr_check(&self.root, &RepoNames::default(), &self.wait, &r));
        answer
            .map(|a| serde_json::to_value(a).unwrap())
            .map_err(|e| (e.error_type().to_string(), e.to_string()))
    }
    fn wait(&mut self, function: &str, _token: &str) -> Wait {
        panic!("the machine waits for no task token of {function}")
    }
    fn sleep(&mut self, seconds: u64) {
        self.slept.push(seconds);
    }
    fn build(&mut self, params: Value) -> Result<Value, (String, String)> {
        self.builds.push(params);
        let next = if self.outcomes.len() > 1 {
            self.outcomes.pop_front()
        } else {
            self.outcomes.front().cloned()
        };
        next.expect("a scripted build")
    }
}

fn longest(c: u64) -> u64 {
    c
}

fn shortest(_: u64) -> u64 {
    0
}

fn last(w: &Walked) -> &str {
    w.trace.last().unwrap()
}

/// The build's success as `startBuild.sync` answers it (synthetic).
fn succeeded() -> Result<Value, (String, String)> {
    Ok(json!({"Build": {"BuildStatus": "SUCCEEDED"}}))
}

/// The StartBuild parameters every try starts: the project, and the pinned commit and revision of the event.
fn pinned() -> Value {
    json!({
        "ProjectName": "${ProjectName}",
        "SourceVersion": "a".repeat(40),
        "SourceTypeOverride": "CODECOMMIT",
        "SourceLocationOverride": format!("https://git-codecommit.{}.amazonaws.com/v1/repos/{REPO}", harness_protocol::target::E2E_REGION),
        "EnvironmentVariablesOverride": [
            {"Name": "PR_ID", "Value": "7", "Type": "PLAINTEXT"},
            {"Name": "PR_REVISION", "Value": "rev-7", "Type": "PLAINTEXT"},
            {"Name": "SRC_COMMIT", "Value": "a".repeat(40), "Type": "PLAINTEXT"},
            {"Name": "DEST_COMMIT", "Value": "d".repeat(40), "Type": "PLAINTEXT"},
            {"Name": "REPO", "Value": REPO, "Type": "PLAINTEXT"},
        ],
    })
}

#[test]
fn i1471_a_busy_fetch_then_success_is_two_builds_and_one_pause() {
    let def = prcheck_definition();
    let mut w = World::new(
        with_buildspec(),
        longest,
        vec![Err(busy_fetch()), succeeded()],
    );
    let walked = walk(&def, input(480), &mut w);
    assert_eq!(last(&walked), "Checked", "{:?}", walked.trace);
    assert_eq!(walked.failed, None);
    assert_eq!(
        w.builds,
        vec![pinned(), pinned()],
        "the same pinned start, twice"
    );
    assert_eq!(w.slept, vec![1]);
    assert_eq!(walked.waits, vec![("Pause".to_string(), 1)]);
    assert_eq!(
        walked.trace,
        [
            "Plan", "Carry", "Route", "Check", "Plan", "Carry", "Route", "Pause", "Check",
            "Checked"
        ]
    );
    // The first call carries no failure; the second the build's failure as the Catch wrote it, and the counts Carry kept.
    assert_eq!(w.plans.len(), 2);
    assert_eq!(w.plans[0]["failure"], Value::Null);
    assert_eq!(
        (w.plans[0]["tries"].clone(), w.plans[0]["pausedS"].clone()),
        (json!(0), json!(0))
    );
    assert_eq!(w.plans[1]["failure"]["Error"], "States.TaskFailed");
    assert_eq!(w.plans[1]["failure"]["Cause"], busy_fetch().1);
    assert_eq!(
        (w.plans[1]["tries"].clone(), w.plans[1]["pausedS"].clone()),
        (json!(1), json!(0))
    );
    assert_eq!(w.plans[1]["budgetS"], 480);
    assert_eq!(
        walked.caught,
        vec![("Check".to_string(), "States.TaskFailed".to_string())]
    );
    // The walker counts what the loop's states write, one attempt each.
    let plan = TASK_EVENTS + ATTEMPT_EVENTS;
    let check = TASK_EVENTS + ATTEMPT_EVENTS + SYNC_EVENTS;
    let other = OTHER_STATE_EVENTS;
    assert_eq!(
        walked.events,
        1 + (plan + 2 * other + check) + (plan + 3 * other + check) + other + 1
    );
}

#[test]
fn i1471_no_root_buildspec_starts_no_build() {
    let def = prcheck_definition();
    let mut w = World::new(
        Root(Ok(FolderListing::default())),
        longest,
        vec![succeeded()],
    );
    let walked = walk(&def, input(480), &mut w);
    assert_eq!(walked.trace, ["Plan", "Carry", "Route", "NoChecksToRun"]);
    assert_eq!(walked.failed, None);
    assert!(w.builds.is_empty(), "no build starts");
    assert_eq!(walked.output["plan"]["message"], NO_CHECKS_TO_RUN);
    assert_eq!(def["States"]["NoChecksToRun"]["Type"], "Succeed");
}

#[test]
fn i1471_a_test_failure_is_one_build_and_the_fail_state() {
    let def = prcheck_definition();
    let mut w = World::new(with_buildspec(), longest, vec![Err(test_failure())]);
    let walked = walk(&def, input(480), &mut w);
    assert_eq!(last(&walked), "PrCheckFailed", "{:?}", walked.trace);
    assert_eq!(w.builds.len(), 1, "a test failure is never tried again");
    assert!(w.slept.is_empty());
    let (error, cause) = walked.failed.clone().unwrap();
    assert_eq!(error, "PrCheckFailed");
    assert!(!cause.is_empty(), "the Fail state says why: {cause}");
}

#[test]
fn i1471_no_further_try_after_the_budget() {
    let def = prcheck_definition();
    // The longest draw pauses 1, 2, 4 and 8 s (15 s in all) inside a budget of 20 s; the fifth pause, 16 s, would pass it.
    let mut w = World::new(with_buildspec(), longest, vec![Err(busy_fetch())]);
    let walked = walk(&def, input(20), &mut w);
    assert_eq!(last(&walked), "PrCheckFailed", "{:?}", walked.trace);
    assert_eq!(w.slept, vec![1, 2, 4, 8]);
    assert_eq!(
        w.builds.len(),
        5,
        "one build per try, and none after the budget"
    );
    assert!(w.builds.iter().all(|b| *b == pinned()));
    let (_, cause) = walked.failed.clone().unwrap();
    assert!(
        cause.contains("HAMH_PR_CHECK_THROTTLE_WAIT_S"),
        "the Fail state names the bound that ended it: {cause}"
    );
    // 0 means no build retry: one build, then the Fail state.
    let mut w = World::new(with_buildspec(), longest, vec![Err(busy_fetch())]);
    let walked = walk(&def, input(0), &mut w);
    assert_eq!(last(&walked), "PrCheckFailed");
    assert_eq!(w.builds.len(), 1);
    assert!(w.slept.is_empty());
}

#[test]
fn i1471_a_plan_that_keeps_failing_ends_in_pr_check_not_started() {
    let def = prcheck_definition();
    let busy = Root(Err(DeliveryError::unavailable(
        "CodeCommit GetFolder: ThrottlingException: Rate exceeded",
    )));
    let mut w = World::new(busy, longest, vec![succeeded()]);
    let walked = walk(&def, input(480), &mut w);
    assert_eq!(walked.trace, ["Plan", "PrCheckNotStarted"]);
    assert!(w.builds.is_empty());
    let retry = &def["States"]["Plan"]["Retry"][0];
    assert_eq!(
        u64::try_from(w.plans.len()).unwrap(),
        1 + retry["MaxAttempts"].as_u64().unwrap(),
        "Unavailable is retried by the state's Retry"
    );
    assert_eq!(walked.failed.clone().unwrap().0, "PrCheckNotStarted");
}

/// The worst history of a state: a Task with every attempt its Retry allows, a build task with its submitted event, any other state 2.
fn worst(st: &Value) -> u64 {
    if st["Type"] != "Task" {
        return OTHER_STATE_EVENTS;
    }
    let attempts = 1 + st["Retry"].as_array().map_or(0, |rs| {
        rs.iter()
            .map(|r| r["MaxAttempts"].as_u64().unwrap_or(3))
            .sum::<u64>()
    });
    let sync = if st["Resource"] == BUILD_SYNC {
        SYNC_EVENTS
    } else {
        0
    };
    TASK_EVENTS + (ATTEMPT_EVENTS + sync) * attempts
}

#[test]
fn i1471_max_tries_fit_the_history() {
    let def = prcheck_definition();
    let st = &def["States"];
    // The loop of one more try, read from the definition: Check fails into Plan, Plan -> Carry -> Route -> Pause -> Check.
    assert_eq!(st["Check"]["Catch"][0]["Next"], "Plan");
    assert_eq!(st["Plan"]["Next"], "Carry");
    assert_eq!(st["Carry"]["Next"], "Route");
    assert_eq!(st["Pause"]["Next"], "Check");
    let route_to = |word: &str| {
        st["Route"]["Choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["StringEquals"] == word)
            .unwrap()["Next"]
            .clone()
    };
    assert_eq!(route_to("pause"), "Pause");
    assert_eq!(route_to("start"), "Check");
    let loop_events: u64 = ["Plan", "Carry", "Route", "Pause", "Check"]
        .iter()
        .map(|n| worst(&st[*n]))
        .sum();
    // The first pass: the execution's start, Plan, Carry, Route, Check, and the end state with the execution's end; the last answer
    // (`fail`) is one more Plan, Carry and Route before the Fail state.
    let first_pass =
        1 + worst(&st["Plan"]) + worst(&st["Carry"]) + worst(&st["Route"]) + worst(&st["Check"]);
    let end =
        worst(&st["Plan"]) + worst(&st["Carry"]) + worst(&st["Route"]) + OTHER_STATE_EVENTS + 1;
    let loops = (HISTORY_EVENTS_MAX - first_pass - end) / loop_events;
    // MAX_PR_CHECK_TRIES counts the first try too: the first pass and `loops` more.
    assert_eq!(
        u64::from(MAX_PR_CHECK_TRIES),
        1 + loops,
        "loop {loop_events} events, first pass {first_pass}, end {end}"
    );
    assert!(
        first_pass + u64::from(MAX_PR_CHECK_TRIES - 1) * loop_events + end <= HISTORY_EVENTS_MAX
    );
    assert!(first_pass + u64::from(MAX_PR_CHECK_TRIES) * loop_events + end > HISTORY_EVENTS_MAX);
}

#[test]
fn i1471_the_tries_end_at_max_pr_check_tries_inside_the_history() {
    let def = prcheck_definition();
    // The shortest draw pauses 1 s each time, so the budget never ends the tries: the count does.
    let mut w = World::new(with_buildspec(), shortest, vec![Err(busy_fetch())]);
    let walked = walk(&def, input(28_800), &mut w);
    assert_eq!(last(&walked), "PrCheckFailed");
    assert_eq!(w.builds.len(), usize::try_from(MAX_PR_CHECK_TRIES).unwrap());
    assert!(walked.events <= HISTORY_EVENTS_MAX, "{}", walked.events);
    let (_, cause) = walked.failed.clone().unwrap();
    assert!(cause.contains(&MAX_PR_CHECK_TRIES.to_string()), "{cause}");
}
