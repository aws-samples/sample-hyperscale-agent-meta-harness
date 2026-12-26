//! Issue 1346: a command whose tests failed while the disk was full stays a command that ran, and every sentence of the report says how the disk
//! stood: also the one that begins with a failed install and the ones of a report that a limit, the run's deadline or a stage's time ended, with
//! the words of issue 1500 beside it. The tests write the worker's lines as text, as the worker writes them.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestReportSummary, TestStep,
    TestStepRole, banned_claim_word,
};

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const FIGURES: &str = "0 of 8000 MiB and 400000 of 500000 inodes free on the report's volume";
const OWN_LIMIT: &str = "a command was stopped at the report time limit";
const DEADLINE_BETWEEN: &str = "the run's deadline ended the report before every command ran";
const KEPT_OUT: &str = "the run's deadline came before it started";
const SKIPPED: &str = "skipped: the session ran out of disk in an earlier command";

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

fn install() -> TestStep {
    ran(TestStepRole::Setup, "npm ci", 1, None)
}

/// A test command whose tests failed while the disk stood as `how` says, with the line agentd writes for it.
fn on_the_disk(command: &str, counts: (u32, u32), how: &str) -> TestStep {
    TestStep {
        output_tail: format!(
            "NEEDS: room on the disk ({how}, with {FIGURES}): before it 5000 MiB and 400000 inodes were free\n"
        ),
        ..test(command, 1, counts)
    }
}

fn full(command: &str, counts: (u32, u32)) -> TestStep {
    on_the_disk(command, counts, "it was full when the command failed")
}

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

/// The sentence of a report of `steps`; every reader of the stored summary gives the same words.
fn sentence(reason: Option<&str>, steps: Vec<TestStep>) -> String {
    let r = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: match reason {
            Some(_) => TestReportStatus::TimedOut,
            None => TestReportStatus::Ran,
        },
        reason: reason.map(str::to_string),
        started_at: None,
        duration_ms: 2_000,
        steps,
        summary: None,
    };
    r.validate(RUN, HEAD).unwrap();
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    let words = s.sentence();
    assert_eq!(banned_claim_word(&words), None, "{words}");
    let stored: TestReportSummary =
        serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(stored.sentence(), words);
    words
}

#[test]
fn i1346f_failed_tests_behind_a_failed_install_say_that_the_disk_was_full() {
    assert_eq!(
        sentence(None, vec![install(), full("make test", (1, 2))]),
        format!(
            "Setup `npm ci` exited 1 in a clean checkout, so the test commands ran without it; the runner reported 1 passed, 2 failed. The disk was full when `make test` failed, with {FIGURES}."
        )
    );
}

#[test]
fn i1346f_failed_tests_beside_a_command_at_its_limit_say_that_the_disk_was_full() {
    assert_eq!(
        sentence(
            Some(OWN_LIMIT),
            vec![
                on_the_disk("make test", (0, 3), "it was full while the command ran"),
                slow()
            ]
        ),
        format!(
            "`make test` failed in a clean checkout. `make slow` timed out after 300 s; the commands that finished are listed in the report. Commands that finished: `make test` exited 1 with 0 passed, 3 failed of 3. The disk was full while `make test` ran, with {FIGURES}."
        )
    );
}

/// The run's deadline came behind a command at its limit: the words of issue 1500 stay, the disk stands behind them.
#[test]
fn i1346f_the_words_of_the_runs_deadline_keep_the_full_disk() {
    assert_eq!(
        sentence(
            Some(DEADLINE_BETWEEN),
            vec![
                full("make test", (0, 3)),
                slow(),
                not_run("make last", KEPT_OUT)
            ]
        ),
        format!(
            "`make test` failed in a clean checkout. `make slow` timed out after 300 s; the commands that finished are listed in the report. The run's deadline came before every command ran: `make last` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start. 2 of 3 test commands had ended. Commands that finished: `make test` exited 1 with 0 passed, 3 failed of 3. The disk was full when `make test` failed, with {FIGURES}."
        )
    );
}

/// A failed install, failed tests on a full disk and a command that was skipped for it.
#[test]
fn i1346f_a_failed_install_and_a_disk_that_stopped_the_report_are_both_said() {
    assert_eq!(
        sentence(
            None,
            vec![
                install(),
                full("make test", (1, 2)),
                not_run("make last", SKIPPED)
            ]
        ),
        format!(
            "Setup `npm ci` exited 1 in a clean checkout; for the test commands that ran, the runner reported 1 passed, 2 failed. Failed too: `make test` exited 1. A full disk stopped the report after 1 of 2 test commands had ended. The disk was full when `make test` failed, with {FIGURES}."
        )
    );
}

