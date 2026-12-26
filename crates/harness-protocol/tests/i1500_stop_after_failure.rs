//! Issue 1500: the sentence of a report that something stopped after a command had failed names the failure first, counts every test command of
//! the plan and says what stopped the report.
//!
//! Before, `ham cancel` after a failure was on no `Tests` line: "1 of 3 test commands failed" for a plan of five, and "so the test command did
//! not run" blamed a failed install for a command the cancel had stopped. The tests write the worker's reasons as text, as the worker writes them.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestReportSummary, TestStep,
    TestStepRole, banned_claim_word, in_place_line,
};

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const VENV_INSTALL: &str = "python3 -m venv --system-site-packages .ham-venv && .ham-venv/bin/python -m pip install -q -r requirements.txt";

fn ran(role: TestStepRole, command: &str, exit: i32, counts: Option<(u32, u32)>) -> TestStep {
    TestStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        exit_code: Some(exit),
        timed_out: false,
        duration_ms: 900,
        limit_s: Some(300),
        counts: counts.map(|(passed, failed)| TestCounts {
            passed,
            failed,
            skipped: 0,
        }),
        counts_from: counts.map(|_| "pytest".to_string()),
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn test(command: &str, exit: i32, counts: (u32, u32)) -> TestStep {
    ran(TestStepRole::Test, command, exit, Some(counts))
}

fn setup(command: &str, exit: i32) -> TestStep {
    ran(TestStepRole::Setup, command, exit, None)
}

/// A command stopped at its own limit of 300 s.
fn at_its_limit(command: &str) -> TestStep {
    TestStep {
        exit_code: None,
        timed_out: true,
        duration_ms: 300_007,
        ..ran(TestStepRole::Test, command, 0, None)
    }
}

fn not_run(role: TestStepRole, command: &str, why: &str) -> TestStep {
    TestStep::not_run(role, TestCommandSource::TestCommandFile, command, why, None)
}

fn skipped(command: &str, setup: &str) -> TestStep {
    not_run(
        TestStepRole::Test,
        command,
        &format!("skipped: the setup step `{setup}` failed"),
    )
}

fn report(status: TestReportStatus, reason: Option<&str>, steps: Vec<TestStep>) -> TestReport {
    let r = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status,
        reason: reason.map(str::to_string),
        started_at: None,
        duration_ms: 2_000,
        steps,
        summary: None,
    };
    r.validate(RUN, HEAD).unwrap();
    r
}

/// The report of `done` as agentd stores it when the cancel came while the first of `behind` ran.
fn cancelled(done: Vec<TestStep>, behind: &[&str]) -> TestReport {
    let finished = done.iter().filter(|s| !s.is_not_run()).count();
    let status = if done.iter().any(|s| s.timed_out) {
        TestReportStatus::TimedOut
    } else {
        TestReportStatus::Ran
    };
    let mut steps = done;
    for (i, command) in behind.iter().enumerate() {
        let why = if i == 0 {
            "stopped by ham cancel"
        } else {
            "not started: the run was cancelled"
        };
        steps.push(not_run(TestStepRole::Test, command, why));
    }
    let reason = format!(
        "NOT RUN: ham cancel stopped the report: {finished} of {} commands had finished",
        steps.len()
    );
    report(status, Some(&reason), steps)
}

/// The sentence of `r`, which makes no claim and holds no banned word, also after the summary went through its JSON.
fn sentence(r: &TestReport) -> String {
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    let sentence = s.sentence();
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
    let stored: TestReportSummary =
        serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(
        stored.sentence(),
        sentence,
        "every reader gives the same words"
    );
    sentence
}

// ---- the cancel after a failed test command ---------------------------------------------------------------------------------------------

#[test]
fn i1500_a_cancel_after_one_of_three_failed_counts_all_five_commands_and_names_the_cancel() {
    let r = cancelled(
        vec![
            test("make a", 1, (0, 1)),
            test("make b", 0, (1, 0)),
            test("make c", 0, (1, 0)),
        ],
        &["make d", "make e"],
    );
    assert_eq!(
        sentence(&r),
        "1 of 5 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. ham cancel stopped the report after 3 of 5 test commands had ended."
    );
    // The report's own reason stays, and EVIDENCE.md lists what stopped the report behind the commands.
    let s = r.summary();
    assert_eq!(
        s.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 3 of 5 commands had finished")
    );
    assert_eq!(
        s.details.last().map(String::as_str),
        Some("ham cancel stopped the report after 3 of 5 test commands had ended.")
    );
    assert_eq!(
        s.test_command_outcomes.unwrap().run,
        3,
        "the member keeps its meaning"
    );
}

#[test]
fn i1500_a_cancel_after_the_only_command_that_ran_failed_counts_the_others() {
    let r = cancelled(vec![test("make a", 1, (0, 1))], &["make b", "make c"]);
    assert_eq!(
        sentence(&r),
        "1 of 3 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. ham cancel stopped the report after 1 of 3 test commands had ended."
    );
}

