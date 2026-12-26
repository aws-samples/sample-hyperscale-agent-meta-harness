//! Issue 1339: run-session's half of a test report that goes on over several sessions. A report session that owes the rest of the report gets
//! one more session of the same run while each one leaves fewer commands open; the run delivers one report with every command once, made
//! from the versions agentd recorded. The run's own length, the user's cancel and a session without progress end the chain, each with its
//! own words, and a lost report session is started again from the same place.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DEFAULT_MAX_RUN_S, DirectOutcome, MAX_SLICES, TestCommandSource, TestCounts, TestReport,
    TestReportStatus, TestStep, TestStepRole, s3,
};
use harness_protocol::output_pins::{OutputPin, OutputPins};
use harness_protocol::store::TurnItem;
use run_session::ops::{Op, SessionState, handle};
use run_session::slices::{LoopState, SlicePlan, read_plan};
use serde_json::{Value, json};
use support::fakes::*;

pub(crate) const OWED: &str = "left for the next session of this run";

fn turn_item(n: u32, age_s: u64) -> TurnItem {
    serde_json::from_value(json!({"runId": RUN, "agentId": "direct", "n": n,
        "taskTokenCiphertext": "Y3Q=", "startedAt": "2026-12-16T06:16:00Z", "rulesDigest": "", "version": 1,
        "invokedAt": "2026-12-16T06:16:01Z", "endedAt": "2026-12-16T13:59:14Z",
        "startedAtMs": T0 - age_s * 1000}))
    .unwrap()
}

pub(crate) fn invoked(mem: &Mem, n: u32, age_s: u64) {
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), n), turn_item(n, age_s));
}

fn summary_t(n: u32, outcome: DirectOutcome) -> Vec<u8> {
    let mut s = serde_json::to_value(summary(outcome, Some("Done."), true)).unwrap();
    s["turn"] = json!(n);
    if outcome == DirectOutcome::StoppedOther {
        s["detail"] = json!("The harness ended the run: this session made only the report.");
    }
    serde_json::to_vec(&s).unwrap()
}

/// A run that requires version records, whose first session started `age_s` seconds before now.
pub(crate) fn run_aged(age_s: u64) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_pinned_agent();
    invoked(&mem, 1, age_s);
    mem
}

pub(crate) fn done(command: &str, passed: u32) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 900,
        limit_s: Some(300),
        counts: Some(TestCounts {
            passed,
            failed: 0,
            skipped: 0,
        }),
        counts_from: Some("pytest".into()),
        output_tail: format!("{passed} passed in 0.31s\n"),
        output_truncated: false,
        logged: None,
    }
}

pub(crate) fn open(command: &str, reason: &str) -> TestStep {
    TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        command,
        reason,
        None,
    )
}

/// Session `n` ends: its bundle, its summary and, when it stored one, its report, each with agentd's record in the turn-complete.
pub(crate) fn ends(mem: &Mem, n: u32, steps: Option<Vec<TestStep>>, owed: bool) -> SessionState {
    let outcome = if n == 1 {
        DirectOutcome::ReportedDone
    } else {
        DirectOutcome::StoppedOther
    };
    let report: Option<OutputPin> = steps.map(|steps| {
        let mut r = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
        r.started_at = Some(format!("2026-12-16T1{n}:00:00Z"));
        r.duration_ms = 1_000;
        r.steps = steps;
        mem.agentd_writes(
            &s3::test_report_key_t(RUN, n),
            serde_json::to_vec(&r).unwrap(),
        )
    });
    let pins = OutputPins {
        bundle: Some(mem.agentd_writes(&s3::bundle_key_t(RUN, n), b"BUNDLE".to_vec())),
        summary: Some(mem.agentd_writes(&s3::summary_key_t(RUN, n), summary_t(n, outcome))),
        test_report: report,
    };
    let mut turn = json!({
        "summary": "Added pct(a, b).", "runId": RUN, "agentId": "direct", "turn": n,
        "finishReason": if n == 1 { "end_turn" } else { "stopped_other" }, "outcome": "completed",
        "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)), "lastCommitSha": HEAD,
        "outputPins": serde_json::to_value(&pins).unwrap(),
    });
    if owed {
        turn["reportOwed"] = json!(true);
    }
    SessionState {
        turn: Some(turn),
        failure: None,
    }
}

