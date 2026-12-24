//! The clean-checkout test report of a direct run.
//!
//! After Cline has ended and agentd has bundled the delivered head, agentd clones that bundle into a fresh directory inside the same
//! microVM, runs the repository's own test commands there and writes a [`TestReport`]: each command, its exit code, the counts the
//! runner printed and the end of its output. The report is an observation about commands the repository names. It never changes the
//! outcome label of a run and never blocks delivery, and it does not say the tests are meaningful.
//!
//! Who writes and reads what:
//!
//! - agentd (the worker) writes `runs/<run>/agents/direct/turns/1/test-report.json` ([`crate::direct::s3::test_report_key`]), the only
//!   place the worker role may write. The worker leaves `summary` out, and a reader never trusts one a worker wrote.
//! - run-session `plan-delivery` reads that object, checks it with [`TestReport::validate`], fills `summary` with
//!   [`TestReport::summary`], copies the result to `runs/<run>/evidence/test-report.json` ([`crate::direct::s3::evidence_test_report_key`],
//!   which the packager zips into `evidence/`) and puts the [`TestReportSummary`] in `DirectEvidence.testReport`.
//! - The packager, the pull request comment, `ham pull` and the lifecycle scorer (check LC-5) read the summary through
//!   [`TestReportSummary::claim`] and [`TestReportSummary::sentence`], so the one allowed wording lives in this file.
//!
//! Wording rule: "repository tests pass in a clean checkout: N of N" appears only when every setup and test
//! step exited 0, every test step printed counts the runner's parser recognised, nothing failed and at least one test passed; N is the
//! number of tests that passed (skipped tests are counted apart and never in N). No sentence here contains a word of
//! [`crate::direct::BANNED_CLAIM_WORDS`].
//!
//! Reading rule: the report is read leniently (an unknown member is ignored); [`TestReport::validate`] bounds every string and list.
//!
//! Protocol 1.41.0: the time one command may run is a setting of the user (`StartDirectRunRequest.reportStepS`, [`report_step_s_ok`]),
//! each command records the limit it was given ([`TestStep::limit_s`]), the summary names the command that was stopped and after how many seconds
//! ([`TimedOutCommand`]), and the worker tells the event stream what the report is doing with `turn.progress` events of kind [`PROGRESS_REPORT`]
//! ([`ReportProgress`]). The events change nothing about the report and never the outcome of the run.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `TestReport.schema_version`.
pub const TEST_REPORT_SCHEMA_VERSION: u32 = 1;
/// The time one command of the report may run when neither the user nor the stage says otherwise, in seconds (protocol 1.41.0). It is the
/// default of the stage variable `AGENTD_REPORT_STEP_S`.
pub const DEFAULT_REPORT_STEP_S: u32 = 300;
/// The longest time a user or a stage may give one command of the report, in seconds: as long as a session lives
/// ([`crate::direct::MAX_DIRECT_TIMEOUT_S`]). The report still ends at the run's own deadline, so a limit longer than the time left gives the
/// command what is left.
pub const MAX_REPORT_STEP_S: u32 = crate::direct::MAX_DIRECT_TIMEOUT_S;
/// Whether `s` seconds is a time limit the report accepts for one command: 1 to [`MAX_REPORT_STEP_S`]. `StartDirectRunRequest.reportStepS`
/// is checked with it by control-api and by agentd; `TestStep.limitS` is bounded by the same range.
pub fn report_step_s_ok(s: u32) -> bool {
    (1..=MAX_REPORT_STEP_S).contains(&s)
}
/// The start of the line agentd puts at the head of the `outputTail` of a `cargo test` step it chose from the manifest of a workspace, after
/// the `NOT RUN:` line when the step has one. [`plan_note_line`] is the whole line.
pub const PLAN_NOTE_PREFIX: &str = "PLAN NOTE: ";
/// The only command a plan note is about: what the planner detects for a Cargo workspace.
pub const PLAN_NOTE_COMMAND: &str = "cargo test";

/// The line agentd writes for a workspace of `members` members: `PLAN NOTE: cargo workspace, 14 members`.
pub fn plan_note_line(members: u32) -> String {
    format!("{PLAN_NOTE_PREFIX}cargo workspace, {members} members")
}

/// The start of a head line of a test step's `outputTail` that names a service the step ran without: `NEEDS: postgres: <why it was not
/// available>`. agentd writes it, after the `NOT RUN:` line and the plan note when the step has them, and only for a test step that exited with a
/// code other than 0 while a service the repository declares was not reachable and the step's own output said it could not connect to it. The step
/// keeps its exit code, its counts and its output; the line is a reading of them. [`TestStep::needs`] reads it.
pub const NEEDS_PREFIX: &str = "NEEDS: ";
/// The start of the head line of the `outputTail` of a service step: `STAND-IN: <sentence>`. A service step is a setup step whose command starts
/// with [`SERVICE_COMMAND_PREFIX`]; its exit code says whether the report started the local server it names, and the sentence says which declared
/// Compose service the server stands in for and that the Compose container itself did not run. [`TestStep::stand_in`] reads it.
pub const STAND_IN_PREFIX: &str = "STAND-IN: ";
/// The start of the command of a service step: the image's helper that starts a local PostgreSQL or RabbitMQ in the session.
pub const SERVICE_COMMAND_PREFIX: &str = "ham-services ";
/// The start of a head line of the first step of a report that names a service of the repository's Compose file for which the report started
/// no server: `NO STAND-IN: compose service <service> (<image> in <file>) was not started: <why>; the Compose container does not
/// run`, or, behind [`MAX_NO_STAND_IN_LINES`] such lines, `NO STAND-IN: <n> more compose services were not started`. agentd writes these
/// lines behind its other head lines (the plan lines, `NEEDS:`, `STAND-IN:`) and removes a line of this form that the command printed at that
/// place, so the output of a command cannot add one. The line is a fact about the report's setup: the step keeps its exit code, its counts and
/// its output. [`TestStep::no_stand_ins`] reads the lines, and the summary turns them into detail lines and a sentence.
pub const NO_STAND_IN_PREFIX: &str = "NO STAND-IN: ";
/// The start of the head line of the first step of a report that says where its commands ran (issue 1294): `RAN IN: <folder> | TMPDIR <temp folder>`.
/// agentd writes it behind the lines of [`NO_STAND_IN_PREFIX`] and removes a line of this form that a command printed at that place, so the output of a
/// command cannot say where the report ran. [`TestStep::ran_in`] reads it, and the summary turns it into one detail line.
pub const RAN_IN_PREFIX: &str = "RAN IN: ";
/// The words between the folder and the temp folder in the line of [`RAN_IN_PREFIX`].
const RAN_IN_TMPDIR: &str = " | TMPDIR ";

/// The line agentd writes for a report whose commands ran in `work` with `tmp` as their `TMPDIR` (issue 1294).
pub fn ran_in_line(work: &str, tmp: &str) -> String {
    format!("{RAN_IN_PREFIX}{work}{RAN_IN_TMPDIR}{tmp}")
}

/// `(folder, temp folder)` of a line [`ran_in_line`] wrote: both parts are absolute paths with no control character.
fn ran_in_parts(line: &str) -> Option<(&str, &str)> {
    let (work, tmp) = line
        .strip_prefix(RAN_IN_PREFIX)?
        .split_once(RAN_IN_TMPDIR)?;
    let path = |p: &str| p.starts_with('/') && !p.chars().any(char::is_control);
    (path(work) && path(tmp)).then_some((work, tmp))
}

/// The detail line of a report that says where its commands ran (issue 1294).
fn ran_in_detail(work: &str, tmp: &str) -> String {
    format!(
        "The commands ran in {work}; their temp folder was {tmp}, so it may differ from the session's."
    )
}

/// The most services that the lines of [`NO_STAND_IN_PREFIX`] name one by one; one more line counts the others.
pub const MAX_NO_STAND_IN_LINES: usize = 8;
/// The most of those services that the details of a summary name one by one; one more detail line counts the others, so the
/// lines of the commands keep their room within [`MAX_SUMMARY_DETAILS`].
pub const MAX_NO_STAND_IN_DETAILS: usize = 3;
/// The most lines `TestReportSummary.details` holds.
pub const MAX_SUMMARY_DETAILS: usize = 16;
/// The most characters of one line of `TestReportSummary.details`.
pub const MAX_SUMMARY_DETAIL_CHARS: usize = 300;

/// The client setting that gives one command of the report its time limit, in whole minutes; `ham` sends it as `reportStepS`.
pub const REPORT_LIMIT_SETTING: &str = "run.report_command_minutes";

/// The minutes of [`REPORT_LIMIT_SETTING`] that the report's readers advise for a command stopped at a limit of `limit_s` seconds:
/// twice the larger of that limit and the stage's own ([`DEFAULT_REPORT_STEP_S`]), in whole minutes rounded up, at most the
/// largest the setting takes. A command is given the step limit or what is left of a time it shares, whichever is less, so a number based
/// on a shorter limit could lower the step limit and the same stop would come again. `None` for a limit already at [`MAX_REPORT_STEP_S`]:
/// no longer limit exists. A command that timed out and a guess listed as not run while still building get the same number for one limit.
pub fn suggested_report_minutes(limit_s: u32) -> Option<u32> {
    if limit_s >= MAX_REPORT_STEP_S {
        return None;
    }
    Some(
        limit_s
            .max(DEFAULT_REPORT_STEP_S)
            .saturating_mul(2)
            .div_ceil(60)
            .min(MAX_REPORT_STEP_S / 60),
    )
}

/// The sentence that advises `minutes` ([`suggested_report_minutes`]) for [`REPORT_LIMIT_SETTING`]:
/// ``Raise the limit with `ham config set run.report_command_minutes 10`.``
pub fn raise_limit_advice(minutes: u32) -> String {
    format!("Raise the limit with `ham config set {REPORT_LIMIT_SETTING} {minutes}`.")
}

/// How the reason of a guessed test command stopped while still building starts ([`guess_still_building_reason`]).
const GUESS_STILL_BUILDING_START: &str = "still building after ";
/// How that reason ends, after the seconds.
const GUESS_STILL_BUILDING_END: &str =
    " s; name a narrower test command in .ham/test-command or raise run.report_command_minutes";

/// The reason of a test command the harness guessed from the manifests of the tree, stopped after `after_s` seconds while its output still
/// showed build work: it names both ways out, a narrower command the repository names in `.ham/test-command` and a longer limit
/// for one command ([`REPORT_LIMIT_SETTING`]). It fits the 120 characters the summary keeps of a reason with the largest limit a step can
/// have ([`MAX_REPORT_STEP_S`]). agentd writes it on the step it lists as not run; [`guess_still_building_after_s`] reads it back.
pub fn guess_still_building_reason(after_s: u32) -> String {
    format!("{GUESS_STILL_BUILDING_START}{after_s}{GUESS_STILL_BUILDING_END}")
}

/// The seconds a reason [`guess_still_building_reason`] wrote names; `None` for any other reason. The sentence of the summary reads it to
/// give the minutes of [`suggested_report_minutes`], so the report needs no member for them and a zip of an older worker gets them too.
pub fn guess_still_building_after_s(reason: &str) -> Option<u32> {
    reason
        .strip_prefix(GUESS_STILL_BUILDING_START)?
        .strip_suffix(GUESS_STILL_BUILDING_END)?
        .parse()
        .ok()
}
/// The stage variable that sets the limit of one command when a run sets none; [`DEFAULT_REPORT_STEP_S`] is its default.
pub const REPORT_LIMIT_VARIABLE: &str = "AGENTD_REPORT_STEP_S";
/// The stage variable that turns on an overall time for one report, which the checkout and every command then share (issue 1132). A stage
/// that sets none gives the commands no shared time (issue 1296): each has its own limit, and the run's deadline is the only other bound.
pub const REPORT_BUDGET_VARIABLE: &str = "AGENTD_REPORT_BUDGET_S";
/// The time the driver gives a report step of a module that asks for no more, in seconds (issue 1296: it is no overall time of the report).
/// A report that has no overall time of its own asks the driver for the time the run has left.
pub const DEFAULT_REPORT_BUDGET_S: u32 = 480;
/// What the run's deadline keeps out of a report's time, in seconds: the report may use what is left of the run's time less this.
pub const DEADLINE_MARGIN_S: u64 = 180;
/// The client setting that sets the most hours one run may take in all (the run's deadline, issue 1296).
pub const RUN_TIME_SETTING: &str = "run.max_run_hours";
/// The start option that sets the same time for one run.
pub const RUN_TIME_OPTION: &str = "--max-run-hours";
/// The first line of a report's `reason` when the run's deadline stopped the command (issue 1296): the report may use what is left of the
/// run's time less a margin, and the command was given that. Distinct from [`REST_OF_TIME_REASON`], the stage's overall time.
pub const DEADLINE_REASON: &str = "a command was stopped at the run's deadline";
/// The `reason` of a report whose commands the run's deadline kept from all starting (issue 1296).
pub const DEADLINE_BETWEEN_REASON: &str =
    "the run's deadline ended the report before every command ran";
/// The `reason` of a report whose commands the stage's overall time kept from all starting (issue 1132).
pub const STAGE_TIME_BETWEEN_REASON: &str = "the report time limit ended before every command ran";
/// The reason of a step of a test command file that the run's deadline kept from starting (review of issue 1296): the step is listed as not run.
pub const DEADLINE_NOT_STARTED: &str = "the run's deadline came before it started";
/// The reason of a step that the overall time a stage turned on kept from starting.
pub const STAGE_TIME_NOT_STARTED: &str = "the report's overall time ran out before it started";
/// The reason of a command stopped at its own limit.
pub const OWN_LIMIT_REASON: &str = "a command was stopped at the report time limit";
/// The words of a report's `reason` when the user's cancel stopped it after a command had ended (issues 1494 and 1500): agentd writes them
/// behind [`NOT_RUN_PREFIX`] with how many commands had finished, and [`TestReport::summary`] reads them.
pub const CANCEL_STOPPED_REPORT: &str = "ham cancel stopped the report";
/// The start of the reason of a step that failed and printed the system's words for a full disk; the line follows after `: `.
pub const OUT_OF_DISK_REASON: &str = "ran out of disk";
/// The reason of a step that was not started because an earlier one filled the disk.
pub const SKIPPED_FOR_DISK_REASON: &str =
    "skipped: the session ran out of disk in an earlier command";
/// The first line of a report's `reason` when the command stopped at its limit had been given what was left of the report's overall time,
/// which was less than the limit for one command (issue 1132). agentd writes it; [`TestReportSummary::limit_note`] and the sentence of the
/// summary read it, so EVIDENCE.md and the pull request do not send the reader to the limit for one command. No wire change: `reason` is text.
pub const REST_OF_TIME_REASON: &str =
    "a command was stopped when the report's overall time ran out";
/// Steps in one report: setup and test steps together, and the most commands of one test command file (`.ham/test-command`, or
/// [`crate::api::v1::StartDirectRunRequest::test_command`]), which runs every line within it (issue 1278), less one line for each
/// service step in front of them ([`file_left_out_line`] counts those). The bound is as many outputs of [`DEFAULT_REPORT_TAIL_BYTES`]
/// as fit in [`MAX_REPORT_BYTES`] (64): the report's own size bounds a file, not a chosen count. No setting
/// raises it, because it protects the memory of the worker and of run-session, which read the whole report. That holds at the default
/// tail: the stage variable `AGENTD_REPORT_TAIL_KIB` (4 to 4096) lets the worker keep up to [`MAX_REPORT_TAIL_BYTES`] of each output, so
/// at the largest setting the worker holds up to 64 tails of 4 MiB (256 MiB, where 32 steps held 128 MiB) plus one serialized copy in
/// [`TestReport::bounded`] before it cuts them; the report run-session reads stays within [`MAX_REPORT_BYTES`]. No test measures that
/// peak. A file over the bound is refused when it is sent with the run; the repository's `.ham/test-command` runs its first
/// [`MAX_REPORT_STEPS`] commands and the report counts the others ([`file_left_out_line`]).
pub const MAX_REPORT_STEPS: usize = MAX_REPORT_BYTES / DEFAULT_REPORT_TAIL_BYTES;

/// Why a test command file over [`MAX_REPORT_STEPS`] commands is refused and no setting raises the bound: the words after the count in
/// the refusal of [`check_test_command`].
pub const REPORT_STEPS_REASON: &str = "that many outputs of the default length fill one report, which the worker and the service hold in memory, so no setting raises the bound";

/// Most test commands of a plan the report picks itself: the repository's test scripts, the last whole-suite rows of the lifecycle log and
/// the goal card's checks. A test command file the user wrote is no such plan: it runs every line up to [`MAX_REPORT_STEPS`] (issue 1278).
pub const MAX_TEST_STEPS: usize = 12;
/// The most bytes of output a step may carry: the ceiling that [`TestReport::validate`] accepts and the stage variable `AGENTD_REPORT_TAIL_KIB`
/// may reach. The end of the output is the part kept.
pub const MAX_REPORT_TAIL_BYTES: usize = 4 * 1024 * 1024;
/// Bytes of output agentd keeps per step unless the stage says otherwise (`AGENTD_REPORT_TAIL_KIB`): 256 KiB, enough for the whole output of
/// almost every suite.
pub const DEFAULT_REPORT_TAIL_BYTES: usize = 256 * 1024;
/// Characters of a command line kept.
pub const MAX_REPORT_COMMAND_CHARS: usize = 2_000;
/// Characters of a `reason`.
pub const MAX_REPORT_REASON_CHARS: usize = 1_000;
/// The largest serialized report: 16 MiB. The report is one S3 object that run-session (a Lambda function with 256 MB) reads, checks and copies,
/// so this is the bound of the readers' memory, not of what the user may read: a report over it is shortened by [`TestReport::bounded`], longest
/// tail first, until it fits.
pub const MAX_REPORT_BYTES: usize = 16 * 1024 * 1024;
/// The `reason` of the `not_run` report agentd writes when too little time is left before the run's deadline. run-session puts it in the detail
/// of `run.completed`, so a skipped report is said in the run's events; the detail begins it with a capital letter when a sentence stands
/// before it there.
pub const REPORT_SKIPPED_NO_TIME: &str =
    "test report skipped: not enough time before the run deadline";
/// Characters of the runner name in `countsFrom`.
pub const MAX_REPORT_RUNNER_CHARS: usize = 40;
/// `TestStep.counts_from` of a step agentd did not run, or whose result its environment decided (a command that needs a container runtime the
/// session does not have). Only agentd sets it; the output of a command cannot, so a repository cannot mark its own failing step as not run.
pub const NOT_RUN_MARK: &str = "not run";
/// The start of the `outputTail` of a step with [`NOT_RUN_MARK`]: the reason follows, then, for a command that was started, what it printed.
pub const NOT_RUN_PREFIX: &str = "NOT RUN: ";
/// How the reason of a step starts when agentd ran it and the runner refused the command as the lifecycle log wrote it: a word of the
/// command names no file or directory of the clean checkout, which agentd checked itself, so a repository's output alone cannot make such a step.
/// The step is no failure of the repository's tests, it keeps the claim away, and the sentence names it after the commands that ran.
pub const NOT_AS_WRITTEN: &str = "could not run as written";
/// The reason of a step whose command agentd could not read: nothing to run, a quote that is never closed, a control character, or a line
/// that `sh -n` refuses. The second line of the step's output says what the reader or the shell found, and the summary shows it beside the
/// reason ([`TestReport::summary`]).
pub const COULD_NOT_READ: &str = "could not read the command";
/// How the reason of a step starts when the install step it needs failed and it was not started: `skipped: the setup step `npm ci` failed`.
pub const SKIPPED_FOR_SETUP: &str = "skipped: the setup step ";
/// The most characters of a setup command that the reason of a step it stopped carries.
pub const MAX_SETUP_REASON_COMMAND_CHARS: usize = 120;
/// The most characters of such a reason that the summary keeps: the whole of it, so the setup it names can be read back.
const MAX_SETUP_REASON_CHARS: usize = 170;

/// The reason of a step that was not started because the setup step `command` did not give it what it needs: `skipped:
/// the setup step `npm ci` failed`, or `... could not be read` for a setup whose command was not run at all (`failed` is false). The
/// command is cut to [`MAX_SETUP_REASON_COMMAND_CHARS`] characters, with a backtick of its own as an apostrophe.
pub fn skipped_for_setup_reason(command: &str, failed: bool) -> String {
    let how = if failed {
        "failed"
    } else {
        "could not be read"
    };
    format!("{SKIPPED_FOR_SETUP}`{}` {how}", setup_in_reason(command))
}

/// A setup command as the reason of a step it stopped carries it.
fn setup_in_reason(command: &str) -> String {
    command
        .chars()
        .take(MAX_SETUP_REASON_COMMAND_CHARS)
        .map(|c| if c == '`' { '\'' } else { c })
        .collect()
}

/// The setup command that a reason [`skipped_for_setup_reason`] wrote names. `None` for any other reason, and for one that was cut.
fn setup_named(reason: &str) -> Option<&str> {
    let rest = reason.strip_prefix(SKIPPED_FOR_SETUP)?.strip_prefix('`')?;
    let (command, how) = rest.rsplit_once('`')?;
    matches!(how, " failed" | " could not be read").then_some(command)
}

/// How the reason of a step starts when the report stopped it at its time limit and lists it as not run: `stopped at its time
/// limit of 300 s`. Only a step the report added behind the model's own commands, in place of logged commands that name a part of a
/// suite, gets it. The commands of the model have run by then, so their result stands, the report stays `ran`, and the sentence names
/// the stopped command behind them.
pub const STOPPED_CHOICE: &str = "stopped at its time limit";
/// The reason of such a step that was never started because the report's time had ended.
pub const NO_TIME_FOR_CHOICE: &str = "the report's time ended before it started";
/// The start of the head line agentd writes on a test step it chose from the layout of the tree to run in place of test commands of the
/// lifecycle log that it left out: ``PLAN NOTE: in place of `<command>` ``, with `` and N more`` for more such commands.
/// [`in_place_line`] is the whole line and [`TestStep::in_place_of`] reads it. It starts like the plan note ([`PLAN_NOTE_PREFIX`]), so a
/// reader that predates it passes over it.
pub const IN_PLACE_PREFIX: &str = "PLAN NOTE: in place of ";
/// The start of the head lines agentd writes on the first step of a report whose plan left test commands of the lifecycle log out with
/// nothing in their place: ``PLAN NOTE: left out `<command>` ``, with `` and N more`` and, after `; `, the reason when it is not
/// that the report found no command for the whole suite ([`LeftOutWhy`]). One line for each reason. [`left_out_line_of`] is the whole line
/// and [`TestStep::left_out_notes`] reads the lines.
pub const LEFT_OUT_PREFIX: &str = "PLAN NOTE: left out ";
/// The most characters of the file name that a line of [`LEFT_OUT_PREFIX`] carries.
pub const MAX_PLAN_LINE_FILE_CHARS: usize = 60;
/// The most characters of the command that a line of [`IN_PLACE_PREFIX`] or [`LEFT_OUT_PREFIX`] quotes.
pub const MAX_PLAN_LINE_COMMAND_CHARS: usize = 80;

/// The line agentd writes for a step that runs in place of `command` and `more` other commands of the lifecycle log.
pub fn in_place_line(command: &str, more: usize) -> String {
    plan_line(IN_PLACE_PREFIX, command, more)
}

/// The line agentd writes for `command` and `more` other commands of the lifecycle log that the plan left out with nothing in their place
/// because the report found no command for the whole suite.
pub fn left_out_line(command: &str, more: usize) -> String {
    left_out_line_of(command, more, &LeftOutWhy::NoSuiteCommand, None)
}

/// The end of the line of [`file_left_out_line`].
const FILE_LEFT_OUT_END: &str = " commands of the test command file";

/// The head line agentd writes on the first step of a plan made from a test command file (`.ham/test-command`) that names more commands
/// than one report has steps (review of issue 1278): ``PLAN NOTE: left out <left> of <named> commands of the test command file``. The
/// report ran the first [`MAX_REPORT_STEPS`], less one for each service step the report starts in front of them (second review of
/// issue 1278: `<left>` counts those commands too); [`TestStep::file_left_out`] reads the line, and the summary's details and the
/// sentence of the Tests line count the others, so EVIDENCE.md, the pull request, `ham pull` and `ham watch` say that the file had more.
/// A file sent with the run is refused over the bound ([`check_test_command`]), so it gets the line only when service steps leave its
/// last commands no room. [`TestReport::bounded`] writes the line too when its cut to the step bound drops commands of the file.
pub fn file_left_out_line(left: usize, named: usize) -> String {
    format!("{LEFT_OUT_PREFIX}{left} of {named}{FILE_LEFT_OUT_END}")
}

