//! Issue 1500: the steps agentd stores for a report that something stopped after a command had failed give the sentence what it needs: the
//! failure first, then what stopped the report, with the count of every test command. The steps run through the module's own `run_steps`; the
//! cancel is in `i1494_cancel_report.rs` and `i1494fix_cancel_words.rs`.
#![allow(clippy::unwrap_used)]

use crate::common;
use crate::i1296_report_no_shared_budget::{report_of, stage_with_step};
use agentd::direct::report::{REPORT_CLOCK, ReportClock, Settings};
use harness_protocol::direct::{TestReport, TestReportStatus};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const PASS: &str = "echo \"5 passed in 1s\"";
/// The overall time of the stage in the tests of its end: more than any host needs for the commands in front of it.
const OVERALL: Duration = Duration::from_secs(30);

/// The second command fills the disk, as the figures of a stand-in show it (issue 1346: the words alone do not count as a full disk, and the
/// commands behind them run).
#[tokio::test(flavor = "multi_thread")]
async fn i1500_a_full_disk_after_a_failure_is_named_with_every_command() {
    let filled = common::scratch("i1500-disk-figures").join("filled");
    let command = format!(
        "sh -c 'exit 1'\nsh -c 'touch {}; echo \"error: No space left on device (os error 28)\"; exit 101'\n{PASS}\n{PASS}\n",
        filled.display()
    );
    let settings = Settings::from_vars(&stage_with_step("30"));
    let r = common::on_a_disk_filled_by(&filled, report_of("i1500-disk", &command, settings, 0));
    let r = r.await;
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(
        r.summary().sentence(),
        "1 of 4 test commands failed in a clean checkout. `sh -c 'exit 1'` exited 1; its test counts could not be read. A full disk stopped the report after 1 of 4 test commands had ended.",
        "{r:?}"
    );
}

/// The report of `command` with an overall time of 30 s, of which nothing is spent until the file `failed` is there and `spent` from then on: how
/// fast the host is decides nothing (issue 1514).
async fn report_on_a_clock(
    label: &str,
    command: &str,
    failed: &Path,
    spent: Duration,
) -> TestReport {
    let settings = Settings {
        budget: OVERALL,
        ..Settings::from_vars(&stage_with_step("30"))
    };
    let failed = failed.to_path_buf();
    let clock: ReportClock = Arc::new(move |_| match failed.exists() {
        true => spent,
        false => Duration::ZERO,
    });
    REPORT_CLOCK
        .scope(clock, report_of(label, command, settings, 0))
        .await
}

/// The first command fails and something it started keeps its output open, so the report reads it for the half second of its drain; the
/// stage's overall time has ended by then, before the next command starts.
#[tokio::test(flavor = "multi_thread")]
async fn i1500_the_stage_time_after_a_failure_is_named_with_every_command() {
    let failed = common::scratch("i1500-between-clock").join("failed");
    let fails = format!("setsid sleep 3 & touch {}; exit 1", failed.display());
    let command = format!("{fails}\n{PASS}\n{PASS}\n");
    let r = report_on_a_clock("i1500-between", &command, &failed, OVERALL).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(r.steps[0].exit_code, Some(1), "{r:?}");
    assert_eq!(
        r.summary().sentence(),
        format!(
            "1 of 3 test commands failed in a clean checkout. `{fails}` exited 1; its test counts could not be read. The report's overall time limit ended the report after 1 of 3 test commands had ended."
        ),
        "{r:?}"
    );
}

/// The stage's overall time runs out under the second command, which gets the second that is left of it: the commands behind it are listed as
/// not run with that time, as they are when it runs out between two commands, so the line counts them.
#[tokio::test(flavor = "multi_thread")]
async fn i1500_the_commands_behind_one_the_stage_time_stopped_are_listed_and_counted() {
    let failed = common::scratch("i1500-under-clock").join("failed");
    let fails = format!("sh -c 'touch {}; exit 1'", failed.display());
    let command = format!("{fails}\nsleep 30\n{PASS}\n{PASS}\n");
    let spent = OVERALL - Duration::from_secs(1);
    let r = report_on_a_clock("i1500-under", &command, &failed, spent).await;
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
        sentence.contains(&format!(
            " The report's overall time limit ended the report after 1 of 4 test commands had ended. Commands that finished: `{fails}` exited 1; counts not read."
        )),
        "{sentence}"
    );
}
