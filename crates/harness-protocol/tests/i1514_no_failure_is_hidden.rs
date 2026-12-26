//! Issue 1514: no failure stands behind other words of the `Tests` line, and none is cut without a word. A failed command is named before one that
//! reached its own limit; a count of the others says how many of them failed; a list that is cut says how many it leaves out; a line about a
//! failed setup step or about a runner that counted no failed test says why the report is red; and a command that could not run in the clean
//! checkout is named behind every stop. The tests write the worker's reasons as text, as the worker writes them.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestReportSummary, TestStep,
    TestStepRole, banned_claim_word, command_in_a_need,
};

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const OWN: &str = "a command was stopped at the report time limit";
const UNDER_A_COMMAND: &str = "a command was stopped at the run's deadline";
const DEADLINE_BETWEEN: &str = "the run's deadline ended the report before every command ran";
const STAGE_BETWEEN: &str = "the report time limit ended before every command ran";
const DEADLINE_KEPT_OUT: &str = "the run's deadline came before it started";
const STAGE_KEPT_OUT: &str = "the report's overall time ran out before it started";
const FULL_DISK: &str = "skipped: the session ran out of disk in an earlier command";
const NO_RUNTIME: &str = "the session has no container runtime";
const NO_RESULT: &str = "`./mvnw verify` has no result: the session has no container runtime.";
const SLOW: &str =
    "`make slow` timed out after 300 s; the commands that finished are listed in the report.";
const A_FAILED: &str = "`make a` exited 1; the runner reported 0 passed, 1 failed for it.";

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

fn passed(command: &str) -> TestStep {
    test(command, 0, (1, 0))
}

