//! Issue 1339: a clean-checkout test report that has started goes on in a report session of the run. A command starts while the session has
//! time left. One that the session's end stops had no whole session: the session stores what it has, says that the report is owed
//! (`reportOwed`) and lists that command and the rest as left for the next session. A report session reads what the sessions before it
//! stored, starts no finished command again and runs the setup steps again because its checkout is a new one (and says so). A command that a
//! whole session cannot hold is said once, with both numbers.
//! The whole agent runs in process against the fake AWS and the fake ACP engine, as in `i1339b_report_owed.rs`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::{ReportHook, Settings};
use direct_support::{BUCKET, Direct, Opts, RUN};
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::{
    DirectSlice, TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep,
    TestStepRole, s3 as keys,
};
use harness_protocol::runtime::RepoSource;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How a command that waits for a later session is listed.
pub(crate) const OWED: &str = "left for the next session of this run";

/// No overall time of the stage's own, as every stage has it unless it sets one: the session's deadline is the only shared bound.
pub(crate) fn settings() -> Settings {
    Settings {
        enabled: true,
        budget: Duration::ZERO,
        step: Duration::from_secs(30),
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_workspace: true,
        guess_build: None,
    }
}

pub(crate) async fn run(d: &Direct) -> TurnCompleteRequest {
    let hooks = Hooks::new(vec![
        Arc::new(ReportHook::new(settings())) as Arc<dyn DirectHook>
    ]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    complete[0].clone()
}

pub(crate) fn slice(report_only: bool, report_session_ok: bool) -> DirectSlice {
    DirectSlice {
        last: report_only,
        base_sha: None,
        restore_head: None,
        sessions_before: None,
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only,
        report_session_ok,
    }
}

/// A command that writes `name` to the log of what ran, waits `sleep_s` seconds and passes `passed` tests.
pub(crate) fn command(log: &Path, name: &str, sleep_s: u32, passed: u32) -> String {
    format!(
        "echo {name} >> {}; sleep {sleep_s}; echo \"{passed} passed in 1s\"",
        log.display()
    )
}

pub(crate) fn ran(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

pub(crate) fn log_of(label: &str) -> PathBuf {
    common::scratch(label).join("ran")
}

pub(crate) fn report_t(d: &Direct, turn: u32) -> TestReport {
    let bytes = d
        .aws
        .get(&keys::test_report_key_t(RUN, turn))
        .expect("the session stored what it has");
    serde_json::from_slice(&bytes).unwrap()
}

pub(crate) fn not_run_with(s: &TestStep, reason: &str) {
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(s.not_run_reason(), Some(reason), "{s:?}");
}

/// Session 1: the engine leaves the `report_green` tree and the report of `file` begins with `step_s` seconds for each command.
pub(crate) async fn engine_session(
    file: &str,
    timeout_s: u32,
    step_s: u32,
) -> (Direct, TurnCompleteRequest) {
    let mut d = Direct::start(Opts {
        scenario: "report_green",
        timeout_s,
        report_step_s: Some(step_s),
        test_command: Some(file.to_string()),
        ..Opts::default()
    })
    .await;
    d.req.slice = Some(slice(false, true));
    let complete = run(&d).await;
    (d, complete)
}

/// The report session `turn` of the head session 1 left. It restores the final bundle of session `from`, the session whose report it goes on
/// with; `ok` says that the run has time for one more session after it.
pub(crate) async fn report_session(
    d1: &Direct,
    (turn, from): (u32, u32),
    file: &str,
    timeout_s: u32,
    step_s: u32,
    ok: bool,
) -> (Direct, String) {
    let s = d1.summary();
    let (head, base) = (s.git.head_sha.unwrap(), s.git.base_sha.unwrap());
    let mut d = Direct::start(Opts {
        scenario: "report_green",
        timeout_s,
        report_step_s: Some(step_s),
        test_command: Some(file.to_string()),
        ..Opts::default()
    })
    .await;
    d.aws.put(
        &keys::bundle_key_t(RUN, from),
        d1.aws.get(&keys::bundle_key(RUN)).unwrap(),
    );
    d.req.turn = turn;
    d.req.runtime_session_id = format!("{RUN}-direct-g{turn:08}");
    d.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, from)),
    };
    d.req.slice = Some(DirectSlice {
        base_sha: Some(base),
        restore_head: Some(head.clone()),
        sessions_before: Some(turn - 1),
        ..slice(true, ok)
    });
    (d, head)
}

