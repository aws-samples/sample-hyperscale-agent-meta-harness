//! Issue 1296: a report that stopped early shows what the commands that finished did, and names the one setting or rule that stopped it.
//!
//! A report whose first command finished with 1 failed of 8,404 tests showed only `timed_out`. Each cause has its
//! own reason, its own sentence and its own settings: the limit for one command, the overall time a stage turned on, the run's deadline.
//! The tests write the worker's reasons as text, as the worker writes them.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep, TestStepRole,
    banned_claim_word,
};

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const OWN: &str = "a command was stopped at the report time limit";
const STAGE: &str = "a command was stopped when the report's overall time ran out";
const DEADLINE: &str = "a command was stopped at the run's deadline";
const AGENTD: &str = "cargo nextest run -p agentd --test all --no-fail-fast";
const FIRST_RESULT: &str = "exited 100 with 8,403 passed, 1 failed of 8,404";

fn finished(command: &str, exit: i32, counts: (u32, u32)) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        exit_code: Some(exit),
        timed_out: false,
        duration_ms: 240_000,
        limit_s: Some(300),
        counts: Some(TestCounts {
            passed: counts.0,
            failed: counts.1,
            skipped: 0,
        }),
        counts_from: Some("nextest".into()),
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn stopped(command: &str, limit_s: u32) -> TestStep {
    TestStep {
        exit_code: None,
        timed_out: true,
        counts: None,
        counts_from: None,
        duration_ms: u64::from(limit_s) * 1000 + 7,
        limit_s: Some(limit_s),
        ..finished(command, 0, (0, 0))
    }
}

fn report(reason: &str, steps: Vec<TestStep>) -> TestReport {
    let r = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::TimedOut,
        reason: Some(reason.into()),
        started_at: None,
        duration_ms: 600_000,
        steps,
        summary: None,
    };
    r.validate(RUN, HEAD).unwrap();
    r
}

/// The two commands of a report whose first command finished with 1 failed of 8,404: the second was stopped.
fn first_failed_then_stopped(reason: &str, limit_s: u32) -> TestReport {
    report(
        reason,
        vec![
            finished(AGENTD, 100, (8403, 1)),
            stopped("cargo nextest run -p delivery --test all", limit_s),
        ],
    )
}

#[test]
fn i1296_the_sentence_of_a_stopped_report_shows_the_finished_commands_result_beside_the_stop() {
    let sentence = first_failed_then_stopped(OWN, 300).summary().sentence();
    assert!(
        sentence.starts_with(
            "`cargo nextest run -p agentd --test all --no-fail-fast` failed in a clean checkout. `cargo nextest run -p delivery --test all` timed out after 300 s; the commands that finished are listed in the report."
        ),
        "{sentence}"
    );
    assert!(
        sentence.contains(&format!("`{AGENTD}` {FIRST_RESULT}")),
        "{sentence}"
    );
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
}

#[test]
fn i1296_a_stop_at_the_commands_own_limit_names_the_command_limit_and_nothing_else() {
    let note = first_failed_then_stopped(OWN, 300)
        .summary()
        .limit_note()
        .unwrap();
    assert!(note.contains("`run.report_command_minutes`"), "{note}");
    assert!(note.contains("`AGENTD_REPORT_STEP_S`"), "{note}");
    assert!(!note.contains("AGENTD_REPORT_BUDGET_S"), "{note}");
    assert!(!note.contains("run.max_run_hours"), "{note}");
}

#[test]
fn i1296_a_stop_at_the_overall_time_a_stage_turned_on_names_that_variable() {
    let s = first_failed_then_stopped(STAGE, 60).summary();
    let sentence = s.sentence();
    assert!(
        sentence.contains("was stopped after 60 s, when the report's overall time ran out"),
        "{sentence}"
    );
    assert!(sentence.contains(FIRST_RESULT), "{sentence}");
    let note = s.limit_note().unwrap();
    assert!(note.contains("`AGENTD_REPORT_BUDGET_S`"), "{note}");
    assert!(!note.contains("run.max_run_hours"), "{note}");
}

#[test]
fn i1296_a_stop_at_the_run_deadline_names_the_runs_longest_time_and_not_the_report_settings() {
    let s = first_failed_then_stopped(DEADLINE, 70).summary();
    let sentence = s.sentence();
    assert!(
        sentence.contains("was stopped after 70 s, when the run's deadline came"),
        "{sentence}"
    );
    assert!(sentence.contains(FIRST_RESULT), "{sentence}");
    let note = s.limit_note().unwrap();
    assert!(note.contains("`run.max_run_hours`"), "{note}");
    assert!(note.contains("`--max-run-hours`"), "{note}");
    for other in [
        "AGENTD_REPORT_BUDGET_S",
        "AGENTD_REPORT_STEP_S",
        "run.report_command_minutes",
    ] {
        assert!(!note.contains(other), "{note}");
    }
}

