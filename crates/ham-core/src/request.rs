//! Builds `POST /v1/direct/runs` bodies and their `Idempotency-Key`.

use crate::command::{DirectArgs, TargetArg};
use crate::config::{Config, RunTable};
use crate::engines::{self, Engine};
use crate::models::{
    self, ModelError, ModelList, ModelPrefs, ModelSource, Models, StageModels, resolve,
};
use crate::settings::Key;
use harness_protocol::api::v1::{ContinueSettings, RuleFile, RunTarget, StartDirectRunRequest};
use harness_protocol::common::Engine as WireEngine;
use harness_protocol::direct::{
    Attachment, BuildOptions, ComputeMode, ComputeOptions, ContextWindow, ContinueFrom,
    EngineConfig, GoalOptions, ReviewMode, ReviewOptions, RunLimits, Skill,
};
use harness_protocol::research::{ResearchOptions, ThirdPartyMode};
use sha2::{Digest, Sha256};

pub fn run_target(t: &TargetArg) -> RunTarget {
    match t {
        TargetArg::Repo(repo) => RunTarget::Repo { repo: repo.clone() },
        TargetArg::NewRepo(repo) => RunTarget::NewRepo { repo: repo.clone() },
        TargetArg::S3Only => RunTarget::S3Only,
    }
}

/// What a direct run reads from disk: the rules files and, when the user has one, the nudge file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DirectInputs {
    pub rules: Vec<RuleFile>,
    pub nudge: Option<ContinueSettings>,
    /// The skills read from the skills directory; empty sends none.
    pub skills: Vec<Skill>,
    /// The files `--attach` named, read from disk; empty sends none.
    pub attachments: Vec<Attachment>,
    /// The files `--attach` named that do not fit in one request (issue 1146, `crate::attachments::read_files`): the request lists each in
    /// `uploads`, and `ham` PUTs it into the run's own input before the run starts; empty lists none.
    pub uploads: Vec<crate::attachments::LocalUpload>,
    /// The settings of the engine file (the configuration program, `crate::engine_file`); `None` for a user with no file or a file that sets no key,
    /// and the request then has no `engineConfig` member.
    pub engine_config: Option<EngineConfig>,
    /// The user's review file as `rules::parse_review` read it; `None` when the user has none, and the request
    /// then carries no text and agentd uses its built-in prompt.
    pub review: Option<ReviewOptions>,
    /// The text of the file `--test-command` named, read by `ham` and checked with `check_test_command`; `None` sends no `testCommand` member.
    pub test_command: Option<String>,
}

/// The direct run's request: the prompt exactly as typed, the target, the one model and the inputs. The model is the first set of
/// the `--model` flag, `prefs.env` (`HAMH_MODEL`), `prefs.config` (`default_model`) and the built-in default, Claude Opus 5.5
/// (`crate::models`); an explicit model always wins, and a value that is set and wrong stops the request. The wire always
/// carries the full model id, so control-api sees an explicit choice either way.
pub fn direct_run_request(
    args: &DirectArgs,
    inputs: DirectInputs,
    prefs: &ModelPrefs,
) -> Result<StartDirectRunRequest, ModelError> {
    direct_run_request_in(models::builtin(), args, inputs, prefs)
}

/// [`direct_run_request`] over the model list `models`: the list of the run's engine for a run on a preview engine, whose rows are its own.
fn direct_run_request_in(
    models: &Models,
    args: &DirectArgs,
    inputs: DirectInputs,
    prefs: &ModelPrefs,
) -> Result<StartDirectRunRequest, ModelError> {
    let model = resolve(models, args.model.as_deref(), prefs)?;
    // Issue 1365: `--base <branch>@<commit>` is the branch and the commit its tip must be; the parser refused a value the parse refuses.
    let pin = args
        .base
        .as_deref()
        .and_then(|b| harness_protocol::direct::parse_base_pin(b).ok());
    Ok(StartDirectRunRequest {
        allowed_models: Vec::new(),
        pr_into_base: None,
        prompt: args.prompt.clone(),
        target: run_target(&args.target),
        base_ref: match &pin {
            Some(p) => Some(p.branch.clone()),
            None => args.base.clone(),
        },
        required_base_sha: pin.and_then(|p| p.required_sha),
        model: model.model.id.clone(),
        rules: inputs.rules,
        nudge: inputs.nudge,
        // 0 is never sent: a request without the member waits for nobody, as every request did.
        input_wait_s: args.input_wait.filter(|m| *m > 0).map(|m| m * 60),
        check_wait_s: None,
        skills: inputs.skills,
        // The head is left out: control-api resolves the delivered head of the source run and stores it.
        continue_from: args.continue_from.as_ref().map(|run_id| ContinueFrom {
            run_id: run_id.clone(),
            head_sha: None,
        }),
        // Absent means the stage default: research on where the stage has the route, off where it has none.
        research: args.research.map(|enabled| ResearchOptions { enabled }),
        report_tests: None,
        report_step_s: None,
        // Absent means the stage default, which is on; `--goal off` is `{"enabled": false}`.
        goal: args.goal.map(GoalOptions::switch),
        third_party: args.allow_third_party.then_some(ThirdPartyMode::Allow),
        attachments: inputs.attachments,
        // Issue 1400: `--allow-attached-secrets`; left out without it.
        allow_attached_secrets: args.allow_attached_secrets,
        // The settings of the engine file, when the user has one that sets a key; otherwise the member is left out.
        engine_config: inputs.engine_config,
        // The user's review file as read; `ResolvedRun::request` replaces it with the switch when the setting says `off`.
        review: inputs.review,
        // Left out here: `ResolvedRun::request` lays the user's `run.compute` in, so a bare `direct_run_request` is the request of an older client.
        compute: None,
        // Left out here as well: `ResolvedRun::request` lays the user's build switches in.
        build: None,
        // Left out here too: `ResolvedRun::request` lays the user's total run time in.
        max_run_s: None,
        // Left out here as well: `ResolvedRun::request` lays the user's counts and research budgets in.
        limits: None,
        // Left out here: `ResolvedRun::request` lays the engine of the choice in, so a bare `direct_run_request` is the request of an older client.
        engine: None,
        // Left out here as well: `ResolvedRun::request` lays the user's agreement to AWS data review in, so a bare request is the one of an older client.
        provider_sharing: None,
        // Left out here too: `ResolvedRun::request` lays the user's copy interval in.
        snapshot_every_s: None,
        // Left out here too: `ResolvedRun::request` lays the user's silence limit in (issue 1355).
        provider_silence_s: None,
        // Left out here too: `ResolvedRun::request` lays the user's command window in.
        command_window_s: None,
        // Left out here too: `ResolvedRun::request` lays the user's switch of the delivery note in.
        delivery_note: None,
        // Left out here too: `ResolvedRun::request` lays the user's switch of reading a stopped session's storage back in.
        recover_after_stop: None,
        // Left out here too: `ResolvedRun::request` lays the user's switch of the repair attempt in.
        secret_repair: None,
        // Left out here too: `ResolvedRun::request` lays the user's switch of the earlier run's records in.
        remove_earlier_records: None,
        // Left out here too: `ResolvedRun::request` lays the user's settings of the memory guard in.
        memory_guard: None,
        idle_timeout_retries: None,
        read_repos: args.read.clone(),
        start_when: None,
        content_filter_switch: None,
        content_filter_lower_effort: None,
        content_filter_other_vendor: None,
        delivery_workflow_files: None,
        uploads: inputs.uploads.iter().map(|u| u.item.clone()).collect(),
        // Issue 1157: only the switch's `true` is sent; without it the stage deletes the uploads at the run's end.
        keep_uploads: args.keep_uploads.then_some(true),
        // Issue 1193: the branches of the run's own repository that the session's clone gets, checked with the run's target.
        fetch_branches: args.fetch_branches.clone(),
        test_command: inputs.test_command,
        // Issue 1245: the session of a coordinator's watch the run joins; absent sends the request of 1.81.0.
        watch_session: args.watch_session.clone(),
        // Protocol 1.84.0: the person's tags of `--tag`, checked at the parse; none leaves the member out. The schedule of `--every`
        // (row R43) is set by the start that sends it.
        tags: args.tags.clone(),
        schedule: None,
        // Issue 757: the ticket `--ref <tracker>:<key>` names (the parse refused a ticket without its tracker); none sends no member.
        external_ref: args.ticket.as_ref().and_then(|t| t.member().ok()),
        // Left out here: `ResolvedRun::request` lays the ask for the stage's test-account access in.
        test_account: None,
    })
}

/// How long an interactive `ham` asks a run to wait for the user's answer when Cline needs input, unless the user says otherwise: the
/// 30 minutes of `harness_protocol::direct::DEFAULT_CLIENT_INPUT_WAIT_S`.
pub const DEFAULT_INTERACTIVE_WAIT_MINUTES: u32 = 30;

/// Where the wait of a run came from, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitSource {
    /// `--input-wait <minutes>`.
    Flag,
    /// `HAMH_INPUT_WAIT`.
    Env,
    /// `input_wait_minutes` in `config.toml`.
    Config,
    /// Nothing was set: 30 minutes for an interactive client, none otherwise.
    Default,
}

impl WaitSource {
    pub fn label(self) -> &'static str {
        match self {
            WaitSource::Flag => "--input-wait",
            WaitSource::Env => "HAMH_INPUT_WAIT",
            WaitSource::Config => "input_wait_minutes in config.toml",
            WaitSource::Default => "the default",
        }
    }
}