/// `(left out, named)` of a line [`file_left_out_line`] wrote: the whole line in that form, both numbers printed as numbers, at least one
/// command left out and at least one run. `None` for any other line.
fn file_left_out_parts(line: &str) -> Option<(usize, usize)> {
    count_parts(
        line.strip_prefix(LEFT_OUT_PREFIX)?
            .strip_suffix(FILE_LEFT_OUT_END)?,
    )
}

/// The detail line of [`TestStep::file_left_out`] (review of issue 1278): how many commands of the test command file the report ran and
/// how many it left out, and why.
fn file_left_out_detail(left: usize, named: usize) -> String {
    format!(
        "The report took the first {} of the {named}{FILE_LEFT_OUT_END} and left out the other {left}: {}",
        named - left,
        step_bound_words()
    )
}

/// The words that close the detail lines of [`file_left_out_detail`] and [`steps_left_out_detail`], which their readers match.
fn step_bound_words() -> String {
    format!("one report holds at most {MAX_REPORT_STEPS} steps.")
}

/// The end of the line of [`steps_left_out_line`].
const STEPS_LEFT_OUT_END: &str = " steps of the report";

/// The head line [`TestReport::bounded`] writes when it cuts a report to [`MAX_REPORT_STEPS`] steps and the steps it drops are not all
/// commands of a test command file (second review of issue 1278): ``PLAN NOTE: left out <left> of <steps> steps of the report``, on the
/// first step that is no service step, behind the other lines about the plan. agentd's plans other than a test command file hold far
/// fewer steps (at most [`MAX_TEST_STEPS`] test commands with their installs), so the line is the guard for a report that has more all
/// the same; [`TestStep::steps_left_out`] reads it and the summary counts the steps in its details and its sentence.
pub fn steps_left_out_line(left: usize, steps: usize) -> String {
    format!("{LEFT_OUT_PREFIX}{left} of {steps}{STEPS_LEFT_OUT_END}")
}

/// `(left out, steps)` of a line [`steps_left_out_line`] wrote, read as [`file_left_out_parts`] reads its line.
fn steps_left_out_parts(line: &str) -> Option<(usize, usize)> {
    count_parts(
        line.strip_prefix(LEFT_OUT_PREFIX)?
            .strip_suffix(STEPS_LEFT_OUT_END)?,
    )
}

/// `<left> of <all>` as two numbers printed as numbers, at least one left out and at least one kept.
fn count_parts(text: &str) -> Option<(usize, usize)> {
    let (left, all) = text.split_once(" of ")?;
    let (left, all) = (
        printed_number::<usize>(left)?,
        printed_number::<usize>(all)?,
    );
    (left >= 1 && left < all).then_some((left, all))
}

/// The detail line of [`TestStep::steps_left_out`] (second review of issue 1278).
fn steps_left_out_detail(left: usize, steps: usize) -> String {
    format!(
        "The report kept the first {} of its {steps} steps and left out the other {left}: {}",
        steps - left,
        step_bound_words()
    )
}

/// `(left out, named)` of a detail line [`file_left_out_detail`] wrote, `None` for any other line: the sentence of the summary reads it.
fn file_left_out_detail_parts(line: &str) -> Option<(usize, usize)> {
    let rest = line
        .strip_prefix("The report took the first ")?
        .strip_suffix(step_bound_words().as_str())?
        .strip_suffix(": ")?;
    let (kept, rest) = rest.split_once(" of the ")?;
    let (named, left) = rest.split_once(&format!("{FILE_LEFT_OUT_END} and left out the other "))?;
    detail_count(kept, named, left)
}

/// `(left out, steps)` of a detail line [`steps_left_out_detail`] wrote, `None` for any other line.
fn steps_left_out_detail_parts(line: &str) -> Option<(usize, usize)> {
    let rest = line
        .strip_prefix("The report kept the first ")?
        .strip_suffix(step_bound_words().as_str())?
        .strip_suffix(": ")?;
    let (kept, rest) = rest.split_once(" of its ")?;
    let (steps, left) = rest.split_once(" steps and left out the other ")?;
    detail_count(kept, steps, left)
}

/// `(left, all)` of the three numbers of a count detail line, when they add up.
fn detail_count(kept: &str, all: &str, left: &str) -> Option<(usize, usize)> {
    let (kept, all, left) = (
        printed_number::<usize>(kept)?,
        printed_number::<usize>(all)?,
        printed_number::<usize>(left)?,
    );
    (left >= 1 && kept.checked_add(left) == Some(all)).then_some((left, all))
}

/// The detail line that takes the place of the lines the details have no room for (review of issue 1278): how many it leaves out and
/// where every step is. `steps` is false when a line about the plan is among them. The line takes one place of the room, so `n` is at
/// least 2.
fn not_listed_detail(n: usize, steps: bool) -> String {
    let what = if steps { "steps" } else { "lines" };
    format!("{n} more {what}{NOT_LISTED_END}")
}

/// The end of the line of [`not_listed_detail`], which its readers match.
const NOT_LISTED_END: &str = " are not listed here; evidence/test-report.json lists every step.";

/// Why the plan left test commands of the lifecycle log out with nothing in their place. Each such command names a part of a suite,
/// so it is no command of the plan; this says why no command of the report's own choosing stands in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeftOutWhy {
    /// The report found no command for the whole suite: the tree has no layout it knows, or the command works in another folder.
    NoSuiteCommand,
    /// A file of the tree names packages that the report does not install, so the suite would fail for want of a step that is the report's
    /// own. The line carries the name of the file when it is plain ([`plain_file_name`]).
    Packages(Option<String>),
    /// The report has a command for the whole suite of the language, and that command does not run the file the logged command names: a
    /// unittest discovery starts in other folders, or pytest does not collect the file.
    NotReached,
    /// The logged commands of the language work in more than one project folder, so one command at the root is not what the log ran.
    Projects,
    /// Review of issue 1278: the repository's test command file named `named` commands, more than one report has steps
    /// ([`MAX_REPORT_STEPS`]); the report took the first of them and left out the other `left`. Its line is [`file_left_out_line`], which
    /// names no command; [`TestStep::file_left_out`] reads it.
    PastStepBound { left: usize, named: usize },
}

/// What a line of [`LEFT_OUT_PREFIX`] says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOutNote<'a> {
    /// The last of the commands that was run.
    pub command: &'a str,
    /// The number of the other commands.
    pub more: usize,
    pub why: LeftOutWhy,
    /// What the lifecycle log said of the last run of `command`, when that run did not pass: the exit code and the number of failed
    /// tests, as far as the log gave them. The command was not run in the clean checkout, so this is the log's word alone.
    pub logged: Option<LoggedRun>,
}

/// The start of the head line agentd writes on the first step of a report for a whole-suite command of the lifecycle log that the plan
/// did not run again (`agentd::direct::report::run::not_again_line`): ``PLAN NOTE: not run again `<command>`; logged exit <code>,
/// <n> failed; passed later as `<command>` ``, and ``PLAN NOTE: not run again <n> more`` behind the first eight. The lines stand behind the
/// lines of [`IN_PLACE_PREFIX`] and [`LEFT_OUT_PREFIX`]; [`TestStep::not_again_notes`] reads them.
pub const NOT_AGAIN_PREFIX: &str = "PLAN NOTE: not run again ";

/// What a line of [`NOT_AGAIN_PREFIX`] says: a whole-suite command of the lifecycle log that failed there and that the report
/// did not run again, because a later row of the log ran the same suite and passed; or the number of other such commands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotAgainNote<'a> {
    Command {
        command: &'a str,
        /// What the log recorded for the command's last run, as the line gives it (`exit 1, 2 failed`, `exit 2`, `a failed run`).
        recorded: &'a str,
        /// The later command of the log that ran the same suite and passed.
        passed_as: &'a str,
    },
    /// The line behind the first eight: the number of the others.
    More(usize),
}

/// Whether `name` is a file name a line about the plan may carry: at most [`MAX_PLAN_LINE_FILE_CHARS`] characters, each a letter, a digit
/// or one of `._-/`. The name of a file is the repository's own text, and the line is read back word for word.
pub fn plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_PLAN_LINE_FILE_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-/".contains(c))
}

/// The line agentd writes for `command` and `more` other commands of the lifecycle log that the plan left out with nothing in their place,
/// with the reason: [`left_out_line`] for [`LeftOutWhy::NoSuiteCommand`], ``...; packages in <file>`` (or ``...; packages`` for a
/// file whose name is not plain) for [`LeftOutWhy::Packages`], ``...; not reached`` for [`LeftOutWhy::NotReached`] and
/// ``...; more than one project`` for [`LeftOutWhy::Projects`]; [`LeftOutWhy::PastStepBound`] gives the line of [`file_left_out_line`]
/// alone, whatever `command`, `more` and `logged` hold. `logged` is what the lifecycle log said of the last run of `command`: when
/// that run did not pass, the line ends ``; logged exit <code>, <n> failed`` ([`logged_words`]), so the detail line can say that the
/// command the report left out was one the log recorded as failed.
pub fn left_out_line_of(
    command: &str,
    more: usize,
    why: &LeftOutWhy,
    logged: Option<&LoggedRun>,
) -> String {
    if let LeftOutWhy::PastStepBound { left, named } = why {
        return file_left_out_line(*left, *named);
    }
    let mut line = plan_line(LEFT_OUT_PREFIX, command, more);
    match why {
        LeftOutWhy::NoSuiteCommand => {}
        LeftOutWhy::Packages(Some(file)) if plain_file_name(file) => {
            line.push_str(&format!("; packages in {file}"));
        }
        LeftOutWhy::Packages(_) => line.push_str("; packages"),
        LeftOutWhy::NotReached => line.push_str("; not reached"),
        LeftOutWhy::Projects => line.push_str("; more than one project"),
        LeftOutWhy::PastStepBound { .. } => {}
    }
    if let Some(words) = logged.and_then(logged_words) {
        line.push_str(&format!("; logged {words}"));
    }
    line
}

/// What the lifecycle log said of a run that did not pass, in the words a line about the plan and its detail line carry: `exit <code>,
/// <n> failed`; `exit <code>` for a code other than 0 with no failed tests counted; `<n> failed` when the log gave no exit code as a
/// number. `None` for a run that passed, and for one the log said nothing of.
fn logged_words(run: &LoggedRun) -> Option<String> {
    let failed = run.failed.filter(|n| *n > 0);
    match (run.exit_code, failed) {
        (Some(code), Some(failed)) => Some(format!("exit {code}, {failed} failed")),
        (Some(code), None) if code != 0 => Some(format!("exit {code}")),
        (None, Some(failed)) => Some(format!("{failed} failed")),
        _ => None,
    }
}

/// How the report ended. `off` is never written by the worker: run-session puts it in a summary when the user switched the report off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestReportStatus {
    /// Every planned step ran to its end, or a setup step failed and the steps after it were not started. A step may have failed.
    Ran,
    /// The repository names no test command and none could be detected.
    NoCommand,
    /// The report could not be made (the checkout failed, for example); `reason` says why.
    NotRun,
    /// The time limit ended the steps; the steps that finished are listed.
    TimedOut,
    /// The user switched the report off for this run (`reportTests: false`).
    Off,
}

/// What a step is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestStepRole {
    /// Installs what the test step needs (a virtual environment, `npm ci`). Not counted.
    Setup,
    /// A test command whose counts and exit code decide whether the wording may appear.
    Test,
}

/// Where a command came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestCommandSource {
    /// A line of `.ham/test-command` in the delivered tree, or of the test command file the run's request sent (`testCommand`).
    TestCommandFile,
    /// A `RUN` line of `docs/lifecycle/LOG.md`.
    LifecycleLog,
    /// A numbered check of `docs/lifecycle/GOAL.md`.
    GoalCard,
    /// A manifest of the tree (`pyproject.toml`, `package.json`, `go.mod`, ...).
    Detected,
}

/// What a runner printed. `failed` includes errors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestCounts {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
}

/// What the lifecycle log said about the same command: `RUN | <command> | exit <code> | pass <n or unknown> fail <n or unknown> | ...`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoggedRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<u32>,
}

/// One command of the report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestStep {
    pub role: TestStepRole,
    pub source: TestCommandSource,
    /// At most [`MAX_REPORT_COMMAND_CHARS`] characters.
    pub command: String,
    /// `None` when the command was stopped (time limit) or never started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub timed_out: bool,
    pub duration_ms: u64,
    /// The time limit agentd gave this command, in whole seconds rounded up: the user's or the stage's step limit, or
    /// less when the rest of the report's budget was shorter. `None` for a command never started and for a report an older agentd wrote;
    /// 1 to [`MAX_REPORT_STEP_S`] otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_s: Option<u32>,
    /// The counts the runner's summary line gave; `None` when no parser recognised the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<TestCounts>,
    /// The runner the counts were read from (`pytest`, `cargo`, ...), at most [`MAX_REPORT_RUNNER_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts_from: Option<String>,
    /// The end of the output (standard output and error together), at most [`MAX_REPORT_TAIL_BYTES`] bytes, secrets redacted.
    #[serde(default)]
    pub output_tail: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub output_truncated: bool,
    /// For a step that reruns a command of the lifecycle log: what the log said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logged: Option<LoggedRun>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl TestStep {
    /// The member count of the plan note this step carries: `Some(n)` when the step is a test step the harness chose from the manifest
    /// (source `Detected`), its command is `cargo test` and the head of its output is [`plan_note_line`] for an `n` of at least 2, after the `NOT RUN:`
    /// line when agentd marked the step as not run. agentd writes the line and removes any like it from the repository's output, and no other step is
    /// read, so the output of a command cannot make a note for a command the repository named.
    pub fn plan_note_members(&self) -> Option<u32> {
        if self.role != TestStepRole::Test
            || self.source != TestCommandSource::Detected
            || self.command != PLAN_NOTE_COMMAND
        {
            return None;
        }
        let mut lines = self.output_tail.lines();
        let first = lines.next()?;
        let line = if self.is_not_run() && first.starts_with(NOT_RUN_PREFIX) {
            lines.next()?
        } else {
            first
        };
        let digits = line
            .strip_prefix(PLAN_NOTE_PREFIX)?
            .strip_prefix("cargo workspace, ")?
            .strip_suffix(" members")?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u32>().ok().filter(|n| *n >= 2)
    }

    /// The head lines of the output after the `NOT RUN:` line and the plan note, which are agentd's own.
    fn head_lines(&self) -> impl Iterator<Item = &str> {
        let mut lines = self.output_tail.lines().peekable();
        if self.is_not_run() && lines.peek().is_some_and(|l| l.starts_with(NOT_RUN_PREFIX)) {
            lines.next();
        }
        while lines
            .peek()
            .is_some_and(|l| l.starts_with(PLAN_NOTE_PREFIX))
        {
            lines.next();
        }
        lines
    }

    /// The services this step ran without, as `(name, why)`: the `NEEDS:` lines at the head of the output of a test step that ran and
    /// exited with a code other than 0. A step that exited 0, one that was not run, a timed-out step and a setup step have none, so the output of a
    /// command cannot add a need to a step that passed, and a repository that prints such a line in the middle of its output adds nothing.
    pub fn needs(&self) -> Vec<(&str, &str)> {
        if self.role != TestStepRole::Test
            || self.is_not_run()
            || self.timed_out
            || self.exit_code.is_none_or(|c| c == 0)
        {
            return Vec::new();
        }
        self.head_lines()
            .map_while(|l| l.strip_prefix(NEEDS_PREFIX))
            .filter_map(|rest| rest.split_once(": "))
            .collect()
    }

    /// The sentence of a service step: the `STAND-IN:` line at the head of the output of a setup step whose command starts with
    /// [`SERVICE_COMMAND_PREFIX`].
    pub fn stand_in(&self) -> Option<&str> {
        if self.role != TestStepRole::Setup || !self.command.starts_with(SERVICE_COMMAND_PREFIX) {
            return None;
        }
        self.head_lines()
            .find_map(|l| l.strip_prefix(STAND_IN_PREFIX))
    }

    /// The services of the repository's Compose file for which the report started no server: the text of the lines
    /// [`NO_STAND_IN_PREFIX`] behind agentd's other head lines (the `NOT RUN:` line, the plan lines, `NEEDS:` and `STAND-IN:` lines). The
    /// reading ends at the first line of another form, so a line of this form further down in the output is the command's and is not read.
    /// The summary reads them on the first step of a report only.
    pub fn no_stand_ins(&self) -> Vec<&str> {
        let mut lines = self.output_tail.lines().peekable();
        if self.is_not_run() && lines.peek().is_some_and(|l| l.starts_with(NOT_RUN_PREFIX)) {
            lines.next();
        }
        while lines.peek().is_some_and(|l| {
            l.starts_with(PLAN_NOTE_PREFIX)
                || l.starts_with(NEEDS_PREFIX)
                || l.starts_with(STAND_IN_PREFIX)
        }) {
            lines.next();
        }
        lines
            .map_while(|l| l.strip_prefix(NO_STAND_IN_PREFIX))
            .filter(|rest| !rest.trim().is_empty())
            .collect()
    }

    /// Where the report's commands ran, as `(folder, temp folder)` (issue 1294): the line [`ran_in_line`] behind the lines of [`TestStep::no_stand_ins`].
    /// The reading ends at the first line of another form, so a line of this form further down in the output is the command's and is not read.
    /// The summary reads it on the first step of a report only.
    pub fn ran_in(&self) -> Option<(&str, &str)> {
        let mut lines = self.output_tail.lines().peekable();
        if self.is_not_run() && lines.peek().is_some_and(|l| l.starts_with(NOT_RUN_PREFIX)) {
            lines.next();
        }
        while lines.peek().is_some_and(|l| {
            l.starts_with(PLAN_NOTE_PREFIX)
                || l.starts_with(NEEDS_PREFIX)
                || l.starts_with(STAND_IN_PREFIX)
                || l.starts_with(NO_STAND_IN_PREFIX)
        }) {
            lines.next();
        }
        ran_in_parts(lines.next()?)
    }

    /// The lines of the output from the place where agentd writes its lines about the plan: after the `NOT RUN:` line of a step it
    /// marked as not run and after the note of a Cargo workspace ([`TestStep::plan_note_members`]).
    fn plan_lines(&self) -> impl Iterator<Item = &str> {
        let mut lines = self.output_tail.lines().peekable();
        if self.is_not_run() && lines.peek().is_some_and(|l| l.starts_with(NOT_RUN_PREFIX)) {
            lines.next();
        }
        if self.plan_note_members().is_some() {
            lines.next();
        }
        lines
    }

    /// The commands of the lifecycle log this step ran in place of, as the last one run and the number of the others: the line
    /// [`in_place_line`] at the head of the output of a test step the harness chose from the layout of the tree (source `Detected`). agentd writes
    /// the line at that place and removes a line of that form that the repository printed there, and no other step and no other place is read,
    /// so the output of a command cannot say what a step stands for. A line that is not in the form agentd writes gives `None`.
    pub fn in_place_of(&self) -> Option<(&str, usize)> {
        if self.role != TestStepRole::Test || self.source != TestCommandSource::Detected {
            return None;
        }
        plan_line_parts(self.plan_lines().next()?, IN_PLACE_PREFIX)
    }

    /// The commands of the lifecycle log the plan left out with nothing in their place, one note for each reason: the lines
    /// [`left_out_line_of`] at the head of the output, after the line of [`TestStep::in_place_of`] when the step has one. agentd writes them
    /// on the first step of a report and removes a line of that form that the repository printed at that place of any step. The reading
    /// ends at the first line that is not wholly in the form agentd writes. A service step, whose output is the report's own helper's,
    /// has none.
    pub fn left_out_notes(&self) -> Vec<LeftOutNote<'_>> {
        if self.command.starts_with(SERVICE_COMMAND_PREFIX) {
            return Vec::new();
        }
        let mut lines = self.plan_lines().peekable();
        if lines.peek().is_some_and(|l| l.starts_with(IN_PLACE_PREFIX)) {
            lines.next();
        }
        lines.map_while(left_out_parts).collect()
    }

    /// The first of [`TestStep::left_out_notes`], as the last command run and the number of the others.
    pub fn left_out(&self) -> Option<(&str, usize)> {
        self.left_out_notes().first().map(|n| (n.command, n.more))
    }

    /// The commands of a test command file past the step bound that the report left out (review of issue 1278), as `(left out, named)`:
    /// the line [`file_left_out_line`] behind the other lines about the plan ([`TestStep::in_place_of`], [`TestStep::left_out_notes`],
    /// [`TestStep::not_again_notes`]). agentd writes it on the first step of the plan and removes a line that starts like it
    /// ([`LEFT_OUT_PREFIX`]) at the head of every step, so a command cannot add one. A service step has none, and a line whose numbers
    /// do not add up (no command left out, or none run) is not agentd's.
    pub fn file_left_out(&self) -> Option<(usize, usize)> {
        let (lines, _) = self.count_lines();
        lines.iter().find_map(|(_, l)| file_left_out_parts(l))
    }

    /// The steps of a report that [`TestReport::bounded`] cut past the step bound (second review of issue 1278), as `(left out, steps)`:
    /// the line [`steps_left_out_line`] behind the line of [`TestStep::file_left_out`], or in its place when the step has none. A service
    /// step has none, and a line whose numbers do not add up is not the harness's.
    pub fn steps_left_out(&self) -> Option<(usize, usize)> {
        let (lines, _) = self.count_lines();
        lines.iter().find_map(|(_, l)| steps_left_out_parts(l))
    }

    /// The lines that count what the report left out (second review of issue 1278): the line of [`TestStep::file_left_out`] and the
    /// line of [`TestStep::steps_left_out`], each with its index among the lines of the output, in the order they are read; and the
    /// index of the line where such a line stands or is written, behind the other lines about the plan. A service step has none, and
    /// its index is 0.
    fn count_lines(&self) -> (Vec<(usize, &str)>, usize) {
        if self.command.starts_with(SERVICE_COMMAND_PREFIX) {
            return (Vec::new(), 0);
        }
        let mut lines = self.output_tail.lines().enumerate().peekable();
        if self.is_not_run()
            && lines
                .peek()
                .is_some_and(|(_, l)| l.starts_with(NOT_RUN_PREFIX))
        {
            lines.next();
        }
        if self.plan_note_members().is_some() {
            lines.next();
        }
        if lines
            .peek()
            .is_some_and(|(_, l)| l.starts_with(IN_PLACE_PREFIX))
        {
            lines.next();
        }
        while lines
            .peek()
            .is_some_and(|(_, l)| left_out_parts(l).is_some())
        {
            lines.next();
        }
        while lines
            .peek()
            .is_some_and(|(_, l)| not_again_parts(l).is_some())
        {
            lines.next();
        }
        let mut found = Vec::new();
        if let Some(&(i, l)) = lines.peek()
            && file_left_out_parts(l).is_some()
        {
            found.push((i, l));
            lines.next();
        }
        if let Some(&(i, l)) = lines.peek()
            && steps_left_out_parts(l).is_some()
        {
            found.push((i, l));
            lines.next();
        }
        let at = match found.first() {
            Some((i, _)) => *i,
            None => lines
                .peek()
                .map_or(self.output_tail.lines().count(), |(i, _)| *i),
        };
        (found, at)
    }

    /// The whole-suite commands of the lifecycle log that the plan did not run again: the lines of
    /// [`NOT_AGAIN_PREFIX`] at the head of the output, behind the lines of [`TestStep::in_place_of`] and [`TestStep::left_out_notes`].
    /// agentd writes them on the first step of a report and removes a line of that form that the repository printed at that place. The
    /// reading ends at the first line that is not wholly in the form agentd writes. A service step has none.
    pub fn not_again_notes(&self) -> Vec<NotAgainNote<'_>> {
        if self.command.starts_with(SERVICE_COMMAND_PREFIX) {
            return Vec::new();
        }
        let mut lines = self.plan_lines().peekable();
        if lines.peek().is_some_and(|l| l.starts_with(IN_PLACE_PREFIX)) {
            lines.next();
        }
        while lines.peek().is_some_and(|l| left_out_parts(l).is_some()) {
            lines.next();
        }
        lines.map_while(not_again_parts).collect()
    }

    /// A step that was not run: no exit code, no counts, and `NOT RUN: <reason>` in the output.
    pub fn not_run(
        role: TestStepRole,
        source: TestCommandSource,
        command: &str,
        reason: &str,
        logged: Option<LoggedRun>,
    ) -> Self {
        Self {
            role,
            source,
            command: command.to_string(),
            exit_code: None,
            timed_out: false,
            duration_ms: 0,
            limit_s: None,
            counts: None,
            counts_from: Some(NOT_RUN_MARK.to_string()),
            output_tail: format!("{NOT_RUN_PREFIX}{reason}"),
            output_truncated: false,
            logged,
        }
    }

    /// Whether agentd marked this step as not run ([`NOT_RUN_MARK`]). Such a step is neither a pass nor a failure.
    pub fn is_not_run(&self) -> bool {
        !self.timed_out && self.counts_from.as_deref() == Some(NOT_RUN_MARK)
    }

    /// The step was stopped at its limit while the end of its output showed build work and no test that began:
    /// it gave no test result, so its line in the summary's details says so in place of "timed out". The members that count
    /// steps (`failedCommand`, `testCommandOutcomes`) keep their published meaning and count it as stopped.
    pub fn stopped_building(&self) -> bool {
        self.timed_out && stopped_while_building(&self.output_tail)
    }

    /// The reason of a step that was not run: the first line of its output after [`NOT_RUN_PREFIX`].
    pub fn not_run_reason(&self) -> Option<&str> {
        let rest = self.output_tail.strip_prefix(NOT_RUN_PREFIX)?;
        Some(rest.lines().next().unwrap_or(rest))
    }
}

