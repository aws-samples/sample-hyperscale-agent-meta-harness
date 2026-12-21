//! agentd settings from the environment (defaults match the worker image layout).

use crate::packages::PackagesIndex;
use harness_protocol::direct::{
    INPUT_MARGIN_S, INPUT_MIN_WINDOW_S, MAX_AUTO_SESSIONS, MAX_INPUT_REQUESTS, MAX_INPUT_WAIT_S,
    MAX_USER_SESSIONS, OUTAGE_NOTICE_AFTER_S, REVIEW_GUARD_S,
};
use harness_protocol::runtime::RUNTIME_PORT;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Issue 864: the shortest limit of the copies the four `AGENTD_DIRECT_*_MS` settings of the copy limits give (`copy_late`,
/// `copy_git_limit`, `copy_store_limit`, `stop_copy_budget`); a whole number below it is it. It is below the shortest value the tests
/// set (400 ms), and it keeps the period of the question to the tree, which `copy_late` also sets, above zero (`tokio::time::interval_at`
/// panics on a period of zero) and at no more than ten questions a second.
pub const COPY_LIMIT_FLOOR: Duration = Duration::from_millis(100);
/// Issue 864: the longest limit of the copies those settings give; a whole number above it is it. It is the ceiling that
/// `AGENTD_DIRECT_UPLOAD_MAX_S` allows one upload (`http::UPLOAD_CEILING_MAX`, one day), and storing a copy is an upload.
pub const COPY_LIMIT_CEILING: Duration = crate::http::UPLOAD_CEILING_MAX;

/// Settings of the direct driver (`crate::direct`). The defaults are the contract's; the rest exist for tests and for the
/// kill switch of a launch setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectConfig {
    /// `AGENTD_DISABLED_TOOLS`: comma-separated tool names the engine's launch settings switch off. Empty (the default) leaves
    /// every tool on, sub-agents included, as in the core engine; the engine's helper-agent tool is the kill switch.
    pub disabled_tools: Vec<String>,
    /// `AGENTD_DIRECT_EVENTS_EVERY_MS` (default 2000).
    pub events_every: Duration,
    /// `AGENTD_DIRECT_HEARTBEAT_EVERY_MS` (default 60000).
    pub heartbeat_every: Duration,
    /// `AGENTD_LIVE_USAGE` (issue 1335; default on, `off` in any case switches it off): every plain heartbeat carries the open turn's usage so far once
    /// the session has a figure. Off, no heartbeat carries the member and the stage stores no live figure.
    pub live_usage: bool,
    /// `AGENTD_DIRECT_UPLOAD_PAUSE_MS` (default 2000): the first pause before an upload is tried again; it doubles (2, 4, 8 s).
    pub upload_retry_pause: Duration,
    /// `AGENTD_DIRECT_SNAPSHOT_EVERY_MS` (tests only): replaces the invocation's snapshot interval.
    pub snapshot_interval: Option<Duration>,
    /// `AGENTD_DIRECT_SNAPSHOT_FLOOR_MS`: replaces `snapshot::COPY_FLOOR`, the shortest time between the start of one
    /// copy and the start of a copy that a tool call asked for.
    pub snapshot_floor: Option<Duration>,
    /// `AGENTD_DIRECT_SNAPSHOT_RETRY_MS`: replaces `snapshot::COPY_RETRY`, the longest time from the start of a look
    /// that failed to the next tick of the timer.
    pub snapshot_retry: Option<Duration>,
    /// `AGENTD_DIRECT_FINAL_COPY_BUDGET_MS`: the longest the copy of a session's end may take, the wait for a copy
    /// in flight included. A copy that is not stored by then is given up, so that it never holds back the delivery that follows it.
    pub final_copy_budget: Duration,
    /// `AGENTD_DIRECT_UPLOAD_MAX_S`: the ceiling of the whole-time limit of one upload of the end of a run (the
    /// bundle, `summary.json`, the test report, a recovered bundle). The limit is 120 s and one second more for each MiB of the file
    /// (`http::UploadTime`). Seconds; below 120 is 120, above 86400 is 86400, a value that is not a whole number is the default.
    pub upload_ceiling: Duration,
    /// `AGENTD_DIRECT_COPY_LATE_MS`: replaces `snapshot::COPY_LATE_AFTER` (default 20000), how long a look of the copy
    /// task may run before the run is told that the copy is late, and with it `snapshot::TREE_ASK_EVERY`, the period of the question to the
    /// tree. Milliseconds in [`COPY_LIMIT_FLOOR`] to [`COPY_LIMIT_CEILING`] (100 to 86400000): below is the floor, above is the ceiling;
    /// unset, 0 or a value that is not a whole number is `None`, the constant.
    pub copy_late: Option<Duration>,
    /// `AGENTD_DIRECT_COPY_GIT_LIMIT_MS`: one fixed time for the git work of every look in place of `snapshot::git_limit`
    /// (default: from `snapshot::COPY_GIT_FLOOR`, 300000, up to `snapshot::COPY_GIT_LIMIT`, 3600000, after the last stored copy).
    /// Milliseconds, the same range and the same reading as `copy_late`.
    pub copy_git_limit: Option<Duration>,
    /// `AGENTD_DIRECT_COPY_STORE_LIMIT_MS`: one fixed time for storing one copy in place of `snapshot::store_limit`
    /// (default: `snapshot::COPY_STORE_LIMIT`, 30000, and one second for each `snapshot::COPY_STORE_BYTES_PER_S` of the bundle).
    /// Milliseconds, the same range and the same reading as `copy_late`.
    pub copy_store_limit: Option<Duration>,
    /// `AGENTD_DIRECT_STOP_COPY_BUDGET_MS`: replaces `snapshot::STOP_COPY_BUDGET` (default 30000), how long the copy has
    /// that agentd saves when it is asked to end. Milliseconds, the same range and the same reading as `copy_late`.
    pub stop_copy_budget: Option<Duration>,
    /// `AGENTD_DIRECT_COPY_FORM`: what the bundle of a copy of the work holds. `whole` is the whole history the copy
    /// reaches; `base` leaves out what the bundle the run started from holds. Unset, and any other word, is the form of the release
    /// (`snapshot::BundleForm::RELEASE`). The form is a constant of the release: no deploy sets the variable, and no stage setting leads to it.
    pub copy_form: crate::direct::snapshot::BundleForm,
    /// `AGENTD_DIRECT_KEEP_COMMITS`: `0` switches off the keep of the run's commits
    /// (`snapshot::Snapshotter::keep_commits`), and the looks of the copy task are those of release 5.25. Unset, and any other
    /// value, leaves it on. No deploy sets the variable, and no stage setting leads to it.
    pub keep_commits: bool,
    /// `AGENTD_DIRECT_PROVIDER_RETRIES` (default 3, at most 6): how many times the prompt is retried on the same engine session
    /// after a provider failure (the first slice of provider failover). 0 switches it off; a bad value is the default.
    pub provider_retries: u32,
    /// `AGENTD_DIRECT_RETRY_PAUSE_MS` (default 5000): the first wait before a retry; it doubles (5, 10, 20 s).
    pub provider_retry_pause: Duration,
    /// `AGENTD_DIRECT_ENGINE_STOP_RESUMES` (default 1, at most 3; 0 allowed): how many times the prompt is resumed on the same route and
    /// model after the engine ended it `cancelled` with no cancel from agentd. Such a stop
    /// never switches a route or a model. A bad value is the default. It follows `AGENTD_DIRECT_PROVIDER_RETRIES=0`: with the retry off
    /// there is no resume either.
    pub engine_stop_resumes: u32,
    /// `AGENTD_DIRECT_FAILOVER` (default on; `0`, `off`, `false` or `no` switch it off): when the request carries failover routes, switch the
    /// engine to them after the resumes on the model are spent (the second slice of provider failover). Off: the routes are ignored.
    pub failover: bool,
    /// `AGENTD_DIRECT_FAILOVER_RETRIES` (default 1, at most 3): resumes on a fallback route after a transient failure.
    pub failover_retries: u32,
    /// `AGENTD_DIRECT_SPENT_RETRIES`: resumes in all on a route whose engine already sent the failed request 2 or more
    /// times itself (ACP `data.attempts`), while the run has another usable route; the route's own budget bounds it, so 3 keeps the counts
    /// of before. A value that is no whole number is the default.
    pub spent_retries: u32,
    /// `AGENTD_DIRECT_FAILOVER_DWELL_S` (default 120): how long after the model failed it may be tried again.
    pub failover_dwell: Duration,
    /// `AGENTD_DIRECT_FAILOVER_WAIT_S` (default 30): the first wait with every route down; it grows by half each time.
    pub failover_wait: Duration,
    /// `AGENTD_DIRECT_FAILOVER_WAIT_CAP_S` (default 300): the longest such wait.
    pub failover_wait_cap: Duration,
    /// `AGENTD_DIRECT_OUTAGE_NOTICE_S` (default 1800, 1 to 86400): after this long with every route down the run raises its outage notice once
    /// and goes on waiting and probing until its deadline.
    pub outage_notice: Duration,
    /// `AGENTD_DIRECT_FAILOVER_PROBE` (default on): send a small test request to each route while every route is down, instead of a
    /// resume that carries the whole conversation.
    pub failover_probe: bool,
    /// `AGENTD_DIRECT_INPUT_WAIT_S` (default 0 = never wait, at most the longest run, 2,592,000): how long a stopped run waits for the user to answer a
    /// question. The request's `inputWaitS` replaces it when the client sends one; with neither, a run
    /// ends at its first terminal stop exactly as before. A bad value is the default.
    pub input_wait: Duration,
    /// `AGENTD_DIRECT_INPUT_MAX_REQUESTS` (default 3, at most 8; 0 never asks): questions one run may raise.
    pub input_max_requests: u32,
    /// `AGENTD_DIRECT_INPUT_MARGIN_S` (default 900, at most 3600; 0 allowed): the window is clamped to the run's remaining life less this.
    pub input_margin: Duration,
    /// `AGENTD_DIRECT_INPUT_MIN_WINDOW_S` (default 300, 1 to 3600): no question opens when the clamped window is shorter than this.
    pub input_min_window: Duration,
    /// `AGENTD_DIRECT_AUTO_SESSIONS_MAX` (default 1, at most 3; 0 switches the automatic fresh session off): fresh sessions agentd starts on its own per run.
    pub auto_sessions_max: u32,
    /// `AGENTD_DIRECT_USER_SESSIONS_MAX` (default 3, at most 8; 0 refuses the user's fresh-session answer): fresh sessions the user may ask for per run.
    pub user_sessions_max: u32,
    /// `AGENTD_DIRECT_SESSION_LOAD`: when agentd itself
    /// restarts a dead engine and the restarted engine offers `loadSession`, the session it had is loaded (`session/load`) and resumed
    /// (`direct::fresh::try_load`). Off, or when the load is not possible, the restart is a fresh session as before.
    pub session_load: bool,
    /// `AGENTD_DIRECT_CARGO_JOBS` (default 2): `CARGO_BUILD_JOBS` of the engine's session. A whole number from 1 is taken, and above 64 it is 64;
    /// anything else (0, a negative number, text, an empty value) is the default.
    pub cargo_jobs: u32,
    /// `AGENTD_CARGO_TARGET_DIR`: where the engine's cargo keeps `target/`.
    pub cargo_target: crate::direct::cargo::TargetSetting,
    /// `AGENTD_DISK_LOW_MB` (default 512, whole MiB; 0 switches the check off): the root volume counts as short of room below this much free
    /// space. Anything that is not a whole number is the default.
    pub disk_low_mb: u64,
    /// `AGENTD_WORKSPACE_LIMIT_MB` (default 960 = the mount's 1024 MiB less a 64 MiB margin; 0 switches the check off): the checkout mount
    /// counts as full at this much use. The mount reports no use, so agentd measures the folder. Anything that is not a whole number
    /// is the default.
    pub workspace_limit_mb: u64,
    /// `AGENTD_DISK_CHECK_S` (default 60, 0 to 3600; 0 switches the pruning off): seconds between two looks at the free space of the root volume
    /// while a direct run is on.
    pub disk_check: Duration,
    /// `AGENTD_DISK_PRUNE_MB` (default 1536, whole MiB; 0 switches the pruning off): the cargo target folder is pruned when the root volume has
    /// less free space than this.
    pub disk_prune_mb: u64,
    /// `AGENTD_CARGO_KEEP_MIN` (default 20, 0 to 1440 minutes; 0 switches the pruning off): a cargo unit compiled in this long is never pruned.
    pub cargo_keep: Duration,
    /// The user the marker of a session's storage and the run's folder must belong to for a read of that storage to take the
    /// marker (`direct::marker::read`): 0, the user agentd runs as in a session's machine. No variable sets it; a test, which does not
    /// run as that user, names its own.
    pub marker_owner: u32,
    /// `AGENTD_DIRECT_REVIEW_ROUND` (default on; `0`, `off`, `false` or `no` switch it off for every run): the review round. A run cannot
    /// switch on what the stage switched off; the request's `review` member can switch it off for one run.
    pub review_round: bool,
    /// `AGENTD_DIRECT_TASK_LINE` (default on; `0`, `off`, `false` or `no` switch it off for every run; issue 1301): the paragraph before the
    /// user's text in the first prompt of a run's first session that names the file where the harness keeps the request
    /// (`direct::kept_request::first_prompt_line`). The file and its engine variable do not depend on it.
    pub task_line: bool,
    /// `AGENTD_BASE_TESTS`: the base leg of the clean-checkout
    /// test report (`direct::report::base`), which runs the report's test plan on the run's base commit while the engine works and names what
    /// already fails there in the first prompt. The report's own switches (`AGENTD_REPORT_TESTS`, the request's `reportTests: false`) turn
    /// both legs off; this one turns only the base leg off.
    pub base_tests: bool,
    /// `AGENTD_DIRECT_TEST_EXTRA_LINE` (default on; `0`, `off`, `false` or `no` switch it off for every run; issue 1275): the line before the
    /// user's text in the first prompt of every session that names a declared Python test extra the session's `python3` lacks and the command
    /// that installs it (`direct::test_extra::first_prompt_line`). Off, no check runs and the first prompt is as before.
    pub test_extra_line: bool,
    /// `AGENTD_DIRECT_TEST_COMMAND_LINE` (default on; `0`, `off`, `false` or `no` switch it off for every run; issue 1441): the texts that
    /// name the run's own test command file where the harness keeps it (`direct::kept_test_command`): the paragraph before the user's text
    /// in the first prompt of every session, the sentence of a fresh session's prompt and the sentence after a compaction. The file and its
    /// engine variable do not depend on it.
    pub test_command_line: bool,
    /// `AGENTD_DIRECT_REVIEW_GUARD_S` (default 1200, 60 to 28800): the least time a run must have left for the review round to start. The
    /// request's `review.guardS` replaces it. A value outside the range, or one that is not a whole number, is the default.
    pub review_guard: Duration,
    /// `AGENTD_DIRECT_TOOL_IDLE_S` (whole seconds; at most a day; `0` switches the limit off; unset leaves each engine its own default, see
    /// `engine::watchdog`): how long a tool call may run with the engine sending no line at all before agentd cancels the prompt and
    /// starts the engine again. A value that is not a whole number is the default.
    pub tool_idle_s: Option<u64>,
    /// [`STORAGE_TEST_REFUSAL_VAR`]: the watch of the session's storage answers one test write that a
    /// tool result asked for with "no space left on device", once per session, without touching the storage; the worker's log and the
    /// notice event say that the switch made the answer. The first write of the git settings at the session's end is answered
    /// the same way, once, and the log says so; the worker repeats that write as after a refusal of the storage. Read only by a worker built for an `accounts.json` entry with the role `active` or
    /// `test` ([`storage_test_refusal`]): a build for the role `history` or for an unknown role ignores the variable. It is a
    /// variable of the worker's own process, which the stage's deploy sets, and the deploy sets it for a test stage alone: the worker
    /// never learns the stage's kind. No request member, no user setting and no file of a work tree sets it.
    pub storage_test_refusal: bool,
    /// `AGENTD_GITLEAKS_BIN` (issue 1148): the scanner the end commit runs over the untracked files it is about to add; default
    /// [`crate::leave_out::DEFAULT_GITLEAKS_BIN`], the worker image's pinned gitleaks, the delivery's version. An empty value switches the
    /// scan off (`None`), and the end commit then holds every file, as before.
    pub gitleaks_bin: Option<PathBuf>,
}

