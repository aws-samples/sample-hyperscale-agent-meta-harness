//! Issues 1339 and 1346: a command without a result behind a failure. The `Tests` line names it with its cause and counts every test command of
//! the plan, whatever kept the result away: a report session that was lost, was refused at its start or got the report no further, a command no
//! session can hold, a result that could not be read, or a session that lacks what the command needs. The tests write the reasons as text, as the
//! worker and run-session write them.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestReportSummary, TestStep,
    TestStepRole, banned_claim_word,
};

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const OWN_LIMIT: &str = "a command was stopped at the report time limit";
const DEADLINE_BETWEEN: &str = "the run's deadline ended the report before every command ran";
const DEADLINE_KEPT_OUT: &str = "the run's deadline came before it started";
const NO_FURTHER: &str = "not started: the report session before it got the report no further";
const LONG: &str = "longer than a whole session can give: 27705 s given, its limit is 27900 s";

/// Every reason that a report of several sessions gives a command without a result, when nothing else says why the report stopped.
const BY_THE_SESSIONS: [&str; 18] = [
    "not started: the report session ended before it: the session left no result",
    "stopped after 70 s, no later result: the report session ended before it: the session left no result",
    "not started: the report session could not be started",
    "stopped after 70 s, not run again: the report session could not be started",
    NO_FURTHER,
    "stopped after 80 s, not run again: the report session before it got the report no further",
    "not started: the worker image of the run cannot make a report session",
    "not started: the stored bundle of the session before it did not match the commit it delivered",
    "not started: the run has no base commit to start a report session from",
    "not started: no report session could follow",
    "not started: the run reached its most sessions (256)",
    LONG,
    "the setup steps used 20000 s of the session and left 7705 s for it; its limit is 27900 s",
    "its result in session 1 could not be read",
    "the report of session 3 did not match the harness's record of it",
    "stopped after 70 s, no later result: the report of session 3 did not match the harness's record of it",
    "left for the next session of this run",
    "left for the next session of this run: stopped after 70 s when this session ended, so it runs again from its start",
];

/// Every reason that a command has for itself, because the session lacks what it needs or it cannot run as it is written.
const OF_ITS_OWN: [&str; 7] = [
    "the session has no container runtime",
    "the session's container runtime did not answer",
    "cargo is not installed here",
    "could not read the command",
    "could not run as written: the clean checkout has no file or directory `tests/x`",
    "the command could not be started: No such file or directory (os error 2)",
    "no test command is named and this guess builds every member; name one in .ham/test-command or with --test-command",
];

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

/// A command stopped at its own limit of 300 s.
fn slow() -> TestStep {
    TestStep {
        exit_code: None,
        timed_out: true,
        duration_ms: 300_007,
        ..ran(TestStepRole::Test, "make slow", 0, None)
    }
}

fn not_run(command: &str, why: &str) -> TestStep {
    let from = TestCommandSource::TestCommandFile;
    TestStep::not_run(TestStepRole::Test, from, command, why, None)
}

fn summary(reason: Option<&str>, steps: Vec<TestStep>) -> TestReportSummary {
    let timed_out = reason.is_some_and(|r| !r.starts_with("NOT RUN: "));
    let r = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: if timed_out {
            TestReportStatus::TimedOut
        } else {
            TestReportStatus::Ran
        },
        reason: reason.map(str::to_string),
        started_at: None,
        duration_ms: 2_000,
        steps,
        summary: None,
    };
    r.validate(RUN, HEAD).unwrap();
    r.summary()
}

/// The sentence of a report of `steps`; every reader of the stored summary gives the same words.
fn sentence(reason: Option<&str>, steps: Vec<TestStep>) -> String {
    let s = summary(reason, steps);
    assert_eq!(s.claim(), None, "{s:?}");
    assert!(s.details.len() <= 16, "{s:?}");
    assert!(s.details.iter().all(|l| l.chars().count() <= 300), "{s:?}");
    let words = s.sentence();
    assert_eq!(banned_claim_word(&words), None, "{words}");
    let stored: TestReportSummary =
        serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(stored.sentence(), words);
    words
}

const A_OF_3: &str = "1 of 3 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it.";

fn a_failed_b_passed(c: TestStep) -> Vec<TestStep> {
    vec![test("make a", 1, (0, 1)), test("make b", 0, (1, 0)), c]
}