/// The layers below the flag, and whether the client is interactive (a terminal on both ends, so the dashboard can show the question).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaitPrefs {
    /// `HAMH_INPUT_WAIT` as set; blank is unset.
    pub env: Option<String>,
    /// `input_wait_minutes` of the config file.
    pub config: Option<u32>,
    pub interactive: bool,
}

/// A wait that names no valid number of minutes, with the layer it came from.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}: takes whole minutes from 0 to {}, got {value:?}", .layer.label(), crate::command::MAX_INPUT_WAIT_MINUTES)]
pub struct WaitError {
    pub layer: WaitSource,
    pub value: String,
}

/// The wait in minutes for a new run, with the layer that set it: the flag, `HAMH_INPUT_WAIT`, `input_wait_minutes`, then 30 for an
/// interactive client and 0 for any other. A value that is set and wrong is an error naming its layer; it never falls through.
pub fn input_wait_minutes(
    flag: Option<u32>,
    prefs: &WaitPrefs,
) -> Result<(u32, WaitSource), WaitError> {
    let max = crate::command::MAX_INPUT_WAIT_MINUTES;
    let check = |m: u32, source: WaitSource| {
        if m <= max {
            Ok((m, source))
        } else {
            Err(WaitError {
                layer: source,
                value: m.to_string(),
            })
        }
    };
    if let Some(m) = flag {
        return check(m, WaitSource::Flag);
    }
    if let Some(v) = prefs
        .env
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return match v.parse::<u32>() {
            Ok(m) => check(m, WaitSource::Env),
            Err(_) => Err(WaitError {
                layer: WaitSource::Env,
                value: v.to_string(),
            }),
        };
    }
    if let Some(m) = prefs.config {
        return check(m, WaitSource::Config);
    }
    let m = if prefs.interactive {
        DEFAULT_INTERACTIVE_WAIT_MINUTES
    } else {
        0
    };
    Ok((m, WaitSource::Default))
}

/// `args` with the wait the layers decide, for [`direct_run_request`].
pub fn with_input_wait(args: &DirectArgs, prefs: &WaitPrefs) -> Result<DirectArgs, WaitError> {
    let (minutes, _) = input_wait_minutes(args.input_wait, prefs)?;
    Ok(DirectArgs {
        input_wait: Some(minutes),
        ..args.clone()
    })
}

/// Where a resolved setting came from, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A flag of this start (`--model`, `--goal`, `--no-rules` ...).
    Flag,
    /// An environment variable, named.
    Env(&'static str),
    /// `config.toml`.
    File,
    /// Nothing set it: the built-in default, or the stage's own when the request leaves the member out.
    Default,
}

impl Origin {
    /// The word `ham config show` and the Settings screen print.
    pub fn label(self) -> String {
        match self {
            Origin::Flag => "flag".to_string(),
            Origin::Env(name) => format!("env {name}"),
            Origin::File => "file".to_string(),
            Origin::Default => "default".to_string(),
        }
    }
}

/// The model a start uses and the layer that chose it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenModel {
    pub id: String,
    pub name: String,
    pub source: ModelSource,
}