/// The variable of the switch of the live test row ([`DirectConfig::storage_test_refusal`]).
pub const STORAGE_TEST_REFUSAL_VAR: &str = "AGENTD_TEST_STORAGE_REFUSAL";

/// The role of the `accounts.json` entry this binary was built for (`active`, `history` or `test`): the selection every binary carries
/// (`harness_protocol::target`). Empty when the entry is not in the list, which no build produces.
pub fn built_for_role() -> &'static str {
    use harness_protocol::target::{ACCOUNTS, E2E_ACCOUNT, E2E_PROFILE};
    ACCOUNTS
        .iter()
        .find(|(account, _, profile, _)| *account == E2E_ACCOUNT && *profile == E2E_PROFILE)
        .map_or("", |(_, _, _, role)| role)
}

/// Whether the switch of the live test row is on for a worker built for an entry with the role `role`: the roles `active`
/// and `test` read the variable of the worker's own environment, `history` and an unknown role ignore it, and only the value `1`
/// switches it on.
pub fn storage_test_refusal(get: &impl Fn(&str) -> Option<String>, role: &str) -> bool {
    matches!(role, "active" | "test")
        && get(STORAGE_TEST_REFUSAL_VAR).is_some_and(|v| v.trim() == "1")
}

/// The line the worker writes on its log at its start when the switch of the live test row is on, so that the log of a stage
/// that carries the switch says so before any session works. `None` when the switch is off.
pub fn test_switch_start_line(direct: &DirectConfig) -> Option<String> {
    direct.storage_test_refusal.then(|| {
        format!(
            "agentd: the stage's test switch is on ({STORAGE_TEST_REFUSAL_VAR}=1): one test write of each session and the first write of the git settings at a session's end, once, are answered with a refusal, without touching the storage"
        )
    })
}