#[test]
fn i1296_a_deadline_that_came_between_two_commands_says_so_and_names_the_runs_longest_time() {
    let reason = "the run's deadline ended the report before every command ran";
    let s = report(reason, vec![finished("make unit", 100, (8403, 1))]).summary();
    let sentence = s.sentence();
    assert!(
        sentence.starts_with("The run's deadline came before every command ran"),
        "{sentence}"
    );
    assert!(sentence.contains("1 failed of 8,404"), "{sentence}");
    assert!(s.limit_note().unwrap().contains("`run.max_run_hours`"));
}

#[test]
fn i1296_a_stage_time_that_ended_the_report_between_two_commands_names_its_variable() {
    let reason = "the report time limit ended before every command ran";
    let s = report(reason, vec![finished("make unit", 0, (12, 0))]).summary();
    assert!(s.timed_out.is_none());
    assert!(s.limit_note().unwrap().contains("`AGENTD_REPORT_BUDGET_S`"));
}

// Review of issue 1296, finding 3: a stopped report whose finished commands all passed names them too (issue 1296 item 3: "every finished
// command"); the guard pinned their omission before.
#[test]
fn i1296_a_stopped_report_whose_finished_commands_all_passed_names_them_beside_the_stop() {
    let steps = vec![finished("make unit", 0, (12, 0)), stopped("make slow", 300)];
    assert_eq!(
        report(OWN, steps).summary().sentence(),
        "`make slow` timed out after 300 s; the commands that finished are listed in the report. Commands that finished: `make unit` ended with exit 0 and 12 of 12 passed."
    );
}

// Issue 1294: the first step of a report carries the line that says where its commands ran, and the summary turns it into one detail line.
#[test]
fn i1294_the_summary_says_where_the_commands_ran_and_that_their_temp_folder_may_differ() {
    let mut first = finished("make unit", 0, (12, 0));
    first.output_tail =
        "RAN IN: /var/lib/agentd/run1/direct/report-ABC | TMPDIR /var/lib/agentd/rXYZ\n1 passed"
            .into();
    let mut r = report("x", vec![first]);
    r.status = TestReportStatus::Ran;
    r.reason = None;
    let details = r.summary().details;
    let line = details
        .iter()
        .find(|l| l.starts_with("The commands ran in"))
        .unwrap_or_else(|| panic!("no detail line says where the commands ran: {details:?}"));
    assert!(
        line.contains("/var/lib/agentd/run1/direct/report-ABC"),
        "{line}"
    );
    assert!(line.contains("/var/lib/agentd/rXYZ"), "{line}");
    assert!(line.contains("may differ from the session's"), "{line}");
}

// A command cannot say where the report ran: the line counts only at the head of the first step.
#[test]
fn i1294_a_line_of_that_form_in_the_middle_of_a_commands_output_says_nothing() {
    let mut first = finished("make unit", 0, (12, 0));
    first.output_tail = "building\nRAN IN: /etc | TMPDIR /etc\n".into();
    let mut r = report("x", vec![first]);
    r.status = TestReportStatus::Ran;
    r.reason = None;
    let details = r.summary().details;
    assert!(!details.iter().any(|l| l.contains("/etc")), "{details:?}");
}

// Review of issue 1296: a command stopped at its own limit, and then the run's deadline (or a stage's overall time) ended the report between two
// commands. The command is not blamed on that time: its sentence and its note are about its own limit.
#[test]
fn i1296_an_own_limit_stop_is_not_blamed_on_the_time_that_ran_out_after_it() {
    let steps = vec![finished("make unit", 0, (12, 0)), stopped("make slow", 300)];
    for (reason, other) in [
        (
            "the run's deadline ended the report before every command ran",
            "when the run's deadline came",
        ),
        (
            "the report time limit ended before every command ran",
            "when the report's overall time ran out",
        ),
    ] {
        let s = report(reason, steps.clone()).summary();
        let sentence = s.sentence();
        assert!(
            sentence.starts_with("`make slow` timed out after 300 s;"),
            "{sentence}"
        );
        assert!(!sentence.contains(other), "{sentence}");
        let note = s.limit_note().unwrap();
        assert!(
            note.starts_with("`make slow` was stopped at the limit of 300 s."),
            "{note}"
        );
        assert!(note.contains("`AGENTD_REPORT_STEP_S`"), "{note}");
        // Neither the stage's time nor the deadline is named for a command stopped at its own limit.
        assert!(
            !s.limit_note().unwrap().contains("run.max_run_hours"),
            "{reason}"
        );
    }
}