/// A layer of a run setting that holds a value this build refuses, named by layer.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Wait(#[from] WaitError),
    /// `run.container_signals` of a `Config` that did not come through the reader; the reader and `ham config set` refuse such a value first.
    #[error("run.container_signals: {0}")]
    ContainerSignals(String),
    /// `--engine` or `default_engine` names no engine a person can choose; the layer is named.
    /// Issue 524: an engine on its way adds the clause that names `engine.preview` ([`engines::layer_refusal_words`]).
    #[error("{}", engines::layer_refusal_words(.0))]
    Engine(#[from] engines::LayerError),
    /// `--stall-window-minutes` on a run whose goal loop is off: the window belongs to the loop's stall rule, so the flag would change
    /// nothing. The words name the layer that switched the loop off.
    #[error("--stall-window-minutes needs the goal loop, and {0}")]
    StallWindowGoalOff(&'static str),
    /// `--command-grace-minutes` on a run whose goal loop is off (issue 1234): the grace belongs to the loop's stall rule, so the flag would
    /// change nothing. The words name the layer that switched the loop off.
    #[error("--command-grace-minutes needs the goal loop, and {0}")]
    CommandGraceGoalOff(&'static str),
    /// `run.watch_session` of a `Config` that did not come through the reader (issue 1304); the reader and `ham config set` refuse such a
    /// name first. The words are the rule of a session name.
    #[error("run.watch_session: {0}")]
    WatchSession(&'static str),
    /// `--context` of a start that cannot go (issue 16): the sentence of [`context_refusal`].
    #[error("{0}")]
    Context(String),
}

/// What the flags, the environment and `config.toml` decide for one run (see [`resolve_run_settings`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRun {
    /// The arguments with the settings applied: the wait, the goal loop, research, and the rules and skills switches.
    pub args: DirectArgs,
    /// The two weaker layers of the model choice, for [`direct_run_request`].
    pub prefs: ModelPrefs,
    /// `report_tests` of the file: only `false` reaches the request.
    pub report_tests: Option<bool>,
    /// `run.report_command_minutes` of the file in seconds; 0 and unset send nothing, so the stage's own limit applies.
    pub report_step_s: Option<u32>,
    /// The limits of the stall brake and the final-message switch of the file: what is set reaches the request's `goal` member.
    pub goal_limits: GoalLimits,
    /// `run.review_round` of the file: `Off` reaches the request as the `review` member that switches the round off; `Auto` and unset send
    /// only what the user's review file says.
    pub review_round: Option<ReviewMode>,
    /// The machine kind of this run: `--compute` over `run.compute` of the file. `Microvm` and `Instances` reach the request as the `compute`
    /// member; `Auto` and unset send none, so the stage's own policy decides and the request is the one an older client sends.
    pub compute: Option<ComputeMode>,
    /// `--container-signals` over `run.container_signals` of the file (issue 1165) as the entries of the list: they reach the request inside
    /// `compute`, also when the mode is `auto`.
    /// Unset sends none, so the stage's built-in list decides and the request is the one an older client sends.
    pub container_signals: Option<Vec<String>>,
    /// The most seconds this run may take in all: `--max-run-hours` over `run.max_run_hours` of the file, in seconds. Unset sends no member, so the
    /// stage's own 24 hours applies and the request is the one an older client sends.
    pub max_run_s: Option<u32>,
    /// The seconds between two looks of the worker for a copy of the run's work: `run.copy_every_seconds` of the file, or
    /// `run.copy_every_minutes` in seconds. Unset sends no member, so the stage's own default applies (15 seconds; one minute on a stage of an
    /// older release) and the request is the one an older client sends. A key set to the default is `None` too: the default
    /// is what the stage does by itself, and a stage of an older release refuses a request with a member it does not know.
    pub snapshot_every_s: Option<u32>,
    /// `run.delivery_note` of the file: only `false` reaches the request, as `deliveryNote`, and the worker then writes no block on
    /// how the run delivers. Unset and on send no member, so the request is the one an older client sends and a stage of an older release
    /// starts it.
    pub delivery_note: Option<bool>,
    /// `run.delivery_workflow_files` of the file (issue 1319): only `true` reaches the request, as `deliveryWorkflowFiles`, and a delivery to
    /// a repository then takes files under `.github/workflows/`. Unset and off send no member, so the request is the one an older client sends.
    pub delivery_workflow_files: Option<bool>,
    /// The run's check hold in seconds (issue 1354): `--check-wait`, else `run.check_wait_minutes` of the file, in seconds, sent as `checkWaitS`
    /// only when above 0; unset and 0 send no member, so the request is the one an older client sends.
    pub check_wait_s: Option<u32>,
    /// The run's own silence limit in seconds (issue 1355): `--silence-minutes`, else `run.silence_minutes` of the file, in seconds. A set value
    /// is always sent, as `providerSilenceS`; unset sends no member, so the run keeps the stage's value and the request is the one an older
    /// client sends.
    pub provider_silence_s: Option<u32>,
    /// The run's own command window in seconds: `run.command_window_minutes` of the file, in seconds, 0 included. A set value is
    /// always sent, as `commandWindowS`; unset sends no member, so the run keeps the stage's window and the request is the one an older
    /// client sends.
    pub command_window_s: Option<u32>,
    /// `run.recover_after_stop` of the file: only `false` reaches the request, as `recoverAfterStop`, and the service then reads
    /// no stopped session's storage back and does not act on the worker's notice of an end. Unset and on send no member, so the request
    /// is the one an older client sends and a stage of an older release starts it.
    pub recover_after_stop: Option<bool>,
    /// `run.secret_repair` of the file: only `false` reaches the request, as `secretRepair`, and the harness then starts no
    /// repair attempt for a run its delivery gate refused for secret findings alone. Unset and on send no member, so the request is the
    /// one an older client sends and a stage of an older release starts it.
    pub secret_repair: Option<bool>,
    /// `run.remove_earlier_records` of the file: only `false` reaches the request, as `removeEarlierRecords`, and the
    /// worker then leaves the lifecycle records of earlier runs in the work tree, in a follow-up and in a first request. Unset and on send
    /// no member, so the request is the one an older client sends; in a follow-up the service decides from how the earlier run ended.
    pub remove_earlier_records: Option<bool>,
    /// The agreement to AWS data review for this run: `--provider-sharing` over `run.provider_sharing` of the file, off when neither is set. Only `true` reaches the
    /// request, as `providerSharing`, so the request of a user who never turns it on is the one an older client sends.
    pub provider_sharing: bool,
    /// The three build switches of the file: only a `false`
    /// reaches the request, as the `build` member.
    pub build: BuildOptions,
    /// The three keys of the worker's memory guard: what the user
    /// set reaches the request as the `memoryGuard` member, the switch only as `false` and a number only when it is not the default. Nothing set sends no
    /// member, so the request is the one an older client sends and a stage of an older release starts it.
    pub memory_guard: harness_protocol::direct::MemoryGuardOptions,
    /// The resumes on the chosen route after the engine's own idle timeout (issues 1130 and 1138, `run.idle_timeout_retries`): a count other
    /// than the default reaches the request as `idleTimeoutRetries`; the default or nothing set sends no member.
    pub idle_timeout_retries: Option<u32>,
    /// Issue 1151: `run.content_filter_switch` of the file: only `false` reaches the request, as `contentFilterSwitch`; on, or nothing set,
    /// sends no member.
    pub content_filter_switch: Option<bool>,
    /// Issue 1198: `run.content_filter_lower_effort` of the file: only `false` reaches the request, as `contentFilterLowerEffort`; on, or
    /// nothing set, sends no member.
    pub content_filter_lower_effort: Option<bool>,
    /// Issue 277: `run.content_filter_other_vendor` of the file: only `false` reaches the request, as `contentFilterOtherVendor`; on, or nothing
    /// set, sends no member.
    pub content_filter_other_vendor: Option<bool>,
    /// Issue 1114: `run.pr_into_base` of the file: only `false` reaches the request, as `prIntoBase`; on, or nothing set, sends no member.
    pub pr_into_base: Option<bool>,
    /// Issue 1176: `--keep-uploads` or `run.keep_uploads = true` of the file: the request carries `keepUploads: true`, so the stage keeps the
    /// files `--attach` uploaded after the run ends. Off, or nothing set, sends no member, and the stage deletes them at the run's end.
    pub keep_uploads: bool,
    /// Issue 773: `--test-account`, else `run.test_account = true` of the file, and never with `--no-test-account`: the request carries
    /// `testAccount: true`, the run's ask for the stage's test-account access. Off, or nothing set, sends no member, the request an older
    /// client sends.
    pub test_account: bool,
    /// Issue 1281: `run.allowed_models` of the file, the full ids: the request carries them as `allowedModels`; nothing set sends no member.
    pub allowed_models: Vec<String>,
    /// The six keys that move limits of the worker:
    /// what is set reaches the request as the `limits` member, the
    /// research budgets in bytes. Nothing set sends no member.
    pub limits: RunLimits,
    /// The engine of this run: `--engine` over `default_engine` of the file over the stage's own default engine (issue 1065) over the
    /// default engine.
    pub engine: &'static Engine,
    /// Issue 518: the model was named `latest` (`--model latest` or `default_model = "latest"`): `args.model` holds the concrete id it resolved to,
    /// and [`ResolvedRun::resend_pins`] names that id, since another `ham` can resolve the word to another model.
    pub model_named_latest: bool,
    /// Issue 524: the note a start prints once on standard error when the model of `default_model` or `HAMH_MODEL` is not a row of the preview
    /// engine's own list and the run takes that engine's default row instead ([`engines::PREVIEW_MODEL_NOTE`]); `None` otherwise.
    pub model_note: Option<String>,
    /// Issue 1490: the line a start says on a terminal when the agreement to AWS data review would have given another default model
    /// ([`models::review_hint`]); `None` for every other run, a follow-up and a run of a series among them.
    pub review_hint: Option<String>,
    pub model: ChosenModel,
    origins: Vec<(Key, Origin)>,
}

impl ResolvedRun {
    /// Where the value of `key` came from; `None` for a key that takes no part in starting a run.
    pub fn origin(&self, key: Key) -> Option<Origin> {
        self.origins
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, o)| *o)
    }

    /// Every run key with its origin, in registry order.
    pub fn origins(&self) -> &[(Key, Origin)] {
        &self.origins
    }

    /// The key of the file that set the copy interval of this run: `run.copy_every_seconds`, else `run.copy_every_minutes`; `None` when the
    /// file sets neither. The request carries seconds and does not say which key they came from, so a sentence that names the key asks here.
    pub fn copy_interval_key(&self) -> Option<Key> {
        [Key::RunCopyEverySeconds, Key::RunCopyEveryMinutes]
            .into_iter()
            .find(|key| self.origin(*key) == Some(Origin::File))
    }

    /// Issue 1370: the flags that pin this start's model and engine for a resend from another `ham` (`--model <id> --engine <id>`), when the
    /// start's line and `config.toml` did not both choose them: a model of `HAMH_MODEL`, the stage's list or the built-in default, or an engine
    /// of the stage or the default, can resolve otherwise in another process and make another request. `None` when the line or the file chose
    /// both. Issue 518: a model that `latest` named counts as not chosen, because the word can name another model in another `ham`.
    pub fn resend_pins(&self) -> Option<String> {
        let model_set = matches!(self.model.source, ModelSource::Flag | ModelSource::Config)
            && !self.model_named_latest;
        let engine_set = matches!(
            self.origin(Key::DefaultEngine),
            Some(Origin::Flag | Origin::File)
        );
        (!(model_set && engine_set))
            .then(|| format!("--model {} --engine {}", self.model.id, self.engine.id))
    }

    /// The id the request's `engine` member carries: `None` for the default engine, so a run on it sends the bytes an older client sends (and a
    /// stage that predates the member keeps taking it), and the id of any other engine.
    pub fn engine_member(&self) -> Option<&'static str> {
        (!self.engine.is_default()).then_some(self.engine.id)
    }

    /// The request for `inputs` (what the caller read from disk), with the report switch applied (only `false` is sent) and the stall limits
    /// of the file laid into the `goal` member.
    pub fn request(&self, inputs: DirectInputs) -> Result<StartDirectRunRequest, ModelError> {
        direct_run_request_in(preview_models(self.engine), &self.args, inputs, &self.prefs)
            .map(|r| {
                let mut r = with_report_setting(r, self.report_tests);
                r.report_step_s = self.report_step_s;
                r
            })
            .map(|r| with_goal_limits(r, &self.goal_limits))
            .map(|r| with_review_setting(r, self.review_round))
            // Issue 1209: a review run (`ham continue <runId> --review`) has no review round of its own: it is the review.
            .map(|mut r| {
                if self.args.review {
                    r.review = Some(ReviewOptions::off());
                }
                r
            })
            .map(|r| with_compute_choice(r, self.compute, self.container_signals.as_deref()))
            .map(|r| with_max_run_setting(r, self.max_run_s))
            .map(|r| with_copy_interval_setting(r, self.snapshot_every_s))
            .map(|r| with_delivery_note_setting(r, self.delivery_note))
            .map(|r| with_delivery_workflow_files_setting(r, self.delivery_workflow_files))
            .map(|r| with_silence_setting(r, self.provider_silence_s))
            .map(|r| with_command_window_setting(r, self.command_window_s))
            .map(|r| with_check_wait_setting(r, self.check_wait_s))
            .map(|r| with_recover_after_stop_setting(r, self.recover_after_stop))
            .map(|r| with_secret_repair_setting(r, self.secret_repair))
            .map(|r| with_remove_earlier_records_setting(r, self.remove_earlier_records))
            .map(|r| with_provider_sharing_setting(r, self.provider_sharing))
            .map(|r| with_build_settings(r, &self.build))
            .map(|r| with_memory_guard_settings(r, &self.memory_guard))
            .map(|r| with_idle_timeout_retries_setting(r, self.idle_timeout_retries))
            .map(|r| with_content_filter_switch_setting(r, self.content_filter_switch))
            .map(|r| with_content_filter_lower_effort_setting(r, self.content_filter_lower_effort))
            .map(|r| with_content_filter_other_vendor_setting(r, self.content_filter_other_vendor))
            .map(|r| with_pr_into_base_setting(r, self.pr_into_base))
            .map(|r| with_keep_uploads_setting(r, self.keep_uploads))
            .map(|r| with_test_account_setting(r, self.test_account))
            .map(|mut r| {
                r.allowed_models = self.allowed_models.clone();
                r
            })
            .map(|r| with_limits_setting(r, &self.limits))
            .map(|r| with_engine_choice(r, self.engine))
            .map(|mut r| {
                // Issue 1145: the condition of `--start-at` or `--after`, as the flag gave it; none sends the request an older client sends.
                r.start_when = self.args.start_when.clone();
                // Row R43: the schedule of `--every`; none sends no member.
                r.schedule = self.args.schedule.clone();
                r
            })
    }
}

/// The settings of a run, from the flags in `args`, the environment `env` and the config file `cfg`: one function for the three places
/// that start a run (`ham "<prompt>" --direct`, the composer and the follow-up), so a key of the file reaches all three. For each key the
/// first layer that is set wins: the flag, `HAMH_MODEL` and `HAMH_INPUT_WAIT`, the file, then the default (the stage's own for the goal
/// loop and research, which leave their members out). A value that is set and wrong is an error that names its layer and never falls
/// through to a weaker one. `interactive` says a terminal shows the dashboard, which decides the wait of a run when nothing sets it.
///
/// - `run.goal` and `research.enabled` become `args.goal` and `args.research` unless a flag set them;
/// - `run.rules = false` is `--no-rules` and `run.skills = false` is `--no-skills`, unless `--rules <dir>` or `--skills <dir>` names a folder;
/// - the wait is the number [`input_wait_minutes`] decides; `report_tests` and `run.report_command_minutes` (as seconds) are the file's.
pub fn resolve_run_settings(
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
) -> Result<ResolvedRun, SettingsError> {
    resolve_run_settings_in(models::builtin(), cfg, env, args, interactive)
}