impl DirectConfig {
    pub fn from_vars(get: &impl Fn(&str) -> Option<String>) -> Self {
        let ms = |key: &str, default: u64| {
            Duration::from_millis(
                get(key)
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|v| *v > 0)
                    .unwrap_or(default),
            )
        };
        let secs = |key: &str, default: u64| {
            Duration::from_secs(
                get(key)
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .filter(|v| *v > 0)
                    .unwrap_or(default),
            )
        };
        // Whole seconds in `min..=max`: above the maximum is the maximum, a value below the minimum or one that is not a whole
        // number is the default.
        let bounded_secs = |key: &str, default: u64, min: u64, max: u64| {
            Duration::from_secs(
                get(key)
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .filter(|n| *n >= min)
                    .map_or(default, |n| n.min(max)),
            )
        };
        // A count from 0 (off) to `max`: above the maximum is the maximum, a value that is not a whole number is the default.
        let bounded_count = |key: &str, default: u32, max: u32| {
            get(key)
                .and_then(|v| v.trim().parse::<u32>().ok())
                .map_or(default, |n| n.min(max))
        };
        // A limit of the copies in milliseconds: a whole number above 0 is clamped into `COPY_LIMIT_FLOOR..=COPY_LIMIT_CEILING`;
        // unset, 0 or a value that is not a whole number is `None`, which keeps the constant of `direct::snapshot` it replaces.
        let copy_ms = |key: &str| {
            get(key)
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
                .map(|v| Duration::from_millis(v).clamp(COPY_LIMIT_FLOOR, COPY_LIMIT_CEILING))
        };
        // A switch that is on unless it says otherwise.
        let on = |key: &str| {
            !get(key).is_some_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "off" | "false" | "no"
                )
            })
        };
        Self {
            disabled_tools: get("AGENTD_DISABLED_TOOLS")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|t| {
                    !t.is_empty()
                        && t.bytes()
                            .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
                })
                .map(str::to_string)
                .collect(),
            events_every: ms("AGENTD_DIRECT_EVENTS_EVERY_MS", 2_000),
            heartbeat_every: ms("AGENTD_DIRECT_HEARTBEAT_EVERY_MS", 60_000),
            live_usage: get("AGENTD_LIVE_USAGE")
                .is_none_or(|v| !v.trim().eq_ignore_ascii_case("off")),
            upload_retry_pause: ms("AGENTD_DIRECT_UPLOAD_PAUSE_MS", 2_000),
            snapshot_interval: get("AGENTD_DIRECT_SNAPSHOT_EVERY_MS")
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
                .map(Duration::from_millis),
            snapshot_floor: get("AGENTD_DIRECT_SNAPSHOT_FLOOR_MS")
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_millis),
            snapshot_retry: get("AGENTD_DIRECT_SNAPSHOT_RETRY_MS")
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
                .map(Duration::from_millis),
            final_copy_budget: ms("AGENTD_DIRECT_FINAL_COPY_BUDGET_MS", 120_000),
            upload_ceiling: get("AGENTD_DIRECT_UPLOAD_MAX_S")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map_or(crate::http::UPLOAD_CEILING, |n| {
                    Duration::from_secs(n)
                        .clamp(crate::http::UPLOAD_FLOOR, crate::http::UPLOAD_CEILING_MAX)
                }),
            copy_late: copy_ms("AGENTD_DIRECT_COPY_LATE_MS"),
            copy_git_limit: copy_ms("AGENTD_DIRECT_COPY_GIT_LIMIT_MS"),
            copy_store_limit: copy_ms("AGENTD_DIRECT_COPY_STORE_LIMIT_MS"),
            stop_copy_budget: copy_ms("AGENTD_DIRECT_STOP_COPY_BUDGET_MS"),
            copy_form: crate::direct::snapshot::BundleForm::from_word(
                get("AGENTD_DIRECT_COPY_FORM").as_deref(),
            ),
            keep_commits: get("AGENTD_DIRECT_KEEP_COMMITS").is_none_or(|v| v.trim() != "0"),
            provider_retries: get("AGENTD_DIRECT_PROVIDER_RETRIES")
                .and_then(|v| v.trim().parse::<u32>().ok())
                .map_or(3, |n| n.min(crate::direct::retry::MAX_CONFIGURED_RETRIES)),
            provider_retry_pause: ms("AGENTD_DIRECT_RETRY_PAUSE_MS", 5_000),
            engine_stop_resumes: get("AGENTD_DIRECT_ENGINE_STOP_RESUMES")
                .and_then(|v| v.trim().parse::<u32>().ok())
                .map_or(1, |n| n.min(3)),
            tool_idle_s: get("AGENTD_DIRECT_TOOL_IDLE_S")
                .and_then(|v| v.trim().parse::<u64>().ok()),
            failover: on("AGENTD_DIRECT_FAILOVER"),
            failover_retries: get("AGENTD_DIRECT_FAILOVER_RETRIES")
                .and_then(|v| v.trim().parse::<u32>().ok())
                .map_or(1, |n| n.min(3)),
            spent_retries: get("AGENTD_DIRECT_SPENT_RETRIES")
                .and_then(|v| v.trim().parse::<u32>().ok())
                .unwrap_or(crate::direct::failover::DEFAULT_SPENT_RETRIES),
            failover_dwell: secs("AGENTD_DIRECT_FAILOVER_DWELL_S", 120),
            failover_wait: secs("AGENTD_DIRECT_FAILOVER_WAIT_S", 30),
            failover_wait_cap: secs("AGENTD_DIRECT_FAILOVER_WAIT_CAP_S", 300),
            outage_notice: bounded_secs(
                "AGENTD_DIRECT_OUTAGE_NOTICE_S",
                OUTAGE_NOTICE_AFTER_S,
                1,
                86_400,
            ),
            failover_probe: on("AGENTD_DIRECT_FAILOVER_PROBE"),
            input_wait: bounded_secs(
                "AGENTD_DIRECT_INPUT_WAIT_S",
                0,
                0,
                u64::from(MAX_INPUT_WAIT_S),
            ),
            input_max_requests: bounded_count(
                "AGENTD_DIRECT_INPUT_MAX_REQUESTS",
                MAX_INPUT_REQUESTS,
                8,
            ),
            input_margin: bounded_secs("AGENTD_DIRECT_INPUT_MARGIN_S", INPUT_MARGIN_S, 0, 3_600),
            input_min_window: bounded_secs(
                "AGENTD_DIRECT_INPUT_MIN_WINDOW_S",
                INPUT_MIN_WINDOW_S,
                1,
                3_600,
            ),
            auto_sessions_max: bounded_count(
                "AGENTD_DIRECT_AUTO_SESSIONS_MAX",
                MAX_AUTO_SESSIONS,
                3,
            ),
            user_sessions_max: bounded_count(
                "AGENTD_DIRECT_USER_SESSIONS_MAX",
                MAX_USER_SESSIONS,
                8,
            ),
            session_load: on("AGENTD_DIRECT_SESSION_LOAD"),
            cargo_jobs: get("AGENTD_DIRECT_CARGO_JOBS")
                .and_then(|v| v.trim().parse::<u32>().ok())
                .filter(|n| *n >= 1)
                .map_or(crate::direct::cargo::DEFAULT_JOBS, |n| {
                    n.min(crate::direct::cargo::MAX_JOBS)
                }),
            cargo_target: crate::direct::cargo::TargetSetting::parse(
                get("AGENTD_CARGO_TARGET_DIR").as_deref(),
            ),
            disk_low_mb: crate::direct::disk::parse_mb(
                get("AGENTD_DISK_LOW_MB").as_deref(),
                crate::direct::disk::DEFAULT_LOW_MB,
            ),
            workspace_limit_mb: crate::direct::disk::parse_mb(
                get("AGENTD_WORKSPACE_LIMIT_MB").as_deref(),
                crate::direct::disk::DEFAULT_WORKSPACE_LIMIT_MB,
            ),
            disk_check: bounded_secs("AGENTD_DISK_CHECK_S", 60, 0, 3_600),
            disk_prune_mb: crate::direct::disk::parse_mb(
                get("AGENTD_DISK_PRUNE_MB").as_deref(),
                1536,
            ),
            cargo_keep: Duration::from_secs(
                u64::from(bounded_count("AGENTD_CARGO_KEEP_MIN", 20, 1_440)) * 60,
            ),
            marker_owner: crate::direct::marker::TRUSTED_OWNER,
            review_round: on("AGENTD_DIRECT_REVIEW_ROUND"),
            task_line: on("AGENTD_DIRECT_TASK_LINE"),
            base_tests: on("AGENTD_BASE_TESTS"),
            test_extra_line: on("AGENTD_DIRECT_TEST_EXTRA_LINE"),
            test_command_line: on("AGENTD_DIRECT_TEST_COMMAND_LINE"),
            review_guard: Duration::from_secs(
                get("AGENTD_DIRECT_REVIEW_GUARD_S")
                    .and_then(|v| v.trim().parse::<u32>().ok())
                    .filter(|n| REVIEW_GUARD_S.contains(*n))
                    .map_or(u64::from(REVIEW_GUARD_S.default), u64::from),
            ),
            storage_test_refusal: storage_test_refusal(get, built_for_role()),
            gitleaks_bin: match get("AGENTD_GITLEAKS_BIN") {
                Some(v) if v.trim().is_empty() => None,
                Some(v) => Some(PathBuf::from(v.trim())),
                None => Some(PathBuf::from(crate::leave_out::DEFAULT_GITLEAKS_BIN)),
            },
        }
    }

    /// Issue 605: the whole-time limit of an upload of the end of a run: the default floor and rate under [`Self::upload_ceiling`].
    pub fn upload_time(&self) -> crate::http::UploadTime {
        crate::http::UploadTime::with_ceiling(self.upload_ceiling)
    }
}