fn failed(command: &str) -> TestStep {
    test(command, 1, (0, 1))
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

fn not_run_as(role: TestStepRole, command: &str, why: &str) -> TestStep {
    TestStep::not_run(role, TestCommandSource::TestCommandFile, command, why, None)
}

fn not_run(command: &str, why: &str) -> TestStep {
    not_run_as(TestStepRole::Test, command, why)
}

fn skipped(command: &str, setup: &str) -> TestStep {
    let why = format!("skipped: the setup step `{setup}` failed");
    not_run(command, &why)
}

fn no_runtime() -> TestStep {
    not_run("./mvnw verify", NO_RUNTIME)
}

fn summary(reason: Option<&str>, steps: Vec<TestStep>) -> TestReportSummary {
    let timed_out =
        steps.iter().any(|s| s.timed_out) || reason.is_some_and(|r| !r.starts_with("NOT RUN: "));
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

/// The sentence of a report of `steps`, which makes no claim and keeps the bounds of the details; every reader of the stored summary gives the
/// same words.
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

/// The sentence of the report the user's cancel stopped while the first of `behind` ran.
fn cancelled(done: Vec<TestStep>, behind: &[&str]) -> String {
    let finished = done.iter().filter(|s| !s.is_not_run()).count();
    let mut steps = done;
    for (i, command) in behind.iter().enumerate() {
        let why = match i {
            0 => "stopped by ham cancel",
            _ => "not started: the run was cancelled",
        };
        steps.push(not_run(command, why));
    }
    let reason = format!(
        "NOT RUN: ham cancel stopped the report: {finished} of {} commands had finished",
        steps.len()
    );
    sentence(Some(&reason), steps)
}

// ---- a failed command and one at its own limit -------------------------------------------------------------------------------------------

#[test]
fn i1514_p1_a_failed_command_is_named_before_one_at_its_own_limit() {
    let finished = "Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1.";
    for steps in [
        vec![failed("make a"), at_its_limit("make slow")],
        vec![at_its_limit("make slow"), failed("make a")],
    ] {
        assert_eq!(
            sentence(Some(OWN), steps),
            format!("`make a` failed in a clean checkout. {SLOW} {finished}")
        );
    }
    assert_eq!(
        cancelled(
            vec![failed("make a"), at_its_limit("make slow")],
            &["make c"]
        ),
        format!(
            "`make a` failed in a clean checkout. {SLOW} ham cancel stopped the report after 2 of 3 test commands had ended. {finished}"
        )
    );
}

#[test]
fn i1514_p1_the_other_failed_commands_are_counted_in_front_too() {
    let steps = vec![
        at_its_limit("make slow"),
        passed("make b"),
        failed("make c"),
        failed("make d"),
    ];
    assert_eq!(
        sentence(Some(OWN), steps),
        format!(
            "`make c` and 1 more failed in a clean checkout. {SLOW} Commands that finished: `make b` ended with exit 0 and 1 of 1 passed; `make c` exited 1 with 0 passed, 1 failed of 1; `make d` exited 1 with 0 passed, 1 failed of 1."
        )
    );
}

/// The stopped command was still building: its words are others, and the failure stands in front of them too.
#[test]
fn i1514_p1_a_failed_command_is_named_before_a_build_at_its_own_limit() {
    let mut build = at_its_limit("cargo test");
    build.output_tail = "   Compiling a v0.1.0\n".into();
    let line = sentence(Some(OWN), vec![failed("make a"), build]);
    assert!(
        line.starts_with(
            "`make a` failed in a clean checkout. `cargo test` was stopped at its limit of 300 s while it was still building"
        ),
        "{line}"
    );
}

/// A guard, green before the change too: the run's deadline stopped the command, no limit of its own, and the words of that stop stay in front.
#[test]
fn i1514_guard_a_stop_at_the_runs_deadline_keeps_its_line() {
    let steps = vec![failed("make a"), at_its_limit("make slow")];
    assert_eq!(
        sentence(Some(UNDER_A_COMMAND), steps),
        "`make slow` was stopped after 300 s, when the run's deadline came; the commands that finished are listed in the report. Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1."
    );
}

// ---- how many of the others that finished failed -----------------------------------------------------------------------------------------

/// The end of the line for the finished commands `codes`, in front of one that `reason` says was stopped.
fn finished_list(reason: &str, codes: &[i32]) -> String {
    let mut steps: Vec<TestStep> = codes
        .iter()
        .enumerate()
        .map(|(n, code)| test(&format!("make t{n}"), *code, (1, u32::from(*code != 0))))
        .collect();
    steps.push(at_its_limit("make slow"));
    let line = sentence(Some(reason), steps);
    let (_, list) = line.split_once("Commands that finished: ").unwrap();
    list.to_string()
}

#[test]
fn i1514_p2_the_count_of_the_others_that_finished_says_how_many_failed() {
    for reason in [OWN, UNDER_A_COMMAND] {
        for (codes, end) in [
            (&[1, 1, 1, 1, 0][..], "; 2 more finished, 1 of them failed."),
            (&[1, 1, 1, 1, 1][..], "; 2 more finished, 2 of them failed."),
            (&[1, 1, 1, 1][..], "; 1 more finished, and it failed."),
        ] {
            let list = finished_list(reason, codes);
            assert!(list.ends_with(end), "{codes:?}: {list}");
        }
    }
}

/// A failed command behind three that passed is named, not only counted.
#[test]
fn i1514_p2_a_failed_command_is_named_before_those_that_passed_when_the_list_is_cut() {
    let list = finished_list(UNDER_A_COMMAND, &[0, 0, 0, 1, 0]);
    assert!(
        list.starts_with("`make t3` exited 1 with 1 passed, 1 failed of 2; `make t0` ended"),
        "{list}"
    );
    assert!(list.ends_with("; 2 more finished."), "{list}");
}

/// The details have no room for every step: the failures among the steps they leave out are counted too.
#[test]
fn i1514_p2_the_failures_the_details_have_no_room_for_are_counted() {
    let mut steps: Vec<TestStep> = (0..30).map(|n| failed(&format!("make t{n}"))).collect();
    steps.push(at_its_limit("make slow"));
    let line = sentence(Some(OWN), steps);
    assert!(
        line.starts_with("`make t0` and 29 more failed in a clean checkout. "),
        "{line}"
    );
    assert!(
        line.ends_with(" and more, 27 of them failed; see evidence/test-report.json."),
        "{line}"
    );
}

// ---- a cut of the failures says so ------------------------------------------------------------------------------------------------------

/// `n` installs that failed, each with the command it stopped.
fn installs(n: usize) -> Vec<TestStep> {
    (0..n)
        .flat_map(|n| {
            let install = format!("make tools{n}");
            let stopped = skipped(&format!("make t{n}"), &install);
            [setup(&install, 1), stopped]
        })
        .collect()
}

#[test]
fn i1514_p3_the_failed_installs_past_the_bound_are_counted() {
    let mut done = vec![failed("make a")];
    done.extend(installs(20));
    let line = cancelled(done, &["make x"]);
    assert!(
        line.contains(
            " Setup `make tools6` failed too, so `make t6` did not run. Failed too: setup `make tools7` exited 1; setup `make tools8` exited 1; and 11 more. ham cancel stopped the report after 1 of 22 "
        ),
        "{line}"
    );
}

/// The line of the other failures was the first that the bound cut, so a second command at its limit was on no line.
#[test]
fn i1514_p3_a_second_command_at_its_limit_stays_beside_many_failed_installs() {
    let mut done = vec![at_its_limit("make slow"), at_its_limit("make slow2")];
    done.extend(installs(8));
    let line = cancelled(done, &["make x"]);
    assert!(
        line.contains(
            "Failed too: `make slow2` timed out after 300 s; setup `make tools7` exited 1. ham"
        ),
        "{line}"
    );
}

// ---- why the report is red ----------------------------------------------------------------------------------------------------------------

/// No command was left unrun behind the failed setup step, so nothing named it.
#[test]
fn i1514_p4_a_failed_setup_that_kept_no_command_from_running_is_named() {
    assert_eq!(
        sentence(
            None,
            vec![failed("make a"), setup("npm ci", 1), passed("make b")]
        ),
        format!(
            "1 of 2 test commands failed in a clean checkout. {A_FAILED} Failed too: setup `npm ci` exited 1."
        )
    );
    assert_eq!(
        sentence(
            Some(OWN),
            vec![setup("npm ci", 1), at_its_limit("make slow")]
        ),
        format!("Setup `npm ci` failed in a clean checkout. {SLOW}")
    );
    assert_eq!(
        sentence(
            None,
            vec![setup("npm ci", 1), setup("make tools", 2), passed("make b")]
        ),
        "Setup `npm ci` exited 1 in a clean checkout, so the test commands ran without it; the runner reported 1 passed, 0 failed. Failed too: setup `make tools` exited 2."
    );
}

/// The setup step failed and a test command that ran without it failed too: the command is named, not only its counts.
#[test]
fn i1514_p4_a_failed_command_behind_a_failed_setup_is_named() {
    assert_eq!(
        sentence(None, vec![setup("npm ci", 1), test("make a", 3, (30, 0))]),
        "Setup `npm ci` exited 1 in a clean checkout, so the test commands ran without it; the runner reported 30 passed, 0 failed. Failed too: `make a` exited 3."
    );
}

/// A setup step that could not run at all is no failure of its own, and it is not left out.
#[test]
fn i1514_p4_a_setup_that_could_not_run_is_named_behind_a_failure() {
    let compose = not_run_as(TestStepRole::Setup, "docker compose up -d", NO_RUNTIME);
    assert_eq!(
        sentence(None, vec![failed("make a"), compose, passed("make b")]),
        format!(
            "1 of 2 test commands failed in a clean checkout. {A_FAILED} Setup `docker compose up -d` has no result: {NO_RUNTIME}; 2 of 2 test commands had ended."
        )
    );
}

#[test]
fn i1514_p4_a_runner_that_counted_no_failed_test_does_not_hide_the_exit_code() {
    const WHY: &str = "so its exit code alone makes it a failure";
    let red = || test("make a", 1, (30, 0));
    assert_eq!(
        sentence(None, vec![red()]),
        format!(
            "`make a` exited 1 in a clean checkout; the runner reported 30 passed, 0 failed, {WHY}."
        )
    );
    assert_eq!(
        sentence(None, vec![red(), passed("make b")]),
        format!(
            "1 of 2 test commands failed in a clean checkout. `make a` exited 1; the runner reported 30 passed, 0 failed for it, {WHY}."
        )
    );
    assert_eq!(
        sentence(Some(OWN), vec![red(), at_its_limit("make slow")]),
        format!(
            "`make a` failed in a clean checkout. {SLOW} Commands that finished: `make a` exited 1 with 30 passed, 0 failed of 30, {WHY}."
        )
    );
    let mut needs = red();
    needs.output_tail = "NEEDS: postgres on 127.0.0.1:5432: connection refused\n".into();
    let line = sentence(None, vec![needs]);
    assert!(
        line.ends_with(&format!(
            " was not available; the runner reported 30 passed, 0 failed, {WHY}."
        )),
        "{line}"
    );
}

// ---- what the reading of every sentence found ---------------------------------------------------------------------------------------------

/// Every command ran and two reached their limit: the second was on no line.
#[test]
fn i1514_p6_a_second_command_at_its_limit_is_named_when_every_command_ran() {
    let steps = vec![at_its_limit("make slow"), at_its_limit("make slow2")];
    assert_eq!(
        sentence(Some(OWN), steps),
        format!("{SLOW} Failed too: `make slow2` timed out after 300 s.")
    );
}

/// No test command ran, and one of them could not run for a reason of its own: the install is not the cause of all.
#[test]
fn i1514_p6_a_command_that_could_not_run_is_named_beside_an_install_that_stopped_the_others() {
    let steps = vec![
        setup("npm ci", 1),
        skipped("npm test", "npm ci"),
        no_runtime(),
    ];
    assert_eq!(
        sentence(None, steps),
        format!(
            "Setup `npm ci` exited 1 in a clean checkout, so `npm test` did not run. `./mvnw verify` has no result: {NO_RUNTIME}; 0 of 2 test commands had ended."
        )
    );
}

/// The sentence of a failed install names one more install that stopped commands: the third is named too.
#[test]
fn i1514_p6_a_third_failed_install_is_named() {
    assert_eq!(
        sentence(None, installs(3)),
        "Setup `make tools0` exited 1 in a clean checkout, so `make t0` did not run; setup `make tools1` failed too, so `make t1` did not run. Failed too: setup `make tools2` exited 1."
    );
}

/// A reason that is cut ends with the mark of a cut.
#[test]
fn i1514_p6_a_reason_that_is_cut_says_so() {
    let long = format!("could not run: {}", "y".repeat(400));
    let line = sentence(None, vec![not_run("make a", &long)]);
    assert!(
        line.starts_with("NOT RUN: `make a` (could not run: yyy"),
        "{line}"
    );
    assert!(line.ends_with("yyy...)."), "{line}");
    let steps = vec![
        passed("make a"),
        not_run("make b", &long),
        not_run("make c", DEADLINE_KEPT_OUT),
    ];
    let line = sentence(Some(DEADLINE_BETWEEN), steps);
    assert!(
        line.contains(" `make b` has no result: could not run: yyy")
            && line.contains("yyy...; 1 of 3 test commands had ended. Commands"),
        "{line}"
    );
}

/// The name of an install is cut in the reason of the command it stopped: the line marks the cut, and a name of just that length has no mark.
#[test]
fn i1514_p6_the_name_of_an_install_that_is_cut_says_so() {
    let stopped = |setup: &str| skipped("npm test", &setup[..120]);
    let (long, just) = ("x".repeat(121), "x".repeat(120));
    for (install, shown) in [(&long, format!("{just}...")), (&just, just.clone())] {
        let steps = vec![failed("make a"), setup(install, 1), stopped(install)];
        let line = sentence(None, steps);
        assert!(
            line.contains(&format!(
                " Setup `{shown}` failed too, so `npm test` did not run; 1 of 2 "
            )),
            "{line}"
        );
        let mut steps = installs(1);
        steps.extend([setup(install, 1), stopped(install)]);
        let line = sentence(None, steps);
        assert!(
            line.ends_with(&format!(
                "; setup `{shown}` failed too, so `npm test` did not run."
            )),
            "{line}"
        );
        // The first install that failed is known again by its cut name.
        let steps = vec![setup(install, 1), stopped(install)];
        assert_eq!(
            cancelled(steps, &["make x"]),
            format!(
                "Setup `{install}` exited 1 in a clean checkout, so `npm test` did not run. ham cancel stopped the report before any of the 2 test commands had ended."
            )
        );
    }
}

// ---- a command that could not run here, behind every stop ---------------------------------------------------------------------------------

#[test]
fn i1514_m1_a_command_that_could_not_run_is_named_behind_every_stop() {
    let steps = |last: TestStep| vec![failed("make a"), no_runtime(), last];
    let lead = format!("1 of 3 test commands failed in a clean checkout. {A_FAILED}");
    assert_eq!(
        cancelled(vec![failed("make a"), no_runtime()], &["make c"]),
        format!(
            "{lead} ham cancel stopped the report after 1 of 3 test commands had ended. {NO_RESULT}"
        )
    );
    for (reason, last, stop) in [
        (
            Some(DEADLINE_BETWEEN),
            not_run("make c", DEADLINE_KEPT_OUT),
            "The run's deadline ended the report",
        ),
        (
            Some(STAGE_BETWEEN),
            not_run("make c", STAGE_KEPT_OUT),
            "The report's overall time limit ended the report",
        ),
        (
            None,
            not_run("make c", FULL_DISK),
            "A full disk stopped the report",
        ),
        (
            None,
            not_run("make c", "the report's time ended before it started"),
            "The report's time limit ended the report",
        ),
    ] {
        assert_eq!(
            sentence(reason, steps(last)),
            format!("{lead} {stop} after 1 of 3 test commands had ended. {NO_RESULT}")
        );
    }
    let mut install = vec![failed("make a"), no_runtime()];
    install.extend([setup("npm ci", 1), skipped("npm test", "npm ci")]);
    assert_eq!(
        sentence(None, install),
        format!(
            "{lead} Setup `npm ci` failed too, so `npm test` did not run; 1 of 3 test commands had ended. {NO_RESULT}"
        )
    );
    assert_eq!(
        sentence(
            None,
            steps(not_run("pytest", "stopped at its time limit of 2 s"))
        ),
        format!(
            "{lead} `pytest` was stopped at its time limit of 2 s; 1 of 3 test commands had ended. {NO_RESULT}"
        )
    );
}

/// Its place does not matter, and a command that no session gave a result keeps its place in front of the stop.
#[test]
fn i1514_m1_the_two_kinds_of_commands_without_a_result_keep_their_places() {
    let lost = "its result in session 1 could not be read";
    let done = vec![no_runtime(), failed("make a"), not_run("make b", lost)];
    assert_eq!(
        cancelled(done, &["make c"]),
        format!(
            "1 of 4 test commands failed in a clean checkout. {A_FAILED} `make b` has no result: {lost}. ham cancel stopped the report after 1 of 4 test commands had ended. {NO_RESULT}"
        )
    );
}

/// The time ran out under the last command: the command is named, and the line counts every command.
#[test]
fn i1514_m1_a_command_that_could_not_run_is_named_when_a_time_stopped_the_last_command() {
    assert_eq!(
        sentence(
            Some(UNDER_A_COMMAND),
            vec![failed("make a"), no_runtime(), at_its_limit("make slow")]
        ),
        format!(
            "`make slow` was stopped after 300 s, when the run's deadline came; the commands that finished are listed in the report. `./mvnw verify` has no result: {NO_RUNTIME}; 1 of 3 test commands had ended. Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1."
        )
    );
}

/// More causes than the line names: the cut says how many more.
#[test]
fn i1514_m1_more_causes_than_the_line_names_say_and_n_more() {
    let mut done = vec![failed("make a"), no_runtime()];
    for tool in ["cargo", "go", "npm"] {
        done.push(not_run(
            &format!("{tool} test"),
            &format!("{tool} is not installed here"),
        ));
    }
    done.push(not_run("npm run e2e", "npm is not installed here"));
    let line = cancelled(done, &["make c"]);
    assert!(
        line.ends_with(&format!(
            " ham cancel stopped the report after 1 of 7 test commands had ended. {NO_RESULT} `cargo test` has no result: cargo is not installed here; and 3 more have no result."
        )),
        "{line}"
    );
}

/// Nothing had failed before the stop: the command is named behind it too, also in a report longer than its details.
#[test]
fn i1514_m1_a_command_that_could_not_run_is_named_behind_a_stop_without_a_failure() {
    assert_eq!(
        cancelled(vec![no_runtime(), passed("make a")], &["make b"]),
        format!(
            "NOT RUN: ham cancel stopped the report: 1 of 3 commands had finished. {NO_RESULT}"
        )
    );
    let mut long: Vec<TestStep> = (0..20).map(|n| passed(&format!("make t{n}"))).collect();
    long.push(no_runtime());
    let line = cancelled(long, &["make b"]);
    assert!(
        line.contains("20 of 22 commands had finished. `./mvnw verify` has no result: "),
        "{line}"
    );
}

/// Every kind of line at once: the details keep their bound, and the stop, the count and the cut of the failures stay.
#[test]
fn i1514_m1_every_kind_of_line_at_once_keeps_the_bound_of_the_details() {
    let figures = "0 of 8000 MiB and 400000 of 500000 inodes free on the report's volume";
    let mut done = vec![failed("make a")];
    done.extend((0..4).map(|n| {
        let why = format!("its result in session {n} could not be read");
        not_run(&format!("make r{n}"), &why)
    }));
    done.extend((0..4).map(|n| {
        let why = format!("tool{n} is not installed here");
        not_run(&format!("tool{n} test"), &why)
    }));
    done.extend((0..4).map(|n| {
        not_run(
            &format!("make d{n}"),
            &format!("ran out of disk ({figures})"),
        )
    }));
    done.extend(installs(12));
    let line = cancelled(done, &["make x"]);
    assert!(line.contains("Failed too: setup `"), "{line}");
    assert!(line.contains("; and 2 more have no result."), "{line}");
    assert!(
        line.contains(" ham cancel stopped the report after 1 of 26 test commands had ended."),
        "{line}"
    );
}

// ---- the review of the change ----------------------------------------------------------------------------------------------------------------

/// A command that could not run as written says least and is not the one named, but it has no result either: it is counted.
#[test]
fn i1514_r_a_command_that_could_not_run_as_written_is_counted_behind_another() {
    let written = "could not run as written: the clean checkout has no file or directory `tests/x`";
    let steps = vec![
        passed("make a"),
        not_run("pytest -q tests/x", written),
        no_runtime(),
    ];
    assert_eq!(
        sentence(None, steps),
        format!("NOT RUN: `./mvnw verify` ({NO_RUNTIME}), and 1 more.")
    );
}

/// Nothing failed, a time ended the report and it lists no command that time kept out: the command that could not run here is named.
#[test]
fn i1514_r_a_command_that_could_not_run_is_named_behind_a_time_without_a_failure() {
    let steps = |n: usize| {
        let mut steps: Vec<TestStep> = (0..n).map(|n| passed(&format!("make t{n}"))).collect();
        steps.push(no_runtime());
        steps
    };
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), steps(1)),
        format!(
            "The run's deadline came before every command ran; the commands that finished are listed in the report. {NO_RESULT} Commands that finished: `make t0` ended with exit 0 and 1 of 1 passed."
        )
    );
    let long = sentence(Some(DEADLINE_BETWEEN), steps(20));
    assert!(
        long.contains("`./mvnw verify` has no result: the session has no container runtime"),
        "{long}"
    );
}