fn lost() -> SessionState {
    SessionState {
        turn: None,
        failure: None,
    }
}

pub(crate) async fn next_slice(mem: &Mem, session: &SessionState, n: u32) -> Value {
    let op = Op::NextSlice {
        run_id: RUN.to_string(),
        staged: staged(),
        session: session.clone(),
        loop_state: LoopState {
            slice: n,
            ..LoopState::default()
        },
    };
    handle(&mem.deps(), &op).await.unwrap()
}

pub(crate) async fn plan_delivery(mem: &Mem, session: &SessionState, n: u32) -> Value {
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": serde_json::to_value(session).unwrap(),
        "loop": {"slice": n, "lost": 0, "empty": 0, "continue": false, "endReason": null}
    }))
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    p
}

pub(crate) async fn plan_of(mem: &Mem, n: u32) -> Option<SlicePlan> {
    read_plan(&mem.deps().blobs, RUN, n).await.unwrap()
}

/// The checked copy the zip gets.
pub(crate) fn delivered(mem: &Mem) -> TestReport {
    let r: TestReport =
        serde_json::from_slice(&mem.blob(&s3::evidence_test_report_key(RUN)).unwrap()).unwrap();
    r.validate(RUN, HEAD).unwrap();
    r
}

pub(crate) fn commands(r: &TestReport) -> Vec<&str> {
    r.steps.iter().map(|s| s.command.as_str()).collect()
}

/// Sessions 1 and 2 of a run whose report has three commands: each made one of them.
pub(crate) async fn two_sessions(mem: &Mem) -> SessionState {
    let s1 = ends(
        mem,
        1,
        Some(vec![done("a", 3), open("b", OWED), open("c", OWED)]),
        true,
    );
    let out = next_slice(mem, &s1, 1).await;
    assert_eq!(out["continue"], json!(true), "{out}");
    invoked(mem, 2, 0);
    ends(
        mem,
        2,
        Some(vec![
            open("a", "finished in session 1"),
            done("b", 4),
            open("c", OWED),
        ]),
        true,
    )
}

/// Points 1, 2 and 5.
#[tokio::test]
async fn i1339c_the_report_goes_on_until_every_command_has_a_result_and_one_report_comes_out() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    let p2 = plan_of(&mem, 2).await.unwrap();
    assert!(
        p2.report_only && p2.last && p2.report_session_ok,
        "a session can follow this report session: {p2:?}"
    );
    let out = next_slice(&mem, &s2, 2).await;
    assert_eq!(
        out["continue"],
        json!(true),
        "the delivery waits for the rest: {out}"
    );
    assert_eq!(next_slice(&mem, &s2, 2).await, out, "a repeat is the same");
    let p3 = plan_of(&mem, 3).await.unwrap();
    assert!(p3.report_only, "{p3:?}");
    assert_eq!(p3.restore.key, s3::bundle_key_t(RUN, 2), "{p3:?}");
    assert_eq!(p3.restore.head.as_deref(), Some(HEAD), "{p3:?}");
    invoked(&mem, 3, 0);
    // What another writer puts at the key of session 1 afterwards gives no result.
    mem.put_version(&s3::test_report_key_t(RUN, 1), b"{}".to_vec());
    let s3_ = ends(
        &mem,
        3,
        Some(vec![
            open("a", "finished in session 1"),
            open("b", "finished in session 2"),
            done("c", 5),
        ]),
        false,
    );
    let out = next_slice(&mem, &s3_, 3).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    let p = plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    assert_eq!(commands(&r), ["a", "b", "c"]);
    let passed: Vec<u32> = r.steps.iter().map(|s| s.counts.unwrap().passed).collect();
    assert_eq!(passed, [3, 4, 5]);
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.duration_ms, 3_000);
    assert_eq!(r.started_at.as_deref(), Some("2026-12-16T11:00:00Z"));
    assert_eq!(
        p["package"]["direct"]["testReport"]["stepsRun"],
        json!(3),
        "{p}"
    );
    assert_eq!(
        p["reportNote"],
        json!("the test report was made in 3 sessions of the run"),
        "{p}"
    );
}

