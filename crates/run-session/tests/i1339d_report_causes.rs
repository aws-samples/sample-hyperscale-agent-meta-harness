//! Issue 1339: the report sessions of a run when a command may be stopped by the end of a session. The number of commands without a result
//! bounds them; a command that never got a whole session says how long it had; and when no report session can follow, the report names the
//! cause (the image, the bundle) and never the run's deadline. One test merges what agentd's own report step made. The rig is that of
//! `i1339c_report_chain.rs`.
#![allow(clippy::unwrap_used)]

use crate::i1339c_report_chain::{
    OWED, commands, delivered, done, ends, invoked, next_slice, open, plan_delivery, plan_of,
    run_aged,
};
use crate::support::fakes::*;
use agentd::direct::report::cancel::Cancel;
use agentd::direct::report::part::{Earlier, GoesOn, ReportSession};
use agentd::direct::report::plan::{PlanNotes, PlannedStep};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, TimeEnd, run_planned_until};
use agentd::events::EventRecorder;
use harness_protocol::direct::{
    TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole,
};
use run_session::ops::SessionState;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BY_THE_IMAGE: &str = "the worker image of the run cannot make a report session";
const BY_THE_BUNDLE: &str =
    "the stored bundle of the session before it did not match the commit it delivered";

fn cut(command: &str, given: u32) -> TestStep {
    let mut s = open(
        command,
        &format!(
            "{OWED}: stopped after {given} s when this session ended, so it runs again from its start"
        ),
    );
    s.limit_s = Some(given);
    s
}

fn older_image(mem: &Mem) {
    mem.pin_run("v7", "7");
    mem.image_protocol("7", "1.89.0");
    *mem.0.run_image_protocol.lock().unwrap() = Some("1.89.0".to_string());
}

/// The session's turn-complete names a bundle that is not the one at its key.
fn other_bundle(session: &SessionState) -> SessionState {
    let mut s = session.clone();
    s.turn.as_mut().unwrap()["bundleUri"] = json!(format!("s3://{BUCKET}/runs/{RUN}/other"));
    s
}

/// Point 1, the bound. The engine session leaves three commands without a result, the first of them stopped by its end. Each report session
/// gives the first one its result and has the next one stopped, so three report sessions follow and no more.
#[tokio::test]
async fn i1339d_the_commands_without_a_result_bound_the_report_sessions() {
    let mem = run_aged(27_900);
    let names = ["a", "b", "c", "d"];
    let mut session = ends(
        &mem,
        1,
        Some(vec![
            done("a", 1),
            cut("b", 70),
            open("c", OWED),
            open("d", OWED),
        ]),
        true,
    );
    let mut n = 1;
    while next_slice(&mem, &session, n).await["continue"] == json!(true) {
        n += 1;
        assert!(
            n <= 4,
            "more report sessions than commands without a result"
        );
        invoked(&mem, n, 0);
        let first = n as usize - 1;
        let steps: Vec<TestStep> = names
            .iter()
            .enumerate()
            .map(|(i, name)| match i {
                i if i < first => open(name, &format!("finished in session {}", i + 1)),
                i if i == first => done(name, 1),
                i if i == first + 1 => cut(name, 90),
                _ => open(name, OWED),
            })
            .collect();
        session = ends(&mem, n, Some(steps), first + 1 < names.len());
    }
    assert_eq!(
        n, 4,
        "each command without a result gets its report session"
    );
    plan_delivery(&mem, &session, n).await;
    let r = delivered(&mem);
    assert_eq!(commands(&r), names);
    assert!(r.steps.iter().all(|s| s.exit_code == Some(0)), "{r:?}");
}

/// Point 1, the other side of the bound: a command that is stopped twice leaves as many open as before, so no further session starts, and
/// the report says how long it had and why it did not run again.
#[tokio::test]
async fn i1339d_a_command_stopped_twice_starts_no_further_session() {
    let mem = run_aged(27_900);
    let steps = |first: TestStep, given: u32| Some(vec![first, cut("b", given)]);
    let s1 = ends(&mem, 1, steps(done("a", 3), 70), true);
    assert_eq!(next_slice(&mem, &s1, 1).await["continue"], json!(true));
    invoked(&mem, 2, 0);
    let s2 = ends(&mem, 2, steps(open("a", "finished in session 1"), 80), true);
    assert_eq!(next_slice(&mem, &s2, 2).await["continue"], json!(false));
    assert!(plan_of(&mem, 3).await.is_none());
    plan_delivery(&mem, &s2, 2).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[1].not_run_reason(),
        Some(
            "stopped after 80 s, not run again: the report session before it got the report no further"
        ),
        "{r:?}"
    );
}