// Review of issue 1296: the words before the finished commands do not say that they ended before the stop, since commands behind a stop run too.
#[test]
fn i1296_the_finished_commands_are_listed_without_saying_they_came_before_the_stop() {
    let steps = vec![
        finished(AGENTD, 100, (8403, 1)),
        stopped("make slow", 300),
        finished("make last", 0, (3, 0)),
    ];
    let sentence = report(OWN, steps).summary().sentence();
    assert!(
        sentence.contains(&format!(
            "Commands that finished: `{AGENTD}` {FIRST_RESULT}"
        )),
        "{sentence}"
    );
    assert!(!sentence.contains("Before the stop"), "{sentence}");
}

// ---- review of issue 1296 ------------------------------------------------------------------------------------------------------------------------

fn not_started(command: &str, why: &str) -> TestStep {
    TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        command,
        why,
        None,
    )
}

const NOT_STARTED_DEADLINE: &str = "the run's deadline came before it started";
const NOT_STARTED_STAGE: &str = "the report's overall time ran out before it started";

// Finding 3: a stopped report names every finished command, also one whose tests all passed.
#[test]
fn d1296fix_a_stopped_report_names_a_finished_command_whose_tests_all_passed() {
    let steps = vec![finished("make unit", 0, (12, 0)), stopped("make slow", 300)];
    assert_eq!(
        report(OWN, steps).summary().sentence(),
        "`make slow` timed out after 300 s; the commands that finished are listed in the report. Commands that finished: `make unit` ended with exit 0 and 12 of 12 passed."
    );
}

// Finding 3: a finished command that exited non-zero and whose counts were not read is named with its exit code, so the stop hides no red result.
#[test]
fn d1296fix_a_finished_command_that_exited_non_zero_without_counts_is_named() {
    let mut lint = finished("make lint", 1, (0, 0));
    lint.counts = None;
    lint.counts_from = None;
    let sentence = report(OWN, vec![lint, stopped("make slow", 300)])
        .summary()
        .sentence();
    assert!(
        sentence.ends_with("Commands that finished: `make lint` exited 1; counts not read."),
        "{sentence}"
    );
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
}

// Finding 3: within the bound, the first three finished commands are named and the others counted.
#[test]
fn d1296fix_the_finished_commands_past_the_bound_are_counted() {
    let mut steps: Vec<TestStep> = (1..=5)
        .map(|n| finished(&format!("make t{n}"), 0, (n, 0)))
        .collect();
    steps.push(stopped("make slow", 300));
    let sentence = report(OWN, steps).summary().sentence();
    assert!(sentence.contains("`make t1` ended with exit 0 and 1 of 1 passed; `make t2` ended with exit 0 and 2 of 2 passed; `make t3` ended with exit 0 and 3 of 3 passed; 2 more finished."), "{sentence}");
}

// Finding 5: a command stopped at its own limit, then the run's deadline came before the next command started. The stop keeps its own words, and
// the sentence adds the deadline, the commands that never started and the setting that would have let them start.
#[test]
fn d1296fix_an_own_limit_stop_then_the_deadline_names_both_and_the_commands_that_never_started() {
    let steps = vec![
        finished("make unit", 0, (12, 0)),
        stopped("make slow", 300),
        not_started("make last", NOT_STARTED_DEADLINE),
        not_started("make docs", NOT_STARTED_DEADLINE),
    ];
    let s = report(
        "the run's deadline ended the report before every command ran",
        steps,
    )
    .summary();
    let sentence = s.sentence();
    assert!(
        sentence.starts_with("`make slow` timed out after 300 s; the commands that finished are listed in the report. The run's deadline came before every command ran: `make last` and 1 more did not run. A longer run with `ham config set run.max_run_hours <hours>` gives them time to start."),
        "{sentence}"
    );
    assert!(
        s.details
            .iter()
            .any(|l| l == "`make last`: not run (the run's deadline came before it started)."),
        "{:?}",
        s.details
    );
    let note = s.limit_note().unwrap();
    assert!(
        note.starts_with("`make slow` was stopped at the limit of 300 s."),
        "{note}"
    );
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
}