/// `test-report.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    /// [`TEST_REPORT_SCHEMA_VERSION`].
    pub schema_version: u32,
    pub run_id: String,
    /// The delivered head the clean checkout was made at.
    pub head_sha: String,
    pub status: TestReportStatus,
    /// Why the report is `no_command`, `not_run` or `timed_out`; at most [`MAX_REPORT_REASON_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub duration_ms: u64,
    pub steps: Vec<TestStep>,
    /// Filled by run-session from the steps ([`TestReport::summary`]); the worker leaves it out and a reader never trusts a worker's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<TestReportSummary>,
}

/// How the reason of a `no_command` report starts when it lists where the report looked: the card sentence carries such a reason, and an older
/// reason that only repeats that no command was found is left out of it.
pub const NO_COMMAND_LOOKED_FOR: &str = "it looked for ";
/// How the reason of a `no_command` report starts when the report found test files and did not run them: a plain Python layout whose
/// packages are named by a file the report has no install step for. The card sentence then says that the tests were not run, and the reason.
pub const NO_COMMAND_FOUND_TESTS: &str = "it found ";

/// The first line of a summary's `reason` when the command that was stopped at its limit was still building: the end of its output held a
/// line that a build or a package download prints and no line of a test that began ([`stopped_while_building`]), every program the command
/// starts is a runner that prints such a line when its tests begin ([`announces_tests`]), and the report kept the whole output of the command
/// (`outputTruncated` is false), so the missing line shows that no test began. The summary carries the fact in this member, which every reader
/// of the summary has, so EVIDENCE.md, the pull request and `ham pull` say the same.
pub const STILL_BUILDING_REASON: &str =
    "the command was still building when it was stopped: its output shows no test that began";

/// The first line of a summary's `reason` when the end of the stopped command's output held a build line and no test line the reading knows, and
/// that does not show that no test began: the command starts a program whose tests may begin without such a line (mocha's check marks, the dots
/// of `pytest -q`, the go tool, which holds a package's lines back, a Maven plugin, a script), or the start of the output was cut off. The output
/// shows build work, and whether a test began is not known, so the sentence does not say that none did.
pub const BUILD_WORK_REASON: &str = "the command was stopped while the end of its output showed build work: whether a test began is not known";

/// The first line of a summary's `reason` when the command stopped had been given what was left of the report's overall time
/// ([`REST_OF_TIME_REASON`], issue 1132) and was still building. The summary keeps both facts: the
/// sentence says that the shared time ran out and that no test began, and the note of EVIDENCE.md names the shared time. A reader that does
/// not know the line gives the plain sentence of a stopped command. No wire change: `reason` is text.
pub const REST_OF_TIME_STILL_BUILDING_REASON: &str = "the report's overall time ran out while the command was still building: its output shows no test that began";

/// The same for a command whose output ended in build work while whether a test began is not known ([`BUILD_WORK_REASON`]).
pub const REST_OF_TIME_BUILD_WORK_REASON: &str = "the report's overall time ran out while the end of the command's output showed build work: whether a test began is not known";

/// The same two facts for a command stopped at the run's deadline ([`DEADLINE_REASON`], issue 1296).
pub const DEADLINE_STILL_BUILDING_REASON: &str = "the run's deadline came while the command was still building: its output shows no test that began";

/// The deadline form of [`REST_OF_TIME_BUILD_WORK_REASON`].
pub const DEADLINE_BUILD_WORK_REASON: &str = "the run's deadline came while the end of the command's output showed build work: whether a test began is not known";

/// What stopped a command or ended a report (issue 1296): each cause has its own reason, its own words and its own setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopCause {
    /// The limit for one command ([`REPORT_LIMIT_SETTING`], [`REPORT_LIMIT_VARIABLE`]).
    OwnLimit,
    /// The overall time a stage turned on ([`REPORT_BUDGET_VARIABLE`]).
    StageTime,
    /// The run's deadline ([`RUN_TIME_SETTING`], [`RUN_TIME_OPTION`]).
    Deadline,
}

/// The cause the first line of a report's `reason` names, and whether that reason is one of a command stopped in build work.
fn stop_cause_of(reason: &str) -> Option<StopCause> {
    match reason {
        OWN_LIMIT_REASON | STILL_BUILDING_REASON | BUILD_WORK_REASON => Some(StopCause::OwnLimit),
        REST_OF_TIME_REASON
        | REST_OF_TIME_STILL_BUILDING_REASON
        | REST_OF_TIME_BUILD_WORK_REASON
        | STAGE_TIME_BETWEEN_REASON => Some(StopCause::StageTime),
        DEADLINE_REASON
        | DEADLINE_STILL_BUILDING_REASON
        | DEADLINE_BUILD_WORK_REASON
        | DEADLINE_BETWEEN_REASON => Some(StopCause::Deadline),
        _ => None,
    }
}

/// Whether `reason` (the first line) says that the stage's overall time or the run's deadline stopped the last command (issue 1296): the
/// report ended there, and the command it names is the last one that ran.
fn ends_the_report(reason: &str) -> bool {
    matches!(
        reason,
        REST_OF_TIME_REASON
            | REST_OF_TIME_STILL_BUILDING_REASON
            | REST_OF_TIME_BUILD_WORK_REASON
            | DEADLINE_REASON
            | DEADLINE_STILL_BUILDING_REASON
            | DEADLINE_BUILD_WORK_REASON
    )
}

/// The starts of the lines a build or a package download prints before any test runs: cargo, the go tool, Maven and Gradle.
const BUILD_LINE_STARTS: &[&str] = &[
    "Compiling ",
    "Checking ",
    "Building ",
    "Downloading ",
    "Downloaded ",
    "Updating ",
    "Locking ",
    "Adding ",
    "Blocking waiting for file lock",
    "Documenting ",
    "Fetching ",
    "go: downloading ",
    "go: finding ",
    "go: extracting ",
    "[INFO] Download",
    "[INFO] Compiling ",
    "[INFO] Building ",
    "> Task :compile",
];

/// The starts of the lines a test runner prints once its tests begin, and cargo's line that the build is over. Maven's lines are read with and
/// without the level it puts in front (`[INFO]  T E S T S`, `[INFO] Running com.example.FooTest`, `[ERROR] Tests run: 3, Failures: 1`).
const TEST_LINE_STARTS: &[&str] = &[
    "Finished ",
    "Running ",
    "Doc-tests ",
    "running ",
    "test result:",
    "test ",
    "=== RUN",
    "--- PASS",
    "--- FAIL",
    "ok ",
    "FAIL",
    "PASS",
    "collected ",
    "T E S T S",
    "Tests run:",
    "> Task :test",
];

/// The levels Maven puts in front of a line.
const MAVEN_LEVELS: [&str; 3] = ["[INFO] ", "[WARNING] ", "[ERROR] "];

/// Whether `l`, a line without its leading spaces, is one a runner prints once its tests begin: a start of [`TEST_LINE_STARTS`] (after Maven's
/// level, when the line has one), pytest's `test session starts`, or the start of a Gradle test task of any project (`> Task:app:test`). agentd
/// reads the lines of a running command with it.
pub fn is_test_line(l: &str) -> bool {
    let core = MAVEN_LEVELS
        .iter()
        .find_map(|level| l.strip_prefix(level))
        .map_or(l, str::trim_start);
    TEST_LINE_STARTS.iter().any(|p| core.starts_with(p))
        || l.contains("test session starts")
        || (l.starts_with("> Task :") && l.contains(":test"))
}

/// Whether `l`, a line without its leading spaces, is one a build or a package download prints: a start of [`BUILD_LINE_STARTS`], or the start of
/// a Gradle compile task of any project (`> Task:app:compileJava`). agentd reads the lines of a running command with it.
pub fn is_build_line(l: &str) -> bool {
    BUILD_LINE_STARTS.iter().any(|p| l.starts_with(p))
        || (l.starts_with("> Task :") && l.contains(":compile"))
}

/// Whether the end of a stopped command's output shows build work and no test: at least one build line ([`BUILD_LINE_STARTS`]) and no line
/// of a test that began ([`TEST_LINE_STARTS`], or pytest's `test session starts`). An empty or unknown output is not called building. The lines
/// are the ones this reading knows: whether their absence shows that no test began depends on the command ([`announces_tests`]).
pub fn stopped_while_building(tail: &str) -> bool {
    let mut build = false;
    for line in tail.lines() {
        let l = line.trim_start();
        if is_test_line(l) {
            return false;
        }
        build |= is_build_line(l);
    }
    build
}

/// Whether every program `command` starts is a runner that always prints a line this reading knows before its first test runs, so that a whole
/// output with build lines and none of those lines shows that no test began. That runner is cargo: `cargo test`, `cargo nextest` and
/// cargo's build commands, after a `+toolchain` word when there is one. Cargo builds everything first and prints `Finished` and `Running`
/// before it starts a test binary, and the test binary prints `running N tests`.
///
/// No other runner is taken: `go test` prints nothing for a package until the package is done and, for several packages, holds the lines of
/// `-v` back until then; Maven and Gradle run tests through plugins and tasks of any name; a script, `make`, `npm`, `pytest` or `timeout` may
/// start any program. The segments of `&&`, `||` and `;` are read one by one, a `cd` and `NAME=value` prefixes are passed over, and the
/// program is known by the last part of its path. A pipe hands the lines to another program and a redirect sends them where the report does
/// not read, so both give `false`, and so does a command with no program.
pub fn announces_tests(command: &str) -> bool {
    let mut any = false;
    let segments = command
        .split("&&")
        .flat_map(|s| s.split("||"))
        .flat_map(|s| s.split(';'));
    for segment in segments {
        if segment.contains(['|', '>', '<']) {
            return false;
        }
        let mut words = segment.split_whitespace().skip_while(|w| {
            w.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        });
        let Some(program) = words.next() else {
            continue;
        };
        let known = match program.rsplit('/').next().unwrap_or(program) {
            "cd" => continue,
            "cargo" => matches!(
                words.find(|w| !w.starts_with('+')),
                Some("test" | "nextest" | "build" | "check" | "clippy" | "fetch")
            ),
            _ => false,
        };
        if !known {
            return false;
        }
        any = true;
    }
    any
}

/// The command a report stopped at its time limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimedOutCommand {
    /// At most [`MAX_REPORT_COMMAND_CHARS`] characters.
    pub command: String,
    /// The limit the command was given, in whole seconds: [`TestStep::limit_s`] when the worker recorded it, else the time the command ran,
    /// to the nearest second. Never 0.
    pub after_s: u32,
}

/// How many test commands of a report ran and how many of them failed (protocol 1.69.0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestCommandOutcomes {
    /// The test steps that ran: they exited or were stopped at their time limit. A step that was not run is not one of them.
    pub run: u32,
    /// The test steps among them that did not exit 0, or were stopped at their time limit.
    pub failed: u32,
}

/// The counts of the test commands that have counts, when more than one test command ran and some of them have none (protocol 1.69.0).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PartialCounts {
    /// The test steps that ran and have counts.
    pub counted: u32,
    /// Their counts, combined by the rule of [`TestReportSummary::counts`].
    pub counts: TestCounts,
    /// The command of the first test step that ran and has no counts, at most [`MAX_REPORT_COMMAND_CHARS`] characters.
    pub uncounted_command: String,
}

/// What a reader needs without the steps: carried in `DirectEvidence.testReport`, in the pull request comment and by `ham pull`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestReportSummary {
    pub status: TestReportStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Setup and test steps that ran to an exit.
    pub steps_run: u32,
    /// Every setup and test step exited 0 and none timed out, and at least one test step exists.
    pub all_exit_zero: bool,
    /// The first exit code that was not 0 among the setup and test steps; else the exit code of the last test step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// A setup step failed, so no test step ran after it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub setup_failed: bool,
    /// The command of the first setup or test step that did not exit 0 (or timed out), at most [`MAX_REPORT_COMMAND_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_command: Option<String>,
    /// The first command that was stopped at its time limit, with the seconds it was given. `None` when no command
    /// timed out, also for a report whose time ran out between two commands. Computed from the steps by every reader, so an older report
    /// has it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_out: Option<TimedOutCommand>,
    /// The counts of the test steps, present only when every test step has counts.
    /// Steps of one runner stand for the largest of each count among them, except pytest steps that each name test files and no file twice
    /// (protocol 1.69.0), which are added. The counts of different runners are added, and runners that report the same counts count once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<TestCounts>,
    /// Protocol 1.69.0: the errors pytest printed when it stopped while collecting the tests (`Interrupted: 381 errors during
    /// collection`), for the first failing test step that has no counts and whose output says so ([`collection_stop`]). pytest ran no test
    /// then, so the errors are said as errors and never as failed tests. Absent for every other report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_errors: Option<u32>,
    /// Protocol 1.69.0: how many test commands ran and how many of them failed, present only when more than one test command ran. The
    /// sentence then counts the commands that failed and gives the counts of the first of them alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_command_outcomes: Option<TestCommandOutcomes>,
    /// Protocol 1.69.0: the counts of the step `failedCommand` names, when more than one test command ran and that step is a test step
    /// with counts. `counts` stands for all the test steps; these are that one command's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_command_counts: Option<TestCounts>,
    /// Protocol 1.69.0: the counts of the test steps that have counts, present only when more than one test command ran, `counts` is absent
    /// because some test step has none, and at least one test step has counts. `counts` and the claim still need the counts of every test
    /// step; the sentence shows these and names the first command without counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_counts: Option<PartialCounts>,
    /// The first test command, at most [`MAX_REPORT_COMMAND_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub duration_ms: u64,
    /// The services the first failing step ran without ([`TestStep::needs`]); empty for every other report.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// The services the report started in place of the Compose services the repository declares, by name (`postgres`): the service steps that
    /// exited 0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services_started: Vec<String>,
    /// The lines EVIDENCE.md prints under the sentence, one fact each, derived from the steps: what each service step did and what each test
    /// step did and needed. At most [`MAX_SUMMARY_DETAILS`] lines of [`MAX_SUMMARY_DETAIL_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
}

impl TestReport {
    /// A report that checked nothing: the status and the reason alone.
    pub fn without_steps(
        run_id: &str,
        head_sha: &str,
        status: TestReportStatus,
        reason: Option<String>,
    ) -> Self {
        Self {
            schema_version: TEST_REPORT_SCHEMA_VERSION,
            run_id: run_id.to_string(),
            head_sha: head_sha.to_string(),
            status,
            reason,
            started_at: None,
            duration_ms: 0,
            steps: Vec::new(),
            summary: None,
        }
    }

    /// The summary of the steps. Pure: the same steps always give the same summary, whatever `summary` holds.
    ///
    /// Counts are present only when every test step has counts. When more than one test command ran and only some have counts, those
    /// counts are in `partial_counts`, combined by the same rule, with the first test command that has none.
    /// Steps are grouped by runner name, with unnamed steps forming a separate group.
    /// Each group's passed, failed, and skipped counts are the largest corresponding values reported by its steps, except a pytest group
    /// whose steps each name test files and no file twice: its counts are added ([`pytest_files`]). A unittest group whose steps each
    /// discover a folder that no other step's folder equals or holds ([`unittest_dir`], issue 1401) adds its counts too.
    /// Group counts are added, with identical triples included once.
    /// Step order does not affect the result.
    /// The result is bounded by the largest step and the sum of all steps.
    ///
    /// A step marked not run ([`TestStep::is_not_run`]) is neither a pass nor a failure: it does not count as run, it is not the failing
    /// command, it gives no exit code and it fails no setup, and it keeps `all_exit_zero` (and so the claim) away, because a command that
    /// did not run shows nothing. The summary's `reason` then names the first such command and why (`NOT RUN:...`) when the report has none;
    /// a command that could not run as written is named only when no command was left out for another reason.
    ///
    /// `setup_failed` holds when the first step that did not exit 0 is a setup step: the tests that need it did not run, and a test that
    /// failed before it leads the sentence instead.
    pub fn summary(&self) -> TestReportSummary {
        let ran: Vec<&TestStep> = self.steps.iter().filter(|s| !s.is_not_run()).collect();
        let not_run: Vec<&TestStep> = self.steps.iter().filter(|s| s.is_not_run()).collect();
        let tests: Vec<&TestStep> = ran
            .iter()
            .copied()
            .filter(|s| s.role == TestStepRole::Test)
            .collect();
        let zero = |s: &TestStep| s.exit_code == Some(0) && !s.timed_out;
        let first_failing = ran.iter().copied().find(|s| !zero(s));
        let exit_code = ran
            .iter()
            .find_map(|s| s.exit_code.filter(|c| *c != 0))
            .or_else(|| tests.last().and_then(|s| s.exit_code));
        let all_tests_counted = !tests.is_empty() && tests.iter().all(|s| s.counts.is_some());
        let counts = all_tests_counted.then(|| combine_counts(&tests));
        let collection_errors = first_failing
            .filter(|s| s.role == TestStepRole::Test && s.counts.is_none() && !s.timed_out)
            .and_then(|s| collection_stop(&s.output_tail));
        // A command stopped while the end of its output showed build work gives the report its reason: the worker's "a command was
        // stopped" says less. That no test began is said only for a command whose runners announce their tests, and only when the report
        // kept the whole output: a line of a test that began may have been in a start that was cut off. A command that had been given what
        // was left of the report's overall time keeps that fact too (issue 1132), so the note does not blame the limit for one command.
        // A command stopped at its own limit stays blamed on its own limit when the time of the report ran out later, between two commands.
        let cause = match self.reason.as_deref().and_then(|r| r.lines().next()) {
            Some(STAGE_TIME_BETWEEN_REASON | DEADLINE_BETWEEN_REASON) => StopCause::OwnLimit,
            Some(r) => stop_cause_of(r).unwrap_or(StopCause::OwnLimit),
            None => StopCause::OwnLimit,
        };
        // The command the stop is blamed on (issue 1296): the report's own end (the stage's overall time or the run's deadline) stops the last
        // command that ran, and a command stopped at its own limit before it is no part of that cause; the limit for one command names the first.
        let stopped_step = self.stopped_step();
        let own = match stopped_step {
            Some(s) if stopped_while_building(&s.output_tail) => Some(
                match (announces_tests(&s.command) && !s.output_truncated, cause) {
                    (true, StopCause::OwnLimit) => STILL_BUILDING_REASON,
                    (false, StopCause::OwnLimit) => BUILD_WORK_REASON,
                    (true, StopCause::StageTime) => REST_OF_TIME_STILL_BUILDING_REASON,
                    (false, StopCause::StageTime) => REST_OF_TIME_BUILD_WORK_REASON,
                    (true, StopCause::Deadline) => DEADLINE_STILL_BUILDING_REASON,
                    (false, StopCause::Deadline) => DEADLINE_BUILD_WORK_REASON,
                }
                .to_string(),
            ),
            _ => self.reason.clone(),
        };
        let reason = own.or_else(|| {
            // A command that could not run as written says least about the repository: it is named only when nothing else was left out.
            let (written, others): (Vec<&TestStep>, Vec<&TestStep>) =
                not_run.iter().copied().partition(|s| {
                    s.not_run_reason()
                        .is_some_and(|r| r.starts_with(NOT_AS_WRITTEN))
                });
            let group = if others.is_empty() { written } else { others };
            fn why_of(s: &TestStep) -> &str {
                // Issue 1500: a report stored without its outputs holds no reason; no cause is guessed for it.
                s.not_run_reason()
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or("the report does not hold the reason")
            }
            // The setup that failed first leads the sentence, so the commands it stopped are named first when the report lists any.
            let stopped_by_first = first_failing
                .filter(|s| s.role == TestStepRole::Setup)
                .and_then(|setup| {
                    let text = setup_in_reason(&setup.command);
                    group
                        .iter()
                        .copied()
                        .find(|s| setup_named(why_of(s)) == Some(text.as_str()))
                });
            let first = stopped_by_first.or_else(|| group.first().copied())?;
            // Commands a setup stopped are counted with that setup alone, and a second setup that stopped commands of its own is named
            // behind them with its own count. Any other reason counts every command that was left out, as before.
            let by_setup = setup_named(why_of(first)).is_some();
            let more_of_the_reason =
                |s: &TestStep| match group.iter().filter(|o| why_of(o) == why_of(s)).count() {
                    0 | 1 => String::new(),
                    n => format!(", and {} more", n - 1),
                };
            // For a command that could not be read, what the reader or the shell found follows the reason, so the author knows what to
            // rewrite. The grouping reads the reason alone.
            let named_with_reason = |s: &TestStep, chars: usize| {
                let why = match not_read_detail(s) {
                    Some(detail) => format!("{}: {detail}", why_of(s)),
                    None => why_of(s).to_string(),
                };
                format!(
                    "`{}` ({})",
                    quoted(&cut_chars(&s.command, MAX_REPORT_COMMAND_CHARS)),
                    cut_chars(&why, chars)
                )
            };
            if !by_setup {
                let more = match group.len() {
                    1 => String::new(),
                    n => format!(", and {} more", n - 1),
                };
                return Some(format!(
                    "{NOT_RUN_PREFIX}{}{more}",
                    named_with_reason(first, 120)
                ));
            }
            let also = group
                .iter()
                .copied()
                .find(|s| why_of(s) != why_of(first) && setup_named(why_of(s)).is_some())
                .map(|s| {
                    format!(
                        "{ALSO_STOPPED}{}{}",
                        named_with_reason(s, MAX_SETUP_REASON_CHARS),
                        more_of_the_reason(s)
                    )
                })
                .unwrap_or_default();
            Some(format!(
                "{NOT_RUN_PREFIX}{}{}{also}",
                named_with_reason(first, MAX_SETUP_REASON_CHARS),
                more_of_the_reason(first)
            ))
        });
        // The plan note is the second line of the reason: the first line stays the report's own reason or the not-run reason, so a note never
        // hides either.
        let note = self.steps.iter().find_map(|s| {
            s.plan_note_members()
                .map(|members| plan_note_text(members, s.in_place_of().is_some(), never_started(s)))
        });
        let reason = match note {
            Some(note) => Some(format!("{}\n{note}", reason.unwrap_or_default())),
            None => reason,
        };
        let timed_out = stopped_step.map(|s| TimedOutCommand {
            command: cut_chars(&s.command, MAX_REPORT_COMMAND_CHARS),
            after_s: s
                .limit_s
                .unwrap_or_else(|| {
                    u32::try_from(s.duration_ms.saturating_add(500) / 1000).unwrap_or(u32::MAX)
                })
                .max(1),
        });
        let (after_failure, stop) = self.after_failure_lines();
        let needs: Vec<String> = first_failing
            .map(|s| s.needs().into_iter().map(|(n, _)| n.to_string()).collect())
            .unwrap_or_default();
        let services_started: Vec<String> = ran
            .iter()
            .filter(|s| s.stand_in().is_some() && zero(s))
            .filter_map(|s| s.command.strip_prefix(SERVICE_COMMAND_PREFIX))
            .map(|n| n.split_whitespace().next().unwrap_or(n).to_string())
            .collect();
        // More than one test command: the sentence counts the commands that failed and gives the counts of the first of them alone.
        let test_command_outcomes = (tests.len() > 1).then(|| TestCommandOutcomes {
            run: u32::try_from(tests.len()).unwrap_or(u32::MAX),
            failed: u32::try_from(tests.iter().copied().filter(|s| !zero(s)).count())
                .unwrap_or(u32::MAX),
        });
        let failed_command_counts = test_command_outcomes
            .and(first_failing)
            .filter(|s| s.role == TestStepRole::Test)
            .and_then(|s| s.counts);
        // More than one test command and some without counts: the counts that were read, so that the sentence shows them. `counts` is
        // absent exactly when a test step has none, the first of which the member names.
        let counted: Vec<&TestStep> = tests
            .iter()
            .copied()
            .filter(|s| s.counts.is_some())
            .collect();
        let partial_counts = test_command_outcomes
            .filter(|_| !counted.is_empty())
            .and_then(|_| tests.iter().find(|s| s.counts.is_none()))
            .map(|s| PartialCounts {
                counted: u32::try_from(counted.len()).unwrap_or(u32::MAX),
                counts: combine_counts(&counted),
                uncounted_command: cut_chars(&s.command, MAX_REPORT_COMMAND_CHARS),
            });
        TestReportSummary {
            status: self.status,
            reason,
            steps_run: u32::try_from(ran.iter().filter(|s| s.exit_code.is_some()).count())
                .unwrap_or(u32::MAX),
            all_exit_zero: !tests.is_empty() && ran.iter().all(|s| zero(s)) && not_run.is_empty(),
            exit_code,
            setup_failed: first_failing.is_some_and(|s| s.role == TestStepRole::Setup),
            failed_command: first_failing.map(|s| cut_chars(&s.command, MAX_REPORT_COMMAND_CHARS)),
            timed_out,
            counts,
            collection_errors,
            test_command_outcomes,
            failed_command_counts,
            partial_counts,
            command: tests
                .first()
                .map(|s| cut_chars(&s.command, MAX_REPORT_COMMAND_CHARS)),
            duration_ms: self.duration_ms,
            needs,
            services_started,
            details: self.step_details(after_failure, stop),
        }
    }