#[test]
fn i1500_a_cancel_after_two_failures_names_the_first_and_counts_both() {
    let r = cancelled(
        vec![
            ran(TestStepRole::Test, "make a", 2, None),
            test("make b", 1, (4, 1)),
        ],
        &["make c"],
    );
    assert_eq!(
        sentence(&r),
        "2 of 3 test commands failed in a clean checkout. The first, `make a`, exited 2; its test counts could not be read. ham cancel stopped the report after 2 of 3 test commands had ended."
    );
}

#[test]
fn i1500_a_passed_setup_and_a_command_that_could_not_be_read_are_no_ended_test_commands() {
    let r = cancelled(
        vec![
            setup("npm ci", 0),
            test("make a", 1, (0, 1)),
            not_run(TestStepRole::Test, "echo \"x", "could not read the command"),
        ],
        &["make b"],
    );
    assert_eq!(
        sentence(&r),
        "1 of 3 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. ham cancel stopped the report after 1 of 3 test commands had ended. `echo \"x` has no result: could not read the command."
    );
}

#[test]
fn i1500_a_cancel_that_stopped_only_a_setup_behind_the_failure_is_named_too() {
    let mut r = cancelled(vec![test("make a", 1, (0, 1))], &["make tools"]);
    r.steps[1].role = TestStepRole::Setup;
    assert_eq!(
        sentence(&r),
        "`make a` exited 1 in a clean checkout; the runner reported 0 passed, 1 failed. ham cancel stopped the report before every command had ended."
    );
}

/// A plan whose lines do not all fit the details: the line of the stop is kept, so the count stays the plan's.
#[test]
fn i1500_the_count_of_a_long_plan_is_whole_when_the_details_are_cut() {
    let done: Vec<TestStep> = (0..30)
        .map(|n| {
            test(
                &format!("make t{n}"),
                i32::from(n == 20),
                (1, u32::from(n == 20)),
            )
        })
        .collect();
    let r = cancelled(done, &["make x", "make y"]);
    let line = sentence(&r);
    assert!(
        line.starts_with("1 of 32 test commands failed in a clean checkout. `make t20` exited 1;"),
        "{line}"
    );
    assert!(
        line.ends_with(" ham cancel stopped the report after 30 of 32 test commands had ended."),
        "{line}"
    );
    assert_eq!(r.summary().details.len(), 16);
}

/// A report stored without its outputs has no reason on its steps any more; the report's own reason still says the cancel.
#[test]
fn i1500_a_cancelled_report_stored_without_outputs_names_the_cancel() {
    let mut r = cancelled(
        vec![test("make a", 1, (0, 1)), test("make b", 0, (1, 0))],
        &["make c"],
    );
    for s in &mut r.steps {
        s.output_tail.clear();
    }
    assert_eq!(
        sentence(&r),
        "1 of 3 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. ham cancel stopped the report after 2 of 3 test commands had ended."
    );
}

// ---- the cancel after a failed install --------------------------------------------------------------------------------------------------

#[test]
fn i1500_a_cancel_in_the_first_command_after_a_failed_install_does_not_blame_the_install() {
    let r = cancelled(vec![setup("npm ci", 1)], &["go test ./...", "make b"]);
    assert_eq!(
        sentence(&r),
        "Setup `npm ci` exited 1 in a clean checkout. ham cancel stopped the report before any of the 2 test commands had ended."
    );
    let r = cancelled(vec![setup("npm ci", 1)], &["go test ./..."]);
    assert_eq!(
        sentence(&r),
        "Setup `npm ci` exited 1 in a clean checkout. ham cancel stopped the report before the test command had ended."
    );
}

#[test]
fn i1500_the_commands_a_failed_install_stopped_are_told_apart_from_those_the_cancel_stopped() {
    let r = cancelled(
        vec![
            setup("npm ci", 1),
            skipped("npm test", "npm ci"),
            skipped("npm run e2e", "npm ci"),
        ],
        &["go test ./..."],
    );
    assert_eq!(
        sentence(&r),
        "Setup `npm ci` exited 1 in a clean checkout, so `npm test` and 1 more did not run. ham cancel stopped the report before any of the 3 test commands had ended."
    );
}

#[test]
fn i1500_two_failed_installs_and_a_command_that_ran_keep_their_words_before_the_cancel() {
    let r = cancelled(
        vec![
            setup(VENV_INSTALL, 9),
            skipped(".ham-venv/bin/python -m pytest -q", VENV_INSTALL),
            setup("npm ci", 1),
            skipped("npm test", "npm ci"),
            test("go test ./...", 0, (2, 0)),
        ],
        &["make b"],
    );
    assert_eq!(
        sentence(&r),
        format!(
            "Setup `{VENV_INSTALL}` exited 9 in a clean checkout, so `.ham-venv/bin/python -m pytest -q` did not run; setup `npm ci` failed too, so `npm test` did not run; for the test commands that ran, the runner reported 2 passed, 0 failed. ham cancel stopped the report after 1 of 4 test commands had ended."
        )
    );
}