/// A command in front of the failure: a sentence that counts the commands because of another one names it too.
#[test]
fn i1514_r_a_command_in_front_of_the_failure_is_named_when_the_line_counts() {
    let tool = not_run("cargo test", "cargo is not installed here");
    let count = "1 of 3 test commands";
    assert_eq!(
        sentence(None, vec![no_runtime(), failed("make a"), tool]),
        format!(
            "{count} failed in a clean checkout. {A_FAILED} {NO_RESULT} `cargo test` has no result: cargo is not installed here; {count} had ended."
        )
    );
}

/// The words of a failed install name a second one only when the report's reason is about an install: here it is about the disk.
#[test]
fn i1514_r_a_second_failed_install_is_named_beside_a_command_the_disk_kept_from_a_result() {
    let full = "ran out of disk (0 of 8000 MiB free on the report's volume)";
    let mut steps = vec![setup("npm ci", 1), not_run("make b", full)];
    steps.extend(installs(1));
    let line = sentence(None, steps);
    assert!(
        line.contains("Failed too: setup `make tools0` exited 1."),
        "{line}"
    );
    assert!(
        line.contains("NOT RUN: `make b` (ran out of disk"),
        "{line}"
    );
}

/// An older record lists no command the deadline kept out: the commands a failed install stopped are named all the same.
#[test]
fn i1514_r_a_deadline_without_its_commands_keeps_what_a_failed_install_stopped() {
    let steps = vec![
        setup("npm ci", 1),
        skipped("npm test", "npm ci"),
        passed("make b"),
    ];
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), steps),
        "The run's deadline came before every command ran; the commands that finished are listed in the report. Setup `npm ci` failed, so `npm test` did not run. Commands that finished: `make b` ended with exit 0 and 1 of 1 passed."
    );
}

