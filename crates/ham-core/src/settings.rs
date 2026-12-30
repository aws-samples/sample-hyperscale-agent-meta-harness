//! The registry of the client's settings: one [`Row`] for each key of `config.toml`, plus a reference entry for the engine-owned window. The reader (`config::read_config`), `ham config`, the
//! run-settings resolver (`request::resolve_run_settings`) and the reference table (`ham config docs`, the user guide) take their facts from
//! these rows; no list of keys is written anywhere else. A key is a variant of [`Key`], so a `match` on it that misses a variant does not
//! compile and no catch-all arm can send an unnamed key to another key's field.
//!
//! The five rows at the end
//! are the limits of the brake that ends a run which polls and changes nothing, the grace of a running command and the
//! switch of the last turn for a final message; they ride in the request's `goal` member. The row after them is
//! read by `ham rules init` and rides in no request: it picks which of the three texts of the lifecycle contract becomes the rule `10-lifecycle.md`.
//! The row after them is the switch of the review round; it rides in the request's `review` member, which also carries the
//! body of the user's `review.md`. The row after it picks the kind of machine the session runs on; it rides in the request's `compute`
//! member, which `auto` (the default) leaves out. The next row (`run.stall_new_calls`, protocol 1.46.0) is the allowance of tool calls that bring something new,
//! which the brake of the first five rows does not count; it rides in the request's `goal` member, and 0 counts every call. The last four rows
//! are switches that turn off a default of the
//! session; each is on unless the file says `false`, which is the only value that reaches a request (the first three in the `build` member, the last in the `goal` member).
//!
//! The last row (`ui.mascot_motion`) is the switch of the smoke that moves under the mascot's feet in the title band and in the empty Runs list; it is on unless the file says `false`, and
//! it rides in no request.
//!
//! The row `run.delivery_note` is the switch of the block the harness writes before the first prompt of every session on how the run delivers. It is on unless the
//! file says `false`, which is the only value that reaches a request (the `deliveryNote` member).
//!
//! The row `run.delivery_workflow_files` (issue 1319, the last row) lets a delivery to a repository take files under `.github/workflows/`. It is off unless the file
//! says `true`, which is the only value that reaches a request (the `deliveryWorkflowFiles` member); the stage setting `HAMH_DELIVERY_WORKFLOW_FILES` turns the same
//! thing on for every run of a backend.
//!
//! The row `run.recover_after_stop` is the switch of reading a stopped session's storage back before the next session starts, and of acting on the worker's notice
//! that its session is being ended. It is on unless the file says `false`, which is the only value that reaches a request (the `recoverAfterStop` member).
//!
//! The row `run.remove_earlier_records` is the switch of taking the lifecycle records of the run a follow-up continues out of the work tree before the first prompt.
//! In a follow-up the key can only keep the records: whether they go is the service's decision, from how the earlier run ended.
//!
//! The row `run.prompt_as_goal` is the switch of the goal text: on, the worker makes the engine's goal from the run's own first prompt. It is on unless the
//! file says `false`, which is the only value that reaches a request (`promptAsGoal` in the `goal` member); the engine then gets the fixed goal text, the goal
//! quotes none of the user's later messages and a message whose first word is Stop does not end the goal loop (issues 1155 and 1163).
//!
//! The row `run.prompt_help` is the switch of prompt help: on, the New run form of the terminal app asks the helper model for a clearer wording of the
//! prompt when it is sent and shows it beside the typed text. It is on unless the file says `false`. It adds nothing to a request and the command line reads it
//! nowhere (`config::prompt_help_on` is its one reader).
//!
//! The rows `run.memory_guard`, `run.memory_guard_floor_mib` and `run.memory_guard_every_ms` are the settings of the worker's memory guard,
//! which ends the engine's command that holds the most memory when the session machine runs low. The guard is on unless the file says `false`. The bounds
//! of the two numbers are the protocol's, and they are the floors and the intervals that the guard was measured with. What the user set reaches a request
//! in the `memoryGuard` member: the switch only as `false`, a number only when it is not the default.
//!
//! The row `run.idle_timeout_retries` (issues 1130 and 1138) is the count of resumes on the chosen route after the engine's own idle timeout
//! before the service moves the run to the next route. Its bounds and default are the protocol's; a count other than the default reaches a
//! request as `idleTimeoutRetries`.
//!
//! The row `run.content_filter_switch` (issue 1151) is the switch of the move to another model of the same vendor after the model provider's
//! content filter blocked a response. It is on unless the file says `false`, which is the only value that reaches a request (the
//! `contentFilterSwitch` member).
//!
//! The row `run.content_filter_other_vendor` is the switch of the step to the next vendor's model after the model provider's content
//! filter blocked the run's model and every other model of its vendor that the run may use (the model list names it: GPT-6.2 Sol for Claude Opus 5.5
//! and Claude Sonnet 5.5). It is on unless the file says `false`, which is the only value that reaches a request (the `contentFilterOtherVendor`
//! member). `run.content_filter_switch = false` ends the run at the first block, so it turns both moves off.
//!
//! The row `run.content_filter_lower_effort` (issue 1198) is the switch of the one more try on the same model at the reasoning effort `high`
//! after the model provider's content filter blocked a response at `xhigh` or `max`. It is on unless the file says `false`, which is the
//! only value that reaches a request (the `contentFilterLowerEffort` member).
//!
//! The row `run.secret_repair` is the switch of the one repair attempt the harness starts itself when its delivery gate refused a run for
//! secret findings alone. It is on unless the file says `false`, which is the only value that reaches a request (the `secretRepair` member).
//!
//! The row `run.pr_into_base` (issue 1114) is the switch of where the pull request of a run that started from another branch than `main`
//! points. It is on (the pull request targets that branch) unless the file says `false`, which is the only value that reaches a request (the
//! `prIntoBase` member).
//!
//! The row `run.wait_for_stage_update` is the switch of the wait in the stage's queue: on, a start sent while a deploy holds the
//! stage asks to wait (the query word `duringUpdate=wait`), and the stage starts the run after the update; off, the start is refused
//! there, as before. It adds no member to a request.
//!
//! The row `run.keep_uploads` (issue 1176) keeps the files `--attach` uploaded for every run after the run ends. It is off unless the file says
//! `true`, which reaches a request as `keepUploads: true`, the member `--keep-uploads` sends for one run; the switch still keeps them for one run
//! while the key is off.
//!
//! The row `ui.signed_links` (issue 1236) is the switch of the signed query of the zip's download link in `ham pull`, `ham pull --json` and
//! `ham watch` outside the dashboard. It is on (the whole link, as before) unless the file says `false`; `HAMH_NO_SIGNED_LINKS` turns it off
//! whatever the file says. It adds no member to a request, and `ham link` prints the whole link either way.
//!
//! The row `run.runway_ask_hours` (issue 1264) is the threshold of the ask for new work: when the runway `ham runs` shows is below that many
//! hours, it prints one more line on standard error that says what to type to queue more work (`runwayAsk` in `--json`). Whole hours from 0
//! to the longest time one run may be given, 24 by default; 0 switches the ask off. It adds no member to a request; `ham runs` is its one reader.
//! The row `run.allowed_models` (issue 1281) is the run's approved model list: ids or aliases of the model list separated by commas, each stored as its
//! full id. It reaches a request as `allowedModels`; nothing set sends no member, and a start whose model is off the list is refused before it is sent.
//! The row `run.same_ticket` says what a start that names a ticket (`--ref`) does while a run of the same ticket is active:
//! `warn` (the default) starts and says so on standard error, `refuse` starts nothing, `allow` says nothing. `ham` reads it before such a
//! start; it adds no member to a request.
//! The row `run.watch_session` (issue 1304) names the watch session every run the client starts joins at acceptance: a start, `ham continue`
//! and a follow-up of the terminal app send it as `watchSession` (protocol 1.82.0) unless `--session` names another; unset sends no member.
//! The row `ui.keyboard_enhancement` is the switch of the question the terminal app asks the terminal at start: on,
//! a terminal that reports support for the keyboard enhancement flags gets flag 1 pushed for the session (`tui::session`); `false` asks
//! nothing. It is on unless the file says `false`, applies at the next start and rides in no request.
//! The row `run.dox` picks the DOX starter `ham rules init` installs in the skill `lifecycle-delivery`: `off`, `on` (the
//! default) or `hard`; it is read by `ham rules init` and by `ham lifecycle init` (which copies the shipped lint into a repository only with `hard`)
//! and rides in no request.
//! The row `ui.new_run_layout` is how the New run screen of the terminal app opens: `prompt` (the default) shows the
//! prompt box with one line that names the engine, the model and the target, and Tab shows every field; `form` shows every field at once, as
//! before. It applies at the next opening of the screen and rides in no request.
//!
//! The first nine rows are the keys of v4.02, with the names, types, ranges, environment variables and spellings they always had. The
//! six after them (`run.goal`, `run.rules`, `run.skills`, `research.enabled`, `ui.notify`, `ui.bell`) and the ones added later (`ui.mascot`,
//! `run.report_command_minutes`) live in the tables `[run]`,
//! `[research]` and `[ui]`; a file that holds one also holds `configVersion = 1`, which `ham` writes with the first of them. A row
//! exists only together with a reader that consumes it (rule R-consumer): every row here is read by a start of a run, by the terminal
//! app or, for `run.lifecycle_flow`, by `ham rules init`. The keys of the engine file and the keys that wait for a backend are added with their readers.
//!
//! The row `run.check_wait_minutes` (issue 1354, the 76th, after `run.silence_minutes`) is the minutes a run waits at its last seal for one
//! check result from its owner, sent as `checkWaitS` in seconds; unset and 0 hold for none and send no member, and `--check-wait` wins over
//! it for one run.
//!
//! The row `engine.preview` lists the engines on their way that a person may choose
//! before they are generally available; unset turns none on. It adds no member to a request: the client decides with it which engines it offers
//! (`crate::engines::available_with`).
//!
//! The rows `risk.gate_min_cases` and `risk.gate_min_agreement_percent`
//! are the activation gate of `ham risk calibration`: a stated minimum of runs with a recorded risk decision (1 to
//! `harness_protocol::risk_decision::MAX_CALIBRATION_RUNS`) and of agreement in whole percent (0 to 100). Neither has a default; the gate
//! is one line of the report, `not set` until both are set, and it enforces nothing. They add no member to a request; `crate::risk_decision`
//! is their one reader.
//!
//! The row `run.command_window_minutes` follows the keyboard flags, the 81st: the run's own command window of the stall rule, sent as
//! `commandWindowS` in seconds; unset sends no member.
//!
//! The row `run.test_account` asks, for every run the client starts, for the stage's test-account access; only `true`
//! reaches a request (the `testAccount` member, protocol 1.90.0), and `--test-account` or `--no-test-account` wins over it for one run.
//!
//! The row `run.watch_no_progress_after_minutes` (issue 1350, the 83rd) is the threshold of the `no_progress` transitions of a session
//! watch; it rides in no request.
//!
//! The row `api_endpoint_lookup_wait_seconds` (issue 1459, the 85th row) is a top-level key of the Connection group: the seconds a line command
//! keeps trying a call that is safe to repeat while every try fails its lookup of the stage address, counted from the first try; 120 by default,
//! 0 to 3,600, and 0 keeps the five tries of before. The terminal app keeps the five tries whatever the file says. It has no flag and no
//! environment variable, rides in no request, and `config::api_endpoint_lookup_wait` is its one reader.
//!
//! The row `tags.meaning_search` is the switch of the search by meaning in the
//! tag explorer: on, the explorer reads the owner's tag synonyms when it opens and on `r`, and its find line matches a tag by its synonyms too;
//! `false` reads none and matches the tag text only. It is on unless the file says `false` and rides in no request (`config::meaning_search_on`
//! is its one reader).
//!
//! The row `run.report_after_delivery` (issue 1527, after `run.keep_uploads`) has a run delivered before its clean-checkout test report runs. It is
//! on by default and rides in no request: `config::report_after_delivery` gives `ham` the switch of the query word `reportAfter=1` of a start.
//!
//! The row `ui.failed_output_lines` (issue 1475, before `ui.decisions_days`) is the count of the last lines of each failed step that `ham pull`
//! and `ham watch` print under the Tests line; it rides in no request (`config::failed_output_lines` is its one reader).
//!
//! The row `ui.decisions_days` (issue 1542, the last row) is how many days after its end a run's open decisions stay in the list of
//! `ham decisions`; it rides in no request (`config::decisions_days` is its one reader).
//!
//! The row `aws_env_credentials` (issue 1472, the 37th, after `customerContent`) says whether a complete pair of `AWS_*` environment credentials
//! signs in place of a named profile: `when_no_profile` (the default) or `first`; `HAMH_AWS_ENV_CREDENTIALS` wins over the file. It rides in no
//! request; the signer of `ham` reads it.
//!
//! The module names no engine: the rows of an engine's settings are not client keys.

