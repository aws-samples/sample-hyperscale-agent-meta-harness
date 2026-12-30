//! Module `report`. After the engine has ended and the delivered head is
//! bundled, it clones that head into a fresh directory of the same microVM, runs the repository's own test commands there as the
//! unprivileged test user and uploads a `test-report.json` (`harness_protocol::direct::TestReport`) next to the run's other worker
//! objects. run-session reads it, checks it and puts it in the zip's `evidence/` and a one-sentence summary in EVIDENCE.md and the pull
//! request.
//!
//! An ordinary report result or failure never changes the label or outcome and never blocks delivery (root invariant 1: the harness
//! records how the engine stopped and never calls a run verified). The one hard failure is a create-only upload that finds
//! `test-report.json` already present: the module records one `upload-conflict` event and signals the driver to end `stopped_other`.
//! Every other failure of its own ends as a report that says `not_run` or as no report at all, the hook is bounded by the driver like
//! every module, and a run that ended by the user's stop, by its deadline or before it started makes no report. A `ham cancel` that comes while the
//! report runs stops it within seconds ([`cancel`], issue 1494): the command that runs is stopped with its process group, no command or service starts,
//! the services it started are stopped, the commands that had finished are stored, and the report is never owed. A session whose own time is too short
//! for the report and whose run has time for a report session after it (`slice.reportSessionOk`) owes the report to one more session of
//! the run (issue 1339) and stores none. A report that has begun stores what it has and owes only the rest ([`part`]).
//!
//! Hooks it uses: `on_startup` (keeps what the steps need: the test user, the package-source variables, the engine's home) and
//! `on_report` (does the work: the driver calls it once the head is committed, bundled and uploaded and `summary.json` is in the bucket,
//! while the package proxy, the container runtime and the heartbeat still run: after `turn.ended` and `turn-complete` in a run that is delivered
//! first (issue 1527, the default of `ham`), before them otherwise; the driver bounds
//! it by `Limits::report`, 480 s, unless the module asks for more ([`DirectHook::report_time`]), which it always does: the report has no overall time
//! of its own, so it asks for all the session has left and is bounded by the session's deadline ([`report_budget`], issue 1296). Issue 1339: a
//! session with too little of that time left and time for a report session after it (`slice.reportSessionOk`) stores no report and owes
//! it ([`Report::owe`]): one more session of the run makes the report of the same head. The 15-second `on_finalize` hook is not used: a report step takes minutes.
//!
//! Settings: `AGENTD_REPORT_TESTS` (`0`, `off`, `false`, `no`: the module is off for the stage), `AGENTD_REPORT_BUDGET_S` and
//! `AGENTD_REPORT_STEP_S`. The request's `reportTests: false` switches it off for one run, and its `reportStepS`
//! replaces the stage's step limit for one run: [`Settings::with_step_s`] lengthens an overall time that a stage turned on
//! by the same time. `AGENTD_REPORT_BUDGET_S` is off unless a stage sets it (issue 1296): the commands then share no time of the report's own.
//! The steps get a short `TMPDIR` made for the report ([`make_scratch`], issue 1294). While it works the module writes `turn.progress`
//! events of kind `report` ([`progress`]) so the screen can say what the harness is doing and the report records the limit each command was given.
//!
//! Issue 590, the base leg ([`base`]): at `on_startup` of a session whose run has a base commit, with the report on for the stage and the run and
//! the stage's `AGENTD_BASE_TESTS` on (`DirectConfig::base_tests`), the module runs the same plan on a clean checkout of the base commit in
//! the background and writes what already fails there under the engine's configuration root; the first prompt names it
//! ([`DirectHook::first_prompt_note`]). The leg is stopped at `on_shutdown` and again at the start of `on_report`; the end report never waits
//! for it and shares no folder with it.

pub mod base;
pub mod cancel;
pub mod command;
pub mod leftovers;
pub mod parse;
pub mod part;
pub mod plan;
pub mod progress;
mod results;
pub mod room;
pub mod run;
pub mod services;
pub mod store;
pub mod volumes;

use crate::BoxFuture;
use crate::direct::classify::scrub_detail;
use crate::direct::hooks::{
    DirectHook, HookEnv, Limits, Report, Shutdown, StartupCtx, report_ceiling,
};
use crate::time::{format_rfc3339, now_unix};
use cancel::{BEFORE_A_COMMAND, Cancel, NOT_STARTED_CANCELLED, STOPPED_BY_CANCEL, Stopped};
use harness_core::refusal::redact;
use harness_protocol::direct::{
    DEADLINE_BETWEEN_REASON, DEADLINE_NOT_STARTED, DEADLINE_REASON, DEFAULT_REPORT_STEP_S,
    DEFAULT_REPORT_TAIL_BYTES, DIRECT_AGENT_ID, DirectOutcome, MAX_REPORT_STEP_S,
    MAX_REPORT_TAIL_BYTES, NEEDS_PREFIX, NO_TIME_FOR_CHOICE, OWN_LIMIT_REASON, PLAN_NOTE_COMMAND,
    REPORT_SKIPPED_NO_TIME, REST_OF_TIME_REASON, STAGE_TIME_BETWEEN_REASON, STAGE_TIME_NOT_STARTED,
    STOPPED_CHOICE, TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole,
    announces_tests, check_test_command, in_place_line, left_out_line_of, ran_in_line,
    report_step_s_ok,
};
use part::{Earlier, GoesOn};
use plan::{Install, NotAgain, Plan, PlanNotes, PlannedStep};
use progress::Progress;
use run::{RunEnv, SKIPPED_FOR_DISK};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The name of the module that makes the report.
pub const NAME: &str = "report";
/// What the session's deadline keeps out of the report's budget: the report may use what is left of the deadline less this.
/// It equals the protocol's
/// `DEADLINE_MARGIN_S`, which the notes print as minutes; `direct_report_budget.rs` pins the two equal (review of issue 1296).
pub const DEADLINE_MARGIN: Duration = Duration::from_secs(180);
/// Less than this left after the margin and the report is skipped: a `not_run` report says so.
pub const MIN_BUDGET: Duration = Duration::from_secs(60);
/// The part of the overall budget kept for the upload of the report: the checkout and the steps end this much before it.
const UPLOAD_RESERVE: Duration = Duration::from_secs(15);

/// The overall time one report may use given `time_left` before the session's deadline (issue 1296; issue 1339: the clock is the session's
/// prompt deadline, which for the run's last session is the run's own): what is left of the deadline after [`DEADLINE_MARGIN`], or the
/// overall time a stage turned on with `AGENTD_REPORT_BUDGET_S` when that is less; `None` when what is left is under [`MIN_BUDGET`]. Then a
/// session with time for a report session after it (`slice.reportSessionOk`) owes the report to that session, and any other session stores
/// a `not_run` report that says it was skipped. A stage that sets no overall time gives the report the whole of what is left of the deadline, so the deadline is
/// the only bound the commands share. `time_left` is the clock: the driver hands it over as the session's deadline minus now.
pub fn report_budget(settings: &Settings, time_left: Duration) -> Option<Duration> {
    let remaining = time_left.saturating_sub(DEADLINE_MARGIN);
    (remaining >= MIN_BUDGET).then(|| match settings.overall() {
        Some(own) => own.min(remaining),
        None => remaining,
    })
}

/// How much of a report's time is spent, given when it started.
pub type ReportClock = Arc<dyn Fn(Instant) -> Duration + Send + Sync>;

tokio::task_local! {
    /// The clock of the report whose task this is; unset, the machine's ([`spent`]). A test sets it, so that the time runs out at a moment of the
    /// test and not of the host (issue 1514); the limit of a command is counted by the machine's clock in any case.
    pub static REPORT_CLOCK: ReportClock;
}

/// The time spent since `started`.
fn spent(started: Instant) -> Duration {
    REPORT_CLOCK
        .try_with(|clock| clock(started))
        .unwrap_or_else(|_| started.elapsed())
}

/// What ended the time of a report's commands (issue 1296): the overall time a stage turned on, or the run's deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeEnd {
    /// The stage's `AGENTD_REPORT_BUDGET_S`.
    StageTime,
    /// The run's deadline less [`DEADLINE_MARGIN`].
    Deadline,
}

impl TimeEnd {
    /// What bounds a report of `settings` given `time_left` before the deadline: the stage's overall time when it is shorter than what the
    /// deadline leaves, else the deadline.
    pub fn of(settings: &Settings, time_left: Duration) -> Self {
        let remaining = time_left.saturating_sub(DEADLINE_MARGIN);
        match settings.overall() {
            Some(own) if own < remaining => Self::StageTime,
            _ => Self::Deadline,
        }
    }

    /// The first line of the report's `reason` when a command that was given what was left of the time is stopped.
    fn stopped_reason(self) -> &'static str {
        match self {
            Self::StageTime => REST_OF_TIME_REASON,
            Self::Deadline => DEADLINE_REASON,
        }
    }

    /// The reason when the time ran out between two commands.
    fn between_reason(self) -> &'static str {
        match self {
            Self::StageTime => STAGE_TIME_BETWEEN_REASON,
            Self::Deadline => DEADLINE_BETWEEN_REASON,
        }
    }

    /// The reason of each command of the file that the time kept from starting (review of issue 1296): it is listed as not run.
    fn not_started_reason(self) -> &'static str {
        match self {
            Self::StageTime => STAGE_TIME_NOT_STARTED,
            Self::Deadline => DEADLINE_NOT_STARTED,
        }
    }
}

/// What the driver's ceiling for `on_report` allows beyond the module's own budget when the request set the step limit: the time the upload and
/// its two retries may take after the last command, so the driver does not cut the hook off in the middle of the upload.
pub const CEILING_GRACE: Duration = Duration::from_secs(30);

/// The ceiling the module asks the driver for (and gets while the session's deadline allows it): the overall time a stage turned on and
/// [`CEILING_GRACE`], or, with no overall time of the report's own, everything the session has left, which the driver grants up to the
/// session's deadline (issue 1296), so the driver never cuts the report at its own ceiling.
pub fn ceiling_for(settings: &Settings) -> Duration {
    match settings.overall() {
        Some(own) => own + CEILING_GRACE,
        None => Duration::MAX,
    }
}