    /// The detail lines that say what left commands unrun after the first failure (issue 1500), which [`TestReportSummary::sentence`] reads
    /// back ([`AfterFailure`]): a line for each install that stopped commands, one for each command the report chose or guessed and stopped
    /// at its time limit, and one for the failures that no other words name ([`Self::failed_too`]); and apart from them the line of what stopped the report ([`Self::stopper`]) with how many of all test commands had
    /// ended, or of that count alone.
    ///
    /// Empty when no command failed, when none was left unrun behind the failure, when each was left out for a reason of its own (no container
    /// runtime, a program that is not installed, a command that could not be read) and when only installs stopped commands behind a failed
    /// install, which the summary's `reason` names. No line of the stop when a time ended the report and the report lists no command it kept
    /// from starting ([`Self::time_unlisted`]).
    fn after_failure_lines(&self) -> (Vec<String>, Option<String>) {
        let failed = |s: &TestStep| !s.is_not_run() && (s.timed_out || s.exit_code != Some(0));
        let Some(at) = self.steps.iter().position(failed) else {
            return (Vec::new(), None);
        };
        let unrun: Vec<(&TestStep, &str)> = self.steps[at + 1..]
            .iter()
            .filter(|s| s.is_not_run())
            .map(|s| (s, s.not_run_reason().unwrap_or_default()))
            .collect();
        let first_setup = Some(&self.steps[at])
            .filter(|s| s.role == TestStepRole::Setup)
            .map(|s| setup_in_reason(&quoted(&s.command)));
        // The installs that stopped commands: the reason they gave, the first command and how many more.
        let mut installs: Vec<(&str, &TestStep, usize)> = Vec::new();
        for (step, why) in &unrun {
            if setup_named(why).is_none() {
                continue;
            }
            match installs.iter_mut().find(|(known, ..)| known == why) {
                Some((.., more)) => *more += 1,
                None => installs.push((*why, *step, 0)),
            }
        }
        // The commands stopped at their limit that the report lists as not run.
        let stops: Vec<(&TestStep, String)> = unrun
            .iter()
            .filter_map(|(s, why)| Some((*s, choice_stop_words(why)?)))
            .collect();
        let unlisted = self.time_unlisted();
        let stopper = self.stopper(&unrun).filter(|_| !unlisted);
        // The words of an install that failed name the commands it stopped; the sentence of a report with a command stopped at its limit is
        // about that command.
        let install_says_it = first_setup.is_some() && !self.steps.iter().any(|s| s.timed_out);
        if stopper.is_none() && stops.is_empty() && (installs.is_empty() || install_says_it) {
            return (Vec::new(), None);
        }
        let mut lines: Vec<String> = Vec::new();
        // An install that was stopped at its limit is named once, with the commands it stopped.
        let mut said: Vec<String> = Vec::new();
        for (why, step, more) in installs {
            let setup = setup_named(why).unwrap_or_default();
            let how = match stops
                .iter()
                .find(|(s, _)| setup_in_reason(&quoted(&s.command)) == setup)
            {
                Some((_, words)) => words.as_str(),
                None if !why.ends_with(" failed") => " could not be read",
                None if first_setup.as_deref() == Some(setup) => " failed",
                None => " failed too",
            };
            lines.push(format!(
                "{SETUP_LINE_START}{setup}`{how}{SETUP_STOPPED}{}{DID_NOT_RUN}",
                named(&short_command(&step.command), more)
            ));
            said.push(setup.to_string());
        }
        for (s, words) in &stops {
            if !said.contains(&setup_in_reason(&quoted(&s.command))) {
                lines.push(format!("`{}`{words}.", short_command(&s.command)));
            }
        }
        lines.extend(self.failed_too(at, &said));
        let tests = || self.steps.iter().filter(|s| s.role == TestStepRole::Test);
        let of = tests().count();
        // The test command a time stopped, the last command that ran, had not ended before that time.
        let stopped_by_the_time = self.own_reason().is_some_and(ends_the_report)
            && self
                .steps
                .iter()
                .rfind(|s| !s.is_not_run())
                .is_some_and(|s| s.timed_out && s.role == TestStepRole::Test);
        let ended = tests().filter(|s| !s.is_not_run()).count() - usize::from(stopped_by_the_time);
        let stop = match stopper {
            None if unlisted => None,
            Some(who) => Some(format!("{who} {}.", when_stopped(ended, of))),
            None => Some(format!("{ended} of {of}{HAD_ENDED}.")),
        };
        (lines, stop)
    }

    /// The step a stop is blamed on: the last one stopped when the report's own end stopped it ([`ends_the_report`]), else the first.
    fn stopped_step(&self) -> Option<&TestStep> {
        let mut stopped = self.steps.iter().filter(|s| s.timed_out);
        if self.own_reason().is_some_and(ends_the_report) {
            stopped.next_back()
        } else {
            stopped.next()
        }
    }

    /// The line that names the failures no other words of the sentence name (issue 1500), when something left commands unrun behind the
    /// first failure, the step at `at`: `` Failed too: setup `npm ci` exited 1; `make b` timed out after 300 s; and 2 more. `` `said` holds the
    /// installs that have a line of their own. The other words name the first failure; the step a stop is blamed on; the number of the test
    /// commands that failed, when a test command failed first; and, beside a stop, the test commands that finished.
    fn failed_too(&self, at: usize, said: &[String]) -> Option<String> {
        let blamed = self.stopped_step();
        let setup_first = self.steps[at].role == TestStepRole::Setup;
        let mut others = self.steps.iter().enumerate().skip(at).filter(|(i, s)| {
            let failed = !s.is_not_run() && (s.timed_out || s.exit_code != Some(0));
            let named = match (s.role, blamed) {
                (TestStepRole::Setup, _) => {
                    (setup_first && *i == at)
                        || said.contains(&setup_in_reason(&quoted(&s.command)))
                }
                (TestStepRole::Test, Some(_)) => !s.timed_out,
                (TestStepRole::Test, None) => !setup_first,
            };
            failed && !named && !blamed.is_some_and(|b| std::ptr::eq(b, *s))
        });
        let words = |s: &TestStep| {
            let setup = if s.role == TestStepRole::Setup {
                "setup "
            } else {
                ""
            };
            let how = match (s.timed_out, s.exit_code) {
                (true, _) => format!("timed out after {} s", s.limit_s.unwrap_or(0).max(1)),
                (false, Some(code)) => format!("exited {code}"),
                (false, None) => "ended with no exit code".to_string(),
            };
            format!("{setup}`{}` {how}", short_command(&s.command))
        };
        let mut named: Vec<String> = others
            .by_ref()
            .take(MAX_FAILED_TOO_NAMED)
            .map(|(_, s)| words(s))
            .collect();
        if named.is_empty() {
            return None;
        }
        match others.count() {
            0 => {}
            n => named.push(format!("and {n} more")),
        }
        Some(format!("{FAILED_TOO}{}.", named.join("; ")))
    }

    /// The first line of the report's own `reason`.
    fn own_reason(&self) -> Option<&str> {
        self.reason.as_deref().and_then(|r| r.lines().next())
    }

    /// Whether the run's deadline or a stage's overall time ended the report and its last step is no command that time kept from starting
    /// (issue 1500): the record of an older worker, or a time that ran out under the last command. How many commands the plan had is then not
    /// known, and the sentence names the time as before. A report stored without its outputs has steps without a reason.
    fn time_unlisted(&self) -> bool {
        let by_time = self
            .own_reason()
            .and_then(stop_cause_of)
            .is_some_and(|cause| cause != StopCause::OwnLimit);
        let kept_out = |s: &TestStep| {
            s.is_not_run()
                && matches!(
                    s.not_run_reason().unwrap_or_default(),
                    "" | DEADLINE_NOT_STARTED | STAGE_TIME_NOT_STARTED | NO_TIME_FOR_CHOICE
                )
        };
        by_time && !self.steps.last().is_some_and(kept_out)
    }

    /// What stopped the report, as the start of its line (one of [`STOPPERS`], issue 1500), when `unrun` holds the commands left unrun behind
    /// the first failure: the user's cancel, or the run's deadline or a stage's overall time, from the report's own `reason`; a full disk or no
    /// time for a command the report added, from the reasons of the commands. `None` when nothing stopped it.
    fn stopper(&self, unrun: &[(&TestStep, &str)]) -> Option<&'static str> {
        if unrun.is_empty() {
            return None;
        }
        match self.own_reason() {
            Some(DEADLINE_BETWEEN_REASON | DEADLINE_REASON) => return Some(DEADLINE_ENDED_REPORT),
            Some(STAGE_TIME_BETWEEN_REASON | REST_OF_TIME_REASON) => {
                return Some(STAGE_TIME_ENDED_REPORT);
            }
            Some(r)
                if r.strip_prefix(NOT_RUN_PREFIX)
                    .is_some_and(|r| r.starts_with(CANCEL_STOPPED_REPORT)) =>
            {
                return Some(CANCEL_STOPPED_REPORT);
            }
            _ => {}
        }
        if unrun
            .iter()
            .any(|(_, why)| why.starts_with(OUT_OF_DISK_REASON) || *why == SKIPPED_FOR_DISK_REASON)
        {
            return Some(DISK_STOPPED_REPORT);
        }
        unrun
            .iter()
            .any(|(_, why)| *why == NO_TIME_FOR_CHOICE)
            .then_some(TIME_ENDED_REPORT)
    }

    /// One plain line for each service step and each test step: what it did, with its exit code and counts as the runner gave them, and what it
    /// ran without. Setup steps other than service steps have no line. A test step the harness chose from the layout of the tree in
    /// place of commands of the lifecycle log says which ([`TestStep::in_place_of`]), and the commands of the log that the plan left out with
    /// nothing in their place have a line for each reason behind the step that carries them, the first of the report
    /// ([`TestStep::left_out_notes`]), so the lines are among those kept.
    ///
    /// A line ends with the step's result: a command too long for the line is cut from its end and marked ([`command_line`], issue 1085).
    ///
    /// The details hold at most [`MAX_SUMMARY_DETAILS`] lines. A line about the plan (the line of a step that stands in place of logged
    /// commands, a line of commands left out, the commands of a test command file past the step bound) is kept whatever its place, because
    /// [`TestReportSummary::sentence`] reads those lines; the other lines fill the rest in their order. When the lines do not fit, one line
    /// of the room counts the lines left out and names `evidence/test-report.json`, which lists every step (review of issue 1278); it stands
    /// where the first line left out would have been, so a line about the plan behind it stays behind it. EVIDENCE.md and the pull request
    /// never drop a step without saying so.
    ///
    /// `after_failure` and `stop` ([`Self::after_failure_lines`], issue 1500) close the details and are always kept. The line of the stop takes
    /// no line of a step away: when the other lines do not fit, it shares the line that counts those left out. With them the lines of the
    /// first [`MAX_FINISHED_NAMED`] test commands that failed are kept like those about the plan, because the sentence names them.
    fn step_details(&self, mut after_failure: Vec<String>, stop: Option<String>) -> Vec<String> {
        after_failure.truncate(MAX_AFTER_FAILURE_LINES);
        let mut failed_kept = if after_failure.is_empty() && stop.is_none() {
            0
        } else {
            MAX_FINISHED_NAMED
        };
        // Each line with whether it is about the plan.
        let mut lines: Vec<(String, bool)> = Vec::new();
        for (i, s) in self.steps.iter().enumerate() {
            let left_out: Vec<String> = s.left_out_notes().iter().map(left_out_detail).collect();
            let line = if let Some(sentence) = s.stand_in() {
                Some(match (s.is_not_run(), s.exit_code) {
                    (false, Some(0)) => sentence.to_string(),
                    (true, _) => command_line(
                        &s.command,
                        &format!(
                            " was not run ({}). {sentence}",
                            cut_chars(s.not_run_reason().unwrap_or("it did not start"), 120)
                        ),
                        0,
                    ),
                    (false, code) => command_line(
                        &s.command,
                        &format!(
                            " exited {}. {sentence}",
                            code.map_or_else(|| "with no code".to_string(), |c| c.to_string())
                        ),
                        0,
                    ),
                })
            } else if s.role == TestStepRole::Test {
                // What the line says of the logged commands the step stands in place of. A step that was not run, or was stopped
                // at its limit, did not run in their place: it stands there.
                let in_place_of = s.in_place_of().map(|(command, more)| {
                    let words = if s.is_not_run() || s.timed_out {
                        STANDS_IN_PLACE_OF
                    } else {
                        RAN_IN_PLACE_OF
                    };
                    format!(
                        "{words}{}{OF_THE_LOG}, which {}",
                        named(command, more),
                        names_a_part(more)
                    )
                });
                // Those words close the line, and the sentence of the card reads them: the reason of a step that was not run gives way
                // to them, so the line ends whole inside its limit.
                let reason_room = in_place_of.as_ref().map_or(120, |words| {
                    let fixed = quoted(&s.command).chars().count()
                        + "``: not run ().".len()
                        + words.chars().count();
                    MAX_SUMMARY_DETAIL_CHARS
                        .saturating_sub(fixed)
                        .clamp(24, 120)
                });
                let result = if s.is_not_run() {
                    format!(
                        "not run ({})",
                        cut_chars(s.not_run_reason().unwrap_or("it was not run"), reason_room)
                    )
                } else if s.stopped_building() {
                    // No test result: the line says what the output showed, not that the tests took too long.
                    let after = s.limit_s.unwrap_or(0).max(1);
                    if announces_tests(&s.command) && !s.output_truncated {
                        format!("stopped after {after} s while still building, no test result")
                    } else {
                        format!(
                            "stopped after {after} s while its output showed build work, no test result"
                        )
                    }
                } else if s.timed_out {
                    format!("timed out after {} s", s.limit_s.unwrap_or(0).max(1))
                } else {
                    let code = s
                        .exit_code
                        .map_or_else(|| "no code".to_string(), |c| format!("exit {c}"));
                    match s.counts {
                        Some(c) if c.skipped > 0 => format!(
                            "{code}, {} passed, {} failed, {} skipped",
                            c.passed, c.failed, c.skipped
                        ),
                        Some(c) => format!("{code}, {} passed, {} failed", c.passed, c.failed),
                        None => match collection_stop(&s.output_tail) {
                            Some(n) => format!(
                                "{code}, stopped while collecting the tests ({})",
                                collection_words(n)
                            ),
                            None => format!("{code}, counts not read"),
                        },
                    }
                };
                let mut tail = format!(": {result}");
                let ran_without = s.needs();
                if !ran_without.is_empty() {
                    let list: Vec<String> = ran_without
                        .iter()
                        .map(|(n, why)| format!("{n} ({})", cut_chars(why, 100)))
                        .collect();
                    tail.push_str(&format!("; it ran without {}", list.join(", ")));
                }
                // The result and what the step ran without stay whole and the command gives way first (issue 1085). The words about
                // the plan close the line: a line that is still too long gives way from its end, in front of them.
                let end = format!("{}.", in_place_of.as_deref().unwrap_or(""));
                let room = MAX_SUMMARY_DETAIL_CHARS.saturating_sub(end.chars().count());
                let mut line =
                    cut_chars(&command_line(&s.command, &tail, end.chars().count()), room);
                line.push_str(&end);
                Some(line)
            } else {
                None
            };
            let in_place = s.role == TestStepRole::Test && s.in_place_of().is_some();
            let finished_red = s.role == TestStepRole::Test
                && !s.is_not_run()
                && !s.timed_out
                && s.exit_code != Some(0)
                && failed_kept > 0;
            failed_kept -= usize::from(finished_red);
            lines.extend(line.map(|l| (l, in_place || finished_red)));
            lines.extend(left_out.into_iter().map(|l| (l, true)));
            // Issue 876: the failed commands of the log the plan did not run again, which only the report's own file named.
            lines.extend(
                s.not_again_notes()
                    .iter()
                    .map(|n| (not_again_detail(n), true)),
            );
            // The commands of a test command file past the step bound (review of issue 1278), kept whatever their place.
            if let Some((left, named)) = s.file_left_out() {
                lines.push((file_left_out_detail(left, named), true));
            }
            // The steps a cut of `bounded()` left out that were not all commands of the file (second review of issue 1278).
            if let Some((left, steps)) = s.steps_left_out() {
                lines.push((steps_left_out_detail(left, steps), true));
            }
            // The Compose services the report started no server for, read on the first step only. They are kept whatever
            // their place, like the lines about the plan, because the sentence reads them; at most `MAX_NO_STAND_IN_DETAILS` of them
            // name a service and one more counts the others, so they never take the lines of the commands.
            if i == 0 {
                let rests = s.no_stand_ins();
                let named: Vec<&str> = rests
                    .iter()
                    .copied()
                    .filter(|r| no_stand_in_more(&format!("{r}.")).is_none())
                    .collect();
                let more: usize = rests
                    .iter()
                    .filter_map(|r| no_stand_in_more(&format!("{r}.")))
                    .sum::<usize>()
                    + named.len().saturating_sub(MAX_NO_STAND_IN_DETAILS);
                lines.extend(
                    named
                        .iter()
                        .take(MAX_NO_STAND_IN_DETAILS)
                        .map(|rest| (format!("{}.", rest.trim_end_matches('.')), true)),
                );
                match more {
                    0 => {}
                    1 => lines.push(("1 more compose service was not started.".into(), true)),
                    n => lines.push((format!("{n} more compose services were not started."), true)),
                }
                // Where the commands ran (issue 1294), kept whatever its place like the lines about the plan.
                if let Some((work, tmp)) = s.ran_in() {
                    lines.push((ran_in_detail(work, tmp), true));
                }
            }
        }
        let about_plan = lines.iter().filter(|(_, plan)| *plan).count();
        let shares = lines.len() + after_failure.len() > MAX_SUMMARY_DETAILS;
        let own_place = after_failure.len() + usize::from(stop.is_some() && !shares);
        if lines.len() + own_place <= MAX_SUMMARY_DETAILS {
            return lines
                .into_iter()
                .map(|(line, _)| cut_chars(&plain(&line), MAX_SUMMARY_DETAIL_CHARS))
                .chain(after_failure)
                .chain(stop)
                .collect();
        }
        // Review of issue 1278: one line of the room counts the lines left out and sits where the first of them would have been, so the
        // details never drop a step without saying so.
        let mut plan_room = MAX_SUMMARY_DETAILS - 1 - own_place;
        let mut room = plan_room.saturating_sub(about_plan);
        let mut kept: Vec<String> = Vec::new();
        let (mut dropped, mut dropped_plan, mut count_at) = (0usize, false, None);
        for (line, plan) in lines {
            let left = if plan { &mut plan_room } else { &mut room };
            if *left > 0 {
                *left -= 1;
                kept.push(cut_chars(&plain(&line), MAX_SUMMARY_DETAIL_CHARS));
            } else {
                dropped += 1;
                dropped_plan |= plan;
                count_at.get_or_insert(kept.len());
            }
        }
        if let Some(at) = count_at {
            let count = not_listed_detail(dropped, !dropped_plan);
            let line = match stop.as_deref().filter(|_| shares) {
                Some(stop) => format!("{}; {count}", stop.trim_end_matches('.')),
                None => count,
            };
            kept.insert(at, line);
        }
        kept.extend(after_failure);
        kept.extend(stop.filter(|_| !shares));
        kept
    }

    /// Whether this report is about `run_id` at `head_sha` and within every bound; the error names the first rule broken.
    pub fn validate(&self, run_id: &str, head_sha: &str) -> Result<(), String> {
        if self.schema_version != TEST_REPORT_SCHEMA_VERSION {
            return Err(format!(
                "schemaVersion must be {TEST_REPORT_SCHEMA_VERSION}"
            ));
        }
        if self.run_id != run_id {
            return Err("runId differs from the run".into());
        }
        if self.head_sha != head_sha {
            return Err("headSha differs from the delivered head".into());
        }
        if self.status == TestReportStatus::Off {
            return Err("status off is set by run-session, never by the worker".into());
        }
        if self.steps.len() > MAX_REPORT_STEPS {
            return Err(format!("steps: at most {MAX_REPORT_STEPS}"));
        }
        let status_fits = match self.status {
            TestReportStatus::NoCommand | TestReportStatus::NotRun => self.steps.is_empty(),
            TestReportStatus::Ran | TestReportStatus::TimedOut => !self.steps.is_empty(),
            TestReportStatus::Off => false,
        };
        if !status_fits {
            return Err("status does not fit the steps".into());
        }
        if let Some(r) = &self.reason {
            if r.chars().count() > MAX_REPORT_REASON_CHARS {
                return Err(format!(
                    "reason is longer than {MAX_REPORT_REASON_CHARS} characters"
                ));
            }
            if r.chars().any(char::is_control) {
                return Err("control character in reason".into());
            }
        }
        if let Some(a) = &self.started_at
            && (a.chars().count() > 40 || a.chars().any(char::is_control))
        {
            return Err("startedAt is not a short plain time".into());
        }
        for s in &self.steps {
            if s.command.chars().count() > MAX_REPORT_COMMAND_CHARS {
                return Err(format!(
                    "command is longer than {MAX_REPORT_COMMAND_CHARS} characters"
                ));
            }
            if s.command.chars().any(char::is_control) {
                return Err("control character in command".into());
            }
            if s.output_tail.len() > MAX_REPORT_TAIL_BYTES {
                return Err(format!(
                    "outputTail is longer than {MAX_REPORT_TAIL_BYTES} bytes"
                ));
            }
            if s.output_tail
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                return Err("control character in outputTail".into());
            }
            if s.counts_from.as_deref().is_some_and(|r| {
                r.chars().count() > MAX_REPORT_RUNNER_CHARS || r.chars().any(char::is_control)
            }) {
                return Err("countsFrom is not a short plain runner name".into());
            }
            if s.timed_out && s.exit_code.is_some() {
                return Err("timedOut step has an exit code".into());
            }
            if s.limit_s.is_some_and(|l| !report_step_s_ok(l)) {
                return Err(format!("limitS must be 1 to {MAX_REPORT_STEP_S}"));
            }
        }
        match serde_json::to_vec(self) {
            Ok(b) if b.len() <= MAX_REPORT_BYTES => Ok(()),
            _ => Err(format!("report is larger than {MAX_REPORT_BYTES} bytes")),
        }
    }

    /// The report cut to its bounds: strings shortened at a character boundary, control characters other than newline and tab removed,
    /// extra steps dropped and, when the serialized report is still over [`MAX_REPORT_BYTES`] (output that JSON writes in two bytes a
    /// character, such as newlines, quotes and backslashes), the longest output tail halved again and again until it fits, each cut tail
    /// marked `outputTruncated`. The end of every output is the part kept. A cut takes agentd's head lines with the front, so a line of the
    /// forms [`IN_PLACE_PREFIX`] and [`LEFT_OUT_PREFIX`] that then leads the output is the repository's and is removed.
    /// The lines that count what the report left out ([`file_left_out_line`], [`steps_left_out_line`]) are taken out before a cut
    /// and put back after it ([`cut_keeping_counts`], review and second review of issue 1278), so no piece of them stays and a step is marked
    /// cut only when its command's own output was. The steps past [`MAX_REPORT_STEPS`] are dropped and counted on the first step that is no
    /// service step ([`TestReport::cut_to_the_step_bound`]), so no command leaves the report without a line. `validate` passes on the result
    /// for the same run and head, and a second call changes nothing.
    pub fn bounded(mut self) -> Self {
        self.cut_to_the_step_bound();
        for s in &mut self.steps {
            s.command = cut_chars(&plain(&s.command), MAX_REPORT_COMMAND_CHARS);
            s.counts_from = s
                .counts_from
                .take()
                .map(|r| cut_chars(&plain(&r), MAX_REPORT_RUNNER_CHARS));
            s.output_tail = s
                .output_tail
                .chars()
                .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
                .collect();
            // The lines that count what the report left out need their room inside the bound; an output that fits with them is not cut.
            if s.output_tail.len() > MAX_REPORT_TAIL_BYTES {
                let cut =
                    cut_keeping_counts(s, |_, counts| MAX_REPORT_TAIL_BYTES.saturating_sub(counts));
                s.output_truncated |= cut;
            }
        }
        self.reason = self
            .reason
            .take()
            .map(|r| cut_chars(&plain(&r), MAX_REPORT_REASON_CHARS));
        self.started_at = self.started_at.take().map(|a| cut_chars(&plain(&a), 40));
        self.summary = None;
        // The serialized size, worked out once; after that only the step that was cut is measured again. Every field is bounded, so with no
        // tail at all the report is far below the limit and the loop ends; a report that cannot be serialized is left to `validate`, which
        // refuses it.
        let Ok(mut total) = serde_json::to_vec(&self).map(|b| b.len()) else {
            return self;
        };
        // Steps whose output holds nothing but the lines that count what the report left out: nothing of them is left to cut.
        let mut spent = vec![false; self.steps.len()];
        while total > MAX_REPORT_BYTES {
            // The longest tail first, the earliest step among equals: the last step is the test run and the most worth keeping.
            let Some(i) = self
                .steps
                .iter()
                .enumerate()
                .filter(|(i, s)| !s.output_tail.is_empty() && !spent[*i])
                .min_by_key(|(_, s)| std::cmp::Reverse(s.output_tail.len()))
                .map(|(i, _)| i)
            else {
                break;
            };
            let size = |s: &TestStep| serde_json::to_vec(s).map_or(0, |b| b.len());
            let before = size(&self.steps[i]);
            if !cut_keeping_counts(&mut self.steps[i], |rest, _| rest / 2) {
                spent[i] = true;
                continue;
            }
            self.steps[i].output_truncated = true;
            total = total.saturating_sub(before) + size(&self.steps[i]);
        }
        self
    }

    /// Drops the steps past [`MAX_REPORT_STEPS`] and counts them on the first step that is no service step (second review of issue 1278),
    /// so no command leaves the report without a line that says so: when every step dropped is a command of a test command file and so is
    /// that step, the line of [`file_left_out_line`] counts them with the commands the plan left out already (or, when it has none, the
    /// commands of the file the report held); else the line of [`steps_left_out_line`] counts the steps.
    fn cut_to_the_step_bound(&mut self) {
        let all = self.steps.len();
        if all <= MAX_REPORT_STEPS {
            return;
        }
        let dropped = all - MAX_REPORT_STEPS;
        let of_the_file = |s: &TestStep| s.source == TestCommandSource::TestCommandFile;
        let file_steps = self.steps.iter().filter(|s| of_the_file(s)).count();
        let only_the_file = self.steps[MAX_REPORT_STEPS..].iter().all(of_the_file);
        self.steps.truncate(MAX_REPORT_STEPS);
        let Some(first) = self
            .steps
            .iter_mut()
            .find(|s| !s.command.starts_with(SERVICE_COMMAND_PREFIX))
        else {
            return;
        };
        let (mut file, mut steps) = (first.file_left_out(), first.steps_left_out());
        if only_the_file && of_the_file(first) {
            file = Some(file.map_or((dropped, file_steps), |(left, named)| {
                (left + dropped, named)
            }));
        } else {
            steps = Some(steps.map_or((dropped, all), |(left, _)| (left + dropped, all + left)));
        }
        set_count_lines(first, file, steps);
    }
}

