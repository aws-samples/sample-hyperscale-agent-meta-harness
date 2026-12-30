//! Issue 1339: what a report session says of the sessions before it. A command that the end of an earlier session stopped runs again from its
//! start, as the first one, and says how long it had. The first test command in a later checkout says that the checkout is a new one and, when
//! it fails, that commands before it ran in an earlier one. A cancel in the setup steps that run again counts the results that earlier
//! sessions kept. The rig is that of `i1339c_report_goes_on.rs`.
#![allow(clippy::unwrap_used)]

use crate::direct_support::{Direct, RUN};
use crate::i1339c_report_goes_on::{
    command, cut_after, engine_session, finished, log_of, not_run_with, owed, part, ran,
    report_session, report_t, run, settings,
};
use crate::i1494_cancel_report::{Controls, Cue, cancel_when, cue, ended_event, raise};
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::ReportHook;
use harness_protocol::direct::{TestStep, TestStepRole, s3 as keys};
use std::sync::Arc;

const NEW_CHECKOUT: &str =
    "NEW CHECKOUT: the first test command of session 2, whose checkout is a new one";
const EARLIER: &str =
    "commands before it ran in an earlier checkout, so a file they made is not in this one";

fn cut(command: &str, given: u32) -> TestStep {
    TestStep {
        output_tail: format!("NOT RUN: {}\nhalf of its output", cut_after(given)),
        ..owed(TestStepRole::Test, command)
    }
}

/// Session 2, which goes on from the part `steps` that session 1 stored.
async fn second_session(file: &str, steps: Vec<TestStep>) -> Direct {
    let (d1, _) = engine_session("true\n", 3_600, 300).await;
    let (d, head) = report_session(&d1, (2, 1), file, 3_600, 27_900, true).await;
    d.aws
        .put(&keys::test_report_key_t(RUN, 1), part(&head, steps));
    d
}

async fn run_with(d: &Direct, cue: Cue) {
    let hooks = Hooks::new(vec![
        Arc::new(cue) as Arc<dyn DirectHook>,
        Arc::new(ReportHook::new(settings())) as Arc<dyn DirectHook>,
    ]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
}

/// Point 1: the command that was stopped is the first command of the next report session, and its line says that it runs again and why.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_a_command_the_end_of_a_session_stopped_runs_first_and_says_so() {
    let log = log_of("i1339d-cut");
    let (one, two, three) = (
        command(&log, "one", 0, 3),
        command(&log, "two", 0, 4),
        command(&log, "three", 0, 5),
    );
    let steps = vec![
        finished(TestStepRole::Test, &one, Some(3)),
        cut(&two, 70),
        owed(TestStepRole::Test, &three),
    ];
    let d = second_session(&format!("{one}\n{two}\n{three}\n"), steps).await;
    let complete = run(&d).await;
    assert_eq!(ran(&log), ["two", "three"], "{:?}", d.log.lines());
    assert_eq!(complete.report_owed, None, "{complete:?}");
    let r = report_t(&d, 2);
    not_run_with(&r.steps[0], "finished in session 1");
    assert!(
        r.steps[1].output_tail.contains(&format!("{} passed", 4)),
        "{r:?}"
    );
    let line = "RUN AGAIN: stopped after 70 s when session 1 ended; it ran again from its start in session 2, whose checkout is a new one";
    assert!(r.steps[1].output_tail.contains(line), "{r:?}");
    assert!(!r.steps[2].output_tail.contains("RUN AGAIN"), "{r:?}");
}

/// Point 2: a command that needs a file an earlier command made fails in the new checkout, and the report says why that can be. Only the
/// first test command of the session carries the line.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_the_first_test_command_that_fails_in_a_new_checkout_names_the_earlier_one() {
    let log = log_of("i1339d-needs");
    let one = "touch made-by-one";
    let two = "test -f made-by-one";
    let three = command(&log, "three", 0, 5);
    let steps = vec![
        finished(TestStepRole::Test, one, None),
        owed(TestStepRole::Test, two),
        owed(TestStepRole::Test, &three),
    ];
    let d = second_session(&format!("{one}\n{two}\n{three}\n"), steps).await;
    run(&d).await;
    let r = report_t(&d, 2);
    assert_eq!(r.steps[1].exit_code, Some(1), "{r:?}");
    assert!(
        r.steps[1]
            .output_tail
            .lines()
            .any(|l| l == format!("{NEW_CHECKOUT}; {EARLIER}")),
        "{r:?}"
    );
    assert!(!r.steps[2].output_tail.contains("NEW CHECKOUT"), "{r:?}");
}