/// The settings of the module, from `AGENTD_REPORT_*` environment variables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// `AGENTD_REPORT_TESTS`: `0`, `off`, `false` or `no` switch the module off for the stage; anything else leaves it on.
    pub enabled: bool,
    /// `AGENTD_REPORT_BUDGET_S` (off unless set, 1 to 27,900; issue 1296): an overall time a stage turns on for a report (checkout, steps and
    /// upload), less when the session's deadline leaves less ([`report_budget`]). [`Duration::ZERO`] is no overall time: the commands share none, each
    /// has its own limit ([`Settings::step`]) and the session's deadline is the only other bound. A stage that turns it on keeps the old behaviour:
    /// the driver's ceiling for the step is 480 s, so a larger value does not lengthen it unless the run's request sets a step limit that
    /// differs from the stage's ([`ceiling_for`]).
    pub budget: Duration,
    /// `AGENTD_REPORT_STEP_S` (default 300, 1 to 27,900): the time one step may take.
    pub step: Duration,
    /// `AGENTD_REPORT_TAIL_KIB` (default 256, 4 to 4096): the bytes of the end of a step's output that the report keeps, as bytes.
    pub tail: usize,
    /// `AGENTD_REPORT_GUESS_WORKSPACE`: whether the report
    /// runs the `cargo test` it guessed from the manifests of a Cargo workspace of two or more members when nothing names a test command. Off,
    /// that guess is listed as not run at once with [`run::GUESS_WORKSPACE_NOT_RUN`] and uses no time. It is off because every recorded case
    /// of it built for the whole limit of a command and reported nothing. The rule is the member count
    /// ([`plan::detected_workspace_members`]), not a guessed time. A user runs the command by naming it (`.ham/test-command`, `--test-command`);
    /// a guess for a single package and the guesses of other languages run either way.
    pub guess_workspace: bool,
    /// `AGENTD_REPORT_GUESS_BUILD_S` (off unless set; 1 to 27,900 turns it on): how long a test command the report guessed from the manifests
    /// of the tree may build before a test begins. A guess whose runner announces its tests (`cargo`) and whose every line so far
    /// is build work is stopped then and listed as not run; a command the repository names keeps the step limit. `None` (unset, blank, `0`,
    /// `off`, `false`, `no` or any other value) gives every command the step limit. No measurement backs a default: a Rust repository whose
    /// clean build and tests take 2 to 5 minutes gets real counts from the guess within the step limit, and a default stop would remove them.
    pub guess_build: Option<Duration>,
}

impl Settings {
    /// The overall time a stage turned on, or `None` (issue 1296).
    pub fn overall(&self) -> Option<Duration> {
        (!self.budget.is_zero()).then_some(self.budget)
    }

    pub fn from_vars(get: &impl Fn(&str) -> Option<String>) -> Self {
        let secs = |key: &str, default: u64| {
            Duration::from_secs(
                get(key)
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .filter(|v| (1..=u64::from(MAX_REPORT_STEP_S)).contains(v))
                    .unwrap_or(default),
            )
        };
        let off = get("AGENTD_REPORT_TESTS").is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "no"
            )
        });
        Self {
            enabled: !off,
            budget: secs("AGENTD_REPORT_BUDGET_S", 0),
            step: secs("AGENTD_REPORT_STEP_S", u64::from(DEFAULT_REPORT_STEP_S)),
            tail: get("AGENTD_REPORT_TAIL_KIB")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|k| (4..=MAX_REPORT_TAIL_BYTES / 1024).contains(k))
                .map_or(DEFAULT_REPORT_TAIL_BYTES, |k| k * 1024),
            guess_workspace: get("AGENTD_REPORT_GUESS_WORKSPACE").is_some_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "on" | "true" | "yes"
                )
            }),
            guess_build: guess_build_of(get("AGENTD_REPORT_GUESS_BUILD_S").as_deref()),
        }
    }

    /// The settings of one run whose request carries `step_s` (`StartDirectRunRequest.reportStepS`, protocol 1.41.0): the step limit becomes
    /// `step_s`, and a limit longer than the stage's lengthens the whole budget by the same time, so the one long command has room to run
    /// (the headroom the stage keeps over its own step limit, 180 s with the defaults, stays). A shorter limit keeps the stage's budget. A value
    /// outside `1..=MAX_REPORT_STEP_S`, or none, leaves the settings as they are. The deadline rule ([`report_budget`]) still bounds the result.
    pub fn with_step_s(self, step_s: Option<u32>) -> Self {
        let Some(s) = step_s.filter(|s| report_step_s_ok(*s)) else {
            return self;
        };
        let step = Duration::from_secs(u64::from(s));
        // No overall time stays none: the one long command has all the time the run has left.
        if self.budget.is_zero() {
            return Self { step, ..self };
        }
        let headroom = self.budget.saturating_sub(self.step);
        Self {
            step,
            budget: self.budget.max(step + headroom),
            ..self
        }
    }
}

/// The build allowance a value of `AGENTD_REPORT_GUESS_BUILD_S` means: a number in `1..=MAX_REPORT_STEP_S` turns it on for that many seconds;
/// unset, blank, `0`, `off`, `false`, `no` and any other value leave it off, so a guess keeps the whole step limit.
fn guess_build_of(value: Option<&str>) -> Option<Duration> {
    value?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|s| (1..=u64::from(MAX_REPORT_STEP_S)).contains(s))
        .map(Duration::from_secs)
}

/// What `on_startup` keeps for the work at the end.
#[derive(Clone, Debug)]
struct Startup {
    report_tests: bool,
    /// The stage's settings with the step limit of the request applied ([`Settings::with_step_s`]).
    settings: Settings,
    engine_uid: Option<(u32, u32)>,
    /// The container runtime's long-lived processes (`StartupCtx::runtime_pids`), each with its start time: a pid that another process holds by
    /// the time of the report is none of them.
    runtime_pids: Vec<(u32, u64)>,
    /// The engine's Landlock sandbox; the report's steps run in one of their own folder ([`Sandbox::rebased`]).
    sandbox: Option<crate::sandbox::Sandbox>,
    engine_env: BTreeMap<String, String>,
    engine_home: PathBuf,
    /// The cargo config the package proxy gave the run (`StartupCtx::cargo_config`).
    cargo_config: Option<String>,
    /// The test command file the run's request sent, when it passed the check again ([`sent_test_command`]); the plan runs it first.
    test_command: Option<String>,
    /// The run's base commit (`StartupCtx::run_base`, issue 1231): the rows its lifecycle log held are an earlier run's and are not planned.
    run_base: Option<String>,
    /// The commit that took an earlier request's records out (`StartupCtx::earlier_records_commit`): the log of this run starts there.
    earlier_records_commit: Option<String>,
}

/// Issue 590: the base leg of this session, and the paragraph the first prompt carries about it.
#[derive(Debug, Default)]
struct BaseState {
    leg: Option<Arc<base::BaseLeg>>,
    note: Option<String>,
}

/// The test command file the run's request sent (`StartDirectRunRequest.testCommand`), checked again with the one check of `ham` and
/// control-api ([`check_test_command`]): `Ok(None)` when the request holds none, and `Err` with the reason when the text breaks the check;
/// the module then logs the reason and plans as if no file was sent.
pub fn sent_test_command(
    request: &harness_protocol::api::v1::StartDirectRunRequest,
) -> Result<Option<&str>, String> {
    match request.test_command.as_deref() {
        None => Ok(None),
        Some(t) => check_test_command(t).map(|()| Some(t)),
    }
}

/// The module.
#[derive(Debug)]
pub struct ReportHook {
    settings: Settings,
    /// Issue 590: the stage's `AGENTD_BASE_TESTS` (`DirectConfig::base_tests`): the base leg may run.
    base_tests: bool,
    /// Issue 1346: who reads the figures of the volumes the report writes to; the machine's own unless a test gives others.
    volumes: Arc<dyn volumes::VolumeProbe>,
    /// How long `on_startup` waits for the base leg's plan: [`base::PLAN_WAIT`], or half the shared startup limit when that is less
    /// ([`DirectHook::startup_limit`]), so a slow checkout of the base never makes the run fail to start.
    base_wait: Mutex<Duration>,
    base: Mutex<BaseState>,
    startup: Mutex<Option<Startup>>,
    /// What the module asks the driver for in `on_report`: set at startup. With no overall time of the report's own (issue 1296) it is all the run has
    /// left; a stage that turned an overall time on keeps the driver's 480 s unless the request carried a step limit that differs from the stage's.
    ceiling: Mutex<Option<Duration>>,
}

impl ReportHook {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            base_tests: false,
            volumes: Arc::new(volumes::Statvfs),
            base_wait: Mutex::new(base::PLAN_WAIT),
            base: Mutex::new(BaseState::default()),
            startup: Mutex::new(None),
            ceiling: Mutex::new(None),
        }
    }

    /// Issue 590: the module with the base leg on (`true`) or off for the stage. [`ReportHook::new`] leaves it off; [`hook`] reads the stage.
    #[must_use]
    pub fn with_base_tests(mut self, on: bool) -> Self {
        self.base_tests = on;
        self
    }

    /// Issue 1346: the module with `probe` in place of the machine's figures of its volumes (test hook: no test fills a disk).
    #[doc(hidden)]
    #[must_use]
    pub fn with_volumes(mut self, probe: Arc<dyn volumes::VolumeProbe>) -> Self {
        self.volumes = probe;
        self
    }

    /// Issue 590: how long `on_startup` waits for the base leg's plan.
    pub fn plan_wait(&self) -> Duration {
        self.base_wait.lock().map_or(base::PLAN_WAIT, |w| *w)
    }

    async fn stop_base(&self) {
        let leg = self.base.lock().ok().and_then(|mut b| b.leg.take());
        if let Some(leg) = leg {
            leg.stop().await;
        }
    }
}