#[test]
fn i1500_a_command_that_ran_without_the_failed_install_is_said_before_the_cancel() {
    let r = cancelled(
        vec![setup("npm ci", 1), test("go test ./...", 0, (2, 0))],
        &["make b"],
    );
    assert_eq!(
        sentence(&r),
        "Setup `npm ci` exited 1 in a clean checkout; for the test commands that ran, the runner reported 2 passed, 0 failed. ham cancel stopped the report after 1 of 2 test commands had ended."
    );
}

// ---- the cancel after a command at its own limit ----------------------------------------------------------------------------------------

#[test]
fn i1500_a_cancel_after_a_command_at_its_own_limit_is_named_behind_the_stop() {
    let r = cancelled(
        vec![at_its_limit("make slow"), test("make b", 0, (12, 0))],
        &["make c"],
    );
    assert_eq!(
        sentence(&r),
        "`make slow` timed out after 300 s; the commands that finished are listed in the report. ham cancel stopped the report after 2 of 3 test commands had ended. Commands that finished: `make b` ended with exit 0 and 12 of 12 passed."
    );
}

/// The output of the stopped command shows build work, which gives the summary a reason of its own: the cancel is not lost with the report's.
#[test]
fn i1500_a_cancel_after_a_build_stopped_at_its_limit_is_named_too() {
    let mut build = at_its_limit("cargo test");
    build.output_tail = "   Compiling a v0.1.0\n".into();
    let line = sentence(&cancelled(vec![build], &["make b"]));
    assert!(
        line.starts_with(
            "`cargo test` was stopped at its limit of 300 s while it was still building"
        ),
        "{line}"
    );
    assert!(
        line.ends_with(" ham cancel stopped the report after 1 of 2 test commands had ended."),
        "{line}"
    );
}

// ---- what stays -------------------------------------------------------------------------------------------------------------------------

/// A guard, green before the change too: with no failure the line is the report's reason, as before, and the details are the commands alone.
#[test]
fn i1500_a_cancel_without_a_failure_keeps_its_line() {
    let r = cancelled(vec![test("make a", 0, (1, 0))], &["make b"]);
    assert_eq!(
        sentence(&r),
        "NOT RUN: ham cancel stopped the report: 1 of 2 commands had finished."
    );
    assert_eq!(r.summary().details.len(), 2);
}

// ---- the other stops after a failure ----------------------------------------------------------------------------------------------------

const DEADLINE_BETWEEN: &str = "the run's deadline ended the report before every command ran";
const STAGE_BETWEEN: &str = "the report time limit ended before every command ran";
const DEADLINE_KEPT_OUT: &str = "the run's deadline came before it started";
const STAGE_KEPT_OUT: &str = "the report's overall time ran out before it started";
const FULL_DISK: &str = "skipped: the session ran out of disk in an earlier command";

#[test]
fn i1500_a_time_that_ended_the_report_after_a_failure_is_named_behind_the_failure() {
    for (reason, why, stop) in [
        (
            DEADLINE_BETWEEN,
            DEADLINE_KEPT_OUT,
            "The run's deadline ended the report",
        ),
        (
            STAGE_BETWEEN,
            STAGE_KEPT_OUT,
            "The report's overall time limit ended the report",
        ),
    ] {
        let r = report(
            TestReportStatus::TimedOut,
            Some(reason),
            vec![
                test("make a", 1, (0, 1)),
                test("make b", 0, (1, 0)),
                not_run(TestStepRole::Test, "make c", why),
                not_run(TestStepRole::Test, "make d", why),
            ],
        );
        assert_eq!(
            sentence(&r),
            format!(
                "1 of 4 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. {stop} after 2 of 4 test commands had ended."
            )
        );
    }
}

#[test]
fn i1500_a_deadline_after_a_failed_install_does_not_blame_the_install() {
    let r = report(
        TestReportStatus::TimedOut,
        Some(DEADLINE_BETWEEN),
        vec![
            setup("npm ci", 1),
            not_run(TestStepRole::Test, "go test ./...", DEADLINE_KEPT_OUT),
        ],
    );
    assert_eq!(
        sentence(&r),
        "Setup `npm ci` exited 1 in a clean checkout. The run's deadline ended the report before the test command had ended."
    );
}

#[test]
fn i1500_a_full_disk_after_a_failure_is_named() {
    let r = report(
        TestReportStatus::Ran,
        None,
        vec![
            test("make a", 1, (0, 1)),
            not_run(
                TestStepRole::Test,
                "make b",
                "ran out of disk: No space left on device",
            ),
            not_run(TestStepRole::Test, "make c", FULL_DISK),
        ],
    );
    assert_eq!(
        sentence(&r),
        "1 of 3 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. A full disk stopped the report after 1 of 3 test commands had ended."
    );
}

#[test]
fn i1500_no_time_for_a_command_the_report_added_is_named_after_a_failure() {
    let r = report(
        TestReportStatus::Ran,
        None,
        vec![
            test("make a", 1, (0, 1)),
            not_run(
                TestStepRole::Test,
                "python3 -m pytest -q",
                "the report's time ended before it started",
            ),
        ],
    );
    assert_eq!(
        sentence(&r),
        "1 of 2 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. The report's time limit ended the report after 1 of 2 test commands had ended."
    );
}