/// Whether the model of this start is the stage's to decide: no `--model`, and `HAMH_MODEL` and `default_model`
/// unset, or the strongest of them names `latest`. The stage serves a default model for each engine (`default` for the default engine, the marked row of another engine), so a start on any
/// engine asks; the caller then reads `GET /v1/direct/models` and passes it to [`resolve_run_settings_with_stage_list`].
pub fn wants_stage_model(
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
) -> bool {
    models::wants_stage_default(
        args.model.as_deref(),
        &ModelPrefs {
            env: env("HAMH_MODEL"),
            config: cfg.default_model.clone(),
        },
    )
}

/// Whether the stage's default model of the default engine can decide a run on the engine that `--engine` (`flag`) or `default_engine` (`file`) names
/// (issue 1065). `ModelList.default` is the default engine's, so only a run on that engine takes it; a run on another engine takes the stage's
/// default of that engine instead. A word that names no engine is no such run: the start refuses it with its layer named.
pub fn stage_default_applies(flag: Option<&str>, file: Option<&str>) -> bool {
    stage_default_applies_with(flag, file, None)
}

/// [`stage_default_applies`] with the stage's own default engine (`stage`, issue 1065) as the layer after `default_engine`: a stage whose engine is
/// another than the default one leaves its default model aside for a run whose user names no engine.
pub fn stage_default_applies_with(
    flag: Option<&str>,
    file: Option<&str>,
    stage: Option<&str>,
) -> bool {
    engines::resolve_with_stage(flag, file, stage).is_ok_and(|(engine, _)| engine.is_default())
}

/// Whether the engine of this start is the stage's to decide (issue 1065): no `--engine` and no `default_engine`. The caller then reads the stage's
/// default engine (`defaultEngine` of `GET /v1/direct/models`) and passes it to [`resolve_run_settings_with_stage_defaults`].
pub fn wants_stage_engine_of(cfg: &Config, args: &DirectArgs) -> bool {
    engines::wants_stage_engine(args.engine.as_deref(), cfg.default_engine.as_deref())
}

/// [`resolve_run_settings`] with the stage's own default model (`stage`, the `default` of `GET /v1/direct/models`; issue 1065) as the layer after
/// `default_model` and before the built-in default ([`models::resolve_with_stage`]).
pub fn resolve_run_settings_with_stage(
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
    stage: Option<&str>,
) -> Result<ResolvedRun, SettingsError> {
    resolve_run_settings_of(
        models::builtin(),
        cfg,
        env,
        args,
        interactive,
        &StageModels::of_default_engine(stage),
        None,
        None,
    )
}

/// [`resolve_run_settings_with_stage`] with the stage's own default engine as well (`engine`, the `defaultEngine` of `GET /v1/direct/models`; issue
/// 1065), the layer after `default_engine` and before the built-in default ([`engines::resolve_with_stage`]). The stage's default model (`model`)
/// decides only a run that is on the default engine after that choice.
pub fn resolve_run_settings_with_stage_defaults(
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
    model: Option<&str>,
    engine: Option<&str>,
) -> Result<ResolvedRun, SettingsError> {
    resolve_run_settings_of(
        models::builtin(),
        cfg,
        env,
        args,
        interactive,
        &StageModels::of_default_engine(model),
        engine,
        None,
    )
}

/// [`resolve_run_settings`] with every default the stage serves in `list` (`GET /v1/direct/models`; `None` when it was not read or could not be):
/// its default engine (`defaultEngine`), its default model of the default engine (`default`) and its default model of each other engine.
/// Each model decides only a run on its engine, after `--model`, `HAMH_MODEL` and
/// `default_model`.
pub fn resolve_run_settings_with_stage_list(
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
    list: Option<&ModelList>,
) -> Result<ResolvedRun, SettingsError> {
    resolve_run_settings_continuing(cfg, env, args, interactive, list, None)
}

/// [`resolve_run_settings_with_stage_list`] for a follow-up (issue 1490): `kept` is the model id of the run it continues, which the new run keeps
/// when the line names none; it is stronger than `HAMH_MODEL`, `default_model` and every default, so a change of the default moves no work that
/// exists. `None` for a new run and for a follow-up of a run whose model is not known.
pub fn resolve_run_settings_continuing(
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
    list: Option<&ModelList>,
    kept: Option<&str>,
) -> Result<ResolvedRun, SettingsError> {
    let stage = list.map(StageModels::of_list).unwrap_or_default();
    let engine = list
        .and_then(|l| l.default_engine)
        .map(|e| e.as_str().to_string());
    resolve_run_settings_of(
        models::builtin(),
        cfg,
        env,
        args,
        interactive,
        &stage,
        engine.as_deref(),
        kept,
    )
}

/// [`resolve_run_settings_with_stage_list`] with the stage's default models as the caller already holds them (`stage`, read once when the terminal
/// app started) and no stage engine: the follow-up names its engine, the one of the run it continues, and its model (`kept`, issue 1490).
pub fn resolve_run_settings_with_stage_models(
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
    stage: &StageModels,
    kept: Option<&str>,
) -> Result<ResolvedRun, SettingsError> {
    resolve_run_settings_of(
        models::builtin(),
        cfg,
        env,
        args,
        interactive,
        stage,
        None,
        kept,
    )
}

/// [`resolve_run_settings`] over another model list (tests): the chosen model is refused here, before any request exists, when its row needs AWS data
/// review and the run has it off. The refusal names the model, the reason and the three ways to turn the setting on.
pub fn resolve_run_settings_in(
    models: &Models,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
) -> Result<ResolvedRun, SettingsError> {
    resolve_run_settings_of(
        models,
        cfg,
        env,
        args,
        interactive,
        &StageModels::default(),
        None,
        None,
    )
}

/// Whether a start takes the model `chosen`: not a model that needs AWS data review while the run does not agree to it (`agrees`), and not one off
/// the run's approved list (`allowed`, issue 1281), in the sentence the stage refuses it with. The start asks here, and so does the `default-model`
/// line of `ham doctor` (issue 1490), so the line never names a model that a start refuses.
pub fn check_choice(
    chosen: &models::Resolved<'_>,
    agrees: bool,
    allowed: &[String],
) -> Result<(), ModelError> {
    chosen
        .model
        .check_sharing(agrees)
        .map_err(ModelError::NeedsSharing)?;
    if harness_protocol::model_choice::allows(allowed, &chosen.model.id) {
        return Ok(());
    }
    let mut sentence =
        harness_protocol::model_choice::not_allowed_sentence(&chosen.model.id, allowed);
    // Issue 1490: nobody named this model, so the sentence says where it comes from and how to name one of the list.
    if matches!(
        chosen.source,
        ModelSource::BuiltIn | ModelSource::Stage | ModelSource::Review
    ) {
        sentence.push_str(&format!(
            " {} is the default model of a run that names none; name one of the list with ham config set default_model <alias|id>, or with --model for one run.",
            chosen.model.name
        ));
    }
    Err(ModelError::NotAllowed { sentence })
}