/// Point 3: the command that no session can hold is one line of the report, and no session is started for it again.
#[tokio::test]
async fn i1339c_a_command_longer_than_a_session_is_said_once_and_starts_no_further_session() {
    let mem = run_aged(27_900);
    let long = "longer than a whole session can give: 27705 s given, its limit is 27900 s";
    let s1 = ends(&mem, 1, Some(vec![open("a", OWED), open("b", OWED)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let s2 = ends(&mem, 2, Some(vec![open("a", long), open("b", OWED)]), true);
    let out = next_slice(&mem, &s2, 2).await;
    assert_eq!(
        out["continue"],
        json!(true),
        "the other command still runs: {out}"
    );
    invoked(&mem, 3, 0);
    let s3_ = ends(
        &mem,
        3,
        Some(vec![open("a", "finished in session 2"), done("b", 4)]),
        false,
    );
    assert_eq!(next_slice(&mem, &s3_, 3).await["continue"], json!(false));
    plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    assert_eq!(r.steps[0].not_run_reason(), Some(long), "{r:?}");
    let words = r.summary().sentence();
    assert_eq!(words.matches("27705 s given").count(), 1, "{words}");
    assert!(!words.contains("ham config set"), "{words}");
}

/// The bound of the chain: a report session that leaves as many open commands as the one before it is the last one.
#[tokio::test]
async fn i1339c_a_report_session_without_progress_ends_the_chain_and_the_report_says_so() {
    let mem = run_aged(27_900);
    two_sessions(&mem).await;
    let s2 = ends(
        &mem,
        2,
        Some(vec![
            open("a", "finished in session 1"),
            open("b", OWED),
            open("c", OWED),
        ]),
        true,
    );
    let out = next_slice(&mem, &s2, 2).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert!(plan_of(&mem, 3).await.is_none());
    let p = plan_delivery(&mem, &s2, 2).await;
    assert!(
        p.get("reportNote").is_none_or(Value::is_null),
        "session 2 made no part of the report: {p}"
    );
    let r = delivered(&mem);
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
    let why = "not started: the report session before it got the report no further";
    assert_eq!(r.steps[1].not_run_reason(), Some(why), "{r:?}");
    let words = r.summary().sentence();
    assert!(!words.contains("max_run_hours"), "{words}");
}

/// Point 4: the user's cancel and the run's own length end it, and only the second one names the setting of the run's length.
#[tokio::test]
async fn i1339c_the_users_cancel_and_the_runs_own_length_end_it_with_their_own_words() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    mem.set_cancel("2026-12-16T13:59:30Z");
    assert_eq!(next_slice(&mem, &s2, 2).await["continue"], json!(false));
    plan_delivery(&mem, &s2, 2).await;
    let r = delivered(&mem);
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 2 of 3 commands had finished"),
        "{r:?}"
    );
    assert_eq!(
        r.steps[2].not_run_reason(),
        Some("not started: the run was cancelled")
    );
    assert!(r.steps[..2].iter().all(|s| s.exit_code == Some(0)), "{r:?}");

    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    mem.set_now_ms(T0 + (u64::from(DEFAULT_MAX_RUN_S) - 27_900 - 600) * 1000);
    assert_eq!(next_slice(&mem, &s2, 2).await["continue"], json!(false));
    plan_delivery(&mem, &s2, 2).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[2].not_run_reason(),
        Some("the run's deadline came before it started"),
        "{r:?}"
    );
    assert!(r.steps[..2].iter().all(|s| s.exit_code == Some(0)), "{r:?}");
    let note = r.summary().limit_note().unwrap();
    assert!(note.contains("run.max_run_hours"), "{note}");
}