/// Point 3. The first command has its result and no report session can follow: the cause is named on each command, never the run's deadline.
#[tokio::test]
async fn i1339d_the_cause_that_no_report_session_follows_is_named() {
    for cause in [BY_THE_IMAGE, BY_THE_BUNDLE] {
        let mem = run_aged(27_900);
        let steps = vec![done("a", 3), cut("b", 27_705), open("c", OWED)];
        let s1 = ends(&mem, 1, Some(steps), true);
        let told = if cause == BY_THE_IMAGE {
            older_image(&mem);
            s1.clone()
        } else {
            other_bundle(&s1)
        };
        assert_eq!(next_slice(&mem, &told, 1).await["continue"], json!(false));
        plan_delivery(&mem, &s1, 1).await;
        let r = delivered(&mem);
        assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
        assert_eq!(r.reason, None, "{r:?}");
        assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
        assert_eq!(
            r.steps[1].not_run_reason(),
            Some(format!("stopped after 27705 s, not run again: {cause}").as_str())
        );
        assert_eq!(
            r.steps[2].not_run_reason(),
            Some(format!("not started: {cause}").as_str())
        );
        let words = r.summary().sentence();
        // The sentence keeps only the first characters of a reason: the cause has to fit whole, also behind the seconds of a stopped command.
        assert!(words.contains(cause), "{words}");
        assert!(
            !words.contains("deadline") && !words.contains("max_run_hours"),
            "{words}"
        );
    }
}

/// Point 3, a part in which no command has a result: the one sentence of the report names the cause too.
#[tokio::test]
async fn i1339d_the_cause_is_named_when_no_command_has_a_result() {
    for cause in [BY_THE_IMAGE, BY_THE_BUNDLE] {
        let mem = run_aged(27_900);
        let steps = vec![open("a", OWED), open("b", OWED)];
        let s1 = ends(&mem, 1, Some(steps), true);
        let told = if cause == BY_THE_IMAGE {
            older_image(&mem);
            s1.clone()
        } else {
            other_bundle(&s1)
        };
        next_slice(&mem, &told, 1).await;
        let p = plan_delivery(&mem, &s1, 1).await;
        assert_eq!(
            p["reportNote"],
            json!(format!("test report not made: {cause}")),
            "{p}"
        );
        let r = delivered(&mem);
        assert_eq!(r.status, TestReportStatus::NotRun, "{r:?}");
    }
}

/// Point 2: the run's own words say it when the first test command in a later checkout failed.
#[tokio::test]
async fn i1339d_the_run_says_that_the_first_command_in_a_new_checkout_failed() {
    for (code, more) in [
        (0, ""),
        (
            1,
            "; `test -f made` failed as the first test command in a new checkout, and commands before it ran in an earlier one",
        ),
    ] {
        let mem = run_aged(27_900);
        let steps = vec![done("touch made", 1), open("test -f made", OWED)];
        let s1 = ends(&mem, 1, Some(steps), true);
        next_slice(&mem, &s1, 1).await;
        invoked(&mem, 2, 0);
        let mut second = done("test -f made", 1);
        second.exit_code = Some(code);
        second.output_tail = "NEW CHECKOUT: the first test command of session 2, whose checkout is a new one\nmore\n".into();
        let steps = vec![open("touch made", "finished in session 1"), second];
        let s2 = ends(&mem, 2, Some(steps), false);
        next_slice(&mem, &s2, 2).await;
        let p = plan_delivery(&mem, &s2, 2).await;
        assert_eq!(
            p["reportNote"],
            json!(format!(
                "the test report was made in 2 sessions of the run{more}"
            )),
            "{p}"
        );
    }
}