/// The module, or `None` while it is switched off for the stage. `Hooks::standard` calls it once per run.
pub fn hook(env: &HookEnv) -> Option<Arc<dyn DirectHook>> {
    let settings = Settings::from_vars(&|k| std::env::var(k).ok());
    settings.enabled.then(|| {
        Arc::new(ReportHook::new(settings).with_base_tests(env.cfg.direct.base_tests))
            as Arc<dyn DirectHook>
    })
}

/// Whether a run that ended as `outcome` gets no report.
pub(crate) fn skips(outcome: DirectOutcome) -> bool {
    matches!(
        outcome,
        DirectOutcome::StoppedSetupFailed
            | DirectOutcome::StoppedByUser
            | DirectOutcome::StoppedTimeout
    )
}

impl DirectHook for ReportHook {
    fn name(&self) -> &'static str {
        NAME
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        let step_s = ctx.request.report_step_s;
        if step_s.is_some_and(|s| !report_step_s_ok(s)) {
            ctx.env.log.line(&format!(
                "direct report: reportStepS must be 1 to {MAX_REPORT_STEP_S}; the stage's limit is used"
            ));
        }
        let settings = self.settings.with_step_s(step_s);
        let test_command = match sent_test_command(ctx.request) {
            Ok(t) => t.map(str::to_string),
            Err(why) => {
                ctx.env.log.line(&format!(
                    "direct report: the request's test command file is not used: {why}"
                ));
                None
            }
        };
        if let Ok(mut slot) = self.ceiling.lock() {
            // With no overall time of its own the report asks for all the time the run has left; with a stage's, only a request that sets a
            // step limit differing from the stage's asks for more than the driver gives.
            *slot = (settings.overall().is_none() || settings != self.settings)
                .then(|| ceiling_for(&settings));
        }
        let report_tests = ctx.request.report_tests != Some(false);
        // Issue 590: the base leg's input, when the stage and the run leave it on and the run has a base commit.
        let leg_input = (self.base_tests && report_tests)
            .then_some(())
            .and(ctx.run_base.clone())
            .map(|base_commit| base::LegInput {
                run_id: ctx.env.run_id.clone(),
                base: base_commit,
                repo: ctx.repo.to_path_buf(),
                dir: ctx
                    .engine_env
                    .get(crate::engine::layout::CONFIG_ROOT_ENV)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        crate::engine::layout::config_layout(&ctx.env.engine, ctx.config_dir).root
                    })
                    .join(base::BASE_DIR),
                agent_data: ctx.env.agent_data.clone(),
                data_root: ctx.env.cfg.data_root.clone(),
                path: ctx.env.cfg.engine_path.clone(),
                settings,
                engine_uid: ctx.engine_uid,
                sandbox: ctx.sandbox.clone(),
                engine_env: ctx
                    .engine_env
                    .iter()
                    .filter(|(k, _)| run::passes_to_steps(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                engine_home: ctx.home.to_path_buf(),
                cargo_config: ctx.cargo_config.map(str::to_string),
                test_command: test_command.clone(),
            });
        let kept = Startup {
            report_tests,
            settings,
            engine_uid: ctx.engine_uid,
            runtime_pids: ctx
                .runtime_pids
                .iter()
                .filter_map(|pid| Some((*pid, base::start_of(*pid)?)))
                .collect(),
            sandbox: ctx.sandbox.clone(),
            engine_env: ctx
                .engine_env
                .iter()
                .filter(|(k, _)| run::passes_to_steps(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            engine_home: ctx.home.to_path_buf(),
            cargo_config: ctx.cargo_config.map(str::to_string),
            test_command,
            run_base: ctx.run_base.clone(),
            earlier_records_commit: ctx.earlier_records_commit.clone(),
        };
        if let Ok(mut slot) = self.startup.lock() {
            *slot = Some(kept);
        }
        let log = ctx.env.log.clone();
        let rule = volumes::DiskRule {
            probe: self.volumes.clone(),
            low_mb: ctx.env.cfg.direct.disk_low_mb,
        };
        Box::pin(async move {
            // A leg of an earlier session of this machine is stopped before a new one starts.
            self.stop_base().await;
            if let Ok(mut b) = self.base.lock() {
                b.note = None;
            }
            if let Some(input) = leg_input {
                let (dir, base_commit) = (input.dir.clone(), input.base.clone());
                let leg = base::BaseLeg::start(input, self.plan_wait(), log);
                let started = volumes::DISK_RULE.scope(rule, leg).await;
                if let Ok(mut b) = self.base.lock() {
                    match started {
                        base::Started::Running(leg) => {
                            b.leg = Some(leg);
                            b.note = Some(base::note(&dir, &base_commit));
                        }
                        base::Started::Kept => b.note = Some(base::note(&dir, &base_commit)),
                        base::Started::Nothing => {}
                    }
                }
            }
            Ok(())
        })
    }

    fn startup_limit(&self, shared: Duration) -> Duration {
        // The base leg's wait is a part of the module's own startup: at most half of the limit the driver cuts it off at.
        if let Ok(mut w) = self.base_wait.lock() {
            *w = base::PLAN_WAIT.min(shared / 2);
        }
        shared
    }

    fn first_prompt_note(&self) -> Option<String> {
        self.base.lock().ok().and_then(|b| b.note.clone())
    }

    fn on_shutdown<'a>(&'a self, _end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        Box::pin(self.stop_base())
    }

    fn report_time(&self) -> Option<Duration> {
        self.ceiling.lock().ok().and_then(|c| *c)
    }

    fn on_report<'a>(&'a self, r: &'a Report<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // Issue 1488: the moment the call began, from which the driver's ceiling for it is counted.
            let called = Instant::now();
            // Issue 590: a base leg that still runs is stopped first; the end report never waits for it.
            self.stop_base().await;
            let kept = self.startup.lock().ok().and_then(|mut s| s.take());
            let Some(kept) = kept else {
                return;
            };
            if !self.settings.enabled || !kept.report_tests || skips(r.classified.outcome) {
                return;
            }
            let env = r.env;
            // Issue 1494: the user's cancel, read as a value: a cancel raised before this call is seen at once.
            let cancel = Cancel::of(env.controls.subscribe());
            // Issue 1488: when the driver's ceiling for this call ends (`report_ceiling` with the module's ask), counted from the moment the
            // call began; the report without the outputs is tried only in the time that is left of it.
            let ends = called.checked_add(report_ceiling(
                &Limits::default(),
                self.report_time(),
                r.time_left,
            ));
            // Issue 1494: a report the user cancelled before it began starts nothing, is never owed to a report session and is stored as
            // `not_run`, also when too little of the session's time is left for a report.
            if cancel.is_up() {
                let progress = Progress::new(env.rec.clone());
                let mut stopped = TestReport::without_steps(
                    &env.run_id,
                    r.head_sha,
                    TestReportStatus::NotRun,
                    Some(BEFORE_A_COMMAND.to_string()),
                );
                stopped.started_at = Some(format_rfc3339(now_unix()));
                // Issue 1339: a report session counts the results the sessions before it kept; run-session delivers them.
                let earlier = match env.report_session.and_then(|s| s.from) {
                    Some(from) => cancel
                        .within(part::fetch(env, from, r.head_sha))
                        .await
                        .unwrap_or_default(),
                    None => Earlier::None,
                };
                let stop = Stopped::with(earlier.kept());
                env.log.line(&stop.log_line());
                let up = store::store(env, stopped, r.head_sha, ends).await;
                if let Some(pin) = up.saved.pin() {
                    r.stored(pin.clone());
                }
                if let Some(object) = up.conflict {
                    r.upload_conflict(object);
                }
                progress.ended_cancelled(
                    stop.status(TestReportStatus::NotRun),
                    Some(stop),
                    &up.saved,
                );
                return;
            }
            let Some(budget) = report_budget(&kept.settings, r.time_left) else {
                // Issue 1339: too little of the session's own time is left for the report, and the run has time for a report session after
                // this one: no report is stored, and the service makes it in one more session of the run whose only work is the report of
                // this head.
                if r.more_run_time {
                    env.log.line(&format!(
                        "direct report owed: {} s of the session were left; one more session of the run makes the report of {}",
                        r.time_left.as_secs(),
                        r.head_sha
                    ));
                    r.owe();
                    return;
                }
                // Too little of the session's time and no time for a report session after it: a report that says so, and nothing runs.
                let mut skipped = TestReport::without_steps(
                    &env.run_id,
                    r.head_sha,
                    TestReportStatus::NotRun,
                    Some(REPORT_SKIPPED_NO_TIME.to_string()),
                );
                skipped.started_at = Some(format_rfc3339(now_unix()));
                let up = store::store(env, skipped, r.head_sha, ends).await;
                if let Some(pin) = up.saved.pin() {
                    r.stored(pin.clone());
                }
                if let Some(object) = up.conflict {
                    r.upload_conflict(object);
                }
                return;
            };
            // The overall budget covers the checkout, the steps and the upload: the checkout and the steps end `UPLOAD_RESERVE` (or a
            // quarter of a short budget) before it. Each step is bounded by what is left of that, and by the step limit.
            let reserve = UPLOAD_RESERVE.min(budget / 4);
            let steps_settings = Settings {
                budget: budget.saturating_sub(reserve),
                ..kept.settings
            };
            let progress = Progress::new(env.rec.clone());
            progress.checkout();
            // Issue 1339: what the end of this session's time leaves without a result is owed to a report session, and a report session goes on
            // where the sessions before it stopped.
            let session = env.report_session;
            let goes_on = GoesOn::of(env.turn, session, r.more_run_time);
            let earlier = match session.and_then(|s| s.from) {
                Some(from) => cancel
                    .within(part::fetch(env, from, r.head_sha))
                    .await
                    .unwrap_or_default(),
                None => Earlier::None,
            };
            // Issue 1494: where the user's cancel stopped the report, when it did.
            let stopped = std::sync::OnceLock::new();
            // Issue 1488: a panic while the report is made becomes a `not_run` report that is stored and said like any other.
            // Issue 1346: the report's volumes are read with the stage's low mark.
            let rule = volumes::DiskRule {
                probe: self.volumes.clone(),
                low_mb: env.cfg.direct.disk_low_mb,
            };
            // The folders the report makes; they go once it is stored.
            let mut folders = Folders {
                dirs: Vec::new(),
                log: env.log.clone(),
            };
            let report = store::caught(
                volumes::DISK_RULE.scope(
                    rule,
                    make_report(
                        &steps_settings,
                        &kept,
                        &env.run_id,
                        r.head_sha,
                        r.bundle,
                        &env.agent_data,
                        &env.cfg,
                        &progress,
                        TimeEnd::of(&kept.settings, r.time_left),
                        goes_on,
                        earlier,
                        env.log.as_ref(),
                        &mut folders,
                        &cancel,
                        &stopped,
                    ),
                ),
                &env.run_id,
                r.head_sha,
            )
            .await;
            // Issue 1494: where the cancel stopped the report, if it did; the one log line says it before the store, which is not cancelled.
            let stopped = stopped.get().copied();
            if let Some(stop) = stopped {
                env.log.line(&stop.log_line());
            }
            let status = report.status;
            // Issue 1339: commands wait for the next session. A report the cancel stopped has none (`make_report`); a cancel that comes later
            // than that is recorded with the run, and run-session then starts no session and says it.
            let (waiting, of) = part::waiting(&report);
            let owes = r.more_run_time && waiting > 0 && stopped.is_none();
            if owes {
                env.log.line(&format!(
                    "direct report owed: {waiting} of {of} commands have no result yet; one more session of the run goes on with the report of {}",
                    r.head_sha
                ));
                r.owe();
            }
            let up = store::store(env, report, r.head_sha, ends).await;
            if let Some(pin) = up.saved.pin() {
                r.stored(pin.clone());
            }
            if let Some(object) = up.conflict {
                r.upload_conflict(object);
            }
            // Issue 1488: said after the store, so the words name what the store holds.
            if owes {
                progress.goes_on(status, of - waiting, of, &up.saved);
            } else {
                let status = stopped.map_or(status, |stop| stop.status(status));
                progress.ended_cancelled(status, stopped, &up.saved);
            }
            // Issue 1346: the report is stored and said; only now its folders go, within what is left of the driver's time for this call.
            let left = ends.map_or(TIDY_WAIT, |at| at.saturating_duration_since(Instant::now()));
            folders.remove(TIDY_WAIT.min(left), &cancel).await;
        })
    }
}