/// Point 6: a report session that is lost is started again from the same final bundle, so the session after it finds the same part, also when
/// the lost one had saved a copy of its tree; and with no time for another the results of the sessions before it are delivered.
#[tokio::test]
async fn i1339c_a_lost_report_session_is_owed_again_from_the_same_place() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    assert_eq!(next_slice(&mem, &s2, 2).await["continue"], json!(true));
    invoked(&mem, 3, 0);
    mem.put_snapshot_t(3, HEAD);
    let out = next_slice(&mem, &lost(), 3).await;
    assert_eq!(out["continue"], json!(true), "{out}");
    let p4 = plan_of(&mem, 4).await.unwrap();
    assert!(p4.report_only && p4.report_session_ok, "{p4:?}");
    assert_eq!(p4.restore.key, s3::bundle_key_t(RUN, 2), "{p4:?}");

    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    mem.set_now_ms(T0 + (u64::from(DEFAULT_MAX_RUN_S) - 27_900 - 600) * 1000);
    assert_eq!(next_slice(&mem, &lost(), 3).await["continue"], json!(false));
    plan_delivery(&mem, &lost(), 3).await;
    let r = delivered(&mem);
    assert_eq!(commands(&r), ["a", "b", "c"]);
    assert!(r.steps[..2].iter().all(|s| s.exit_code == Some(0)), "{r:?}");
}

/// A command that a later session names as finished has a result only when the version agentd recorded for that session holds one.
#[tokio::test]
async fn i1339c_a_finished_command_whose_recorded_report_holds_no_result_is_no_pass() {
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, Some(vec![open("a", OWED), open("b", OWED)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let s2 = ends(
        &mem,
        2,
        Some(vec![open("a", "finished in session 1"), done("b", 4)]),
        false,
    );
    next_slice(&mem, &s2, 2).await;
    plan_delivery(&mem, &s2, 2).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[0].not_run_reason(),
        Some("its result in session 1 could not be read"),
        "{r:?}"
    );
    assert_eq!(r.summary().claim(), None);
}

fn setup(command: &str, reason: Option<&str>) -> TestStep {
    let mut s = match reason {
        Some(why) => open(command, why),
        None => TestStep {
            counts: None,
            counts_from: None,
            ..done(command, 0)
        },
    };
    s.role = TestStepRole::Setup;
    s
}

/// The delivery says that setup steps ran again only when one that had run in an earlier session did.
#[tokio::test]
async fn i1339c_the_note_names_setup_steps_that_ran_again_and_none_that_ran_once() {
    let again = "the test report was made in 2 sessions of the run, and its setup steps ran again in the later ones";
    let once = "the test report was made in 2 sessions of the run";
    for (first, note) in [(None, again), (Some(OWED), once)] {
        let mem = run_aged(27_900);
        let s1 = ends(
            &mem,
            1,
            Some(vec![done("a", 3), setup("npm ci", first), open("b", OWED)]),
            true,
        );
        next_slice(&mem, &s1, 1).await;
        invoked(&mem, 2, 0);
        let s2 = ends(
            &mem,
            2,
            Some(vec![
                open("a", "finished in session 1"),
                setup("npm ci", None),
                done("b", 4),
            ]),
            false,
        );
        next_slice(&mem, &s2, 2).await;
        let p = plan_delivery(&mem, &s2, 2).await;
        assert_eq!(p["reportNote"], json!(note), "{p}");
    }
}

/// A store that does not give a part is said as every report that could not be read; no report without its results is delivered.
#[tokio::test]
async fn i1339c_a_part_the_store_does_not_give_is_said_and_no_half_report_is_delivered() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    mem.deny_read(&s3::test_report_key_t(RUN, 1));
    mem.set_cancel("2026-12-16T13:59:30Z");
    let p = plan_delivery(&mem, &s2, 2).await;
    assert!(
        p["reportNote"]
            .as_str()
            .unwrap_or_default()
            .contains("could not be read"),
        "{p}"
    );
    assert!(mem.blob(&s3::evidence_test_report_key(RUN)).is_none());
}