use crate::config::{
    AwsEnvCredentials, Config, DoxMode, EngineTable, LifecycleFlow, MascotMode, MouseMode,
    NewRunLayout, ResearchTable, RiskTable, RunTable, TagsTable, UiTable,
};
use crate::ticket::SameTicket;
use harness_protocol::direct::ComputeMode;
/// A mebibyte: the unit of the three research budget keys.
const MIB: u64 = 1024 * 1024;
use harness_protocol::direct::{
    DENIED, GOAL_COMMAND_GRACE_S, GOAL_FINAL_MESSAGE, GOAL_NEW_CALLS, GOAL_ROUND_CALLS,
    GOAL_ROUND_MIN_CALLS, GOAL_ROUND_WINDOW_S, ReviewMode,
};
use harness_protocol::direct::{
    LIMIT_FRESH_SESSIONS, LIMIT_INTERRUPTS, LIMIT_QUESTIONS, LIMIT_RESEARCH_FILE_BYTES,
    LIMIT_RESEARCH_RUN_BYTES, LIMIT_RESEARCH_UNPACKED_BYTES,
};

/// The `configVersion` this build writes and understands. A file with a higher number was written by a newer `ham`.
pub const CONFIG_VERSION: u32 = 1;

/// The largest `config.toml` the reader looks at.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;

/// The deepest nesting of arrays and inline tables the reader parses. The `toml` crate stops at 80 levels, but a level costs several
/// kilobytes of stack in an unoptimized build, so the reader refuses a deeper value before it parses. No key of the file needs more than 2.
pub const MAX_NESTING: usize = 16;

/// One setting of the client. The variants follow the registry order, which is the order of [`ROWS`] and of `config::KEYS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    ApiEndpoint,
    Region,
    AwsProfile,
    DefaultRepo,
    DownloadDir,
    DefaultModel,
    InputWaitMinutes,
    Mouse,
    ReportTests,
    RunGoal,
    RunRules,
    RunSkills,
    ResearchEnabled,
    UiNotify,
    UiBell,
    UiMascot,
    RunReportCommandMinutes,
    RunStallCalls,
    RunStallWindowMinutes,
    RunStallMinCalls,
    RunCommandGraceMinutes,
    RunFinalMessage,
    RunLifecycleFlow,
    RunReviewRound,
    RunCompute,
    RunStallNewCalls,
    RunCargoNoDebugInfo,
    RunCargoNoIncremental,
    RunExcludeTargetDir,
    RunOutsideCheckoutNote,
    UiDeprecationNotices,
    UiMascotMotion,
    RunMaxRunHours,
    RunProviderSharing,
    DefaultBackend,
    CustomerContent,
    AwsEnvCredentials,
    UiCopyLimitKib,
    RunMaxInterrupts,
    RunMaxQuestions,
    RunMaxFreshSessions,
    ResearchMaxFileMib,
    ResearchMaxUnpackedMib,
    ResearchMaxRunMib,
    RunContainerSignals,
    DefaultEngine,
    UpdateSource,
    RunCopyEveryMinutes,
    RunCopyEverySeconds,
    RunDeliveryNote,
    RunRecoverAfterStop,
    UiUpdateNotice,
    RunRemoveEarlierRecords,
    RunPromptAsGoal,
    RunPromptHelp,
    RunMemoryGuard,
    RunMemoryGuardFloorMib,
    RunMemoryGuardEveryMs,
    RunIdleTimeoutRetries,
    RunContentFilterSwitch,
    RunContentFilterLowerEffort,
    RunContentFilterOtherVendor,
    RunPrIntoBase,
    RunWaitForStageUpdate,
    RunKeepUploads,
    RunReportAfterDelivery,
    RunSecretRepair,
    UiNewRunLayout,
    UiSignedLinks,
    RunRunwayAskHours,
    RunSameTicket,
    RunWatchSession,
    RunAllowedModels,
    RunDeliveryWorkflowFiles,
    RunSilenceMinutes,
    RunCheckWaitMinutes,
    EnginePreview,
    RiskGateMinCases,
    RiskGateMinAgreementPercent,
    UiKeyboardEnhancement,
    RunCommandWindowMinutes,
    RunTestAccount,
    RunWatchNoProgressAfterMinutes,
    RunDox,
    ApiEndpointLookupWaitSeconds,
    TagsMeaningSearch,
    UiFailedOutputLines,
    UiDecisionsDays,
}

/// The table `[ui]` of `cfg`, made when it is absent.
fn ui(cfg: &mut Config) -> &mut UiTable {
    cfg.ui.get_or_insert_with(UiTable::default)
}

/// The `[run]` table of the file, made when it is not there.
fn run_of(cfg: &mut Config) -> &mut RunTable {
    cfg.run.get_or_insert_with(RunTable::default)
}

impl Key {
    /// Every key, in registry order.
    pub const ALL: [Key; 88] = [
        Key::ApiEndpoint,
        Key::Region,
        Key::AwsProfile,
        Key::DefaultRepo,
        Key::DownloadDir,
        Key::DefaultModel,
        Key::InputWaitMinutes,
        Key::Mouse,
        Key::ReportTests,
        Key::RunGoal,
        Key::RunRules,
        Key::RunSkills,
        Key::ResearchEnabled,
        Key::UiNotify,
        Key::UiBell,
        Key::UiMascot,
        Key::RunReportCommandMinutes,
        Key::RunStallCalls,
        Key::RunStallWindowMinutes,
        Key::RunStallMinCalls,
        Key::RunCommandGraceMinutes,
        Key::RunFinalMessage,
        Key::RunLifecycleFlow,
        Key::RunReviewRound,
        Key::RunCompute,
        Key::RunStallNewCalls,
        Key::RunCargoNoDebugInfo,
        Key::RunCargoNoIncremental,
        Key::RunExcludeTargetDir,
        Key::RunOutsideCheckoutNote,
        Key::UiDeprecationNotices,
        Key::UiMascotMotion,
        Key::RunMaxRunHours,
        Key::RunProviderSharing,
        Key::DefaultBackend,
        Key::CustomerContent,
        Key::AwsEnvCredentials,
        Key::UiCopyLimitKib,
        Key::RunMaxInterrupts,
        Key::RunMaxQuestions,
        Key::RunMaxFreshSessions,
        Key::ResearchMaxFileMib,
        Key::ResearchMaxUnpackedMib,
        Key::ResearchMaxRunMib,
        Key::RunContainerSignals,
        Key::DefaultEngine,
        Key::UpdateSource,
        Key::RunCopyEveryMinutes,
        Key::RunCopyEverySeconds,
        Key::RunDeliveryNote,
        Key::RunRecoverAfterStop,
        Key::UiUpdateNotice,
        Key::RunRemoveEarlierRecords,
        Key::RunPromptAsGoal,
        Key::RunPromptHelp,
        Key::RunMemoryGuard,
        Key::RunMemoryGuardFloorMib,
        Key::RunMemoryGuardEveryMs,
        Key::RunIdleTimeoutRetries,
        Key::RunContentFilterSwitch,
        Key::RunContentFilterLowerEffort,
        Key::RunContentFilterOtherVendor,
        Key::RunPrIntoBase,
        Key::RunWaitForStageUpdate,
        Key::RunKeepUploads,
        Key::RunReportAfterDelivery,
        Key::RunSecretRepair,
        Key::UiNewRunLayout,
        Key::UiSignedLinks,
        Key::RunRunwayAskHours,
        Key::RunSameTicket,
        Key::RunWatchSession,
        Key::RunAllowedModels,
        Key::RunDeliveryWorkflowFiles,
        Key::RunSilenceMinutes,
        Key::RunCheckWaitMinutes,
        Key::EnginePreview,
        Key::RiskGateMinCases,
        Key::RiskGateMinAgreementPercent,
        Key::UiKeyboardEnhancement,
        Key::RunCommandWindowMinutes,
        Key::RunTestAccount,
        Key::RunWatchNoProgressAfterMinutes,
        Key::RunDox,
        Key::ApiEndpointLookupWaitSeconds,
        Key::TagsMeaningSearch,
        Key::UiFailedOutputLines,
        Key::UiDecisionsDays,
    ];

    /// The row of this key.
    pub fn row(self) -> &'static Row {
        &ROWS[self as usize]
    }

    /// The key a name stands for: the name in the file (`apiEndpoint`, `run.goal`) or the name `ham config` prints (`api_endpoint`).
    pub fn lookup(name: &str) -> Option<Key> {
        ROWS.iter()
            .find(|r| r.name == name || r.file_name_is(name))
            .map(|r| r.key)
    }

    /// The slot of this key in `cfg`. A key of a table creates the table on the way; callers that only read use a copy.
    pub(crate) fn slot(self, cfg: &mut Config) -> Slot<'_> {
        match self {
            Key::ApiEndpoint => Slot::Text(&mut cfg.api_endpoint),
            Key::Region => Slot::Text(&mut cfg.region),
            Key::AwsProfile => Slot::Text(&mut cfg.aws_profile),
            Key::DefaultRepo => Slot::Text(&mut cfg.default_repo),
            Key::DownloadDir => Slot::Text(&mut cfg.download_dir),
            Key::DefaultModel => Slot::Text(&mut cfg.default_model),
            Key::InputWaitMinutes => Slot::Minutes(&mut cfg.input_wait_minutes),
            Key::Mouse => Slot::Mouse(&mut cfg.mouse),
            Key::ReportTests => Slot::Bool(&mut cfg.report_tests),
            Key::RunGoal => Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).goal),
            Key::RunRules => Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).rules),
            Key::RunSkills => Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).skills),
            Key::ResearchEnabled => Slot::Bool(
                &mut cfg
                    .research
                    .get_or_insert_with(ResearchTable::default)
                    .enabled,
            ),
            Key::UiNotify => Slot::Bool(&mut ui(cfg).notify),
            Key::UiBell => Slot::Bool(&mut ui(cfg).bell),
            Key::UiMascot => Slot::Mascot(&mut ui(cfg).mascot),
            Key::RunReportCommandMinutes => Slot::Minutes(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .report_command_minutes,
            ),
            Key::RunStallCalls => {
                Slot::Number(&mut cfg.run.get_or_insert_with(RunTable::default).stall_calls)
            }
            Key::RunStallWindowMinutes => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .stall_window_minutes,
            ),
            Key::RunStallMinCalls => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .stall_min_calls,
            ),
            Key::RunCommandGraceMinutes => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .command_grace_minutes,
            ),
            Key::RunFinalMessage => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).final_message)
            }
            Key::RunLifecycleFlow => {
                Slot::Flow(&mut cfg.run.get_or_insert_with(RunTable::default).lifecycle_flow)
            }
            Key::RunDox => Slot::Dox(&mut cfg.run.get_or_insert_with(RunTable::default).dox),
            Key::ApiEndpointLookupWaitSeconds => {
                Slot::Number(&mut cfg.api_endpoint_lookup_wait_seconds)
            }
            Key::RunReviewRound => {
                Slot::Review(&mut cfg.run.get_or_insert_with(RunTable::default).review_round)
            }
            Key::RunStallNewCalls => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .stall_new_calls,
            ),
            Key::RunCompute => {
                Slot::Compute(&mut cfg.run.get_or_insert_with(RunTable::default).compute)
            }
            Key::RunCargoNoDebugInfo => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .cargo_no_debug_info,
            ),
            Key::RunCargoNoIncremental => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .cargo_no_incremental,
            ),
            Key::RunExcludeTargetDir => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .exclude_target_dir,
            ),
            Key::RunOutsideCheckoutNote => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .outside_checkout_note,
            ),
            Key::UiDeprecationNotices => Slot::Bool(&mut ui(cfg).deprecation_notices),
            Key::UiMascotMotion => Slot::Bool(&mut ui(cfg).mascot_motion),
            Key::UiKeyboardEnhancement => Slot::Bool(&mut ui(cfg).keyboard_enhancement),
            Key::UiNewRunLayout => Slot::NewRunLayout(&mut ui(cfg).new_run_layout),
            Key::RunMaxRunHours => {
                Slot::Number(&mut cfg.run.get_or_insert_with(RunTable::default).max_run_hours)
            }
            Key::DefaultBackend => Slot::Text(&mut cfg.default_backend),
            Key::CustomerContent => Slot::Bool(&mut cfg.customer_content),
            Key::AwsEnvCredentials => Slot::AwsEnv(&mut cfg.aws_env_credentials),
            Key::UiCopyLimitKib => Slot::Number(&mut ui(cfg).copy_limit_kib),
            Key::UiFailedOutputLines => Slot::Number(&mut ui(cfg).failed_output_lines),
            Key::UiDecisionsDays => Slot::Number(&mut ui(cfg).decisions_days),
            Key::RunMaxInterrupts => {
                Slot::Number(&mut cfg.run.get_or_insert_with(RunTable::default).max_interrupts)
            }
            Key::RunMaxQuestions => {
                Slot::Number(&mut cfg.run.get_or_insert_with(RunTable::default).max_questions)
            }
            Key::RunMaxFreshSessions => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .max_fresh_sessions,
            ),
            Key::ResearchMaxFileMib => Slot::Number(
                &mut cfg
                    .research
                    .get_or_insert_with(ResearchTable::default)
                    .max_file_mib,
            ),
            Key::ResearchMaxUnpackedMib => Slot::Number(
                &mut cfg
                    .research
                    .get_or_insert_with(ResearchTable::default)
                    .max_unpacked_mib,
            ),
            Key::ResearchMaxRunMib => Slot::Number(
                &mut cfg
                    .research
                    .get_or_insert_with(ResearchTable::default)
                    .max_run_mib,
            ),
            Key::RunContainerSignals => Slot::Text(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .container_signals,
            ),
            Key::DefaultEngine => Slot::Text(&mut cfg.default_engine),
            Key::UpdateSource => Slot::Text(&mut cfg.update_source),
            Key::RunCopyEveryMinutes => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .copy_every_minutes,
            ),
            Key::RunCopyEverySeconds => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .copy_every_seconds,
            ),
            Key::RunDeliveryNote => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).delivery_note)
            }
            Key::RunRecoverAfterStop => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .recover_after_stop,
            ),
            Key::RunRemoveEarlierRecords => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .remove_earlier_records,
            ),
            Key::RunPromptAsGoal => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).prompt_as_goal)
            }
            Key::RunPromptHelp => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).prompt_help)
            }
            Key::RunMemoryGuard => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).memory_guard)
            }
            Key::RunMemoryGuardFloorMib => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .memory_guard_floor_mib,
            ),
            Key::RunMemoryGuardEveryMs => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .memory_guard_every_ms,
            ),
            Key::RunIdleTimeoutRetries => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .idle_timeout_retries,
            ),
            Key::RunContentFilterSwitch => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .content_filter_switch,
            ),
            Key::RunContentFilterLowerEffort => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .content_filter_lower_effort,
            ),
            Key::RunContentFilterOtherVendor => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .content_filter_other_vendor,
            ),
            Key::RunSecretRepair => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).secret_repair)
            }
            Key::RunPrIntoBase => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).pr_into_base)
            }
            Key::RunWaitForStageUpdate => Slot::Bool(&mut run_of(cfg).wait_for_stage_update),
            Key::RunReportAfterDelivery => Slot::Bool(&mut run_of(cfg).report_after_delivery),
            Key::RunKeepUploads => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).keep_uploads)
            }
            Key::RunProviderSharing => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .provider_sharing,
            ),
            Key::UiUpdateNotice => Slot::Bool(&mut ui(cfg).update_notice),
            Key::UiSignedLinks => Slot::Bool(&mut ui(cfg).signed_links),
            Key::RunRunwayAskHours => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .runway_ask_hours,
            ),
            Key::RunSameTicket => {
                Slot::SameTicket(&mut cfg.run.get_or_insert_with(RunTable::default).same_ticket)
            }
            Key::RunWatchSession => {
                Slot::Text(&mut cfg.run.get_or_insert_with(RunTable::default).watch_session)
            }
            Key::RunWatchNoProgressAfterMinutes => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .watch_no_progress_after_minutes,
            ),
            Key::RunAllowedModels => {
                Slot::Text(&mut cfg.run.get_or_insert_with(RunTable::default).allowed_models)
            }
            Key::RunDeliveryWorkflowFiles => Slot::Bool(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .delivery_workflow_files,
            ),
            Key::RunSilenceMinutes => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .silence_minutes,
            ),
            Key::RunCheckWaitMinutes => Slot::Minutes(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .check_wait_minutes,
            ),
            Key::EnginePreview => {
                Slot::List(&mut cfg.engine.get_or_insert_with(EngineTable::default).preview)
            }
            Key::RiskGateMinCases => Slot::Number(
                &mut cfg
                    .risk
                    .get_or_insert_with(RiskTable::default)
                    .gate_min_cases,
            ),
            Key::RiskGateMinAgreementPercent => Slot::Number(
                &mut cfg
                    .risk
                    .get_or_insert_with(RiskTable::default)
                    .gate_min_agreement_percent,
            ),
            Key::RunCommandWindowMinutes => Slot::Number(
                &mut cfg
                    .run
                    .get_or_insert_with(RunTable::default)
                    .command_window_minutes,
            ),
            Key::RunTestAccount => {
                Slot::Bool(&mut cfg.run.get_or_insert_with(RunTable::default).test_account)
            }
            Key::TagsMeaningSearch => Slot::Bool(
                &mut cfg
                    .tags
                    .get_or_insert_with(TagsTable::default)
                    .meaning_search,
            ),
        }
    }
}