/// Writes the lines that count what the report left out (second review of issue 1278) on `step` in place of the ones it has: the line of
/// [`file_left_out_line`] for `file`, then the line of [`steps_left_out_line`] for `steps`, where [`TestStep::file_left_out`] reads them,
/// behind the other lines about the plan.
fn set_count_lines(
    step: &mut TestStep,
    file: Option<(usize, usize)>,
    steps: Option<(usize, usize)>,
) {
    let (found, at) = step.count_lines();
    let old: Vec<usize> = found.iter().map(|(i, _)| *i).collect();
    let mut lines: Vec<String> = step
        .output_tail
        .split_inclusive('\n')
        .enumerate()
        .filter(|(i, _)| !old.contains(i))
        .map(|(_, l)| l.to_string())
        .collect();
    // The lines that were there stood at `at` and behind it, so taking them out moves no line in front of it.
    let at = at.min(lines.len());
    if at == lines.len()
        && let Some(last) = lines.last_mut()
        && !last.ends_with('\n')
    {
        last.push('\n');
    }
    let new = file
        .map(|(left, named)| file_left_out_line(left, named))
        .into_iter()
        .chain(steps.map(|(left, all)| steps_left_out_line(left, all)))
        .map(|l| format!("{l}\n"));
    lines.splice(at..at, new);
    step.output_tail = lines.concat();
}

/// Cuts the output of `step` from its front, with the lines that count what the report left out ([`TestStep::file_left_out`],
/// [`TestStep::steps_left_out`]) taken out first and put back at the head after the cut (second review of issue 1278), so no piece of
/// them stays and they are never cut away: `room` gives the bytes the rest may keep from its length and the bytes the lines take with
/// their newlines. A line of the forms [`IN_PLACE_PREFIX`] and [`LEFT_OUT_PREFIX`] that the cut brings to the head of the rest is the
/// repository's and is removed. The lines go behind the `NOT RUN:` line that is left, else first. Whether
/// the rest, the command's own output, was cut; an output that was not cut is left as it is.
fn cut_keeping_counts(step: &mut TestStep, room: impl FnOnce(usize, usize) -> usize) -> bool {
    let (found, _) = step.count_lines();
    let old: Vec<usize> = found.iter().map(|(i, _)| *i).collect();
    let counts: Vec<String> = found.iter().map(|(_, l)| (*l).to_string()).collect();
    let rest: String = step
        .output_tail
        .split_inclusive('\n')
        .enumerate()
        .filter(|(i, _)| !old.contains(i))
        .map(|(_, l)| l)
        .collect();
    let used: usize = counts.iter().map(|l| l.len() + 1).sum();
    let (tail, cut) = tail_bytes(&rest, room(rest.len(), used));
    if !cut {
        return false;
    }
    let tail = without_plan_lines(tail);
    step.output_tail = if counts.is_empty() {
        tail
    } else {
        let counts = counts.join("\n");
        match tail.split_once('\n') {
            Some((first, rest)) if step.is_not_run() && first.starts_with(NOT_RUN_PREFIX) => {
                format!("{first}\n{counts}\n{rest}")
            }
            _ if tail.is_empty() => counts,
            _ => format!("{counts}\n{tail}"),
        }
    };
    true
}