#[allow(clippy::too_many_arguments)]
fn resolve_run_settings_of(
    models: &Models,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
    args: &DirectArgs,
    interactive: bool,
    stage: &StageModels,
    stage_engine: Option<&str>,
    kept: Option<&str>,
) -> Result<ResolvedRun, SettingsError> {
    let prefs = ModelPrefs {
        env: env("HAMH_MODEL"),
        config: cfg.default_model.clone(),
    };
    // Each engine's stage default decides only a run on that engine. A word that names no engine is refused below,
    // with its layer named; the model is then chosen as it was before the stage had defaults.
    // Issue 524: `engine.preview` of the file lets `--engine` and `default_engine` name an engine on its way; a run on it takes a model of its own rows.
    let preview = crate::config::preview_engines(cfg);
    let resolved_engine = engines::resolve_with_preview(
        args.engine.as_deref(),
        cfg.default_engine.as_deref(),
        stage_engine,
        &preview,
    )
    .ok()
    .map(|(e, _)| e);
    let run_engine = resolved_engine.and_then(|e| WireEngine::new(e.id).ok());
    let run = cfg.run.clone().unwrap_or_default();
    let provider_sharing = args
        .provider_sharing
        .or(run.provider_sharing)
        .unwrap_or(false);
    // Issue 1490: a follow-up whose line names no model keeps the model of the run it continues. An engine that is refused is refused below.
    let kept = kept
        .filter(|id| args.model.is_none() && !id.trim().is_empty())
        .zip(run_engine)
        .map(|(id, engine)| models::resolve_continued(engine, id));
    // Issue 524, the review of the preview switch: a model that `default_model` or `HAMH_MODEL` names and the preview engine's own list does not
    // hold gives way to that engine's default row, with one note; an explicit `--model` it does not list is refused as before.
    let mut model_note = None;
    let chosen = match (kept, resolved_engine, run_engine) {
        (Some(kept), _, _) => kept?,
        (None, Some(e), Some(engine)) if e.state != engines::EngineState::Available => {
            let own = preview_models(e);
            match models::choose(
                own,
                engine,
                args.model.as_deref(),
                &prefs,
                stage,
                provider_sharing,
            ) {
                Err(ModelError::Unknown {
                    input,
                    from: from @ (ModelSource::Env | ModelSource::Config),
                    ..
                }) if args.model.is_none() => {
                    let model = own.default_model().ok_or(ModelError::NoDefault)?;
                    let named = models.find(&input).map_or(input, |m| m.name.clone());
                    model_note = Some(
                        e.say(engines::PREVIEW_MODEL_NOTE)
                            .replace("{default}", &model.name)
                            .replace("{source}", from.label())
                            .replace("{model}", &named),
                    );
                    models::Resolved {
                        model,
                        source: ModelSource::BuiltIn,
                    }
                }
                other => other?,
            }
        }
        (None, _, Some(engine)) => models::choose(
            models,
            engine,
            args.model.as_deref(),
            &prefs,
            stage,
            provider_sharing,
        )?,
        (None, _, None) => resolve(models, args.model.as_deref(), &prefs)?,
    };
    let allowed_models = crate::config::allowed_models(cfg);
    check_choice(&chosen, provider_sharing, &allowed_models)?;
    // Issue 1490: the line that names the setting, for a new run whose user set neither a model nor the agreement of this run. A run of a series
    // starts again without anybody at the terminal, so it says none.
    let review_hint = (!provider_sharing
        && args.provider_sharing.is_none()
        && args.continue_from.is_none()
        && args.schedule.is_none()
        && models::wants_stage_default(args.model.as_deref(), &prefs))
    .then_some(run_engine)
    .flatten()
    .and_then(|engine| models::review_hint(engine, chosen.model, stage, &allowed_models));
    let model = ChosenModel {
        id: chosen.model.id.clone(),
        name: chosen.model.name.clone(),
        source: chosen.source,
    };
    let wait = WaitPrefs {
        env: env("HAMH_INPUT_WAIT"),
        config: cfg.input_wait_minutes,
        interactive,
    };
    let (minutes, wait_source) = input_wait_minutes(args.input_wait, &wait)?;
    let research = cfg.research.clone().unwrap_or_default();
    let mut out = args.clone();
    // The stage's default model (issue 1065) becomes the model of these arguments, from which `ResolvedRun::request` resolves the request's model.
    // Issue 518: so does the model a `latest` named, so the request and the arguments a follow-up reuses carry the concrete id, never the word.
    let model_named_latest = models::names_latest(args.model.as_deref(), &prefs);
    if matches!(
        chosen.source,
        ModelSource::Stage | ModelSource::Review | ModelSource::Continued
    ) || model_note.is_some()
        || model_named_latest
    {
        out.model = Some(chosen.model.id.clone());
    }
    out.input_wait = Some(minutes);
    out.goal = args.goal.or(run.goal);
    if args.stall_window_minutes.is_some() && out.goal == Some(false) {
        return Err(SettingsError::StallWindowGoalOff(
            if args.goal == Some(false) {
                "--goal off switches it off; drop --goal off"
            } else {
                "run.goal = false in config.toml switches it off; give --goal on or drop --stall-window-minutes"
            },
        ));
    }
    if args.command_grace_minutes.is_some() && out.goal == Some(false) {
        return Err(SettingsError::CommandGraceGoalOff(
            if args.goal == Some(false) {
                "--goal off switches it off; drop --goal off"
            } else {
                "run.goal = false in config.toml switches it off; give --goal on or drop --command-grace-minutes"
            },
        ));
    }
    out.research = args.research.or(research.enabled);
    // Issue 1304: `--session` of this start wins over `run.watch_session` of the file; with neither the run joins no session.
    if args.watch_session.is_none()
        && let Some(name) = run.watch_session.as_deref()
        && let Err(rule) = harness_protocol::session_watch::check_watch_session(name)
    {
        return Err(SettingsError::WatchSession(rule));
    }
    out.watch_session = args
        .watch_session
        .clone()
        .or_else(|| run.watch_session.clone());
    out.no_rules = args.no_rules || (args.rules.is_none() && run.rules == Some(false));
    out.no_skills = args.no_skills || (args.skills.is_none() && run.skills == Some(false));
    let layer = |flag: bool, file: bool| {
        if flag {
            Origin::Flag
        } else if file {
            Origin::File
        } else {
            Origin::Default
        }
    };
    let origins = vec![
        (
            Key::DefaultModel,
            match chosen.source {
                ModelSource::Flag => Origin::Flag,
                ModelSource::Env => Origin::Env(crate::envnames::answered_by(env, "HAMH_MODEL")),
                ModelSource::Config => Origin::File,
                ModelSource::BuiltIn
                | ModelSource::Given
                | ModelSource::Stage
                | ModelSource::Review
                | ModelSource::Continued => Origin::Default,
            },
        ),
        (
            Key::InputWaitMinutes,
            match wait_source {
                WaitSource::Flag => Origin::Flag,
                WaitSource::Env => {
                    Origin::Env(crate::envnames::answered_by(env, "HAMH_INPUT_WAIT"))
                }
                WaitSource::Config => Origin::File,
                WaitSource::Default => Origin::Default,
            },
        ),
        (Key::ReportTests, layer(false, cfg.report_tests.is_some())),
        (
            Key::RunReportCommandMinutes,
            layer(false, run.report_command_minutes.is_some()),
        ),
        (Key::RunGoal, layer(args.goal.is_some(), run.goal.is_some())),
        (
            Key::RunRules,
            layer(args.no_rules || args.rules.is_some(), run.rules.is_some()),
        ),
        (
            Key::RunSkills,
            layer(
                args.no_skills || args.skills.is_some(),
                run.skills.is_some(),
            ),
        ),
        (
            Key::ResearchEnabled,
            layer(args.research.is_some(), research.enabled.is_some()),
        ),
    ];
    let mut origins = origins;
    // `--stall-window-minutes` wins over `run.stall_window_minutes` of the file for this run, and `--command-grace-minutes` over
    // `run.command_grace_minutes` (issue 1234); the other limits are the file's.
    let goal_limits = GoalLimits {
        window_minutes: args.stall_window_minutes.or(run.stall_window_minutes),
        grace_minutes: args.command_grace_minutes.or(run.command_grace_minutes),
        ..GoalLimits::of(&run)
    };
    for (key, set) in [
        (Key::RunStallCalls, run.stall_calls.is_some()),
        (Key::RunStallMinCalls, run.stall_min_calls.is_some()),
        (Key::RunFinalMessage, run.final_message.is_some()),
        (Key::RunReviewRound, run.review_round.is_some()),
        (Key::RunStallNewCalls, run.stall_new_calls.is_some()),
        (Key::RunCargoNoDebugInfo, run.cargo_no_debug_info.is_some()),
        (
            Key::RunCargoNoIncremental,
            run.cargo_no_incremental.is_some(),
        ),
        (Key::RunExcludeTargetDir, run.exclude_target_dir.is_some()),
        (
            Key::RunOutsideCheckoutNote,
            run.outside_checkout_note.is_some(),
        ),
        (Key::RunPromptAsGoal, run.prompt_as_goal.is_some()),
        (Key::RunPromptHelp, run.prompt_help.is_some()),
        (Key::RunMaxInterrupts, run.max_interrupts.is_some()),
        (Key::RunMaxQuestions, run.max_questions.is_some()),
        (Key::RunMaxFreshSessions, run.max_fresh_sessions.is_some()),
        (Key::ResearchMaxFileMib, research.max_file_mib.is_some()),
        (
            Key::ResearchMaxUnpackedMib,
            research.max_unpacked_mib.is_some(),
        ),
        (Key::ResearchMaxRunMib, research.max_run_mib.is_some()),
    ] {
        origins.push((key, layer(false, set)));
    }
    origins.push((
        Key::RunStallWindowMinutes,
        layer(
            args.stall_window_minutes.is_some(),
            run.stall_window_minutes.is_some(),
        ),
    ));
    origins.push((
        Key::RunCommandGraceMinutes,
        layer(
            args.command_grace_minutes.is_some(),
            run.command_grace_minutes.is_some(),
        ),
    ));
    let compute = args.compute.or(run.compute);
    origins.push((
        Key::RunCompute,
        layer(args.compute.is_some(), run.compute.is_some()),
    ));
    // Issue 1165: `--container-signals` sets the list of this run and wins over `run.container_signals` of the file; the file stays as it is.
    let file_signals = match run.container_signals.as_deref() {
        Some(text) => Some(
            crate::container_signals::parse_setting(text)
                .map_err(SettingsError::ContainerSignals)?,
        ),
        None => None,
    };
    let container_signals = args.container_signals.clone().or(file_signals);
    origins.push((
        Key::RunContainerSignals,
        layer(
            args.container_signals.is_some(),
            run.container_signals.is_some(),
        ),
    ));
    let max_run_hours = args.max_run_hours.or(run.max_run_hours);
    origins.push((
        Key::RunMaxRunHours,
        layer(args.max_run_hours.is_some(), run.max_run_hours.is_some()),
    ));
    // Issue 1065: the stage's own default engine is the layer after `default_engine`.
    let (engine, engine_layer) = engines::resolve_with_preview(
        args.engine.as_deref(),
        cfg.default_engine.as_deref(),
        stage_engine,
        &preview,
    )?;
    out.engine = Some(engine.id.to_string());
    // Issue 16: `--context` of this run is checked against the run's engine and model now, before any request exists.
    if let Some(why) = args
        .context
        .as_ref()
        .and_then(|c| context_refusal(engine, chosen.model, c))
    {
        return Err(SettingsError::Context(why));
    }
    origins.push((
        Key::DefaultEngine,
        match engine_layer {
            engines::Layer::Flag => Origin::Flag,
            engines::Layer::File => Origin::File,
            engines::Layer::Stage | engines::Layer::Default => Origin::Default,
        },
    ));
    origins.push((
        Key::RunProviderSharing,
        layer(
            args.provider_sharing.is_some(),
            run.provider_sharing.is_some(),
        ),
    ));
    origins.push((
        Key::RunCopyEveryMinutes,
        layer(false, run.copy_every_minutes.is_some()),
    ));
    origins.push((
        Key::RunCopyEverySeconds,
        layer(false, run.copy_every_seconds.is_some()),
    ));
    origins.push((
        Key::RunDeliveryNote,
        layer(false, run.delivery_note.is_some()),
    ));
    origins.push((
        Key::RunRecoverAfterStop,
        layer(false, run.recover_after_stop.is_some()),
    ));
    origins.push((
        Key::RunRemoveEarlierRecords,
        layer(false, run.remove_earlier_records.is_some()),
    ));
    origins.push((
        Key::RunMemoryGuard,
        layer(false, run.memory_guard.is_some()),
    ));
    origins.push((
        Key::RunMemoryGuardFloorMib,
        layer(false, run.memory_guard_floor_mib.is_some()),
    ));
    origins.push((
        Key::RunMemoryGuardEveryMs,
        layer(false, run.memory_guard_every_ms.is_some()),
    ));
    origins.push((
        Key::RunIdleTimeoutRetries,
        layer(false, run.idle_timeout_retries.is_some()),
    ));
    origins.push((
        Key::RunContentFilterSwitch,
        layer(false, run.content_filter_switch.is_some()),
    ));
    origins.push((
        Key::RunContentFilterLowerEffort,
        layer(false, run.content_filter_lower_effort.is_some()),
    ));
    origins.push((
        Key::RunContentFilterOtherVendor,
        layer(false, run.content_filter_other_vendor.is_some()),
    ));
    origins.push((Key::RunPrIntoBase, layer(false, run.pr_into_base.is_some())));
    origins.push((
        Key::RunSecretRepair,
        layer(false, run.secret_repair.is_some()),
    ));
    // Issue 1176: `--keep-uploads` keeps the uploads of this run whatever the file says; without it the file's `run.keep_uploads` decides.
    origins.push((
        Key::RunKeepUploads,
        layer(args.keep_uploads, run.keep_uploads.is_some()),
    ));
    // Issue 773: `--test-account` or `--no-test-account` wins over `run.test_account` of the file for this run.
    origins.push((
        Key::RunTestAccount,
        layer(args.test_account.is_some(), run.test_account.is_some()),
    ));
    origins.push((
        Key::RunWatchSession,
        layer(args.watch_session.is_some(), run.watch_session.is_some()),
    ));
    origins.push((
        Key::RunDeliveryWorkflowFiles,
        layer(false, run.delivery_workflow_files.is_some()),
    ));
    // Issue 1354: `--check-wait` wins over `run.check_wait_minutes` of the file for this run.
    origins.push((
        Key::RunCheckWaitMinutes,
        layer(args.check_wait.is_some(), run.check_wait_minutes.is_some()),
    ));
    // Issue 1355: `--silence-minutes` wins over `run.silence_minutes` of the file for this run.
    origins.push((
        Key::RunSilenceMinutes,
        layer(
            args.silence_minutes.is_some(),
            run.silence_minutes.is_some(),
        ),
    ));
    // Issue 616: the command window is a key of the file only.
    origins.push((
        Key::RunCommandWindowMinutes,
        layer(false, run.command_window_minutes.is_some()),
    ));
    origins.sort_by_key(|(k, _)| *k);
    Ok(ResolvedRun {
        args: out,
        prefs,
        report_tests: cfg.report_tests,
        report_step_s: run
            .report_command_minutes
            .filter(|m| *m > 0)
            .map(|m| m * 60),
        goal_limits,
        review_round: run.review_round,
        compute,
        container_signals,
        max_run_s: max_run_hours.map(|h| h * 3600),
        // The seconds key, else the minutes key in seconds; a config never sets both (`config::COPY_INTERVAL_KEYS_CLASH`).
        snapshot_every_s: run
            .copy_every_seconds
            .or(run.copy_every_minutes.map(|m| m * 60))
            .filter(|s| *s != harness_protocol::direct::DEFAULT_SNAPSHOT_EVERY_S),
        // Only off is a choice the request carries; on is what the stage does by itself.
        delivery_note: run.delivery_note.filter(|on| !on),
        // Issue 1319: only on is a choice the request carries; off is what the stage does by itself.
        delivery_workflow_files: run.delivery_workflow_files.filter(|on| *on),
        // Issue 1355: the flag, else the key, in seconds; a set value is always sent, since the stage's value may be any.
        provider_silence_s: args.silence_minutes.or(run.silence_minutes).map(|m| m * 60),
        // Issue 616: the key in seconds; a set value is always sent, 0 too, since the stage's window may be any.
        command_window_s: run.command_window_minutes.map(|m| m * 60),
        // Issue 1354: the flag, else the key, in seconds, and only above 0 (0 is no hold, and never sent).
        check_wait_s: args
            .check_wait
            .or(run.check_wait_minutes)
            .filter(|m| *m > 0)
            .map(|m| m * 60),
        // The same: only off is carried.
        recover_after_stop: run.recover_after_stop.filter(|on| !on),
        // Issue 470: the same: only off is carried.
        secret_repair: run.secret_repair.filter(|on| !on),
        // The same: only off is carried.
        remove_earlier_records: run.remove_earlier_records.filter(|on| !on),
        provider_sharing,
        build: BuildOptions {
            cargo_no_debug_info: run.cargo_no_debug_info.filter(|on| !on),
            cargo_no_incremental: run.cargo_no_incremental.filter(|on| !on),
            exclude_target_dir: run.exclude_target_dir.filter(|on| !on),
        },
        // Only off is a choice the request carries for the switch; a number is carried when it is not the default, which is what
        // the stage does by itself.
        memory_guard: harness_protocol::direct::MemoryGuardOptions {
            enabled: run.memory_guard.filter(|on| !on),
            floor_mib: run
                .memory_guard_floor_mib
                .filter(|n| *n != harness_protocol::direct::DEFAULT_MEMORY_GUARD_FLOOR_MIB),
            interval_ms: run
                .memory_guard_every_ms
                .filter(|n| *n != harness_protocol::direct::DEFAULT_MEMORY_GUARD_INTERVAL_MS),
        },
        idle_timeout_retries: run
            .idle_timeout_retries
            .filter(|n| *n != harness_protocol::direct::DEFAULT_IDLE_TIMEOUT_RETRIES),
        content_filter_switch: run.content_filter_switch.filter(|on| !on),
        content_filter_lower_effort: run.content_filter_lower_effort.filter(|on| !on),
        content_filter_other_vendor: run.content_filter_other_vendor.filter(|on| !on),
        pr_into_base: run.pr_into_base.filter(|on| !on),
        keep_uploads: args.keep_uploads || run.keep_uploads == Some(true),
        // Issue 773: the switch, else the key; only an ask is carried.
        test_account: args.test_account.or(run.test_account) == Some(true),
        allowed_models,
        limits: RunLimits {
            interrupts: run.max_interrupts,
            questions: run.max_questions,
            fresh_sessions: run.max_fresh_sessions,
            research_file_bytes: research.max_file_mib.map(mib),
            research_unpacked_bytes: research.max_unpacked_mib.map(mib),
            research_run_bytes: research.max_run_mib.map(mib),
        },
        engine,
        model_named_latest,
        review_hint,
        model_note,
        model,
        origins,
    })
}

