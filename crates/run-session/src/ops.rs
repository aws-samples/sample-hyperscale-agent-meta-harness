//! The ops of the Step Functions machine, their inputs and the dependencies they run on.

use crate::error::RunSessionError;
use crate::finalize::{self, FinalizeInput};
use crate::name_run::{self, Namer};
use crate::plan_delivery::{self, PlannedDelivery};
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use crate::prepare;
use crate::slices::{self, LoopState};
use crate::start_session;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use worker_api::handler::Minter;

/// The stage's research settings: the search provider the route will use and the per-run limits copied into each run's policy row.
/// A stage without them (`Config.research` is `None`) writes no row, so research is off for every run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResearchStage {
    pub provider: harness_protocol::research::ResearchProvider,
    pub limits: harness_protocol::research::ResearchLimits,
}

/// Settings of one deployment (the Lambda's environment, see `crate::lambda::config_from_env`).
#[derive(Clone, Debug)]
pub struct Config {
    /// `hamh-direct-harness-<account>`.
    pub bucket: String,
    /// `https://<id>.execute-api.<region>.amazonaws.com/direct`: agentd's refresh and events target.
    pub internal_api_url: String,
    /// The stage Region: S3, the internal API and CodeArtifact (`DirectInvocationRequest.region`).
    pub region: String,
    /// The python worker runtime, read from SSM at start.
    pub runtime_arn: String,
    /// `harness-worker-session` session tag `tenant`.
    pub tenant: String,
    /// The worker runtime's `maxLifetime` (`WORKER_MAX_LIFETIME_S`).
    pub max_lifetime_s: u64,
    /// `arn:aws:states:...:stateMachine:hamh-direct-run`: the machine whose end `run-ended` reaps.
    pub run_state_machine_arn: String,
    /// The research route's settings; `None` leaves research off.
    pub research: Option<ResearchStage>,
    /// The utility model of the helper calls: the row of `ham_core::utility::UtilityModels` the deploy chose.
    /// `None` is the setting `off` (or a value this build cannot use): no helper call is made and no run is named by a model.
    pub utility: Option<ham_core::utility::UtilityModel>,
    /// The helper functions the utility model serves here: the run name, the run tags, or both. The name alone
    /// when the variable is absent, so a function deployed before the tags keeps its behaviour. A purpose that is not in the list does not
    /// run: no read, no call, no write, no log line.
    pub utility_purposes: Vec<ham_core::utility::UtilityPurpose>,
    /// Issue 762 (review, finding 6): the stage's switch of risk scoring, the word `risk-score` in `UTILITY_PURPOSES`
    /// (`ham_core::utility::RISK_SCORE_KEY`). Off when the word is absent, so a stage can turn this one helper off; `score-risk` then answers
    /// `off` with no call.
    pub risk_scoring: bool,
    /// The compute settings: the stage's policy for a run that leaves the machine to it and the cap of active Instances sessions. The default
    /// is the microVM and no cap. The Instances runtime's ARN and the capacity provider's id are read from SSM when a session starts, not held here.
    pub compute: crate::compute::ComputeStage,
    /// A shorter prompt deadline for every slice than the microVM's (`HAMH_SLICE_DEADLINE_S`, a test knob): a live proof of the slice
    /// loop with slices of 10 minutes. `None` (the variable unset, which is every production deployment) leaves the full slice.
    pub slice_deadline_s: Option<u32>,
    /// How long Cline may go without any output before the harness cancels the prompt (`HAMH_PROVIDER_SILENCE_S`, whole seconds, 60 to 3,600). `None` (the
    /// variable unset) leaves agentd's own 900 s. Every session of a run gets the same value in its invocation (`providerSilenceS`). A run whose
    /// start request names its own `providerSilenceS` (issue 1355) gets that value instead, in every session.
    pub provider_silence_s: Option<u32>,
    /// Unix milliseconds now; a function so a test can fix the clock.
    pub clock_ms: fn() -> u64,
    /// Waits this many milliseconds;
    /// a function so a test can move its clock instead of sleeping.
    pub pause: fn(u64) -> Pause,
}

/// A wait in progress, as [`Config::pause`] returns it.
pub type Pause = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// Waits `ms` milliseconds on the runtime's timer.
pub fn system_pause(ms: u64) -> Pause {
    Box::pin(tokio::time::sleep(std::time::Duration::from_millis(ms)))
}

impl Config {
    pub fn now_ms(&self) -> u64 {
        (self.clock_ms)()
    }

    /// Waits `ms` milliseconds ([`Config::pause`]).
    pub fn wait_ms(&self, ms: u64) -> Pause {
        (self.pause)(ms)
    }