/// `s` without control characters.
fn plain(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// The first `max` characters of `s`.
fn cut_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// The mark that ends a command a line of the details cuts (issue 1085).
const CUT_MARK: &str = "...";

/// `` `<command>`<tail> `` for a line of the details that `reserved` more characters follow, inside [`MAX_SUMMARY_DETAIL_CHARS`]: the tail
/// stays whole and the quoted command gives way, cut from its end and marked with [`CUT_MARK`] inside the backticks (issue 1085). A tail
/// that leaves no room for the command leaves the mark alone between the backticks.
fn command_line(command: &str, tail: &str, reserved: usize) -> String {
    let command = quoted(command);
    let room = MAX_SUMMARY_DETAIL_CHARS.saturating_sub(plain(tail).chars().count() + reserved + 2);
    if command.chars().count() <= room {
        return format!("`{command}`{tail}");
    }
    let cut = cut_chars(&command, room.saturating_sub(CUT_MARK.len()));
    format!("`{cut}{CUT_MARK}`{tail}")
}

/// One line of a test command file (`.ham/test-command`, or the file a run sends): `None` for a blank line or a `#` comment, else the role
/// and the command, without the spaces around it. `setup:` marks an install line, and a [`bootstrap_line`] is a setup line without it
/// (issue 1475); every other line is a test line.
pub fn test_command_line(line: &str) -> Option<(TestStepRole, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    Some(match line.strip_prefix("setup:") {
        Some(c) => (TestStepRole::Setup, c.trim()),
        None if bootstrap_line(line) => (TestStepRole::Setup, line),
        None => (TestStepRole::Test, line),
    })
}

/// No other word, operator, assignment, quote or expansion: every other line keeps its role, so `npm ci`, a quoted spec, a longer chain and
/// another package manager stay test lines unless the file writes `setup:`.
pub fn bootstrap_line(command: &str) -> bool {
    fn words(s: &str) -> Vec<&str> {
        s.split([' ', '\t']).filter(|w| !w.is_empty()).collect()
    }
    fn name(s: &str) -> bool {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    }
    fn version(s: &str) -> bool {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
    }
    let Some((probe, install)) = command.trim().split_once("||") else {
        return false;
    };
    let (probe, install) = (words(probe), words(install));
    let [program, "--version"] = probe[..] else {
        return false;
    };
    let ["npm", "install" | "i", a, b] = install[..] else {
        return false;
    };
    let global = |w: &str| matches!(w, "-g" | "--global");
    let spec = match (global(a), global(b)) {
        (true, false) => b,
        (false, true) => a,
        _ => return false,
    };
    let (spec_name, spec_version) = match spec.split_once('@') {
        Some((n, v)) => (n, Some(v)),
        None => (spec, None),
    };
    name(program) && spec_name == program && spec_version.is_none_or(version)
}

/// The one check of the test command file a run sends (`StartDirectRunRequest.testCommand`, protocol 1.69.0) in `ham`, control-api
/// (400 `invalid-test-command`) and the worker: the text is read as `.ham/test-command` is ([`test_command_line`]), and every line the report
/// would not run as written is refused with its number, where the reader of the repository's file passes over it: a `setup:` line with no
/// command, a command over [`MAX_REPORT_COMMAND_CHARS`] characters or with a control character, more than [`MAX_REPORT_STEPS`] commands
/// in all (with the count, the bound and [`REPORT_STEPS_REASON`]), and a file with no test command. The number of test commands has no
/// bound of its own (issue 1278). The request as a whole is held to the request limit.
pub fn check_test_command(text: &str) -> Result<(), String> {
    let (mut tests, mut steps) = (0usize, 0usize);
    for (i, line) in text.lines().enumerate() {
        let Some((role, command)) = test_command_line(line) else {
            continue;
        };
        let n = i + 1;
        if command.is_empty() {
            return Err(format!(
                "line {n} of the test command file names no command"
            ));
        }
        if command.chars().count() > MAX_REPORT_COMMAND_CHARS {
            return Err(format!(
                "line {n} of the test command file is longer than {MAX_REPORT_COMMAND_CHARS} characters"
            ));
        }
        if command.chars().any(char::is_control) {
            return Err(format!(
                "line {n} of the test command file holds a control character"
            ));
        }
        steps += 1;
        if role == TestStepRole::Test {
            tests += 1;
        }
    }
    if tests == 0 {
        return Err(
            "the test command file names no test command (it has no line other than `setup:` lines and bootstrap lines `P --version || npm install -g P`)".to_string(),
        );
    }
    if steps > MAX_REPORT_STEPS {
        return Err(format!(
            "the test command file names {steps} commands; the report runs at most {MAX_REPORT_STEPS}: {REPORT_STEPS_REASON}"
        ));
    }
    Ok(())
}

/// Options of pytest that take no value: a word right after one of them is still a file the command names ([`pytest_files`]).
const PYTEST_FLAGS: [&str; 10] = [
    "-q",
    "-qq",
    "-v",
    "-vv",
    "-x",
    "-s",
    "--quiet",
    "--verbose",
    "--exitfirst",
    "--no-header",
];

/// The options of pytest and of its common plugins that take the next word as their value (`-k slow`, `--ignore tests/test_c.py`, and
/// `--cov`, whose value is optional and which takes the next word that is no option): that word is no file of the command, also when it ends
/// in `.py`.
const PYTEST_VALUE_OPTIONS: [&str; 33] = [
    "-k",
    "-m",
    "-p",
    "-o",
    "-c",
    "-r",
    "-n",
    "-W",
    "--tb",
    "--maxfail",
    "--durations",
    "--durations-min",
    "--ignore",
    "--ignore-glob",
    "--deselect",
    "--rootdir",
    "--basetemp",
    "--confcutdir",
    "--junitxml",
    "--junit-xml",
    "--cov",
    "--cov-report",
    "--cov-config",
    "--cov-fail-under",
    "--log-level",
    "--log-cli-level",
    "--capture",
    "--import-mode",
    "--override-ini",
    "--dist",
    "--timeout",
    "--reruns",
    "--color",
];

/// The options of the words before the `pytest` word that run it in another folder (`env -C api pytest ...`, `uv run --directory api
/// pytest ...`): the files are then read from there.
const FOLDER_OPTIONS: [&str; 4] = ["-C", "--chdir", "--directory", "--project"];

/// The test files a pytest command names as its own arguments, without a test id after `::`, written by their parts ([`normal_path`]): the
/// words after the `pytest` word (`pytest`, `py.test`, `python -m pytest`) that end in `.py`, are no option and are not the value of an option
/// (a word right after a flag of [`PYTEST_FLAGS`], after an option written with `=`, or after another file counts; the word after an option
/// of [`PYTEST_VALUE_OPTIONS`] is its value). Empty for a command with shell syntax (`cd api && pytest ...`, a pipe, a subshell) or a word
/// before the `pytest` word that runs it in another folder ([`FOLDER_OPTIONS`]), which may read the files from there, and for a command with a
/// word that may name tests another step names too: a word after an option the reading does not know (`pytest -rA tests/unit`: the reading
/// cannot tell whether it is the option's value or a test path; `--`, which ends pytest's options, is such an option), a word in the place of a
/// file that is no `.py` file (a folder such as `tests/unit`), or a file that the reading cannot write one way ([`normal_path`]).
pub fn pytest_files(command: &str) -> Vec<String> {
    if command.contains(['&', '|', ';', '(', ')', '$', '`', '<', '>']) {
        return Vec::new();
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    if words.contains(&"cd") {
        return Vec::new();
    }
    let Some(at) = words.iter().position(|w| {
        let name = w.rsplit('/').next().unwrap_or(w);
        name == "pytest" || name == "py.test"
    }) else {
        return Vec::new();
    };
    if words[..at].iter().any(|w| {
        FOLDER_OPTIONS
            .iter()
            .any(|o| w == o || w.strip_prefix(o).is_some_and(|rest| rest.starts_with('=')))
    }) {
        return Vec::new();
    }
    let mut files: Vec<String> = Vec::new();
    let mut i = at + 1;
    while i < words.len() {
        let word = words[i];
        i += 1;
        // An option the reading does not know is followed by no word it reads: `--`, which ends pytest's options, is one.
        if word.starts_with('-') {
            if word.contains('=') || PYTEST_FLAGS.contains(&word) {
                continue;
            }
            if PYTEST_VALUE_OPTIONS.contains(&word) {
                i += 1;
                continue;
            }
            if words.get(i).is_some_and(|next| !next.starts_with('-')) {
                return Vec::new();
            }
            continue;
        }
        let file = word.split("::").next().unwrap_or(word);
        let Some(file) = normal_path(file) else {
            return Vec::new();
        };
        if !file.ends_with(".py") {
            return Vec::new();
        }
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files
}

/// `path` written by its parts, without empty and `.` parts (`tests//test_a.py` and `./tests/./test_a.py` are `tests/test_a.py`). `None` for
/// a path that may name a file another step names in another way: one from the root or the home folder, one with a `..` part, and a pattern
/// the shell expands (`*`, `?`, `[`).
fn normal_path(path: &str) -> Option<String> {
    if path.starts_with(['/', '~']) || path.contains(['*', '?', '[']) {
        return None;
    }
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    Some(parts.join("/"))
}

/// Whether every step names test files of its own ([`pytest_files`]) and no file is named by two steps.
fn files_apart(steps: &[&TestStep]) -> bool {
    let mut seen: Vec<String> = Vec::new();
    for s in steps {
        let files = pytest_files(&s.command);
        if files.is_empty() || files.iter().any(|f| seen.contains(f)) {
            return false;
        }
        seen.extend(files);
    }
    true
}

/// The flags of the Python program the reading of [`unittest_dir`] takes between the program and `-m`: none of them changes the folder
/// the tests are found in.
const PYTHON_FLAGS: [&str; 7] = ["-B", "-I", "-u", "-E", "-O", "-S", "-q"];

/// The flags of `unittest discover` (Python 3.12, `unittest/main.py`) the reading of [`unittest_dir`] takes after `discover`: none of them
/// changes which tests are found.
const UNITTEST_FLAGS: [&str; 11] = [
    "-v",
    "--verbose",
    "-q",
    "--quiet",
    "-b",
    "--buffer",
    "-c",
    "--catch",
    "-f",
    "--failfast",
    "--locals",
];

/// The folder a unittest command discovers (issue 1401), written by its parts ([`normal_path`]): a command of exactly the form
/// `[NAME=value ...] <python> [flag ...] -m unittest discover <option ...>`, where `<python>` is `python`, `python3` or `python3.N`, or a
/// path that ends in one, a flag is one of [`PYTHON_FLAGS`], and the options of discover give the start folder exactly once (`-s <dir>`,
/// `--start-directory <dir>` or `--start-directory=<dir>`) beside a pattern (`-p`, `--pattern`) and the flags of [`UNITTEST_FLAGS`].
/// `None` for every other command, as for [`pytest_files`]: shell syntax or a `cd` word, a top-level folder (`-t`), any other option, a
/// word in a positional place (discover reads a start folder, a pattern and a top-level folder there), `-s=<dir>` (whose value is
/// `=<dir>`), no start folder, a folder in quotes, with a backslash or braces, a folder [`normal_path`] refuses, `.`, which holds every
/// other folder, and a start of one part with a dot (`pkg.tests`), which unittest imports as a module when no folder has that name. A
/// pattern counts only as one word the shell keeps ([`plain_pattern`]): `-p test*` may become the names of files.
pub fn unittest_dir(command: &str) -> Option<String> {
    if command.contains(['&', '|', ';', '(', ')', '$', '`', '<', '>']) {
        return None;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    if words.contains(&"cd") {
        return None;
    }
    let assignment = |w: &str| {
        w.split_once('=').is_some_and(|(name, _)| {
            name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let python = |w: &str| {
        let name = w.rsplit('/').next().unwrap_or(w);
        name == "python"
            || name == "python3"
            || name
                .strip_prefix("python3.")
                .is_some_and(|minor| !minor.is_empty() && minor.chars().all(|c| c.is_ascii_digit()))
    };
    let mut rest = words.iter().copied().skip_while(|w| assignment(w));
    if !rest.next().is_some_and(python) {
        return None;
    }
    let mut rest = rest.skip_while(|w| PYTHON_FLAGS.contains(w));
    if rest.next() != Some("-m")
        || rest.next() != Some("unittest")
        || rest.next() != Some("discover")
    {
        return None;
    }
    let mut start: Option<&str> = None;
    while let Some(word) = rest.next() {
        if UNITTEST_FLAGS.contains(&word) {
            continue;
        }
        let value = match word {
            "-s" | "--start-directory" | "-p" | "--pattern" => match rest.next() {
                Some(v) if !v.starts_with('-') => v,
                _ => return None,
            },
            _ => word
                .strip_prefix("--start-directory=")
                .or_else(|| word.strip_prefix("--pattern="))?,
        };
        if matches!(word, "-p" | "--pattern") || word.starts_with("--pattern=") {
            if !plain_pattern(value) {
                return None;
            }
            continue;
        }
        if start.replace(value).is_some() {
            return None;
        }
    }
    let start = start?;
    if start.contains(['\'', '"', '\\', '{']) {
        return None;
    }
    // A start word that names no folder is imported as a module (`pkg.tests` runs the tests of `pkg/tests`): a word of one part with a
    // dot may be one.
    normal_path(start).filter(|dir| dir.contains('/') || !dir.contains('.'))
}

/// Whether the shell hands a pattern of `unittest discover` over as the one word it reads: a word with none of the characters the shell
/// expands or unquotes, or such a word in one pair of single or double quotes around it whole.
fn plain_pattern(pattern: &str) -> bool {
    let special = |s: &str| s.contains(['*', '?', '[', '{', '\'', '"', '\\', '~']);
    let quoted = ['\'', '"']
        .iter()
        .find_map(|q| pattern.strip_prefix(*q).and_then(|p| p.strip_suffix(*q)));
    match quoted {
        Some(inner) => !inner.contains(['\'', '"', '\\']),
        None => !special(pattern),
    }
}

/// Whether every step discovers a folder of its own ([`unittest_dir`]) and no folder equals another or lies inside another.
fn dirs_apart(steps: &[&TestStep]) -> bool {
    let mut seen: Vec<String> = Vec::new();
    for s in steps {
        let Some(dir) = unittest_dir(&s.command) else {
            return false;
        };
        let inside = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
        if seen
            .iter()
            .any(|d| *d == dir || inside(d, &dir) || inside(&dir, d))
        {
            return false;
        }
        seen.push(dir);
    }
    true
}

/// The errors of a pytest stop while it collected the tests, from one line of output: `Interrupted: 381 errors during collection`, with
/// pytest's border of `!` around it (it prints the line right before its last summary line and runs no test). `None` for any other line.
/// pytest prints no such line when `-x` (`--maxfail`) stopped the collection (issue 1250): that stop is the second form of
/// [`collection_stop`], read over several lines, a summary of errors only with as many `ERROR <path>` lines of modules
/// ([`pytest_error_line`], [`errors_only_summary`]).
pub fn collection_stop_line(line: &str) -> Option<u32> {
    let rest = line
        .trim()
        .trim_matches('!')
        .trim()
        .strip_prefix("Interrupted: ")?;
    let (n, words) = rest.split_once(' ')?;
    let n: u32 = n.parse().ok()?;
    matches!(
        words,
        "error during collection" | "errors during collection"
    )
    .then_some(n)
}

/// The errors of the last pytest stop during collection in the output `tail` of a step, in one of two forms:
///
/// 1. the line `Interrupted: N errors during collection` ([`collection_stop_line`]), which pytest prints when it stopped after collecting;
/// 2. the stop of `-x` (`--maxfail`, issue 1250): a test module that cannot be imported stops the collection with exit 1, a
///    `stopping after 1 failures` border and no `Interrupted:` line. The last pytest summary line of the tail counts only errors (one or
///    more; warnings and deselected aside: [`errors_only_summary`]), and the lines of the short test summary in front of it (after its
///    border `short test summary info`, and after the summary line before it) hold exactly that many lines `ERROR <path>` or
///    `ERROR <path> - <message>` whose path has no `::` (a module, [`pytest_error_line`]) and no `ERROR` line of a test (`<path>::<test>`,
///    an error of a test that ran).
///
/// Every other tail is no stop: an error of a test, fewer `ERROR` lines than errors (a tail that lost the start of the short summary), a
/// tail with no short test summary (`-rN`), tests that ran beside the errors, a later summary of another run.
pub fn collection_stop(tail: &str) -> Option<u32> {
    tail.lines()
        .rev()
        .find_map(collection_stop_line)
        .or_else(|| maxfail_collection_stop(tail))
}

/// The second form of [`collection_stop`]. Only the lines of pytest's short test summary are read: those after its border
/// (`===== short test summary info =====`, [`is_short_summary_border`]), so a line a test printed that starts with `ERROR` names no module.
fn maxfail_collection_stop(tail: &str) -> Option<u32> {
    let lines: Vec<&str> = tail.lines().map(str::trim).collect();
    let last = lines.iter().rposition(|l| is_pytest_summary(l))?;
    let errors = errors_only_summary(lines[last])?;
    let start = lines[..last]
        .iter()
        .rposition(|l| is_pytest_summary(l))
        .map_or(0, |i| i + 1);
    let border = start
        + lines[start..last]
            .iter()
            .rposition(|l| is_short_summary_border(l))?;
    let mut modules = 0u32;
    for line in &lines[border + 1..last] {
        match pytest_error_line(line) {
            Some(true) => modules = modules.saturating_add(1),
            Some(false) => return None,
            None => {}
        }
    }
    (modules == errors).then_some(errors)
}

/// The `<n> <word>` parts of a pytest summary line (`1 error in 0.02s`, `===== 5 passed, 2 errors in 1.20s =====`): comma-separated parts,
/// then `in <time>s`, with pytest's border of `=` and `-` around it; no part for `no tests ran in <time>s`. `None` for a line of another shape.
fn pytest_summary_parts(line: &str) -> Option<Vec<(u32, &str)>> {
    let s = line.trim_matches(|c| c == '=' || c == '-' || c == ' ');
    let idx = s.rfind(" in ")?;
    let (head, rest) = (&s[..idx], &s[idx + 4..]);
    let secs = rest.split_whitespace().next()?.strip_suffix('s')?;
    if secs.is_empty() || !secs.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    if head == "no tests ran" {
        return Some(Vec::new());
    }
    head.split(", ")
        .map(|part| {
            let mut words = part.split_whitespace();
            let n = words.next()?.parse().ok()?;
            Some((n, words.next()?))
        })
        .collect()
}

/// Whether `line` is the border pytest prints above its short test summary: `short test summary info` between runs of `=`.
pub fn is_short_summary_border(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('=')
        && line.trim_matches(|c| c == '=' || c == ' ') == "short test summary info"
}

/// Whether `line` has the shape of a pytest summary line: comma-separated `<n> <word>` parts, or `no tests ran`, then `in <time>s`.
pub fn is_pytest_summary(line: &str) -> bool {
    pytest_summary_parts(line).is_some()
}

/// The errors of a pytest summary line that counts only errors, one or more (`1 error in 0.02s`, `2 errors, 1 warning in 0.09s`): warnings
/// and deselected tests aside, no other word. `None` for any other line.
pub fn errors_only_summary(line: &str) -> Option<u32> {
    let mut errors = 0u32;
    for (n, word) in pytest_summary_parts(line)? {
        match word {
            "error" | "errors" => errors = errors.saturating_add(n),
            "warning" | "warnings" | "deselected" => {}
            _ => return None,
        }
    }
    (errors > 0).then_some(errors)
}

/// A line of pytest's short test summary that names an error: `ERROR <path>` or `ERROR <path> - <message>`. `Some(true)` when the path is a
/// module (one word with no `::`: the module could not be collected), `Some(false)` for any other path (a test, `<path>::<test>`, whose
/// setup or teardown failed), `None` for a line that is no such line.
pub fn pytest_error_line(line: &str) -> Option<bool> {
    let rest = line.strip_prefix("ERROR ")?;
    let path = rest.split_once(" - ").map_or(rest, |(path, _)| path);
    if path.is_empty() || path.starts_with(char::is_whitespace) {
        return None;
    }
    Some(!path.contains("::") && !path.contains(char::is_whitespace))
}

/// `1 error during collection` or `N errors during collection`.
fn collection_words(n: u32) -> String {
    if n == 1 {
        "1 error during collection".to_string()
    } else {
        format!("{n} errors during collection")
    }
}

/// The counts of test steps that all have counts, as [`TestReport::summary`] states: the largest of each count among the steps of one runner, the groups
/// added, and groups with exactly the same counts taken once (two runners that report the same counts ran the same tests, as `pytest` does for a `unittest`
/// suite). A pytest group whose steps each name test files and no file twice ([`pytest_files`]) ran different tests in each step: its counts are added.
/// So does a unittest group whose steps each discover a folder ([`unittest_dir`]) that equals no other step's folder, lies inside none and
/// holds none (issue 1401); a group with a step the reading cannot read keeps the largest.
/// A count is never more than the sum of the steps and never less than the largest step. Two pytest steps whose commands name other files
/// can still share tests the commands do not name (an `addopts` path of the settings, a test module that imports another's tests): the
/// reading follows only the words of the commands.
fn combine_counts(tests: &[&TestStep]) -> TestCounts {
    let mut groups: Vec<(Option<&str>, Vec<&TestStep>)> = Vec::new();
    for step in tests {
        if step.counts.is_none() {
            continue;
        }
        let runner = step.counts_from.as_deref();
        match groups.iter_mut().find(|(r, _)| *r == runner) {
            Some((_, g)) => g.push(step),
            None => groups.push((runner, vec![step])),
        }
    }
    let add = |a: TestCounts, b: TestCounts| TestCounts {
        passed: a.passed.saturating_add(b.passed),
        failed: a.failed.saturating_add(b.failed),
        skipped: a.skipped.saturating_add(b.skipped),
    };
    let largest = |a: TestCounts, b: TestCounts| TestCounts {
        passed: a.passed.max(b.passed),
        failed: a.failed.max(b.failed),
        skipped: a.skipped.max(b.skipped),
    };
    let mut distinct: Vec<TestCounts> = Vec::new();
    for (runner, steps) in groups {
        let apart = match runner {
            Some("pytest") => files_apart(&steps),
            Some("unittest") => dirs_apart(&steps),
            _ => false,
        };
        let c = steps
            .iter()
            .filter_map(|s| s.counts)
            .reduce(|a, b| if apart { add(a, b) } else { largest(a, b) })
            .unwrap_or_default();
        if !distinct.contains(&c) {
            distinct.push(c);
        }
    }
    distinct
        .into_iter()
        .fold(TestCounts::default(), |acc, c| TestCounts {
            passed: acc.passed.saturating_add(c.passed),
            failed: acc.failed.saturating_add(c.failed),
            skipped: acc.skipped.saturating_add(c.skipped),
        })
}

/// The last `max` bytes of `s`, cut at a character boundary, and whether anything was cut.
fn tail_bytes(s: &str, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s.to_string(), false);
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    (s[start..].to_string(), true)
}

/// The service and the image of a detail line that names a Compose service the report started no server for: the words
/// [`TestReport::summary`] writes from a line of [`NO_STAND_IN_PREFIX`], `compose service <service> (<image> in <file>) was not started:...`.
/// A service key holds no space and an image no whitespace, as the reading of the Compose file keeps them. `None` for any other line.
fn no_stand_in_parts(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("compose service ")?;
    let (service, rest) = rest.split_once(" (")?;
    let (image, rest) = rest.split_once(" in ")?;
    let (_, rest) = rest.split_once(')')?;
    (rest.starts_with(" was not started: ") && !service.contains(' ') && !image.contains(' '))
        .then_some((service, image))
}

/// The number of a detail line that counts the other Compose services the report started no server for: `<n> more compose
/// services were not started.` `None` for any other line.
fn no_stand_in_more(line: &str) -> Option<usize> {
    let n = line
        .strip_suffix(" more compose services were not started.")
        .or_else(|| line.strip_suffix(" more compose service was not started."))?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| n.parse().ok())
        .flatten()
}

/// `tail`, the end of an output whose front was cut off, without the lines of the forms [`IN_PLACE_PREFIX`], [`LEFT_OUT_PREFIX`] and
/// [`NO_STAND_IN_PREFIX`] at its head. agentd writes those lines at the head of the whole output, so a line of that form that leads what a cut left is one
/// the repository printed, and nothing may read it as agentd's.
fn without_plan_lines(tail: String) -> String {
    let mut rest = tail.as_str();
    while rest.starts_with(IN_PLACE_PREFIX)
        || rest.starts_with(LEFT_OUT_PREFIX)
        || rest.starts_with(NO_STAND_IN_PREFIX)
    {
        rest = rest.split_once('\n').map_or("", |(_, after)| after);
    }
    if rest.len() == tail.len() {
        tail
    } else {
        rest.to_string()
    }
}

/// The note for a `cargo test` the harness chose from the manifest of a workspace of `members` members. It opens with why the
/// harness chose the command: the repository names no test command, or, for a step that stands in place of logged commands,
/// the lifecycle log names only a part of the Rust tests; such a step may stand beside commands the log does name. For a step that
/// was never started (`not_started`, [`never_started`], issue 1473) the second sentence says what the command would run and that it was not
/// started; the not-run reason is not repeated, because the sentence and the step's detail line carry it.
fn plan_note_text(members: u32, in_place: bool, not_started: bool) -> String {
    let why = if in_place {
        "The lifecycle log names only a part of the Rust tests"
    } else {
        "The repository names no test command"
    };
    let runs = if not_started {
        format!(
            "It would run the tests of the whole workspace, {members} members, but it was not started."
        )
    } else {
        format!("It runs the tests of the whole workspace, {members} members.")
    };
    format!(
        "{why}, so the harness chose `{PLAN_NOTE_COMMAND}` from the manifest (Cargo.toml). {runs} A `.ham/test-command` file in the repository names a narrower command."
    )
}

/// Whether agentd listed `step` as not run without starting it, which is how the
/// summary words the plan note of such a step (issue 1473). It is read from the fields alone, never from the words of the not-run reason: marked not
/// run, no exit code, no time and no limit.
/// A step that started has an exit code, a duration or a limit; a stopped step keeps its duration and limit when agentd marks it not run.
fn never_started(step: &TestStep) -> bool {
    step.is_not_run() && step.exit_code.is_none() && step.duration_ms == 0 && step.limit_s.is_none()
}

/// A command as it stands inside backticks in a sentence: a backtick of its own becomes an apostrophe.
fn quoted(command: &str) -> String {
    plain(command).replace('`', "'")
}

/// The most finished commands that the sentence of a stopped report names one by one (issue 1296); one more phrase counts the others.
const MAX_FINISHED_NAMED: usize = 3;

/// `n` with a comma between thousands: `8,404`.
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `(command, exit code, counts)` of a line of `details` that a finished test command wrote: `` `cmd`: exit 100, 8403 passed, 1 failed `` with
/// an optional `, N skipped` and what follows it, or `` `cmd`: exit 1, counts not read `` (and any other words after the exit code) with no
/// counts; a command that finished with no exit code (`` `cmd`: no code, ... ``) gives the code `None` (issue 1296). A line of a command that was
/// stopped or not run gives `None` (issue 1296 and its review).
fn finished_line_parts(line: &str) -> Option<(&str, Option<i32>, Option<TestCounts>)> {
    let rest = line.strip_prefix('`')?;
    let (command, code, rest) = match rest.split_once("`: exit ") {
        Some((command, rest)) => {
            let (code, rest) = rest.split_once(", ")?;
            (command, Some(code.parse().ok()?), rest)
        }
        None => {
            let (command, rest) = rest.split_once("`: no code, ")?;
            (command, None, rest)
        }
    };
    let counts = || {
        let (passed, rest) = rest.split_once(" passed, ")?;
        let (failed, rest) = rest.split_once(" failed")?;
        let skipped = rest
            .strip_prefix(", ")
            .and_then(|r| r.split_once(" skipped"))
            .and_then(|(n, _)| n.parse().ok())
            .unwrap_or(0);
        Some(TestCounts {
            passed: passed.parse().ok()?,
            failed: failed.parse().ok()?,
            skipped,
        })
    };
    Some((command, code, counts()))
}

/// Whether `details` hold the line that counts the lines they had no room for ([`not_listed_detail`]): then a list read from them is not
/// whole, and its sentence ends with [`CUT_LIST_TAIL`] (issue 1296).
fn details_cut(details: &[String]) -> bool {
    details.iter().any(|l| l.ends_with(NOT_LISTED_END))
}

/// The words that close a list of the sentence of a stopped report read from details that were cut (issue 1296).
const CUT_LIST_TAIL: &str = " and more; see evidence/test-report.json";

/// The command of a line of `details` that a command `why` kept from starting wrote: `` `cmd`: not run (<why>). `` (review of issue 1296).
fn not_started_line_command<'a>(line: &'a str, why: &str) -> Option<&'a str> {
    let rest = line.strip_prefix('`')?;
    rest.strip_suffix(&format!("`: not run ({why})."))
}

/// The starts of the line that says what stopped a report after a failure (issue 1500), beside [`CANCEL_STOPPED_REPORT`].
const DEADLINE_ENDED_REPORT: &str = "The run's deadline ended the report";
const STAGE_TIME_ENDED_REPORT: &str = "The report's overall time limit ended the report";
const TIME_ENDED_REPORT: &str = "The report's time limit ended the report";
const DISK_STOPPED_REPORT: &str = "A full disk stopped the report";
const STOPPERS: [&str; 5] = [
    CANCEL_STOPPED_REPORT,
    DEADLINE_ENDED_REPORT,
    STAGE_TIME_ENDED_REPORT,
    TIME_ENDED_REPORT,
    DISK_STOPPED_REPORT,
];
/// The end of the count of the test commands that had ended, in the lines of [`TestReport::after_failure_lines`].
const HAD_ENDED: &str = " test commands had ended";
/// The words of a line about an install that stopped commands: ``Setup `npm ci` failed too, so `npm test` and 1 more did not run.``
const SETUP_LINE_START: &str = "Setup `";
const SETUP_STOPPED: &str = ", so ";
const DID_NOT_RUN: &str = " did not run.";
/// The most characters of a command in those lines: with an install of [`MAX_SETUP_REASON_COMMAND_CHARS`] the line stays inside
/// [`MAX_SUMMARY_DETAIL_CHARS`].
const MAX_AFTER_FAILURE_COMMAND_CHARS: usize = 80;
/// The start of the line of [`TestReport::failed_too`].
const FAILED_TOO: &str = "Failed too: ";
/// The most failures that line names; it counts the others.
const MAX_FAILED_TOO_NAMED: usize = 2;
/// The most lines of [`TestReport::after_failure_lines`] the details take, beside the line of the stop, so they leave room for the steps.
const MAX_AFTER_FAILURE_LINES: usize = 8;

/// A command for a line of [`TestReport::after_failure_lines`]: cut from its end and marked with [`CUT_MARK`] when it is too long.
fn short_command(command: &str) -> String {
    let command = quoted(command);
    if command.chars().count() <= MAX_AFTER_FAILURE_COMMAND_CHARS {
        return command;
    }
    let room = MAX_AFTER_FAILURE_COMMAND_CHARS - CUT_MARK.len();
    format!("{}{CUT_MARK}", cut_chars(&command, room))
}

/// How the line of a stopped report goes on (issue 1500): `ended` of the `of` test commands of the plan ran to their end or their own limit.
fn when_stopped(ended: usize, of: usize) -> String {
    match (ended, of) {
        (ended, of) if ended >= of => "before every command had ended".to_string(),
        (0, 1) => "before the test command had ended".to_string(),
        (0, of) => format!("before any of the {of} test commands had ended"),
        (ended, of) => format!("after {ended} of {of} test commands had ended"),
    }
}

/// What happened to a command the report chose or guessed, stopped at its time limit and listed as not run, from its reason
/// ([`STOPPED_CHOICE`], [`guess_still_building_reason`]): the words behind the command. `None` for any other reason.
fn choice_stop_words(why: &str) -> Option<String> {
    if let Some(limit) = why.strip_prefix(STOPPED_CHOICE) {
        return Some(format!(" was {STOPPED_CHOICE}{limit}"));
    }
    guess_still_building_after_s(why)
        .map(|s| format!(" was stopped after {s} s while it was still building"))
}

/// The lines of [`TestReport::after_failure_lines`] as the sentence reads them back from `details` (issue 1500), so the summary needs no
/// member for them and every reader gives the same words. No line of a step is taken for one of them: such a line has `: ` behind its command,
/// and a command in backticks holds no backtick of its own ([`quoted`]).
#[derive(Default)]
struct AfterFailure<'a> {
    /// The installs that stopped commands: the install, what happened to it, and the commands as [`named`] writes them.
    installs: Vec<(&'a str, &'a str, &'a str)>,
    /// The commands stopped at their limit that are listed as not run.
    stops: Vec<&'a str>,
    /// The failures that no other words name ([`TestReport::failed_too`]).
    failed_too: Option<&'a str>,
    /// What stopped the report, without its full stop.
    stopper: Option<&'a str>,
    /// The count alone, for a report that nothing stopped, without its full stop.
    count: Option<&'a str>,
    /// How many test commands the plan has, when a line counts them.
    of: Option<usize>,
}

impl<'a> AfterFailure<'a> {
    /// `None` for details without such a line, so for every report that left no command unrun behind a failure and for a summary of an older
    /// build.
    fn of(details: &'a [String]) -> Option<Self> {
        let counted = |text: &str| -> Option<usize> {
            let (ended, of) = text.strip_suffix(HAD_ENDED)?.split_once(" of ")?;
            printed_number::<usize>(ended)?;
            printed_number::<usize>(of)
        };
        let mut found = Self::default();
        for line in details.iter().map(String::as_str) {
            // The line of the stop, whole or in front of the count of the lines left out.
            let stop = match line.strip_suffix(NOT_LISTED_END) {
                Some(shared) => shared.rsplit_once("; ").map_or("", |(stop, _)| stop),
                None => line.trim_end_matches('.'),
            };
            if let Some(when) = STOPPERS.iter().find_map(|who| stop.strip_prefix(*who)) {
                found.stopper = Some(stop);
                found.of = when.strip_prefix(" after ").and_then(counted);
            } else if let Some(of) = counted(stop) {
                found.count = Some(stop);
                found.of = Some(of);
            } else if line.starts_with(FAILED_TOO) {
                found.failed_too = Some(line);
            } else if let Some(install) = setup_line_parts(line) {
                found.installs.push(install);
            } else if line
                .strip_prefix('`')
                .and_then(|r| r.split_once('`'))
                .is_some_and(|(_, rest)| rest.starts_with(" was stopped "))
            {
                found.stops.push(line);
            }
        }
        let any = found.stopper.is_some()
            || found.count.is_some()
            || !found.installs.is_empty()
            || !found.stops.is_empty();
        any.then_some(found)
    }

    /// `sentence`, the words of the failure, with what left commands unrun behind it: with `installs` the installs that stopped commands, then
    /// the commands stopped at their limit, then the failures no other words name, then what stopped the report. A report that nothing stopped ends with the count. `kept` is the
    /// sentence of [`TestReportSummary::kept_from_starting`], which names the time that ended the report and the setting that moves it: it
    /// stands in place of the line of the stop, with that line's count behind it.
    fn behind(&self, sentence: &str, installs: bool, kept: Option<String>) -> String {
        let mut parts: Vec<String> = Vec::new();
        if installs {
            parts.extend(self.installs.iter().map(|(setup, how, commands)| {
                format!("{SETUP_LINE_START}{setup}`{how}{SETUP_STOPPED}{commands}{DID_NOT_RUN}")
            }));
        }
        parts.extend(self.stops.iter().map(|l| (*l).to_string()));
        parts.extend(self.failed_too.map(str::to_string));
        let counted = self.stopper.and_then(|stop| stop.split_once(" after "));
        match (kept, counted) {
            (Some(kept), Some((_, count))) => parts.push(format!("{kept} {count}.")),
            (kept, _) => {
                parts.extend(self.stopper.map(|stop| format!("{stop}.")));
                parts.extend(kept);
            }
        }
        if let Some(count) = self.count {
            match parts.last_mut() {
                Some(last) => *last = format!("{}; {count}.", last.trim_end_matches('.')),
                None => parts.push(format!("{count}.")),
            }
        }
        parts.insert(0, sentence.to_string());
        parts.join(" ")
    }
}

/// The install, what happened to it and the commands it stopped, of a line about an install in [`TestReport::after_failure_lines`]. `None`
/// for any other line.
fn setup_line_parts(line: &str) -> Option<(&str, &str, &str)> {
    let (setup, rest) = line.strip_prefix(SETUP_LINE_START)?.split_once('`')?;
    let (how, commands) = rest.strip_suffix(DID_NOT_RUN)?.split_once(SETUP_STOPPED)?;
    Some((setup, how, commands))
}

/// The words between the commands the first failed setup stopped and the commands a second one stopped, in the line
/// [`TestReport::summary`] writes in `reason`.
const ALSO_STOPPED: &str = "; also ";

/// The parts of the line [`TestReport::summary`] writes in `reason` for the first command that was not run, ``NOT RUN: `<command>` (<why>)``
/// with `, and N more` for more such commands: the command, the why and N. `None` for any other line. What the line says of a second
/// setup ([`also_stopped`]) is no part of them.
fn not_run_parts(line: &str) -> Option<(&str, &str, usize)> {
    let line = match also_stopped(line) {
        Some(_) => line
            .rsplit_once(ALSO_STOPPED)
            .map_or(line, |(head, _)| head),
        None => line,
    };
    group_parts(line.strip_prefix(NOT_RUN_PREFIX)?)
}

/// The advice the sentence adds to a line of [`NOT_RUN_PREFIX`] whose first command is a guess stopped while still building:
/// [`raise_limit_advice`] with the minutes of [`suggested_report_minutes`] for the seconds its reason names
/// ([`guess_still_building_after_s`]). `None` for any other line, and for a limit already at the largest.
fn still_building_advice(line: &str) -> Option<String> {
    let (_, why, _) = not_run_parts(line)?;
    let after_s = guess_still_building_after_s(why)?;
    suggested_report_minutes(after_s).map(raise_limit_advice)
}

/// The parts of one group of commands that were not run, `` `<command>` (<why>)`` with `, and N more`: the command, the why and N.
fn group_parts(group: &str) -> Option<(&str, &str, usize)> {
    let rest = group.strip_prefix('`')?;
    let (command, rest) = rest.split_once('`')?;
    let rest = rest.strip_prefix(" (")?;
    // The count is the end of the group. Words of a command inside the why that look like its start (`), and `) are no count.
    let counted = rest.rsplit_once("), and ").and_then(|(why, n)| {
        let more = n.strip_suffix(" more")?.parse::<usize>().ok()?;
        Some((why, more))
    });
    let (why, more) = match counted {
        Some(parts) => parts,
        None => (rest.strip_suffix(')')?, 0),
    };
    Some((command, why, more))
}

/// What the line [`TestReport::summary`] writes in `reason` says of a second setup that failed and stopped commands of its own:
/// the first of those commands, the setup and the number of the other commands. The words are read only in the form the summary writes,
/// ``; also `<command>` (skipped: the setup step `<setup>` failed)`` at the end of the line. `None` for a line without them.
fn also_stopped(line: &str) -> Option<(&str, &str, usize)> {
    let (_, group) = line.rsplit_once(ALSO_STOPPED)?;
    let (command, why, more) = group_parts(group)?;
    Some((command, setup_named(why)?, more))
}

/// What the reader or the shell found in a command that could not be read ([`COULD_NOT_READ`]): the first line of the step's output after the
/// `NOT RUN:` line and the plan notes, which agentd writes. Backquotes become apostrophes, so the quoted command stays the only quoted text
/// of the line [`TestReport::summary`] writes; its count stays readable, because it is read from the end of the line. `None` for a step with
/// another reason or no such line.
fn not_read_detail(step: &TestStep) -> Option<String> {
    if step.not_run_reason() != Some(COULD_NOT_READ) {
        return None;
    }
    let line = plain(step.head_lines().next()?.trim());
    (!line.is_empty()).then(|| line.replace('`', "'"))
}

/// `` `<command>` `` or `` `<command>` and N more ``.
fn named(command: &str, more: usize) -> String {
    match more {
        0 => format!("`{command}`"),
        n => format!("`{command}` and {n} more"),
    }
}

/// A head line about the plan: the prefix, then the command in backticks, cut to [`MAX_PLAN_LINE_COMMAND_CHARS`] characters, and the
/// number of the other commands.
fn plan_line(prefix: &str, command: &str, more: usize) -> String {
    let command = cut_chars(&quoted(command), MAX_PLAN_LINE_COMMAND_CHARS);
    format!("{prefix}{}", named(&command, more))
}

/// The command and the number of the other commands of a line [`plan_line`] wrote with `prefix`. The whole line must be in that form: a
/// command in backticks that is not empty, then nothing or `` and N more`` with an N of at least 1. `None` for any other line, so words written
/// after the command are never read.
fn plan_line_parts<'a>(line: &'a str, prefix: &str) -> Option<(&'a str, usize)> {
    let rest = line.strip_prefix(prefix)?.strip_prefix('`')?;
    let (command, rest) = rest.split_once('`')?;
    if command.is_empty() {
        return None;
    }
    Some((command, more_of(rest)?))
}

/// The largest number of other commands a plan line may count. A lifecycle log is read up to 1 MiB, so it holds far fewer rows; a larger
/// number is not agentd's, and the counts of the lines can be added without care for overflow.
const MAX_PLAN_LINE_MORE: usize = 1_000_000;

/// The number a plan line gives after its command: 0 for nothing, N for `` and N more`` with an N of 1 to [`MAX_PLAN_LINE_MORE`]. `None`
/// for anything else.
fn more_of(counted: &str) -> Option<usize> {
    if counted.is_empty() {
        return Some(0);
    }
    let digits = counted.strip_prefix(" and ")?.strip_suffix(" more")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=MAX_PLAN_LINE_MORE).contains(n))
}

/// The reason a line of [`LEFT_OUT_PREFIX`] gives after `; `, in the words [`left_out_line_of`] writes. `None` for any other words.
fn left_out_why(field: &str) -> Option<LeftOutWhy> {
    match field {
        "packages" => return Some(LeftOutWhy::Packages(None)),
        "not reached" => return Some(LeftOutWhy::NotReached),
        "more than one project" => return Some(LeftOutWhy::Projects),
        _ => {}
    }
    let file = field.strip_prefix("packages in ")?;
    plain_file_name(file).then(|| LeftOutWhy::Packages(Some(file.to_string())))
}

