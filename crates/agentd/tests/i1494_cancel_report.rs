//! Issue 1494: `ham cancel` sent while the clean-checkout test report runs. The report reads the run's cancel (`HookEnv::controls`): from the
//! moment it is up, the command that runs is stopped with its whole process group as at its limit, no further command or service
//! starts, and the services the report started are stopped. The report keeps the commands that had finished, lists the stopped command and
//! the ones behind it as not run, is stored as at any end and is never owed to a report session. The engine had finished, so the run's
//! label and its delivery do not change.
//!
//! Every test runs the whole agent in process against the fake AWS and the fake ACP engine (as `direct_report_session.rs` does), with a
//! module in front of the report that keeps the run's controls and raises the cancel. The cancel is ordered by a file a command writes, by the
//! open end of a named pipe and by the step watch of the report (`run::STEP_WATCH`), never by a fixed sleep.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks, Report, StartupCtx};
use agentd::direct::report::run::{STEP_WATCH, StepWatch};
use agentd::direct::report::{ReportHook, Settings};
use agentd::events::TurnControls;
use direct_support::{Direct, Opts, RUN};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{
    DirectOutcome, DirectSlice, TestCounts, TestReport, TestReportStatus, TestStep, s3 as keys,
};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::InvocationResponse;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most the report may go on after the cancel, its store included.
const BOUND: Duration = Duration::from_secs(10);
/// How long a test waits for a run whose report would not end soon without the cancel (a checkout or a service start that hangs).
pub(crate) const WAIT: Duration = Duration::from_secs(40);
/// How long a test waits for a process that was stopped to be gone from the process table.
pub(crate) const GONE: Duration = Duration::from_secs(5);

pub(crate) const PASS: &str = "echo \"1 passed in 0.01s\"";

pub(crate) fn settings() -> Settings {
    Settings {
        enabled: true,
        budget: Duration::ZERO,
        step: Duration::from_secs(20),
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_workspace: true,
        guess_build: None,
    }
}

/// The run's controls, once the module in front of the report has seen them.
pub(crate) type Controls = Arc<Mutex<Option<Arc<TurnControls>>>>;

/// What the module in front of the report does in its own report step, before the report's: it is given the step and the controls.
pub(crate) type AtReport = Box<dyn Fn(&Report<'_>, &Arc<TurnControls>) + Send + Sync>;

/// A module in front of the report: it keeps the run's controls at startup and may act at the report step.
pub(crate) struct Cue {
    controls: Controls,
    pub(crate) at_report: Option<AtReport>,
}

impl DirectHook for Cue {
    fn name(&self) -> &'static str {
        "i1494-cue"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> agentd::BoxFuture<'a, Result<(), String>> {
        *self.controls.lock().unwrap() = Some(ctx.env.controls.clone());
        Box::pin(async { Ok(()) })
    }

    fn on_report<'a>(&'a self, r: &'a Report<'a>) -> agentd::BoxFuture<'a, ()> {
        Box::pin(async move {
            let controls = self.controls.lock().unwrap().clone();
            if let (Some(act), Some(c)) = (&self.at_report, controls) {
                act(r, &c);
            }
        })
    }
}

pub(crate) fn cue(controls: &Controls) -> Cue {
    Cue {
        controls: controls.clone(),
        at_report: None,
    }
}

/// The user's cancel, as a heartbeat answer delivers it.
pub(crate) fn raise(c: &TurnControls) {
    c.deliver(&[PendingControl::Cancel]);
}

/// The moment the cancel was raised, once it was.
pub(crate) type Raised = Arc<Mutex<Option<Instant>>>;

