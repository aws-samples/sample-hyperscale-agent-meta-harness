//! Issue 1339: what the delivery says when a report of several sessions ends without a result for a command. A failure stays in front, the command
//! is named with what kept its result away, and every test command is counted. A report of the last session that does not match its record
//! costs only its own results, a refused start names its cause, and a command that failed before a session started over says so. The rig is
//! that of `i1339c_report_chain.rs`.
#![allow(clippy::unwrap_used)]

use crate::i1339c_report_chain::{
    OWED, delivered, done, ends, invoked, next_slice, open, plan_delivery, run_aged, two_sessions,
};
use crate::support::fakes::*;
use harness_protocol::direct::{TestCounts, TestReportStatus, TestStep, s3};
use run_session::ops::SessionState;
use serde_json::{Value, json};

const A_OF_3: &str = "1 of 3 test commands failed in a clean checkout. `a` exited 1; the runner reported 0 passed, 1 failed for it.";
const LONG: &str = "longer than a whole session can give: 27705 s given, its limit is 27900 s";
const UNMATCHED: &str = "the report of session 3 did not match the harness's record of it";

fn failed(command: &str) -> TestStep {
    TestStep {
        exit_code: Some(1),
        counts: Some(TestCounts {
            passed: 0,
            failed: 1,
            skipped: 0,
        }),
        output_tail: "1 failed in 0.31s\n".into(),
        ..done(command, 0)
    }
}

fn cut(command: &str, given: u32) -> TestStep {
    let why = format!(
        "{OWED}: stopped after {given} s when this session ended, so it runs again from its start"
    );
    let mut s = open(command, &why);
    s.limit_s = Some(given);
    s
}

fn lost() -> SessionState {
    SessionState {
        turn: None,
        failure: None,
    }
}

/// The failure of a start that was refused with `words` before any session ran.
fn refused_with(words: &str) -> SessionState {
    SessionState {
        turn: None,
        failure: Some(run_session::ops::StatesFailure {
            error: Some("RunSessionInvalid".into()),
            cause: Some(json!({"errorMessage": words}).to_string()),
        }),
    }
}

/// Session 1 made `a`, which failed, and session 2 made `b`; `c` is `last`. Session 3 follows.
async fn a_failed_b_passed(mem: &Mem, last: TestStep) {
    let first = vec![failed("a"), open("b", OWED), open("c", OWED)];
    let s1 = ends(mem, 1, Some(first), true);
    assert_eq!(next_slice(mem, &s1, 1).await["continue"], json!(true));
    invoked(mem, 2, 0);
    let second = vec![open("a", "finished in session 1"), done("b", 4), last];
    let s2 = ends(mem, 2, Some(second), true);
    assert_eq!(next_slice(mem, &s2, 2).await["continue"], json!(true));
}

/// Session `n` ends with a stored report that is not the one agentd recorded.
fn ends_unmatched(mem: &Mem, n: u32, steps: Vec<TestStep>) -> SessionState {
    let s = ends(mem, n, Some(steps), false);
    let key = s3::test_report_key_t(RUN, n);
    let mut other = mem.blob(&key).unwrap();
    other.push(b'\n');
    let id = s.turn.as_ref().unwrap()["outputPins"]["testReport"]["versionId"]
        .as_str()
        .unwrap()
        .to_string();
    mem.put_version(&key, other.clone());
    mem.0.versions.lock().unwrap().insert((key, id), other);
    s
}

/// The whole line when the report session of `c` was lost, for a command that never started and for one that a session had stopped.
#[tokio::test]
async fn i1339f_a_lost_report_session_leaves_its_command_named_behind_the_failure() {
    for (last, why) in [
        (
            open("c", OWED),
            "not started: the report session ended before it: the session left no result",
        ),
        (
            cut("c", 70),
            "stopped after 70 s, no later result: the report session ended before it: the session left no result",
        ),
    ] {
        let mem = run_aged(27_900);
        a_failed_b_passed(&mem, last).await;
        invoked(&mem, 3, 0);
        plan_delivery(&mem, &lost(), 3).await;
        let r = delivered(&mem);
        assert_eq!(
            r.summary().sentence(),
            format!("{A_OF_3} `c` has no result: {why}; 2 of 3 test commands had ended."),
            "{r:?}"
        );
    }
}