/// The name of a need quotes another command by its start, and the sentence shows that name: a command that is cut there ends with the mark.
#[test]
fn i1514_r_a_command_that_a_need_names_by_its_start_is_marked() {
    let long = format!("make {}", "x".repeat(200));
    let shown = command_in_a_need(&long);
    assert_eq!(shown, format!("make {}...", "x".repeat(72)));
    let just = "y".repeat(80);
    assert_eq!(command_in_a_need(&just), just);
    assert_eq!(command_in_a_need("sh -c 'a: `b`'"), "sh -c 'a:'b''");
}

// ---- the second message about issue 1514 ---------------------------------------------------------------------------------------------------

/// The command that could not run stands in front of the only command that ran, which failed: it is named, and the count is the plan's.
#[test]
fn i1514_p8_a_command_that_could_not_run_is_named_in_front_of_the_only_failure() {
    let written = "could not run as written: the clean checkout has no file or directory `tests/x`";
    for (command, why) in [
        ("./mvnw verify", NO_RUNTIME),
        ("pytest -q tests/x", written),
    ] {
        assert_eq!(
            sentence(None, vec![not_run(command, why), failed("make a")]),
            format!(
                "1 of 2 test commands failed in a clean checkout. {A_FAILED} `{command}` has no result: {why}; 1 of 2 test commands had ended."
            )
        );
    }
}

