//! The op `pr-check` of repo-gateway (issue 1471): the plan of the pull request check machine `hamh-<stage>-prcheck`
//! (`statemachines/prcheck.asl.json`), which the rule `hamh-<stage>-prcheck` starts for every harness pull request into main.
//!
//! The machine's state `Plan` calls the op with `{pr, tries, pausedS, budgetS, failure}` and follows its answer
//! `{action, start, pauseS, tries, pausedS, message}` (every member written, `null` when it does not apply):
//!
//! - First call (`failure` null): the repository must be one of the stage's repository-name rule (`fail` otherwise, before any read). The
//!   op lists the root of `sourceCommit` with CodeCommit GetFolder and applies the rule push-pr uses to attach `hamh-prcheck-required`
//!   ([`crate::checks::is_build_file`]): a file `buildspec.yml` of mode `NORMAL` or `EXECUTABLE` answers `start` with `tries` 1 and the
//!   StartBuild arguments of the event's pinned commit and revision; no such file (none, or a symbolic link, a subfolder or a submodule of
//!   that name) answers `none` with [`NO_CHECKS_TO_RUN`], and no build starts. A failed listing is never an empty one: a busy GetFolder
//!   (tried inside the call by `codecommit_reads`, as the GetRepository reads of issue 1395 are) is the error `Unavailable`, which the
//!   machine's Retry tries again; a refusal (access denied, no such commit or repository) answers `fail`.
//! - After a failed build (`failure` = the `{Error, Cause}` the machine's Catch wrote): the op answers `pause` only when (a) the Cause holds a
//!   build whose DOWNLOAD_SOURCE phase FAILED with a context message that shows a busy endpoint ([`crate::git_tries::endpoint_busy`]: HTTP
//!   429, 500, 502, 503 or 504 in curl's or git's words), or (b) the Cause holds no build and the Error name ends in a
//!   throttle code of the one policy (a rate throttle of StartBuild). The busy words count only inside the failed DOWNLOAD_SOURCE phase. The Cause
//!   is read as JSON with its keys in either case (`Build` or `build`, `Phases` or `phases`, ...), with or without the `Build` wrapper; a
//!   Cause the op cannot read fails. Every other failure (a failed test, YAML_FILE_ERROR, a 401 or 403 at the fetch, a timeout, a stopped
//!   build, an account limit) answers `fail` at once.
//! - The pause is full jitter: a whole number of seconds from 1 to `GIT_TRIES.ceiling(tries)` (1 s doubling to 20 s), drawn by the
//!   gateway's jitter ([`ThrottleWait`], which a test fixes) and rounded up to whole seconds. It is made only while
//!   `pausedS + pause <= budgetS` (the stage setting [`THROTTLE_WAIT_SETTING`]) and `tries < MAX_PR_CHECK_TRIES`; else the answer is
//!   `fail` and its message names the bound that ended the check. Every try starts the same pinned commit and revision; a newer head has
//!   its own event and execution.
//! - Each answer after a failure writes one JSON line with `prCheckTries`, `prCheckOutcome` (`pause` or `fail`) and `repository`, never the
//!   Cause's text.
//!
//! The op writes nothing and posts nothing to the pull request: what the pull request shows stays the delivery's (the comment
//! `NO_CHECK_NOTE` and no approval rule for a commit without the file).