/// Raises the cancel once the run's controls are known and `ready` says so, and keeps the moment.
pub(crate) fn cancel_when(
    controls: &Controls,
    ready: impl Fn() -> bool + Send + 'static,
) -> Raised {
    let raised: Raised = Arc::new(Mutex::new(None));
    let (controls, at) = (controls.clone(), raised.clone());
    tokio::spawn(async move {
        loop {
            let c = controls.lock().unwrap().clone();
            if let Some(c) = c
                && ready()
            {
                *at.lock().unwrap() = Some(Instant::now());
                raise(&c);
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    raised
}

/// A rig whose engine reports done; `test_command` is the run's own test command file and `repo_files` go into the repository.
pub(crate) async fn rig_with(
    test_command: &str,
    timeout_s: u32,
    repo_files: Vec<(&'static str, &'static str)>,
) -> Direct {
    Direct::start(Opts {
        scenario: "report_green",
        timeout_s,
        test_command: Some(test_command.to_string()),
        repo_files,
        ..Opts::default()
    })
    .await
}

pub(crate) async fn rig(test_command: &str) -> Direct {
    rig_with(test_command, 3600, Vec::new()).await
}

/// Runs the agent with `cue` in front of the report; `None` when the run did not end within [`WAIT`].
async fn run(d: &Direct, cue: Cue) -> Option<(InvocationResponse, Instant)> {
    let hooks = Hooks::new(vec![
        Arc::new(cue) as Arc<dyn DirectHook>,
        Arc::new(ReportHook::new(settings())) as Arc<dyn DirectHook>,
    ]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    let resp = tokio::time::timeout(WAIT, agentd::direct::run_with(&d.app, d.req.clone(), &deps))
        .await
        .ok()?;
    Some((resp, Instant::now()))
}

pub(crate) fn report_of(d: &Direct) -> Option<TestReport> {
    let bytes = d.aws.get(&keys::test_report_key(RUN))?;
    Some(serde_json::from_slice(&bytes).unwrap())
}

/// The last report event, which must be `ended`: its status and its text.
pub(crate) fn ended_event(d: &Direct) -> (String, String) {
    let p = d.aws.progress("report");
    let last = p.last().map(|(_, v)| v.clone()).expect("a report event");
    assert_eq!(last["state"], "ended", "{p:?}");
    (
        last["status"].as_str().unwrap_or_default().to_string(),
        last["text"].as_str().unwrap_or_default().to_string(),
    )
}

fn log_has(d: &Direct, line: &str) -> bool {
    d.log.lines().iter().any(|l| l == line)
}

pub(crate) fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A command that starts a child which ignores SIGTERM, writes `<its own pid> <the child's pid> <its TMPDIR>` to `<dir>/child` and
/// waits for the child. Its own pid leads its process group.
pub(crate) fn stalling_command(dir: &Path) -> PathBuf {
    let script = dir.join("stall.sh");
    let out = dir.join("child");
    executable(
        &script,
        &format!(
            "#!/bin/sh\ntrap '' TERM\nsleep 600 &\necho \"$$ $! $TMPDIR\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\nwait\n",
            out.display()
        ),
    );
    script
}

/// What the stalling command wrote: its group, the child's pid and the commands' temp folder; `None` until it wrote it.
pub(crate) fn written(dir: &Path) -> Option<(u32, u32, PathBuf)> {
    let text = std::fs::read_to_string(dir.join("child")).ok()?;
    let mut words = text.split_whitespace();
    let group = words.next()?.parse().ok()?;
    let child = words.next()?.parse().ok()?;
    let tmp = PathBuf::from(words.next()?);
    Some((group, child, tmp))
}

/// The fields of `/proc/<pid>/stat` after the command name: state, parent, group, ...
fn stat_fields(pid: u32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after) = stat.rsplit_once(") ")?;
    Some(after.split_whitespace().map(str::to_string).collect())
}

pub(crate) fn alive(pid: u32) -> bool {
    stat_fields(pid).is_some_and(|f| !matches!(f.first().map(String::as_str), Some("Z" | "X")))
}

fn pids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|s| s.parse().ok()))
        .collect()
}

/// The processes of group `group` that have not ended.
pub(crate) fn group_alive(group: u32) -> Vec<u32> {
    pids()
        .into_iter()
        .filter(|&p| {
            alive(p)
                && stat_fields(p).and_then(|f| f.get(2).and_then(|g| g.parse::<u32>().ok()))
                    == Some(group)
        })
        .collect()
}

/// The processes whose command line holds `text` and that have not ended.
fn running_with(text: &str) -> Vec<u32> {
    pids()
        .into_iter()
        .filter(|&p| {
            std::fs::read(format!("/proc/{p}/cmdline"))
                .is_ok_and(|c| String::from_utf8_lossy(&c).contains(text))
                && alive(p)
        })
        .collect()
}

/// Waits up to [`GONE`] until `left` lists nothing, and returns what it lists then: a process that was killed leaves the table once its
/// parent has reaped it.
pub(crate) async fn gone(left: impl Fn() -> Vec<u32>) -> Vec<u32> {
    let until = Instant::now() + GONE;
    loop {
        let now = left();
        if now.is_empty() || Instant::now() > until {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A step that ran to its end with this result.
pub(crate) fn ran(step: &TestStep, passed: u32, failed: u32, exit: i32) {
    assert!(!step.is_not_run(), "{step:?}");
    assert!(!step.timed_out, "{step:?}");
    assert_eq!(step.exit_code, Some(exit), "{step:?}");
    assert_eq!(
        step.counts,
        Some(TestCounts {
            passed,
            failed,
            skipped: 0
        }),
        "{step:?}"
    );
}

/// A step that keeps nothing that reads as a result: not run with `reason`, no exit code, no counts, not timed out, no limit.
pub(crate) fn not_run_with(step: &TestStep, reason: &str) {
    assert!(step.is_not_run(), "{step:?}");
    assert_eq!(step.not_run_reason(), Some(reason), "{step:?}");
    assert_eq!(step.output_tail, format!("NOT RUN: {reason}"), "{step:?}");
    assert_eq!(step.exit_code, None, "{step:?}");
    assert_eq!(step.counts, None, "{step:?}");
    assert!(!step.timed_out, "{step:?}");
    assert_eq!(step.limit_s, None, "{step:?}");
}

/// The run ended within [`BOUND`] of the cancel.
pub(crate) fn within_bound(raised: &Raised, ended: Instant) {
    let at = raised.lock().unwrap().expect("the cancel was raised");
    let took = ended.saturating_duration_since(at);
    assert!(
        took <= BOUND,
        "the report went on {} ms after the cancel (bound {} ms)",
        took.as_millis(),
        BOUND.as_millis()
    );
}

fn slice(last: bool) -> DirectSlice {
    DirectSlice {
        last,
        base_sha: None,
        restore_head: None,
        sessions_before: None,
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: !last,
    }
}

/// A test command file: `first` when it is not empty, `before` passing commands, the stalling command of `dir`, `after` passing commands.
fn around_the_stall(dir: &Path, first: &str, before: usize, after: usize) -> String {
    let stall = stalling_command(dir);
    let mut file = String::new();
    if !first.is_empty() {
        file.push_str(&format!("{first}\n"));
    }
    for _ in 0..before {
        file.push_str(&format!("{PASS}\n"));
    }
    file.push_str(&format!("{}\n", stall.display()));
    for _ in 0..after {
        file.push_str(&format!("{PASS}\n"));
    }
    file
}

/// Runs `d` and raises the cancel once the stalling command of `dir` runs; the run must end within [`BOUND`] of the cancel.
pub(crate) async fn cancel_in_the_stall(d: &Direct, dir: &Path) -> InvocationResponse {
    let controls: Controls = Arc::default();
    let seen = dir.to_path_buf();
    let raised = cancel_when(&controls, move || written(&seen).is_some());
    let (resp, ended) = run(d, cue(&controls))
        .await
        .expect("the run ended within the test's wait");
    within_bound(&raised, ended);
    resp
}

// ---- a cancel while a command runs -----------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_while_command_2_of_4_runs_stops_its_group_and_keeps_command_1() {
    let dir = common::scratch("i1494-cmd2");
    let d = rig(&around_the_stall(&dir, "", 1, 2)).await;
    let resp = cancel_in_the_stall(&d, &dir).await;
    // The command's group, with the child that ignores SIGTERM, is gone, and so is the commands' temp folder.
    let (group, child, tmp) = written(&dir).expect("the command wrote its pids");
    assert!(
        gone(|| [child].into_iter().filter(|&p| alive(p)).collect())
            .await
            .is_empty(),
        "the child {child} that ignores SIGTERM still runs"
    );
    assert!(
        gone(|| group_alive(group)).await.is_empty(),
        "group {group} still runs"
    );
    assert!(
        !tmp.exists(),
        "the commands' temp folder stays: {}",
        tmp.display()
    );
    // The report keeps the finished command, lists the others as not run and passes the check run-session makes.
    let r = report_of(&d).expect("the report was stored");
    let head = resp.last_commit_sha.clone().expect("a head was delivered");
    r.validate(RUN, &head).expect("the report passes validate");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 1 of 4 commands had finished")
    );
    assert_eq!(r.steps.len(), 4, "{r:?}");
    ran(&r.steps[0], 1, 0, 0);
    not_run_with(&r.steps[1], "stopped by ham cancel");
    for later in &r.steps[2..] {
        not_run_with(later, "not started: the run was cancelled");
    }
    // The last report event and the log line.
    let (status, text) = ended_event(&d);
    assert_eq!(status, "ran");
    assert_eq!(
        text,
        "Stopped by ham cancel: 1 of 4 commands had finished; the report is saved with the run."
    );
    assert!(text.chars().count() <= 160);
    assert!(
        log_has(
            &d,
            "direct report stopped by the user's cancel: 1 of 4 commands had finished"
        ),
        "{:?}",
        d.log.lines()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_first_command_that_failed_stays_failed_beside_a_second_that_was_stopped() {
    let dir = common::scratch("i1494-failed");
    let failing = "sh -c 'echo \"1 failed in 0.01s\"; exit 1'";
    let d = rig(&around_the_stall(&dir, failing, 0, 6)).await;
    let resp = cancel_in_the_stall(&d, &dir).await;
    let r = report_of(&d).expect("the report was stored");
    r.validate(RUN, resp.last_commit_sha.as_deref().unwrap())
        .expect("the report passes validate");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 1 of 8 commands had finished")
    );
    assert_eq!(r.steps.len(), 8, "{r:?}");
    ran(&r.steps[0], 0, 1, 1);
    not_run_with(&r.steps[1], "stopped by ham cancel");
    for later in &r.steps[2..] {
        not_run_with(later, "not started: the run was cancelled");
    }
    // The summary line of 1 failed of 8, pinned as the protocol words it: no claim, the failure first and then the cancel (issue 1500).
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    let sentence = s.sentence();
    println!("summary of 1 failed of 8: {sentence}");
    assert_eq!(
        sentence,
        "1 of 8 test commands failed in a clean checkout. `sh -c 'echo \"1 failed in 0.01s\"; exit 1'` exited 1; the runner reported 0 passed, 1 failed for it. ham cancel stopped the report after 1 of 8 test commands had ended."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_four_passed_of_eight_then_a_cancel_makes_no_claim_and_its_summary_is_pinned() {
    let dir = common::scratch("i1494-four");
    let d = rig(&around_the_stall(&dir, "", 4, 3)).await;
    cancel_in_the_stall(&d, &dir).await;
    let r = report_of(&d).expect("the report was stored");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 4 of 8 commands had finished")
    );
    for s in &r.steps[..4] {
        ran(s, 1, 0, 0);
    }
    not_run_with(&r.steps[4], "stopped by ham cancel");
    // The summary line of 4 passed of 8, pinned as the protocol words it (`crates/harness-protocol/src/test_report.rs`, which issue 1494
    // leaves as it is): it makes no claim. Review of issue 1494: the report's reason starts with `NOT RUN: `, so the line is that reason, the
    // cancel and how many commands had finished, and nothing that reads as a pass.
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    let sentence = s.sentence();
    println!("summary of 4 passed of 8: {sentence}");
    assert_eq!(
        sentence,
        "NOT RUN: ham cancel stopped the report: 4 of 8 commands had finished."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_the_store_runs_after_the_cancel_and_its_pin_reaches_the_caller() {
    let dir = common::scratch("i1494-store");
    let d = rig(&around_the_stall(&dir, "", 1, 0)).await;
    // The store is slow to take the report: the cancel does not cut the store short.
    d.aws
        .delay_next_puts("test-report.json", Duration::from_secs(2), 1);
    let controls: Controls = Arc::default();
    let seen = dir.clone();
    cancel_when(&controls, move || written(&seen).is_some());
    run(&d, cue(&controls))
        .await
        .expect("the run ended within the test's wait");
    let bytes = d
        .aws
        .get(&keys::test_report_key(RUN))
        .expect("the report was stored");
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 1 of 2 commands had finished")
    );
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    let pin = complete[0]
        .output_pins
        .as_ref()
        .and_then(|p| p.test_report.clone())
        .expect("turn-complete pins the report");
    assert_eq!(pin.sha256, direct_support::sha(&bytes));
    let (_, text) = ended_event(&d);
    assert_eq!(
        text,
        "Stopped by ham cancel: 1 of 2 commands had finished; the report is saved with the run."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_through_the_driver_the_run_keeps_its_label_and_delivery_and_owes_nothing() {
    let dir = common::scratch("i1494-driver");
    let mut d = rig(&around_the_stall(&dir, "", 1, 0)).await;
    // The run has time for a report session after this one: a cancelled report is still not owed.
    d.req.slice = Some(slice(false));
    let resp = cancel_in_the_stall(&d, &dir).await;
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert_eq!(s.label, "Cline reported done");
    let ended_label = d
        .aws
        .events()
        .into_iter()
        .find(|(t, _)| *t == EventType::TurnEnded)
        .and_then(|(_, v)| v["label"].as_str().map(str::to_string));
    assert_eq!(ended_label.as_deref(), Some("Cline reported done"));
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    let c = &complete[0];
    assert!(c.bundle_uri.is_some(), "{c:?}");
    assert_eq!(c.last_commit_sha, resp.last_commit_sha);
    assert_eq!(c.report_owed, None, "{c:?}");
    assert!(c.summary.is_some(), "{c:?}");
    let pins = c.output_pins.as_ref().expect("the objects are pinned");
    assert!(pins.bundle.is_some() && pins.summary.is_some(), "{pins:?}");
    assert!(pins.test_report.is_some(), "{pins:?}");
    assert!(d.aws.get(&keys::bundle_key(RUN)).is_some());
}

// ---- a cancel before the call ---------------------------------------------------------------------------------------------------

/// A cue that raises the cancel in its own report step, before the report's.
fn cancel_before(controls: &Controls) -> Cue {
    Cue {
        controls: controls.clone(),
        at_report: Some(Box::new(|_, c| raise(c))),
    }
}

pub(crate) fn stopped_before_a_command(d: &Direct) {
    let r = report_of(d).expect("the report was stored");
    assert_eq!(r.status, TestReportStatus::NotRun, "{r:?}");
    assert!(r.steps.is_empty(), "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("ham cancel stopped the report before a command finished")
    );
    let (status, text) = ended_event(d);
    assert_eq!(status, "not_run");
    assert_eq!(
        text,
        "Stopped by ham cancel before a test command finished; no test results are saved."
    );
    assert!(text.chars().count() <= 160);
    assert_eq!(d.aws.complete()[0].report_owed, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_before_the_call_starts_no_command_and_stores_not_run() {
    let dir = common::scratch("i1494-before");
    let marker = dir.join("ran");
    let d = rig(&format!("touch {}\n{PASS}\n", marker.display())).await;
    let controls: Controls = Arc::default();
    run(&d, cancel_before(&controls))
        .await
        .expect("the run ended within the test's wait");
    assert!(!marker.exists(), "a command started after the cancel");
    stopped_before_a_command(&d);
    assert!(
        log_has(
            &d,
            "direct report stopped by the user's cancel: 0 of 0 commands had finished"
        ),
        "{:?}",
        d.log.lines()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_before_the_call_owes_nothing_with_run_time_after_it_and_too_little_left() {
    let dir = common::scratch("i1494-before-short");
    let marker = dir.join("ran");
    let mut d = rig_with(
        &format!("touch {}\n{PASS}\n", marker.display()),
        100,
        Vec::new(),
    )
    .await;
    d.req.slice = Some(slice(false));
    let controls: Controls = Arc::default();
    run(&d, cancel_before(&controls))
        .await
        .expect("the run ended within the test's wait");
    assert!(!marker.exists(), "a command started after the cancel");
    assert!(
        !d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct report owed")),
        "{:?}",
        d.log.lines()
    );
    stopped_before_a_command(&d);
}

// ---- a cancel during the checkout and while a service starts --------------------------------------------------------------------

/// `O_NONBLOCK`: an open for writing of a named pipe that no process reads fails at once instead of waiting.
const O_NONBLOCK: i32 = 0o4000;

#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_during_the_checkout_leaves_nothing_running_and_no_folder_of_the_report() {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = common::scratch("i1494-checkout");
    let marker = dir.join("ran");
    let d = rig(&format!("touch {}\n", marker.display())).await;
    let controls: Controls = Arc::default();
    let pipe: Arc<Mutex<Option<PathBuf>>> = Arc::default();
    let slot = pipe.clone();
    // In place of the bundle, a repository with a named pipe among its objects: the clone of the checkout opens it and waits.
    let at_report: AtReport = Box::new(move |r, _| {
        let src = PathBuf::from(r.bundle);
        std::fs::remove_file(&src).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        common::git(&src, &["init", "-q"]);
        common::git(&src, &["commit", "-q", "--allow-empty", "-m", "stall"]);
        let fifo = src.join(".git/objects/pack/stall");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        *slot.lock().unwrap() = Some(src);
    });
    // The cancel goes once the clone holds the pipe open for reading: only then can a writer that does not wait open it.
    let writer: Arc<Mutex<Option<std::fs::File>>> = Arc::default();
    let (seen, held) = (pipe.clone(), writer.clone());
    let raised = cancel_when(&controls, move || {
        let Some(src) = seen.lock().unwrap().clone() else {
            return false;
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(O_NONBLOCK)
            .open(src.join(".git/objects/pack/stall"))
        {
            Ok(f) => {
                *held.lock().unwrap() = Some(f);
                true
            }
            Err(_) => false,
        }
    });
    let cue = Cue {
        controls: controls.clone(),
        at_report: Some(at_report),
    };
    let (_, ended) = run(&d, cue)
        .await
        .expect("the report was still in its checkout when the test's wait ended");
    within_bound(&raised, ended);
    let src = pipe.lock().unwrap().clone().unwrap();
    let src_text = src.display().to_string();
    assert!(
        gone(|| running_with(&src_text)).await.is_empty(),
        "the clone of the checkout still runs"
    );
    assert!(!marker.exists(), "a command started after the cancel");
    let agent_data = d.app.cfg.data_root.join(RUN).join("direct");
    let left: Vec<String> = std::fs::read_dir(&agent_data)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("report-"))
        .collect();
    assert!(left.is_empty(), "a folder of the report stays: {left:?}");
    stopped_before_a_command(&d);
    drop(writer.lock().unwrap().take());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_while_a_declared_service_starts_stops_it_and_runs_no_command() {
    let dir = common::scratch("i1494-service");
    let marker = dir.join("ran");
    let d = rig_with(
        &format!("touch {}\n", marker.display()),
        3600,
        vec![("compose.yaml", "services:\n  db:\n    image: postgres:16\n")],
    )
    .await;
    // A stand-in for `ham-services` on the steps' search path: the start of the server ignores SIGTERM, writes its pid and its TMPDIR and
    // does not end; the stop writes that it ran.
    let started = dir.join("started");
    let stopped = dir.join("stopped");
    executable(
        &d.dir.join("engine-bin").join("ham-services"),
        &format!(
            "#!/bin/sh\ncase \"$1\" in\npostgres) trap '' TERM; echo \"$$ $TMPDIR\" > '{0}.tmp' && mv '{0}.tmp' '{0}'; exec sleep 600 ;;\nstop) echo stopped >> '{1}' ;;\nesac\nexit 0\n",
            started.display(),
            stopped.display()
        ),
    );
    let controls: Controls = Arc::default();
    let seen = started.clone();
    let raised = cancel_when(&controls, move || seen.exists());
    let (_, ended) = run(&d, cue(&controls))
        .await
        .expect("the report was still starting its service when the test's wait ended");
    within_bound(&raised, ended);
    let text = std::fs::read_to_string(&started).unwrap();
    let mut words = text.split_whitespace();
    let pid: u32 = words.next().unwrap().parse().unwrap();
    let tmp = PathBuf::from(words.next().unwrap());
    assert!(
        gone(|| group_alive(pid)).await.is_empty(),
        "the start of the service still runs"
    );
    assert!(
        stopped.exists(),
        "the services the report started were not stopped"
    );
    assert!(!marker.exists(), "a command started after the cancel");
    assert!(
        !tmp.exists(),
        "the commands' temp folder stays: {}",
        tmp.display()
    );
    stopped_before_a_command(&d);
}

// ---- a cancel between two commands and after the last -----------------------------------------------------------------------------

/// The step watch of the report: when the `nth` command has ended (its group is gone), it raises the cancel.
struct CancelAfter {
    nth: usize,
    ended: Mutex<usize>,
    controls: Controls,
}

impl StepWatch for CancelAfter {
    fn wrap(&self, argv: Vec<String>, _path: &[PathBuf]) -> Vec<String> {
        argv
    }
    fn started(&self, _command: &str, _pid: Option<u32>) {}
    fn output(&self, _bytes: &[u8]) {}
    fn ended(&self, _pid: Option<u32>) {
        let mut n = self.ended.lock().unwrap();
        *n += 1;
        if *n == self.nth
            && let Some(c) = self.controls.lock().unwrap().clone()
        {
            raise(&c);
        }
    }
}

pub(crate) async fn run_cancelling_after(d: &Direct, nth: usize) {
    let controls: Controls = Arc::default();
    let watch = Arc::new(CancelAfter {
        nth,
        ended: Mutex::new(0),
        controls: controls.clone(),
    });
    STEP_WATCH
        .scope(watch as Arc<dyn StepWatch>, run(d, cue(&controls)))
        .await
        .expect("the run ended within the test's wait");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_between_two_commands_starts_the_second_not() {
    let dir = common::scratch("i1494-between");
    let marker = dir.join("second");
    let d = rig(&format!("{PASS}\ntouch {}\n", marker.display())).await;
    run_cancelling_after(&d, 1).await;
    assert!(
        !marker.exists(),
        "the second command started after the cancel"
    );
    let r = report_of(&d).expect("the report was stored");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 1 of 2 commands had finished")
    );
    ran(&r.steps[0], 1, 0, 0);
    not_run_with(&r.steps[1], "not started: the run was cancelled");
    let (_, text) = ended_event(&d);
    assert_eq!(
        text,
        "Stopped by ham cancel: 1 of 2 commands had finished; the report is saved with the run."
    );
}

/// Pins what stays (passes on the base too): a cancel that comes after the last command had ended leaves the report whole, as today.
#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_after_the_last_command_ended_keeps_the_whole_report() {
    let d = rig(&format!("{PASS}\n{PASS}\n")).await;
    run_cancelling_after(&d, 2).await;
    let r = report_of(&d).expect("the report was stored");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason, None, "{r:?}");
    assert_eq!(r.steps.len(), 2);
    ran(&r.steps[0], 1, 0, 0);
    ran(&r.steps[1], 1, 0, 0);
    let (status, text) = ended_event(&d);
    assert_eq!(status, "ran");
    assert_eq!(
        text,
        "The repository's test commands ended; the report is saved with the run and goes into the zip when one is delivered."
    );
    assert!(
        !d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct report stopped by the user's cancel")),
        "{:?}",
        d.log.lines()
    );
}

/// Pins what stays (passes on the base too): without a cancel the report of the same commands is as before.
#[tokio::test(flavor = "multi_thread")]
async fn i1494_without_a_cancel_the_report_is_as_before() {
    let d = rig(&format!("{PASS}\n{PASS}\n")).await;
    let controls: Controls = Arc::default();
    run(&d, cue(&controls))
        .await
        .expect("the run ended within the test's wait");
    let r = report_of(&d).expect("the report was stored");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason, None);
    assert_eq!(
        r.summary().claim().as_deref(),
        Some("repository tests pass in a clean checkout: 1 of 1")
    );
}

// ---- the cancel as the service sends it, and in a report session -------------------------------------------------------------------

/// The cancel comes in the answer of the internal API to the batch that holds the report's third event (the checkout, command 1, command 2:
/// the stalling command), as `ham cancel` reaches a session on every answer while it is recorded. No hand of the test raises the signal.
#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_in_the_answer_of_the_service_stops_the_report_and_keeps_the_label() {
    let dir = common::scratch("i1494-answer");
    let d = rig(&around_the_stall(&dir, "", 1, 1)).await;
    d.aws
        .instruct_rule("report", 3, "report", vec![PendingControl::Cancel], 1);
    let controls: Controls = Arc::default();
    let started = Instant::now();
    let (resp, ended) = run(&d, cue(&controls))
        .await
        .expect("the run ended within the test's wait");
    assert!(
        d.aws.sent_controls().contains(&PendingControl::Cancel),
        "the service sent the cancel"
    );
    let r = report_of(&d).expect("the report was stored");
    r.validate(RUN, resp.last_commit_sha.as_deref().unwrap())
        .expect("the report passes validate");
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 1 of 3 commands had finished"),
        "{r:?}"
    );
    ran(&r.steps[0], 1, 0, 0);
    not_run_with(&r.steps[1], "stopped by ham cancel");
    not_run_with(&r.steps[2], "not started: the run was cancelled");
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    assert_eq!(d.aws.complete()[0].report_owed, None);
    // The stalling command would hold the report for its step limit (20 s) without the cancel.
    assert!(
        ended.duration_since(started) < Duration::from_secs(20),
        "the run took {} ms",
        ended.duration_since(started).as_millis()
    );
}

/// Issue 1339's report session goes through the same call: a cancel while its command 2 runs stops it the same way, and owes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1494_a_cancel_in_a_report_session_stops_it_the_same_way() {
    use harness_protocol::runtime::RepoSource;
    let dir = common::scratch("i1494-session");
    let file = around_the_stall(&dir, "", 1, 1);
    // Session 1: the engine reports done with too little of its own time left; the report is owed to a report session.
    let mut d1 = rig_with(&file, 100, Vec::new()).await;
    d1.req.slice = Some(slice(false));
    let (resp, _) = run(&d1, cue(&Controls::default()))
        .await
        .expect("session 1 ended within the test's wait");
    assert_eq!(d1.aws.complete()[0].report_owed, Some(true));
    assert!(written(&dir).is_none(), "session 1 ran no command");
    let head = resp.last_commit_sha.expect("session 1 delivered a head");
    let base = d1.summary().git.base_sha.expect("session 1 has a base");
    let bundle = d1.aws.get(&keys::bundle_key(RUN)).unwrap();
    // Session 2: the report session of that head.
    let mut d2 = rig(&file).await;
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(direct_support::BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base),
        restore_head: Some(head.clone()),
        sessions_before: Some(1),
        report_only: true,
        report_session_ok: false,
        ..slice(true)
    });
    let resp2 = cancel_in_the_stall(&d2, &dir).await;
    assert!(d2.fake_engine_log().is_empty(), "no engine was started");
    assert_eq!(resp2.last_commit_sha.as_deref(), Some(head.as_str()));
    let bytes = d2
        .aws
        .get(&keys::test_report_key_t(RUN, 2))
        .expect("the report session stored its report");
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    r.validate(RUN, &head).expect("the report passes validate");
    assert_eq!(
        r.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 1 of 3 commands had finished")
    );
    ran(&r.steps[0], 1, 0, 0);
    not_run_with(&r.steps[1], "stopped by ham cancel");
    let complete = d2.aws.complete();
    assert_eq!(complete[0].report_owed, None);
    assert!(
        complete[0]
            .output_pins
            .as_ref()
            .is_some_and(|p| p.test_report.is_some()),
        "{:?}",
        complete[0].output_pins
    );
}

/// The commands' npm cache is emptied after a command the cancel stopped, as after any command: nothing removes the report's work folder,
/// so a cache the stopped command filled would stay on the session's disk. The emptying is not waited for, so the test looks for up to
/// [`GONE`].
#[tokio::test(flavor = "multi_thread")]
async fn i1494_the_npm_cache_a_stopped_command_filled_is_emptied() {
    let dir = common::scratch("i1494-npm");
    let script = dir.join("fill.sh");
    let out = dir.join("child");
    executable(
        &script,
        &format!(
            "#!/bin/sh\nmkdir -p \"$npm_config_cache/_cacache\" && echo blob > \"$npm_config_cache/_cacache/entry\"\necho \"$npm_config_cache\" > '{0}.cache'\nsleep 600 &\necho \"$$ $! $TMPDIR\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\nwait\n",
            out.display()
        ),
    );
    let d = rig(&format!("{PASS}\n{}\n", script.display())).await;
    cancel_in_the_stall(&d, &dir).await;
    let cache = PathBuf::from(
        std::fs::read_to_string(dir.join("child.cache"))
            .unwrap()
            .trim(),
    );
    let left = || -> Vec<u32> {
        std::fs::read_dir(&cache)
            .map(|d| d.flatten().map(|_| 0u32).collect())
            .unwrap_or_default()
    };
    assert!(
        gone(left).await.is_empty(),
        "the npm cache of the stopped command stays: {}",
        cache.display()
    );
    let r = report_of(&d).expect("the report was stored");
    not_run_with(&r.steps[1], "stopped by ham cancel");
}