/// The longest path of the short temp folder a report makes for its commands, in bytes (issue 1294). A Unix socket path holds 107 bytes, and a test
/// that makes a socket in `TMPDIR` adds a folder of its own and a file name; 48 leaves them 59.
pub const SHORT_TMP_MAX: usize = 48;

/// A fresh folder for the report's commands to use as `TMPDIR`, short enough for a socket path (issue 1294): `r` and eight characters of a new
/// ULID under the first of `bases` where the whole path is at most [`SHORT_TMP_MAX`] bytes. It is made with one `mkdir` that fails on a name that is
/// there (an existing folder, a file or a link is never reused or followed), with mode 0700, and given to the test user. `None` when no base has
/// room or none can be written: the commands then use `tmp` in the report's work folder, as before.
///
/// The bases are agentd's data folder, which a stage keeps short (`/var/lib/agentd`) and which is no shared scratch folder, so a test that puts
/// its own run folders in `TMPDIR` finds `/tmp` writable as in a session, and `/tmp`, for a data folder too deep for a socket. The end report
/// puts `/tmp` first when it is on another volume with more room (issue 1346, [`volumes::roomiest`]); the base leg keeps this order.
pub fn make_scratch(bases: &[&Path], owner: Option<(u32, u32)>) -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt as _;
    for base in bases {
        for _ in 0..4 {
            let id = crate::time::new_ulid();
            let tail = id.get(id.len().saturating_sub(8)..)?;
            let dir = base.join(format!("r{tail}"));
            if dir.as_os_str().len() > SHORT_TMP_MAX {
                break;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    if let Some((uid, gid)) = owner {
                        let _ = std::os::unix::fs::chown(&dir, Some(uid), Some(gid));
                    }
                    return Some(dir);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => break,
            }
        }
    }
    None
}

/// The sandbox of the report's steps: the engine's system grants with the report's work folder and its short temp folder ([`make_scratch`])
/// writable, and the shared scratch folders granted again ([`Sandbox::rebased`]). A short folder inside a shared scratch folder (the fallback
/// under `/tmp` for a data folder too deep for a socket) is no grant of its own while that shared folder is granted: a grant inside it would
/// leave the shared folder out of the steps' sandbox (review of issue 1296). When the shared folder is left out anyway (the work folder lies
/// inside it), the short folder is granted again, so the steps can write their `TMPDIR`.
pub fn steps_sandbox(
    engine: &crate::sandbox::Sandbox,
    work: &Path,
    scratch: Option<&Path>,
) -> crate::sandbox::Sandbox {
    let Some(dir) = scratch else {
        return engine.rebased(&[work]);
    };
    let without = engine.rebased(&[work]);
    let writable_through_shared = without.policy.read_write.iter().any(|g| {
        crate::sandbox::SHARED_TMP
            .iter()
            .any(|shared| g.path == Path::new(shared) && dir.starts_with(&g.path))
    });
    if writable_through_shared {
        without
    } else {
        engine.rebased(&[work, dir])
    }
}

/// How long the end of a report waits for the removal of its folders, once the report is stored: a removal that takes longer goes on in its
/// thread (the end of the session has [`DEADLINE_MARGIN`] for everything it does), and what is left of it then is removed by the next report of the run ([`leftovers::left_report_folders`]).
const TIDY_WAIT: Duration = Duration::from_secs(30);

/// The folders that go when one report ends: a folder that a crash left on the workspace volume ([`leftovers::left_report_folders`]), and those it made, the commands' short temp folder ([`make_scratch`], issue 1294), and the work folder when it
/// is on the workspace volume, which can outlive the session (issue 1346); in agentd's data folder it stays until the session ends. They go after
/// the report is stored ([`Folders::remove`]), so a removal that takes long never costs the report. When the driver cuts the report off and
/// drops its future, a thread of its own removes them, so no folder of a report is left in a shared folder.
struct Folders {
    dirs: Vec<PathBuf>,
    log: Arc<dyn crate::logging::LogSink>,
}

impl Folders {
    /// Removes the folders and waits for it, at most `wait`, and once the run's cancel is up at most as long as [`Cancel::within`] says. The log says
    /// what stays, also when nobody waits any more. Nothing reads the folders after the last command, the stop of the servers and the store.
    async fn remove(mut self, wait: Duration, cancel: &Cancel) {
        let dirs = std::mem::take(&mut self.dirs);
        if dirs.is_empty() {
            return;
        }
        let log = self.log.clone();
        let removal = tokio::task::spawn_blocking(move || remove_folders(&dirs, log.as_ref()));
        if !matches!(
            tokio::time::timeout(wait, cancel.within(removal)).await,
            Ok(Some(_))
        ) {
            self.log
                .line("direct report room: the report's folders are still being removed");
        }
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let (dirs, log) = (std::mem::take(&mut self.dirs), self.log.clone());
        if !dirs.is_empty() {
            let _ = std::thread::Builder::new()
                .name("report-work-tidy".into())
                .spawn(move || remove_folders(&dirs, log.as_ref()));
        }
    }
}

/// Removes each of `dirs`; the log says what stays.
fn remove_folders(dirs: &[PathBuf], log: &dyn crate::logging::LogSink) {
    for dir in dirs {
        if let Err(stays) = leftovers::remove_report_folder(dir) {
            log.line(&stays);
        }
    }
}

/// Removes `dir` on a blocking thread and waits for the removal; once the run's cancel is up at most as long as [`Cancel::within`] says (issue
/// 1494), and the removal goes on in its thread. What it leaves is left to the end of the session.
async fn remove_folder(dir: PathBuf, cancel: &Cancel) {
    let removal = tokio::task::spawn_blocking(move || leftovers::remove_report_folder(&dir));
    let _ = cancel.within(removal).await;
}

/// What `read`, a reading of the repository's files, gives on a blocking thread; `None` when the run's cancel came first (issue 1494): the
/// reading then goes on in its thread, starts nothing and nobody hears it. A manifest is read in time that grows with the square of an
/// array's lines, so its size alone is no bound. A panic of the reading is the caller's, as before.
async fn read_until<T: Send + 'static>(
    read: impl FnOnce() -> T + Send + 'static,
    cancel: &Cancel,
) -> Option<T> {
    match cancel.or(tokio::task::spawn_blocking(read)).await? {
        Ok(v) => Some(v),
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(_) => None,
    }
}

/// [`plan::detected_workspace_members`] that the run's cancel ends ([`read_until`]): `None` then too, and no step starts after it.
async fn workspace_members_until(
    steps: &[PlannedStep],
    cwd: &Path,
    cancel: &Cancel,
) -> Option<u32> {
    let (steps, cwd) = (steps.to_vec(), cwd.to_path_buf());
    let read = move || plan::detected_workspace_members(&steps, &cwd);
    read_until(read, cancel).await.flatten()
}

/// The change of a folder's owner to the test user (`chown -R`, as [`crate::engine::chown_tree`] makes it) that the run's cancel ends (review
/// of issue 1494), for the checkout and for the folders made for the commands (`run::prepare_dirs`): at the cancel the `chown` is killed (it
/// starts no other process) and reaped, so a folder of many files does not hold the cancel for the whole walk.
async fn chown_until(dir: &Path, owner: (u32, u32), cancel: &Cancel) {
    chown_until_with(Path::new("chown"), dir, owner, cancel).await;
}