use crate::checks::{check_head_sha, codecommit_name_in, is_build_file};
use crate::credential::repo_url;
use crate::error::DeliveryError;
use crate::gateway::{CodeCommit, FolderListing};
use crate::git::TreeEntry;
use crate::git_tries::{GIT_TRIES, endpoint_busy};
use crate::repo_names::RepoNames;
use crate::throttle::ThrottleWait;
use harness_protocol::target::{E2E_REGION, RepoTarget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The message of a source commit without a root build file: the machine's execution ends in its Succeed state `NoChecksToRun`.
pub const NO_CHECKS_TO_RUN: &str = "No checks to run: the source commit has no file named buildspec.yml at its root, so no pull request check build started.";

/// The stage setting that bounds the pauses of one check, summed (infra/lib/config.ts `resolveStageSettings`).
pub const THROTTLE_WAIT_SETTING: &str = "HAMH_PR_CHECK_THROTTLE_WAIT_S";

/// The most builds one execution of the machine tries: the first and the loops that fit in the 25,000 history events of a Standard
/// execution, each state counted at its worst in `statemachines/prcheck.asl.json`. One more try is `Plan` (2 events, and 3 for each of the
/// 6 attempts its Retry allows: 20), `Carry`, `Route` and `Pause` (2 each) and `Check` (2, and 4 for its one attempt with the build's
/// submitted event): 32 events. The first pass (the execution's start, `Plan`, `Carry`, `Route`, `Check`) is 31 and the end (`Plan`,
/// `Carry`, `Route`, the Fail state and the execution's end) 27, so (25,000 - 31 - 27) / 32 = 779 loops follow the first try. The test
/// `i1471_max_tries_fit_the_history` (crates/run-session/tests/i1471_prcheck_machine.rs) computes the same number from the definition.
pub const MAX_PR_CHECK_TRIES: u32 = 780;

/// The pull request of the rule's event, as the input transformer passes it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PullRequestRef {
    pub repository: String,
    pub pull_request_id: String,
    pub revision_id: String,
    pub source_commit: String,
    pub destination_commit: String,
}

/// The failure of the build task as the machine's Catch writes it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BuildFailure {
    #[serde(rename = "Error", default)]
    pub error: String,
    #[serde(rename = "Cause", default)]
    pub cause: Option<String>,
}

/// The input of `pr-check`: the pull request, the builds tried so far, the seconds paused so far, the bound of the pauses and the last
/// build's failure (`null` on the first call).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrCheckRequest {
    pub pr: PullRequestRef,
    pub tries: u32,
    pub paused_s: u64,
    pub budget_s: u64,
    #[serde(default)]
    pub failure: Option<BuildFailure>,
}

/// What the machine does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PrCheckAction {
    /// Start the build (`Check`).
    Start,
    /// No root build file: no build starts (`NoChecksToRun`).
    None,
    /// Wait `pauseS` and start the same build again (`Pause`).
    Pause,
    /// End in the Fail state `PrCheckFailed` with the message.
    Fail,
}

/// The answer of `pr-check`. Every member is written (`null` when it does not apply): the machine's ResultSelector reads each one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrCheckAnswer {
    pub action: PrCheckAction,
    /// The StartBuild arguments of the event's pinned commit and revision (`SourceVersion`, `SourceTypeOverride`, `SourceLocationOverride`,
    /// `EnvironmentVariablesOverride`), for `start` and `pause`.
    pub start: Option<Value>,
    pub pause_s: Option<u64>,
    pub tries: u32,
    pub paused_s: u64,
    pub message: String,
}

/// Why a failed build is tried again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Busy {
    /// The build's DOWNLOAD_SOURCE phase failed on a busy git endpoint.
    SourceFetch,
    /// StartBuild was throttled (no build was made).
    StartBuild,
}

/// A member of a JSON object by its name in either case of its first letter (`Build` or `build`, `PhaseType` or `phaseType`).
fn member<'a>(v: &'a Value, pascal: &str) -> Option<&'a Value> {
    let mut lower = pascal.to_string();
    if let Some(first) = lower.get(..1) {
        lower.replace_range(..1, &first.to_ascii_lowercase());
    }
    v.get(pascal).or_else(|| v.get(lower.as_str()))
}

/// The build a Cause holds: the object under `Build` (or `build`), or the Cause itself when it has the build's `Phases`. `None` for a Cause
/// that is no JSON object or holds no build.
fn build_of(cause: &Value) -> Option<&Value> {
    match member(cause, "Build") {
        Some(b) if b.is_object() => Some(b),
        _ => (cause.is_object() && member(cause, "Phases").is_some()).then_some(cause),
    }
}