/// The stall limits, the allowance of calls that bring something new and the final-message switch of `[run]` in the file;
/// the window is `--stall-window-minutes` over the file's key when the flag is given, and the grace `--command-grace-minutes` (issue 1234).
/// Unset members stay unset: the request then leaves them out and the stage's own value applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GoalLimits {
    pub calls: Option<u32>,
    pub window_minutes: Option<u32>,
    pub min_calls: Option<u32>,
    pub grace_minutes: Option<u32>,
    pub final_message: Option<bool>,
    pub new_calls: Option<u32>,
    /// `run.outside_checkout_note`: whether the goal prompts carry the sentence about work outside the checkout.
    pub outside_note: Option<bool>,
    /// `run.prompt_as_goal`: only `false` is kept, and it rides as `promptAsGoal: false`: the engine then gets the fixed goal
    /// text. Unset and on leave the member out, so the request is the one an older client sends, and the worker makes the goal from the
    /// run's own first prompt.
    pub prompt_goal: Option<bool>,
}

impl GoalLimits {
    /// The limits the `[run]` table holds.
    pub fn of(run: &RunTable) -> Self {
        Self {
            calls: run.stall_calls,
            window_minutes: run.stall_window_minutes,
            min_calls: run.stall_min_calls,
            grace_minutes: run.command_grace_minutes,
            final_message: run.final_message,
            new_calls: run.stall_new_calls,
            outside_note: run.outside_checkout_note,
            prompt_goal: run.prompt_as_goal.filter(|on| !on),
        }
    }

    fn is_set(&self) -> bool {
        *self != Self::default()
    }
}

/// `request` with the user's stall limits laid into its `goal` member: minutes become seconds, a member the user did not set stays out, and
/// a run whose goal loop is switched off (`--goal off`, `run.goal = false`) carries none of them, since nothing would read them. Without a
/// limit the request is the one it was.
pub fn with_goal_limits(
    request: StartDirectRunRequest,
    limits: &GoalLimits,
) -> StartDirectRunRequest {
    let mut request = request;
    let enabled = request.goal.is_none_or(|g| g.enabled);
    if !limits.is_set() || !enabled {
        return request;
    }
    request.goal = Some(GoalOptions {
        enabled: true,
        round_calls: limits.calls,
        round_window_s: limits.window_minutes.map(|m| m * 60),
        round_min_calls: limits.min_calls,
        command_grace_s: limits.grace_minutes.map(|m| m * 60),
        final_message: limits.final_message,
        new_calls: limits.new_calls,
        outside_checkout_note: limits.outside_note,
        prompt_as_goal: limits.prompt_goal,
    });
    request
}

