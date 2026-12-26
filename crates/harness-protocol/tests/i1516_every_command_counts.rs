//! Issue 1516: the `Tests` line names or counts every command of the plan. Three rare reports left one out or gave a count that could be too low:
//! a guessed `cargo test` stopped while it was still building beside a command that could not run, the same command in front of the only failure,
//! and a report whose worker did not list the commands behind the one a time stopped (`ham`'s and run-session's tests of the issue hold that one).
//! The last test asks of made-up reports of every kind that no command is left out.
//! The tests write the worker's reasons as text, as the worker writes them.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestReportSummary, TestStep,
    TestStepRole, guess_still_building_reason, skipped_for_setup_reason,
};
use proptest::prelude::*;

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const OWN: &str = "a command was stopped at the report time limit";
const UNDER_DEADLINE: &str = "a command was stopped at the run's deadline";
const UNDER_STAGE: &str = "a command was stopped when the report's overall time ran out";
const DEADLINE_BETWEEN: &str = "the run's deadline ended the report before every command ran";
const STAGE_BETWEEN: &str = "the report time limit ended before every command ran";
const DEADLINE_KEPT_OUT: &str = "the run's deadline came before it started";
const STAGE_KEPT_OUT: &str = "the report's overall time ran out before it started";
const DISK_KEPT_OUT: &str = "skipped: the session ran out of disk in an earlier command";
const NO_TIME: &str = "the report's time ended before it started";
const FULL: &str = "ran out of disk (0 of 8000 MiB free on the report's volume)";
const NO_RUNTIME: &str = "the session has no container runtime";
const LONG: &str = "longer than a whole session can give: 27705 s given, its limit is 27900 s";
const UNREAD: &str = "could not read the command";
const LATE: &str = "The run's deadline came before every command ran: `make c` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start.";
const BUILDING: &str = "`cargo test` was stopped after 300 s while it was still building";
const A_FAILED: &str = "`make a` exited 1; the runner reported 0 passed, 1 failed for it.";