/// One finished command of a stored part.
pub(crate) fn finished(role: TestStepRole, command: &str, passed: Option<u32>) -> TestStep {
    TestStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 900,
        limit_s: Some(60),
        counts: passed.map(|passed| TestCounts {
            passed,
            failed: 0,
            skipped: 0,
        }),
        counts_from: passed.map(|_| "pytest".into()),
        output_tail: "earlier output\n".into(),
        output_truncated: false,
        logged: None,
    }
}

pub(crate) fn owed(role: TestStepRole, command: &str) -> TestStep {
    TestStep::not_run(
        role,
        TestCommandSource::TestCommandFile,
        command,
        OWED,
        None,
    )
}

pub(crate) fn part(head: &str, steps: Vec<TestStep>) -> Vec<u8> {
    let mut r = TestReport::without_steps(RUN, head, TestReportStatus::Ran, None);
    r.steps = steps;
    serde_json::to_vec(&r).unwrap()
}

/// The reason of a command that the session's end stopped after `given` seconds.
pub(crate) fn cut_after(given: u32) -> String {
    format!(
        "{OWED}: stopped after {given} s when this session ended, so it runs again from its start"
    )
}

/// An engine session whose time ends while the command `until` of its report runs. On a machine that was too slow to come that far, a longer
/// session is tried, so what the test waits for never depends on the load.
async fn engine_session_that_ends_in_its_report(
    file: &str,
    log: &Path,
    until: &str,
) -> (Direct, TurnCompleteRequest) {
    let mut last = None;
    for timeout_s in [265, 420, 900] {
        let (d, complete) = engine_session(file, timeout_s, 27_900).await;
        last = Some((d, complete));
        if ran(log).iter().any(|name| name == until) {
            break;
        }
        let _ = std::fs::remove_file(log);
    }
    last.unwrap()
}

/// The report session after `d1` whose time ends while the first command of `file`, `one`, runs, and the seconds the session had. As above, a longer
/// session is tried on a machine that was too slow to start that command; the longest still ends before the 600 s the command takes.
async fn report_session_that_ends_in_its_first_command(
    d1: &Direct,
    file: &str,
    log: &Path,
    ok: bool,
) -> (Direct, TurnCompleteRequest, u32) {
    let mut last = None;
    for timeout_s in [265, 420, 700] {
        let (d, _) = report_session(d1, (2, 1), file, timeout_s, 600, ok).await;
        let complete = run(&d).await;
        last = Some((d, complete, timeout_s));
        if ran(log).iter().any(|name| name == "one") {
            break;
        }
        let _ = std::fs::remove_file(log);
    }
    last.unwrap()
}

/// Point 1. A limit is no estimate: the second command starts although its limit is longer than what the session has left. The session's end
/// stops it, so it has no result: it is owed, with the seconds it had, and the rest is owed behind it.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_a_command_the_sessions_end_stops_is_owed_with_the_seconds_it_had() {
    let log = log_of("i1339c-owed");
    let file = format!(
        "{}\n{}\n{}\n",
        command(&log, "one", 0, 3),
        command(&log, "two", 1_200, 4),
        command(&log, "three", 0, 5)
    );
    let (d, complete) = engine_session_that_ends_in_its_report(&file, &log, "two").await;
    assert_eq!(ran(&log), ["one", "two"], "{:?}", d.log.lines());
    assert_eq!(complete.report_owed, Some(true), "{complete:?}");
    assert!(
        complete
            .output_pins
            .as_ref()
            .is_none_or(|p| p.test_report.is_some()),
        "the part has its record: {complete:?}"
    );
    let r = report_t(&d, 1);
    r.validate(RUN, complete.last_commit_sha.as_deref().unwrap())
        .unwrap();
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason, None, "no stop ended a report that goes on: {r:?}");
    assert_eq!(r.steps.len(), 3, "{r:?}");
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
    assert!(r.steps[0].output_tail.contains("3 passed"), "{r:?}");
    let given = r.steps[1].limit_s.unwrap();
    assert!(!r.steps[1].timed_out, "{r:?}");
    not_run_with(&r.steps[1], &cut_after(given));
    not_run_with(&r.steps[2], OWED);
    let words = r.summary().sentence();
    assert!(
        !words.contains("max_run_hours") && !words.contains("deadline"),
        "{words}"
    );
}