/// Point 3, a session that had no time to begin its report and whose bundle did not match: the cause is named there too.
#[tokio::test]
async fn i1339d_a_report_that_never_began_names_the_bundle_that_did_not_match() {
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, None, true);
    next_slice(&mem, &other_bundle(&s1), 1).await;
    let p = plan_delivery(&mem, &s1, 1).await;
    assert_eq!(
        p["reportNote"],
        json!(format!("test report not made: {BY_THE_BUNDLE}")),
        "{p}"
    );
}

/// A command that session 1 stopped and session 2 had no time to start is never said to have not started: it keeps the seconds it had.
#[tokio::test]
async fn i1339d_a_command_stopped_in_an_earlier_session_is_not_said_to_have_never_started() {
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, Some(vec![done("a", 3), cut("b", 70)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let steps = vec![open("a", "finished in session 1"), open("b", OWED)];
    let s2 = ends(&mem, 2, Some(steps), true);
    next_slice(&mem, &s2, 2).await;
    plan_delivery(&mem, &s2, 2).await;
    let r = delivered(&mem);
    let why = r.steps[1].not_run_reason().unwrap_or_default();
    assert!(why.starts_with("stopped after 70 s"), "{r:?}");
}

/// Point 2: a command that was listed as not run made no file, so the first command that runs in a later checkout misses nothing of it.
#[tokio::test]
async fn i1339d_a_command_that_did_not_run_is_no_command_of_an_earlier_checkout() {
    let mem = run_aged(27_900);
    let none = "docker is not installed here";
    let s1 = ends(&mem, 1, Some(vec![open("a", none), open("b", OWED)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let mut second = done("b", 1);
    second.exit_code = Some(1);
    let steps = vec![open("a", "finished in session 1"), second];
    let s2 = ends(&mem, 2, Some(steps), false);
    next_slice(&mem, &s2, 2).await;
    let p = plan_delivery(&mem, &s2, 2).await;
    assert!(!p["reportNote"].to_string().contains("new checkout"), "{p}");
}

fn planned(command: String) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command,
        logged: None,
        install: None,
        fallback: None,
    }
}

/// What agentd's report step makes of `steps` when the session has `time_s` seconds for it.
async fn made_by_agentd(
    dir: &Path,
    steps: &[PlannedStep],
    goes_on: &GoesOn,
    time_s: u64,
) -> TestReport {
    made_with_secrets(dir, steps, goes_on, time_s, &[]).await
}

/// [`made_by_agentd`] with the values the report hides.
async fn made_with_secrets(
    dir: &Path,
    steps: &[PlannedStep],
    goes_on: &GoesOn,
    time_s: u64,
    secrets: &[String],
) -> TestReport {
    let (work, cwd) = (dir.join("work"), dir.join("checkout"));
    for d in [&work, &cwd] {
        std::fs::create_dir(d).unwrap();
    }
    let env = RunEnv {
        work,
        run_as: None,
        sandbox: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: Default::default(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let settings = Settings {
        enabled: true,
        budget: Duration::from_secs(time_s),
        step: Duration::from_secs(27_900),
        tail: 4 * 1024 * 1024,
        guess_workspace: false,
        guess_build: None,
    };
    let (done, status, reason) = run_planned_until(
        &env,
        steps,
        &PlanNotes::default(),
        &cwd,
        &settings,
        TimeEnd::Deadline,
        goes_on,
        Instant::now(),
        &Progress::new(EventRecorder::new(RUN, "direct")),
        &[],
        secrets,
        &Cancel::never(),
    )
    .await;
    let mut r = TestReport::without_steps(RUN, HEAD, status, reason);
    r.steps = done;
    r
}

/// A command that ran again, printed much and had a whole session still says that it ran again: the cut of its output takes no line of agentd.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_a_loud_command_longer_than_a_session_still_says_that_it_ran_again() {
    let dir = tempfile::tempdir().unwrap();
    let loud = [planned(
        "head -c 100000 /dev/zero | tr '\\0' '\\n'; sleep 600".into(),
    )];
    let session = ReportSession {
        from: Some(1),
        longest: true,
    };
    let mut goes_on = GoesOn::of(2, Some(session), true);
    let mut first = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
    first.steps = vec![cut(&loud[0].command, 70)];
    goes_on.after(
        &loud,
        Earlier::Part {
            from: 1,
            report: Box::new(first),
        },
    );
    let r = made_by_agentd(dir.path(), &loud, &goes_on, 15).await;
    let step = &r.steps[0];
    let why = step.not_run_reason().unwrap_or_default();
    assert!(why.starts_with("longer than a whole session"), "{why}");
    assert!(
        step.output_tail.contains("RUN AGAIN: stopped after 70 s"),
        "the line is gone; {} bytes are left",
        step.output_tail.len()
    );
}

/// The session that was to run a stopped command again was lost: whether it ran there is not known, so the report does not say that it did not.
#[tokio::test]
async fn i1339d_a_lost_session_is_not_said_to_have_left_the_stopped_command_alone() {
    let mem = run_aged(27_900);
    let s1 = ends(&mem, 1, Some(vec![done("a", 3), cut("b", 70)]), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let lost = SessionState {
        turn: None,
        failure: None,
    };
    plan_delivery(&mem, &lost, 2).await;
    let r = delivered(&mem);
    assert_eq!(
        r.steps[1].not_run_reason(),
        Some(
            "stopped after 70 s, no later result: the report session ended before it: the session left no result"
        ),
        "{r:?}"
    );
}

/// The stored cause is read by a later and an earlier build: a word this build does not know is no failure of the delivery.
#[test]
fn i1339d_a_stored_cause_of_another_build_is_read() {
    use run_session::report_session::NoReportSession;
    for (word, cause) in [
        ("image", NoReportSession::Image),
        ("bundle", NoReportSession::Bundle),
        ("no-base", NoReportSession::NoBase),
        ("time", NoReportSession::Time),
        ("a-later-cause", NoReportSession::Unknown),
    ] {
        let read: NoReportSession = serde_json::from_value(json!(word)).unwrap();
        assert_eq!(read, cause);
    }
}

/// The output of a stopped command is cut, and a value the report hides may lie across the cut: no part of it stays.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_the_cut_of_a_stopped_commands_output_leaves_no_part_of_a_hidden_value() {
    let dir = tempfile::tempdir().unwrap();
    // Made here, so no value of this form is in the file: 40 characters, and the cut at 8 KiB from the end falls in their middle.
    let hidden: String = ('a'..='z').cycle().take(40).collect();
    let behind = 8 * 1024 - 20;
    let command = format!(
        "head -c 9000 /dev/zero | tr '\\0' '#'; printf %s {hidden}; head -c {behind} /dev/zero | tr '\\0' '#'; sleep 600"
    );
    let r = made_with_secrets(
        dir.path(),
        &[planned(command)],
        &GoesOn::of(1, None, true),
        15,
        std::slice::from_ref(&hidden),
    )
    .await;
    let output = r.steps[0].output_tail.split_once('\n').unwrap().1;
    assert!(output.contains("####"), "it printed: {}", output.len());
    let left: String = output.chars().filter(char::is_ascii_lowercase).collect();
    assert_eq!(left, "", "a part of the hidden value stayed");
}

/// The first command that runs in the new checkout carries the line, also when a command before it could not run here.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_the_line_of_a_new_checkout_is_on_the_first_command_that_ran() {
    let dir = tempfile::tempdir().unwrap();
    let steps = [
        planned("touch made".into()),
        planned("no-such-program-here --all".into()),
        planned("test -f made".into()),
    ];
    let mut first = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
    first.steps = vec![
        done("touch made", 1),
        open("no-such-program-here --all", OWED),
        open("test -f made", OWED),
    ];
    let session = ReportSession {
        from: Some(1),
        longest: true,
    };
    let mut goes_on = GoesOn::of(2, Some(session), false);
    goes_on.after(
        &steps,
        Earlier::Part {
            from: 1,
            report: Box::new(first),
        },
    );
    let r = made_by_agentd(dir.path(), &steps, &goes_on, 600).await;
    assert!(r.steps[1].is_not_run(), "{r:?}");
    assert!(!r.steps[1].output_tail.contains("NEW CHECKOUT"), "{r:?}");
    assert_eq!(r.steps[2].exit_code, Some(1), "{r:?}");
    assert!(
        r.steps[2]
            .output_tail
            .contains("commands before it ran in an earlier checkout"),
        "{r:?}"
    );
}

/// A stopped command that printed much keeps its mark when the report is cut to its size: long outputs are cut from their start, where the
/// mark is, and a command without it would be neither owed nor finished.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_a_stopped_command_keeps_its_mark_when_the_report_is_cut() {
    let dir = tempfile::tempdir().unwrap();
    let loud = planned("head -c 3000000 /dev/zero | tr '\\0' '\\n'; sleep 600".into());
    let mut made = made_by_agentd(dir.path(), &[loud], &GoesOn::of(1, None, true), 15).await;
    let given = made.steps[0].limit_s.unwrap();
    for _ in 0..6 {
        let mut other = done("other", 1);
        other.output_tail = "\n".repeat(3_000_000);
        made.steps.push(other);
    }
    let cut_report = made.bounded();
    assert_eq!(
        cut_report.steps[0].not_run_reason(),
        cut("", given).not_run_reason(),
        "{} bytes are left of its output",
        cut_report.steps[0].output_tail.len()
    );
}

/// The two halves together: agentd's report step makes the part of each session, with a real command that the end of the first one stops,
/// and run-session makes the one report of them.
#[tokio::test(flavor = "multi_thread")]
async fn i1339d_a_report_that_agentd_made_over_two_sessions_is_merged() {
    let dir = tempfile::tempdir().unwrap();
    let quick = dir.path().join("quick");
    let steps = [
        planned("echo '3 passed in 1s'".into()),
        planned(format!(
            "test -f {} || sleep 600; echo '4 passed in 1s'",
            quick.display()
        )),
        planned("echo '5 passed in 1s'".into()),
    ];
    let folder = |name: &str| {
        let d = dir.path().join(name);
        std::fs::create_dir(&d).unwrap();
        d
    };
    let mem = run_aged(27_900);
    let mut first = TestReport::without_steps(RUN, HEAD, TestReportStatus::NotRun, None);
    // On a machine too slow to start the second command in that time, a longer session is tried.
    for (name, time_s) in [("s1", 15), ("s1-longer", 120)] {
        first = made_by_agentd(&folder(name), &steps, &GoesOn::of(1, None, true), time_s).await;
        if first.steps[1].limit_s.is_some() {
            break;
        }
    }
    let given = first.steps[1].limit_s.unwrap_or(0);
    assert_eq!(
        first.steps[1].not_run_reason(),
        cut("", given).not_run_reason(),
        "the end of the session stopped it: {first:?}"
    );
    let s1 = ends(&mem, 1, Some(first.steps.clone()), true);
    assert_eq!(next_slice(&mem, &s1, 1).await["continue"], json!(true));
    invoked(&mem, 2, 0);
    std::fs::write(&quick, b"").unwrap();
    let session = ReportSession {
        from: Some(1),
        longest: true,
    };
    let mut goes_on = GoesOn::of(2, Some(session), false);
    goes_on.after(
        &steps,
        Earlier::Part {
            from: 1,
            report: Box::new(first.clone()),
        },
    );
    let second = made_by_agentd(&folder("s2"), &steps, &goes_on, 600).await;
    let s2 = ends(&mem, 2, Some(second.steps), false);
    next_slice(&mem, &s2, 2).await;
    let p = plan_delivery(&mem, &s2, 2).await;
    let r = delivered(&mem);
    // A printed line gives no count (issue 1543): the output says which command each step is.
    for (step, passed) in r.steps.iter().zip(["3 passed", "4 passed", "5 passed"]) {
        assert_eq!((step.exit_code, step.counts), (Some(0), None), "{r:?}");
        assert!(step.output_tail.contains(passed), "{r:?}");
    }
    assert!(
        r.steps[1].output_tail.contains(&format!(
            "RUN AGAIN: stopped after {given} s when session 1 ended; it ran again from its start in session 2"
        )),
        "{r:?}"
    );
    assert_eq!(
        p["reportNote"],
        json!("the test report was made in 2 sessions of the run"),
        "{p}"
    );
}