/// [`chown_until`] with `program` in place of `chown` (test hook: a stand-in that does not end; every report runs `chown`). It answers when
/// `program` ended or, once the cancel is up, after `program` was killed and reaped (at most 5 s).
#[doc(hidden)]
pub async fn chown_until_with(program: &Path, dir: &Path, owner: (u32, u32), cancel: &Cancel) {
    let Ok(mut child) = tokio::process::Command::new(program)
        .args(["-R", &format!("{}:{}", owner.0, owner.1)])
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return;
    };
    tokio::select! {
        biased;
        _ = child.wait() => {}
        () = cancel.raised() => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        }
    }
}

/// The report of the delivered head: checkout, plan, steps. Every failure becomes a report that says why.
///
/// Issue 1494: `cancel` is the run's cancel. Once it is up no command and no service starts, and a git call or a `chown` that starts just after
/// it is ended at once: the report's git calls (the checkout and the two reads of the run's log base) are ended with their process group and
/// every helper they started (review of issue 1494, `run::checkout_until`), and so is the change of the checkout's owner ([`chown_until`]).
/// The last look before the commands is right after the plan was read; a cancel seen until then removes the report's folder. The wait for
/// the removal of what the finished session left ends (a blocking thread that starts no process and only removes); the services are started by
/// [`services::start_until`] and the steps by [`run_steps_from`], which stop the command that runs; the servers are stopped when a start
/// began ([`services::stop_after_cancel`]). The waits for a removal have a bound ([`remove_folder`]). Where the cancel stopped the report goes to
/// `stopped`, and the report says it ([`Stopped::reason`]).
#[allow(clippy::too_many_arguments)]
async fn make_report(
    settings: &Settings,
    kept: &Startup,
    run_id: &str,
    head: &str,
    bundle: &Path,
    agent_data: &Path,
    cfg: &crate::config::Config,
    progress: &Progress,
    end: TimeEnd,
    mut goes_on: GoesOn,
    earlier: Earlier,
    log: &dyn crate::logging::LogSink,
    folders: &mut Folders,
    cancel: &Cancel,
    stopped: &std::sync::OnceLock<Stopped>,
) -> TestReport {
    let started = Instant::now();
    let started_at = format_rfc3339(now_unix());
    let not_run = |why: String| {
        let mut r = TestReport::without_steps(
            run_id,
            head,
            TestReportStatus::NotRun,
            // Hidden before that cut too (issue 1346).
            Some(scrub_detail(&redact(&why))),
        );
        r.started_at = Some(started_at.clone());
        r
    };
    // Issue 1494: the report the cancel stopped before the plan was read: no command had finished here, and none was known. A report session
    // counts what the sessions before it kept (issue 1339).
    let kept_before = Stopped::with(earlier.kept());
    let before_the_plan = || {
        let _ = stopped.set(kept_before);
        let mut r = not_run(BEFORE_A_COMMAND.to_string());
        r.duration_ms = elapsed_ms(started);
        r
    };
    if cancel.is_up() {
        return before_the_plan();
    }
    // Issue 1346: what belongs to the finished session and nothing can need any more goes before the checkout is made, so the report has its
    // room ([`leftovers`] says what and why). Issue 1494: the cancel ends the wait for the removal, which goes on in its thread and starts no
    // process.
    {
        let (agent_data, home) = (agent_data.to_path_buf(), kept.engine_home.clone());
        let vars = kept.engine_env.clone();
        let engine = leftovers::EngineProcesses {
            uid: kept.engine_uid.map(|(uid, _)| uid),
            known: kept
                .runtime_pids
                .iter()
                .filter(|(pid, start)| base::start_of(*pid) == Some(*start))
                .map(|(pid, _)| *pid)
                .collect(),
        };
        let rule = volumes::rule();
        let freeing = tokio::task::spawn_blocking(move || {
            leftovers::free(&agent_data, &home, &vars, &engine, &rule)
        });
        if let Some(Ok(freed)) = cancel.or(freeing).await {
            log.line(&freed.line());
        }
    }
    // Issue 1346: the report's folders go to the roomier of the places that are allowed for them: agentd's data folder of the run, and the run's
    // own folder on the workspace volume (beside the work tree, never in it) where that volume has a real figure. The session storage of a
    // microVM holds 1 GiB and shows no use to `statvfs`: it has a workspace limit and is no place for them, and neither is a network file system.
    let rule = volumes::rule();
    let run_folder = cfg.workspace_root.join(run_id);
    let mut bases: Vec<&Path> = vec![agent_data];
    if cfg.direct.workspace_limit_mb == 0 && run_folder.is_dir() {
        // A report that a crash ended left its folder there, on a volume that can outlive the session. It goes with this report's own, after the
        // store: a removal that takes long never takes the time of the report.
        for dir in leftovers::left_report_folders(&run_folder) {
            log.line(&format!(
                "direct report room: an earlier report left {}; it goes when this report is stored",
                dir.display()
            ));
            folders.dirs.push(dir);
        }
        bases.push(&run_folder);
    }
    let base = volumes::roomiest(&rule, &bases)[0];
    let work = base.join(format!(
        "{}{}",
        leftovers::REPORT_FOLDER,
        crate::time::new_ulid()
    ));
    // The workspace volume can outlive the session, so what the report made there goes when it ends; in the data folder it stays as before.
    if base != agent_data {
        folders.dirs.push(work.clone());
    }
    let checkout_dir = work.join("checkout");
    // Issue 1346: the room at `work` and at the commands' temp folder `tmp`, in words when one of the volumes is below its mark.
    let look_for_room = |work: &Path, tmp: &Path| {
        let (rule, agent_data) = (rule.clone(), agent_data.to_path_buf());
        let (work, tmp) = (work.to_path_buf(), tmp.to_path_buf());
        let tree = run_folder.join(DIRECT_AGENT_ID);
        let look = move || leftovers::little_room(&rule, &agent_data, &work, &tmp, &tree);
        async move {
            let looked = cancel.or(tokio::task::spawn_blocking(look)).await;
            looked.and_then(Result::ok).flatten()
        }
    };
    // The reason of a report that could not be begun names the figures when there is little room.
    let without_room = |why: String, at: PathBuf| async move {
        match look_for_room(&at, &at).await {
            Some(l) => format!("{why}; {}", l.words),
            None => why,
        }
    };
    if let Err(e) = std::fs::create_dir_all(&work) {
        let why = format!("the report directory could not be made: {e}");
        return not_run(without_room(why, base.to_path_buf()).await);
    }
    // Review of issue 1494: a cancel before the plan was read leaves no folder of the report. Each git call has ended with every helper it
    // started when it answers (`run::checkout_until`), so nothing writes in the folder while it goes. The wait has a bound: nothing reads the
    // folder later, and a report that is not cancelled leaves its own until the session ends.
    let gone_before_the_plan = |work: PathBuf| async move {
        remove_folder(work, cancel).await;
        before_the_plan()
    };
    match run::checkout_until(bundle, head, &checkout_dir, cancel).await {
        Ok(Some(())) => {}
        Ok(None) => return gone_before_the_plan(work).await,
        Err(e) => {
            let why = format!("the clean checkout failed: {e}");
            return not_run(without_room(why, work.clone()).await);
        }
    }
    if let Some(owner) = kept.engine_uid {
        // The test user owns the checkout it runs in; the report directory itself stays root's.
        chown_until(&checkout_dir, owner, cancel).await;
    }
    if cancel.is_up() {
        return gone_before_the_plan(work).await;
    }
    let Some(log_base) = run::log_base_until(
        &checkout_dir,
        kept.run_base.as_deref(),
        kept.earlier_records_commit.as_deref(),
        cancel,
    )
    .await
    else {
        return gone_before_the_plan(work).await;
    };
    let Some(base_log) = run::base_log_until(&checkout_dir, log_base.as_deref(), cancel).await
    else {
        return gone_before_the_plan(work).await;
    };
    let (tree, sent) = (checkout_dir.clone(), kept.test_command.clone());
    let read = move || plan::plan_for_run(&tree, sent.as_deref(), base_log.as_deref());
    let Some((planned, mut notes)) = read_until(read, cancel).await else {
        return gone_before_the_plan(work).await;
    };
    if cancel.is_up() {
        return gone_before_the_plan(work).await;
    }
    let mut steps = match planned {
        Plan::Steps(s) => s,
        Plan::NoCommand(why) => {
            let mut r =
                TestReport::without_steps(run_id, head, TestReportStatus::NoCommand, Some(why));
            r.started_at = Some(started_at);
            r.duration_ms = elapsed_ms(started);
            return r;
        }
    };
    // Issue 1294: the commands get a short temp folder of their own, so a socket a test makes in `TMPDIR` fits `sun_path`.
    // Issue 1346: the roomier of its two places first.
    let shared = Path::new(crate::sandbox::SHARED_TMP[0]);
    let scratch = make_scratch(
        &volumes::roomiest(&rule, &[cfg.data_root.as_path(), shared]),
        kept.engine_uid,
    );
    folders.dirs.extend(scratch.clone());
    let mut env = RunEnv {
        work: work.clone(),
        run_as: kept.engine_uid,
        sandbox: kept
            .sandbox
            .as_ref()
            .map(|s| steps_sandbox(s, &work, scratch.as_deref())),
        path: cfg.engine_path.clone(),
        engine_env: kept.engine_env.clone(),
        engine_home: Some(kept.engine_home.clone()),
        cargo_config: kept.cargo_config.clone(),
        tmp: scratch.clone(),
    };
    // Issue 1346: a volume that is still below its mark is said before the first command, with its largest folders; the commands run anyway.
    let little = look_for_room(&work, &env.step_tmp()).await;
    if let Some(l) = &little {
        log.line(&format!("direct report room: {}", l.line));
        progress.little_room(&l.notices);
    }
    // The services the repository declares and the report has a local server for are started before the steps and stopped after the last one,
    // whatever the steps did.
    let declared = services::declared(&checkout_dir);
    // One service step for each declared service stands in front of the plan within the same step bound: the plan of a test command file
    // makes room for them and counts the commands that gives way (second review of issue 1278).
    plan::leave_room(&mut steps, &mut notes, declared.len());
    // Issue 1339: what the sessions before this one have a result for is not started again; a part that is not used is said on the
    // first step.
    goes_on.after(&steps, earlier);
    // No time is left, so no command starts here and no server is needed.
    let left = settings
        .overall()
        .map(|own| own.saturating_sub(spent(started)));
    let declared = if goes_on.leaves_to_the_next(left, end) {
        Vec::new()
    } else {
        declared
    };
    let mut service_steps: Vec<TestStep> = Vec::new();
    let mut live: Vec<services::Live> = Vec::new();
    let mut began = false;
    if !declared.is_empty() {
        let s = services::start_until(
            &env,
            &checkout_dir,
            &declared,
            started,
            settings.budget,
            settings.tail,
            cancel,
        )
        .await;
        for (k, v) in &s.vars {
            env.engine_env.insert(k.clone(), v.clone());
        }
        service_steps = s.steps;
        live = s.live;
        began = s.began;
    }
    let secrets = services::secrets(&env.engine_env);
    for step in &mut service_steps {
        services::scrub(step, &secrets);
    }
    let (mut done, mut status, mut reason) = run_planned_until(
        &env,
        &steps,
        &notes,
        &checkout_dir,
        settings,
        end,
        &goes_on,
        started,
        progress,
        &live,
        &secrets,
        cancel,
    )
    .await;
    if !declared.is_empty() {
        if cancel.is_up() {
            // Review of issue 1494: after a cancel the servers are stopped only when a start began, and a server a start launched with
            // `setsid` before its pid file goes too ([`services::stop_after_cancel`]).
            services::stop_after_cancel(&env, &checkout_dir, began, cancel).await;
        } else {
            services::stop_until(&env, &checkout_dir, cancel).await;
        }
    }
    // Issue 1339: a cancel that came after the last command of this session: what was left for the next session never starts.
    if cancel.is_up() {
        for s in done.iter_mut().filter(|s| part::is_owed(s)) {
            part::never_ran_cancelled(s);
        }
    }
    let unstarted = services::without_stand_in(&checkout_dir);
    // Issue 1494: the cancel stopped the planned commands. With none finished the report holds no step; else it keeps the commands that had
    // finished with their results and says where the cancel stopped it, and is finished below as any report. Review of issue 1494: a finished
    // command stopped at its own limit keeps the report `timed_out` (as without the cancel), and only the commands before the cut that ran
    // count as finished.
    if let Some(finished) = cancel_cut(&done) {
        let stop = Stopped {
            finished,
            of: done.len(),
        };
        let _ = stopped.set(stop);
        if finished == 0 {
            let mut r = not_run(BEFORE_A_COMMAND.to_string());
            r.duration_ms = elapsed_ms(started);
            return r;
        }
        status = if done.iter().any(|s| s.timed_out) {
            TestReportStatus::TimedOut
        } else {
            TestReportStatus::Ran
        };
        reason = Some(stop.reason());
    }
    if !declared.is_empty() {
        service_steps.append(&mut done);
        done = service_steps;
    }
    // The services of the Compose file the report started no server for are listed on the first step, whatever it is. A line of
    // that form the command printed there is removed, also when there is none to write.
    let did_not_pass = done
        .iter()
        .any(|s| !s.is_not_run() && (s.timed_out || s.exit_code != Some(0)));
    if let Some(first) = done.first_mut() {
        services::set_no_stand_in_lines(
            first,
            &services::no_stand_in_lines(&unstarted),
            settings.tail,
        );
        // Behind them, when a command did not pass, the line that says where the commands ran (issue 1294): the work folder and the temp folder
        // they got, which differ from the session's. A report whose commands all passed is as it was; a first step that was not run ran nowhere.
        let line = (!first.is_not_run() && did_not_pass).then(|| {
            ran_in_line(
                &work.display().to_string(),
                &env.step_tmp().display().to_string(),
            )
        });
        run::set_ran_in_line(first, line.as_deref(), settings.tail);
        if let Some(l) = &little {
            run::set_room_line(first, &l.line, settings.tail);
        }
        services::scrub(first, &secrets);
    }
    TestReport {
        schema_version: harness_protocol::direct::TEST_REPORT_SCHEMA_VERSION,
        run_id: run_id.to_string(),
        head_sha: head.to_string(),
        status,
        reason,
        started_at: Some(started_at),
        duration_ms: elapsed_ms(started),
        steps: done,
        summary: None,
    }
}