#[test]
fn i1500_an_install_that_stopped_commands_after_a_failed_test_is_named() {
    let steps = || {
        vec![
            test("make a", 1, (0, 1)),
            setup("npm ci", 1),
            skipped("npm test", "npm ci"),
            skipped("npm run e2e", "npm ci"),
            not_run(
                TestStepRole::Test,
                "./mvnw verify",
                "the session has no container runtime",
            ),
            test("make b", 0, (1, 0)),
        ]
    };
    let lead = |of: usize| {
        format!(
            "1 of {of} test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. Setup `npm ci` failed too, so `npm test` and 1 more did not run"
        )
    };
    // The count is the plan's, also with a command left out for a reason of its own.
    assert_eq!(
        sentence(&report(TestReportStatus::Ran, None, steps())),
        format!(
            "{}; 2 of 5 test commands had ended. `./mvnw verify` has no result: the session has no container runtime.",
            lead(5)
        )
    );
    assert_eq!(
        sentence(&cancelled(steps(), &["make c"])),
        format!(
            "{}. ham cancel stopped the report after 2 of 6 test commands had ended. `./mvnw verify` has no result: the session has no container runtime.",
            lead(6)
        )
    );
}

/// A command the report chose or guessed that was stopped at its limit is listed as not run, and the report goes on.
#[test]
fn i1500_a_chosen_command_stopped_at_its_limit_is_named_after_a_failure() {
    for (command, why, words) in [
        (
            "python3 -m pytest -q",
            "stopped at its time limit of 2 s",
            "`python3 -m pytest -q` was stopped at its time limit of 2 s",
        ),
        (
            "cargo test",
            "still building after 300 s; name a narrower test command in .ham/test-command or raise run.report_command_minutes",
            "`cargo test` was stopped after 300 s while it was still building",
        ),
    ] {
        let r = report(
            TestReportStatus::Ran,
            None,
            vec![
                test("make a", 1, (0, 1)),
                not_run(TestStepRole::Test, command, why),
            ],
        );
        assert_eq!(
            sentence(&r),
            format!(
                "1 of 2 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. {words}; 1 of 2 test commands had ended."
            )
        );
    }
}

/// A command at its own limit is a failure too: the full disk and the install behind it are named.
#[test]
fn i1500_an_install_and_a_full_disk_after_a_command_at_its_limit_are_named() {
    let r = report(
        TestReportStatus::TimedOut,
        Some("a command was stopped at the report time limit"),
        vec![
            at_its_limit("make slow"),
            setup("npm ci", 1),
            skipped("npm test", "npm ci"),
            not_run(
                TestStepRole::Test,
                "make b",
                "ran out of disk: No space left on device",
            ),
            not_run(TestStepRole::Test, "make c", FULL_DISK),
        ],
    );
    assert_eq!(
        sentence(&r),
        "`make slow` timed out after 300 s; the commands that finished are listed in the report. Setup `npm ci` failed too, so `npm test` did not run. A full disk stopped the report after 1 of 4 test commands had ended."
    );
}

/// A command of the longest kind keeps the lines the sentence reads inside their bound.
#[test]
fn i1500_long_commands_leave_the_words_of_the_stop_whole() {
    let long = "x".repeat(1_900);
    let r = cancelled(
        vec![
            test("make a", 1, (0, 1)),
            setup(&long, 1),
            skipped(&format!("make {long}"), &long[..120]),
        ],
        &["make c"],
    );
    let line = sentence(&r);
    assert!(line.contains(" failed too, so `make xxx"), "{line}");
    assert!(
        line.ends_with(
            "did not run. ham cancel stopped the report after 1 of 3 test commands had ended."
        ),
        "{line}"
    );
    assert!(r.summary().details.iter().all(|l| l.chars().count() <= 300));
}

/// A record that does not list the commands it left unrun keeps its words. One that nothing stopped names a command left out for itself (issue 1514).
#[test]
fn i1500_a_record_that_cannot_tell_and_a_command_left_out_for_itself_keep_their_words() {
    let unlisted = report(
        TestReportStatus::TimedOut,
        Some(DEADLINE_BETWEEN),
        vec![test("make a", 1, (0, 1))],
    );
    assert_eq!(
        sentence(&unlisted),
        "The run's deadline came before every command ran; the commands that finished are listed in the report. Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1."
    );
    let itself = report(
        TestReportStatus::Ran,
        None,
        vec![
            not_run(
                TestStepRole::Test,
                "./mvnw verify",
                "the session has no container runtime",
            ),
            test("make a", 1, (0, 1)),
        ],
    );
    assert_eq!(
        sentence(&itself),
        "1 of 2 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. `./mvnw verify` has no result: the session has no container runtime; 1 of 2 test commands had ended."
    );
}