/// How the disk stood is said in the worker's own degree, and a third command only counts.
#[test]
fn i1346f_each_command_keeps_how_the_disk_stood() {
    let line = sentence(
        None,
        vec![
            install(),
            on_the_disk(
                "make a",
                (0, 1),
                "it was short of room when the command failed",
            ),
            on_the_disk(
                "make b",
                (0, 1),
                "it may have been full, by the command's words alone",
            ),
            full("make c", (0, 1)),
        ],
    );
    assert!(
        line.ends_with(&format!(
            " The disk was short of room when `make a` failed, with {FIGURES}. The disk may have been full when `make b` failed, by its words alone, with {FIGURES}. 1 more command names the disk; details are in EVIDENCE.md."
        )),
        "{line}"
    );
}

/// A command that did not compile for want of room is not run: a failed install does not explain it, and a stop does not hide it.
#[test]
fn i1346f_a_command_not_run_for_the_disk_is_named_beside_an_install_and_a_stop() {
    let why = format!("ran out of disk (exit 101; {FIGURES})");
    assert_eq!(
        sentence(None, vec![install(), not_run("make test", &why)]),
        format!(
            "Setup `npm ci` exited 1 in a clean checkout. NOT RUN: `make test` (ran out of disk (exit 101; {FIGURES}))."
        )
    );
    assert_eq!(
        sentence(Some(OWN_LIMIT), vec![not_run("make test", &why), slow()]),
        format!(
            "`make slow` timed out after 300 s; the commands that finished are listed in the report. NOT RUN: `make test` (ran out of disk (exit 101; {FIGURES}))."
        )
    );
}

/// More steps than the details list: the line of the command on the full disk is among those kept.
#[test]
fn i1346f_a_long_report_keeps_the_line_about_the_disk() {
    let mut steps = vec![install()];
    steps.extend((0..20).map(|i| test(&format!("make t{i}"), 0, (i, 0))));
    steps.push(full("make last", (0, 3)));
    let line = sentence(None, steps);
    assert!(
        line.contains("The disk was full when `make last` failed"),
        "{line}"
    );
}

/// Issue 1339 with the run's deadline: a command longer than a whole session, one that never started, and nothing that failed. The line names
/// both, the deadline and the setting that moves it.
#[test]
fn i1339e_a_deadline_with_no_stopped_command_names_the_commands_without_a_result() {
    assert_eq!(
        sentence(
            Some(DEADLINE_BETWEEN),
            vec![
                test("make a", 0, (3, 0)),
                not_run(
                    "make b",
                    "longer than a whole session can give: 27705 s given, its limit is 27900 s"
                ),
                not_run("make c", KEPT_OUT),
            ]
        ),
        "The run's deadline came before every command ran: `make c` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start. `make b` has no result: longer than a whole session can give: 27705 s given, its limit is 27900 s. Commands that finished: `make a` ended with exit 0 and 3 of 3 passed."
    );
}

/// Nothing failed and another command was left out first: the disk that kept a later one from a result is named too, and not a second time when it
/// is the first.
#[test]
fn i1346f_a_disk_behind_a_command_left_out_for_itself_is_named() {
    let runtime = || not_run("./mvnw verify", "the session has no container runtime");
    let full = || not_run("make b", &format!("ran out of disk ({FIGURES}): x"));
    assert_eq!(
        sentence(None, vec![runtime(), full()]),
        format!(
            "NOT RUN: `./mvnw verify` (the session has no container runtime), and 1 more. NOT RUN: `make b` (ran out of disk ({FIGURES}): x)."
        )
    );
    let line = sentence(None, vec![full(), runtime()]);
    assert_eq!(line.matches("ran out of disk").count(), 1, "{line}");
}

/// Two commands whose first 80 characters are the same: the one that the first failure names does not hide the other.
#[test]
fn i1346f_two_commands_that_begin_alike_are_both_said() {
    let start = "x".repeat(80);
    let mut first = test("make a", 1, (0, 1));
    first.output_tail = format!(
        "NEEDS: room on the disk for the later command `{start}` (it was full when the command failed, with {FIGURES}): its own line says more\n"
    );
    let steps = vec![
        first,
        full(&format!("{start} one"), (0, 1)),
        full(&format!("{start} two"), (0, 1)),
    ];
    let line = sentence(None, steps);
    assert_eq!(line.matches("it was full").count(), 1, "{line}");
    assert_eq!(
        line.matches("The disk was full when `").count(),
        1,
        "{line}"
    );
}

/// A command the report chose in place of logged ones that no session could hold is among those without a result.
#[test]
fn i1339e_a_command_that_stands_for_logged_ones_and_has_no_result_is_named() {
    let long = "longer than a whole session can give: 9 s given, its limit is 10 s";
    let mut chosen = not_run("python3 -m pytest", long);
    chosen.source = TestCommandSource::Detected;
    let words = harness_protocol::direct::in_place_line("pytest tests/a.py", 0);
    chosen.output_tail = format!("NOT RUN: {long}\n{words}\n");
    let steps = vec![
        test("make a", 0, (3, 0)),
        chosen,
        not_run("make c", KEPT_OUT),
    ];
    let line = sentence(Some(DEADLINE_BETWEEN), steps);
    assert!(
        line.contains(&format!("`python3 -m pytest` has no result: {long}.")),
        "{line}"
    );
}