impl Default for DirectConfig {
    fn default() -> Self {
        Self::from_vars(&|_| None)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// `AGENTD_LISTEN`, default `0.0.0.0:8080`.
    pub listen: SocketAddr,
    /// `AGENTD_PROFILES_DIR`: `engine/profiles/*.toml`.
    pub profiles_dir: PathBuf,
    /// `AGENTD_FIXTURES_ROOT`: repository root holding `fixtures/engines/<name>` (the `{fixtures}` value).
    pub fixtures_root: PathBuf,
    /// `AGENTD_TEMPLATES_ROOT`: root that profile `configEmitters` templates are relative to.
    pub templates_root: PathBuf,
    /// `AGENTD_WORKSPACE_ROOT`: session storage (`/mnt/workspace`).
    pub workspace_root: PathBuf,
    /// `AGENTD_DATA_ROOT`: local disk for engine HOME, data dirs and configs.
    pub data_root: PathBuf,
    /// `AGENTD_RUNTIME_DIR`: the credential socket.
    pub runtime_dir: PathBuf,
    /// `AGENTD_ENGINE_PATH`: colon-separated directories for engine binaries, plus the Rust toolchain's bin directory of the worker image
    /// (`AGENTD_RUST_BIN`, default [`DEFAULT_RUST_BIN`], empty switches it off), placed before the system directories.
    pub engine_path: Vec<PathBuf>,
    /// `AGENTD_EXE`: this binary, as the engine's `credential_process` calls it.
    pub agentd_exe: PathBuf,
    /// `AGENTD_ENGINE_USER` (default `agent`; empty disables): uid split when running as root.
    pub engine_user: Option<String>,
    /// `AGENTD_ENGINE_SANDBOX`: how the engine is kept out of agentd's secrets. Unset or any other value
    /// is kept as a refusal, and no engine starts.
    pub engine_sandbox: crate::sandbox::Setting,
    /// `AGENTD_ENGINE_IDENTITY`: who the engine runs as in the `landlock` mode. A value that is neither
    /// is kept as a refusal and the run ends. The `uid` mode does not read it.
    pub engine_identity: crate::sandbox::IdentitySetting,
    /// `AGENTD_NOBODY_EXEC` (default `/opt/harness/bin/ham-nobody-exec`): the helper that starts the engine on the nobody route.
    pub identity_helper: PathBuf,
    /// `AGENTD_S3_ENDPOINT`: path-style S3 endpoint (tests only).
    pub s3_endpoint: Option<String>,
    /// `AGENTD_PACKAGES_*`: the CodeArtifact repository the engine installs from.
    pub packages: Option<PackagesIndex>,
    /// `AGENTD_INTERNAL_API_ENDPOINT`: replaces the invocation's internal API URL (tests only).
    pub internal_api_endpoint: Option<String>,
    /// `AGENTD_GOPROXY` (non-blank): the stage's Go module source, which the package proxy serves to the engine's `go`
    /// tool. The runtimes stack names it on every worker runtime.
    pub goproxy: Option<String>,
    /// The direct driver's settings (`crate::direct`).
    pub direct: DirectConfig,
}

/// `AGENTD_OPEN_FILES_CAP` (default 65536; `0`, `off`, `false` or `no` leave the session's open-files limit as it is; a number from 256 to
/// 4194304 is the cap; anything else is kept as a config error and the default applies): the soft limit that `agentd serve` lowers itself to
/// when it is above, so every process it starts inherits the lower one (`crate::nofile`).
pub fn open_files_cap(get: &impl Fn(&str) -> Option<String>) -> crate::nofile::Setting {
    crate::nofile::Setting::from_value(get(crate::nofile::VAR).as_deref())
}

/// Where the worker image installs the Rust toolchain's programs (`images/tools/lang/install.sh` puts it below `lang/rust`).
pub const DEFAULT_RUST_BIN: &str = "/opt/harness/gate-tools/lang/rust/bin";

/// `path` with the Rust toolchain's bin directory in it once: before the first system directory, so the pinned toolchain wins over
/// anything in `/usr/bin`, or at the end when the list has none. `rust_bin` is `AGENTD_RUST_BIN`: unset is the image's directory, empty
/// leaves the list as it is.
fn with_rust_bin(mut path: Vec<PathBuf>, rust_bin: Option<String>) -> Vec<PathBuf> {
    let dir = PathBuf::from(rust_bin.as_deref().map_or(DEFAULT_RUST_BIN, str::trim));
    if dir.as_os_str().is_empty() || path.contains(&dir) {
        return path;
    }
    let at = path
        .iter()
        .position(|p| {
            ["/usr/local/bin", "/usr/bin", "/bin"]
                .iter()
                .any(|s| p == Path::new(s))
        })
        .unwrap_or(path.len());
    path.insert(at, dir);
    path
}

impl Config {
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Self {
        let path = |key: &str, default: &str| {
            PathBuf::from(get(key).unwrap_or_else(|| default.to_string()))
        };
        Self {
            listen: get("AGENTD_LISTEN")
                .and_then(|s| s.parse().ok())
                .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], RUNTIME_PORT))),
            profiles_dir: path("AGENTD_PROFILES_DIR", "/opt/harness/engine/profiles"),
            fixtures_root: path("AGENTD_FIXTURES_ROOT", "/opt/harness"),
            templates_root: path("AGENTD_TEMPLATES_ROOT", "/opt/harness"),
            workspace_root: path("AGENTD_WORKSPACE_ROOT", "/mnt/workspace"),
            data_root: path("AGENTD_DATA_ROOT", "/var/lib/agentd"),
            runtime_dir: path("AGENTD_RUNTIME_DIR", "/run/agentd"),
            engine_path: with_rust_bin(
                get("AGENTD_ENGINE_PATH")
                    .unwrap_or_else(|| "/opt/harness/bin:/usr/local/bin:/usr/bin:/bin".to_string())
                    .split(':')
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect(),
                get("AGENTD_RUST_BIN"),
            ),
            agentd_exe: path("AGENTD_EXE", "/opt/harness/bin/agentd"),
            engine_user: match get("AGENTD_ENGINE_USER") {
                Some(u) if u.is_empty() => None,
                Some(u) => Some(u),
                None => Some("agent".to_string()),
            },
            engine_sandbox: crate::sandbox::Setting::from_value(
                get(crate::sandbox::ENV_VAR).as_deref(),
            ),
            engine_identity: crate::sandbox::IdentitySetting::from_value(
                get(crate::sandbox::IDENTITY_VAR).as_deref(),
            ),
            identity_helper: path("AGENTD_NOBODY_EXEC", "/opt/harness/bin/ham-nobody-exec"),
            s3_endpoint: get("AGENTD_S3_ENDPOINT").filter(|s| !s.is_empty()),
            packages: PackagesIndex::from_vars(&get),
            internal_api_endpoint: get("AGENTD_INTERNAL_API_ENDPOINT").filter(|s| !s.is_empty()),
            goproxy: get("AGENTD_GOPROXY").filter(|s| !s.trim().is_empty()),
            direct: DirectConfig::from_vars(&get),
        }
    }

    /// From the process environment; `AGENTD_EXE` defaults to this executable.
    pub fn from_env() -> Self {
        let mut cfg = Self::from_vars(|k| std::env::var(k).ok());
        if std::env::var_os("AGENTD_EXE").is_none()
            // nosemgrep: current-exe -- AGENTD_EXE defaults to this executable path when unset. The path only goes into the credential_process line and is never trusted for a decision.
            && let Ok(exe) = std::env::current_exe()
        {
            cfg.agentd_exe = exe;
        }
        cfg
    }
}