/// The time ran out under a running command and the worker lists the commands behind it: the stopped command keeps its words, and the time is
/// said to have ended the report with the count of the plan.
#[test]
fn i1500_a_time_that_ran_out_under_a_command_counts_the_commands_behind_it() {
    for (reason, why, when, stop) in [
        (
            "a command was stopped at the run's deadline",
            DEADLINE_KEPT_OUT,
            "when the run's deadline came",
            "The run's deadline ended the report",
        ),
        (
            "a command was stopped when the report's overall time ran out",
            STAGE_KEPT_OUT,
            "when the report's overall time ran out",
            "The report's overall time limit ended the report",
        ),
    ] {
        let ran = || vec![test("make a", 1, (0, 1)), at_its_limit("make slow")];
        let mut steps = ran();
        steps.push(not_run(TestStepRole::Test, "make c", why));
        let words = format!(
            "`make slow` was stopped after 300 s, {when}; the commands that finished are listed in the report."
        );
        let finished = "Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1.";
        assert_eq!(
            sentence(&report(TestReportStatus::TimedOut, Some(reason), steps)),
            format!("{words} {stop} after 1 of 3 test commands had ended. {finished}")
        );
        // With no command behind it the line stays.
        assert_eq!(
            sentence(&report(TestReportStatus::TimedOut, Some(reason), ran())),
            format!("{words} {finished}")
        );
    }
}

/// An install that reached its limit keeps the tests from running, and the line says so.
#[test]
fn i1500_an_install_at_its_own_limit_names_the_commands_it_stopped() {
    let mut install = at_its_limit("npm ci");
    install.role = TestStepRole::Setup;
    let r = report(
        TestReportStatus::TimedOut,
        Some("a command was stopped at the report time limit"),
        vec![
            install,
            skipped("npm test", "npm ci"),
            skipped("npm run e2e", "npm ci"),
        ],
    );
    assert_eq!(
        sentence(&r),
        "`npm ci` timed out after 300 s; the commands that finished are listed in the report. Setup `npm ci` failed, so `npm test` and 1 more did not run; 0 of 2 test commands had ended."
    );
}

/// The lines about the plan fill the details: the line of the stop is kept all the same.
#[test]
fn i1500_the_line_of_the_stop_is_kept_beside_many_lines_about_the_plan() {
    let done: Vec<TestStep> = (0..20)
        .map(|n| {
            let mut step = test(
                &format!("make t{n}"),
                i32::from(n == 0),
                (1, u32::from(n == 0)),
            );
            step.output_tail = in_place_line("pytest -q tests/a", 0);
            step
        })
        .collect();
    let r = cancelled(done, &["make x"]);
    let line = sentence(&r);
    assert!(line.starts_with("1 of 21 test commands failed"), "{line}");
    assert!(
        line.contains(" ham cancel stopped the report after 20 of 21 test commands had ended."),
        "{line}"
    );
    assert_eq!(r.summary().details.len(), 16);
}

// ---- the review of issue 1500 -----------------------------------------------------------------------------------------------------------

const OWN: &str = "a command was stopped at the report time limit";
const UNDER_A_COMMAND: &str = "a command was stopped at the run's deadline";

fn timed_out(reason: &str, steps: Vec<TestStep>) -> TestReport {
    report(TestReportStatus::TimedOut, Some(reason), steps)
}

/// A command that failed is named before those that passed, so the bound of three names never hides it.
#[test]
fn i1500_a_failed_command_is_named_before_the_passed_ones_beside_a_stop() {
    let line = sentence(&cancelled(
        vec![
            at_its_limit("make slow"),
            test("make a", 0, (1, 0)),
            test("make b", 0, (1, 0)),
            test("make c", 0, (1, 0)),
            test("make d", 1, (0, 1)),
        ],
        &["make e"],
    ));
    assert!(
        line.contains(
            "Commands that finished: `make d` exited 1 with 0 passed, 1 failed of 1; `make a` ended"
        ),
        "{line}"
    );
}

/// A command at its own limit, then the deadline between two commands: the sentence keeps its words and counts the plan.
#[test]
fn i1500_an_own_limit_stop_then_the_deadline_counts_every_command() {
    let r = timed_out(
        DEADLINE_BETWEEN,
        vec![
            at_its_limit("make slow"),
            test("make b", 1, (0, 1)),
            not_run(TestStepRole::Test, "make c", DEADLINE_KEPT_OUT),
            not_run(TestStepRole::Test, "make d", DEADLINE_KEPT_OUT),
        ],
    );
    assert_eq!(
        sentence(&r),
        "`make b` failed in a clean checkout. `make slow` timed out after 300 s; the commands that finished are listed in the report. The run's deadline came before every command ran: `make c` and 1 more did not run. A longer run with `ham config set run.max_run_hours <hours>` gives them time to start. 2 of 4 test commands had ended. Commands that finished: `make b` exited 1 with 0 passed, 1 failed of 1."
    );
}

/// The details have no room for the commands the deadline kept from starting: the line of the stop still names it.
#[test]
fn i1500_the_deadline_is_named_when_the_details_lost_the_commands_it_kept_out() {
    let mut steps = vec![at_its_limit("make slow")];
    steps.extend((0..14).map(|n| test(&format!("make t{n}"), 0, (1, 0))));
    steps.push(not_run(TestStepRole::Test, "make x", DEADLINE_KEPT_OUT));
    steps.push(not_run(TestStepRole::Test, "make y", DEADLINE_KEPT_OUT));
    let line = sentence(&timed_out(DEADLINE_BETWEEN, steps));
    assert!(
        line.contains(
            " The run's deadline ended the report after 15 of 17 test commands had ended."
        ),
        "{line}"
    );
}