    /// Whether the utility model serves `purpose` in this function (`UTILITY_PURPOSES`).
    pub fn serves(&self, purpose: ham_core::utility::UtilityPurpose) -> bool {
        self.utility_purposes.contains(&purpose)
    }
}

/// Unix milliseconds from the system clock.
pub fn system_clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[derive(Debug)]
pub struct Deps<S, T, M, R, B, P> {
    pub store: S,
    pub tokens: T,
    pub minter: M,
    pub sessions: R,
    pub blobs: B,
    pub packages: P,
    /// The utility model's client and limits for the helper ops (`name-run`; `help-prompt` uses its client and its log).
    pub namer: Namer,
    pub cfg: Config,
}

/// A Step Functions failure object as a Catch writes it (`ResultPath`), keys in PascalCase.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct StatesFailure {
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub cause: Option<String>,
}

impl StatesFailure {
    /// A Catch wrote it (`Init` starts the state with `{}`).
    pub fn is_set(&self) -> bool {
        self.error.is_some() || self.cause.is_some()
    }

    /// Why the run has no pull request: the `caught` failure of push-pr, or the `problem` it answered (issue 1544).
    pub fn of_push_pr(caught: Option<Self>, pr_out: &Value) -> Option<Self> {
        caught.filter(Self::is_set).or_else(|| {
            let problem = pr_out["pr"]["problem"].as_str()?;
            Some(Self {
                error: None,
                cause: Some(problem.to_string()),
            })
        })
    }
}

/// `{turn, failure}`: what the `StartSession` state left (`Init` sets both to null).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct SessionState {
    /// The `TurnCompleteRequest` JSON worker-api passed to `SendTaskSuccess`.
    #[serde(default)]
    pub turn: Option<Value>,
    #[serde(default)]
    pub failure: Option<StatesFailure>,
}

