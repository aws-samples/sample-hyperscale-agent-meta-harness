//! Issue 1339: a command that the end of a report session stopped, when the setup steps in front of it had used most of that session. A whole
//! session was not what the command had, so the report says that the setup steps used the time, with the seconds of both.
#![allow(clippy::unwrap_used)]

use crate::common;
use agentd::direct::report::cancel::Cancel;
use agentd::direct::report::part::{GoesOn, ReportSession};
use agentd::direct::report::plan::{PlanNotes, PlannedStep};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, TimeEnd, run_planned_until, store};
use agentd::events::EventRecorder;
use harness_protocol::direct::{TestCommandSource, TestReport, TestStepRole};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The report of a session of `time_s` seconds that runs `setup` and then a test command that does not end.
async fn report(label: &str, setup: &str, time_s: u64) -> TestReport {
    let long = (TestStepRole::Test, "sleep 600");
    report_of(label, &[(TestStepRole::Setup, setup), long], time_s).await
}

/// The report of a session of `time_s` seconds that runs `commands`.
async fn report_of(label: &str, commands: &[(TestStepRole, &str)], time_s: u64) -> TestReport {
    report_with_limit(label, commands, time_s, 27_900).await
}

/// The same with `limit_s` seconds for one command.
async fn report_with_limit(
    label: &str,
    commands: &[(TestStepRole, &str)],
    time_s: u64,
    limit_s: u64,
) -> TestReport {
    let base = common::scratch(label);
    let (work, cwd) = (base.join("work"), base.join("checkout"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let env = RunEnv {
        sandbox: None,
        work,
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let step = |(role, command): &(TestStepRole, &str)| PlannedStep {
        role: *role,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    };
    let steps: Vec<PlannedStep> = commands.iter().map(step).collect();
    let settings = Settings {
        budget: Duration::from_secs(time_s),
        step: Duration::from_secs(limit_s),
        ..Settings::from_vars(&|_: &str| None)
    };
    let session = ReportSession {
        from: Some(1),
        longest: true,
    };
    let (done, status, reason) = run_planned_until(
        &env,
        &steps,
        &PlanNotes::default(),
        &cwd,
        &settings,
        TimeEnd::Deadline,
        &GoesOn::of(2, Some(session), true),
        Instant::now(),
        &Progress::new(EventRecorder::new("R1", "direct")),
        &[],
        &[],
        &Cancel::never(),
    )
    .await;
    TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status,
        reason,
        started_at: None,
        duration_ms: 1,
        steps: done,
        summary: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1339f_the_setup_steps_that_used_the_session_are_named_as_the_cause() {
    // The setup has 13 s more than it needs, and never leaves the command as much as it took itself.
    let r = report("i1339f-setup", "sleep 14", 27).await;
    let (setup, test) = (&r.steps[0], &r.steps[1]);
    assert_eq!(setup.exit_code, Some(0), "{r:?}");
    let why = format!(
        "the setup steps used {} s of the session and left {} s for it; its limit is 27900 s",
        setup.duration_ms / 1000,
        test.limit_s.unwrap()
    );
    assert_eq!(test.not_run_reason(), Some(why.as_str()), "{r:?}");
    assert_eq!(
        r.summary().sentence(),
        format!("NOT RUN: `sleep 600` ({why}).")
    );
    // It is a result, so it is not owed, and it stays when the report is stored without its outputs.
    let stored = store::without_outputs(&r);
    assert_eq!(stored.steps[1].not_run_reason(), Some(why.as_str()));
}

/// A guard, green before the change too: a setup that took little is not blamed.
#[tokio::test(flavor = "multi_thread")]
async fn i1339f_a_setup_that_took_little_is_not_blamed() {
    let r = report("i1339f-quick", "true", 20).await;
    let why = r.steps[1].not_run_reason().unwrap_or_default();
    assert!(
        why.starts_with("longer than a whole session can give: "),
        "{r:?}"
    );
}

/// The same for a setup step behind another one.
#[tokio::test(flavor = "multi_thread")]
async fn i1339f_a_setup_step_behind_a_long_one_is_not_said_to_be_too_long() {
    let setup = |command| (TestStepRole::Setup, command);
    let steps = [setup("sleep 14"), setup("sleep 600")];
    let r = report_of("i1339f-second", &steps, 27).await;
    let why = r.steps[1].not_run_reason().unwrap_or_default();
    assert!(why.starts_with("the setup steps used "), "{r:?}");
}

/// Issue 1514: the setup had less of the session than the command and still kept it from its limit: without the setup the command would have had
/// its 10 s, so it is not said to be longer than a whole session.
#[tokio::test(flavor = "multi_thread")]
async fn i1514_p9_a_setup_that_kept_the_command_from_its_limit_is_named() {
    let steps = [
        (TestStepRole::Setup, "sleep 4"),
        (TestStepRole::Test, "sleep 600"),
    ];
    let r = report_with_limit("i1514-setup", &steps, 12, 10).await;
    let why = r.steps[1].not_run_reason().unwrap_or_default();
    assert!(
        why.starts_with("the setup steps used ") && why.ends_with(" s for it; its limit is 10 s"),
        "{why}: {r:?}"
    );
}

/// No session gives the whole limit, by a little (27,705 s of 27,900 s), and the setup took far more than that little: it is the cause, also when it
/// had less than the command. The times here are scaled down: a session of 22 s and a limit of 23 s.
/// The limit is less than three times the setup, so no wait of a busy host between the two steps leaves the command as much as the setup took and
/// takes as much from the session: the setup stays the cause whatever that wait is, while time is left for the command (issue 1516).
#[tokio::test(flavor = "multi_thread")]
async fn i1514_p9_a_setup_that_took_more_than_the_session_lacks_is_named() {
    let steps = [
        (TestStepRole::Setup, "sleep 8"),
        (TestStepRole::Test, "sleep 600"),
    ];
    let r = report_with_limit("i1514-lacks", &steps, 22, 23).await;
    let why = r.steps[1].not_run_reason().unwrap_or_default();
    // The seconds are those the setup took here: on a busy host more than it slept (issue 1516).
    let used = r.steps[0].duration_ms / 1000;
    assert!(used >= 8, "{r:?}");
    let start = format!("the setup steps used {used} s ");
    assert!(why.starts_with(&start), "{why}: {r:?}");
}