/// A key's place in a [`Config`], typed by what it holds.
pub(crate) enum Slot<'a> {
    Text(&'a mut Option<String>),
    Bool(&'a mut Option<bool>),
    Minutes(&'a mut Option<u32>),
    /// A whole number of the kind [`Kind::Number`] (calls or minutes).
    Number(&'a mut Option<u32>),
    Mouse(&'a mut Option<MouseMode>),
    Mascot(&'a mut Option<MascotMode>),
    /// Issue 520: how the New run screen opens.
    NewRunLayout(&'a mut Option<NewRunLayout>),
    Flow(&'a mut Option<LifecycleFlow>),
    Dox(&'a mut Option<DoxMode>),
    Review(&'a mut Option<ReviewMode>),
    Compute(&'a mut Option<ComputeMode>),
    SameTicket(&'a mut Option<SameTicket>),
    /// Issue 1472: `aws_env_credentials`.
    AwsEnv(&'a mut Option<AwsEnvCredentials>),
    /// A list of words, a TOML array of strings in the file.
    List(&'a mut Option<Vec<String>>),
}

impl Slot<'_> {
    pub(crate) fn is_set(&self) -> bool {
        match self {
            Slot::Text(s) => s.is_some(),
            Slot::Bool(s) => s.is_some(),
            Slot::Minutes(s) | Slot::Number(s) => s.is_some(),
            Slot::Mouse(s) => s.is_some(),
            Slot::Mascot(s) => s.is_some(),
            Slot::NewRunLayout(s) => s.is_some(),
            Slot::Flow(s) => s.is_some(),
            Slot::Dox(s) => s.is_some(),
            Slot::Review(s) => s.is_some(),
            Slot::Compute(s) => s.is_some(),
            Slot::SameTicket(s) => s.is_some(),
            Slot::AwsEnv(s) => s.is_some(),
            Slot::List(s) => s.is_some(),
        }
    }

    pub(crate) fn clear(self) {
        match self {
            Slot::Text(s) => *s = None,
            Slot::Bool(s) => *s = None,
            Slot::Minutes(s) | Slot::Number(s) => *s = None,
            Slot::Mouse(s) => *s = None,
            Slot::Mascot(s) => *s = None,
            Slot::NewRunLayout(s) => *s = None,
            Slot::Flow(s) => *s = None,
            Slot::Dox(s) => *s = None,
            Slot::Review(s) => *s = None,
            Slot::Compute(s) => *s = None,
            Slot::SameTicket(s) => *s = None,
            Slot::AwsEnv(s) => *s = None,
            Slot::List(s) => *s = None,
        }
    }

    /// The value as `ham config get` prints it.
    pub(crate) fn printed(&self) -> Option<String> {
        match self {
            Slot::Text(s) => s.as_ref().map(ToString::to_string),
            Slot::Bool(s) => s.map(|b| b.to_string()),
            Slot::Minutes(s) | Slot::Number(s) => s.map(|m| m.to_string()),
            Slot::Mouse(s) => s.map(|m| m.word().to_string()),
            Slot::Mascot(s) => s.map(|m| m.word().to_string()),
            Slot::NewRunLayout(s) => s.map(|m| m.word().to_string()),
            Slot::Flow(s) => s.map(|m| m.word().to_string()),
            Slot::Dox(s) => s.map(|m| m.word().to_string()),
            Slot::Review(s) => s.map(|m| m.word().to_string()),
            Slot::Compute(s) => s.map(|m| m.word().to_string()),
            Slot::SameTicket(s) => s.map(|m| m.word().to_string()),
            Slot::AwsEnv(s) => s.map(|m| m.word().to_string()),
            Slot::List(s) => s.as_ref().map(|l| l.join(", ")),
        }
    }
}

/// What a key holds and how a value is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One line of text with no control characters.
    Text,
    /// A model id or alias, checked against the model list when set and stored as the full id.
    Model,
    /// Whole minutes from 0 to `max`.
    Minutes { max: u32 },
    /// A whole number from `min` to `max` of `unit` (`calls` or `minutes`). A key whose `min` is 0 reads 0 as "off"
    /// ([`Kind::number_text`]).
    Number {
        min: u32,
        max: u32,
        unit: &'static str,
    },
    /// A TOML boolean; `ham config set` takes on, off, true, false, yes, no, 1 and 0.
    Bool,
    /// A TOML boolean or the word `auto`.
    Mouse,
    /// One of the words `auto`, `ascii` and `off`.
    Mascot,
    /// One of the words `prompt` and `form`: how the New run screen opens.
    NewRunLayout,
    /// One of the words `auto`, `full` and `quick`: the text of the lifecycle contract that `ham rules init` installs.
    Flow,
    /// One of the words `off`, `on` and `hard`: the DOX starter that `ham rules init` installs in the skill `lifecycle-delivery`.
    Dox,
    /// One of the words `auto` and `off`: whether the harness asks the engine to review its own delivery once.
    Review,
    /// One of the words `auto`, `microvm` and `instances`: the kind of machine the session runs on.
    Compute,
    /// One of the words `allow`, `warn` and `refuse`: what a start of a ticket does while a run of the same ticket is active.
    SameTicket,
    /// One of the words `when_no_profile` and `first`: whether the `AWS_*` environment credentials win over a named profile (issue 1472).
    AwsEnvCredentials,
    /// The name of a coordinator's watch session (issue 1304), by the rule of `harness_protocol::session_watch::check_watch_session`.
    Session,
    /// Container signals: entries separated by semicolons, each a signal or the word `default`, or the one word `none`. Stored as text.
    Signals,
    /// The id of an engine a person can choose (`crate::engines`), stored as the lower-case id.
    Engine,
    /// Issue 1281: model ids or aliases of the model list separated by commas, each checked when set and stored as its full id.
    Models,
    /// Issue 524: ids of engines on their way, separated by commas when set, a TOML array of strings in the file.
    Engines,
}

impl Kind {
    /// A short word for the kind.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Model => "model",
            Kind::Minutes { .. } => "minutes",
            Kind::Number { .. } => "number",
            Kind::Bool => "bool",
            Kind::Mouse => "mouse",
            Kind::Mascot => "mascot",
            Kind::NewRunLayout => "new-run-layout",
            Kind::Flow => "flow",
            Kind::Dox => "dox",
            Kind::Review => "review",
            Kind::Compute => "compute",
            Kind::SameTicket => "same-ticket",
            Kind::AwsEnvCredentials => "aws-env-credentials",
            Kind::Session => "session",
            Kind::Models => "models",
            Kind::Signals => "signals",
            Kind::Engine => "engine",
            Kind::Engines => "engines",
        }
    }

    /// A whole number of a [`Kind::Number`] as a person reads it, whether it is the default or a value the user set: the value with its unit
    /// ("45 calls"), the unit in the singular for 1 ("1 minute", "1 retry"), and "off" for the 0 of a key whose least value is 0 (the command grace).
    /// `None` for a kind that is not a number.
    pub fn number_text(self, value: &str) -> Option<String> {
        let Kind::Number { min, unit, .. } = self else {
            return None;
        };
        if min == 0 && value == "0" {
            return Some("off".to_string());
        }
        if value == "1"
            && let Some(stem) = unit.strip_suffix("ies")
        {
            return Some(format!("{value} {stem}y"));
        }
        let unit = if value == "1" {
            unit.strip_suffix('s').unwrap_or(unit)
        } else {
            unit
        };
        Some(format!("{value} {unit}"))
    }

    /// The type column of the reference table.
    pub fn type_text(self) -> String {
        match self {
            Kind::Text => "text".into(),
            Kind::Model => "model id or alias".into(),
            Kind::Minutes { max } => format!("whole minutes, 0 to {max}"),
            Kind::Number { min, max, unit } => format!("whole {unit}, {min} to {max}"),
            Kind::Bool => "true or false".into(),
            Kind::Mouse => "true, false or \"auto\"".into(),
            Kind::Mascot => "auto, ascii or off".into(),
            Kind::NewRunLayout => "prompt or form".into(),
            Kind::Flow => "auto, full or quick".into(),
            Kind::Dox => "off, on or hard".into(),
            Kind::Review => "auto or off".into(),
            Kind::Compute => "auto, microvm or instances".into(),
            Kind::SameTicket => "allow, warn or refuse".into(),
            Kind::AwsEnvCredentials => "when_no_profile or first".into(),
            Kind::Session => "a session name".into(),
            Kind::Models => "model ids or aliases separated by commas".into(),
            Kind::Signals => "signals separated by semicolons, default or none".into(),
            Kind::Engine => "an engine id".into(),
            Kind::Engines => "a list of engine ids".into(),
        }
    }
}

/// The default of a key where there is one the client can state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultValue {
    /// The client has no default: the stage decides, or the value depends on the terminal.
    Absent,
    Bool(bool),
    Minutes(u32),
    /// The default of a [`Kind::Number`] key.
    Number(u32),
    Text(&'static str),
}

/// When a changed value takes effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applies {
    Restart,
    NextComposer,
    NextRun,
    Now,
}

impl Applies {
    pub fn label(self) -> &'static str {
        match self {
            Applies::Restart => "restart",
            Applies::NextComposer => "next composer",
            Applies::NextRun => "next run",
            Applies::Now => "now",
        }
    }
}

/// Which layers take part and in which order. One rule (flag, environment, file, default) with the exceptions v4.02 has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// The flag, then the environment variable, then the file, then the default.
    FlagEnvFile,
    /// The flag, then the file, then the default; there is no environment variable.
    FlagFile,
    /// The file only.
    FileOnly,
    /// The file, then the environment variable: the Region and the profile read the file first.
    FileOverEnv,
    /// The environment variable, then the file; no flag.
    EnvOverFile,
    /// The environment variable can only switch the setting off, whatever the file says.
    EnvForcesOff,
}

/// Where the Settings screen groups a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Connection,
    Paths,
    Run,
    Interface,
    /// The limits of the stall brake and the switch of its last turn: advanced settings of a run, drawn after the paths.
    Limits,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Connection => "Connection",
            Group::Paths => "Paths",
            Group::Run => "Run",
            Group::Interface => "Interface",
            Group::Limits => "Run limits",
        }
    }
}

/// One setting: where it lives in the file, what it holds, and the facts every consumer needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: Key,
    /// `(table, name)` in the file; the table is empty for a top-level key.
    pub file: (&'static str, &'static str),
    /// The name `ham config` prints and takes (the file name in snake case; dotted for a key of a table).
    pub name: &'static str,
    /// The snake spelling the file also accepts, for the three keys that always had one.
    pub file_alias: Option<&'static str>,
    pub kind: Kind,
    pub default: DefaultValue,
    /// The default as the reference table and the Settings screen say it.
    pub default_text: &'static str,
    /// The flag that sets it for one run; empty when there is none.
    pub flag: &'static str,
    /// The environment variable that takes part; empty when there is none.
    pub env: &'static str,
    pub order: Order,
    pub applies: Applies,
    /// The request member the value goes into; `None` when the key adds nothing to a request.
    pub wire: Option<&'static str>,
    /// Changing it needs a second Enter and the key typed out: it decides where requests go, who signs them or where files land.
    pub security: bool,
    /// The `configVersion` that introduced it; 0 for the keys v4.02 reads, which need no version in the file.
    pub since: u32,
    pub group: Group,
    pub label: &'static str,
    pub help: &'static str,
}

impl Row {
    /// True when `name` is this row's name in the file, dotted for a key of a table (`run.goal`).
    fn file_name_is(&self, name: &str) -> bool {
        match self.file {
            ("", n) => n == name,
            (t, n) => name
                .strip_prefix(t)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|rest| rest == n),
        }
    }

    /// What 0 means for a key of whole minutes, in the words of the error that names the range: the answer wait does not wait, the others
    /// leave the limit to the stage.
    pub fn zero_means(&self) -> &'static str {
        if self.key == Key::InputWaitMinutes {
            "do not wait"
        } else if self.key == Key::RunCheckWaitMinutes {
            "hold for no check result"
        } else {
            "use the stage default"
        }
    }

    /// The name in the file, dotted for a key of a table.
    pub fn file_name(&self) -> String {
        match self.file {
            ("", n) => n.to_string(),
            (t, n) => format!("{t}.{n}"),
        }
    }
}