/// A failed install stays named when a later command reaches its own limit.
#[test]
fn i1500_a_failed_install_is_named_beside_a_later_command_at_its_limit() {
    assert_eq!(
        sentence(&timed_out(
            OWN,
            vec![
                setup("npm ci", 1),
                skipped("npm test", "npm ci"),
                at_its_limit("make slow"),
            ],
        )),
        "`make slow` timed out after 300 s; the commands that finished are listed in the report. Setup `npm ci` failed, so `npm test` did not run; 1 of 2 test commands had ended."
    );
    // An install that stopped no command leads the line of the cancel.
    assert_eq!(
        sentence(&cancelled(
            vec![setup("npm ci", 1), at_its_limit("make slow")],
            &["make c"],
        )),
        "Setup `npm ci` failed in a clean checkout. `make slow` timed out after 300 s; the commands that finished are listed in the report. ham cancel stopped the report after 1 of 2 test commands had ended."
    );
}

/// With commands left out for other reasons too, the line does not say that the test commands ran without the install.
#[test]
fn i1500_no_command_is_said_to_have_run_when_some_did_not() {
    let r = report(
        TestReportStatus::Ran,
        None,
        vec![
            setup("npm ci", 1),
            not_run(
                TestStepRole::Test,
                "./mvnw verify",
                "the session has no container runtime",
            ),
            test("go test ./...", 0, (1, 0)),
            not_run(TestStepRole::Test, "make b", "ran out of disk: x"),
            not_run(TestStepRole::Test, "make c", FULL_DISK),
        ],
    );
    assert_eq!(
        sentence(&r),
        "Setup `npm ci` exited 1 in a clean checkout; for the test commands that ran, the runner reported 1 passed, 0 failed. A full disk stopped the report after 1 of 4 test commands had ended. `./mvnw verify` has no result: the session has no container runtime."
    );
}

/// An older record that lists no command the time kept out, beside one left out for itself: the plan's count is not known.
#[test]
fn i1500_an_older_record_with_a_command_left_out_for_itself_gets_no_count() {
    let r = timed_out(
        STAGE_BETWEEN,
        vec![
            test("make a", 1, (0, 1)),
            not_run(
                TestStepRole::Test,
                "./mvnw verify",
                "the session has no container runtime",
            ),
            test("make b", 0, (1, 0)),
        ],
    );
    assert_eq!(
        sentence(&r),
        "The report's time ran out before every command ran; the commands that finished are listed in the report. `./mvnw verify` has no result: the session has no container runtime. Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1; `make b` ended with exit 0 and 1 of 1 passed."
    );
}

/// The command the deadline stopped had not ended before it.
#[test]
fn i1500_the_command_a_time_stopped_is_not_counted_as_ended() {
    let r = timed_out(
        UNDER_A_COMMAND,
        vec![
            at_its_limit("make slow"),
            not_run(TestStepRole::Test, "make b", DEADLINE_KEPT_OUT),
        ],
    );
    assert_eq!(
        sentence(&r),
        "`make slow` was stopped after 300 s, when the run's deadline came; the commands that finished are listed in the report. The run's deadline ended the report before any of the 2 test commands had ended."
    );
}

/// A time ended the report with its last command: the failure is still named, and the count stands behind a command that could not run (issue 1514).
#[test]
fn i1500_a_failure_stays_named_when_the_count_of_the_plan_is_not_known() {
    let stopped = "`make slow` was stopped after 300 s, when the run's deadline came; the commands that finished are listed in the report.";
    let r = timed_out(
        UNDER_A_COMMAND,
        vec![
            setup("npm ci", 1),
            skipped("npm test", "npm ci"),
            at_its_limit("make slow"),
        ],
    );
    assert_eq!(
        sentence(&r),
        format!("{stopped} Setup `npm ci` failed, so `npm test` did not run.")
    );
    let no_runtime = || {
        not_run(
            TestStepRole::Test,
            "./mvnw verify",
            "the session has no container runtime",
        )
    };
    let r = timed_out(
        UNDER_A_COMMAND,
        vec![setup("npm ci", 1), no_runtime(), at_its_limit("make slow")],
    );
    assert_eq!(
        sentence(&r),
        format!(
            "Setup `npm ci` failed in a clean checkout. {stopped} `./mvnw verify` has no result: the session has no container runtime; 0 of 2 test commands had ended."
        )
    );
    let mut steps = vec![no_runtime()];
    steps.extend((0..4).map(|n| {
        test(
            &format!("make t{n}"),
            i32::from(n == 3),
            (1, u32::from(n == 3)),
        )
    }));
    steps.push(at_its_limit("make slow"));
    let line = sentence(&timed_out(UNDER_A_COMMAND, steps));
    assert!(
        line.contains("Commands that finished: `make t3` exited 1 with 1 passed, 1 failed of 2; "),
        "{line}"
    );
}