/// The time ran out under the last command: every command of the plan is listed, so the line counts them.
#[test]
fn i1514_p8_a_command_that_could_not_run_is_counted_when_a_time_stopped_the_last_command() {
    for (reason, when) in [
        (UNDER_A_COMMAND, "when the run's deadline came"),
        (
            "a command was stopped when the report's overall time ran out",
            "when the report's overall time ran out",
        ),
    ] {
        let stopped = format!(
            "`make slow` was stopped after 300 s, {when}; the commands that finished are listed in the report."
        );
        assert_eq!(
            sentence(Some(reason), vec![no_runtime(), at_its_limit("make slow")]),
            format!(
                "{stopped} `./mvnw verify` has no result: {NO_RUNTIME}; 0 of 2 test commands had ended."
            )
        );
    }
}

/// A record stored without its outputs holds no reason of a step, so whether the time kept that command out is not known, nor the plan's size.
#[test]
fn i1514_p10_a_record_without_its_outputs_gets_no_count_behind_a_time() {
    for (reason, start) in [
        (
            DEADLINE_BETWEEN,
            "The run's deadline came before every command ran",
        ),
        (
            STAGE_BETWEEN,
            "The report's time ran out before every command ran",
        ),
    ] {
        let mut steps = vec![failed("make a"), no_runtime(), passed("make b")];
        for s in &mut steps {
            s.output_tail.clear();
        }
        assert_eq!(
            sentence(Some(reason), steps),
            format!(
                "{start}; the commands that finished are listed in the report. `./mvnw verify` has no result: the report does not hold the reason. Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1; `make b` ended with exit 0 and 1 of 1 passed."
            )
        );
    }
}