const fn row(
    key: Key,
    file: (&'static str, &'static str),
    name: &'static str,
    kind: Kind,
    label: &'static str,
    help: &'static str,
) -> Row {
    Row {
        key,
        file,
        name,
        file_alias: None,
        kind,
        default: DefaultValue::Absent,
        default_text: "none",
        flag: "",
        env: "",
        order: Order::FileOnly,
        applies: Applies::NextRun,
        wire: None,
        security: false,
        since: 0,
        group: Group::Run,
        label,
        help,
    }
}

/// The registry, in the order of [`Key`].
pub static ROWS: [Row; 88] = [
    Row {
        applies: Applies::Restart,
        security: true,
        group: Group::Connection,
        ..row(
            Key::ApiEndpoint,
            ("", "apiEndpoint"),
            "api_endpoint",
            Kind::Text,
            "Service address",
            "The /v1 address of your stage: https, or http to this machine for tests.",
        )
    },
    Row {
        default_text: "AWS chain",
        env: "AWS_REGION",
        order: Order::FileOverEnv,
        applies: Applies::Restart,
        security: true,
        group: Group::Connection,
        ..row(
            Key::Region,
            ("", "region"),
            "region",
            Kind::Text,
            "Region",
            "The AWS Region that signs requests. The file wins over AWS_REGION.",
        )
    },
    Row {
        default_text: "AWS chain",
        env: "AWS_PROFILE",
        order: Order::FileOverEnv,
        applies: Applies::Restart,
        security: true,
        group: Group::Connection,
        ..row(
            Key::AwsProfile,
            ("", "awsProfile"),
            "aws_profile",
            Kind::Text,
            "AWS profile",
            "The profile that supplies credentials. The file wins over AWS_PROFILE.",
        )
    },
    Row {
        flag: "--repo",
        order: Order::FlagFile,
        applies: Applies::NextComposer,
        group: Group::Paths,
        ..row(
            Key::DefaultRepo,
            ("", "defaultRepo"),
            "default_repo",
            Kind::Text,
            "Default repository",
            "Fills the composer's Repository box, for example cc:my-service.",
        )
    },
    Row {
        default_text: "current folder",
        env: "HAMH_DOWNLOAD_DIR",
        order: Order::EnvOverFile,
        applies: Applies::Restart,
        security: true,
        group: Group::Paths,
        ..row(
            Key::DownloadDir,
            ("", "downloadDir"),
            "download_dir",
            Kind::Text,
            "Download folder",
            "Where zips are saved. HAMH_DOWNLOAD_DIR wins over the file.",
        )
    },
    Row {
        file_alias: Some("default_model"),
        default: DefaultValue::Text(crate::models::DEFAULT_MODEL_ID),
        default_text: "Claude Opus 5.5",
        flag: "--model",
        env: "HAMH_MODEL",
        order: Order::FlagEnvFile,
        wire: Some("model"),
        ..row(
            Key::DefaultModel,
            ("", "defaultModel"),
            "default_model",
            Kind::Model,
            "Model",
            "The model a run uses when you name none. Unset, it is the stage's default model, else Claude Opus 5.5; a run that agrees to AWS data review (run.provider_sharing) uses Claude Opus 5.6 where the stage offers it. Stored as the full model id; latest is stored as typed and names the default model of the run's engine.",
        )
    },
    Row {
        file_alias: Some("input_wait_minutes"),
        default_text: "30 (terminal), 0 (script)",
        flag: "--input-wait",
        env: "HAMH_INPUT_WAIT",
        order: Order::FlagEnvFile,
        wire: Some("inputWaitS"),
        ..row(
            Key::InputWaitMinutes,
            ("", "inputWaitMinutes"),
            "input_wait_minutes",
            Kind::Minutes {
                max: crate::command::MAX_INPUT_WAIT_MINUTES,
            },
            "Answer wait",
            "Minutes a run waits for your answer when it needs input; 0 does not wait.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        env: "HAMH_NO_MOUSE",
        order: Order::EnvForcesOff,
        applies: Applies::Restart,
        group: Group::Interface,
        ..row(
            Key::Mouse,
            ("", "mouse"),
            "mouse",
            Kind::Mouse,
            "Mouse",
            "Whether the terminal app asks for mouse reports: true, false or auto.",
        )
    },
    Row {
        file_alias: Some("report_tests"),
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("reportTests"),
        ..row(
            Key::ReportTests,
            ("", "reportTests"),
            "report_tests",
            Kind::Bool,
            "Test report",
            "Whether a run makes the clean-checkout test report: both legs, the report of the delivered head and the base leg on the base commit. Only off is sent.",
        )
    },
    Row {
        default_text: "stage default (on)",
        flag: "--goal on|off",
        order: Order::FlagFile,
        wire: Some("goal"),
        since: 1,
        ..row(
            Key::RunGoal,
            ("run", "goal"),
            "run.goal",
            Kind::Bool,
            "Goal loop",
            "Keep the run going until it reports done. Off asks for no loop.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        flag: "--no-rules, --rules <dir>",
        order: Order::FlagFile,
        wire: Some("rules"),
        since: 1,
        ..row(
            Key::RunRules,
            ("run", "rules"),
            "run.rules",
            Kind::Bool,
            "Rules",
            "Send your rules with a run. Off is --no-rules and sends no skills either.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        flag: "--no-skills, --skills <dir>",
        order: Order::FlagFile,
        wire: Some("skills"),
        since: 1,
        ..row(
            Key::RunSkills,
            ("run", "skills"),
            "run.skills",
            Kind::Bool,
            "Skills",
            "Send your skills with a run. Off is --no-skills.",
        )
    },
    Row {
        default_text: "stage default",
        flag: "--research, --no-research",
        order: Order::FlagFile,
        wire: Some("research"),
        since: 1,
        ..row(
            Key::ResearchEnabled,
            ("research", "enabled"),
            "research.enabled",
            Kind::Bool,
            "Web research",
            "Whether a run may search the web. The stage decides when the key is unset.",
        )
    },
    Row {
        default: DefaultValue::Bool(false),
        default_text: "off",
        env: "HAMH_NOTIFY",
        order: Order::EnvOverFile,
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiNotify,
            ("ui", "notify"),
            "ui.notify",
            Kind::Bool,
            "Notifications",
            "Terminal notification when a run waits and the window is behind. HAMH_NOTIFY wins when set.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiBell,
            ("ui", "bell"),
            "ui.bell",
            Kind::Bool,
            "Bell",
            "Ring the bell when a run starts to wait for you.",
        )
    },
    Row {
        default_text: "auto",
        env: "HAMH_NO_MASCOT",
        order: Order::EnvForcesOff,
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiMascot,
            ("ui", "mascot"),
            "ui.mascot",
            Kind::Mascot,
            "Mascot",
            "The character beside the title on a tall terminal and in the empty Runs list: auto, ascii (for a terminal that draws block characters double wide) or off. HAMH_NO_MASCOT=1 turns it off.",
        )
    },
    Row {
        default_text: "5 (the stage's own limit)",
        wire: Some("reportStepS"),
        since: 1,
        ..row(
            Key::RunReportCommandMinutes,
            ("run", "report_command_minutes"),
            "run.report_command_minutes",
            Kind::Minutes {
                max: harness_protocol::direct::MAX_REPORT_STEP_S / 60,
            },
            "Test command limit",
            "Minutes one command of the clean-checkout test report may run before it is stopped. 0 uses the stage's own limit.",
        )
    },
    Row {
        default: DefaultValue::Number(GOAL_ROUND_CALLS.default),
        default_text: "30 calls",
        wire: Some("goal"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunStallCalls,
            ("run", "stall_calls"),
            "run.stall_calls",
            Kind::Number {
                min: GOAL_ROUND_CALLS.min,
                max: GOAL_ROUND_CALLS.max,
                unit: "calls",
            },
            "Stall: calls",
            "Tool calls in a row, with no changed file and no new text, that end the run. A command that is running does not count.",
        )
    },
    Row {
        default: DefaultValue::Number(GOAL_ROUND_WINDOW_S.default / 60),
        default_text: "20 minutes",
        flag: "--stall-window-minutes <minutes>",
        order: Order::FlagFile,
        wire: Some("goal"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunStallWindowMinutes,
            ("run", "stall_window_minutes"),
            "run.stall_window_minutes",
            Kind::Number {
                min: GOAL_ROUND_WINDOW_S.min.div_ceil(60),
                max: GOAL_ROUND_WINDOW_S.max / 60,
                unit: "minutes",
            },
            "Stall: minutes",
            "Minutes with no changed file that end the run when at least the least calls came in them. The time a command ran is left out. Only a change in the checkout counts. --stall-window-minutes sets it for one run.",
        )
    },
    Row {
        default: DefaultValue::Number(GOAL_ROUND_MIN_CALLS.default),
        default_text: "10 calls",
        wire: Some("goal"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunStallMinCalls,
            ("run", "stall_min_calls"),
            "run.stall_min_calls",
            Kind::Number {
                min: GOAL_ROUND_MIN_CALLS.min,
                max: GOAL_ROUND_MIN_CALLS.max,
                unit: "calls",
            },
            "Stall: least calls",
            "The least number of tool calls inside the stall minutes for them to count; one long build is one or two calls.",
        )
    },
    Row {
        default: DefaultValue::Number(GOAL_COMMAND_GRACE_S.default / 60),
        default_text: "120 minutes",
        flag: "--command-grace-minutes <minutes>",
        order: Order::FlagFile,
        wire: Some("goal"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunCommandGraceMinutes,
            ("run", "command_grace_minutes"),
            "run.command_grace_minutes",
            Kind::Number {
                min: 0,
                max: GOAL_COMMAND_GRACE_S.max / 60,
                unit: "minutes",
            },
            "Command grace",
            "Minutes a running command may hold the run with no changed file, counted from the later of the last changed file and the start of the newest command; twice this from the last changed file ends the run whatever runs. 0 does not look for running commands. --command-grace-minutes sets it for one run.",
        )
    },
    Row {
        default: DefaultValue::Bool(GOAL_FINAL_MESSAGE),
        default_text: "on",
        wire: Some("goal"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunFinalMessage,
            ("run", "final_message"),
            "run.final_message",
            Kind::Bool,
            "Final message",
            "Give the engine one last turn to write its final message before a stall ends the run. Off ends the run at once.",
        )
    },
    Row {
        default_text: "auto",
        since: 1,
        ..row(
            Key::RunLifecycleFlow,
            ("run", "lifecycle_flow"),
            "run.lifecycle_flow",
            Kind::Flow,
            "Lifecycle flow",
            "Which text of the lifecycle contract `ham rules init` installs: auto (the run picks the quick path for a small change in an existing repository, else the eight steps), full or quick. Run `ham rules init` after you change it.",
        )
    },
    Row {
        default_text: "auto",
        wire: Some("review"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunReviewRound,
            ("run", "review_round"),
            "run.review_round",
            Kind::Review,
            "Review round",
            "After the engine reports done with a changed file, the harness asks it once to review its own delivery as the maintainer who must merge it. auto runs the round, off never does. The prompt is the file review.md (ham rules edit review).",
        )
    },
    Row {
        default_text: "auto",
        flag: "--compute auto|microvm|instances",
        order: Order::FlagFile,
        wire: Some("compute"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunCompute,
            ("run", "compute"),
            "run.compute",
            Kind::Compute,
            "Machine",
            "Which machine the session runs on: microvm (the normal session: 2 vCPU, up to 8 where the stage sets a V2 runtime size), instances (one EC2 machine per session with many CPUs and a large disk, where the stage has them) or auto (the stage decides). The first call of an instances session takes about a minute and a half longer.",
        )
    },
    Row {
        default: DefaultValue::Number(GOAL_NEW_CALLS.default),
        default_text: "100 calls",
        wire: Some("goal"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunStallNewCalls,
            ("run", "stall_new_calls"),
            "run.stall_new_calls",
            Kind::Number {
                min: 0,
                max: GOAL_NEW_CALLS.max,
                unit: "calls",
            },
            "Stall: new calls",
            "Between two changed files, this many tool calls that bring something new (an input no earlier call had, at least 3 lines in its answer that no earlier answer had, and the call succeeded) are not counted toward the stall calls. 0 counts every call.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("build"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunCargoNoDebugInfo,
            ("run", "cargo_no_debug_info"),
            "run.cargo_no_debug_info",
            Kind::Bool,
            "No debug info",
            "On, the session builds cargo's dev and test profiles without debug information (CARGO_PROFILE_DEV_DEBUG=0 and CARGO_PROFILE_TEST_DEBUG=0), which keeps target/ small and links fast on a small machine. Off leaves the debug-information setting to cargo and the repository's own profiles.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("build"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunCargoNoIncremental,
            ("run", "cargo_no_incremental"),
            "run.cargo_no_incremental",
            Kind::Bool,
            "No incremental",
            "On, the session builds without incremental state (CARGO_INCREMENTAL=0), so target/ does not grow with every edit. Off leaves the incremental setting to cargo and the repository's own configuration.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("build"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunExcludeTargetDir,
            ("run", "exclude_target_dir"),
            "run.exclude_target_dir",
            Kind::Bool,
            "Exclude target/",
            "On, the harness lists target/ in the repository's local exclude file, so the commit it makes at the end of a run never takes up build output (cargo's, and the Maven or Gradle folder of that name). A file the repository already tracks stays tracked. Off leaves the list to the repository's own ignore files.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("goal"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunOutsideCheckoutNote,
            ("run", "outside_checkout_note"),
            "run.outside_checkout_note",
            Kind::Bool,
            "Outside-work note",
            "On, the goal prompts tell the engine that work outside this checkout is not a blocker: report it as NOT DONE lines and finish the rest. Off leaves the sentence out of the goal prompts.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        env: "HAMH_NO_DEPRECATION_NOTICES",
        order: Order::EnvForcesOff,
        applies: Applies::Restart,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiDeprecationNotices,
            ("ui", "deprecation_notices"),
            "ui.deprecation_notices",
            Kind::Bool,
            "Old-name notices",
            "Print one notice on standard error when the old command name, an old variable name or the old config folder is used. HAMH_NO_DEPRECATION_NOTICES=1 turns the notices off.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiMascotMotion,
            ("ui", "mascot_motion"),
            "ui.mascot_motion",
            Kind::Bool,
            "Mascot motion",
            "Move the smoke under the mascot's feet, one step a second, in the title band and in the empty Runs list. Off shows the still picture. ui.mascot = off hides the mascot whatever this says.",
        )
    },
    Row {
        default: DefaultValue::Number(harness_protocol::direct::DEFAULT_MAX_RUN_S / 3600),
        default_text: "24 hours",
        flag: "--max-run-hours <hours>",
        order: Order::FlagFile,
        wire: Some("maxRunS"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunMaxRunHours,
            ("run", "max_run_hours"),
            "run.max_run_hours",
            Kind::Number {
                min: harness_protocol::direct::MIN_MAX_RUN_S.div_ceil(3600),
                max: harness_protocol::direct::MAX_MAX_RUN_S / 3600,
                unit: "hours",
            },
            "Total run time",
            "The most hours one run may take in all. A session lasts up to 8 hours; a run that is not finished when its session ends continues in a new session from the work saved so far, until this time is used up. The run then stops as paused and ham resume continues it. A run started with files that ham uploaded is the exception: ham continue <runId> with the same --attach continues it and uploads the files again.",
        )
    },
    Row {
        default: DefaultValue::Bool(false),
        default_text: "off",
        flag: "--provider-sharing on|off",
        order: Order::FlagFile,
        wire: Some("providerSharing"),
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunProviderSharing,
            ("run", "provider_sharing"),
            "run.provider_sharing",
            Kind::Bool,
            "AWS data review",
            concat!(
                "Agree to AWS data review. On, for a run on a model that needs it: ",
                crate::sharing::meaning_text!(),
                ". Before such a run ham switches the AWS account's Bedrock data retention mode in the stage's Region to aws_review with your credentials when the mode is default or inherit; the switch stays after the run. Off, ham refuses such a model on the command line, and the terminal app asks first. A model that needs it is marked in `ham models`. On, a run that names no model uses Claude Opus 5.6 where the stage offers it; off, Claude Opus 5.5; a stage can offer another default model."
            ),
        )
    },
    Row {
        applies: Applies::Restart,
        security: true,
        since: 1,
        group: Group::Connection,
        ..row(
            Key::DefaultBackend,
            ("", "defaultBackend"),
            "default_backend",
            Kind::Text,
            "Default backend",
            "The backend a new run starts on when you name none: default, or the alias of a [[backend]] table. With two or more backends and no default, a start names its backend.",
        )
    },
    Row {
        default: DefaultValue::Bool(false),
        default_text: "no",
        applies: Applies::Restart,
        security: true,
        since: 1,
        group: Group::Connection,
        ..row(
            Key::CustomerContent,
            ("", "customerContent"),
            "customer_content",
            Kind::Bool,
            "Customer content",
            "Whether the default backend may receive a run that is marked as customer content (--customer-content). The same key in a [[backend]] table declares that backend. A start marked as customer content on a backend not declared safe is refused.",
        )
    },
    Row {
        // Issue 1472: the switch of the burst recipe. ham holds the default (`config::aws_env_credentials`, `when_no_profile`).
        file_alias: Some("aws_env_credentials"),
        default_text: "when_no_profile",
        env: crate::config::AWS_ENV_CREDENTIALS_VAR,
        order: Order::EnvOverFile,
        applies: Applies::Restart,
        security: true,
        since: 1,
        group: Group::Connection,
        ..row(
            Key::AwsEnvCredentials,
            ("", "awsEnvCredentials"),
            "aws_env_credentials",
            Kind::AwsEnvCredentials,
            "AWS env credentials",
            "Which credentials sign when a profile is named: when_no_profile (the default) reads the AWS_* environment variables only when no profile is named; first lets a complete pair of AWS_* environment credentials sign for every backend, so no credential_process and no AWS CLI runs. HAMH_AWS_ENV_CREDENTIALS wins over the file.",
        )
    },
    Row {
        default: DefaultValue::Number(64),
        default_text: "64 KiB",
        applies: Applies::Restart,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiCopyLimitKib,
            ("ui", "copy_limit_kib"),
            "ui.copy_limit_kib",
            Kind::Number {
                min: 1,
                max: 1_048_576,
                unit: "KiB",
            },
            "Copy limit",
            "The most KiB one copy to the clipboard carries (the y key, /copy and a mouse selection). A longer text is refused whole and never cut; /export keeps it. Raise it for a terminal that takes more.",
        )
    },
    Row {
        default: DefaultValue::Number(5),
        default_text: "5 interrupts",
        wire: Some("limits"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunMaxInterrupts,
            ("run", "max_interrupts"),
            "run.max_interrupts",
            Kind::Number {
                min: 0,
                max: LIMIT_INTERRUPTS.max as u32,
                unit: "interrupts",
            },
            "Interrupts",
            "How many immediate (/now) messages each session of a run may make; a session that follows another counts from 0. Each cuts the turn that is running and ends the tool processes it started, so the count guards against an interrupt storm. After the last one, a /now message waits for the turn to end and goes out next. 0 allows none.",
        )
    },
    Row {
        default: DefaultValue::Number(3),
        default_text: "3 questions",
        wire: Some("limits"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunMaxQuestions,
            ("run", "max_questions"),
            "run.max_questions",
            Kind::Number {
                min: 0,
                max: LIMIT_QUESTIONS.max as u32,
                unit: "questions",
            },
            "Questions",
            "How many times one run may stop to ask you what to do. It only asks when you gave it a wait (--input-wait). The automatic brakes of the run do not move with this number. 0 means the run never asks.",
        )
    },
    Row {
        default: DefaultValue::Number(3),
        default_text: "3 fresh sessions",
        wire: Some("limits"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunMaxFreshSessions,
            ("run", "max_fresh_sessions"),
            "run.max_fresh_sessions",
            Kind::Number {
                min: 0,
                max: LIMIT_FRESH_SESSIONS.max as u32,
                unit: "fresh sessions",
            },
            "Fresh sessions",
            "How many fresh sessions you may ask for in one run when it stops and asks. The one automatic fresh session of the run is counted apart and does not move. 0 refuses your fresh-session answer.",
        )
    },
    Row {
        default: DefaultValue::Number(1),
        default_text: "1 MiB",
        wire: Some("limits"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::ResearchMaxFileMib,
            ("research", "max_file_mib"),
            "research.max_file_mib",
            Kind::Number {
                min: 1,
                max: (LIMIT_RESEARCH_FILE_BYTES.max / MIB) as u32,
                unit: "MiB",
            },
            "Research file size",
            "The most MiB one file of the research material may hold. A larger file of a repository is not placed in the context folder.",
        )
    },
    Row {
        default: DefaultValue::Number(200),
        default_text: "200 MiB",
        wire: Some("limits"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::ResearchMaxUnpackedMib,
            ("research", "max_unpacked_mib"),
            "research.max_unpacked_mib",
            Kind::Number {
                min: 1,
                max: (LIMIT_RESEARCH_UNPACKED_BYTES.max / MIB) as u32,
                unit: "MiB",
            },
            "Research repo size",
            "The most MiB one repository of the research material may take once unpacked. The worker's disk is small and the research module also keeps 256 MiB free, so a repository that does not fit is not placed.",
        )
    },
    Row {
        default: DefaultValue::Number(300),
        default_text: "300 MiB",
        wire: Some("limits"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::ResearchMaxRunMib,
            ("research", "max_run_mib"),
            "research.max_run_mib",
            Kind::Number {
                min: 1,
                max: (LIMIT_RESEARCH_RUN_BYTES.max / MIB) as u32,
                unit: "MiB",
            },
            "Research total size",
            "The most MiB of research material one run may hold in all.",
        )
    },
    Row {
        default_text: "default",
        flag: "--container-signals <signals>",
        order: Order::FlagFile,
        wire: Some("compute"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunContainerSignals,
            ("run", "container_signals"),
            "run.container_signals",
            Kind::Signals,
            "Container signals",
            "The files that tell ham a repository starts containers in its checks (Testcontainers, docker compose). The Instances machine cannot run containers, so a repository with a signal keeps an auto run on the microVM, and a run that asks for Instances is refused with the signal named. One line of entries separated by semicolons. An entry is file names separated by commas, then optionally the word contains and a text, as in pom.xml, build.gradle contains testcontainers, or the word runs and one command word, as in ci/test.sh runs podman. A name with no slash matches at any depth; a name with a slash is read from the root of the repository. The word default stands for the built-in list, so default; Gemfile contains testcontainers adds one signal to it. The word none turns every signal off. The built-in list covers Testcontainers in Maven, Gradle, Go, Python, Node, .NET, Rust, Ruby, PHP and Elixir builds, compose files, and a line of .ham/test-command that runs docker or docker-compose. --container-signals sets the list for one run and leaves this setting and every other run as they are.",
        )
    },
    Row {
        file_alias: Some("default_engine"),
        default: DefaultValue::Text(crate::engines::DEFAULT_ENGINE_ID),
        default_text: crate::engines::DEFAULT_ENGINE_ID,
        flag: "--engine <name>",
        order: Order::FlagFile,
        wire: Some("engine"),
        since: 1,
        ..row(
            Key::DefaultEngine,
            ("", "defaultEngine"),
            "default_engine",
            Kind::Engine,
            "Engine",
            "The coding engine a run uses when you name none: one of the engines the /engines panel lists as available. A run on the default engine sends no engine member, so the request is the one an older client sends. The engine of one run is chosen with --engine, or in the Engine box of the New run screen.",
        )
    },
    Row {
        file_alias: Some("update_source"),
        default: DefaultValue::Text(crate::update::DEFAULT_SOURCE),
        default_text: crate::update::DEFAULT_SOURCE,
        applies: Applies::Now,
        security: true,
        since: 1,
        group: Group::Connection,
        ..row(
            Key::UpdateSource,
            ("", "updateSource"),
            "update_source",
            Kind::Text,
            "Update source",
            "The git repository ham update reads the newest version from: the head of its main branch, its VERSION file and its CHANGELOG.md. An https:// URL, or a file:/// path to a local mirror. The word off turns ham update off; it then makes no network call. The terminal app looks at the same repository for a newer release (ui.update_notice).",
        )
    },
    Row {
        // The default of the timer is 15 seconds, no whole minute, so this key has no default of its own: unset, `run.copy_every_seconds`
        // decides.
        default: DefaultValue::Absent,
        default_text: "not set",
        wire: Some("snapshotEveryS"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunCopyEveryMinutes,
            ("run", "copy_every_minutes"),
            "run.copy_every_minutes",
            Kind::Number {
                min: 1,
                max: harness_protocol::direct::MAX_SNAPSHOT_EVERY_S / 60,
                unit: "minutes",
            },
            "Copy interval (min)",
            "The copy interval of run.copy_every_seconds in whole minutes: m minutes are 60 m seconds. It stays for a config written before that key; set one of the two, because ham refuses a config that sets both. A look saves a copy of the work to the stage's bucket when a file changed or the engine made a commit, and ham pull <runId> --snapshot downloads the latest copy. A session that is stopped or dies loses the changes since the last copy, so a longer interval can lose more; it suits a repository whose copies are large. Two copies do not move with this key: the copy after a tool call that changed a file or made a commit, made while the copies are 8 MiB or smaller, and the copy when the engine stops, which is always made. No value switches the copies off. A run that ham resume or /retry starts keeps the interval of the run it comes from.",
        )
    },
    Row {
        default: DefaultValue::Number(harness_protocol::direct::DEFAULT_SNAPSHOT_EVERY_S),
        default_text: "15 seconds",
        wire: Some("snapshotEveryS"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunCopyEverySeconds,
            ("run", "copy_every_seconds"),
            "run.copy_every_seconds",
            Kind::Number {
                min: harness_protocol::direct::MIN_SNAPSHOT_EVERY_S,
                max: harness_protocol::direct::MAX_SNAPSHOT_EVERY_S,
                unit: "seconds",
            },
            "Copy interval",
            "The seconds between two looks of the service at the work of a run. A look saves a copy of the work to the stage's bucket when a file changed or the engine made a commit, and ham pull <runId> --snapshot downloads the latest copy. A session that is stopped or dies saves nothing afterwards, so it loses the changes since the last copy: about this interval plus the time one copy takes, and more for a repository whose copies take long. A copy every 15 seconds does not save every write. A stage of an older release has a longer timer of its own: a run that sets no interval, or sets 15, is copied on that timer until the stage is updated. A longer interval stores fewer copies and can lose more; it suits a repository whose copies are large. Two copies do not move with this key: the copy after a tool call that changed a file or made a commit, made while the copies are 8 MiB or smaller, and the copy when the engine stops, which is always made. No value switches the copies off. Set this key or run.copy_every_minutes, not both. A run that ham resume or /retry starts keeps the interval of the run it comes from.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("deliveryNote"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunDeliveryNote,
            ("run", "delivery_note"),
            "run.delivery_note",
            Kind::Bool,
            "Delivery note",
            "On, the harness tells the engine at the start of every session how the run delivers, in one short block before your prompt: only a zip, which takes a workflow file and a root buildspec.yml, or a pull request to the repository you named, which refuses a run that adds, changes or removes such a file. Off, the engine is told nothing about the delivery and your prompt is the first thing it reads: a zip run may then leave out a workflow file you asked for, and a pull-request run may add one and end blocked. A stage that predates the switch refuses a start with it off, and ham names the key. A run that ham resume or /retry starts keeps the setting of the run it comes from.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("recoverAfterStop"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunRecoverAfterStop,
            ("run", "recover_after_stop"),
            "run.recover_after_stop",
            Kind::Bool,
            "Read back on stop",
            "On, when a session of a run is stopped from outside or stops answering, the service reads that session's own storage back before the next session starts. It uses those files only when the lineage and content checks pass; when it does not, ham pull <runId> --read-back <n> downloads them. A stop the worker hears of ends the wait early. A session on Instances compute keeps no storage of that kind: it gets no read, and its notice does not end the wait. Off, the service makes no read and does not act on that notice. It calls a stopped session lost after 600 seconds and starts the next session from the last saved copy, as in releases before this one. The saved copies are kept either way. A stage that predates the switch refuses a start with it off, and ham names the key. A run that ham resume or /retry starts keeps the setting of the run it comes from.",
        )
    },
    Row {
        default: DefaultValue::Bool(crate::config::UPDATE_NOTICE_DEFAULT),
        default_text: "on",
        env: crate::config::NO_UPDATE_NOTICE,
        order: Order::EnvForcesOff,
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiUpdateNotice,
            ("ui", "update_notice"),
            "ui.update_notice",
            Kind::Bool,
            "Update notice",
            "Look for a newer release when the terminal app starts and once a day while it stays open (again after an hour when a look failed), and show a notice beside the version tag when ham update has something to install. The look is one git call that asks update_source for the names of its branches and tags. ham writes no file for it and sends nothing of its own; a source that asks for a login gets the login that ~/.netrc holds for it, as with ham update. HAMH_NO_UPDATE_NOTICE=1 turns it off, and so does update_source = off. A change made on the Settings screen applies at once; a change made any other way applies with the next look or the next start of the terminal app.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("removeEarlierRecords"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunRemoveEarlierRecords,
            ("run", "remove_earlier_records"),
            "run.remove_earlier_records",
            Kind::Bool,
            "Earlier records",
            "On, a follow-up of a run that reported done (ham continue, or a follow-up typed on a finished run) starts without the lifecycle records of that run: before the first prompt the harness takes every file that only runs wrote under .ham/lifecycle and .ham/research (the goal card, the run log, the red records, the research notes and any script a run kept there) out of the work tree in a commit of its own. They stay in the history of the code and in the earlier run's zip. Off, they stay where they are and the engine may take them for its own. A follow-up of a run that did not report done, ham resume, a records folder that .ham/records names and a file you committed yourself always keep them. The same holds for a run on a branch into which such a run's pull request was merged, or on harness/<runId>, which has no link to that run; a squash merge is a commit of the person who made it, so what it holds stays.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("goal"),
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunPromptAsGoal,
            ("run", "prompt_as_goal"),
            "run.prompt_as_goal",
            Kind::Bool,
            "Prompt as goal",
            "On, the engine's goal for the run is your first prompt, followed by the harness's short rule on the goal card and on BLOCKED:; a prompt over about 1,450 bytes is named and not repeated. Your later messages join the goal, and one whose first word is Stop ends the goal loop, unless the next word makes Stop part of a noun such as 'stop words' or 'stop signs'. Off, the goal is 'Finish the task you were given.', it quotes no message, and a message that begins with Stop is an ordinary message.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunPromptHelp,
            ("run", "prompt_help"),
            "run.prompt_help",
            Kind::Bool,
            "Prompt help",
            "On, the New run form asks the helper model for a clearer wording of your prompt when you send it and shows it beside yours: Enter sends yours, s sends the suggestion. The helper reads the typed prompt and nothing else. Off, the prompt goes as typed.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("memoryGuard"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunMemoryGuard,
            ("run", "memory_guard"),
            "run.memory_guard",
            Kind::Bool,
            "Memory guard",
            "On, the worker in the session machine watches how much memory that machine has left and ends the engine's command that holds the most memory when less than the floor is left. Off, the worker does not watch memory and a command that uses it up can stop the session. The guard does not protect a run when the engine itself holds the memory.",
        )
    },
    Row {
        default: DefaultValue::Number(harness_protocol::direct::DEFAULT_MEMORY_GUARD_FLOOR_MIB),
        default_text: "1024 MiB",
        wire: Some("memoryGuard"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunMemoryGuardFloorMib,
            ("run", "memory_guard_floor_mib"),
            "run.memory_guard_floor_mib",
            Kind::Number {
                min: harness_protocol::direct::MIN_MEMORY_GUARD_FLOOR_MIB,
                max: harness_protocol::direct::MAX_MEMORY_GUARD_FLOOR_MIB,
                unit: "MiB",
            },
            "Memory floor",
            "The amount of available memory on the session machine, in MiB, below which the guard ends a command. A higher floor acts earlier and can end a command that would have fitted. The floor must hold what a command can take in one interval between two reads plus one look at the processes. With a lower floor, a command that fills memory fast can use up the memory before the guard ends it.",
        )
    },
    Row {
        default: DefaultValue::Number(harness_protocol::direct::DEFAULT_MEMORY_GUARD_INTERVAL_MS),
        default_text: "100 ms",
        wire: Some("memoryGuard"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunMemoryGuardEveryMs,
            ("run", "memory_guard_every_ms"),
            "run.memory_guard_every_ms",
            Kind::Number {
                min: harness_protocol::direct::MIN_MEMORY_GUARD_INTERVAL_MS,
                max: harness_protocol::direct::MAX_MEMORY_GUARD_INTERVAL_MS,
                unit: "ms",
            },
            "Memory interval",
            "The time in ms between two reads of the available memory. A longer interval lets a command take more memory between two reads. What it takes in one interval plus one look at the processes must fit under the floor.",
        )
    },
    Row {
        default: DefaultValue::Number(harness_protocol::direct::DEFAULT_IDLE_TIMEOUT_RETRIES),
        default_text: "1 retry",
        wire: Some("idleTimeoutRetries"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunIdleTimeoutRetries,
            ("run", "idle_timeout_retries"),
            "run.idle_timeout_retries",
            Kind::Number {
                min: 0,
                max: harness_protocol::direct::MAX_IDLE_TIMEOUT_RETRIES,
                unit: "retries",
            },
            "Idle retries",
            "How many times the service resumes a run on the model route you chose after the engine's own idle timeout ends a model request, before it moves the run to the next route: the same model's other route first, then the next model. A higher number waits longer on a slow route; 0 moves the run at the first timeout. Every other failure keeps the service's own count, which also bounds this one, and a run with one route keeps that count.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("contentFilterSwitch"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunContentFilterSwitch,
            ("run", "content_filter_switch"),
            "run.content_filter_switch",
            Kind::Bool,
            "Filter switch",
            "On, when the model provider's content filter blocks a response, the run moves to the next model of the same vendor that the run may use (Claude Opus 5.5 moves to Claude Sonnet 5.5), and the blocked model is not tried again in that session. Off, the run ends on the model provider at the first block: it is stalled, and its card shows the provider's text. That also turns off the step of run.content_filter_other_vendor, so it turns both moves off.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("contentFilterLowerEffort"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunContentFilterLowerEffort,
            ("run", "content_filter_lower_effort"),
            "run.content_filter_lower_effort",
            Kind::Bool,
            "Filter at high",
            "On, when the model provider's content filter blocks a response while the run reasons at xhigh or max, the run tries the same model once more at high, the default level, before it moves to another model. Off, the run moves at once as the filter switch says. A run at high or lower, or on an engine that cannot change its level during a session, gets no such try.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("contentFilterOtherVendor"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunContentFilterOtherVendor,
            ("run", "content_filter_other_vendor"),
            "run.content_filter_other_vendor",
            Kind::Bool,
            "Filter, 2nd vendor",
            "On, when the model provider's content filter blocks a response and blocked the run's model and every other model of its vendor that the run may use, the run moves to the similar model of another vendor that the model list names (GPT-6.2 Sol for Claude Opus 5.5 and Claude Sonnet 5.5), says so in its events and its summary, and goes on. Off, the run ends on the model provider after the last model of its vendor, as before. run.content_filter_switch = false ends the run at the first block, so it turns both moves off.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("prIntoBase"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunPrIntoBase,
            ("run", "pr_into_base"),
            "run.pr_into_base",
            Kind::Bool,
            "PR into base",
            "On, the pull request of a run that started from another branch than main (--base <branch>, or a repository whose default branch is another) targets that branch, so it lists only the run's own commits; when that branch is gone or no longer holds the commit the run started from, the pull request targets main and a comment says why. Off, the pull request targets main and also lists that branch's commits that main does not have. A follow-up's pull request points where its earlier run says either way.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunWaitForStageUpdate,
            ("run", "wait_for_stage_update"),
            "run.wait_for_stage_update",
            Kind::Bool,
            "Wait for update",
            "On, a run you start while the stage is being updated waits in the stage's queue and starts after the update, in the order it arrived. Off, the stage refuses the start while it is being updated, as before.",
        )
    },
    Row {
        default: DefaultValue::Bool(false),
        default_text: "off",
        flag: "--keep-uploads",
        order: Order::FlagFile,
        wire: Some("keepUploads"),
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunKeepUploads,
            ("run", "keep_uploads"),
            "run.keep_uploads",
            Kind::Bool,
            "Keep uploads",
            "On, the files --attach uploaded to the stage's bucket for a run stay there after the run ends, for every run and every follow-up. Off, they are deleted when the run ends, and --keep-uploads keeps them for one run. A start that never gets all its files starts no run; while it is off, the files that start uploaded become eligible for expiry 7 days after their upload, and the stage's storage removes them some time after that. A retry or a resume cannot bring the files to a new run: ham continue with the same --attach uploads them again.",
        )
    },
    Row {
        // Issue 1527: a query word of the start, no member of the request; the client reads the key when it connects.
        default: DefaultValue::Bool(crate::config::REPORT_AFTER_DELIVERY_DEFAULT),
        default_text: "on",
        applies: Applies::Restart,
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunReportAfterDelivery,
            ("run", "report_after_delivery"),
            "run.report_after_delivery",
            Kind::Bool,
            "Report after",
            "On, a run is delivered as soon as its work is stored, before the clean-checkout test report runs. The first zip and the pull request then say that no report had been added. When the report has ended, the stage makes a second zip with it and adds its result to the pull request as a comment. The terminal app takes that zip and shows the result; `ham pull` takes it too. Off, a run is delivered after its report. A stage or a worker that cannot do it keeps the order of off.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        wire: Some("secretRepair"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunSecretRepair,
            ("run", "secret_repair"),
            "run.secret_repair",
            Kind::Bool,
            "Secret repair",
            "On, when the delivery check refuses a run only because its secret scan flagged places in the commits, the harness starts one more session of the same run. Its first prompt names each place by rule, file, line and commit, never what the scan matched. After it the harness replaces each flagged string in the earlier commits and delivers the run's commits in order, scanned again, or, when it cannot, the final tree as one new commit, scanned again: a credential still in the tree keeps the delivery refused, and the run's snapshot keeps the work. Off, such a run ends blocked at once. ham continue on such a run delivers the same way.",
        )
    },
    Row {
        // The client holds the default (`config::NewRunLayout::default()`, `prompt`), as `run.compute` does for its words.
        default_text: "prompt",
        applies: Applies::NextComposer,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiNewRunLayout,
            ("ui", "new_run_layout"),
            "ui.new_run_layout",
            Kind::NewRunLayout,
            "New run layout",
            "How the New run screen opens: prompt shows the prompt with one line that names the engine, the model and the target (Tab shows every field); form shows every field at once, as before.",
        )
    },
    Row {
        default: DefaultValue::Bool(crate::config::SIGNED_LINKS_DEFAULT),
        default_text: "on",
        env: crate::config::NO_SIGNED_LINKS,
        order: Order::EnvForcesOff,
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiSignedLinks,
            ("ui", "signed_links"),
            "ui.signed_links",
            Kind::Bool,
            "Signed links",
            "On, ham pull, ham pull --json and ham watch outside the dashboard print the zip's whole download link, which anyone who holds it can use until it expires. Off, they print the link without its signed query: the Link row and the JSON url keep the address of the zip and its expiry, the zip is still downloaded and checked, and each such command says once on standard error that ham link <runId> prints the whole link. ham link <runId> prints the whole link either way. HAMH_NO_SIGNED_LINKS=1 turns it off whatever the file says, for output that a script or a log keeps.",
        )
    },
    Row {
        default: DefaultValue::Number(crate::config::RUNWAY_ASK_HOURS_DEFAULT),
        default_text: "24 hours",
        applies: Applies::Now,
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunRunwayAskHours,
            ("run", "runway_ask_hours"),
            "run.runway_ask_hours",
            Kind::Number {
                min: 0,
                max: harness_protocol::direct::MAX_MAX_RUN_S / 3600,
                unit: "hours",
            },
            "Runway ask",
            "When the runway that ham runs shows (how many hours the queued and working runs are expected to last) is below this many hours, ham runs prints one more line after it on standard error that asks for more work and names what to type: ham \"<prompt>\" <target> --direct --after <runId> to start behind the run that ends last, or ham \"<prompt>\" <target> --direct when nothing is queued. ham runs --json carries it as runwayAsk. 0 switches the ask off. ham runs --no-runway leaves out the runway and the ask.",
        )
    },
    Row {
        // The client holds the default (`ticket::same_ticket`, `warn`), as `run.compute` does for its words.
        default_text: "warn",
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunSameTicket,
            ("run", "same_ticket"),
            "run.same_ticket",
            Kind::SameTicket,
            "Same ticket",
            "What a start that names a ticket with --ref does while one of your runs of the same ticket is active: warn starts the run and prints one line on standard error that names the active run, refuse starts nothing and exits with the usage code, allow starts it and says nothing. ham reads the list of your runs once before such a start; with several backends it reads every backend. A start without --ref is never checked.",
        )
    },
    Row {
        // Issue 1304: unset joins no session, the request of before; `--session` of one start wins over it.
        default_text: "not set",
        flag: "--session",
        order: Order::FlagFile,
        wire: Some("watchSession"),
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunWatchSession,
            ("run", "watch_session"),
            "run.watch_session",
            Kind::Session,
            "Watch session",
            "The watch session every run you start joins when it is accepted: a start, ham continue and a follow-up typed in the terminal app send the name, and the stage keeps it with the run, so ham watch --session <name> reports the run even when it ended before the watch started. --session <name> on one start names another session for that run. 1 to 64 lower-case letters, digits, '.', '_' and '-', the first a letter or a digit. ham resume and /retry keep the session of the run they come from. Unset, a run joins a session only with --session.",
        )
    },
    Row {
        default_text: "none",
        wire: Some("allowedModels"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunAllowedModels,
            ("run", "allowed_models"),
            "run.allowed_models",
            Kind::Models,
            "Allowed models",
            "The models your runs may use, as ids or aliases separated by commas (opus, sonnet). A run starts only on a model of the list and never moves to a model off the list: the service refuses a start whose model is not on it, the run leaves the other models out of the routes it switches to when a model fails, and ham say --model refuses a model that is not on it, each in one sentence that names the model and the list. A model on the list counts with its other routes. Nothing set lets a run use every model, as before. The list holds for runs started after the change.",
        )
    },
    Row {
        default: DefaultValue::Bool(false),
        default_text: "off",
        wire: Some("deliveryWorkflowFiles"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunDeliveryWorkflowFiles,
            ("run", "delivery_workflow_files"),
            "run.delivery_workflow_files",
            Kind::Bool,
            "Workflow files",
            "Off (and the stage setting off), a delivery to a repository refuses a run that adds, changes or removes a file under .github/workflows/: the run ends blocked, the harness keeps its work in the saved copy (ham pull <runId> --snapshot), and the engine is told to keep such a change under .ham/held-back/ in the work tree, which the pull request and the zip then hold. On, the pull request takes such files, and its description and EVIDENCE.md name each one; a git host that runs workflow files runs them once the branch is pushed there. A root buildspec.yml stays refused either way: the pull request check runs it. A zip run takes both files whatever this key says. The stage setting HAMH_DELIVERY_WORKFLOW_FILES=on turns the same thing on for every run of a backend. A stage that predates the key refuses a start with it on, and ham names the key. A run that ham resume or /retry starts keeps the setting of the run it comes from.",
        )
    },
    Row {
        // Issue 1355: unset sends no member, and the run keeps the stage's value, so the key has no default of its own.
        default: DefaultValue::Absent,
        default_text: "the stage's value",
        flag: "--silence-minutes <minutes>",
        order: Order::FlagFile,
        wire: Some("providerSilenceS"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunSilenceMinutes,
            ("run", "silence_minutes"),
            "run.silence_minutes",
            Kind::Number {
                min: harness_protocol::direct::MIN_REQUEST_PROVIDER_SILENCE_S / 60,
                max: harness_protocol::direct::MAX_PROVIDER_SILENCE_S / 60,
                unit: "minutes",
            },
            "Silence limit",
            "Minutes the engine may go without any output before the harness cancels the prompt and tries again; a model that thinks for a long time needs more. The engine's own limit on one silent model request is this value less 120 seconds, never below 60 seconds: 60 minutes give 3,480 seconds, and 1 or 2 minutes give 60 seconds. Unset, a run gets the stage's value, 15 minutes unless the person who runs the stage changed it. --silence-minutes sets it for one run. A stage that predates the key refuses a start with it set, and ham names the key. A run that ham resume or /retry starts keeps the limit of the run it comes from.",
        )
    },
    Row {
        // Issue 1354: unset (the default) and 0 send no member, and the run holds for no check result.
        default: DefaultValue::Absent,
        default_text: "no hold",
        flag: "--check-wait <minutes>",
        order: Order::FlagFile,
        wire: Some("checkWaitS"),
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunCheckWaitMinutes,
            ("run", "check_wait_minutes"),
            "run.check_wait_minutes",
            Kind::Minutes {
                max: crate::command::MAX_INPUT_WAIT_MINUTES,
            },
            "Check wait",
            "Minutes a run waits, when it is about to deliver, for one check result from you on the head it names: it saves a copy of that head first, and ham watch names the head and the copy. Download it with ham pull <runId> --snapshot, run your own checks on it, and send the result with ham say <runId> \"<text>\" --check-result <file>: a passed result for that head lets the run deliver it, a failed one sends your text and the failures to the engine and the run goes back to work. ham runs no check itself. With no result in time the run delivers without one. 0 or unset holds for none. --check-wait sets it for one run. A stage that predates the key waits for a worker that reads it.",
        )
    },
    Row {
        // Issue 524: unset (the default) turns no engine on; the value adds no member to a request.
        default_text: "none",
        since: 1,
        group: Group::Run,
        ..row(
            Key::EnginePreview,
            ("engine", "preview"),
            "engine.preview",
            Kind::Engines,
            "Preview engines",
            "Engines on their way that you may choose before they are generally available: the ids of the engines the /engines panel says are not available yet, separated by commas. A listed engine can be chosen with --engine, default_engine, /engine and the Engine box of the New run screen, and every start on it says it is a preview. Unset, such an engine is refused. The setting never turns on an engine that is not on its way, and the stage's default engine never turns one on.",
        )
    },
    Row {
        // Issue 763: no default (the gate is off until both keys are set); no request member. The most is the most runs the report counts
        // (`MAX_CALIBRATION_RUNS`): a higher minimum could never be met.
        since: 1,
        group: Group::Interface,
        applies: Applies::Now,
        ..row(
            Key::RiskGateMinCases,
            ("risk", "gate_min_cases"),
            "risk.gate_min_cases",
            Kind::Number {
                min: 1,
                max: harness_protocol::risk_decision::MAX_CALIBRATION_RUNS,
                unit: "cases",
            },
            "Gate cases",
            "The fewest runs with a recorded risk decision that the activation gate of ham risk calibration asks for. The gate is one line of the report: met or not met, with the two minimums and the two values; it enforces nothing and changes no run. Unset, or with risk.gate_min_agreement_percent unset, the line says the gate is not set.",
        )
    },
    Row {
        // Issue 763: no default; no request member.
        since: 1,
        group: Group::Interface,
        applies: Applies::Now,
        ..row(
            Key::RiskGateMinAgreementPercent,
            ("risk", "gate_min_agreement_percent"),
            "risk.gate_min_agreement_percent",
            Kind::Number {
                min: 0,
                max: 100,
                unit: "percent",
            },
            "Gate agreement",
            "The least share, in whole percent, of runs whose newest risk decision accepts the report that the activation gate of ham risk calibration asks for. Agreement is not a claim that the report was right. The gate enforces nothing and changes no run. Unset, or with risk.gate_min_cases unset, the line says the gate is not set.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        applies: Applies::Restart,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiKeyboardEnhancement,
            ("ui", "keyboard_enhancement"),
            "ui.keyboard_enhancement",
            Kind::Bool,
            "Keyboard flags",
            "Ask the terminal at start whether it supports the keyboard enhancement flags, and turn on the first of them where it does: Shift-Enter then adds a line and Alt-Enter sends the whole box as typed, with no setting in the terminal. The flag is turned off again on every exit ham handles. A terminal that answers neither question delays the start by up to 2 seconds. Elsewhere Ctrl-J adds a line, as before. false asks nothing.",
        )
    },
    Row {
        // Issue 616: unset sends no member, and the run keeps the stage's window, so the key has no default of its own.
        default: DefaultValue::Absent,
        default_text: "the stage's value",
        wire: Some("commandWindowS"),
        since: 1,
        group: Group::Limits,
        ..row(
            Key::RunCommandWindowMinutes,
            ("run", "command_window_minutes"),
            "run.command_window_minutes",
            Kind::Number {
                min: 0,
                max: harness_protocol::direct::MAX_COMMAND_WINDOW_S / 60,
                unit: "minutes",
            },
            "Command window",
            "Minutes back that the stall rule looks for a command using CPU: a job whose CPU comes in bursts, such as a test run that waits for a timeout, still holds the rule when it used the rate over this time. 0 judges each sample interval alone. Unset, a run gets the stage's value, by default the longer of the stall window and 30 minutes. A stage that predates the key refuses a start with it set.",
        )
    },
    Row {
        default: DefaultValue::Bool(false),
        default_text: "off",
        flag: "--test-account, --no-test-account",
        order: Order::FlagFile,
        wire: Some("testAccount"),
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunTestAccount,
            ("run", "test_account"),
            "run.test_account",
            Kind::Bool,
            "Test account",
            "On, every run you start, ham continue and a follow-up of the terminal app included, asks for the stage's test-account access, which a later release uses to start test machines and builders for the run in the stage's own account. The stage gives it only to an operator principal of a stage set up with it: another caller's start is refused, and so is a start on a stage without it, each in one sentence. Off, a run asks for nothing. --test-account asks for one run and --no-test-account asks for nothing whatever this key says. A series (--every) cannot ask, and ham resume and /retry start a run that does not ask: each run asks when it starts. A stage that predates the key refuses a start that asks, and ham names --test-account and ham update.",
        )
    },
    Row {
        // Issue 1350: no default; unset, a session watch makes no no_progress transition. It rides in no request: the next `ham watch`
        // reads it, and the chat box at once.
        default: DefaultValue::Absent,
        default_text: "not set",
        applies: Applies::Now,
        flag: "--no-progress-after <minutes>",
        order: Order::FlagFile,
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunWatchNoProgressAfterMinutes,
            ("run", "watch_no_progress_after_minutes"),
            "run.watch_no_progress_after_minutes",
            Kind::Number {
                min: 1,
                max: crate::command::MAX_NO_PROGRESS_MINUTES,
                unit: "minutes",
            },
            "Watch quiet minutes",
            "The minutes from which ham watch --session reports a run whose session recorded no event for that long as a no_progress transition, a blocker, beside the stage's word that the session is silent; quiet is no loss, and a long command records nothing while it runs, so no value fits every run and the key has none. --no-progress-after <minutes> sets it for one watch and wins over the key. Unset, no no_progress transition is made, and ham watch --session --until no_progress is refused. It rides in no request.",
        )
    },
    Row {
        // Issue 578: the client holds the default (`config::dox_mode`, `on`); the value is read by `ham rules init` and `ham lifecycle init` and adds
        // no member to a request.
        default_text: "on",
        since: 1,
        group: Group::Run,
        ..row(
            Key::RunDox,
            ("run", "dox"),
            "run.dox",
            Kind::Dox,
            "DOX starter",
            "Which DOX starter `ham rules init` installs in the skill lifecycle-delivery, the text the harness writes as the root AGENTS.md of a run's repository before the first prompt: on (the DOX framework and the tree of AGENTS.md files the engine keeps, as before), off (a starter whose first line is DOX off: no root file, no child docs) or hard (on, and the root names the shipped lint scripts/dox_lint.py under Verification, which the engine copies into the repository and runs as its docs gate; the self-check reports its result). The harness adds no check. Run `ham rules init` after you change it; a starter you edited is kept.",
        )
    },
    Row {
        // Issue 1459: the client holds the default (`config::DEFAULT_LOOKUP_WAIT_S`); the line commands read it (`config::api_endpoint_lookup_wait`)
        // and it adds no member to a request.
        file_alias: Some("api_endpoint_lookup_wait_seconds"),
        default: DefaultValue::Number(crate::config::DEFAULT_LOOKUP_WAIT_S),
        default_text: "120 seconds",
        applies: Applies::Restart,
        since: 1,
        group: Group::Connection,
        ..row(
            Key::ApiEndpointLookupWaitSeconds,
            ("", "apiEndpointLookupWaitSeconds"),
            "api_endpoint_lookup_wait_seconds",
            Kind::Number {
                min: 0,
                max: crate::config::MAX_LOOKUP_WAIT_S,
                unit: "seconds",
            },
            "Address lookup wait",
            "Seconds a command keeps trying a call while the stage address does not resolve, counted from the first try. The default 120 covers a measured miss of up to about 85 seconds (issue 1459). 0 keeps the five tries of before; the terminal app keeps them always.",
        )
    },
    Row {
        default: DefaultValue::Bool(true),
        default_text: "on",
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::TagsMeaningSearch,
            ("tags", "meaning_search"),
            "tags.meaning_search",
            Kind::Bool,
            "Tags by meaning",
            "On, the tag explorer (t on the Runs screen) reads the four synonyms the stage keeps for each of your tags when it opens and when you press r, and its find line also accepts a tag when each word you type occurs in the tag or in one of its synonyms; the note names the synonym that matched. false reads no synonym and the find line matches the tag text only. A stage that keeps no synonyms yet answers with none, and the find line then matches the tag text only.",
        )
    },
    Row {
        // Issue 1475: the client holds the default (`config::failed_output_lines`, 16, the protocol's `MAX_SUMMARY_DETAILS`); the key rides in
        // no request.
        default: DefaultValue::Number(crate::config::DEFAULT_FAILED_OUTPUT_LINES),
        default_text: "16 lines",
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiFailedOutputLines,
            ("ui", "failed_output_lines"),
            "ui.failed_output_lines",
            Kind::Number {
                min: 0,
                max: crate::config::DEFAULT_FAILED_OUTPUT_LINES,
                unit: "lines",
            },
            "Failed output",
            "How many of the last lines of each failed command's output ham pull and ham watch print under the Tests line, one block per command of the clean-checkout test report that exited with a code other than 0 or timed out. The text is the report's own, redacted by the harness before it was kept. 0 prints no block. ham watch in a script prints them only when the report came before the delivery. The terminal app keeps its one Tests line.",
        )
    },
    Row {
        default: DefaultValue::Number(crate::config::DEFAULT_DECISIONS_DAYS),
        default_text: "7 days",
        applies: Applies::Now,
        since: 1,
        group: Group::Interface,
        ..row(
            Key::UiDecisionsDays,
            ("ui", "decisions_days"),
            "ui.decisions_days",
            Kind::Number {
                min: 0,
                max: 365,
                unit: "days",
            },
            "Days of decisions",
            "How many days after a run ended ham decisions still lists its open decisions. The decisions of a run that works are always listed, and one line counts what is not listed; ham decisions --all lists every one. 0 sets no limit.",
        )
    },
];