// ---- a step whose reason was emptied ----------------------------------------------------------------------------------------------------

#[test]
fn i1500_a_step_without_its_reason_is_not_said_to_miss_a_service() {
    for tail in ["", "NOT RUN: ", "NOT RUN: \nmore"] {
        let mut step = not_run(TestStepRole::Test, "make a", "x");
        step.output_tail = tail.into();
        let r = report(TestReportStatus::Ran, None, vec![step]);
        assert_eq!(
            sentence(&r),
            "NOT RUN: `make a` (the report does not hold the reason).",
            "{tail:?}"
        );
    }
}

// ---- the maintainer's review of issue 1500 ----------------------------------------------------------------------------------------------

/// An install stopped at its limit has no exit code, and the test commands ran without it: the code of a later test is not said to be the
/// install's.
#[test]
fn i1500_an_install_is_not_given_the_exit_code_of_a_later_command() {
    let mut install = at_its_limit(VENV_INSTALL);
    install.role = TestStepRole::Setup;
    let line = sentence(&timed_out(
        UNDER_A_COMMAND,
        vec![
            install,
            test("python3 -m pytest -q", 1, (0, 1)),
            at_its_limit("make slow"),
            not_run(TestStepRole::Test, "make c", DEADLINE_KEPT_OUT),
        ],
    ));
    assert!(
        line.starts_with(&format!(
            "Setup `{VENV_INSTALL}` failed in a clean checkout. `make slow` was stopped after 300 s"
        )),
        "{line}"
    );
}

/// The words of an install that stopped commands behind a failure, for each way an install ends without an exit code.
#[test]
fn i1500_an_install_that_was_stopped_or_not_read_says_so_behind_a_failure() {
    let could_not = "skipped: the setup step `npm ci 'x` could not be read";
    let r = report(
        TestReportStatus::Ran,
        None,
        vec![
            test("make a", 1, (0, 1)),
            not_run(
                TestStepRole::Setup,
                "npm ci 'x",
                "could not read the command",
            ),
            not_run(TestStepRole::Test, "npm test", could_not),
        ],
    );
    assert!(
        sentence(&r).ends_with(
            " Setup `npm ci 'x` could not be read, so `npm test` did not run; 1 of 2 test commands had ended."
        ),
        "{}",
        sentence(&r)
    );
    let r = report(
        TestReportStatus::Ran,
        None,
        vec![
            test("make a", 1, (0, 1)),
            not_run(
                TestStepRole::Setup,
                "npm ci",
                "stopped at its time limit of 300 s",
            ),
            skipped("npm test", "npm ci"),
        ],
    );
    assert!(
        sentence(&r).ends_with(
            " Setup `npm ci` was stopped at its time limit of 300 s, so `npm test` did not run; 1 of 2 test commands had ended."
        ),
        "{}",
        sentence(&r)
    );
}

/// The install failed, the command that runs without it failed too, and the deadline came: the failed command is named, not only its counts.
#[test]
fn i1500_a_test_that_failed_behind_a_failed_install_is_named() {
    let steps = |unrun: TestStep| {
        vec![
            setup(VENV_INSTALL, 1),
            test("python3 -m pytest -q", 1, (30, 0)),
            unrun,
        ]
    };
    let words = |stop: &str| {
        format!(
            "Setup `{VENV_INSTALL}` exited 1 in a clean checkout; for the test commands that ran, the runner reported 30 passed, 0 failed. Failed too: `python3 -m pytest -q` exited 1. {stop} after 1 of 2 test commands had ended."
        )
    };
    let late = not_run(TestStepRole::Test, "go test ./...", DEADLINE_KEPT_OUT);
    assert_eq!(
        sentence(&timed_out(DEADLINE_BETWEEN, steps(late))),
        words("The run's deadline ended the report")
    );
    let mut done = steps(setup("x", 0));
    done.pop();
    assert_eq!(
        sentence(&cancelled(done, &["go test ./..."])),
        words("ham cancel stopped the report")
    );
}

/// The time ran out under an install: the test command that had reached its own limit before it had ended.
#[test]
fn i1500_a_time_that_ran_out_under_an_install_counts_every_ended_test_command() {
    let mut install = at_its_limit("npm ci");
    install.role = TestStepRole::Setup;
    let line = sentence(&timed_out(
        UNDER_A_COMMAND,
        vec![
            at_its_limit("make check"),
            install,
            not_run(TestStepRole::Test, "npm test", DEADLINE_KEPT_OUT),
        ],
    ));
    assert_eq!(
        line,
        "`npm ci` was stopped after 300 s, when the run's deadline came; the commands that finished are listed in the report. Failed too: `make check` timed out after 300 s. The run's deadline ended the report after 1 of 2 test commands had ended."
    );
}