/// `text` as a number written the way a number is printed: digits, with `-` in front of a negative one, and no leading zero.
fn printed_number<T: std::str::FromStr + ToString>(text: &str) -> Option<T> {
    text.parse::<T>().ok().filter(|n| n.to_string() == text)
}

/// What a line of [`LEFT_OUT_PREFIX`] says of the last logged run of its command behind `; `: the words `logged` and [`logged_words`].
/// `None` for any other words, also for words of a run that passed, which agentd does not write.
fn logged_failure(field: &str) -> Option<LoggedRun> {
    let words = field.strip_prefix("logged ")?;
    let (code, failed) = match words.strip_prefix("exit ") {
        None => (None, Some(words)),
        Some(rest) => match rest.split_once(", ") {
            Some((code, failed)) => (Some(code), Some(failed)),
            None => (Some(rest), None),
        },
    };
    let exit_code = match code {
        Some(text) => Some(printed_number::<i32>(text)?),
        None => None,
    };
    let failed = match failed {
        Some(text) => Some(printed_number::<u32>(text.strip_suffix(" failed")?)?),
        None => None,
    };
    let run = LoggedRun {
        exit_code,
        passed: None,
        failed,
    };
    (logged_words(&run).as_deref() == Some(words)).then_some(run)
}

/// What a line [`left_out_line_of`] wrote says. The whole line must be in that form: the command in backticks, the number of the others,
/// then, each behind `; ` and in agentd's own words, the reason when there is one and what the log recorded when the last run did not
/// pass. `None` for any other line, so words a repository wrote after a line of this form are never read.
fn left_out_parts(line: &str) -> Option<LeftOutNote<'_>> {
    let rest = line.strip_prefix(LEFT_OUT_PREFIX)?.strip_prefix('`')?;
    let (command, rest) = rest.split_once('`')?;
    if command.is_empty() {
        return None;
    }
    let mut fields = rest.split("; ");
    let more = more_of(fields.next()?)?;
    let mut why = LeftOutWhy::NoSuiteCommand;
    let mut field = fields.next();
    if let Some(known) = field.and_then(left_out_why) {
        why = known;
        field = fields.next();
    }
    let mut logged = None;
    if let Some(words) = field {
        logged = Some(logged_failure(words)?);
        field = fields.next();
    }
    if field.is_some() {
        return None;
    }
    Some(LeftOutNote {
        command,
        more,
        why,
        logged,
    })
}

/// What a line of [`NOT_AGAIN_PREFIX`] says, when the whole line is in the form agentd writes: ``not run again `<command>`;
/// logged <words>; passed later as `<command>` `` or ``not run again <n> more``. A command inside backticks holds no backtick of its own.
fn not_again_parts(line: &str) -> Option<NotAgainNote<'_>> {
    let rest = line.strip_prefix(NOT_AGAIN_PREFIX)?;
    if let Some(count) = rest.strip_suffix(" more") {
        return (!count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()))
            .then(|| count.parse().ok())
            .flatten()
            .map(NotAgainNote::More);
    }
    let (command, rest) = rest.strip_prefix('`')?.split_once('`')?;
    let (recorded, rest) = rest
        .strip_prefix("; logged ")?
        .split_once("; passed later as `")?;
    let passed_as = rest.strip_suffix('`')?;
    (!command.is_empty()
        && !recorded.is_empty()
        && !passed_as.is_empty()
        && !passed_as.contains('`')
        && !recorded.contains('`'))
    .then_some(NotAgainNote::Command {
        command,
        recorded,
        passed_as,
    })
}

/// The detail line of a command the plan did not run again, for EVIDENCE.md and the card: which, what the log recorded and
/// the later command of the log that passed. [`not_again_count`] reads it back.
fn not_again_detail(note: &NotAgainNote<'_>) -> String {
    match note {
        NotAgainNote::Command {
            command,
            recorded,
            passed_as,
        } => format!(
            "`{command}`{OF_THE_LOG} {NOT_RUN_AGAIN}: the log recorded {recorded} for it, and a later run of the same suite passed as `{passed_as}`."
        ),
        NotAgainNote::More(n) => {
            format!("{n} more failed commands{OF_THE_LOG} {WERE_NOT_RUN_AGAIN}.")
        }
    }
}

/// The words of a detail line of [`not_again_detail`].
const NOT_RUN_AGAIN: &str = "was not run again";
const WERE_NOT_RUN_AGAIN: &str = "were not run again";

/// The number of failed commands of the lifecycle log that a detail line says were not run again: a line
/// [`not_again_detail`] wrote. `None` for any other line.
fn not_again_count(line: &str) -> Option<usize> {
    if let Some(rest) = line.strip_prefix('`') {
        let (_, rest) = rest.split_once('`')?;
        return rest
            .strip_prefix(OF_THE_LOG)?
            .strip_prefix(' ')?
            .starts_with(&format!("{NOT_RUN_AGAIN}: "))
            .then_some(1);
    }
    let (n, rest) = line.split_once(" more failed commands")?;
    (rest == format!("{OF_THE_LOG} {WERE_NOT_RUN_AGAIN}.") && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| n.parse().ok())
        .flatten()
}

/// The words of a detail line between the result of a step and the commands of the lifecycle log it ran in place of.
const RAN_IN_PLACE_OF: &str = "; it ran in place of ";
/// The same for a step that was not run or was stopped at its limit: it did not run in place of the commands, it stands there.
const STANDS_IN_PLACE_OF: &str = "; it stands in place of ";
/// The words of a detail line behind the commands of the lifecycle log it names.
const OF_THE_LOG: &str = " of the lifecycle log";

/// The number of commands of the lifecycle log that a detail line says its step stands in place of: the words
/// [`TestReport::summary`] writes behind the result of such a step. `None` for a line without them. A command inside backticks holds no
/// backtick of its own ([`quoted`]), so the words of a command are never taken for them.
fn in_place_count(line: &str) -> Option<usize> {
    [RAN_IN_PLACE_OF, STANDS_IN_PLACE_OF]
        .iter()
        .flat_map(|words| line.match_indices(words))
        .find_map(|(at, words)| {
            let rest = line[at + words.len()..].strip_prefix('`')?;
            let (_, rest) = rest.split_once('`')?;
            let (counted, rest) = rest.split_once(OF_THE_LOG)?;
            rest.starts_with(", which name")
                .then(|| more_of(counted))
                .flatten()
                .map(|more| more + 1)
        })
}

/// The number of commands of the lifecycle log that a detail line says were left out with nothing in their place: a line
/// [`left_out_detail`] wrote. `None` for any other line.
fn left_out_count(line: &str) -> Option<usize> {
    let rest = line.strip_prefix('`')?;
    let (_, rest) = rest.split_once('`')?;
    let (counted, rest) = rest.split_once(OF_THE_LOG)?;
    (rest.starts_with(" was left out: ") || rest.starts_with(" were left out: "))
        .then(|| more_of(counted))
        .flatten()
        .map(|more| more + 1)
}

/// The detail line of commands of the lifecycle log that the plan left out with nothing in their place: which, that each names a
/// part of a suite, why no command of the report stands in their place, and what the log recorded for the command named when its last
/// run did not pass.
fn left_out_detail(note: &LeftOutNote<'_>) -> String {
    let (verb, they) = if note.more == 0 {
        ("was", "it")
    } else {
        ("were", "they")
    };
    let why = match &note.why {
        LeftOutWhy::NoSuiteCommand => "the report found no command for the whole suite".to_string(),
        LeftOutWhy::Packages(Some(file)) => {
            format!("{file} names packages that the report does not install")
        }
        LeftOutWhy::Packages(None) => {
            "a file of the repository names packages that the report does not install".to_string()
        }
        LeftOutWhy::NotReached if note.more == 0 => {
            "the report found no command for the whole suite that runs the file it names"
                .to_string()
        }
        LeftOutWhy::NotReached => {
            "the report found no command for the whole suite that runs the files they name"
                .to_string()
        }
        LeftOutWhy::Projects => {
            "the log runs these tests in more than one project folder, so the report added no command at the root"
                .to_string()
        }
        // No line of the log gives this reason (its line is read by `TestStep::file_left_out`); the words are there for completeness.
        LeftOutWhy::PastStepBound { named, .. } => format!(
            "the test command file named {named} commands, more than the {MAX_REPORT_STEPS} steps one report holds"
        ),
    };
    let recorded = match note.logged.as_ref().and_then(logged_words) {
        None => String::new(),
        Some(words) if note.more == 0 => format!("; the log recorded {words} for it"),
        Some(words) => format!("; the log recorded {words} for `{}`", note.command),
    };
    format!(
        "{}{OF_THE_LOG} {verb} left out: {they} {}, and {why}{recorded}.",
        named(note.command, note.more),
        names_a_part(note.more)
    )
}

/// What the commands of a plan line have in common, as the words after `which` or `it`: each names a part of a suite.
fn names_a_part(more: usize) -> &'static str {
    match more {
        0 => "names a test file, a test or a filter",
        _ => "name test files, tests or filters",
    }
}

impl TestReportSummary {
    /// The start of the sentence when more than one test command ran and at least one of them failed (protocol 1.69.0):
    /// ``1 of 3 test commands failed in a clean checkout. `<command>` `` or ``3 of 8 test commands failed in a clean checkout. The first,
    /// `<command>`, ``. `None` for a summary without [`Self::test_command_outcomes`], when no test command failed and when no command
    /// failed. `planned` is the number of test commands of the plan when commands were left unrun behind the failure (issue 1500): the start
    /// then counts them all, also when the command that failed is the only one that ran.
    fn several_failed_lead(&self, failed: &str, planned: Option<usize>) -> Option<String> {
        self.failed_command.as_ref()?;
        let (n, of) = match (self.test_command_outcomes, planned.filter(|of| *of > 1)) {
            (Some(o), Some(of)) => (o.failed, of),
            (Some(o), None) if o.run > 1 => (o.failed, o.run as usize),
            (None, Some(of)) => (1, of),
            _ => return None,
        };
        match n {
            0 => None,
            1 => Some(format!(
                "1 of {of} test commands failed in a clean checkout. `{failed}`"
            )),
            n => Some(format!(
                "{n} of {of} test commands failed in a clean checkout. The first, `{failed}`,"
            )),
        }
    }