/// Point 1, the case of the issue: the user set 465 minutes, so no command's limit fits in the seven hours the session has left. Four short
/// commands all run in the engine's session, and no report session is needed.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_with_the_longest_limit_every_short_command_runs_in_the_engines_session() {
    let log = log_of("i1339c-long-limit");
    let names = ["one", "two", "three", "four"];
    let file: String = names
        .iter()
        .map(|name| command(&log, name, 0, 3) + "\n")
        .collect();
    let (d, complete) = engine_session(&file, 7 * 3_600 + 180, 27_900).await;
    assert_eq!(ran(&log), names, "{:?}", d.log.lines());
    assert_eq!(complete.report_owed, None, "{complete:?}");
    let r = report_t(&d, 1);
    assert_eq!(r.steps.len(), 4, "{r:?}");
    for s in &r.steps {
        assert_eq!(s.exit_code, Some(0), "{r:?}");
        assert!(s.limit_s.unwrap() < 27_900, "what the session had: {s:?}");
    }
}

/// Point 2. The report session keeps the finished command, runs the setup step again and says so, and starts every command without a result
/// although the limit of one is longer than the session.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_a_report_session_keeps_the_finished_commands_and_says_that_the_setup_ran_again() {
    let log = log_of("i1339c-goes-on");
    let (setup, one, two, three) = (
        format!("echo setup >> {}", log.display()),
        command(&log, "one", 0, 3),
        command(&log, "two", 0, 4),
        command(&log, "three", 0, 5),
    );
    let file = format!("setup: {setup}\n{one}\n{two}\n{three}\n");
    let (d1, _) = engine_session(&file, 3_600, 27_900).await;
    let before = ran(&log).len();
    let (d, head) = report_session(&d1, (3, 1), &file, 3_600, 27_900, true).await;
    // Session 2 was lost: the service has no word of it, so what lies at its key is not read. Session 1 finished the setup step and the
    // first command.
    d.aws.put(
        &keys::test_report_key_t(RUN, 2),
        part(
            &head,
            vec![
                finished(TestStepRole::Setup, &setup, None),
                finished(TestStepRole::Test, &one, Some(3)),
                finished(TestStepRole::Test, &two, Some(4)),
                owed(TestStepRole::Test, &three),
            ],
        ),
    );
    d.aws.put(
        &keys::test_report_key_t(RUN, 1),
        part(
            &head,
            vec![
                finished(TestStepRole::Setup, &setup, None),
                finished(TestStepRole::Test, &one, Some(3)),
                owed(TestStepRole::Test, &two),
                owed(TestStepRole::Test, &three),
            ],
        ),
    );
    let complete = run(&d).await;
    let here = ran(&log)[before..].to_vec();
    assert_eq!(here, ["setup", "two", "three"], "{:?}", d.log.lines());
    assert_eq!(complete.report_owed, None, "{complete:?}");
    let r = report_t(&d, 3);
    assert_eq!(r.steps.len(), 4, "{r:?}");
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
    assert!(
        r.steps[0].output_tail.contains("run again in session 3"),
        "{r:?}"
    );
    not_run_with(&r.steps[1], "finished in session 1");
    assert_eq!(r.steps[2].exit_code, Some(0), "{r:?}");
    assert_eq!(r.steps[3].exit_code, Some(0), "{r:?}");
}

/// Point 2, the last part: every command has a result, so nothing is owed any more; the results of two sessions before stay where they are.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_the_session_that_makes_the_last_command_owes_nothing() {
    let log = log_of("i1339c-last");
    let (one, two, three) = (
        command(&log, "one", 0, 3),
        command(&log, "two", 0, 4),
        command(&log, "three", 0, 5),
    );
    let file = format!("{one}\n{two}\n{three}\n");
    let (d1, _) = engine_session(&file, 3_600, 27_900).await;
    let before = ran(&log).len();
    let (d, head) = report_session(&d1, (3, 2), &file, 3_600, 27_900, true).await;
    let first = TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        &one,
        "finished in session 1",
        None,
    );
    d.aws.put(
        &keys::test_report_key_t(RUN, 2),
        part(
            &head,
            vec![
                first,
                finished(TestStepRole::Test, &two, Some(4)),
                owed(TestStepRole::Test, &three),
            ],
        ),
    );
    let complete = run(&d).await;
    assert_eq!(ran(&log)[before..], ["three"]);
    assert_eq!(complete.report_owed, None, "{complete:?}");
    let r = report_t(&d, 3);
    not_run_with(&r.steps[0], "finished in session 1");
    not_run_with(&r.steps[1], "finished in session 2");
    assert_eq!(r.steps[2].exit_code, Some(0), "{r:?}");
}

