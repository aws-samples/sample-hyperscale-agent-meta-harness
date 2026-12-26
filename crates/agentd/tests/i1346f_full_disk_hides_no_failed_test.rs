//! Issue 1346: a full disk never hides a failed test. A command that ran and failed on it keeps its exit code and its counts and is never listed
//! as not run for want of a sentence: also behind a failed install, and in a report that a time limit ended. "Full" is said only of a volume
//! that had no room left; one below its mark "was short of room", keeps the later commands running, and leaves the exit code of a command
//! without failed tests in its reason.
//!
//! The figures are those of the stand-in of `i1346d_report_full_disk.rs`, which a command changes by writing a small file.
#![allow(clippy::unwrap_used)]

use crate::common;
use crate::i1346d_report_full_disk::Figures;
use agentd::direct::report::plan::{Install, PlannedStep};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::volumes::{DISK_RULE, DiskRule, Volume, VolumeProbe};
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStepRole,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

const INODES: &str = "400000 of 500000 inodes free on the report's volume";

fn step(role: TestStepRole, command: &str) -> PlannedStep {
    PlannedStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        logged: None,
        install: (role == TestStepRole::Setup).then_some(Install::Node),
        fallback: None,
    }
}

fn test(command: &str) -> PlannedStep {
    step(TestStepRole::Test, command)
}

/// [`Figures`] that writes a line in the file `<figures>.seen` each time it reads an empty volume.
#[derive(Debug)]
struct Seen(Figures);

impl VolumeProbe for Seen {
    fn read(&self, path: &Path) -> Option<Volume> {
        let volume = self.0.read(path)?;
        if volume.free == 0 {
            use std::io::Write;
            let seen = self.0.file.with_extension("seen");
            let mut options = std::fs::OpenOptions::new();
            let mut file = options.create(true).append(true).open(seen).unwrap();
            file.write_all(b"empty\n").unwrap();
        }
        Some(volume)
    }
}

/// The shell words that wait until the empty volume was read twice while the command runs. The report reads it once a second, each reading kept
/// before the next is made, and once when the command names the full disk, a reading that its end waits for. So of any two readings one is kept:
/// however slow the host is, the command goes on only then.
const UNTIL_READ: &str = "until test \"$(wc -l < $F.seen)\" -ge 2; do sleep 0.1; done 2>/dev/null";

/// The time of a command that is to end by itself: a slow host does not reach it.
const ROOM_S: u32 = 300;

async fn report(label: &str, scripts: &[(&str, &str)], steps: Vec<PlannedStep>) -> TestReport {
    report_within(ROOM_S, label, scripts, steps).await
}