/// The report session of `c` got the report no further, and a command that no session can hold.
#[tokio::test]
async fn i1339f_no_progress_and_a_command_too_long_are_named_behind_the_failure() {
    let mem = run_aged(27_900);
    a_failed_b_passed(&mem, open("c", OWED)).await;
    invoked(&mem, 3, 0);
    let steps = |c: TestStep| {
        vec![
            open("a", "finished in session 1"),
            open("b", "finished in session 2"),
            c,
        ]
    };
    let s3_ = ends(&mem, 3, Some(steps(open("c", OWED))), true);
    assert_eq!(next_slice(&mem, &s3_, 3).await["continue"], json!(false));
    plan_delivery(&mem, &s3_, 3).await;
    assert_eq!(
        delivered(&mem).summary().sentence(),
        format!(
            "{A_OF_3} `c` has no result: not started: the report session before it got the report no further; 2 of 3 test commands had ended."
        )
    );

    let mem = run_aged(27_900);
    a_failed_b_passed(&mem, open("c", OWED)).await;
    invoked(&mem, 3, 0);
    let s3_ = ends(&mem, 3, Some(steps(open("c", LONG))), false);
    next_slice(&mem, &s3_, 3).await;
    plan_delivery(&mem, &s3_, 3).await;
    assert_eq!(
        delivered(&mem).summary().sentence(),
        format!("{A_OF_3} `c` has no result: {LONG}; 2 of 3 test commands had ended.")
    );
}

/// The start of the report session of `c` was refused: the cause is the one its own end record holds, and the failure stays in front.
#[tokio::test]
async fn i1339f_a_refused_start_behind_earlier_results_names_its_cause() {
    let by_the_image = harness_protocol::image_rows::older_worker_sentence(
        &run_session::start_session::older_worker_what(&["slice.reportOnly".to_string()]),
    );
    for (words, cause) in [
        (
            by_the_image.as_str(),
            "the worker image of the run cannot make a report session",
        ),
        (
            "the runtime refused the request",
            "the report session could not be started",
        ),
    ] {
        let mem = run_aged(27_900);
        a_failed_b_passed(&mem, open("c", OWED)).await;
        let refused = refused_with(words);
        assert_eq!(
            next_slice(&mem, &refused, 3).await["continue"],
            json!(false)
        );
        plan_delivery(&mem, &refused, 3).await;
        let r = delivered(&mem);
        assert_eq!(
            r.steps[2].not_run_reason(),
            Some(format!("not started: {cause}").as_str()),
            "{r:?}"
        );
        assert_eq!(
            r.summary().sentence(),
            format!(
                "{A_OF_3} `c` has no result: not started: {cause}; 2 of 3 test commands had ended."
            )
        );
    }
}

/// The last session's report does not match its record: the recorded results before it are delivered, with the failure among them, and that
/// part is named. Whether its command ran is not known, so nothing says that it did not start.
#[tokio::test]
async fn i1339f_a_last_report_that_does_not_match_its_record_costs_only_its_own_results() {
    for (last, why) in [
        (open("c", OWED), UNMATCHED.to_string()),
        (
            cut("c", 70),
            format!("stopped after 70 s, no later result: {UNMATCHED}"),
        ),
    ] {
        let mem = run_aged(27_900);
        a_failed_b_passed(&mem, last).await;
        invoked(&mem, 3, 0);
        let s3_ = ends_unmatched(
            &mem,
            3,
            vec![
                open("a", "finished in session 1"),
                open("b", "finished in session 2"),
                done("c", 5),
            ],
        );
        next_slice(&mem, &s3_, 3).await;
        let p = plan_delivery(&mem, &s3_, 3).await;
        assert_eq!(
            p["reportNote"],
            json!(format!(
                "the test report was made in 2 sessions of the run; {UNMATCHED} and was not used"
            )),
            "{p}"
        );
        let r = delivered(&mem);
        assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
        assert_eq!(r.steps[0].exit_code, Some(1), "{r:?}");
        assert_eq!(r.steps[1].counts.map(|c| c.passed), Some(4), "{r:?}");
        assert_eq!(
            r.summary().sentence(),
            format!("{A_OF_3} `c` has no result: {why}; 2 of 3 test commands had ended."),
            "{r:?}"
        );
    }
}