/// Puts a `NEEDS:` line at the head of the output of a test step that ran, exited with a code other than 0 and said a connection to the port of a
/// declared service was refused while that service was not reachable: the server could not be started, or it no longer answered after the step. The
/// step keeps its exit code, its counts and its output. A step that passed, one that was stopped at its limit and one that was not run
/// get none, and a service that answers gets none whatever the output says: a test that fails with the server up is a failed test.
pub fn note_needs(
    step: &mut TestStep,
    role: TestStepRole,
    refused: &[u16],
    live: &[services::Live],
    up: &dyn Fn(u16) -> bool,
    tail: usize,
) {
    if role != TestStepRole::Test
        || step.is_not_run()
        || step.timed_out
        || step.exit_code.is_none_or(|c| c == 0)
    {
        return;
    }
    let lines: Vec<String> = live
        .iter()
        .filter(|l| refused.contains(&l.kind.port()))
        .filter_map(|l| {
            l.unavailable_with(up)
                .map(|why| format!("{NEEDS_PREFIX}{}: {why}", l.kind.name()))
        })
        .collect();
    if lines.is_empty() {
        return;
    }
    // What the step says of a full disk stays behind the services (issue 1346).
    let disk = run::needs_of(step).into_iter();
    let disk = disk.filter(|n| n.starts_with(run::ROOM_NEED));
    let lines: Vec<String> = lines
        .into_iter()
        .chain(disk.map(|n| format!("{NEEDS_PREFIX}{n}")))
        .collect();
    // Written one after the other at the head, the last first: each insert goes in front of the earlier lines of its kind.
    services::put_head_line(step, NEEDS_PREFIX, &lines.join("\n"), tail);
}

/// Whether `step`, the result of `planned`, is a test command the harness guessed from the manifests of the tree (plan source 4: no test command
/// was named) that was still building when it was stopped, at the build allowance or at its step limit. Its runner prints a line
/// this reading knows before its first test runs ([`announces_tests`]), and the scan of its whole output stream ([`run::BuildScan`]) saw
/// build work and no test that began, so a kept tail that was cut still counts. A guess of another runner, or one whose tests began, keeps its
/// timed-out report.
fn guess_still_building(
    planned: &PlannedStep,
    step: Option<&TestStep>,
    building: run::BuildScan,
) -> bool {
    guessed_cargo(planned)
        && step.is_some_and(|s| s.timed_out)
        && (building.at_allowance || building.only_building)
}