/// The report of `steps`, run in a folder that holds `scripts` (name and text, `$F` for the file of the figures), each command with `limit_s`.
async fn report_within(
    limit_s: u32,
    label: &str,
    scripts: &[(&str, &str)],
    steps: Vec<PlannedStep>,
) -> TestReport {
    let base = common::scratch(label);
    let (root, work, figures) = (base.join("tree"), base.join("work"), base.join("figures"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(&figures, "5000 400000").unwrap();
    for (name, text) in scripts {
        let text = text.replace("$F", &figures.display().to_string());
        std::fs::write(root.join(name), text).unwrap();
    }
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
    let settings =
        Settings::from_vars(&|k: &str| (k == "AGENTD_REPORT_STEP_S").then(|| limit_s.to_string()));
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let now = Instant::now();
    let run = run_steps(&env, &steps, &root, &settings, now, &progress, &[], &[]);
    let rule = DiskRule {
        probe: Arc::new(Seen(Figures {
            file: figures,
            shm: None,
        })),
        low_mb: 512,
    };
    let (steps, status, reason) = DISK_RULE.scope(rule, run).await;
    let r = TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status,
        reason,
        started_at: None,
        duration_ms: 1,
        steps,
        summary: None,
    };
    r.validate("R1", &"a".repeat(40)).unwrap();
    r
}

fn counts(passed: u32, failed: u32) -> Option<TestCounts> {
    Some(TestCounts {
        passed,
        failed,
        skipped: 0,
    })
}

/// The install fails for a reason of its own, and the tests that do not need it fail on a full disk: they ran, and the line has their counts.
#[tokio::test(flavor = "multi_thread")]
async fn i1346f_failed_tests_on_a_full_disk_behind_a_failed_install_are_on_the_line() {
    let full = "echo '0 400000' > $F; echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1";
    let steps = vec![step(TestStepRole::Setup, "sh npm-ci"), test("sh unit")];
    let scripts = [("npm-ci", "echo 'npm error 404'; exit 1"), ("unit", full)];
    let r = report("i1346f-install", &scripts, steps).await;
    assert_eq!(
        (r.steps[1].exit_code, r.steps[1].counts),
        (Some(1), counts(1, 2))
    );
    assert_eq!(
        r.summary().sentence(),
        format!(
            "Setup `sh npm-ci` exited 1 in a clean checkout, so the test commands ran without it; the runner reported 1 passed, 2 failed. The disk was full when `sh unit` failed, with 0 of 8000 MiB and {INODES}."
        ),
        "{r:?}"
    );
    assert_eq!(
        r.summary().steps_run,
        2,
        "the setup and the test command ran"
    );
}

/// Tests fail while the disk is full, the command makes room again, and the command behind it reaches its limit: the line has both.
#[tokio::test(flavor = "multi_thread")]
async fn i1346f_failed_tests_on_a_full_disk_before_a_command_at_its_limit_are_on_the_line() {
    let full = format!(
        "echo '0 400000' > $F; echo 'No space left on device'; echo '0 passed, 3 failed in 0.01s'; {UNTIL_READ}; echo '5000 400000' > $F; exit 1"
    );
    let steps = vec![test("sh unit"), test("sleep 600")];
    // One limit holds for both: the first command needs about a second of it, the second one reaches it.
    let r = report_within(20, "i1346f-limit", &[("unit", &full)], steps).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(
        (r.steps[0].exit_code, r.steps[0].counts),
        (Some(1), counts(0, 3))
    );
    let s = r.summary();
    assert_eq!(
        s.sentence(),
        format!(
            "`sh unit` failed in a clean checkout. `sleep 600` timed out after 20 s; the commands that finished are listed in the report. Commands that finished: `sh unit` exited 1 with 0 passed, 3 failed of 3. The disk was full while `sh unit` ran, with 0 of 8000 MiB and {INODES}."
        ),
        "{r:?}"
    );
    let outcomes = s.test_command_outcomes.unwrap();
    assert_eq!((outcomes.run, outcomes.failed), (2, 2));
}

/// A volume below its mark that still has room was short of room, not full, and the commands behind it run.
#[tokio::test(flavor = "multi_thread")]
async fn i1346f_a_volume_that_still_has_room_is_not_called_full_and_the_later_commands_run() {
    let short = "echo '300 400000' > $F; echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1";
    let steps = vec![test("sh unit"), test("echo '3 passed in 0.01s'")];
    let r = report("i1346f-short", &[("unit", short)], steps).await;
    assert_eq!(r.steps[1].counts, counts(3, 0), "it runs: {r:?}");
    assert_eq!(
        r.summary().sentence(),
        format!(
            "1 of 2 test commands failed in a clean checkout. `sh unit` exited 1 while room on the disk (it was short of room when the command failed, with 300 of 8000 MiB and {INODES}) was not available; the runner reported 1 passed, 2 failed for it."
        )
    );
}

/// The volume was short when the command ended and empty while it ran: the emptiest reading is the one the line tells.
#[tokio::test(flavor = "multi_thread")]
async fn i1346f_a_volume_that_was_empty_while_the_command_ran_was_full() {
    let while_it_ran = format!(
        "echo '0 400000' > $F; echo 'No space left on device'; {UNTIL_READ}; echo '300 400000' > $F; echo '1 passed, 2 failed in 0.01s'; exit 1"
    );
    let r = report(
        "i1346f-while",
        &[("unit", &while_it_ran)],
        vec![test("sh unit")],
    )
    .await;
    let line = r.summary().sentence();
    assert!(
        line.contains("it was full while the command ran, with 0 of 8000 MiB"),
        "{line}"
    );
}

/// A compile error on a short volume may be the repository's own: the reason has the exit code, and does not say that the disk was full.
#[tokio::test(flavor = "multi_thread")]
async fn i1346f_a_compile_error_on_a_short_volume_keeps_its_exit_code_in_the_reason() {
    let short =
        "echo '300 400000' > $F; echo 'error: No space left on device (os error 28)'; exit 101";
    let steps = vec![test("sh build"), test("echo '3 passed in 0.01s'")];
    let r = report("i1346f-compile", &[("build", short)], steps).await;
    assert_eq!(
        r.steps[0].not_run_reason(),
        Some(
            format!("ran short of disk (exit 101; 300 of 8000 MiB and {INODES}): No space left on device (os error 28)").as_str()
        ),
        "{r:?}"
    );
    assert_eq!(r.steps[0].exit_code, Some(101));
    assert_eq!(r.steps[1].counts, counts(3, 0), "it runs: {r:?}");
}

/// The same behind a failed setup line and beside a full volume: a setup that failed on a short volume still stops the commands that need it.
#[tokio::test(flavor = "multi_thread")]
async fn i1346f_a_setup_line_on_a_short_volume_still_stops_the_run() {
    let short = "echo '300 400000' > $F; echo 'cp: No space left on device'; exit 1";
    let mut setup = step(TestStepRole::Setup, "sh prepare");
    setup.install = None;
    let steps = vec![setup, test("echo '3 passed in 0.01s'")];
    let r = report("i1346f-setup", &[("prepare", short)], steps).await;
    assert_eq!(
        r.steps[1].not_run_reason(),
        Some("skipped: the setup step `sh prepare` failed"),
        "{r:?}"
    );
    let line = r.summary().sentence();
    assert!(
        line.contains("ran short of disk (exit 1; 300 of 8000 MiB"),
        "{line}"
    );
}