#[test]
fn i1339f_a_command_that_no_session_gave_a_result_is_named_behind_a_failure() {
    for why in BY_THE_SESSIONS {
        assert_eq!(
            sentence(None, a_failed_b_passed(not_run("make c", why))),
            format!("{A_OF_3} `make c` has no result: {why}; 2 of 3 test commands had ended.")
        );
    }
}

#[test]
fn i1339f_a_command_that_no_session_gave_a_result_is_named_behind_a_command_at_its_limit() {
    for why in BY_THE_SESSIONS {
        let steps = vec![slow(), test("make b", 0, (1, 0)), not_run("make c", why)];
        assert_eq!(
            sentence(Some(OWN_LIMIT), steps),
            format!(
                "`make slow` timed out after 300 s; the commands that finished are listed in the report. `make c` has no result: {why}; 2 of 3 test commands had ended. Commands that finished: `make b` ended with exit 0 and 1 of 1 passed."
            )
        );
    }
}

/// The place of the command does not matter: one in front of the failure has no result either.
#[test]
fn i1339f_a_command_without_a_result_in_front_of_the_failure_is_named() {
    for why in BY_THE_SESSIONS {
        let steps = vec![not_run("make c", why), test("make a", 1, (0, 1))];
        assert_eq!(
            sentence(None, steps),
            format!(
                "1 of 2 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. `make c` has no result: {why}; 1 of 2 test commands had ended."
            )
        );
    }
}

/// A command the session could not run at all is no result either, and the count is the plan's.
#[test]
fn i1339f_a_command_that_could_not_run_here_is_named_behind_a_failure() {
    for why in OF_ITS_OWN {
        assert_eq!(
            sentence(None, a_failed_b_passed(not_run("make c", why))),
            format!("{A_OF_3} `make c` has no result: {why}; 2 of 3 test commands had ended.")
        );
        let steps = vec![slow(), test("make b", 0, (1, 0)), not_run("make c", why)];
        assert_eq!(
            sentence(Some(OWN_LIMIT), steps),
            format!(
                "`make slow` timed out after 300 s; the commands that finished are listed in the report. `make c` has no result: {why}; 2 of 3 test commands had ended. Commands that finished: `make b` ended with exit 0 and 1 of 1 passed."
            )
        );
    }
}

/// A command that the disk kept from a result has a sentence of its own already; the count is the plan's.
#[test]
fn i1346h_a_command_the_disk_kept_from_a_result_is_counted_behind_a_failure() {
    let figures = "5000 of 8000 MiB and 400000 of 500000 inodes free on the report's volume";
    for why in [
        format!("ran out of disk ({figures})"),
        format!("ran short of disk (exit 101; {figures})"),
        format!("may have run out of disk (exit 1; {figures})"),
    ] {
        assert_eq!(
            sentence(None, a_failed_b_passed(not_run("make c", &why))),
            format!("{A_OF_3} 2 of 3 test commands had ended. NOT RUN: `make c` ({why}).")
        );
    }
}

/// The commands with one reason share a sentence; another reason has its own.
#[test]
fn i1339f_commands_with_one_cause_are_named_together() {
    let steps = vec![
        test("make a", 1, (0, 1)),
        not_run(
            "make b",
            "stopped after 80 s, not run again: the report session before it got the report no further",
        ),
        not_run("make c", NO_FURTHER),
        not_run("make d", NO_FURTHER),
        not_run("make e", NO_FURTHER),
    ];
    assert_eq!(
        sentence(None, steps),
        format!(
            "1 of 5 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. `make b` has no result: stopped after 80 s, not run again: the report session before it got the report no further. `make c` and 2 more have no result: {NO_FURTHER}; 1 of 5 test commands had ended."
        )
    );
}

/// More reasons than the line names: the others are counted, so no command is left out in silence.
#[test]
fn i1339f_more_causes_than_the_line_names_are_counted() {
    let mut steps = vec![test("make a", 1, (0, 1))];
    steps.extend((1..=5).map(|n| {
        not_run(
            &format!("make t{n}"),
            &format!("its result in session {n} could not be read"),
        )
    }));
    assert_eq!(
        sentence(None, steps),
        "1 of 6 test commands failed in a clean checkout. `make a` exited 1; the runner reported 0 passed, 1 failed for it. `make t1` has no result: its result in session 1 could not be read. `make t2` has no result: its result in session 2 could not be read. 3 more commands have no result; evidence/test-report.json lists every step; 1 of 6 test commands had ended."
    );
}