/// Point 3. The first command of a report session is stopped when the session ends: no session can give it more, so this is its result, with
/// both numbers and no advice, and it is not owed. The command behind it is.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_a_command_longer_than_a_whole_session_is_said_once_with_both_numbers() {
    let log = log_of("i1339c-too-long");
    let file = format!(
        "{}\n{}\n",
        command(&log, "one", 600, 3),
        command(&log, "two", 0, 4)
    );
    let (d1, _) = engine_session("true\n", 3_600, 300).await;
    let (d, complete, had_s) =
        report_session_that_ends_in_its_first_command(&d1, &file, &log, true).await;
    assert_eq!(ran(&log), ["one"]);
    let r = report_t(&d, 2);
    assert_eq!(r.steps.len(), 2, "{r:?}");
    let given = r.steps[0].limit_s.unwrap();
    // 180 s of margin and 15 s for the upload are not the command's.
    assert!((1..=had_s - 195).contains(&given), "{r:?}");
    not_run_with(
        &r.steps[0],
        &format!("longer than a whole session can give: {given} s given, its limit is 600 s"),
    );
    not_run_with(&r.steps[1], OWED);
    assert_eq!(complete.report_owed, Some(true), "{complete:?}");
    let words = r.summary().sentence();
    assert!(
        words.contains("its limit is 600 s") && !words.contains("ham config set"),
        "{words}"
    );
}

/// A stored part of another head says nothing about this one: every command runs.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_a_part_of_another_head_is_not_taken() {
    let log = log_of("i1339c-other-head");
    let one = command(&log, "one", 0, 3);
    let file = format!("{one}\n");
    let (d1, _) = engine_session(&file, 3_600, 27_900).await;
    let before = ran(&log).len();
    let (d, _) = report_session(&d1, (2, 1), &file, 3_600, 300, true).await;
    d.aws.put(
        &keys::test_report_key_t(RUN, 1),
        part(
            &"e".repeat(40),
            vec![finished(TestStepRole::Test, &one, Some(3))],
        ),
    );
    let complete = run(&d).await;
    assert_eq!(ran(&log)[before..], ["one"]);
    assert_eq!(complete.report_owed, None);
    assert_eq!(report_t(&d, 2).steps[0].exit_code, Some(0));
}

/// Point 6. Session 2 was lost while it made the report: what it finished is not known, so it runs again here, and the first command that
/// runs says so.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_what_a_lost_session_ran_is_run_again_and_said() {
    let log = log_of("i1339c-lost");
    let (one, two) = (command(&log, "one", 0, 3), command(&log, "two", 0, 4));
    let file = format!("{one}\n{two}\n");
    let (d1, _) = engine_session("true\n", 3_600, 300).await;
    let (d, head) = report_session(&d1, (3, 1), &file, 3_600, 300, true).await;
    d.aws.put(
        &keys::test_report_key_t(RUN, 1),
        part(
            &head,
            vec![
                finished(TestStepRole::Test, &one, Some(3)),
                owed(TestStepRole::Test, &two),
            ],
        ),
    );
    run(&d).await;
    assert_eq!(ran(&log), ["two"]);
    let r = report_t(&d, 3);
    assert!(
        r.steps[1].output_tail.contains("session 2 left no result"),
        "{r:?}"
    );
}