/// One session made results before it: the note is about the part that was not used.
#[tokio::test]
async fn i1339f_an_unmatched_report_behind_one_session_is_named_in_the_note() {
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, Some(vec![done("a", 3), open("b", OWED)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let steps = vec![open("a", "finished in session 1"), done("b", 4)];
    let s2 = ends_unmatched(&mem, 2, steps);
    next_slice(&mem, &s2, 2).await;
    let p = plan_delivery(&mem, &s2, 2).await;
    let words = "the report of session 2 did not match the harness's record of it";
    assert_eq!(p["reportNote"], json!(format!("{words} and was not used")));
    let r = delivered(&mem);
    assert_eq!(r.summary().claim(), None, "{r:?}");
    assert_eq!(
        r.summary().sentence(),
        format!("NOT RUN: `b` ({words})."),
        "{r:?}"
    );
}

/// A guard, green before the change too: with no result before it, the note is the one of a report that was not used.
#[tokio::test]
async fn i1339f_an_unmatched_report_with_no_result_before_it_keeps_its_note() {
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, Some(vec![open("a", OWED)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let s2 = ends_unmatched(&mem, 2, vec![done("a", 4)]);
    next_slice(&mem, &s2, 2).await;
    let p = plan_delivery(&mem, &s2, 2).await;
    assert_eq!(
        p["reportNote"],
        json!("the test report did not match the harness's record of it and was not used"),
        "{p}"
    );
    assert_eq!(p["package"]["direct"]["testReport"], Value::Null, "{p}");
}

/// A report session started over: a command that failed before it and passes now says so on its step, behind what agentd wrote there. No count
/// and no exit code changes, and a command that passed both times says nothing.
#[tokio::test]
async fn i1339f_a_command_that_failed_before_the_report_started_over_says_so() {
    const OVER: &str = "every command was run again in session 3: what session 2 stored is not used (it is no report of this head)";
    let mem = run_aged(27_900);
    let mut slow = failed("b");
    slow.exit_code = None;
    slow.counts = None;
    slow.timed_out = true;
    let first = vec![
        failed("a"),
        slow,
        done("c", 5),
        open("d", OWED),
        open("e", OWED),
    ];
    let s1 = ends(&mem, 1, Some(first), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let mut second: Vec<TestStep> = ["a", "b", "c"]
        .map(|c| open(c, "finished in session 1"))
        .into();
    second.extend([failed("d"), open("e", OWED)]);
    let s2 = ends(&mem, 2, Some(second), true);
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    let mut third: Vec<TestStep> = ["a", "b", "c", "d", "e"].map(|c| done(c, 1)).into();
    third[0].output_tail = format!("RUN AGAIN: {OVER}\n1 passed in 0.31s\n");
    let s3_ = ends(&mem, 3, Some(third), false);
    next_slice(&mem, &s3_, 3).await;
    let p = plan_delivery(&mem, &s3_, 3).await;
    assert!(
        p["reportNote"].is_null(),
        "session 3 made every result: {p}"
    );
    let r = delivered(&mem);
    let tails: Vec<&str> = r.steps.iter().map(|s| s.output_tail.as_str()).collect();
    let passed = "1 passed in 0.31s\n";
    assert_eq!(
        tails,
        [
            format!("RUN AGAIN: {OVER}; it failed in session 1 before (exit 1)\n{passed}"),
            format!("RUN AGAIN: it failed in session 1 before (timed out after 300 s)\n{passed}"),
            passed.to_string(),
            format!("RUN AGAIN: it failed in session 2 before (exit 1)\n{passed}"),
            passed.to_string(),
        ]
    );
    assert!(r.steps.iter().all(|s| s.exit_code == Some(0)), "{r:?}");
    assert_eq!(r.summary().counts.unwrap().passed, 1, "{r:?}");
}

/// The words of a session's end are kept to 400 characters: a value across that place leaves no part of itself.
#[tokio::test]
async fn i1339f_no_part_of_a_value_stays_in_the_words_of_a_sessions_end() {
    let kinds = ('A'..='Z').zip('a'..='z').zip(('0'..='9').cycle());
    let value: String = kinds.flat_map(|((a, b), c)| [a, b, c]).take(45).collect();
    let mem = run_aged(27_900);
    let s2 = two_sessions(&mem).await;
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    let mut s3_ = ends(&mem, 3, None, false);
    s3_.turn.as_mut().unwrap()["error"] = json!(format!("{} {value} end", "x".repeat(380)));
    plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    let why = r.steps[2].not_run_reason().unwrap();
    assert!(
        why.starts_with("not started: the report session ended before it: xxx"),
        "{why}"
    );
    assert!(!why.contains(&value[..8]), "{why}");
}

/// The same when the session that started over left commands to the next one.
#[tokio::test]
async fn i1339f_a_command_that_failed_before_says_so_beside_open_ones() {
    let mem = run_aged(27_900);
    a_failed_b_passed(&mem, open("c", OWED)).await;
    invoked(&mem, 3, 0);
    let steps = vec![done("a", 9), open("b", OWED), open("c", OWED)];
    let s3_ = ends(&mem, 3, Some(steps), true);
    next_slice(&mem, &s3_, 3).await;
    plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[0].output_tail,
        "RUN AGAIN: it failed in session 1 before (exit 1)\n9 passed in 0.31s\n",
        "{r:?}"
    );
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
}

/// A guard, green before the change too: an earlier part that the store does not give costs no result of a session that made them all.
#[tokio::test]
async fn i1339f_a_report_that_started_over_does_not_need_the_parts_before_it() {
    let mem = run_aged(27_900);
    let first = vec![failed("a"), open("b", OWED)];
    let s1 = ends(&mem, 1, Some(first), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let s2 = ends(&mem, 2, Some(vec![done("a", 1), done("b", 1)]), false);
    next_slice(&mem, &s2, 2).await;
    mem.deny_read(&s3::test_report_key_t(RUN, 1));
    plan_delivery(&mem, &s2, 2).await;
    assert!(delivered(&mem).steps.iter().all(|s| s.exit_code == Some(0)));
}

/// The same beside the user's cancel: the session stored a report, so its command may have run, and nothing says that the cancel kept it out.
#[tokio::test]
async fn i1339f_an_unmatched_report_beside_a_cancel_names_both() {
    let mem = run_aged(27_900);
    a_failed_b_passed(&mem, open("c", OWED)).await;
    invoked(&mem, 3, 0);
    let steps = vec![
        open("a", "finished in session 1"),
        open("b", "finished in session 2"),
        done("c", 5),
    ];
    let s3_ = ends_unmatched(&mem, 3, steps);
    mem.set_cancel("2026-12-16T13:59:30Z");
    next_slice(&mem, &s3_, 3).await;
    plan_delivery(&mem, &s3_, 3).await;
    let r = delivered(&mem);
    assert_eq!(
        r.summary().sentence(),
        format!(
            "{A_OF_3} `c` has no result: {UNMATCHED}. ham cancel stopped the report after 2 of 3 test commands had ended."
        ),
        "{r:?}"
    );
}

/// The words go behind the line that says where the commands ran, so the summary still reads that line.
#[tokio::test]
async fn i1339f_the_words_about_an_earlier_session_hide_no_line_of_agentd() {
    let ran_in = harness_protocol::direct::ran_in_line("/work", "/tmp/t");
    let mem = run_aged(27_900);
    let first = vec![failed("a"), open("b", OWED)];
    let s1 = ends(&mem, 1, Some(first), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let mut again = done("a", 3);
    again.output_tail = format!("{ran_in}\n3 passed\n");
    let s2 = ends(&mem, 2, Some(vec![again, failed("b")]), false);
    next_slice(&mem, &s2, 2).await;
    plan_delivery(&mem, &s2, 2).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[0].output_tail,
        format!("{ran_in}\nRUN AGAIN: it failed in session 1 before (exit 1)\n3 passed\n")
    );
    assert_eq!(r.steps[0].ran_in(), Some(("/work", "/tmp/t")));
}