// Finding 5, the stage's overall time: the sentence names the stage variable, never the run's longest time.
#[test]
fn d1296fix_an_own_limit_stop_then_the_stage_time_names_its_variable_and_the_command_that_never_started()
 {
    let steps = vec![
        stopped("make slow", 300),
        not_started("make last", NOT_STARTED_STAGE),
    ];
    let sentence = report(
        "the report time limit ended before every command ran",
        steps,
    )
    .summary()
    .sentence();
    assert!(
        sentence.starts_with("`make slow` timed out after 300 s; the commands that finished are listed in the report. The report's overall time ran out before every command ran: `make last` did not run. A stage turns that time on with the stage variable `AGENTD_REPORT_BUDGET_S`."),
        "{sentence}"
    );
    assert!(!sentence.contains("run.max_run_hours"), "{sentence}");
}

// Finding 5 in EVIDENCE.md: the note keeps the command's own limit and adds the rule that kept the later commands from starting.
#[test]
fn d1296fix_the_note_of_an_own_limit_stop_names_the_time_that_kept_later_commands_from_starting() {
    let deadline = report(
        "the run's deadline ended the report before every command ran",
        vec![
            stopped("make slow", 300),
            not_started("make last", NOT_STARTED_DEADLINE),
        ],
    )
    .summary()
    .limit_note()
    .unwrap();
    assert!(
        deadline.starts_with("`make slow` was stopped at the limit of 300 s."),
        "{deadline}"
    );
    assert!(
        deadline.contains("`run.max_run_hours`") && deadline.contains("`--max-run-hours`"),
        "{deadline}"
    );
    let stage = report(
        "the report time limit ended before every command ran",
        vec![
            stopped("make slow", 300),
            not_started("make last", NOT_STARTED_STAGE),
        ],
    )
    .summary()
    .limit_note()
    .unwrap();
    assert!(stage.contains("`AGENTD_REPORT_BUDGET_S`"), "{stage}");
    assert!(!stage.contains("run.max_run_hours"), "{stage}");
}

// ---- Issue 1296: a finished command with no exit code, and a list the details cut --------------------------------------------------

// A command that finished with no exit code (its process ended on a signal) is named among the finished commands, never left out.
#[test]
fn i1296_a_finished_command_with_no_exit_code_is_named() {
    let mut gone = finished("make gone", 0, (0, 0));
    gone.exit_code = None;
    gone.counts = None;
    gone.counts_from = None;
    let sentence = report(OWN, vec![gone, stopped("make slow", 300)])
        .summary()
        .sentence();
    assert!(
        sentence.ends_with("Commands that finished: `make gone` ended with no exit code."),
        "{sentence}"
    );
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
}

// When the details had no room for every line (they carry the line that counts the lines left out), the commands a list of the sentence names
// are not all of them: the list ends with "and more; see evidence/test-report.json". Each list is read from the details, so each is cut here.
#[test]
fn i1296_lists_read_from_cut_details_end_with_and_more_and_name_the_report_file() {
    let cut = "are not listed here; evidence/test-report.json";
    // Twenty finished commands before the stop: the details keep some of them.
    let mut steps: Vec<TestStep> = (1..=20)
        .map(|n| finished(&format!("make t{n}"), 0, (n, 0)))
        .collect();
    steps.push(stopped("make slow", 300));
    let s = report(OWN, steps).summary();
    assert!(s.details.iter().any(|l| l.contains(cut)), "{:?}", s.details);
    let sentence = s.sentence();
    assert!(
        sentence.ends_with("more finished and more; see evidence/test-report.json."),
        "the finished commands: {sentence}"
    );
    // Twenty commands the deadline kept from starting after a stop: the details keep some of them.
    let mut steps = vec![stopped("make slow", 300)];
    steps.extend((1..=20).map(|n| not_started(&format!("make late{n}"), NOT_STARTED_DEADLINE)));
    let s = report(
        "the run's deadline ended the report before every command ran",
        steps,
    )
    .summary();
    assert!(s.details.iter().any(|l| l.contains(cut)), "{:?}", s.details);
    let sentence = s.sentence();
    assert!(
        sentence.contains("did not run and more; see evidence/test-report.json."),
        "the commands kept from starting: {sentence}"
    );
}