/// The tables of the file, in registry order.
pub const TABLES: [&str; 6] = ["run", "research", "ui", "engine", "risk", "tags"];

/// The table of a key name used by the reader's hints: `Some("run")` for `goal`.
pub fn table_of_key(name: &str) -> Option<&'static str> {
    ROWS.iter()
        .find(|r| !r.file.0.is_empty() && r.file.1 == name)
        .map(|r| r.file.0)
}

// ---- the locked classes ----------------------------------------------------------------------------------------------------------

/// A class of settings the harness fixes whatever a file says. `ham config show` and the Settings screen print them
/// read-only with the reason; the refusal of a key of the class says the same words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockedClass {
    /// The class as the list names it.
    pub name: &'static str,
    /// One or two words for the one-line list of the Settings screen.
    pub label: &'static str,
    /// The reason, one short text.
    pub reason: &'static str,
    /// What the class protects (`root invariants 2 and 8`).
    pub protects: &'static str,
}

/// The seven classes, in the order of the design. The label, the reason and what the class protects are the protocol's own table
/// ([`harness_protocol::direct::DENIED`]), the text that the refusal of control-api and agentd uses, so the screen, `ham config show` and a
/// refusal say the same words by construction; the name is the client's longer name of the class.
pub const LOCKED: [LockedClass; 7] = [
    locked("Credentials and identity", 0),
    locked("Provider, model, endpoint", 1),
    locked("Telemetry and update", 2),
    locked("Processes and paths", 3),
    locked("Permissions", 4),
    locked("Network", 5),
    locked("Owned elsewhere", 6),
];