impl SessionState {
    /// The notice that ended the wait for the session, when the task ended with one: worker-api completes the task with
    /// `{"sessionEnded": {...}}` when the worker gives notice that its session is being ended. It is no result of the session: a session
    /// that ended this way counts as lost, with the notice's cause.
    pub fn ended(&self) -> Option<harness_protocol::direct::SessionEnded> {
        self.turn
            .as_ref()
            .and_then(|v| v.get("sessionEnded"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }
}

/// The input of one op: `{"op": "<kebab-case name>", ...}` in camelCase members.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum Op {
    Prepare {
        run_id: String,
        /// Issue 1395: the machine's state (`$`). After StageRepo or CreateRepo caught `Throttled` or Lambda's throttle it holds the error
        /// at `throttled`, and `prepare` answers the pause that the machine's Wait state `PlanningWait` sleeps; after that wait it holds the
        /// pause at `prep.result.wait` ([`crate::planning_wait`]). Absent from a machine of an earlier release.
        #[serde(default)]
        state: Option<Value>,
        /// Issue 1395: the execution's start (`$$.Execution.StartTime`), from which the run's time limit counts.
        #[serde(default)]
        started_at: Option<String>,
    },
    StartSession {
        run_id: String,
        task_token: String,
        staged: Value,
        #[serde(default)]
        slice: Option<u32>,
        /// Issue 1527: the definition has the states that add a report after the delivery; absent from a machine of an earlier release.
        #[serde(default)]
        report_after: bool,
    },
    /// How did the slice that just ended end, and does the run go on with another?
    NextSlice {
        run_id: String,
        staged: Value,
        session: SessionState,
        #[serde(rename = "loop", default)]
        loop_state: LoopState,
    },
    /// Issue 1420: the run waits the pause `next-slice` planned before its next start; wait part of it in steps with the run's cancel
    /// check between them, and answer the loop with the seconds still to wait ([`crate::pause`]). The wait of the definition before the
    /// callback pause, kept for an execution that started on it; the current definition calls `pause-wait`.
    PauseCheck {
        run_id: String,
        #[serde(rename = "loop")]
        loop_answer: crate::slices::SliceAnswer,
    },
    /// Issue 1420 (the callback pause): the run machine's callback task `PauseCheck` waits the pause `next-slice` planned with
    /// no Lambda held; this op stores its task token and the pause id on the Run item and returns ([`crate::pause::pause_wait`]).
    PauseWait {
        run_id: String,
        task_token: String,
        #[serde(rename = "loop")]
        loop_answer: crate::slices::SliceAnswer,
    },
    /// The session that just ended left no result: read what its storage still holds into one copy, within a hard limit, before
    /// `next-slice` decides. The machine drops the answer and goes on to `next-slice` whatever this op does.
    Recover {
        run_id: String,
        session: SessionState,
        #[serde(rename = "loop", default)]
        loop_state: LoopState,
    },
    PlanDelivery {
        run_id: String,
        staged: Value,
        session: SessionState,
        #[serde(rename = "loop", default)]
        loop_state: LoopState,
    },
    Finalize {
        run_id: String,
        plan: Box<PlannedDelivery>,
        #[serde(default)]
        validated: Value,
        #[serde(default)]
        packaged: Value,
        #[serde(default)]
        pr_link: Value,
        /// Issue 1226 (F2): push-pr's answer (`{pr: ...}`), from which `finalize` reads what the scan left out of the pull request.
        /// Absent, or `{}` when no pull request was opened.
        #[serde(default)]
        pr_out: Value,
        #[serde(default)]
        pr_failure: Option<StatesFailure>,
    },
    /// Issue 1527: the state that waits for the report of session `slice` after the delivery ([`crate::report_after`]).
    AwaitReport {
        run_id: String,
        task_token: String,
        slice: u32,
    },
    /// Issue 1527: the wait is over: stop the machine, then add the report.
    AddReport {
        run_id: String,
        plan: Box<PlannedDelivery>,
        #[serde(default)]
        pr_out: Value,
    },
    /// Issue 1527: tell the run what became of the report; `state` is the machine's (`$`).
    ReportAdded {
        run_id: String,
        state: crate::report_after::Tail,
    },
    MarkBlocked {
        run_id: String,
        #[serde(default)]
        state: Value,
    },
    /// Issue 470: a validation that failed for secret findings alone gets one repair session of the same run ([`crate::repair`]).
    PlanRepair {
        run_id: String,
        staged: Value,
        #[serde(default)]
        validated: Value,
        #[serde(rename = "loop", default)]
        loop_state: LoopState,
    },
    /// Names the run. The machine's first state sends it as an asynchronous call and never waits for it.
    NameRun { run_id: String },
    /// Asks the utility model for a clearer wording of a prompt before a run starts. The op has no run: control-api invokes it
    /// and waits for the answer.
    HelpPrompt { prompt: String },
    /// Issue 762: the model-scored part of the risk report ([`crate::risk_model`]): one bounded utility-model call on the fixed report of the
    /// delivered head. `headSha` is the head the machine delivers; absent takes the fixed report's.
    ScoreRisk {
        run_id: String,
        #[serde(default)]
        head_sha: Option<String>,
    },
    /// Issue 569: fills the tag synonyms of the runs a person's edit added tags to ([`crate::tag_synonyms`]). control-api invokes it
    /// asynchronously after `POST /v1/tags/edit`; each run is read for its own owner, so an id of another owner fills only that owner's
    /// dictionary with that run's tags.
    TagSynonyms { run_ids: Vec<String> },
    /// Issue 1145: one look of the hold machine at a held run ([`crate::hold`]); `checks` counts the looks before this one.
    HoldCheck {
        run_id: String,
        #[serde(default)]
        checks: u32,
    },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::Prepare { .. } => "prepare",
            Op::StartSession { .. } => "start-session",
            Op::NextSlice { .. } => "next-slice",
            Op::PauseCheck { .. } => "pause-check",
            Op::PauseWait { .. } => "pause-wait",
            Op::Recover { .. } => "recover",
            Op::PlanDelivery { .. } => "plan-delivery",
            Op::Finalize { .. } => "finalize",
            Op::AwaitReport { .. } => "await-report",
            Op::AddReport { .. } => "add-report",
            Op::ReportAdded { .. } => "report-added",
            Op::MarkBlocked { .. } => "mark-blocked",
            Op::PlanRepair { .. } => "plan-repair",
            Op::HoldCheck { .. } => "hold-check",
            Op::NameRun { .. } => "name-run",
            Op::HelpPrompt { .. } => "help-prompt",
            Op::ScoreRisk { .. } => "score-risk",
            Op::TagSynonyms { .. } => "tag-synonyms",
        }
    }

    /// The run of the op; empty for `help-prompt`, which has none, and for `tag-synonyms`, which names many.
    pub fn run_id(&self) -> &str {
        match self {
            Op::Prepare { run_id, .. }
            | Op::StartSession { run_id, .. }
            | Op::NextSlice { run_id, .. }
            | Op::PauseCheck { run_id, .. }
            | Op::PauseWait { run_id, .. }
            | Op::Recover { run_id, .. }
            | Op::PlanDelivery { run_id, .. }
            | Op::Finalize { run_id, .. }
            | Op::AwaitReport { run_id, .. }
            | Op::AddReport { run_id, .. }
            | Op::ReportAdded { run_id, .. }
            | Op::MarkBlocked { run_id, .. }
            | Op::PlanRepair { run_id, .. }
            | Op::HoldCheck { run_id, .. }
            | Op::NameRun { run_id }
            | Op::ScoreRisk { run_id, .. } => run_id,
            Op::HelpPrompt { .. } | Op::TagSynonyms { .. } => "",
        }
    }
}