// When the details were cut only among the commands kept from starting, every finished command is still in them: the list of the
// finished commands is whole and does not end with "and more", while the list of the commands kept from starting does.
#[test]
fn i1296_the_finished_list_says_and_more_only_when_finished_commands_were_cut() {
    let cut = "are not listed here; evidence/test-report.json";
    let mut steps = vec![
        finished("make t1", 0, (1, 0)),
        finished("make t2", 0, (2, 0)),
        stopped("make slow", 300),
    ];
    steps.extend((1..=20).map(|n| not_started(&format!("make late{n}"), NOT_STARTED_DEADLINE)));
    let s = report(
        "the run's deadline ended the report before every command ran",
        steps,
    )
    .summary();
    assert!(s.details.iter().any(|l| l.contains(cut)), "{:?}", s.details);
    for finished in ["make t1", "make t2"] {
        assert!(
            s.details
                .iter()
                .any(|l| l.starts_with(&format!("`{finished}`: exit 0"))),
            "{finished} is in the details: {:?}",
            s.details
        );
    }
    let sentence = s.sentence();
    assert!(
        sentence.contains("did not run and more; see evidence/test-report.json."),
        "the commands kept from starting were cut: {sentence}"
    );
    assert!(
        sentence.contains("Commands that finished: `make t1` ended with exit 0 and 1 of 1 passed; `make t2` ended with exit 0 and 2 of 2 passed."),
        "TRIGGER: the finished list is whole and ends without and more: {sentence}"
    );
}

// When the run's deadline stopped a command, that command is the last one that ran, and the details had room up to its line: every finished
// command stands before it and is kept, so the list of the finished commands is whole and does not end with "and more" (the cut fell among
// the commands the deadline kept from starting, none of whose lines is kept).
#[test]
fn i1296_the_finished_list_is_whole_when_the_stopped_line_is_kept() {
    let cut = "are not listed here; evidence/test-report.json";
    let mut steps: Vec<TestStep> = (1..=14)
        .map(|n| finished(&format!("make t{n}"), 0, (n, 0)))
        .collect();
    steps.push(stopped("make slow", 300));
    steps.extend((1..=5).map(|n| not_started(&format!("make late{n}"), NOT_STARTED_DEADLINE)));
    let s = report(DEADLINE, steps).summary();
    assert!(s.details.iter().any(|l| l.contains(cut)), "{:?}", s.details);
    assert!(
        s.details.iter().any(|l| l.starts_with("`make slow`: ")),
        "the line of the stopped command is kept: {:?}",
        s.details
    );
    assert!(
        !s.details.iter().any(|l| l.starts_with("`make late")),
        "no line of a command kept from starting is kept: {:?}",
        s.details
    );
    for n in 1..=14 {
        assert!(
            s.details
                .iter()
                .any(|l| l.starts_with(&format!("`make t{n}`: exit 0"))),
            "make t{n} is in the details: {:?}",
            s.details
        );
    }
    let sentence = s.sentence();
    assert!(
        sentence.contains("`make t3` ended with exit 0 and 3 of 3 passed; 11 more finished."),
        "the finished list is whole and ends without and more: {sentence}"
    );
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
}

// The same stop with a command too long for its line: the line keeps the command's start and the cut mark (issue 1085), and it still shows that
// the cut fell behind every finished command, so the finished list does not end with "and more".
#[test]
fn i1296_a_kept_stopped_line_whose_command_was_cut_still_ends_the_finished_list() {
    let slow = format!("make slow {}", "x".repeat(400));
    let mut steps: Vec<TestStep> = (1..=14)
        .map(|n| finished(&format!("make t{n}"), 0, (n, 0)))
        .collect();
    steps.push(stopped(&slow, 300));
    steps.extend((1..=5).map(|n| not_started(&format!("make late{n}"), NOT_STARTED_DEADLINE)));
    let s = report(DEADLINE, steps).summary();
    assert!(
        s.details
            .iter()
            .any(|l| l.starts_with("`make slow x") && l.contains("...`: timed out after ")),
        "the stopped command's line is kept with its command cut: {:?}",
        s.details
    );
    let sentence = s.sentence();
    assert!(
        sentence.contains("; 11 more finished."),
        "the finished list is whole and ends without and more: {sentence}"
    );
}

// A command stopped at its own limit leaves the next commands to run, so its kept line says nothing about where the cut fell: twenty finished
// commands after it are cut, and the finished list ends with "and more".
#[test]
fn i1296_a_kept_line_of_a_command_stopped_at_its_own_limit_does_not_end_the_finished_list() {
    let mut steps = vec![finished("make t0", 0, (1, 0)), stopped("make slow", 300)];
    steps.extend((1..=20).map(|n| finished(&format!("make t{n}"), 0, (n, 0))));
    let s = report(OWN, steps).summary();
    assert!(
        s.details
            .iter()
            .any(|l| l.starts_with("`make slow`: timed out after ")),
        "{:?}",
        s.details
    );
    let sentence = s.sentence();
    assert!(
        sentence.ends_with("more finished and more; see evidence/test-report.json."),
        "finished commands were cut: {sentence}"
    );
}