/// `request` with the user's `run.review_round`: `off` replaces the `review` member with the one that switches the round off (the user's
/// review file is then not sent, since nothing would read it); `auto` and no setting leave the member as the file made it, which is no member for a
/// user with no review file.
pub fn with_review_setting(
    request: StartDirectRunRequest,
    review_round: Option<ReviewMode>,
) -> StartDirectRunRequest {
    let mut request = request;
    if review_round == Some(ReviewMode::Off) {
        request.review = Some(ReviewOptions::off());
    }
    request
}

/// `request` with the machine kind of the run: `microvm` and `instances` become the `compute` member; `auto` and no setting leave it out, so
/// the request is byte for byte the one an older client sends and the stage's own policy decides.
pub fn with_compute_setting(
    request: StartDirectRunRequest,
    compute: Option<ComputeMode>,
) -> StartDirectRunRequest {
    with_compute_choice(request, compute, None)
}

/// `request` with the machine kind and the user's container signals: the `compute` member is sent for `microvm` and `instances`, and also
/// for `auto` when a list is set, because the stage must see the list. `auto` with no list leaves the member out.
pub fn with_compute_choice(
    request: StartDirectRunRequest,
    compute: Option<ComputeMode>,
    container_signals: Option<&[String]>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.compute = ComputeOptions::new(
        compute.unwrap_or(ComputeMode::Auto),
        container_signals.map(<[String]>::to_vec),
    );
    request
}

/// The engine settings of a start with `--context` of one run laid in (issue 16): `context.window_tokens` of `file` (the settings of the engine
/// file, `None` without one) set to the option's window, the member added when the file sets none, every other key kept. Without the option, and
/// for an engine whose key table has no `context.window_tokens` (such a start is refused first, by [`context_refusal`]), `file` as it is.
/// `rules_cmd::direct_inputs_for` calls this for every start, so the command line, `ham continue` and the composer send the same member.
pub fn with_run_context(
    file: Option<EngineConfig>,
    engine: &str,
    context: Option<&crate::command::RunContext>,
) -> Option<EngineConfig> {
    let Some(context) = context else {
        return file;
    };
    if !has_context_key(engine) {
        return file;
    }
    let value = match context.window {
        ContextWindow::Max => serde_json::Value::from("max"),
        ContextWindow::Tokens(n) => serde_json::Value::from(n.get()),
    };
    let mut config = file.unwrap_or_else(|| EngineConfig {
        engine: engine.to_string(),
        schema: harness_protocol::direct::ENGINE_CONFIG_SCHEMA,
        settings: serde_json::Map::new(),
    });
    match config.settings.get_mut("context") {
        Some(serde_json::Value::Object(table)) => {
            table.insert("window_tokens".to_string(), value);
        }
        _ => {
            config
                .settings
                .extend(crate::command::context_settings(value));
        }
    }
    Some(config)
}

/// Whether the key table of `engine` has `context.window_tokens` (the protocol's table decides; the default engine's has it).
fn has_context_key(engine: &str) -> bool {
    harness_protocol::direct::keys_for(engine)
        .is_some_and(|rows| rows.iter().any(|r| r.path == "context.window_tokens"))
}

/// Why a start with `--context` cannot go (issue 16), in one sentence, or `None` when it can: `engine` has no context window setting; the
/// option names a model that is not the run's `model`; or its number is above `model`'s context window, in the words of the stage's own
/// refusal (`context-window-exceeds-model`). [`resolve_run_settings`] and the composer's Submit call it before anything is sent.
pub fn context_refusal(
    engine: &Engine,
    model: &models::Model,
    context: &crate::command::RunContext,
) -> Option<String> {
    let word = context.word();
    if !has_context_key(engine.id) {
        return Some(engine.say(&format!(
            "{{engine}} has no context window setting, so a run on {{engine}} takes no --context {word}; drop --context or start the run on another engine"
        )));
    }
    if let Some(named) = &context.model {
        let t = named.trim();
        let same = model.id == t || model.alias.as_deref() == Some(t.to_ascii_lowercase().as_str());
        if !same {
            return Some(format!(
                "--context {word} names the model {named}, but this run's model is {} ({}); give --context <n|max>, or name the run's model before =",
                model.name, model.id
            ));
        }
    }
    match context.window {
        ContextWindow::Tokens(n) if n.get() > u64::from(model.context_tokens) => Some(format!(
            "--context {} exceeds the {}-token context window for {}.",
            crate::tables::group_digits(n.get()),
            crate::tables::group_digits(u64::from(model.context_tokens)),
            model.name
        )),
        _ => None,
    }
}

/// The model list a start on `engine` resolves its model in: the built-in list (the default engine's), except for an engine on its way that
/// `engine.preview` turned on, whose rows are its own (an engine that serves only some models has a list of its own). An engine of the table that has
/// no list of its own keeps the built-in one.
fn preview_models(engine: &Engine) -> &'static Models {
    if engine.state == engines::EngineState::Available {
        return models::builtin();
    }
    WireEngine::new(engine.id)
        .ok()
        .and_then(|e| models::builtin_catalog().for_engine(e))
        .unwrap_or_else(models::builtin)
}

/// `request` with the engine of the run: the `engine` member of the protocol names it when the run is on an engine other than the default,
/// and the member is left out for the default engine, so a run on it is byte for byte the request an older client sends (and a stage that predates
/// the member keeps taking it). The member is part of the request JSON, so it is part of the idempotency key: one prompt sent to two engines is two
/// starts. The ids of the table are engine names, and a test pins that every one is; an id that was not would panic here, never leave the member out and
/// start the run on the default engine.
pub fn with_engine_choice(
    request: StartDirectRunRequest,
    engine: &Engine,
) -> StartDirectRunRequest {
    let mut request = request;
    request.engine = if engine.is_default() {
        None
    } else {
        Some(WireEngine::named(engine.id))
    };
    request
}

/// `request` with the total time of the run: seconds in the `maxRunS` member, left out when neither the flag nor the file sets it, so the
/// request is byte for byte the one an older client sends and the stage's own limit applies.
pub fn with_max_run_setting(
    request: StartDirectRunRequest,
    max_run_s: Option<u32>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.max_run_s = max_run_s;
    request
}

/// `request` with the copy interval of the run: seconds in the `snapshotEveryS` member, left out when the file does not set
/// `run.copy_every_seconds` or `run.copy_every_minutes`, or sets the default, so the request is byte for byte the one an older client sends and the
/// stage's own default applies.
pub fn with_copy_interval_setting(
    request: StartDirectRunRequest,
    snapshot_every_s: Option<u32>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.snapshot_every_s = snapshot_every_s;
    request
}

/// `request` with the user's `run.delivery_note` setting: the block on how the run delivers is on by default, so only `false` is
/// sent (`deliveryNote: false`); on, or no setting, leaves the member out and the request as it was.
pub fn with_delivery_note_setting(
    request: StartDirectRunRequest,
    delivery_note: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.delivery_note = (delivery_note == Some(false)).then_some(false);
    request
}

/// `request` with the run's check hold (issue 1354): `checkWaitS`, in seconds, when `--check-wait` or `run.check_wait_minutes` set one above
/// 0; `None` leaves the member out, the run holds for no check result and the request is the one an older client sends.
pub fn with_check_wait_setting(
    request: StartDirectRunRequest,
    check_wait_s: Option<u32>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.check_wait_s = check_wait_s;
    request
}

/// `request` with the run's own silence limit (issue 1355): `providerSilenceS`, in seconds, when `--silence-minutes` or `run.silence_minutes`
/// set one; `None` leaves the member out, the run keeps the stage's value and the request is the one an older client sends.
pub fn with_silence_setting(
    request: StartDirectRunRequest,
    provider_silence_s: Option<u32>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.provider_silence_s = provider_silence_s;
    request
}

/// `request` with the run's own command window: `commandWindowS`, in seconds, when `run.command_window_minutes` set one; `None`
/// leaves the member out, the run keeps the stage's window and the request is the one an older client sends.
pub fn with_command_window_setting(
    request: StartDirectRunRequest,
    command_window_s: Option<u32>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.command_window_s = command_window_s;
    request
}

/// `request` with the user's `run.delivery_workflow_files` setting (issue 1319): a delivery to a repository refuses files under
/// `.github/workflows/` by default, so only `true` is sent (`deliveryWorkflowFiles: true`); off, or no setting, leaves the member out and the
/// request as it was.
pub fn with_delivery_workflow_files_setting(
    request: StartDirectRunRequest,
    on: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.delivery_workflow_files = (on == Some(true)).then_some(true);
    request
}

/// `request` with the user's `run.recover_after_stop` setting: reading a stopped session's storage back is on by default, so
/// only `false` is sent (`recoverAfterStop: false`); on, or no setting, leaves the member out and the request as it was.
pub fn with_recover_after_stop_setting(
    request: StartDirectRunRequest,
    recover_after_stop: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.recover_after_stop = (recover_after_stop == Some(false)).then_some(false);
    request
}

/// `request` with the user's `run.secret_repair` setting: the one repair attempt of a run its delivery gate refused for secret
/// findings alone is on by default, so only `false` is sent (`secretRepair: false`); on, or no setting, leaves the member out and the
/// request as it was.
pub fn with_secret_repair_setting(
    request: StartDirectRunRequest,
    secret_repair: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.secret_repair = (secret_repair == Some(false)).then_some(false);
    request
}

/// `request` with the user's `run.remove_earlier_records` setting: a follow-up of a run that reported done starts without that
/// run's lifecycle records by default, and so does a first request whose tree holds records only runs wrote.
/// So only `false` is sent (`removeEarlierRecords:
/// false`), in a first request as in a follow-up; on, or no setting, leaves the member out and the request as it was. A stage that
/// predates the member refuses a request that holds it (`Api::start_direct_run` names it).
pub fn with_remove_earlier_records_setting(
    request: StartDirectRunRequest,
    remove_earlier_records: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.remove_earlier_records = (remove_earlier_records == Some(false)).then_some(false);
    request
}