/// The start of the next report session is refused for the run's image: what the sessions before it made is delivered, and the rest says why.
#[tokio::test]
async fn i1339c_a_refused_start_of_the_next_report_session_keeps_the_results_so_far() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    next_slice(&mem, &s2, 2).await;
    let words = harness_protocol::image_rows::older_worker_sentence(
        &run_session::start_session::older_worker_what(&["slice.reportOnly".to_string()]),
    );
    let refused = SessionState {
        turn: None,
        failure: Some(run_session::ops::StatesFailure {
            error: Some("RunSessionInvalid".into()),
            cause: Some(json!({"errorMessage": words}).to_string()),
        }),
    };
    assert_eq!(
        next_slice(&mem, &refused, 3).await["continue"],
        json!(false)
    );
    plan_delivery(&mem, &refused, 3).await;
    let r = delivered(&mem);
    assert!(r.steps[..2].iter().all(|s| s.exit_code == Some(0)), "{r:?}");
    assert_eq!(
        r.steps[2].not_run_reason(),
        Some("not started: the worker image of the run cannot make a report session")
    );
}

/// The head of a later engine session (the repair session after a head the secret scan refused) has a report session of its own, also when
/// the refused head had one.
#[tokio::test]
async fn i1339c_a_later_engine_session_gets_a_report_session_of_its_own() {
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, Some(vec![open("a", OWED)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let s2 = ends(&mem, 2, Some(vec![done("a", 1)]), false);
    next_slice(&mem, &s2, 2).await;
    let engine = SlicePlan {
        slice: 3,
        report_only: false,
        ..plan_of(&mem, 2).await.unwrap()
    };
    mem.put_blob(
        &s3::slice_record_key(RUN, 3),
        serde_json::to_vec(&engine).unwrap(),
    );
    invoked(&mem, 3, 0);
    let mut s3_ = ends(&mem, 3, Some(vec![open("a", OWED)]), true);
    let own = summary_t(3, DirectOutcome::ReportedDone);
    let pin = mem.agentd_writes(&s3::summary_key_t(RUN, 3), own);
    s3_.turn.as_mut().unwrap()["outputPins"]["summary"] = serde_json::to_value(pin).unwrap();
    let out = next_slice(&mem, &s3_, 3).await;
    assert_eq!(out["continue"], json!(true), "{out}");
    let p4 = plan_of(&mem, 4).await.unwrap();
    assert!(p4.report_only, "{p4:?}");
    assert_eq!(p4.restore.key, s3::bundle_key_t(RUN, 3), "{p4:?}");
    invoked(&mem, 4, 0);
    let s4 = ends(&mem, 4, Some(vec![done("a", 7)]), false);
    next_slice(&mem, &s4, 4).await;
    plan_delivery(&mem, &s4, 4).await;
    assert_eq!(delivered(&mem).steps[0].counts.unwrap().passed, 7);
}

/// A report session that ended before it made anything is said with how it ended: in place of the report when no command has a result, and at
/// each command it left when some have.
#[tokio::test]
async fn i1339c_a_report_session_that_made_nothing_is_said_with_its_end() {
    let why = "slice 2: the restored repository is at ffffffffffff";
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, Some(vec![open("a", OWED)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let mut s2 = ends(&mem, 2, None, false);
    s2.turn.as_mut().unwrap()["error"] = json!(why);
    let p = plan_delivery(&mem, &s2, 2).await;
    assert_eq!(
        p["reportNote"],
        json!(format!(
            "{}: {why}",
            run_session::report_session::REPORT_SESSION_ENDED
        )),
        "{p}"
    );

    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    let mut s3_ = ends(&mem, 3, None, false);
    s3_.turn.as_mut().unwrap()["error"] = json!(why);
    plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    assert!(r.steps[..2].iter().all(|s| s.exit_code == Some(0)), "{r:?}");
    assert_eq!(
        r.steps[2].not_run_reason(),
        Some(format!("not started: the report session ended before it: {why}").as_str())
    );
}

/// The run's most sessions end the chain too, and then the setting of the run's length is not named: it would not have helped.
#[tokio::test]
async fn i1339c_the_most_sessions_of_a_run_end_the_chain_with_their_own_words() {
    let mem = run_aged(27_900);
    let (n, m) = (MAX_SLICES - 1, MAX_SLICES);
    invoked(&mem, n, 0);
    let mut engine = ends(
        &mem,
        n,
        Some(vec![done("a", 3), open("b", OWED), open("c", OWED)]),
        true,
    );
    let own = summary_t(n, DirectOutcome::ReportedDone);
    let pin = mem.agentd_writes(&s3::summary_key_t(RUN, n), own);
    engine.turn.as_mut().unwrap()["outputPins"]["summary"] = serde_json::to_value(pin).unwrap();
    assert_eq!(next_slice(&mem, &engine, n).await["continue"], json!(true));
    invoked(&mem, m, 0);
    let finished = format!("finished in session {n}");
    let last = ends(
        &mem,
        m,
        Some(vec![open("a", &finished), done("b", 4), open("c", OWED)]),
        true,
    );
    assert_eq!(next_slice(&mem, &last, m).await["continue"], json!(false));
    plan_delivery(&mem, &last, m).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[2].not_run_reason(),
        Some("not started: the run reached its most sessions (256)"),
        "{r:?}"
    );
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
}

/// A report session that could not read the part before it starts over. What the sessions before it had finished is still in the versions
/// agentd recorded, so the delivery holds it.
#[tokio::test]
async fn i1339c_a_report_session_that_started_over_loses_no_result_of_the_sessions_before_it() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    let s3_ = ends(
        &mem,
        3,
        Some(vec![done("a", 9), open("b", OWED), open("c", OWED)]),
        true,
    );
    assert_eq!(next_slice(&mem, &s3_, 3).await["continue"], json!(false));
    plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    assert_eq!(commands(&r), ["a", "b", "c"]);
    assert_eq!(r.steps[0].counts.unwrap().passed, 9, "the newest result");
    assert_eq!(r.steps[1].counts.map(|c| c.passed), Some(4), "{r:?}");
    assert_eq!(
        r.steps[2].not_run_reason(),
        Some("not started: the report session before it got the report no further")
    );
}

/// A run whose stage named no base commit (an empty repository) can have no session after its first, so its worker is not told that a
/// report session fits: it runs every command itself instead of leaving some to a session that never comes.
#[tokio::test]
async fn i1339c_a_run_without_a_base_commit_is_not_told_that_a_report_session_fits() {
    for (base, fits) in [(true, json!(true)), (false, Value::Null)] {
        let mem = Mem::default();
        mem.seed(repo_target(), "p", MODEL);
        let mut st = staged();
        if !base {
            st.as_object_mut().unwrap().remove("baseSha");
        }
        let op: Op = serde_json::from_value(json!({"op": "start-session", "runId": RUN,
            "taskToken": "t1", "staged": st, "slice": 1}))
        .unwrap();
        handle(&mem.deps(), &op).await.unwrap();
        let body = &mem.invocations()[0];
        assert_eq!(body["slice"]["reportSessionOk"], fits, "{body}");
    }
}

/// The run's last possible session is not told that another fits after it, for the same reason.
#[tokio::test]
async fn i1339c_the_last_possible_session_is_not_told_that_another_fits() {
    let mem = run_aged(27_900);
    let n = MAX_SLICES - 1;
    invoked(&mem, n, 0);
    let engine = ends(&mem, n, Some(vec![open("a", OWED)]), true);
    assert_eq!(next_slice(&mem, &engine, n).await["continue"], json!(true));
    let last = plan_of(&mem, MAX_SLICES).await.unwrap();
    assert!(last.report_only && !last.report_session_ok, "{last:?}");
}

/// A result goes only to the command it is of: a session that started over with other commands gets none of the old ones.
#[tokio::test]
async fn i1339c_a_result_is_never_given_to_another_command() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    let s3_ = ends(
        &mem,
        3,
        Some(vec![done("x", 9), open("y", OWED), open("z", OWED)]),
        true,
    );
    next_slice(&mem, &s3_, 3).await;
    let p = plan_delivery(&mem, &s3_, 3).await;
    assert!(
        p.get("reportNote").is_none_or(Value::is_null),
        "sessions 1 and 2 made no part of this report: {p}"
    );
    let r = delivered(&mem);
    assert_eq!(commands(&r), ["x", "y", "z"]);
    assert!(r.steps[1].is_not_run(), "{r:?}");
}

/// A report session that could not make its checkout stored only why. The commands it was to run say that, not how the session ended.
#[tokio::test]
async fn i1339c_a_report_session_that_stored_only_a_reason_is_said_with_it() {
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    let mut s3_ = ends(&mem, 3, None, false);
    let why = "the clean checkout failed: no space left";
    let r = TestReport::without_steps(RUN, HEAD, TestReportStatus::NotRun, Some(why.into()));
    let pin = mem.agentd_writes(
        &s3::test_report_key_t(RUN, 3),
        serde_json::to_vec(&r).unwrap(),
    );
    s3_.turn.as_mut().unwrap()["outputPins"]["testReport"] = serde_json::to_value(pin).unwrap();
    plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[2].not_run_reason(),
        Some(format!("not started: the report session ended before it: {why}").as_str())
    );
}