const _: () = assert!(
    DENIED.len() == LOCKED.len(),
    "the client lists as many locked classes as the protocol denies"
);

const fn locked(name: &'static str, at: usize) -> LockedClass {
    LockedClass {
        name,
        label: DENIED[at].label,
        reason: DENIED[at].reason,
        protects: DENIED[at].protects,
    }
}

// ---- findings --------------------------------------------------------------------------------------------------------------------

/// How serious a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

/// What a finding is about; [`Code::as_str`] is the stable word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    TooLarge,
    Nul,
    Bom,
    TooDeep,
    Syntax,
    UnknownKey,
    UnknownTable,
    MovedKey,
    BadType,
    OutOfRange,
    DuplicateKey,
    BadVersion,
    NewerVersion,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::TooLarge => "too_large",
            Code::Nul => "nul",
            Code::Bom => "bom",
            Code::TooDeep => "too_deep",
            Code::Syntax => "syntax",
            Code::UnknownKey => "unknown_key",
            Code::UnknownTable => "unknown_table",
            Code::MovedKey => "moved_key",
            Code::BadType => "bad_type",
            Code::OutOfRange => "out_of_range",
            Code::DuplicateKey => "duplicate_key",
            Code::BadVersion => "bad_version",
            Code::NewerVersion => "newer_version",
        }
    }

    /// True when the finding means the text cannot be used as TOML at all (too large, a NUL byte, a byte-order mark, nested too deep or
    /// not TOML): the keys it left are not the file's keys, so a verb that reads or changes the file refuses it. Every other finding is
    /// about one key or table and leaves the rest of the file readable.
    pub fn is_unreadable(self) -> bool {
        matches!(
            self,
            Code::TooLarge | Code::Nul | Code::Bom | Code::TooDeep | Code::Syntax
        )
    }
}

