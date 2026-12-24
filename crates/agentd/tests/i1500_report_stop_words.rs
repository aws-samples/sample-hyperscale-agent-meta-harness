//! Issue 1500: the steps agentd stores for a report that something stopped after a command had failed give the sentence what it needs: the
//! failure first, then what stopped the report, with the count of every test command. The steps run through the module's own `run_steps`; the
//! cancel is in `i1494_cancel_report.rs` and `i1494fix_cancel_words.rs`.
#![allow(clippy::unwrap_used)]

use crate::i1296_report_no_shared_budget::{report_of, stage_with_step};
use agentd::direct::report::Settings;
use harness_protocol::direct::TestReportStatus;
use std::time::Duration;

const PASS: &str = "echo \"5 passed in 1s\"";

#[tokio::test(flavor = "multi_thread")]
async fn i1500_a_full_disk_after_a_failure_is_named_with_every_command() {
    let command = format!(
        "sh -c 'exit 1'\nsh -c 'echo \"error: No space left on device (os error 28)\"; exit 101'\n{PASS}\n{PASS}\n"
    );
    let settings = Settings::from_vars(&stage_with_step("30"));
    let r = report_of("i1500-disk", &command, settings, 0).await;
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(
        r.summary().sentence(),
        "1 of 4 test commands failed in a clean checkout. `sh -c 'exit 1'` exited 1; its test counts could not be read. A full disk stopped the report after 1 of 4 test commands had ended.",
        "{r:?}"
    );
}

/// The first command fails and something it started keeps its output open, so the report reads it for the half second of its drain; the
/// stage's overall time has ended by then, before the next command starts.
#[tokio::test(flavor = "multi_thread")]
async fn i1500_the_stage_time_after_a_failure_is_named_with_every_command() {
    let command = format!("setsid sleep 3 & exit 1\n{PASS}\n{PASS}\n");
    let settings = Settings {
        budget: Duration::from_millis(400),
        ..Settings::from_vars(&stage_with_step("30"))
    };
    let r = report_of("i1500-between", &command, settings, 0).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(r.steps[0].exit_code, Some(1), "{r:?}");
    assert_eq!(
        r.summary().sentence(),
        "1 of 3 test commands failed in a clean checkout. `setsid sleep 3 & exit 1` exited 1; its test counts could not be read. The report's overall time limit ended the report after 1 of 3 test commands had ended.",
        "{r:?}"
    );
}

/// The stage's overall time runs out under the second command: the commands behind it are listed as not run with that time, as they are when it
/// runs out between two commands, so the line counts them.
#[tokio::test(flavor = "multi_thread")]
async fn i1500_the_commands_behind_one_the_stage_time_stopped_are_listed_and_counted() {
    let command = format!("sh -c 'exit 1'\nsleep 30\n{PASS}\n{PASS}\n");
    let settings = Settings {
        budget: Duration::from_millis(2_000),
        ..Settings::from_vars(&stage_with_step("30"))
    };
    let r = report_of("i1500-under", &command, settings, 0).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("a command was stopped when the report's overall time ran out")
    );
    assert_eq!(r.steps.len(), 4, "{r:?}");
    for later in &r.steps[2..] {
        assert_eq!(
            later.not_run_reason(),
            Some("the report's overall time ran out before it started"),
            "{later:?}"
        );
    }
    let sentence = r.summary().sentence();
    assert!(
        sentence.contains(
            " The report's overall time limit ended the report after 1 of 4 test commands had ended. Commands that finished: `sh -c 'exit 1'` exited 1; counts not read."
        ),
        "{sentence}"
    );
}