    /// What the runner reported for the test commands that ran, as the end of a sentence. When only some of them have counts
    /// ([`Self::partial_counts`]), those counts with how many commands they cover, and the first command whose counts could not be read.
    fn counts_words(&self) -> String {
        match (self.counts, &self.partial_counts) {
            (Some(c), _) => format!(
                "the runner reported {} passed, {} failed",
                c.passed, c.failed
            ),
            (None, Some(p)) => {
                let run = self.test_command_outcomes.map_or(0, |o| o.run);
                let more = match run.saturating_sub(p.counted).saturating_sub(1) {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                format!(
                    "the runner reported {} passed, {} failed for {} of them; the test counts of `{}`{more} could not be read",
                    p.counts.passed,
                    p.counts.failed,
                    p.counted,
                    quoted(&p.uncounted_command)
                )
            }
            (None, None) => "the runner's test counts could not be read".to_string(),
        }
    }

    /// The sentence of a report whose only commands left out could not run as written: the commands that ran come first, then the
    /// command the log wrote with the words the runner refused. `None` when `line` is about another reason.
    fn as_written_sentence(&self, line: &str) -> Option<String> {
        let (command, why, more) = not_run_parts(line)?;
        let rest = why.strip_prefix(NOT_AS_WRITTEN)?;
        // The reason is the first command's, and it names that command's path. For `<command> and N more` it would give that path to the others,
        // so the sentence says what each of them lacks without naming it.
        let rest = if more == 0 {
            rest
        } else {
            ": the clean checkout has no file or directory that each of them names"
        };
        let written = format!("{} {NOT_AS_WRITTEN}{rest}.", named(command, more));
        Some(match self.command {
            None => written,
            Some(_) => format!(
                "The test commands that ran exited 0 in a clean checkout; {}. {written}",
                self.counts_words()
            ),
        })
    }

    /// The sentence of a report whose first command left out is one the report added behind the model's own commands and then stopped at
    /// its time limit ([`STOPPED_CHOICE`]) or never started for want of time ([`NO_TIME_FOR_CHOICE`]): the commands that ran come
    /// first, as for a command that could not run as written, then the command and what happened to it. `None` when `line` is about
    /// another reason.
    fn choice_not_run_sentence(&self, line: &str) -> Option<String> {
        let (command, why, more) = not_run_parts(line)?;
        let what = if let Some(limit) = why.strip_prefix(STOPPED_CHOICE) {
            format!("`{command}` was stopped at its time limit{limit}")
        } else if why == NO_TIME_FOR_CHOICE {
            format!("`{command}` did not run: {NO_TIME_FOR_CHOICE}")
        } else {
            return None;
        };
        let others = match more {
            0 => String::new(),
            1 => ", and 1 more command did not run".to_string(),
            n => format!(", and {n} more commands did not run"),
        };
        let chosen = format!("{what}{others}.");
        Some(match self.command {
            None => chosen,
            Some(_) => format!(
                "The test commands that ran exited 0 in a clean checkout; {}. {chosen}",
                self.counts_words()
            ),
        })
    }

    /// The first line of `reason`: why the report ended as it did, or the first command that was not run. The second line, if any, is the plan note.
    fn why(&self) -> Option<&str> {
        self.reason
            .as_deref()
            .and_then(|r| r.lines().next())
            .filter(|l| !l.is_empty())
    }

    /// The note EVIDENCE.md adds for a command the harness chose from the manifest of a Cargo workspace: the second line of `reason`, which
    /// [`TestReport::summary`] writes from [`TestStep::plan_note_members`]. `None` for any other report, also for a summary an older build wrote.
    /// [`TestReportSummary::sentence`] does not carry it.
    pub fn plan_note(&self) -> Option<&str> {
        self.reason
            .as_deref()
            .and_then(|r| r.split_once('\n'))
            .map(|(_, note)| note)
            .filter(|n| !n.is_empty())
    }

    /// The cause a stopped report names (issue 1296): the first line of `reason` says whether the command's own limit, the overall time a stage
    /// turned on or the run's deadline stopped it. `None` for a report that was not stopped, and for a stopped one whose reason an older worker
    /// wrote in other words.
    pub fn stop_cause(&self) -> Option<StopCause> {
        if self.status != TestReportStatus::TimedOut {
            return None;
        }
        let why = self.why()?;
        // A command stopped at its own limit stays blamed on its own limit when the time of the report ran out later, between two commands.
        if matches!(why, STAGE_TIME_BETWEEN_REASON | DEADLINE_BETWEEN_REASON)
            && self.timed_out.is_some()
        {
            return Some(StopCause::OwnLimit);
        }
        stop_cause_of(why)
    }

    /// The note EVIDENCE.md adds for a report that stopped early: the command, how long it had, and the one setting or rule that stopped it
    /// (issue 1296). Each cause has its words. The limit for one command is the client setting `run.report_command_minutes` and the stage variable
    /// `AGENTD_REPORT_STEP_S`; an overall time a stage turned on is `AGENTD_REPORT_BUDGET_S` (issue 1132); the run's deadline is the run's longest
    /// time, the client setting `run.max_run_hours` or the start option `--max-run-hours`. `None` when the report was not stopped, and when no
    /// command was stopped and the reason names no cause (a report of an older worker).
    /// [`TestReportSummary::sentence`] does not carry it: `ham` adds its own advice to the sentence, and the setting would show twice.
    pub fn limit_note(&self) -> Option<String> {
        let cause = self.stop_cause();
        let Some(t) = self.timed_out.as_ref() else {
            return match cause? {
                StopCause::StageTime => Some(format!(
                    "The report's overall time ran out before every command ran. A stage can turn on one overall time for the checkout and all commands of a \
                     report with the stage variable `{REPORT_BUDGET_VARIABLE}`; this stage did."
                )),
                StopCause::Deadline => Some(format!(
                    "The run's deadline came before every command ran. A report may use what is left of the run's time less {} minutes. The run's longest \
                     time is the client setting `{RUN_TIME_SETTING}` (`ham config set {RUN_TIME_SETTING} <hours>`) or the start option `{RUN_TIME_OPTION}`.",
                    DEADLINE_MARGIN_S / 60
                )),
                StopCause::OwnLimit => None,
            };
        };
        Some(match cause {
            Some(StopCause::StageTime) => format!(
                "`{}` was stopped after {} s, when the report's overall time ran out. The checkout and all commands of one report share that time when a stage turns it on \
                 with the stage variable `{REPORT_BUDGET_VARIABLE}`, and this stage did; a command gets what is left of it. The client setting `{REPORT_LIMIT_SETTING}` \
                 (`ham config set {REPORT_LIMIT_SETTING} <minutes>`) lengthens that time too, by as much as it sets the limit for one command above the stage's own.",
                quoted(&t.command),
                t.after_s
            ),
            Some(StopCause::Deadline) => format!(
                "`{}` was stopped after {} s, when the run's deadline came. A report may use what is left of the run's time less {} minutes. The run's longest \
                 time is the client setting `{RUN_TIME_SETTING}` (`ham config set {RUN_TIME_SETTING} <hours>`) or the start option `{RUN_TIME_OPTION}`.",
                quoted(&t.command),
                t.after_s,
                DEADLINE_MARGIN_S / 60
            ),
            _ => {
                let own = format!(
                    "`{}` was stopped at the limit of {} s. The limit for one command is the client setting `{REPORT_LIMIT_SETTING}` (`ham config set {REPORT_LIMIT_SETTING} <minutes>`). When a run sets none, the stage's own limit applies; the stage variable `{REPORT_LIMIT_VARIABLE}` sets it.",
                    quoted(&t.command),
                    t.after_s
                );
                // Review of issue 1296: a later time kept the commands behind it from starting; the note names that rule too.
                match self.kept_from_starting_parts() {
                    Some((StopCause::Deadline, _, _)) => format!(
                        "{own} The commands that did not start were kept out by the run's deadline: a report may use what is left of the run's time less {} minutes, and the run's longest \
                         time is the client setting `{RUN_TIME_SETTING}` (`ham config set {RUN_TIME_SETTING} <hours>`) or the start option `{RUN_TIME_OPTION}`.",
                        DEADLINE_MARGIN_S / 60
                    ),
                    Some(_) => format!(
                        "{own} The commands that did not start were kept out by the report's overall time, which this stage turned on with the stage variable `{REPORT_BUDGET_VARIABLE}`."
                    ),
                    None => own,
                }
            }
        })
    }

    /// The command stopped had been given what was left of the overall time a stage turned on (issue 1132): the first line of `reason` is
    /// [`REST_OF_TIME_REASON`], or one of the two lines that add what the output showed ([`REST_OF_TIME_STILL_BUILDING_REASON`],
    /// [`REST_OF_TIME_BUILD_WORK_REASON`]).
    pub fn stopped_at_rest_of_time(&self) -> bool {
        self.stop_cause() == Some(StopCause::StageTime) && self.timed_out.is_some()
    }

    /// The command stopped had been given what was left of the run's deadline (issue 1296): the first line of `reason` is [`DEADLINE_REASON`], or
    /// one of the two lines that add what the output showed.
    pub fn stopped_at_deadline(&self) -> bool {
        self.stop_cause() == Some(StopCause::Deadline) && self.timed_out.is_some()
    }

    /// The command stopped at its limit was still building, so no test had started: the first line of `reason` is [`STILL_BUILDING_REASON`],
    /// or [`REST_OF_TIME_STILL_BUILDING_REASON`] when the limit was what was left of the report's overall time.
    pub fn stopped_while_building(&self) -> bool {
        self.status == TestReportStatus::TimedOut
            && matches!(
                self.why(),
                Some(
                    STILL_BUILDING_REASON
                        | REST_OF_TIME_STILL_BUILDING_REASON
                        | DEADLINE_STILL_BUILDING_REASON
                )
            )
    }

    /// The end of the output of the command stopped at its limit showed build work, and whether a test began is not known: the first
    /// line of `reason` is [`BUILD_WORK_REASON`], or [`REST_OF_TIME_BUILD_WORK_REASON`] when the limit was what was left of the report's overall time.
    pub fn stopped_in_build_work(&self) -> bool {
        self.status == TestReportStatus::TimedOut
            && matches!(
                self.why(),
                Some(
                    BUILD_WORK_REASON | REST_OF_TIME_BUILD_WORK_REASON | DEADLINE_BUILD_WORK_REASON
                )
            )
    }

    /// `after N s, when the report's overall time ran out`, `after N s, when the run's deadline came` or `at its limit of N s` for the stopped command
    /// (issue 1296), with `end` closing the phrase where a sentence continues after it.
    fn stopped_when(&self, after_s: u32, end: &str) -> String {
        match self.stop_cause() {
            Some(StopCause::StageTime) => {
                format!("after {after_s} s, when the report's overall time ran out{end}")
            }
            Some(StopCause::Deadline) => {
                format!("after {after_s} s, when the run's deadline came{end}")
            }
            _ => format!("at its limit of {after_s} s"),
        }
    }

    /// What the commands that finished showed (issue 1296): `Commands that finished: `a` exited 100 with 8,403 passed, 1 failed of 8,404.`,
    /// for the first [`MAX_FINISHED_NAMED`] such commands in the order they ran and a count of the others. Every finished command is named,
    /// whether its tests passed or not, and one whose counts were not read is named with its exit code (`` `a` exited 1; counts not read``), so
    /// a stop never hides a red result (review of issue 1296). The result is read from `details`, so a summary an older build wrote has none.
    /// With `failed_first`, for a report that left commands unrun behind a failure (issue 1500), those that did not exit 0 come first, so the
    /// bound hides none of them behind commands that passed.
    fn finished_before_the_stop(&self, failed_first: bool) -> Option<String> {
        let mut finished: Vec<(&str, Option<i32>, Option<TestCounts>)> = self
            .details
            .iter()
            .filter_map(|l| finished_line_parts(l))
            .collect();
        if finished.is_empty() {
            return None;
        }
        if failed_first {
            finished.sort_by_key(|(_, code, _)| *code == Some(0));
        }
        let named: Vec<String> = finished
            .iter()
            .take(MAX_FINISHED_NAMED)
            .map(|(command, code, counts)| match (code, counts) {
                // Issue 1296: a command that finished with no exit code is named so.
                (None, _) => format!("`{command}` ended with no exit code"),
                // Nothing failed: the counts in words that do not say "failed", so a card where nothing failed never reads as a failure.
                (Some(0), Some(c)) if c.failed == 0 => format!(
                    "`{command}` ended with exit 0 and {} of {} passed",
                    grouped(c.passed),
                    grouped(c.passed)
                ),
                (Some(code), Some(c)) => format!(
                    "`{command}` exited {code} with {} passed, {} failed of {}",
                    grouped(c.passed),
                    grouped(c.failed),
                    grouped(c.passed.saturating_add(c.failed))
                ),
                (Some(code), None) => format!("`{command}` exited {code}; counts not read"),
            })
            .collect();
        let more = finished.len().saturating_sub(MAX_FINISHED_NAMED);
        let more = if more == 0 {
            String::new()
        } else {
            format!("; {more} more finished")
        };
        // Issue 1296: the list is cut only when finished commands were among the lines the details had no room for. The commands the time
        // kept from starting come last, so a kept line of one of them shows the cut fell behind every finished command. A command the
        // report's time stopped (the run's deadline or the stage's overall time) is the last one that ran, and the details hold the steps
        // in the order they ran, so a kept line of it shows the same.
        let stopped_by_the_time = self.stopped_at_deadline() || self.stopped_at_rest_of_time();
        let stopped_line = |l: &str| {
            let Some(t) = self.timed_out.as_ref() else {
                return false;
            };
            let command = quoted(&t.command);
            let Some((shown, result)) = l.strip_prefix('`').and_then(|r| r.split_once("`: "))
            else {
                return false;
            };
            let same = shown == command
                || shown
                    .strip_suffix(CUT_MARK)
                    .is_some_and(|start| command.starts_with(start));
            same && (result.starts_with("timed out after ") || result.starts_with("stopped after "))
        };
        let after_the_finished = self.details.iter().any(|l| {
            not_started_line_command(l, DEADLINE_NOT_STARTED).is_some()
                || not_started_line_command(l, STAGE_TIME_NOT_STARTED).is_some()
                || (stopped_by_the_time && stopped_line(l))
        });
        let cut = if details_cut(&self.details) && !after_the_finished {
            CUT_LIST_TAIL
        } else {
            ""
        };
        Some(format!(
            "Commands that finished: {}{more}{cut}.",
            named.join("; ")
        ))
    }

    /// The commands of the file that never started because the time of the report ended between two commands after a command stopped at its
    /// own limit (review of issue 1296): the first of them, how many more, and which time ended. Read from the lines of `details`, so a
    /// summary an older build wrote has none. `None` for any other report, and when no command was kept from starting.
    fn kept_from_starting_parts(&self) -> Option<(StopCause, &str, usize)> {
        self.timed_out.as_ref()?;
        let (cause, why) = match self.why()? {
            DEADLINE_BETWEEN_REASON => (StopCause::Deadline, DEADLINE_NOT_STARTED),
            STAGE_TIME_BETWEEN_REASON => (StopCause::StageTime, STAGE_TIME_NOT_STARTED),
            _ => return None,
        };
        let mut kept = self
            .details
            .iter()
            .filter_map(|l| not_started_line_command(l, why));
        let first = kept.next()?;
        Some((cause, first, kept.count()))
    }

    /// The sentence of [`Self::kept_from_starting_parts`]: the time that ended and the one setting that would have let the commands start.
    fn kept_from_starting(&self) -> Option<String> {
        let (cause, first, more) = self.kept_from_starting_parts()?;
        let them = if more == 0 { "it" } else { "them" };
        let commands = named(first, more);
        // Issue 1296: details that were cut hold only some of the commands kept from starting.
        let cut = if details_cut(&self.details) {
            CUT_LIST_TAIL
        } else {
            ""
        };
        Some(match cause {
            StopCause::Deadline => format!(
                "The run's deadline came before every command ran: {commands} did not run{cut}. A longer run with `ham config set {RUN_TIME_SETTING} <hours>` gives {them} time to start."
            ),
            _ => format!(
                "The report's overall time ran out before every command ran: {commands} did not run{cut}. A stage turns that time on with the stage variable `{REPORT_BUDGET_VARIABLE}`."
            ),
        })
    }

    /// The install that failed before a command reached its limit, when no line of `after` names it (issue 1500): the list of the commands that
    /// finished holds no install, so the sentence begins with it. It says that the install failed and no exit code: one stopped at its limit has
    /// none, and the summary's `exit_code` is then that of a later command.
    fn failed_install_first(&self, after: Option<&AfterFailure<'_>>) -> Option<String> {
        let failed = self
            .failed_command
            .as_deref()
            .filter(|_| self.setup_failed)?;
        let itself = self.timed_out.as_ref().is_some_and(|t| t.command == failed);
        let install = setup_in_reason(&quoted(failed));
        let named = after.is_some_and(|a| a.installs.iter().any(|(setup, ..)| *setup == install));
        (!itself && !named)
            .then(|| format!("Setup `{}` failed in a clean checkout.", quoted(failed)))
    }

    /// The sentence of a report whose install `first_setup` failed first and that left commands unrun for another reason too (issue 1500):
    /// `head` says how the install ended, then come the commands that installs kept from running and what the runner reported for those that
    /// ran. A command that something else stopped is never said to be the install's.
    fn setup_failed_before_a_stop(
        &self,
        head: &str,
        first_setup: &str,
        after: &AfterFailure<'_>,
    ) -> String {
        let mut sentence = head.to_string();
        let own = |setup: &str| setup == first_setup;
        let stopped = after.installs.iter().find(|(setup, ..)| own(setup));
        if let Some((.., commands)) = stopped {
            sentence.push_str(&format!(", so {commands} did not run"));
        }
        for (setup, how, commands) in after.installs.iter().filter(|(setup, ..)| !own(setup)) {
            sentence.push_str(&format!(
                "; setup `{setup}`{how}, so {commands} did not run"
            ));
        }
        if self.command.is_some() {
            sentence.push_str(&format!(
                "; for the test commands that ran, {}",
                self.counts_words()
            ));
        }
        sentence.push('.');
        sentence
    }

    /// The summary of a report the user switched off.
    pub fn off() -> Self {
        Self {
            status: TestReportStatus::Off,
            reason: None,
            steps_run: 0,
            all_exit_zero: false,
            exit_code: None,
            setup_failed: false,
            failed_command: None,
            timed_out: None,
            counts: None,
            command: None,
            duration_ms: 0,
            needs: Vec::new(),
            collection_errors: None,
            test_command_outcomes: None,
            failed_command_counts: None,
            partial_counts: None,
            services_started: Vec::new(),
            details: Vec::new(),
        }
    }

    /// "repository tests pass in a clean checkout: N of N", or `None` when the evidence does not allow it. N is the number of tests that
    /// passed; the rule is in the module documentation.
    pub fn claim(&self) -> Option<String> {
        if self.status != TestReportStatus::Ran || !self.all_exit_zero || self.setup_failed {
            return None;
        }
        let c = self.counts?;
        (c.failed == 0 && c.passed > 0).then(|| {
            format!(
                "repository tests pass in a clean checkout: {n} of {n}",
                n = c.passed
            )
        })
    }

    /// The words for EVIDENCE.md, the pull request and `ham pull`: one plain sentence about the commands of the report, the claim when it
    /// is allowed, else what happened ([`TestReportSummary::steps_sentence`]). For a report whose plan chose a command in place of test
    /// commands of the lifecycle log, or left some out, a second sentence says so and where the details are.
    /// The claim keeps its words.
    pub fn sentence(&self) -> String {
        let mut sentence = self.steps_sentence();
        if let Some(plan) = self.plan_sentence() {
            sentence = format!("{sentence} {plan}");
        }
        if let Some(services) = self.no_stand_in_sentence() {
            sentence = format!("{sentence} {services}");
        }
        sentence
    }

    /// The Compose services the repository declares that the report started no server for, as a sentence for the card, read
    /// from the detail lines [`TestReport::summary`] wrote ([`no_stand_in_parts`], [`no_stand_in_more`]), so every reader of a summary gives
    /// the same words. It says what the report did not start and nothing about why a step failed; the exit codes and counts stay in the
    /// sentence before it. `None` for a report that lists no such service.
    fn no_stand_in_sentence(&self) -> Option<String> {
        let named: Vec<String> = self
            .details
            .iter()
            .filter_map(|l| no_stand_in_parts(l))
            .map(|(service, image)| format!("{service} ({image})"))
            .collect();
        let more: usize = self
            .details
            .iter()
            .filter_map(|l| no_stand_in_more(l))
            .sum();
        let total = named.len() + more;
        if total == 0 {
            return None;
        }
        let list = match named.len() {
            0 => String::new(),
            1 => format!(": {}", named[0]),
            n => format!(": {} and {}", named[..n - 1].join(", "), named[n - 1]),
        };
        let list = if more > 0 && !named.is_empty() {
            format!("{list}, and {more} more")
        } else {
            list
        };
        let services = if total == 1 {
            "1 Compose service".to_string()
        } else {
            format!("{total} Compose services")
        };
        Some(format!(
            "The report started no local server for {services} the repository declares{list}; details are in EVIDENCE.md."
        ))
    }

    /// What the plan did with test commands of the lifecycle log that name a part of a suite, as a sentence for the card: the report
    /// chose a command for the whole suite in place of some, left some out with nothing in their place, or both, with the number of
    /// commands. The numbers are read from the detail lines [`TestReport::summary`] wrote ([`in_place_count`], [`left_out_count`]), so the
    /// summary has no member for them and every reader of a summary gives the same words. Behind it, one sentence for each detail line of
    /// [`file_left_out_detail`] and [`steps_left_out_detail`] counts the commands of a test command file or the steps that one report had no
    /// room for (second review of issue 1278). `None` for a report whose plan left nothing out.
    fn plan_sentence(&self) -> Option<String> {
        let (mut chosen, mut replaced, mut left_out, mut not_again) =
            (0usize, 0usize, 0usize, 0usize);
        for line in &self.details {
            if let Some(commands) = in_place_count(line) {
                chosen += 1;
                replaced = replaced.saturating_add(commands);
            }
            left_out = left_out.saturating_add(left_out_count(line).unwrap_or(0));
            not_again = not_again.saturating_add(not_again_count(line).unwrap_or(0));
        }
        // Issue 876: the failed commands of the log the report did not run again, in a sentence of their own after the others.
        let again = match not_again {
            0 => None,
            1 => Some("The report did not run again 1 failed command of the lifecycle log, because a later run of the same suite passed; details are in EVIDENCE.md.".to_string()),
            n => Some(format!("The report did not run again {n} failed commands of the lifecycle log, because later runs of the same suites passed; details are in EVIDENCE.md.")),
        };
        let plan = self.plan_words(chosen, replaced, left_out);
        // Second review of issue 1278: the commands of a test command file and the steps that one report had no room for, counted where
        // `ham pull`, `ham watch` and the delivery card read the sentence.
        let counts: Vec<String> = self
            .details
            .iter()
            .filter_map(|line| {
                file_left_out_detail_parts(line)
                    .map(|(left, named)| format!("The report left out {left} of the {named}{FILE_LEFT_OUT_END}; details are in EVIDENCE.md."))
                    .or_else(|| {
                        steps_left_out_detail_parts(line).map(|(left, steps)| {
                            format!("The report left out {left} of its {steps} steps; details are in EVIDENCE.md.")
                        })
                    })
            })
            .collect();
        let all: Vec<String> = plan.into_iter().chain(again).chain(counts).collect();
        (!all.is_empty()).then(|| all.join(" "))
    }

    /// The sentence of [`Self::plan_sentence`] about the commands the plan chose in place of logged ones and left out.
    fn plan_words(&self, chosen: usize, replaced: usize, left_out: usize) -> Option<String> {
        let commands = |n: usize| match n {
            1 => "1 command of the lifecycle log that names part of a suite".to_string(),
            n => format!("{n} commands of the lifecycle log that name parts of a suite"),
        };
        let chose = match chosen {
            1 => "a whole-suite command",
            _ => "whole-suite commands",
        };
        match (replaced, left_out) {
            (0, 0) => None,
            (0, n) => Some(format!(
                "The report left out {}; details are in EVIDENCE.md.",
                commands(n)
            )),
            (n, 0) => Some(format!(
                "The report chose {chose} in place of {}; details are in EVIDENCE.md.",
                commands(n)
            )),
            (n, more) => Some(format!(
                "The report chose {chose} in place of {} and left out {more} more; details are in EVIDENCE.md.",
                commands(n)
            )),
        }
    }

    /// One plain sentence about the commands of the report: the claim when it is allowed, else what happened. When something left commands
    /// unrun behind a failure (issue 1500), the failure comes first and what left them unrun stands behind it, with the count of every test
    /// command of the plan ([`AfterFailure`]).
    fn steps_sentence(&self) -> String {
        match self.status {
            TestReportStatus::Off => {
                return "The clean-checkout test report was switched off for this run.".into();
            }
            // What the report looked for comes after the sentence when the report says it.
            TestReportStatus::NoCommand => {
                return match self.why() {
                    // Test files were found and not run: the sentence says that, with the reason.
                    Some(r) if r.starts_with(NO_COMMAND_FOUND_TESTS) => {
                        format!("The clean-checkout test report did not run the tests: {r}.")
                    }
                    Some(r) if r.starts_with(NO_COMMAND_LOOKED_FOR) => format!(
                        "No test command was found, so no clean-checkout test report was made: {r}."
                    ),
                    _ => "No test command was found, so no clean-checkout test report was made."
                        .into(),
                };
            }
            TestReportStatus::NotRun => {
                return match self.why() {
                    Some(r) => format!("The clean-checkout test report was not made: {r}."),
                    None => "The clean-checkout test report was not made.".into(),
                };
            }
            TestReportStatus::Ran | TestReportStatus::TimedOut => {}
        }
        if let Some(claim) = self.claim() {
            let skipped = self.counts.map_or(0, |c| c.skipped);
            let claim = if skipped > 0 {
                format!("{claim} ({skipped} skipped).")
            } else {
                format!("{claim}.")
            };
            // The claim is about the repository's tests with the services the report supplied: it says so beside the claim.
            return if self.services_started.is_empty() {
                claim
            } else {
                let list = self.services_started.join(" and ");
                format!(
                    "{claim} The report started a local {list} server in place of the Compose service the repository declares."
                )
            };
        }
        // Commands that did not run and nothing that failed: not red, and not a claim either.
        if self.status == TestReportStatus::Ran
            && self.failed_command.is_none()
            && let Some(r) = self.why().filter(|r| r.starts_with(NOT_RUN_PREFIX))
        {
            return self
                .as_written_sentence(r)
                .or_else(|| self.choice_not_run_sentence(r))
                .unwrap_or_else(|| match still_building_advice(r) {
                    Some(advice) => format!("{r}. {advice}"),
                    None => format!("{r}."),
                });
        }
        let after = self
            .failed_command
            .as_ref()
            .and_then(|_| AfterFailure::of(&self.details));
        // A time that ended the report between two commands after one had failed (issue 1500): no command was stopped, so the failure leads.
        let failure_leads = self.timed_out.is_none() && after.is_some();
        if self.status == TestReportStatus::TimedOut && !failure_leads {
            let stop = match &self.timed_out {
                // The output shows build work and no test that began: the sentence says so and claims nothing about the tests, and names
                // both ways out: a narrower command in `.ham/test-command`, or a longer limit for one command. A command that had only
                // what was left of the report's overall time or of the run's time says which one ran out (issues 1132 and 1296).
                Some(t) if self.stopped_while_building() => format!(
                    "`{}` was stopped {} while it was still building: its output shows build work and no test that began, so this report says nothing about the tests. A narrower command in `.ham/test-command`, or {}, lets the tests run.",
                    quoted(&t.command),
                    self.stopped_when(t.after_s, ","),
                    // A longer limit for one command would not have changed a stop at the run's deadline (issue 1296): the run's time would.
                    if self.stopped_at_deadline() {
                        format!("a longer run with `ham config set {RUN_TIME_SETTING} <hours>`")
                    } else {
                        format!("a longer limit with `ham config set {REPORT_LIMIT_SETTING} <minutes>`")
                    }
                ),
                // Build work in the output of a runner whose tests may begin without a line the reading knows: the sentence says what the
                // output shows and does not say that no test began.
                Some(t) if self.stopped_in_build_work() => format!(
                    "`{}` was stopped {}; the end of its output shows build work, and the report cannot tell whether a test began, so it says nothing about the tests.",
                    quoted(&t.command),
                    self.stopped_when(t.after_s, "")
                ),
                // The command had been given what was left of the report's overall time (issue 1132) or of the run's time (issue 1296): the
                // sentence says which ran out.
                Some(t) if self.stopped_at_rest_of_time() || self.stopped_at_deadline() => format!(
                    "`{}` was stopped {}; the commands that finished are listed in the report.",
                    quoted(&t.command),
                    self.stopped_when(t.after_s, "")
                ),
                Some(t) => format!(
                    "`{}` timed out after {} s; the commands that finished are listed in the report.",
                    quoted(&t.command),
                    t.after_s
                ),
                None if self.stop_cause() == Some(StopCause::Deadline) => "The run's deadline came before every command ran; the commands that finished are listed in the report.".to_string(),
                None => "The report's time ran out before every command ran; the commands that finished are listed in the report.".to_string(),
            };
            let stop = match (&after, self.kept_from_starting()) {
                (Some(after), kept) => after.behind(&stop, true, kept),
                (None, Some(kept)) => format!("{stop} {kept}"),
                (None, None) => stop,
            };
            // A failure beside commands that did not run is never left to a count or left out (issue 1500).
            let unrun = after.is_some() || self.details.iter().any(|l| l.contains("`: not run ("));
            let stop = match self.failed_install_first(after.as_ref()).filter(|_| unrun) {
                Some(install) => format!("{install} {stop}"),
                None => stop,
            };
            return match self.finished_before_the_stop(unrun) {
                Some(finished) => format!("{stop} {finished}"),
                None => stop,
            };
        }
        let failure = self.failure_sentence(after.as_ref());
        match &after {
            // The words of a failed install name the commands that installs stopped.
            Some(after) => after.behind(&failure, !self.setup_failed, None),
            None => failure,
        }
    }

    /// The part of [`Self::steps_sentence`] about the first command that failed, or about commands that all exited 0 without a claim. `after`
    /// is what left commands unrun behind the failure (issue 1500); its count and its installs are used here, the rest follows the sentence.
    fn failure_sentence(&self, after: Option<&AfterFailure<'_>>) -> String {
        let failed = quoted(
            self.failed_command
                .as_deref()
                .or(self.command.as_deref())
                .unwrap_or("the test command"),
        );
        let code = self
            .exit_code
            .map_or_else(|| "no code".to_string(), |c| c.to_string());
        if self.setup_failed {
            let head = format!("Setup `{failed}` exited {code} in a clean checkout");
            // The commands that a setup stopped, as the report lists them: those of the setup that failed first, and those of a
            // second setup that failed too. A command is counted with the setup its reason names; a reason that was cut names none and
            // counts for the first, as before.
            let first_setup = setup_in_reason(&failed);
            if let Some(after) = after {
                return self.setup_failed_before_a_stop(&head, &first_setup, after);
            }
            let parts = self.why().and_then(not_run_parts);
            let (stopped, by_another) = match parts {
                Some((command, why, more)) if why.starts_with(SKIPPED_FOR_SETUP) => {
                    match setup_named(why).filter(|setup| *setup != first_setup) {
                        Some(setup) => (None, Some((command, setup, more))),
                        None => (
                            Some(named(command, more)),
                            self.why().and_then(also_stopped),
                        ),
                    }
                }
                _ => (None, None),
            };
            let too = by_another
                .map(|(command, setup, more)| {
                    format!(
                        "; setup `{setup}` failed too, so {} did not run",
                        named(command, more)
                    )
                })
                .unwrap_or_default();
            if self.command.is_none() {
                // No test command ran. The sentence names the command the setup kept from running when the report lists one, as it
                // does below when other commands ran; a report that lists none keeps the words of before.
                return match (stopped, too.is_empty()) {
                    (Some(stopped), _) => format!("{head}, so {stopped} did not run{too}."),
                    (None, false) => format!("{head}{too}."),
                    (None, true) => format!("{head}, so the test command did not run."),
                };
            }
            // Test commands ran beside the install that failed: the sentence names the command it kept from running, or says that the
            // commands ran without it, and what the runner reported for those that ran.
            return match (stopped, too.is_empty(), parts) {
                (Some(stopped), ..) => format!(
                    "{head}, so {stopped} did not run{too}; for the test commands that ran, {}.",
                    self.counts_words()
                ),
                (None, false, _) => format!(
                    "{head}, so the test commands ran without it{too}; {}.",
                    self.counts_words()
                ),
                (None, true, Some(_)) => format!(
                    "{head}; for the test commands that ran, {}.",
                    self.counts_words()
                ),
                (None, true, None) => format!(
                    "{head}, so the test commands ran without it; {}.",
                    self.counts_words()
                ),
            };
        }
        // More than one test command ran and at least one of them failed: the sentence counts the commands that failed and names the first
        // with what is its own, never with the counts of the other steps. A summary without the member (one test command, an older build)
        // keeps the words below.
        if let Some(lead) = self.several_failed_lead(&failed, after.and_then(|a| a.of)) {
            let without = if self.needs.is_empty() {
                String::new()
            } else {
                format!(" while {} was not available", self.needs.join(" and "))
            };
            // With one command that ran, the counts of the report are that command's (issue 1500).
            let its_counts = match self.test_command_outcomes {
                Some(_) => self.failed_command_counts,
                None => self.counts,
            };
            let own = match (self.collection_errors, its_counts) {
                (Some(n), _) => format!(
                    "; pytest stopped while collecting its tests, with {}, so none of its tests ran",
                    collection_words(n)
                ),
                (None, Some(c)) => format!(
                    "; the runner reported {} passed, {} failed for it",
                    c.passed, c.failed
                ),
                (None, None) => "; its test counts could not be read".to_string(),
            };
            return format!("{lead} exited {code}{without}{own}.");
        }
        // A step that exited non-zero while a service it needs was not available keeps its exit code and counts; the sentence says what it ran without,
        // and does not say the tests failed for that reason.
        if !self.needs.is_empty() {
            let list = self.needs.join(" and ");
            return match self.counts {
                None => format!(
                    "`{failed}` exited {code} in a clean checkout while {list} was not available; the runner's test counts could not be read."
                ),
                Some(c) => format!(
                    "`{failed}` exited {code} in a clean checkout while {list} was not available; the runner reported {} passed, {} failed.",
                    c.passed, c.failed
                ),
            };
        }
        if let Some(n) = self.collection_errors {
            return format!(
                "`{failed}` exited {code} in a clean checkout; pytest stopped while collecting the tests, with {}, so that command ran no test.",
                collection_words(n)
            );
        }
        // More than one test command ran, every one exited 0 and some have no counts (protocol 1.69.0): the sentence speaks of all of
        // them, with the counts that were read and the first command whose counts could not be read, never of the first command alone.
        if self.counts.is_none()
            && let Some(o) = self
                .test_command_outcomes
                .filter(|o| o.run > 1 && o.failed == 0)
        {
            let all = match o.run {
                2 => "Both test commands".to_string(),
                n => format!("All {n} test commands"),
            };
            return format!(
                "{all} exited 0 in a clean checkout; {}.",
                self.counts_words()
            );
        }
        match self.counts {
            None => format!(
                "`{failed}` exited {code} in a clean checkout; the runner's test counts could not be read."
            ),
            Some(c) if self.all_exit_zero && c.failed == 0 && c.passed == 0 => {
                format!("`{failed}` exited 0 in a clean checkout and the runner reported 0 tests.")
            }
            Some(c) => format!(
                "`{failed}` exited {code} in a clean checkout; the runner reported {} passed, {} failed.",
                c.passed, c.failed
            ),
        }
    }
}

// ---- what the report is doing ----------------------------------------------------------------------------

/// The `kind` of the `turn.progress` events agentd writes while the clean-checkout test report runs. They are ordinary progress events of the
/// direct agent (agent authority): they change no status, no phase and no outcome, and a client that does not know the kind shows their `text`
/// as the agent's newest words.
pub const PROGRESS_REPORT: &str = "report";
/// The most characters of `command` a progress payload keeps.
pub const MAX_PROGRESS_COMMAND_CHARS: usize = 120;
/// The most characters of `text` a progress payload keeps.
pub const MAX_PROGRESS_TEXT_CHARS: usize = 200;

/// Where the report stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportProgressState {
    /// The report began: the clean checkout is made and the commands are planned.
    Checkout,
    /// A command starts now (`step` of `of`, with `command` and `limitS`).
    Running,
    /// The commands are over (`status` says how); the upload follows.
    Ended,
}

/// The payload of a `turn.progress` event of kind [`PROGRESS_REPORT`]. A reader ignores a payload whose kind or state it does not know
/// ([`ReportProgress::from_value`]) and a member it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportProgress {
    /// Always [`PROGRESS_REPORT`].
    pub kind: String,
    pub state: ReportProgressState,
    /// One plain line for the live row of the screen, at most [`MAX_PROGRESS_TEXT_CHARS`] characters.
    #[serde(default)]
    pub text: String,
    /// `running` only: the 1-based number of the command and how many are planned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<u32>,
    /// `running` only: the command, secrets redacted by the writer, at most [`MAX_PROGRESS_COMMAND_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `running` only: the time limit this command was given, in whole seconds ([`TestStep::limit_s`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_s: Option<u32>,
    /// `ended` only: how the report ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TestReportStatus>,
}

impl ReportProgress {
    fn base(state: ReportProgressState, text: &str) -> Self {
        Self {
            kind: PROGRESS_REPORT.to_string(),
            state,
            text: cut_chars(&plain(text), MAX_PROGRESS_TEXT_CHARS),
            step: None,
            of: None,
            command: None,
            limit_s: None,
            status: None,
        }
    }

    /// The report began.
    pub fn checkout(text: &str) -> Self {
        Self::base(ReportProgressState::Checkout, text)
    }

    /// Command `step` of `of` starts, with `limit_s` seconds.
    pub fn running(step: u32, of: u32, command: &str, limit_s: u32, text: &str) -> Self {
        Self {
            step: Some(step),
            of: Some(of),
            command: Some(cut_chars(&plain(command), MAX_PROGRESS_COMMAND_CHARS)),
            limit_s: Some(limit_s),
            ..Self::base(ReportProgressState::Running, text)
        }
    }

    /// The commands are over.
    pub fn ended(status: TestReportStatus, text: &str) -> Self {
        Self {
            status: Some(status),
            ..Self::base(ReportProgressState::Ended, text)
        }
    }

    /// The event payload.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// The payload an event carries, or `None` when its kind is not [`PROGRESS_REPORT`] or its state is one this build does not know.
    pub fn from_value(v: &Value) -> Option<Self> {
        serde_json::from_value::<Self>(v.clone())
            .ok()
            .filter(|p| p.kind == PROGRESS_REPORT)
    }
}