/// Long outputs of several sessions are cut to the bound of one report, the output of a server an earlier session started among them: the
/// report is delivered, never dropped for its size.
#[tokio::test]
async fn i1339c_long_outputs_of_several_sessions_are_cut_and_the_report_is_delivered() {
    let long = |mut s: TestStep, mib: usize| {
        s.output_tail = "x".repeat(mib * 1024 * 1024 - 1024);
        s
    };
    let mem = run_aged(27_900);
    let first = vec![
        long(setup("ham-services postgres", None), 3),
        long(done("a", 1), 4),
        long(done("b", 1), 4),
        long(done("c", 1), 4),
        open("d", OWED),
        open("e", OWED),
    ];
    let s1 = ends(&mem, 1, Some(first), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let second = vec![
        open("a", "finished in session 1"),
        open("b", "finished in session 1"),
        open("c", "finished in session 1"),
        long(done("d", 1), 4),
        long(done("e", 1), 4),
    ];
    let s2 = ends(&mem, 2, Some(second), false);
    next_slice(&mem, &s2, 2).await;
    let p = plan_delivery(&mem, &s2, 2).await;
    assert_eq!(
        p["package"]["direct"]["testReport"]["stepsRun"],
        json!(6),
        "the report is delivered"
    );
    assert_eq!(delivered(&mem).steps.len(), 6);
}

/// A command that ran as the log wrote it, because its environment could not be made, is stored under those words. Its session gave the
/// report that result and is counted.
#[tokio::test]
async fn i1339c_a_session_whose_command_ran_in_other_words_is_counted() {
    let mem = run_aged(27_900);
    let s1 = ends(
        &mem,
        1,
        Some(vec![done("python3 -m pytest", 3), open("b", OWED)]),
        true,
    );
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let s2 = ends(
        &mem,
        2,
        Some(vec![
            open(".venv/bin/python -m pytest", "finished in session 1"),
            done("b", 4),
        ]),
        false,
    );
    next_slice(&mem, &s2, 2).await;
    let p = plan_delivery(&mem, &s2, 2).await;
    assert_eq!(commands(&delivered(&mem)), ["python3 -m pytest", "b"]);
    assert_eq!(
        p["reportNote"],
        json!("the test report was made in 2 sessions of the run"),
        "{p}"
    );
}

/// The session that replaces a lost one at the run's last place is not told that another fits after it.
#[tokio::test]
async fn i1339c_a_replacement_at_the_last_place_is_not_told_that_another_fits() {
    let mem = run_aged(27_900);
    let n = MAX_SLICES - 2;
    invoked(&mem, n, 0);
    let engine = ends(&mem, n, Some(vec![open("a", OWED)]), true);
    next_slice(&mem, &engine, n).await;
    assert!(plan_of(&mem, n + 1).await.unwrap().report_session_ok);
    invoked(&mem, n + 1, 0);
    assert_eq!(
        next_slice(&mem, &lost(), n + 1).await["continue"],
        json!(true)
    );
    let last = plan_of(&mem, MAX_SLICES).await.unwrap();
    assert!(last.report_only && !last.report_session_ok, "{last:?}");
}