/// Nothing failed and the deadline kept a command from starting: the plan is listed, so the command that could not run is counted with it.
#[test]
fn i1514_p8_a_command_that_could_not_run_is_counted_when_nothing_failed_before_the_deadline() {
    let steps = vec![
        passed("make a"),
        no_runtime(),
        not_run("make c", DEADLINE_KEPT_OUT),
    ];
    assert_eq!(
        sentence(Some(DEADLINE_BETWEEN), steps),
        format!(
            "The run's deadline came before every command ran: `make c` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start. `./mvnw verify` has no result: {NO_RUNTIME}; 1 of 3 test commands had ended. Commands that finished: `make a` ended with exit 0 and 1 of 1 passed."
        )
    );
    // A plan longer than the details: the command and the count stay.
    let mut long: Vec<TestStep> = (0..20).map(|n| passed(&format!("make t{n}"))).collect();
    long.extend([no_runtime(), not_run("make c", DEADLINE_KEPT_OUT)]);
    let line = sentence(Some(DEADLINE_BETWEEN), long);
    assert!(line.contains("`./mvnw verify` has no result: "), "{line}");
    assert!(line.contains("20 of 22 test commands had ended"), "{line}");
}

/// The lines about the disk are the ones that push steps out of the details: the number of the failed commands is still the whole one.
#[test]
fn i1514_r_the_failures_are_counted_when_the_lines_of_the_disk_cut_the_details() {
    let full = |n: usize| {
        let why = "ran out of disk (0 of 8000 MiB free on the report's volume)";
        not_run(&format!("make d{n}"), why)
    };
    let mut steps: Vec<TestStep> = (0..3).map(full).collect();
    steps.extend((0..11).map(|n| failed(&format!("make t{n}"))));
    steps.push(at_its_limit("make slow"));
    let line = sentence(Some(UNDER_A_COMMAND), steps);
    assert!(line.contains("8 of them failed"), "{line}");
}