/// One thing the reader found in `config.toml`, with the line it is on. The text never holds a value or a line of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub code: Code,
    /// 1-based line and column of the key (of the fault, for a syntax error).
    pub line: Option<usize>,
    pub column: Option<usize>,
    /// The key or table the finding names, when its name is plain enough to print.
    pub key: Option<String>,
    /// The nearest known name.
    pub suggestion: Option<String>,
    pub message: String,
}

impl Finding {
    /// `line 2, column 1: unknown key `goall` in [run]; did you mean `goal`?`
    pub fn render(&self) -> String {
        match (self.line, self.column) {
            (Some(l), Some(c)) => format!("line {l}, column {c}: {}", self.message),
            (Some(l), None) => format!("line {l}: {}", self.message),
            _ => self.message.clone(),
        }
    }
}

/// The findings of one read, in line order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Findings(Vec<Finding>);

impl Findings {
    pub(crate) fn push(&mut self, f: Finding) {
        self.0.push(f);
    }

    /// Orders the findings by line, then column; findings without a line come first.
    pub(crate) fn sort(&mut self) {
        self.0.sort_by_key(|f| (f.line, f.column));
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Finding> {
        self.0.iter()
    }

    pub fn errors(&self) -> impl Iterator<Item = &Finding> {
        self.0.iter().filter(|f| f.severity == Severity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Finding> {
        self.0.iter().filter(|f| f.severity == Severity::Warning)
    }

    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

// ---- the reference table ---------------------------------------------------------------------------------------------------------

fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}

fn code_cell(text: &str) -> String {
    if text.is_empty() {
        "none".to_string()
    } else {
        format!("`{}`", cell(text))
    }
}

fn env_cell(row: &Row) -> String {
    if row.env.is_empty() {
        return "none".to_string();
    }
    let note = match row.order {
        Order::FileOverEnv => " (the file wins)",
        Order::EnvOverFile => " (wins over the file)",
        Order::EnvForcesOff => " (forces off)",
        Order::FlagEnvFile | Order::FlagFile | Order::FileOnly => "",
    };
    format!("`{}`{note}", row.env)
}

/// How the Default cell of an engine-owned entry is written: a value of the file in code, or words for what decides while the key is absent.
#[derive(Clone, Copy)]
enum DefaultCell {
    Value(&'static str),
    Words(&'static str),
}

/// Engine-owned entries in the settings reference. They are read and edited through the engine file, not through [`Key`] or `config.toml`.
const ENGINE_REFERENCE: &[(&str, &str, &str, DefaultCell)] = &[
    (
        harness_protocol::direct::DIRECT_ENGINE,
        "context.window_tokens",
        "positive whole number or `max`",
        DefaultCell::Value(crate::engines::CONTEXT_WINDOW_DEFAULT),
    ),
    // Issue 603: the harness tool switch takes `false` only; while it is absent the stage's setting decides.
    (
        harness_protocol::direct::DIRECT_ENGINE,
        "harness_tools.enabled",
        "`false` only",
        DefaultCell::Words("the stage's setting"),
    ),
];

/// The reference table of the settings, generated from [`ROWS`] and the engine-owned entries: key, type, default, flag, environment variable
/// and when a change takes effect. `ham config docs` prints it and the user guide holds the same text between two markers.
pub fn reference_markdown() -> String {
    let mut out = String::from(
        "| Key | Type | Default | Flag | Environment variable | Takes effect |\n| --- | --- | --- | --- | --- | --- |\n",
    );
    for row in &ROWS {
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} |\n",
            row.file_name(),
            cell(&row.kind.type_text()),
            cell(row.default_text),
            code_cell(row.flag),
            env_cell(row),
            row.applies.label()
        ));
    }
    for (engine, path, kind, default) in ENGINE_REFERENCE {
        let default = match default {
            DefaultCell::Value(v) => code_cell(v),
            DefaultCell::Words(w) => cell(w),
        };
        out.push_str(&format!(
            "| `{path}` | {} (in `engines/{engine}.toml`) | {default} | none | none | next run |\n",
            cell(kind),
        ));
    }
    out
}