/// A test command the report guessed from the manifests of the tree (plan source 4, no command named) whose runner prints a line before its first
/// test runs ([`announces_tests`]), so its output tells while it runs whether a test began.
fn guessed_cargo(planned: &PlannedStep) -> bool {
    planned.role == TestStepRole::Test
        && planned.source == TestCommandSource::Detected
        && announces_tests(&planned.command)
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The place in `steps` of the whole-workspace `cargo test` the report leaves out, decided once before any command
/// starts: the `cargo test` the report guessed from the manifests (plan source 4, nothing named a test command) in a Cargo workspace of two or
/// more members, while the stage has not turned the guess on ([`Settings::guess_workspace`]).
/// Never a step the report added behind the model's own commands (from `chosen_from` on) and never a step that runs in place of focused rows
/// of the lifecycle log: those keep running. `None` leaves every step to run as before.
async fn workspace_guess_to_leave_out(
    steps: &[PlannedStep],
    notes: &PlanNotes,
    chosen_from: usize,
    cwd: &Path,
    settings: &Settings,
    cancel: &Cancel,
) -> Option<usize> {
    if settings.guess_workspace {
        return None;
    }
    workspace_members_until(steps, cwd, cancel).await?;
    (0..steps.len().min(chosen_from)).find(|&i| {
        let s = &steps[i];
        s.role == TestStepRole::Test
            && s.source == TestCommandSource::Detected
            && s.command == PLAN_NOTE_COMMAND
            && !notes.stand_ins.iter().any(|(at, _)| *at == i)
    })
}

/// Runs the planned steps one after the other within the shared budget. A setup step that fails ends the run of steps, and the steps behind it
/// are listed as not run with the setup step that stopped them, so the report names the step and counts no test as failed for want of
/// it; a step that hits the time limit ends the run of steps too. An install the report added ([`Install`]) stops only the test steps that
/// need it: each is listed as not run with that install named, or, when it has the command the log wrote, runs that command instead.
#[allow(clippy::too_many_arguments)]
pub async fn run_steps(
    env: &RunEnv,
    steps: &[PlannedStep],
    cwd: &Path,
    settings: &Settings,
    started: Instant,
    progress: &Progress,
    live: &[services::Live],
    secrets: &[String],
) -> (Vec<TestStep>, TestReportStatus, Option<String>) {
    let all = steps.len();
    let (mut done, status, reason) = run_steps_from(
        env,
        steps,
        all,
        None,
        cwd,
        settings,
        TimeEnd::StageTime,
        &GoesOn::default(),
        started,
        progress,
        live,
        secrets,
        &Cancel::never(),
    )
    .await;
    run::tell_full_disks(&mut done, settings.tail);
    (done, status, reason)
}

/// [`run_steps`] for a plan whose steps from the place `chosen_from` on are ones the report added behind the model's own commands, in
/// place of logged commands that name a part of a suite. Such a step never makes the
/// report read as timed out: the model's own commands have run by then, and their result stands. One that is stopped at its limit is
/// listed as not run with [`STOPPED_CHOICE`] and the limit, one that the report's time leaves no room for with [`NO_TIME_FOR_CHOICE`],
/// and the report stays `ran`. An install among them that is stopped leaves the steps that need it not run, like one that failed.
/// The step at `skip` is never started: it is listed as not run with
/// [`run::GUESS_WORKSPACE_NOT_RUN`] and the plan note, uses no time, and the steps behind it run as they come.
///
/// Issue 1494: from the moment `cancel` is up no step starts, and the step that runs is stopped with its process group as at its limit; it is
/// listed as not run with [`STOPPED_BY_CANCEL`] and every step behind it with [`NOT_STARTED_CANCELLED`]. The caller reads where the cancel cut
/// the steps from those reasons ([`cancel_cut`]) and words the report.
#[allow(clippy::too_many_arguments)]
async fn run_steps_from(
    env: &RunEnv,
    steps: &[PlannedStep],
    chosen_from: usize,
    skip: Option<usize>,
    cwd: &Path,
    settings: &Settings,
    end: TimeEnd,
    goes_on: &GoesOn,
    started: Instant,
    progress: &Progress,
    live: &[services::Live],
    secrets: &[String],
    cancel: &Cancel,
) -> (Vec<TestStep>, TestReportStatus, Option<String>) {
    let mut done: Vec<TestStep> = Vec::new();
    // A `cargo test` the harness chose from the manifest of a workspace carries a line that says so and how many members it runs.
    let members = workspace_members_until(steps, cwd, cancel).await;
    // The installs of the report that failed, with the reason each gives the steps that need it.
    let mut failed_installs: Vec<(Install, String)> = Vec::new();
    let mut own_limit_stop = false;
    // Issue 1339: a test command without a result has started in this session.
    let mut test_started = false;
    // And how long the setup steps that ran here took.
    let mut setup_ms = 0u64;
    // And one has run here: it was not listed as not run.
    let mut test_ran = false;
    let not_run = |later: &PlannedStep, why: &str| {
        TestStep::not_run(
            later.role,
            later.source,
            &redact(&later.command),
            why,
            later.logged,
        )
    };
    // A command the end of the time keeps from starting: the next session of the run runs it (issue 1339), or it is listed as not run with that
    // time (review of issue 1296, issue 1500), and one the report added (from `chosen_from` on) with [`NO_TIME_FOR_CHOICE`].
    let out_of_time = |at: usize, later: &PlannedStep| {
        let why = if goes_on.owes_for(end) {
            part::OWED
        } else if at >= chosen_from {
            NO_TIME_FOR_CHOICE
        } else {
            end.not_started_reason()
        };
        not_run(later, why)
    };
    for (i, planned) in steps.iter().enumerate() {
        // Issue 1494: the user's cancel is up; this step and every one behind it never start.
        if cancel.is_up() {
            done.extend(goes_on.rest(i, &steps[i..], |_, later| {
                not_run(later, NOT_STARTED_CANCELLED)
            }));
            return (done, TestReportStatus::Ran, None);
        }
        // Issue 1339: an earlier session of the run has the result of this step.
        if let Some(session) = goes_on.settled(i) {
            done.push(goes_on.settled_step(i, planned, session));
            continue;
        }
        let chosen = i >= chosen_from;
        // Issue 1296: with no overall time (`Settings::overall`) the commands share none; what is left is `None`, and each command has its own limit.
        let left = settings
            .overall()
            .map(|own| own.saturating_sub(spent(started)));
        // Issue 1339: the session's time is over and the run has time for another session: neither this command nor one behind it starts here.
        if goes_on.leaves_to_the_next(left, end) {
            done.extend(goes_on.rest(i, &steps[i..], |_, later| not_run(later, part::OWED)));
            break;
        }
        if left.is_some_and(|l| l.is_zero()) {
            if chosen {
                // Every step from here on is the report's own addition: none is started.
                done.extend(goes_on.rest(i, &steps[i..], |_, later| {
                    not_run(later, NO_TIME_FOR_CHOICE)
                }));
                break;
            }
            // The commands from here on never start: each is listed as not run with the time that kept it from starting (review of issue
            // 1296), so the report names every command of the file; one the report added behind them keeps its own reason.
            done.extend(goes_on.rest(i, &steps[i..], out_of_time));
            return (
                done,
                TestReportStatus::TimedOut,
                Some(end.between_reason().into()),
            );
        }
        // Issue 683: the whole-workspace guess the plan decided to leave out is not started. It is listed as not run with its reason and the
        // plan note of the workspace, and the steps behind it run as they come.
        if skip == Some(i) {
            let mut step = TestStep::not_run(
                planned.role,
                planned.source,
                &redact(&planned.command),
                run::GUESS_WORKSPACE_NOT_RUN,
                planned.logged,
            );
            run::set_plan_note(&mut step, members, settings.tail);
            done.push(step);
            continue;
        }
        // A test step whose install failed runs the command the log wrote when it has one, else it is listed as not run.
        let as_written: PlannedStep;
        let failed = planned
            .install
            .and_then(|k| failed_installs.iter().find(|(f, _)| *f == k));
        let planned = match (failed, planned.role) {
            (Some((_, why)), TestStepRole::Test) => match &planned.fallback {
                Some(command) => {
                    as_written = PlannedStep {
                        command: command.clone(),
                        install: None,
                        fallback: None,
                        ..planned.clone()
                    };
                    &as_written
                }
                None => {
                    done.push(TestStep::not_run(
                        planned.role,
                        planned.source,
                        &redact(&planned.command),
                        why,
                        planned.logged,
                    ));
                    continue;
                }
            },
            _ => planned,
        };
        let limit = left.map_or(settings.step, |l| settings.step.min(l));
        // Issues 1132 and 1296: the command gets what is left of the report's time when that is less than the limit for one command; a stop
        // there is that time running out (the stage's overall time or the run's deadline), and the report's reason says which.
        let rest_of_time = left.is_some_and(|l| l < settings.step);
        // The screen hears which command starts and with how long to run; the report records the same limit on the command.
        let limit_s = progress.running(i + 1, steps.len(), &planned.command, limit);
        // Issue 1339: no session can give this command more than this one does.
        let has_a_whole_session = goes_on.whole && end == TimeEnd::Deadline && !test_started;
        test_started |= planned.role == TestStepRole::Test;
        // Issue 683: a test command the report guessed may build for the allowance only (the step limit still bounds it).
        let allowance = settings.guess_build.filter(|_| guessed_cargo(planned));
        let (mut step, refused, building) =
            run::run_step_until(env, planned, cwd, limit, settings.tail, allowance, cancel).await;
        // Issue 1494: the user's cancel stopped the command while it ran: it is listed as it is, and no step behind it starts.
        if step.is_not_run() && step.not_run_reason() == Some(STOPPED_BY_CANCEL) && cancel.is_up() {
            done.push(step);
            done.extend(goes_on.rest(i + 1, &steps[i + 1..], |_, later| {
                not_run(later, NOT_STARTED_CANCELLED)
            }));
            return (done, TestReportStatus::Ran, None);
        }
        let stopped_building = building.at_allowance;
        // A guess stopped at the allowance was given the allowance: its reason names that time, not the step limit.
        let limit_s = match allowance {
            Some(a) if stopped_building => u32::try_from(a.as_secs()).unwrap_or(limit_s).max(1),
            _ => limit_s,
        };
        // Issue 1339: the session's end stopped the command, and it is owed or had a whole session. Its output is cut before agentd's lines go in
        // front of it, so no line is cut away, neither here nor when the report is cut to its size.
        let session_end = step.timed_out
            && rest_of_time
            && !building.at_allowance
            && (goes_on.owes_for(end) || has_a_whole_session);
        if session_end {
            // Hidden first: a value that lies across the cut would leave a part of itself, which no later look finds.
            services::scrub(&mut step, secrets);
            part::cut_output(&mut step);
        }
        run::set_plan_note(&mut step, members, settings.tail);
        let failed =
            !session_end && !step.is_not_run() && (step.timed_out || step.exit_code != Some(0));
        // The first test command that ran here, not one that could not run in this session.
        if planned.role == TestStepRole::Test && !step.is_not_run() && !test_ran {
            test_ran = true;
            if let Some(line) = goes_on.new_checkout_line(i, failed) {
                run::set_session_line(&mut step, part::NEW_CHECKOUT_PREFIX, &line, settings.tail);
            }
        }
        if let Some(line) = goes_on.again_line(i) {
            run::set_session_line(&mut step, part::AGAIN_PREFIX, &line, settings.tail);
        }
        services::scrub(&mut step, secrets);
        note_needs(
            &mut step,
            planned.role,
            &refused,
            live,
            &services::reachable,
            settings.tail,
        );
        if !step.is_not_run() {
            step.limit_s = Some(limit_s);
        }
        // The setup steps in front of this step.
        let setup_s = setup_ms / 1000;
        if planned.role == TestStepRole::Setup {
            setup_ms = setup_ms.saturating_add(step.duration_ms);
        }
        let mut timed_out = step.timed_out;
        // A setup that was not run (a missing service) did not fail; one whose command could not be read or whose process could not be started
        // (issue 1484) stops the steps like a failed one.
        let failed_setup = run::setup_stops_the_run(&step).then(|| run::skipped_for_setup(&step));
        // Issue 1346: only a disk that is still full behind the command keeps the later ones from starting.
        let disk_full = building.disk_still_full;
        // Issue 1339: the session ended under a command that had a whole session. That is the command's result: another session would stop
        // it the same way.
        if timed_out && rest_of_time && has_a_whole_session && !building.at_allowance {
            timed_out = false;
            step.timed_out = false;
            let own = progress::limit_seconds(settings.step);
            // The setup steps are the cause, not the command's length alone, when they had more of the session than the command or more than the whole
            // session lacks of the command's limit: without them it would have had its limit, or all but less than they took (issue 1514).
            let (given, whole) = (u64::from(limit_s), setup_s + u64::from(limit_s));
            let lacks = u64::from(own).saturating_sub(whole);
            let why = if setup_s > given || setup_s > lacks {
                part::setup_used_the_session(setup_s, limit_s, own)
            } else {
                part::longer_than_a_session(limit_s, own)
            };
            run::mark_not_run(&mut step, &why, settings.tail);
        }
        // Issue 1339: the session ended under a command that had less than a whole session and the run has time for another one: it has no
        // result, and it is the first command of the next report session. No time is left, so the commands behind it are owed too.
        if timed_out && rest_of_time && goes_on.owes_for(end) && !building.at_allowance {
            step.timed_out = false;
            run::mark_not_run(&mut step, &part::cut_reason(limit_s), settings.tail);
            done.push(step);
            done.extend(goes_on.rest(i + 1, &steps[i + 1..], out_of_time));
            break;
        }
        done.push(step);
        if timed_out && chosen {
            // The command was the report's own choice and the model's commands have run: it is listed as not run with the reason, and an
            // install among the additions leaves the steps that need it not run.
            if let Some(stopped) = done.last_mut() {
                stopped.timed_out = false;
                run::mark_not_run(
                    stopped,
                    &format!("{STOPPED_CHOICE} of {limit_s} s"),
                    settings.tail,
                );
            }
            if let (TestStepRole::Setup, Some(install), Some(why)) =
                (planned.role, planned.install, failed_setup)
            {
                failed_installs.push((install, why));
            }
            continue;
        }
        // A command stopped when the time of the report ran out (the stage's overall time or the run's deadline, issue 1296) is reported as
        // that stop, also a guess that was still building, so its line names the setting that moves that time:
        // for the run's deadline `run.max_run_hours`, never `run.report_command_minutes`, which would not have moved it; for a stage's overall
        // time `run.report_command_minutes`, which lengthens that time by as much ([`Settings::with_step_s`]), while EVIDENCE.md names
        // `AGENTD_REPORT_BUDGET_S`. A guess the build allowance stopped first was stopped by the allowance, not by that time, and is listed
        // as not run below.
        if timed_out && rest_of_time && !building.at_allowance {
            // The time ran out under this command, so no command behind it can run either (issue 1296): each is listed as not run, as when the
            // time runs out between two commands, so the report counts every command of the plan (issue 1500).
            done.extend(goes_on.rest(i + 1, &steps[i + 1..], out_of_time));
            return (
                done,
                TestReportStatus::TimedOut,
                Some(end.stopped_reason().into()),
            );
        }
        // A guess stopped while still building needs no second reading: the scan saw only build lines in the whole stream, at the allowance
        // or at the step limit, also when the kept tail is cut.
        if timed_out && guess_still_building(planned, done.last(), building) {
            // Issue 683: nothing named a test command and the harness's guess was still building when it was stopped. That is no test
            // result: the step is listed as not run with the reason, a step not run is neither passed nor failed, and the report stays `ran`.
            if let Some(stopped) = done.last_mut() {
                stopped.timed_out = false;
                run::mark_not_run(
                    stopped,
                    &run::guess_still_building_reason(limit_s),
                    settings.tail,
                );
            }
            continue;
        }
        // A command stopped at its own limit stops only itself: it is listed with its result and the next command starts (issue 1296).
        own_limit_stop |= timed_out;
        if disk_full {
            // The volume is still full, so what the later commands would print says nothing about the repository: each is listed as not run.
            done.extend(goes_on.rest(i + 1, &steps[i + 1..], |_, later| {
                not_run(later, SKIPPED_FOR_DISK)
            }));
            break;
        }
        if let Some(why) = failed_setup {
            if let (TestStepRole::Setup, Some(install)) = (planned.role, planned.install) {
                // An install the report added: only the steps that need it are left out, as they come.
                failed_installs.push((install, why));
                continue;
            }
            // The tests need what the setup did not give them, so none is started: a test that failed for want of an install is no result of
            // the repository's tests.
            done.extend(goes_on.rest(i + 1, &steps[i + 1..], |_, later| not_run(later, &why)));
            break;
        }
    }
    if own_limit_stop {
        return (
            done,
            TestReportStatus::TimedOut,
            Some(OWN_LIMIT_REASON.into()),
        );
    }
    (done, TestReportStatus::Ran, None)
}

/// How many of the planned steps `done` have a result when the user's cancel stopped one of them or kept one from starting (issue 1494),
/// counting only the steps that ran (review of issue 1494: a step listed as not run, a command that could not be read or a session without a
/// container runtime, finished nothing) and those an earlier session of the run finished, wherever they stand (issue 1339: a setup step that
/// runs again stands in front of them). `None` when every step had ended by itself.
pub fn cancel_cut(done: &[TestStep]) -> Option<usize> {
    done.iter()
        .any(|s| {
            (s.is_not_run() && s.not_run_reason() == Some(STOPPED_BY_CANCEL))
                || part::kept_from_running_by_the_cancel(s)
        })
        .then(|| done.iter().filter(|s| part::has_result(s)).count())
}

/// [`run_steps`] for the steps of a plan, with what the plan says of the commands of the lifecycle log it left out written on the steps
/// that carry it. A step the report added behind the model's own commands ([`PlanNotes::chosen_from`]) that
/// runs out of time is listed as not run and leaves the report `ran`.
#[allow(clippy::too_many_arguments)]
pub async fn run_planned(
    env: &RunEnv,
    steps: &[PlannedStep],
    notes: &PlanNotes,
    cwd: &Path,
    settings: &Settings,
    started: Instant,
    progress: &Progress,
    live: &[services::Live],
    secrets: &[String],
) -> (Vec<TestStep>, TestReportStatus, Option<String>) {
    run_planned_until(
        env,
        steps,
        notes,
        cwd,
        settings,
        TimeEnd::StageTime,
        &GoesOn::default(),
        started,
        progress,
        live,
        secrets,
        &Cancel::never(),
    )
    .await
}

/// [`run_planned`] that says what bounds the time of `settings` ([`TimeEnd`], issue 1296): the report of a run bounds it by the run's deadline
/// unless a stage turned on an overall time that is shorter. `goes_on` says how the steps stand to the other sessions of the run (issue 1339) and
/// `cancel` is the run's cancel (issue 1494, [`run_steps_from`]). Public for run-session's test, which merges what this makes.
#[allow(clippy::too_many_arguments)]
pub async fn run_planned_until(
    env: &RunEnv,
    steps: &[PlannedStep],
    notes: &PlanNotes,
    cwd: &Path,
    settings: &Settings,
    end: TimeEnd,
    goes_on: &GoesOn,
    started: Instant,
    progress: &Progress,
    live: &[services::Live],
    secrets: &[String],
    cancel: &Cancel,
) -> (Vec<TestStep>, TestReportStatus, Option<String>) {
    let chosen_from = notes.chosen_from.unwrap_or(steps.len());
    let skip = workspace_guess_to_leave_out(steps, notes, chosen_from, cwd, settings, cancel).await;
    if goes_on.said.is_some() {
        results::said_before(&env.work);
    }
    let (mut done, status, reason) = run_steps_from(
        env,
        steps,
        chosen_from,
        skip,
        cwd,
        settings,
        end,
        goes_on,
        started,
        progress,
        live,
        secrets,
        cancel,
    )
    .await;
    run::tell_full_disks(&mut done, settings.tail);
    note_left_out(&mut done, notes, settings.tail);
    // The lines quote commands of the log: what is hidden in a step's output is hidden in them.
    for step in &mut done {
        services::scrub(step, secrets);
    }
    (done, status, reason)
}

/// Writes what the plan says of the commands of the lifecycle log it left out at the head of the output of the steps that carry it:
/// on a step the harness chose from the layout, the line that names the commands it ran in place of ([`PlanNotes::stand_ins`]); on the first
/// step, one line for each reason that names the commands left out with nothing in their place ([`PlanNotes::left_out`]) and, behind them, one
/// line for each whole-suite command the plan did not run again because the log recorded it as failed and a later row of the same suite passed.
/// `done` are the results of the
/// steps of the plan in the order of the plan, so a result has the place of its step; a step that was never reached carries nothing. Every
/// step loses a line of either form that the repository printed where agentd writes ([`run::set_plan_lines`]). The lines ride in a member
/// every reader has: the summary reads them back (`TestStep::in_place_of`, `TestStep::left_out`) and a reader that predates them passes over them.
pub fn note_left_out(done: &mut [TestStep], notes: &PlanNotes, cap: usize) {
    for (i, step) in done.iter_mut().enumerate() {
        let mut lines = Vec::new();
        if let Some((_, left)) = notes.stand_ins.iter().find(|(at, _)| *at == i) {
            lines.push(in_place_line(&redact(&left.command), left.more));
        }
        if i == 0 {
            lines.extend(notes.left_out.iter().map(|left| {
                left_out_line_of(
                    &redact(&left.rows.command),
                    left.rows.more,
                    &left.why,
                    left.logged.as_ref(),
                )
            }));
            // Behind the lines the summary reads, whose reading ends at the first line of another form.
            lines.extend(not_again_lines(&notes.not_again));
        }
        run::set_plan_lines(step, &lines, cap);
    }
}

/// The lines of the first step for the whole-suite commands of the lifecycle log that the plan did not run again: one line for
/// each of the first [`run::MAX_NOT_AGAIN_LINES`] commands, in the order of the log, with what the log recorded for the command and the
/// later command that passed ([`run::not_again_line`]), and a last line that counts the others. The commands are redacted.
fn not_again_lines(rows: &[NotAgain]) -> Vec<String> {
    let mut lines: Vec<String> = rows
        .iter()
        .take(run::MAX_NOT_AGAIN_LINES)
        .map(|row| run::not_again_line(&redact(&row.command), &row.logged, &redact(&row.passed_as)))
        .collect();
    if rows.len() > run::MAX_NOT_AGAIN_LINES {
        lines.push(run::not_again_more_line(
            rows.len() - run::MAX_NOT_AGAIN_LINES,
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reading that panics is the report's panic, which `store::caught` makes a `not_run` report of; it is never taken for a cancel.
    #[tokio::test]
    #[should_panic(expected = "the reading failed")]
    async fn i1494fix_a_reading_that_panics_is_the_reports_panic() {
        let read = || -> u32 { panic!("the reading failed") };
        let got = read_until(read, &Cancel::never()).await;
        assert_eq!(got, None, "the panic was lost");
    }
}