/// Nothing failed before the deadline: each cause is named, not only the first, a setup step too, and a report longer than its details loses none.
#[test]
fn i1514_r_every_cause_is_named_when_nothing_failed_before_the_deadline() {
    const LONG: &str = "longer than a whole session can give: 27705 s given, its limit is 27900 s";
    const LATE: &str = "The run's deadline came before every command ran: `make c` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start.";
    let late = || not_run("make c", DEADLINE_KEPT_OUT);
    let finished = "Commands that finished: `make a` ended with exit 0 and 1 of 1 passed.";
    assert_eq!(
        sentence(
            Some(DEADLINE_BETWEEN),
            vec![
                passed("make a"),
                no_runtime(),
                not_run("make b", LONG),
                late()
            ]
        ),
        format!(
            "{LATE} `make b` has no result: {LONG}. `./mvnw verify` has no result: {NO_RUNTIME}; 1 of 4 test commands had ended. {finished}"
        )
    );
    let compose = not_run_as(TestStepRole::Setup, "docker compose up -d", NO_RUNTIME);
    assert_eq!(
        sentence(
            Some(DEADLINE_BETWEEN),
            vec![compose, passed("make a"), late()]
        ),
        format!(
            "{LATE} Setup `docker compose up -d` has no result: {NO_RUNTIME}; 1 of 2 test commands had ended. {finished}"
        )
    );
    let mut long: Vec<TestStep> = (0..20).map(|n| passed(&format!("make t{n}"))).collect();
    for tool in ["cargo", "go", "npm"] {
        let why = format!("{tool} is not installed here");
        long.push(not_run(&format!("{tool} test"), &why));
    }
    long.push(late());
    let line = sentence(Some(DEADLINE_BETWEEN), long);
    assert!(
        line.contains("`cargo test` has no result: cargo is not installed here. `go test` has no result: go is not installed here; and 1 more has no result; 20 of 24 test commands had ended."),
        "{line}"
    );
}