/// A second failure that no other word of the line names: an install that kept no command from running yet, and a second command at its limit.
#[test]
fn i1500_a_second_failure_before_the_stop_is_named() {
    assert_eq!(
        sentence(&cancelled(
            vec![test("go test ./...", 1, (9, 1)), setup("npm ci", 1)],
            &["make check", "npm test"],
        )),
        "1 of 3 test commands failed in a clean checkout. `go test ./...` exited 1; the runner reported 9 passed, 1 failed for it. Failed too: setup `npm ci` exited 1. ham cancel stopped the report after 1 of 3 test commands had ended."
    );
    assert_eq!(
        sentence(&cancelled(
            vec![at_its_limit("make a"), at_its_limit("make b")],
            &["make c"],
        )),
        "`make a` timed out after 300 s; the commands that finished are listed in the report. Failed too: `make b` timed out after 300 s. ham cancel stopped the report after 2 of 3 test commands had ended."
    );
}

/// More second failures than the line names are counted, and the line keeps its bound with long commands.
#[test]
fn i1500_more_second_failures_are_counted_inside_the_bound() {
    let long = "x".repeat(1_900);
    let done = (0..5)
        .map(|n| at_its_limit(&format!("make {n} {long}")))
        .collect();
    let r = cancelled(done, &["make c"]);
    let line = sentence(&r);
    assert!(line.contains(" Failed too: `make 1 xxx"), "{line}");
    assert!(
        line.contains("...` timed out after 300 s; and 2 more. ham cancel stopped the report"),
        "{line}"
    );
    assert!(r.summary().details.iter().all(|l| l.chars().count() <= 300));
}

/// A failed command behind more passed ones than the details hold keeps its line, so the sentence names it.
#[test]
fn i1500_a_failed_command_keeps_its_line_when_the_details_are_cut() {
    let mut done = vec![at_its_limit("make slow")];
    done.extend((0..20).map(|n| {
        test(
            &format!("make t{n}"),
            i32::from(n == 18),
            (1, u32::from(n == 18)),
        )
    }));
    let r = cancelled(done, &["make x"]);
    let line = sentence(&r);
    assert!(
        line.contains("Commands that finished: `make t18` exited 1 with 1 passed, 1 failed of 2; "),
        "{line}"
    );
    assert_eq!(r.summary().details.len(), 16);
}

/// Many lines about the plan do not push the line of the other failures out, and a command that ended with no exit code is named so.
#[test]
fn i1500_the_other_failures_are_named_beside_many_lines_about_the_plan() {
    let mut done: Vec<TestStep> = (0..20)
        .map(|n| {
            let mut step = test(
                &format!("make t{n}"),
                i32::from(n == 0),
                (1, u32::from(n == 0)),
            );
            step.output_tail = in_place_line("pytest -q tests/a", 0);
            step
        })
        .collect();
    let mut install = setup("npm ci", 0);
    install.exit_code = None;
    done.push(install);
    let r = cancelled(done, &["make x"]);
    let line = sentence(&r);
    assert!(
        line.contains(" Failed too: setup `npm ci` ended with no exit code. ham cancel stopped the report after 20 of 21"),
        "{line}"
    );
    assert_eq!(r.summary().details.len(), 16);
}

/// More installs than a plan of the worker has: the details keep their bound.
#[test]
fn i1500_many_failed_installs_keep_the_details_inside_their_bound() {
    let mut done = vec![test("make a", 1, (0, 1))];
    for n in 0..20 {
        done.push(setup(&format!("make tools{n}"), 1));
        done.push(skipped(&format!("make t{n}"), &format!("make tools{n}")));
    }
    let r = cancelled(done, &["make x"]);
    let line = sentence(&r);
    assert!(
        line.ends_with(" ham cancel stopped the report after 1 of 22 test commands had ended."),
        "{line}"
    );
    assert!(r.summary().details.len() <= 16);
}

/// A guard: with every command run, the details of a long report are cut as before, with no line kept out of its turn.
#[test]
fn i1500_a_long_report_that_nothing_stopped_keeps_its_details() {
    let steps = (0..20)
        .map(|n| {
            test(
                &format!("make t{n}"),
                i32::from(n == 18),
                (1, u32::from(n == 18)),
            )
        })
        .collect();
    let details = report(TestReportStatus::Ran, None, steps).summary().details;
    let mut before: Vec<String> = (0..15)
        .map(|n| format!("`make t{n}`: exit 0, 1 passed, 0 failed."))
        .collect();
    before.push(
        "5 more steps are not listed here; evidence/test-report.json lists every step.".into(),
    );
    assert_eq!(details, before);
}

/// The line of the stop shares the line that counts what was left out also when only the line of the other failures does not fit: fourteen
/// of the sixteen lines are left for the steps.
#[test]
fn i1500_the_line_of_the_stop_takes_no_line_of_a_step() {
    let mut done: Vec<TestStep> = (0..15)
        .map(|n| {
            test(
                &format!("make t{n}"),
                i32::from(n == 0),
                (1, u32::from(n == 0)),
            )
        })
        .collect();
    done.push(setup("npm ci", 1));
    let details = cancelled(done, &["make x"]).summary().details;
    let steps = details.iter().filter(|l| l.starts_with("`make ")).count();
    assert_eq!((steps, details.len()), (14, 16), "{details:?}");
}