/// The run's deadline stopped a command that a session had stopped before, and nothing could run it again: the deadline is named, and the command
/// with the seconds it had.
#[test]
fn i1339f_a_command_the_deadline_kept_from_running_again_is_named() {
    let why = "stopped after 70 s, not run again: the run's deadline came";
    assert_eq!(
        sentence(
            Some(DEADLINE_BETWEEN),
            a_failed_b_passed(not_run("make c", why))
        ),
        format!(
            "{A_OF_3} `make c` has no result: {why}. The run's deadline ended the report after 2 of 3 test commands had ended."
        )
    );
    // Nothing failed: the line named no command at all.
    let steps = vec![test("make b", 0, (1, 0)), not_run("make c", why)];
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), steps),
        format!(
            "The run's deadline came before every command ran; the commands that finished are listed in the report. `make c` has no result: {why}. Commands that finished: `make b` ended with exit 0 and 1 of 1 passed."
        )
    );
}

/// Another stop beside it: the deadline and the user's cancel are not blamed for a command that no session can hold.
#[test]
fn i1339f_a_command_without_a_result_is_named_beside_another_stop() {
    let steps = |last: &str| {
        vec![
            test("make a", 1, (0, 1)),
            not_run("make b", LONG),
            not_run("make c", last),
        ]
    };
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), steps(DEADLINE_KEPT_OUT)),
        format!(
            "{A_OF_3} `make b` has no result: {LONG}. The run's deadline ended the report after 1 of 3 test commands had ended."
        )
    );
    assert_eq!(
        sentence(
            Some("NOT RUN: ham cancel stopped the report: 1 of 3 commands had finished"),
            steps("not started: the run was cancelled")
        ),
        format!(
            "{A_OF_3} `make b` has no result: {LONG}. ham cancel stopped the report after 1 of 3 test commands had ended."
        )
    );
    let mut stopped = steps(DEADLINE_KEPT_OUT);
    stopped[0] = slow();
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), stopped),
        format!(
            "`make slow` timed out after 300 s; the commands that finished are listed in the report. `make b` has no result: {LONG}. The run's deadline came before every command ran: `make c` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start. 1 of 3 test commands had ended."
        )
    );
}

/// The install failed and a command it did not stop has no result: the install is not blamed for it.
#[test]
fn i1339f_a_failed_install_does_not_hide_a_command_without_a_result() {
    let steps = vec![
        ran(TestStepRole::Setup, "npm ci", 1, None),
        not_run("npm test", "skipped: the setup step `npm ci` failed"),
        test("make b", 0, (1, 0)),
        not_run("make c", NO_FURTHER),
    ];
    assert_eq!(
        sentence(None, steps),
        format!(
            "Setup `npm ci` exited 1 in a clean checkout, so `npm test` did not run; for the test commands that ran, the runner reported 1 passed, 0 failed. `make c` has no result: {NO_FURTHER}; 1 of 3 test commands had ended."
        )
    );
}

/// A plan whose lines do not all fit the details: the command without a result and the count are kept.
#[test]
fn i1339f_a_long_report_keeps_the_command_without_a_result() {
    let mut steps = vec![test("make a", 1, (0, 1))];
    steps.extend((0..30).map(|n| test(&format!("make t{n}"), 0, (1, 0))));
    steps.push(not_run(
        &format!("make {}", "x".repeat(400)),
        &format!(
            "not started: the report session ended before it: {}",
            "y".repeat(400)
        ),
    ));
    let line = sentence(None, steps);
    assert!(line.starts_with("1 of 32 test commands failed"), "{line}");
    assert!(
        line.contains(
            "xxx...` has no result: not started: the report session ended before it: yyy"
        ),
        "{line}"
    );
    assert!(
        line.ends_with("yyy...; 31 of 32 test commands had ended."),
        "{line}"
    );
}

const NO_RUNTIME: &str = "the session has no container runtime";

/// A failed install names the commands it stopped, and a command that could not run here is not one of them. The place of such a command beside
/// one stopped at its limit does not matter.
#[test]
fn i1339f_a_command_that_could_not_run_here_is_named_wherever_no_other_line_counts_it() {
    let steps = vec![
        ran(TestStepRole::Setup, "npm ci", 1, None),
        not_run("npm test", "skipped: the setup step `npm ci` failed"),
        test("make b", 0, (1, 0)),
        not_run("make c", NO_RUNTIME),
    ];
    assert_eq!(
        sentence(None, steps),
        format!(
            "Setup `npm ci` exited 1 in a clean checkout, so `npm test` did not run; for the test commands that ran, the runner reported 1 passed, 0 failed. `make c` has no result: {NO_RUNTIME}; 1 of 3 test commands had ended."
        )
    );
    assert_eq!(
        sentence(Some(OWN_LIMIT), vec![not_run("make c", NO_RUNTIME), slow()]),
        format!(
            "`make slow` timed out after 300 s; the commands that finished are listed in the report. `make c` has no result: {NO_RUNTIME}; 1 of 2 test commands had ended."
        )
    );
}