/// Whether the build's DOWNLOAD_SOURCE phase FAILED with a context message that shows a busy git endpoint. Only that phase is read.
fn source_fetch_busy(build: &Value) -> bool {
    let text = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or_default().to_string();
    member(build, "Phases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| {
            text(member(p, "PhaseType")) == "DOWNLOAD_SOURCE"
                && text(member(p, "PhaseStatus")) == "FAILED"
        })
        .flat_map(|p| {
            member(p, "Contexts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .any(|c| endpoint_busy(&text(member(&c, "Message"))))
}

/// Why a failed build may be tried again, or `None` when no retry can change it. A Cause that is no JSON, or JSON that holds no build, is a
/// failure of StartBuild itself: only a rate throttle of it is tried again (an account limit is no rate throttle).
fn busy(failure: &BuildFailure) -> Option<Busy> {
    let cause = failure.cause.as_deref().unwrap_or_default();
    let parsed: Option<Value> = serde_json::from_str(cause).ok();
    match parsed.as_ref().and_then(build_of) {
        Some(build) => source_fetch_busy(build).then_some(Busy::SourceFetch),
        None => failure
            .error
            .rsplit('.')
            .next()
            .is_some_and(aws_error_text::is_throttle_code)
            .then_some(Busy::StartBuild),
    }
}

/// The StartBuild arguments of the event's pinned commit and revision: the source of the pull request's repository and the five
/// variables the buildspec reads (the names and values the rule passed before issue 1471).
fn start_of(pr: &PullRequestRef) -> Value {
    let var = |name: &str, value: &str| json!({"Name": name, "Value": value, "Type": "PLAINTEXT"});
    json!({
        "SourceVersion": pr.source_commit,
        "SourceTypeOverride": "CODECOMMIT",
        "SourceLocationOverride": repo_url(E2E_REGION, &pr.repository),
        "EnvironmentVariablesOverride": [
            var("PR_ID", &pr.pull_request_id),
            var("PR_REVISION", &pr.revision_id),
            var("SRC_COMMIT", &pr.source_commit),
            var("DEST_COMMIT", &pr.destination_commit),
            var("REPO", &pr.repository),
        ],
    })
}

/// Whether the root listing holds the build file the check runs, by the rule push-pr uses to attach the approval rule: a file of mode
/// `NORMAL` or `EXECUTABLE` named exactly `buildspec.yml`. A symbolic link (listed apart, or as a file of mode `SYMLINK`), a subfolder,
/// a submodule or a nested file is none.
fn has_build_file(listing: &FolderListing) -> bool {
    listing.files.iter().any(|f| {
        let mode = match f.file_mode.as_str() {
            "NORMAL" => "100644",
            "EXECUTABLE" => "100755",
            "SYMLINK" => "120000",
            _ => return false,
        };
        is_build_file(&TreeEntry {
            mode: mode.into(),
            kind: "blob".into(),
            sha: String::new(),
            size: None,
            path: f.relative_path.clone(),
        })
    })
}

fn answer(
    action: PrCheckAction,
    start: Option<Value>,
    pause_s: Option<u64>,
    tries: u32,
    paused_s: u64,
    message: String,
) -> PrCheckAnswer {
    PrCheckAnswer {
        action,
        start,
        pause_s,
        tries,
        paused_s,
        message,
    }
}

/// The op `pr-check`: see the module documentation. `codecommit` lists the root (the Lambda's reads try a busy GetFolder again inside the
/// call), `names` is the stage's repository-name rule and `wait` gives the jitter of the pause and the log.
pub async fn pr_check<C: CodeCommit>(
    codecommit: &C,
    names: &RepoNames,
    wait: &ThrottleWait,
    r: &PrCheckRequest,
) -> Result<PrCheckAnswer, DeliveryError> {
    check_head_sha(&r.pr.source_commit)?;
    check_head_sha(&r.pr.destination_commit)?;
    if r.pr.pull_request_id.is_empty() || r.pr.revision_id.is_empty() {
        return Err(DeliveryError::invalid(
            "pr-check needs the pull request id and its revision id",
        ));
    }
    match &r.failure {
        None => first_call(codecommit, names, r).await,
        Some(failure) => Ok(after_failure(wait, r, failure)),
    }
}

async fn first_call<C: CodeCommit>(
    codecommit: &C,
    names: &RepoNames,
    r: &PrCheckRequest,
) -> Result<PrCheckAnswer, DeliveryError> {
    let target = RepoTarget::CodeCommit {
        name: r.pr.repository.clone(),
    };
    let fail = |message: String| {
        answer(
            PrCheckAction::Fail,
            None,
            None,
            r.tries,
            r.paused_s,
            message,
        )
    };
    let name = match codecommit_name_in(&target, names) {
        Ok(n) => n.to_string(),
        Err(e) => return Ok(fail(e.to_string())),
    };
    match codecommit.get_folder(&name, &r.pr.source_commit, "/").await {
        Ok(listing) if has_build_file(&listing) => Ok(answer(
            PrCheckAction::Start,
            Some(start_of(&r.pr)),
            None,
            1,
            0,
            format!(
                "The source commit has a root buildspec.yml: the pull request check build of cc:{name} starts."
            ),
        )),
        Ok(_) => Ok(answer(
            PrCheckAction::None,
            None,
            None,
            0,
            0,
            NO_CHECKS_TO_RUN.into(),
        )),
        // A busy listing is no empty one: the machine's Retry tries it again.
        Err(e @ DeliveryError::Unavailable(_)) => Err(e),
        Err(e) => Ok(fail(format!(
            "The root of the source commit of cc:{name} could not be listed, so no pull request check build started: {e}"
        ))),
    }
}

fn after_failure(wait: &ThrottleWait, r: &PrCheckRequest, failure: &BuildFailure) -> PrCheckAnswer {
    let tries = r.tries;
    let done = |outcome: &str, a: PrCheckAnswer| {
        let line = json!({
            "diagnostic": format!("pull request check of cc:{} after try {tries}: {outcome}", r.pr.repository),
            "prCheckTries": tries,
            "prCheckOutcome": outcome,
            "repository": r.pr.repository,
        });
        (wait.log)(line.to_string());
        a
    };
    let fail = |message: String| {
        done(
            "fail",
            answer(PrCheckAction::Fail, None, None, tries, r.paused_s, message),
        )
    };
    let Some(why) = busy(failure) else {
        return fail(format!(
            "The pull request check build failed ({}) after {tries} tries; only a busy source fetch or a throttled start is tried again.",
            if failure.error.is_empty() {
                "no error name"
            } else {
                failure.error.as_str()
            }
        ));
    };
    // The sentence that says what to do is for a check that stopped; one that pauses goes on by itself.
    let (what, told) = match why {
        Busy::SourceFetch => (
            "the source fetch of the build met a busy CodeCommit endpoint",
            String::new(),
        ),
        Busy::StartBuild => (
            "CodeBuild throttled the start of the build",
            format!("; {}", aws_error_text::asked_to_slow_down("CodeBuild")),
        ),
    };
    if tries >= MAX_PR_CHECK_TRIES {
        return fail(format!(
            "The pull request check stopped after {tries} tries, the most one execution holds ({MAX_PR_CHECK_TRIES}): {what}{told}."
        ));
    }
    // Full jitter in whole seconds from 1 to the ceiling: the gateway's jitter draws milliseconds from zero to the ceiling, rounded up.
    let ceiling_ms = u64::try_from(GIT_TRIES.ceiling(tries.max(1)).as_millis()).unwrap_or(u64::MAX);
    let drawn = (wait.jitter)(ceiling_ms).min(ceiling_ms);
    let pause_s = drawn.div_ceil(1_000).max(1);
    let paused = r.paused_s.saturating_add(pause_s);
    if paused > r.budget_s {
        return fail(format!(
            "The pull request check stopped after {tries} tries and {} s of pauses: {what}, and a pause of {pause_s} s more would pass {THROTTLE_WAIT_SETTING} ({} s){told}.",
            r.paused_s, r.budget_s
        ));
    }
    done(
        "pause",
        answer(
            PrCheckAction::Pause,
            Some(start_of(&r.pr)),
            Some(pause_s),
            tries + 1,
            paused,
            format!(
                "Try {} of the pull request check build starts after a pause of {pause_s} s: {what}.",
                tries + 1
            ),
        ),
    )
}