/// Point 4. The run has no time for a session after this one, so its own deadline is what stops the command: that is said with the run's
/// words, nothing is owed, and the command behind it is in the report too.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_the_runs_own_deadline_ends_a_report_session_and_every_command_is_listed() {
    let log = log_of("i1339c-run-end");
    let file = format!(
        "{}\n{}\n",
        command(&log, "one", 600, 3),
        command(&log, "two", 0, 4)
    );
    let (d1, _) = engine_session("true\n", 3_600, 300).await;
    let (d, complete, _) =
        report_session_that_ends_in_its_first_command(&d1, &file, &log, false).await;
    assert_eq!(ran(&log), ["one"]);
    assert_eq!(complete.report_owed, None, "{complete:?}");
    let r = report_t(&d, 2);
    assert!(r.steps[0].timed_out, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("a command was stopped at the run's deadline")
    );
    assert_eq!(r.steps.len(), 2, "{r:?}");
    not_run_with(&r.steps[1], "the run's deadline came before it started");
}

/// A cancel that comes when this session's end has stopped its last command, while the report stops its servers: nothing is owed then, and no
/// command of the stored report waits for a session that never comes. The command that was stopped is not said to have never started.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_a_cancel_after_the_last_command_leaves_no_command_waiting() {
    use crate::i1494_cancel_report::{Controls, cancel_when, cue, executable};
    let log = log_of("i1339c-late-cancel");
    let file = format!(
        "{}\n{}\n",
        command(&log, "one", 0, 3),
        command(&log, "two", 1_200, 4)
    );
    let mut d1 = Direct::start(Opts {
        scenario: "report_green",
        timeout_s: 3_600,
        report_step_s: Some(27_900),
        test_command: Some("true\n".to_string()),
        repo_files: vec![("compose.yaml", "services:\n  db:\n    image: postgres:16\n")],
        ..Opts::default()
    })
    .await;
    d1.req.slice = Some(slice(false, true));
    run(&d1).await;
    let (d, _) = report_session(&d1, (2, 1), &file, 300, 27_900, true).await;
    // The stand-in for the servers: its stop says that it began and lasts long enough for the cancel to come.
    let stopping = log.with_file_name("stopping");
    executable(
        &d.dir.join("engine-bin").join("ham-services"),
        &format!(
            "#!/bin/sh\ncase \"$1\" in stop) touch '{}'; exec sleep 5 ;; esac\nexit 0\n",
            stopping.display()
        ),
    );
    let controls: Controls = Arc::default();
    let raised = cancel_when(&controls, move || stopping.exists());
    let hooks = Hooks::new(vec![
        Arc::new(cue(&controls)) as Arc<dyn DirectHook>,
        Arc::new(ReportHook::new(settings())) as Arc<dyn DirectHook>,
    ]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert!(raised.lock().unwrap().is_some(), "the cancel came");
    assert_eq!(ran(&log), ["one", "two"]);
    assert_eq!(d.aws.complete()[0].report_owed, None);
    let r = report_t(&d, 2);
    let last = r.steps.last().unwrap();
    let given = last.limit_s.unwrap();
    not_run_with(
        last,
        &format!("stopped after {given} s, not run again: the run was cancelled"),
    );
    assert!(
        r.reason
            .as_deref()
            .unwrap_or_default()
            .starts_with("NOT RUN: ham cancel stopped the report"),
        "{r:?}"
    );
}

/// The session before this one stored no report: it had no time for one, or its store failed after commands had run. Which of the two is
/// not known here, so the first command says that whatever ran there runs again.
#[tokio::test(flavor = "multi_thread")]
async fn i1339c_a_report_session_after_a_session_that_stored_nothing_says_so() {
    let log = log_of("i1339c-nothing-stored");
    let file = format!("{}\n", command(&log, "one", 0, 3));
    let (d1, _) = engine_session("true\n", 3_600, 300).await;
    let stored_none = |turn: u32| {
        format!(
            "RUN AGAIN: session 1 stored no report, so any command it ran runs again in session {turn}"
        )
    };
    // The next session, and the one that replaces it when it was lost, which says both.
    let lost = "; session 2 left no result, so what ran there runs again in session 3";
    for (turn, line) in [(2, stored_none(2)), (3, stored_none(3) + lost)] {
        let (d, _) = report_session(&d1, (turn, 1), &file, 3_600, 300, true).await;
        run(&d).await;
        let r = report_t(&d, turn);
        assert!(r.steps[0].output_tail.contains("3 passed"), "{r:?}");
        assert!(r.steps[0].output_tail.starts_with(&line), "{r:?}");
    }
}