/// The words of a session's end can look like the line of a command that finished; they are none. A full stop of theirs is not doubled.
#[test]
fn i1339f_the_words_of_a_reason_are_no_finished_command() {
    let why = "not started: the report session ended before it: `cargo test`: exit 101, 3 passed, 2 failed.";
    let steps = vec![slow(), test("make b", 0, (1, 0)), not_run("make c", why)];
    assert_eq!(
        sentence(Some(OWN_LIMIT), steps),
        format!(
            "`make slow` timed out after 300 s; the commands that finished are listed in the report. `make c` has no result: {}; 2 of 3 test commands had ended. Commands that finished: `make b` ended with exit 0 and 1 of 1 passed.",
            why.trim_end_matches('.')
        )
    );
}

/// The lines of the commands without a result take no room of the other failures.
#[test]
fn i1339f_the_other_failures_stay_beside_many_commands_without_a_result() {
    let mut second = slow();
    second.command = "make slow2".into();
    let mut steps = vec![slow(), second];
    for n in 1..=5 {
        let setup = format!("make tools{n}");
        steps.push(ran(TestStepRole::Setup, &setup, 1, None));
        let why = format!("skipped: the setup step `{setup}` failed");
        steps.push(not_run(&format!("make t{n}"), &why));
    }
    for n in 1..=3 {
        let why = format!("its result in session {n} could not be read");
        steps.push(not_run(&format!("make r{n}"), &why));
    }
    let line = sentence(Some(OWN_LIMIT), steps);
    assert!(
        line.contains("Failed too: `make slow2` timed out after 300 s"),
        "{line}"
    );
    assert!(line.contains("1 more command has no result"), "{line}");
    assert!(line.contains("`make tools5` failed too"), "{line}");
}

/// Nothing failed, the deadline ended the report, and the lines of the details are cut: the command without a result keeps its line.
#[test]
fn i1339f_a_long_report_without_a_failure_names_the_command_without_a_result() {
    let why = "stopped after 70 s, not run again: the run's deadline came";
    let mut steps: Vec<TestStep> = (0..20)
        .map(|n| test(&format!("make t{n}"), 0, (1, 0)))
        .collect();
    steps.push(not_run("make c", why));
    let line = sentence(Some(DEADLINE_BETWEEN), steps);
    assert!(
        line.contains(&format!("`make c` has no result: {why}")),
        "{line}"
    );
}

/// The disk kept a command behind one at its limit from a result: its own sentence names it, and the count is the plan's.
#[test]
fn i1346h_a_command_the_disk_kept_from_a_result_is_counted_behind_a_command_at_its_limit() {
    let why =
        "ran out of disk (0 of 8000 MiB and 400000 of 500000 inodes free on the report's volume)";
    let steps = vec![slow(), test("make b", 0, (1, 0)), not_run("make c", why)];
    assert_eq!(
        sentence(Some(OWN_LIMIT), steps),
        format!(
            "`make slow` timed out after 300 s; the commands that finished are listed in the report. 2 of 3 test commands had ended. Commands that finished: `make b` ended with exit 0 and 1 of 1 passed. NOT RUN: `make c` ({why})."
        )
    );
}

/// The deadline kept one command from starting and the last one has no result for another cause: both are said, and every command counts.
#[test]
fn i1339f_the_deadline_is_named_when_the_last_command_has_another_cause() {
    let steps = vec![
        test("make a", 1, (0, 1)),
        not_run("make b", DEADLINE_KEPT_OUT),
        not_run("make c", LONG),
    ];
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), steps),
        format!(
            "{A_OF_3} `make c` has no result: {LONG}. The run's deadline ended the report after 1 of 3 test commands had ended."
        )
    );
}

/// A report that lists no command its deadline kept from starting: the deadline stays in front, with the failure and the cause behind it.
#[test]
fn i1339f_a_deadline_whose_commands_are_not_listed_stays_named() {
    let steps = vec![test("make a", 1, (0, 1)), not_run("make c", LONG)];
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), steps),
        format!(
            "The run's deadline came before every command ran; the commands that finished are listed in the report. `make c` has no result: {LONG}. Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1."
        )
    );
}