/// `help-prompt` has a prompt and no run, and `tag-synonyms` checks each of its run ids itself, so both are answered without this check.
fn check_run_id(op: &Op) -> Res<()> {
    if matches!(op, Op::HelpPrompt { .. } | Op::TagSynonyms { .. })
        || harness_protocol::common::is_ulid(op.run_id())
    {
        return Ok(());
    }
    Err(RunSessionError::Invalid(format!(
        "runId {:?} is not a run id",
        op.run_id()
    )))
}

/// Runs one op; the answer is the JSON the machine stores (the Lambda's payload).
pub async fn handle<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, op: &Op) -> Res<Value>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    check_run_id(op)?;
    match op {
        Op::Prepare {
            run_id,
            state,
            started_at,
        } => to_value(
            prepare::prepare_after(deps, run_id, state.as_ref(), started_at.as_deref()).await?,
        ),
        Op::StartSession {
            run_id,
            task_token,
            staged,
            slice,
            report_after,
        } => {
            let n = slice.unwrap_or(1);
            let ack =
                start_session::start_session(deps, run_id, task_token, staged, n, *report_after);
            to_value(ack.await?)
        }
        Op::NextSlice {
            run_id,
            staged,
            session,
            loop_state,
        } => to_value(slices::next_slice(deps, run_id, staged, session, loop_state).await?),
        Op::PauseCheck {
            run_id,
            loop_answer,
        } => {
            let left = crate::pause::pause_check(deps, run_id, loop_answer.pause_s).await?;
            to_value(crate::slices::SliceAnswer {
                state: loop_answer.state.clone(),
                pause_s: left.pause_s,
            })
        }
        Op::PauseWait {
            run_id,
            task_token,
            loop_answer,
        } => to_value(
            crate::pause::pause_wait(
                deps,
                run_id,
                task_token,
                loop_answer.state.slice,
                loop_answer.pause_s,
            )
            .await?,
        ),
        Op::Recover {
            run_id,
            session,
            loop_state,
        } => to_value(crate::recover::recover(deps, run_id, session, loop_state).await?),
        Op::PlanDelivery {
            run_id,
            staged,
            session,
            loop_state,
        } => {
            to_value(plan_delivery::plan_delivery(deps, run_id, staged, session, loop_state).await?)
        }
        Op::Finalize {
            run_id,
            plan,
            validated,
            packaged,
            pr_link,
            pr_out,
            pr_failure,
        } => to_value(
            finalize::finalize(
                deps,
                &FinalizeInput {
                    run_id,
                    plan,
                    validated,
                    packaged,
                    pr_link,
                    pr_out,
                    pr_failure: StatesFailure::of_push_pr(pr_failure.clone(), pr_out).as_ref(),
                },
            )
            .await?,
        ),
        Op::AwaitReport { .. } | Op::AddReport { .. } | Op::ReportAdded { .. } => {
            crate::report_after::handle(deps, op).await
        }
        Op::MarkBlocked { run_id, state } => {
            to_value(finalize::mark_blocked(deps, run_id, state).await?)
        }
        Op::PlanRepair {
            run_id,
            staged,
            validated,
            loop_state,
        } => {
            to_value(crate::repair::plan_repair(deps, run_id, staged, validated, loop_state).await?)
        }
        Op::NameRun { run_id } => name_run::name_run(deps, run_id).await,
        Op::HoldCheck { run_id, checks } => {
            to_value(crate::hold::hold_check(deps, run_id, *checks).await?)
        }
        Op::HelpPrompt { prompt } => crate::help_prompt::help_prompt(deps, prompt).await,
        Op::TagSynonyms { run_ids } => crate::tag_synonyms::tag_synonyms_op(deps, run_ids).await,
        Op::ScoreRisk { run_id, head_sha } => {
            crate::risk_model::score_risk(deps, run_id, head_sha.as_deref()).await
        }
    }
}

pub(crate) fn to_value<T: Serialize>(v: T) -> Res<Value> {
    serde_json::to_value(v).map_err(|e| RunSessionError::Invalid(format!("op answer: {e}")))
}

/// The Step Functions failure as the reason a person reads: the Lambda's `errorMessage` when the cause is its error
/// document, else the cause, else the error name.
pub fn failure_reason(f: &StatesFailure) -> String {
    let cause = f.cause.as_deref().unwrap_or_default();
    serde_json::from_str::<Value>(cause)
        .ok()
        .and_then(|v| {
            v.get("errorMessage")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| {
            if cause.is_empty() {
                f.error.clone().unwrap_or_default()
            } else {
                cause.to_string()
            }
        })
}