/// Point 2: one that passes says only that the checkout is a new one.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_the_first_test_command_in_a_new_checkout_says_so() {
    let log = log_of("i1339d-new");
    let (one, two) = (command(&log, "one", 0, 3), command(&log, "two", 0, 4));
    let steps = vec![
        finished(TestStepRole::Test, &one, Some(3)),
        owed(TestStepRole::Test, &two),
    ];
    let d = second_session(&format!("{one}\n{two}\n"), steps).await;
    run(&d).await;
    let r = report_t(&d, 2);
    assert_eq!(r.steps[1].exit_code, Some(0), "{r:?}");
    assert!(
        r.steps[1].output_tail.lines().any(|l| l == NEW_CHECKOUT),
        "{r:?}"
    );
}

/// Point 4: the cancel comes while the setup step runs again. The command that session 1 finished keeps its result, so the notice counts it
/// and never says that no result is saved.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_a_cancel_in_the_repeated_setup_counts_what_earlier_sessions_kept() {
    let log = log_of("i1339d-cancel");
    let setup = format!("echo setup >> {}; sleep 600", log.display());
    let (one, two) = (command(&log, "one", 0, 3), command(&log, "two", 0, 4));
    let steps = vec![
        finished(TestStepRole::Setup, &setup, None),
        finished(TestStepRole::Test, &one, Some(3)),
        owed(TestStepRole::Test, &two),
    ];
    let d = second_session(&format!("setup: {setup}\n{one}\n{two}\n"), steps).await;
    let controls: Controls = Arc::default();
    let began = log.clone();
    let raised = cancel_when(&controls, move || !ran(&began).is_empty());
    run_with(&d, cue(&controls)).await;
    assert!(raised.lock().unwrap().is_some(), "the cancel came");
    assert_eq!(ran(&log), ["setup"]);
    assert_eq!(
        ended_event(&d).1,
        "Stopped by ham cancel: 1 of 3 commands had finished; the report is saved with the run."
    );
    let r = report_t(&d, 2);
    assert_eq!(r.steps.len(), 3, "{r:?}");
    not_run_with(&r.steps[0], "stopped by ham cancel");
    not_run_with(&r.steps[1], "finished in session 1");
    not_run_with(&r.steps[2], "not started: the run was cancelled");
    assert_eq!(d.aws.complete()[0].report_owed, None);
}

/// Point 4, the cancel that is there before the report session begins its report: the same count, from what session 1 stored.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_a_cancel_before_the_report_session_starts_a_command_counts_them_too() {
    let log = log_of("i1339d-cancel-first");
    let (one, two) = (command(&log, "one", 0, 3), command(&log, "two", 0, 4));
    let steps = vec![
        finished(TestStepRole::Test, &one, Some(3)),
        owed(TestStepRole::Test, &two),
    ];
    let d = second_session(&format!("{one}\n{two}\n"), steps).await;
    let controls: Controls = Arc::default();
    let mut cue = cue(&controls);
    cue.at_report = Some(Box::new(|_, c| raise(c)));
    run_with(&d, cue).await;
    assert!(ran(&log).is_empty(), "{:?}", ran(&log));
    assert_eq!(
        ended_event(&d).1,
        "Stopped by ham cancel: 1 of 2 commands had finished; the report is saved with the run."
    );
}

/// A command that session 1 listed as not run did not finish there: its mark says only where its line is, no command ran before the first one
/// of the new checkout, and a cancel does not count it as finished.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_a_command_an_earlier_session_listed_as_not_run_is_not_said_to_have_finished() {
    let log = log_of("i1339d-not-run");
    let one = "docker compose up";
    let two = "test -f made-by-one";
    let mut first = owed(TestStepRole::Test, one);
    first.output_tail = "NOT RUN: docker is not installed here".into();
    let steps = vec![first, owed(TestStepRole::Test, two)];
    let d = second_session(&format!("{one}\n{two}\n"), steps).await;
    run(&d).await;
    let r = report_t(&d, 2);
    not_run_with(&r.steps[0], "listed in session 1");
    assert!(!r.steps[1].output_tail.contains("NEW CHECKOUT"), "{r:?}");

    let three = command(&log, "three", 0, 5);
    let mut listed = owed(TestStepRole::Test, one);
    listed.output_tail = "NOT RUN: listed in session 1".into();
    let steps = vec![
        listed,
        finished(TestStepRole::Test, two, None),
        owed(TestStepRole::Test, &three),
    ];
    let d = second_session(&format!("{one}\n{two}\n{three}\n"), steps).await;
    let controls: Controls = Arc::default();
    let mut cue = cue(&controls);
    cue.at_report = Some(Box::new(|_, c| raise(c)));
    run_with(&d, cue).await;
    assert_eq!(
        ended_event(&d).1,
        "Stopped by ham cancel: 1 of 3 commands had finished; the report is saved with the run."
    );
}