/// Whole MiB as bytes.
fn mib(n: u32) -> u64 {
    u64::from(n) * 1024 * 1024
}

/// `request` with the user's counts and research budgets: what is set becomes a member of `limits`; nothing set sends no `limits` member, so the
/// request is byte for byte the one an older client sends and the stage's own values apply.
pub fn with_limits_setting(
    request: StartDirectRunRequest,
    limits: &RunLimits,
) -> StartDirectRunRequest {
    let mut request = request;
    request.limits = (!limits.is_empty()).then_some(*limits);
    request
}

/// `request` with the user's agreement to AWS data review: `true` becomes the `providerSharing` member; off leaves it out, so the request is byte for byte the
/// one an older client sends.
pub fn with_provider_sharing_setting(
    request: StartDirectRunRequest,
    on: bool,
) -> StartDirectRunRequest {
    let mut request = request;
    request.provider_sharing = on.then_some(true);
    request
}

/// `request` with the user's build switches: a switch set to `false` becomes a member of `build`; `true` and unset are the default and
/// are left out, so a request that keeps the defaults has no `build` member and is byte for byte the one an older client sends.
pub fn with_build_settings(
    request: StartDirectRunRequest,
    build: &BuildOptions,
) -> StartDirectRunRequest {
    let mut request = request;
    request.build = (!build.is_empty()).then_some(*build);
    request
}

/// `request` with the user's `run.content_filter_lower_effort` (issue 1198): the one more try at `high` after a content filter at `xhigh`
/// or `max` is on by default, so only `false` is sent (`contentFilterLowerEffort: false`); on, or no setting, leaves the member out.
pub fn with_content_filter_lower_effort_setting(
    request: StartDirectRunRequest,
    on: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.content_filter_lower_effort = (on == Some(false)).then_some(false);
    request
}

/// `request` with the user's `run.content_filter_other_vendor`: the step to the next vendor's model after a content filter blocked
/// every model of the vendor the run was on is on by default, so only `false` is sent (`contentFilterOtherVendor: false`); on, or no setting,
/// leaves the member out and the request as it was.
pub fn with_content_filter_other_vendor_setting(
    request: StartDirectRunRequest,
    on: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.content_filter_other_vendor = (on == Some(false)).then_some(false);
    request
}

/// `request` with the user's `run.content_filter_switch` (issue 1151): the move to the same vendor's next model after a content filter is
/// on by default, so only `false` is sent (`contentFilterSwitch: false`); on, or no setting, leaves the member out and the request as it was.
pub fn with_content_filter_switch_setting(
    request: StartDirectRunRequest,
    on: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.content_filter_switch = (on == Some(false)).then_some(false);
    request
}

/// `request` with the user's `run.pr_into_base` (issue 1114): a pull request aimed at the branch the run started from is the default, so only
/// `false` is sent (`prIntoBase: false`); on, or no setting, leaves the member out and the request as it was.
pub fn with_pr_into_base_setting(
    request: StartDirectRunRequest,
    on: Option<bool>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.pr_into_base = (on == Some(false)).then_some(false);
    request
}

/// `request` with the user's choice to keep the uploaded files (issue 1176: `--keep-uploads`, or `run.keep_uploads = true`): only `true` is
/// sent (`keepUploads: true`); off leaves the member as the request built it, so the switch of one run is never taken back here.
pub fn with_keep_uploads_setting(
    request: StartDirectRunRequest,
    keep: bool,
) -> StartDirectRunRequest {
    let mut request = request;
    if keep {
        request.keep_uploads = Some(true);
    }
    request
}

/// `request` with the user's ask for the stage's test-account access:
/// only `true` is sent (`testAccount: true`); no ask sends no member, so the request is the one an older client sends.
pub fn with_test_account_setting(
    request: StartDirectRunRequest,
    ask: bool,
) -> StartDirectRunRequest {
    let mut request = request;
    request.test_account = ask.then_some(true);
    request
}

/// `request` with the user's resumes after the engine's own idle timeout (issues 1130 and 1138): the `idleTimeoutRetries` member for a count
/// other than the default; a request that keeps the default has no member and is byte for byte the one an older client sends.
pub fn with_idle_timeout_retries_setting(
    request: StartDirectRunRequest,
    retries: Option<u32>,
) -> StartDirectRunRequest {
    let mut request = request;
    request.idle_timeout_retries = retries;
    request
}

/// `request` with the user's settings of the worker's memory guard: what the user set becomes a member of `memoryGuard`; a
/// request that keeps the defaults has no `memoryGuard` member and is byte for byte the one an older client sends.
pub fn with_memory_guard_settings(
    request: StartDirectRunRequest,
    memory_guard: &harness_protocol::direct::MemoryGuardOptions,
) -> StartDirectRunRequest {
    let mut request = request;
    request.memory_guard = (!memory_guard.is_empty()).then_some(*memory_guard);
    request
}

/// What a resend of a start with the same `HAMH_IDEMPOTENCY_NONCE` does (issue 1370): the stage answers the same key with the run it made.
const RESEND_RETURNS: &str =
    "if the stage made the run, it returns that run and starts no second one";

/// The sentence of `ham --help` (the row of `HAMH_IDEMPOTENCY_NONCE`) and of the user guide that a resend is safe (issue 1370).
pub fn resend_safe_sentence() -> String {
    format!(
        "Resending a start that got no clear answer with the same value is safe: {RESEND_RETURNS}."
    )
}

/// The limit of [`resend_safe_sentence`] (issue 1370): the starts of [`unrepeatable_flag`], which get another key with the same value.
pub const RESEND_LIMIT: &str = "A start with --every without --start-at, or with --ref, is another request each time it is sent, and ham cannot tell an --every start's first time apart, so for any start with --every or --ref look for the run with ham runs instead.";

/// The line on standard error after a start whose every try ended in an answer the client retries (HTTP 429 or 5xx, a dropped
/// connection, a timeout), so the stage may have made the run (issue 1370): `nonce` is the value this start used, set or random. It
/// carries neither the prompt nor a credential.
pub fn uncertain_start_line(nonce: &str) -> String {
    uncertain_start_line_pinned(nonce, None)
}

/// [`uncertain_start_line`] that also names `pins` ([`ResolvedRun::resend_pins`]), the flags that make another `ham` resolve the same
/// model and engine, so the resend sends the same request.
pub fn uncertain_start_line_pinned(nonce: &str, pins: Option<&str>) -> String {
    let with = match pins {
        Some(p) => format!(" and `{p}` on its line"),
        None => String::new(),
    };
    format!(
        "ham: the stage may have made this run; resend the same start with HAMH_IDEMPOTENCY_NONCE={nonce} set{with}: {RESEND_RETURNS}. ham runs lists your runs."
    )
}

/// The flag of a start that builds another request each time it is sent, so the same `HAMH_IDEMPOTENCY_NONCE` gives another key (issue
/// 1370): `--every` (its first time comes from the clock when no `--start-at` names it, and the parse keeps no trace of which) and `--ref`
/// (the earlier runs of the ticket ride in the request, and the run list then holds the run the first start made). `None` for any other
/// start.
pub fn unrepeatable_flag(args: &crate::command::DirectArgs) -> Option<&'static str> {
    if args.schedule.is_some() {
        Some("--every")
    } else if args.ticket.is_some() {
        Some("--ref")
    } else {
        None
    }
}

/// [`uncertain_start_line`] for a start of [`unrepeatable_flag`]: no value is offered, because the resend would be another request.
pub fn uncertain_unrepeatable_line(flag: &str) -> String {
    format!(
        "ham: the stage may have made this run; a start with {flag} is another request each time it is sent, so look for the run with ham runs before you start it again."
    )
}

/// SHA-256 hex over the request JSON and a per-launch nonce: a retry of one launch reuses it, a new launch or an edited rule does
/// not.
pub fn direct_idempotency_key(req: &StartDirectRunRequest, nonce: &str) -> String {
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(req).unwrap_or_default());
    h.update([0u8]);
    h.update(nonce.as_bytes());
    hex(&h.finalize())
}

/// [`direct_idempotency_key`] for a start on one of several backends: the alias is part of the input, so the same request and nonce sent
/// to two backends are two starts, and a retry to the same backend sends the same key. `None` (a client with one backend) gives the key of
/// before.
pub fn direct_idempotency_key_on(
    req: &StartDirectRunRequest,
    nonce: &str,
    backend: Option<&str>,
) -> String {
    let Some(alias) = backend else {
        return direct_idempotency_key(req, nonce);
    };
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(req).unwrap_or_default());
    h.update([0u8]);
    h.update(nonce.as_bytes());
    h.update([0u8]);
    h.update(b"backend:");
    h.update(alias.as_bytes());
    hex(&h.finalize())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(HEX[usize::from(b >> 4)]));
        s.push(char::from(HEX[usize::from(b & 15)]));
    }
    s
}

/// `request` with the user's `report_tests` setting: the clean-checkout test report is on by default, so only `false` is sent
/// (`reportTests: false`); on, or no setting, leaves the member out and the request as it was.
pub fn with_report_setting(
    request: harness_protocol::api::v1::StartDirectRunRequest,
    report_tests: Option<bool>,
) -> harness_protocol::api::v1::StartDirectRunRequest {
    let mut request = request;
    request.report_tests = (report_tests == Some(false)).then_some(false);
    request
}