fn step(role: TestStepRole, command: &str, exit_code: Option<i32>, timed_out: bool) -> TestStep {
    let counts = (role == TestStepRole::Test && !timed_out).then(|| TestCounts {
        passed: u32::from(exit_code == Some(0)),
        failed: u32::from(exit_code != Some(0)),
        skipped: 0,
    });
    TestStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        exit_code,
        timed_out,
        duration_ms: 900,
        limit_s: Some(300),
        counts_from: counts.map(|_| "pytest".to_string()),
        counts,
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn passed(command: &str) -> TestStep {
    step(TestStepRole::Test, command, Some(0), false)
}

fn failed(command: &str) -> TestStep {
    step(TestStepRole::Test, command, Some(1), false)
}

fn stopped(command: &str) -> TestStep {
    step(TestStepRole::Test, command, None, true)
}

fn not_run_as(role: TestStepRole, command: &str, why: &str) -> TestStep {
    TestStep::not_run(role, TestCommandSource::TestCommandFile, command, why, None)
}

fn not_run(command: &str, why: &str) -> TestStep {
    not_run_as(TestStepRole::Test, command, why)
}

fn guess() -> TestStep {
    not_run("cargo test", &guess_still_building_reason(300))
}

fn no_runtime() -> TestStep {
    not_run("./mvnw verify", NO_RUNTIME)
}

fn report(reason: Option<&str>, steps: Vec<TestStep>) -> TestReport {
    let by_time = reason.is_some_and(|r| !r.starts_with("NOT RUN: "));
    let r = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: if by_time || steps.iter().any(|s| s.timed_out) {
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
    r
}

/// The sentence of a report of `steps`; the stored summary gives the same words.
fn sentence(reason: Option<&str>, steps: Vec<TestStep>) -> String {
    let s = report(reason, steps).summary();
    assert!(s.details.len() <= 16, "{s:?}");
    assert!(s.details.iter().all(|l| l.chars().count() <= 300), "{s:?}");
    let stored: TestReportSummary =
        serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(stored.sentence(), s.sentence());
    s.sentence()
}

// ---- a guess that was still building, beside a command that could not run -----------------------------------------------------------------

#[test]
fn i1516_p1_a_guess_that_was_still_building_is_named_when_nothing_failed_before_the_deadline() {
    let late = || not_run("make c", DEADLINE_KEPT_OUT);
    assert_eq!(
        sentence(
            Some(DEADLINE_BETWEEN),
            vec![passed("make a"), guess(), no_runtime(), late()]
        ),
        format!(
            "{LATE} {BUILDING}. `./mvnw verify` has no result: {NO_RUNTIME}; 1 of 4 test commands had ended. Commands that finished: `make a` ended with exit 0 and 1 of 1 passed."
        )
    );
    // Commands that an install the report could not read kept from running are named there too.
    let install = not_run_as(TestStepRole::Setup, "npm ci", UNREAD);
    let skipped = not_run("npm test", &skipped_for_setup_reason("npm ci", false));
    let line = sentence(
        Some(DEADLINE_BETWEEN),
        vec![passed("make a"), install, skipped, no_runtime(), late()],
    );
    assert!(
        line.contains("Setup `npm ci` could not be read, so `npm test` did not run."),
        "{line}"
    );
    // More of them than the line names are counted.
    let mut steps: Vec<TestStep> = (0..5)
        .map(|n| {
            not_run(
                &format!("cargo test -p p{n}"),
                &guess_still_building_reason(300),
            )
        })
        .collect();
    steps.extend([no_runtime(), late()]);
    let line = sentence(Some(DEADLINE_BETWEEN), steps);
    assert!(
        line.contains("`cargo test -p p1` was stopped after 300 s while it was still building. 3 more commands have no result; "),
        "{line}"
    );
    assert!(line.contains("; 0 of 7 test commands had ended."), "{line}");
}

// ---- the same command in front of the only failure ----------------------------------------------------------------------------------------

#[test]
fn i1516_p2_a_guess_that_was_still_building_is_named_in_front_of_the_only_failure() {
    assert_eq!(
        sentence(None, vec![guess(), failed("make a")]),
        format!(
            "1 of 2 test commands failed in a clean checkout. {A_FAILED} {BUILDING}; 1 of 2 test commands had ended."
        )
    );
    // In front of a command that reached its own limit, and of one that the deadline stopped.
    assert_eq!(
        sentence(Some(OWN), vec![guess(), stopped("make slow")]),
        format!(
            "`make slow` timed out after 300 s; the commands that finished are listed in the report. {BUILDING}; 1 of 2 test commands had ended."
        )
    );
    assert_eq!(
        sentence(Some(UNDER_DEADLINE), vec![guess(), stopped("make slow")]),
        format!(
            "`make slow` was stopped after 300 s, when the run's deadline came; the commands that finished are listed in the report. {BUILDING}; 0 of 2 test commands had ended."
        )
    );
}

/// The same for a command that an install the report could not read kept from running.
#[test]
fn i1516_p2_a_command_of_an_unread_install_is_named_in_front_of_the_only_failure() {
    let install = not_run_as(TestStepRole::Setup, "npm ci", UNREAD);
    let skipped = not_run("npm test", &skipped_for_setup_reason("npm ci", false));
    assert_eq!(
        sentence(None, vec![install, skipped, failed("make a")]),
        format!(
            "1 of 2 test commands failed in a clean checkout. {A_FAILED} Setup `npm ci` could not be read, so `npm test` did not run; 1 of 2 test commands had ended."
        )
    );
}

/// A guard, green before the change too: behind the failure the same command had its words already, and they stay.
#[test]
fn i1516_guard_a_guess_behind_the_failure_keeps_its_line() {
    assert_eq!(
        sentence(None, vec![failed("make a"), guess()]),
        format!(
            "1 of 2 test commands failed in a clean checkout. {A_FAILED} {BUILDING}; 1 of 2 test commands had ended."
        )
    );
    assert_eq!(
        sentence(
            Some(UNDER_DEADLINE),
            vec![failed("make a"), guess(), stopped("make slow")]
        ),
        format!(
            "`make slow` was stopped after 300 s, when the run's deadline came; the commands that finished are listed in the report. {BUILDING}. Commands that finished: `make a` exited 1 with 0 passed, 1 failed of 1."
        )
    );
}

// ---- after the user's cancel, with nothing that failed ------------------------------------------------------------------------------------

/// The sentence of a report that the cancel stopped while `make c` ran, behind `done`.
fn cancelled(done: Vec<TestStep>) -> String {
    let mut steps = done;
    let finished = steps.iter().filter(|s| !s.is_not_run()).count();
    steps.push(not_run("make c", "stopped by ham cancel"));
    let reason = format!(
        "NOT RUN: ham cancel stopped the report: {finished} of {} commands had finished",
        steps.len()
    );
    sentence(Some(&reason), steps)
}

#[test]
fn i1516_a_guess_that_was_still_building_is_named_after_a_cancel() {
    assert_eq!(
        cancelled(vec![passed("make a"), guess(), no_runtime()]),
        format!(
            "NOT RUN: ham cancel stopped the report: 1 of 4 commands had finished. {BUILDING}. `./mvnw verify` has no result: {NO_RUNTIME}."
        )
    );
    // With no other command beside it, and one that the report chose itself.
    assert_eq!(
        cancelled(vec![
            guess(),
            not_run("make chosen", "stopped at its time limit of 300 s")
        ]),
        format!(
            "NOT RUN: ham cancel stopped the report: 0 of 3 commands had finished. {BUILDING}. `make chosen` was stopped at its time limit of 300 s."
        )
    );
    // More of them than the line names are counted.
    let many = (0..4).map(|n| {
        let why = guess_still_building_reason(300);
        not_run(&format!("cargo test -p p{n}"), &why)
    });
    let line = cancelled(many.collect());
    assert!(
        line.ends_with("`cargo test -p p1` was stopped after 300 s while it was still building. 2 more commands have no result; evidence/test-report.json lists every step."),
        "{line}"
    );
}

/// The same for a command that an install the report could not read kept from running.
#[test]
fn i1516_a_command_of_an_unread_install_is_named_after_a_cancel() {
    let install = not_run_as(TestStepRole::Setup, "npm ci", UNREAD);
    let skipped = not_run("npm test", &skipped_for_setup_reason("npm ci", false));
    assert_eq!(
        cancelled(vec![install, skipped, passed("make a")]),
        "NOT RUN: ham cancel stopped the report: 1 of 4 commands had finished. Setup `npm ci` could not be read, so `npm test` did not run."
    );
}

/// An install that never started, or that a full disk kept from a result, is the only one that failed: nothing failed before it.
#[test]
fn i1516_an_install_with_no_other_failure_is_not_said_to_have_failed_too() {
    for why in [
        "the command could not be started: No such file or directory",
        FULL,
    ] {
        let steps = || {
            let install = not_run_as(TestStepRole::Setup, "npm ci", why);
            let skipped = not_run("npm test", &skipped_for_setup_reason("npm ci", true));
            vec![install, skipped, passed("make a")]
        };
        let late = vec![no_runtime(), not_run("make c", DEADLINE_KEPT_OUT)];
        for line in [
            cancelled(steps()),
            sentence(Some(DEADLINE_BETWEEN), [steps(), late].concat()),
        ] {
            assert!(
                line.contains(" Setup `npm ci` failed, so `npm test` did not run."),
                "{line}"
            );
        }
    }
}

// ---- installs that stopped commands -------------------------------------------------------------------------------------------------------

/// An install with the `n` commands it kept from running: it failed, or it could not be read.
fn install(command: &str, failed: bool, n: usize) -> Vec<TestStep> {
    use TestStepRole::Setup;
    let first = match failed {
        true => step(Setup, command, Some(1), false),
        false => not_run_as(Setup, command, UNREAD),
    };
    let why = skipped_for_setup_reason(command, failed);
    let skipped = (0..n).map(|n| not_run(&format!("{command} t{n}"), &why));
    std::iter::once(first).chain(skipped).collect()
}

/// The line of an install that has no room counts every command the install stopped.
#[test]
fn i1516_an_install_line_without_room_counts_the_commands_it_stopped() {
    let many = |last: Vec<Vec<TestStep>>| -> Vec<TestStep> {
        let mut steps = vec![failed("make a")];
        steps.extend((0..7).flat_map(|n| install(&format!("make tools{n}"), true, 1)));
        steps.extend(last.into_iter().flatten());
        steps
    };
    // Three commands of an install that failed, itself in the place of the first, and two of one that could not be read.
    let line = sentence(
        None,
        many(vec![
            install("make tools7", true, 3),
            install("make tools8", false, 2),
        ]),
    );
    assert!(
        line.contains(" Failed too: setup `make tools7` exited 1; and 4 more; 1 of 13 test commands had ended."),
        "{line}"
    );
    // An install at its limit that the sentence begins with is not among the other failures.
    let mut slow = install("make tools8", true, 3);
    slow[0] = step(TestStepRole::Setup, "make tools8", None, true);
    let line = sentence(Some(OWN), many(vec![install("make tools7", true, 1), slow]));
    assert!(
        line.contains("`make tools8` timed out after 300 s; "),
        "{line}"
    );
    assert!(
        line.contains(" Failed too: setup `make tools7` exited 1; and 3 more; 1 of 12 test commands had ended."),
        "{line}"
    );
}

/// A guard, green before this test: the commands of the install that the sentence begins with are all counted, for no other line names that install.
#[test]
fn i1516_guard_the_cut_line_of_the_first_install_counts_all_its_commands() {
    let mut steps = vec![step(TestStepRole::Setup, "make tools0", Some(1), false)];
    steps.extend((1..9).flat_map(|n| install(&format!("make tools{n}"), true, 1)));
    steps.extend(install("make tools0", true, 3).into_iter().skip(1));
    steps.push(guess());
    let line = sentence(None, steps);
    assert!(
        line.contains(" Failed too: setup `make tools8` exited 1; and 4 more; 0 of 12 test commands had ended."),
        "{line}"
    );
}

/// Beside an install that failed, one that could not be read did not fail.
#[test]
fn i1516_an_unread_install_beside_a_failed_one_is_not_said_to_have_failed() {
    let words = "Setup `npm ci` exited 1 in a clean checkout, so `npm ci t0` did not run; setup `make tools` could not be read, so `make tools t0` and 1 more did not run";
    let (bad, unread) = (install("npm ci", true, 1), install("make tools", false, 2));
    assert_eq!(
        sentence(None, [bad.clone(), unread.clone()].concat()),
        format!("{words}.")
    );
    assert_eq!(
        sentence(None, [unread.clone(), bad, vec![passed("make b")]].concat()),
        format!("{words}; for the test commands that ran, the runner reported 1 passed, 0 failed.")
    );
}

/// The same when the install that failed stopped no command: the commands of the other one were on no line.
#[test]
fn i1516_the_commands_of_an_unread_install_behind_a_failed_one_are_named() {
    let alone = step(TestStepRole::Setup, "npm ci", Some(1), false);
    let unread = install("make tools", false, 2);
    assert_eq!(
        sentence(None, [vec![alone, passed("make b")], unread].concat()),
        "Setup `npm ci` exited 1 in a clean checkout; setup `make tools` could not be read, so `make tools t0` and 1 more did not run; for the test commands that ran, the runner reported 1 passed, 0 failed. 1 of 3 test commands had ended."
    );
}

/// A guard, green before the change too: of an install that failed the words stay.
#[test]
fn i1516_guard_a_second_install_that_failed_keeps_its_words() {
    let steps = [install("npm ci", true, 1), install("make tools", true, 2)].concat();
    assert_eq!(
        sentence(None, steps),
        "Setup `npm ci` exited 1 in a clean checkout, so `npm ci t0` did not run; setup `make tools` failed too, so `make tools t0` and 1 more did not run."
    );
}

// ---- made-up reports ----------------------------------------------------------------------------------------------------------------------

/// What becomes of one planned command, or of an install and the command that needs it.
#[derive(Clone, Copy, Debug)]
enum Fate {
    Passes,
    Fails,
    /// It reaches its own limit.
    AtItsLimit,
    /// The report guessed it, and it was still building when it was stopped.
    StillBuilding,
    NoRuntime,
    Unread,
    NotAsWritten,
    Long,
    RanOutOfDisk,
    SetupPasses,
    SetupNoRuntime,
    /// An install that failed and one that could not be read, each with the command it keeps from running.
    InstallFails,
    InstallUnread,
    /// An install that failed and kept no command from running: its command ran as it was written.
    InstallFailsAlone,
}

/// What ends the report.
#[derive(Clone, Copy, Debug)]
enum End {
    Itself,
    DeadlineBetween,
    StageBetween,
    UnderDeadline,
    UnderStage,
    Cancel,
    FullDisk,
    /// A `setup:` line of the test command file fails: nothing behind it runs.
    SetupLine,
    /// The report stops a command it chose itself, and has no time for the next one.
    Choices,
}

fn a_fate() -> impl Strategy<Value = Fate> {
    use Fate::*;
    prop_oneof![
        3 => Just(Passes),
        2 => Just(Fails),
        1 => Just(AtItsLimit),
        2 => Just(StillBuilding),
        2 => Just(NoRuntime),
        1 => Just(Unread),
        1 => Just(NotAsWritten),
        1 => Just(Long),
        1 => Just(RanOutOfDisk),
        1 => Just(SetupPasses),
        1 => Just(SetupNoRuntime),
        1 => Just(InstallFails),
        1 => Just(InstallUnread),
        1 => Just(InstallFailsAlone),
    ]
}

fn an_end() -> impl Strategy<Value = End> {
    use End::*;
    prop_oneof![
        3 => Just(Itself),
        2 => Just(DeadlineBetween),
        1 => Just(StageBetween),
        2 => Just(UnderDeadline),
        1 => Just(UnderStage),
        1 => Just(Cancel),
        1 => Just(FullDisk),
        1 => Just(SetupLine),
        1 => Just(Choices),
    ]
}

/// The report of a worker that ran `fates`, with `behind` commands left when `end` came. Every command has a name of its own.
fn made_up(fates: &[Fate], end: End, behind: usize) -> TestReport {
    use TestStepRole::Setup;
    let mut steps: Vec<TestStep> = Vec::new();
    // A plan has at most two installs that stop only the commands that need them (`report::plan::Install`), and none beside a `setup:` line of a
    // test command file: the command of any other one runs and passes.
    let mut room = if matches!(end, End::SetupLine) { 0 } else { 2 };
    for (n, fate) in fates.iter().enumerate() {
        let (command, install) = (format!("make t{n}"), format!("make tools{n}"));
        let skipped = |failed| not_run(&command, &skipped_for_setup_reason(&install, failed));
        steps.extend(match fate {
            Fate::InstallFails | Fate::InstallUnread | Fate::InstallFailsAlone if room == 0 => {
                vec![passed(&command)]
            }
            // Not asked beside a command that ran out of disk: there a second install that failed is named without the command it stopped
            // (`i1514_r_a_second_failed_install_is_named_beside_a_command_the_disk_kept_from_a_result`).
            Fate::InstallFailsAlone if fates.iter().any(|f| matches!(f, Fate::RanOutOfDisk)) => {
                vec![passed(&command)]
            }
            Fate::Passes => vec![passed(&command)],
            Fate::Fails => vec![failed(&command)],
            Fate::AtItsLimit => vec![stopped(&command)],
            Fate::StillBuilding => vec![not_run(&command, &guess_still_building_reason(300))],
            Fate::NoRuntime => vec![not_run(&command, NO_RUNTIME)],
            Fate::Unread => vec![not_run(&command, UNREAD)],
            Fate::NotAsWritten => vec![not_run(
                &command,
                "could not run as written: the clean checkout has no file or directory `tests/x`",
            )],
            Fate::Long => vec![not_run(&command, LONG)],
            Fate::RanOutOfDisk => vec![not_run(&command, FULL)],
            Fate::SetupPasses => vec![step(Setup, &install, Some(0), false)],
            Fate::SetupNoRuntime => vec![not_run_as(Setup, &install, NO_RUNTIME)],
            Fate::InstallFails => {
                room -= 1;
                vec![step(Setup, &install, Some(1), false), skipped(true)]
            }
            Fate::InstallUnread => {
                room -= 1;
                vec![not_run_as(Setup, &install, UNREAD), skipped(false)]
            }
            Fate::InstallFailsAlone => {
                room -= 1;
                vec![step(Setup, &install, Some(1), false), passed(&command)]
            }
        });
    }
    let rest = |why: &str| -> Vec<TestStep> {
        (0..behind)
            .map(|n| not_run(&format!("make late{n}"), why))
            .collect()
    };
    let finished = steps.iter().filter(|s| !s.is_not_run()).count();
    let own = steps.iter().any(|s| s.timed_out);
    let mut reason = own.then(|| OWN.to_string());
    match end {
        End::Itself => {}
        End::DeadlineBetween | End::StageBetween => {
            let (between, why) = match end {
                End::DeadlineBetween => (DEADLINE_BETWEEN, DEADLINE_KEPT_OUT),
                _ => (STAGE_BETWEEN, STAGE_KEPT_OUT),
            };
            steps.push(not_run("make first", why));
            steps.extend(rest(why));
            reason = Some(between.into());
        }
        End::UnderDeadline | End::UnderStage => {
            let (under, why) = match end {
                End::UnderDeadline => (UNDER_DEADLINE, DEADLINE_KEPT_OUT),
                _ => (UNDER_STAGE, STAGE_KEPT_OUT),
            };
            steps.push(stopped("make last"));
            steps.extend(rest(why));
            reason = Some(under.into());
        }
        End::Cancel => {
            steps.push(not_run("make last", "stopped by ham cancel"));
            steps.extend(rest("not started: the run was cancelled"));
            let of = steps.len();
            reason = Some(format!(
                "NOT RUN: ham cancel stopped the report: {finished} of {of} commands had finished"
            ));
        }
        End::FullDisk => {
            steps.push(not_run("make last", FULL));
            steps.extend(rest(DISK_KEPT_OUT));
        }
        End::SetupLine => {
            steps.push(step(Setup, "make ready", Some(1), false));
            steps.push(not_run(
                "make first",
                &skipped_for_setup_reason("make ready", true),
            ));
            steps.extend(rest(&skipped_for_setup_reason("make ready", true)));
        }
        End::Choices => {
            steps.push(not_run("make chosen", "stopped at its time limit of 300 s"));
            steps.extend(rest(NO_TIME));
        }
    }
    report(reason.as_deref(), steps)
}

/// The number in front of each place where `words` stand in `line`.
fn numbers_before(line: &str, words: &str) -> usize {
    let ends = line.match_indices(words).map(|(at, _)| &line[..at]);
    ends.map(|before| {
        let digits = before
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap_or_default();
        digits.parse::<usize>().unwrap_or(0)
    })
    .sum()
}

/// `ended` and `of` of each count `ended of of<words>` in `line`.
fn counts(line: &str, words: &str) -> Vec<(usize, usize)> {
    let ends = line.match_indices(words).map(|(at, _)| &line[..at]);
    ends.filter_map(|before| {
        let mut parts = before.rsplit(' ');
        let of = parts.next()?.parse().ok()?;
        (parts.next()? == "of").then_some(())?;
        Some((parts.next()?.parse().ok()?, of))
    })
    .collect()
}

/// What `line` leaves out of `r`; empty when it names or counts every command.
fn left_out(r: &TestReport, line: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    let named = |s: &&TestStep| line.contains(&format!("`{}`", s.command));
    let tests = || r.steps.iter().filter(|s| s.role == TestStepRole::Test);
    let red = |s: &&TestStep| !s.is_not_run() && s.exit_code != Some(0);
    let (of, ran) = (tests().count(), tests().filter(|s| !s.is_not_run()).count());
    // Every failure: named, or counted by one of the lines about failures.
    let mut counted = 0;
    for (failed, all) in counts(line, " test commands failed") {
        if failed != tests().filter(red).count() || (all != of && all != ran) {
            wrong.push(format!("{failed} of {all} test commands failed"));
        }
        counted += tests().filter(red).filter(|s| !named(s)).count();
    }
    let failed_too = line.split_once("Failed too: ").map_or(0, |(_, rest)| {
        numbers_before(rest.split(". ").next().unwrap_or(rest), " more")
    });
    let more_failed = numbers_before(line, " more failed in a clean checkout");
    counted += more_failed + failed_too + numbers_before(line, " of them failed");
    counted += line.matches("; 1 more finished, and it failed").count();
    let unnamed = r.steps.iter().filter(red).filter(|s| !named(s)).count();
    if unnamed > counted {
        wrong.push(format!("{unnamed} failures unnamed, {counted} counted"));
    }
    // Every test command without a result. The words of what stopped the report stand for those it kept from a result, with the count of the
    // plan; every other one has a cause of its own, so it is named or counted beside those causes.
    let cancel = [
        "stopped by ham cancel",
        "not started: the run was cancelled",
    ];
    let disk_stop = line.contains("A full disk stopped the report");
    let of_the_stop = |s: &&TestStep| {
        s.not_run_reason().is_some_and(|why| {
            [DEADLINE_KEPT_OUT, STAGE_KEPT_OUT, DISK_KEPT_OUT, NO_TIME].contains(&why)
                || cancel.contains(&why)
                || (why == FULL && disk_stop)
        })
    };
    // The list of the commands that the time kept from starting counts those alone.
    let late = line
        .split_once(" before every command ran: ")
        .map_or(0, |(_, rest)| {
            numbers_before(rest.split(" did not run").next().unwrap_or(rest), " more")
        });
    // A line about setup steps counts no test command.
    let setups: usize = line
        .split("Setup `")
        .skip(1)
        .filter_map(|rest| rest.split_once(" more have no result: "))
        .filter(|(before, _)| before.matches('`').count() == 1)
        .filter_map(|(before, _)| before.rsplit(' ').next()?.parse::<usize>().ok())
        .sum();
    let others = more_failed + failed_too + late + setups + numbers_before(line, " more finished");
    // Past the most lines of the details, the line of the other failures counts whatever had no room.
    let told =
        numbers_before(line, " more") - others + failed_too.min(counted - unnamed.min(counted));
    let unnamed = |of_stop: bool| {
        let without = tests().filter(|s| s.is_not_run() && of_the_stop(s) == of_stop);
        without.filter(|s| !named(s)).count()
    };
    // The words of a cancel with nothing failed before it count the plan; a command with a cause of its own is named or counted there too.
    let all_steps = counts(line, " commands had finished");
    if unnamed(false) > told {
        wrong.push(format!(
            "{} commands with a cause of their own unnamed, {told} counted",
            unnamed(false)
        ));
    }
    // The counts add up to the plan. The command that a time stopped had not ended.
    let by_time = [UNDER_DEADLINE, UNDER_STAGE].map(Some);
    let ended = ran - usize::from(by_time.contains(&r.reason.as_deref()));
    let had_ended = counts(line, " test commands had ended");
    if let Some((said, plan)) = had_ended.iter().find(|n| **n != (ended, of)) {
        wrong.push(format!("{said} of {plan} had ended, not {ended} of {of}"));
    }
    if all_steps.iter().any(|(_, plan)| *plan != r.steps.len()) {
        wrong.push("the count of the cancel is not the plan's".into());
    }
    let none_ended = [
        format!("before any of the {of} test commands had ended"),
        "before the test command had ended".into(),
    ];
    let whole = !had_ended.is_empty()
        || !all_steps.is_empty()
        || none_ended.iter().any(|words| line.contains(words));
    if !whole && unnamed(true) + unnamed(false) > told + late {
        wrong.push(format!(
            "{} commands of the stop unnamed and uncounted",
            unnamed(true)
        ));
    }
    wrong
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4_000, failure_persistence: None, ..ProptestConfig::default() })]
    /// Every failure is named or counted, every command without a result is named or counted, and the counts add up to the plan.
    #[test]
    fn i1516_p6_the_line_of_a_made_up_report_leaves_no_command_out(
        fates in prop_oneof![4 => proptest::collection::vec(a_fate(), 0..8), 1 => proptest::collection::vec(a_fate(), 8..40)],
        end in an_end(),
        behind in 0_usize..3,
    ) {
        prop_assume!(!fates.is_empty() || !matches!(end, End::Itself));
        let r = made_up(&fates, end, behind);
        let summary = r.summary();
        prop_assert!(summary.details.len() <= 16, "{summary:?}");
        prop_assert!(summary.details.iter().all(|l| l.chars().count() <= 300), "{summary:?}");
        let line = summary.sentence();
        let wrong = left_out(&r, &line);
        prop_assert!(wrong.is_empty(), "{wrong:?}\n{line}\n{fates:?} {end:?} {behind}");
    }
}
