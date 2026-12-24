//! Review of issue 1494: what a report that `ham cancel` stopped says, what it keeps and what it leaves behind.
//!
//! - A finished command that hit its own time limit keeps the report `timed_out`, and the sentence names it.
//! - The reason of a cancelled report with a finished command starts with `NOT RUN: `, so the `Tests` line says that the cancel stopped the
//!   report and how many commands had finished, and nothing that reads as a pass. After a failure the line names the failure first and then
//!   the cancel, with the count of every test command (issue 1500).
//! - "Finished" counts the commands before the cut that ran; with none, the report is `not_run`.
//! - The npm cache of a command that finished is emptied when the cancel comes as it ends.
//! - The cancel is looked at once more right before a command starts, also the start of a service; the servers are stopped only when a
//!   start began, and a server a start launched with `setsid` before its pid file is ended.
//! - The report's git calls run in a group of their own: a helper a git call started ends with it, and a cancel before the plan was ready
//!   removes the report's folder. A change of owner ends with the cancel too. agentd starts `git` and `chown` by name and a test cannot
//!   change its own search path, so those tests start themselves once more with stand-ins first on the path ([`second_process`], as
//!   `i905_cut_write.rs` does).
//! - A removal or a look for processes that does not end does not hold the report after the cancel: it goes on in its thread.
//!
//! Every test runs the whole agent in process against the fake AWS and the fake ACP engine, with the module of `i1494_cancel_report.rs` in
//! front of the report. The cancel is ordered by a file a command writes and by the step watch of the report, never by a fixed sleep.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use crate::i1494_cancel_report::{
    Controls, Cue, GONE, PASS, Raised, WAIT, alive, cancel_in_the_stall, cancel_when, cue,
    ended_event, executable, gone, not_run_with, raise, ran, report_of, rig, rig_with,
    run_cancelling_after, settings, stalling_command, stopped_before_a_command, within_bound,
    written,
};
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks, StartupCtx};
use agentd::direct::report::run::{STEP_WATCH, StepWatch};
use agentd::direct::report::{ReportHook, Settings};
use direct_support::{Direct, RUN};
use harness_protocol::direct::{TestReport, TestReportStatus, TestStepRole};
use harness_protocol::runtime::InvocationResponse;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// The reason of a report the cancel stopped after `n` of `m` commands had finished.
fn stopped_reason(n: usize, m: usize) -> String {
    format!("NOT RUN: ham cancel stopped the report: {n} of {m} commands had finished")
}

/// Runs the agent with `cue` in front of a report with `settings`; `None` when the run did not end within [`WAIT`].
async fn run_with(
    d: &Direct,
    cue: Cue,
    settings: Settings,
) -> Option<(InvocationResponse, Instant)> {
    let report = Arc::new(ReportHook::new(settings));
    run_modules(d, vec![Arc::new(cue), report]).await
}

/// Runs the agent with `modules`; `None` when the run did not end within [`WAIT`].
async fn run_modules(
    d: &Direct,
    modules: Vec<Arc<dyn DirectHook>>,
) -> Option<(InvocationResponse, Instant)> {
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    let resp = tokio::time::timeout(WAIT, agentd::direct::run_with(&d.app, d.req.clone(), &deps))
        .await
        .ok()?;
    Some((resp, Instant::now()))
}

/// The settings of `i1494_cancel_report.rs` with a step limit of 2 s, so a command reaches its own limit quickly.
fn short_step() -> Settings {
    Settings {
        step: Duration::from_secs(2),
        ..settings()
    }
}

/// The step watch of a report whose first command reaches its own limit. The limit of every command is 2 s and its clock starts when
/// [`StepWatch::started`] returns, so the watch holds it there for each command behind the first: a passing command until it has ended, and
/// the stalling command of `dir` until it wrote its pids; it then raises the cancel itself. Only the first command runs against the 2 s,
/// however busy the machine is.
struct LimitForTheFirst {
    dir: PathBuf,
    controls: Controls,
    raised: Raised,
    seen: Mutex<usize>,
}

impl StepWatch for LimitForTheFirst {
    fn wrap(&self, argv: Vec<String>, _path: &[PathBuf]) -> Vec<String> {
        argv
    }
    fn started(&self, command: &str, pid: Option<u32>) {
        let mut seen = self.seen.lock().unwrap();
        *seen += 1;
        if *seen == 1 {
            return;
        }
        let pid = pid.expect("the system named the pid");
        let stalls = command == self.dir.join("stall.sh").display().to_string();
        let until = Instant::now() + WAIT / 2;
        while !(zombie(pid) || stalls && written(&self.dir).is_some()) {
            assert!(
                Instant::now() < until,
                "`{command}` did not come to its point"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        if stalls && let Some(c) = self.controls.lock().unwrap().clone() {
            *self.raised.lock().unwrap() = Some(Instant::now());
            raise(&c);
        }
    }
    fn output(&self, _bytes: &[u8]) {}
    fn ended(&self, _pid: Option<u32>) {}
}

/// Runs `d` with a step limit of 2 s that only its first command reaches, and raises the cancel once the stalling command of `dir` runs
/// ([`LimitForTheFirst`]).
async fn cancel_in_the_stall_with_a_short_step(d: &Direct, dir: &Path) -> InvocationResponse {
    let controls: Controls = Arc::default();
    let raised: Raised = Arc::default();
    let watch = Arc::new(LimitForTheFirst {
        dir: dir.to_path_buf(),
        controls: controls.clone(),
        raised: raised.clone(),
        seen: Mutex::new(0),
    });
    let (resp, ended) = STEP_WATCH
        .scope(
            watch as Arc<dyn StepWatch>,
            run_with(d, cue(&controls), short_step()),
        )
        .await
        .expect("the run ended within the test's wait");
    within_bound(&raised, ended);
    resp
}

/// The stored report, checked as run-session checks it.
fn checked(d: &Direct, resp: &InvocationResponse) -> TestReport {
    let r = report_of(d).expect("the report was stored");
    r.validate(RUN, resp.last_commit_sha.as_deref().unwrap())
        .expect("the report passes validate");
    r
}

/// The `Tests` sentence names no pass: no claim, no exit code 0 and no count of passed tests.
fn reads_as_no_pass(r: &TestReport) {
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    let sentence = s.sentence();
    for pass in ["exited 0", "passed", "pass in a clean checkout"] {
        assert!(!sentence.contains(pass), "{pass:?} in {sentence:?}");
    }
}

/// Ends the process `pid` if it is still there.
fn end(pid: u32) {
    if alive(pid) {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
}

// ---- a command stopped at its own limit -----------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_command_at_its_own_limit_then_a_pass_then_the_cancel_keeps_the_report_timed_out()
 {
    let dir = common::scratch("i1494fix-limit");
    let stall = stalling_command(&dir);
    let d = rig(&format!("sleep 30\n{PASS}\n{}\n", stall.display())).await;
    let resp = cancel_in_the_stall_with_a_short_step(&d, &dir).await;
    let r = checked(&d, &resp);
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(2, 3).as_str()));
    assert!(r.steps[0].timed_out, "{:?}", r.steps[0]);
    assert_eq!(r.steps[0].limit_s, Some(2), "{:?}", r.steps[0]);
    ran(&r.steps[1], 1, 0, 0);
    not_run_with(&r.steps[2], "stopped by ham cancel");
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    assert_eq!(
        s.timed_out.as_ref().map(|t| t.command.as_str()),
        Some("sleep 30")
    );
    let sentence = s.sentence();
    println!("summary of A at its limit, B passed, the cancel in C: {sentence}");
    assert_eq!(
        sentence,
        "`sleep 30` timed out after 2 s; the commands that finished are listed in the report. ham cancel stopped the report after 2 of 3 test commands had ended. Commands that finished: `echo \"1 passed in 0.01s\"` ended with exit 0 and 1 of 1 passed."
    );
    let (status, text) = ended_event(&d);
    assert_eq!(status, "timed_out");
    assert_eq!(
        text,
        "Stopped by ham cancel: 2 of 3 commands had finished; the report is saved with the run."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_command_at_its_own_limit_alone_then_the_cancel_keeps_the_report_timed_out() {
    let dir = common::scratch("i1494fix-limit-alone");
    let stall = stalling_command(&dir);
    let d = rig(&format!("sleep 30\n{}\n", stall.display())).await;
    let resp = cancel_in_the_stall_with_a_short_step(&d, &dir).await;
    let r = checked(&d, &resp);
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(1, 2).as_str()));
    assert!(r.steps[0].timed_out, "{:?}", r.steps[0]);
    not_run_with(&r.steps[1], "stopped by ham cancel");
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    let sentence = s.sentence();
    println!("summary of A alone at its limit, the cancel in B: {sentence}");
    assert_eq!(
        sentence,
        "`sleep 30` timed out after 2 s; the commands that finished are listed in the report. ham cancel stopped the report after 1 of 2 test commands had ended."
    );
    let (status, _) = ended_event(&d);
    assert_eq!(status, "timed_out");
}

// ---- the words of the Tests line ------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_four_of_eight_finished_one_without_counts_says_the_cancel_and_no_pass() {
    let dir = common::scratch("i1494fix-four");
    let stall = stalling_command(&dir);
    let file = format!(
        "{PASS}\n{PASS}\n{PASS}\ntrue\n{}\n{PASS}\n{PASS}\n{PASS}\n",
        stall.display()
    );
    let d = rig(&file).await;
    let resp = cancel_in_the_stall(&d, &dir).await;
    let r = checked(&d, &resp);
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(4, 8).as_str()));
    for s in &r.steps[..3] {
        ran(s, 1, 0, 0);
    }
    assert_eq!(r.steps[3].exit_code, Some(0), "{:?}", r.steps[3]);
    assert_eq!(r.steps[3].counts, None, "{:?}", r.steps[3]);
    not_run_with(&r.steps[4], "stopped by ham cancel");
    reads_as_no_pass(&r);
    assert_eq!(
        r.summary().sentence(),
        "NOT RUN: ham cancel stopped the report: 4 of 8 commands had finished."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_two_of_eight_finished_without_counts_says_the_cancel_and_no_pass() {
    let dir = common::scratch("i1494fix-two");
    let stall = stalling_command(&dir);
    let file = format!(
        "true\ntrue\n{}\n{PASS}\n{PASS}\n{PASS}\n{PASS}\n{PASS}\n",
        stall.display()
    );
    let d = rig(&file).await;
    let resp = cancel_in_the_stall(&d, &dir).await;
    let r = checked(&d, &resp);
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(2, 8).as_str()));
    reads_as_no_pass(&r);
    assert_eq!(
        r.summary().sentence(),
        "NOT RUN: ham cancel stopped the report: 2 of 8 commands had finished."
    );
}

/// A stand-in for npm on the steps' search path: `npm ci` ends with 0, `npm test` starts the stalling command `stall`.
fn npm_stand_in(stall: &Path) -> String {
    let mut s = String::from("#!/bin/sh\n");
    s.push_str("if [ \"$1\" = ci ]; then echo 'added 0 packages'; exit 0; fi\n");
    s.push_str(&format!(
        "if [ \"$1\" = test ]; then exec '{}'; fi\n",
        stall.display()
    ));
    s.push_str("exit 2\n");
    s
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_npm_ci_finished_and_npm_test_stopped_says_the_cancel_and_no_exit_code() {
    let dir = common::scratch("i1494fix-npm");
    let stall = stalling_command(&dir);
    let d = rig("setup: npm ci\nnpm test\n").await;
    executable(&d.dir.join("engine-bin").join("npm"), &npm_stand_in(&stall));
    let resp = cancel_in_the_stall(&d, &dir).await;
    let r = checked(&d, &resp);
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(1, 2).as_str()));
    assert_eq!(r.steps[0].role, TestStepRole::Setup);
    assert_eq!(r.steps[0].exit_code, Some(0), "{:?}", r.steps[0]);
    not_run_with(&r.steps[1], "stopped by ham cancel");
    let sentence = r.summary().sentence();
    assert!(!sentence.contains("no code"), "{sentence}");
    assert_eq!(
        sentence,
        "NOT RUN: ham cancel stopped the report: 1 of 2 commands had finished."
    );
}

/// One of the three commands that finished failed: the `Tests` line names the failure first and then the cancel, with the count of all five
/// test commands (issue 1500). The cancel stands in the report's reason and in the lines of EVIDENCE.md too.
#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_one_of_three_finished_failed_names_the_failure_and_keeps_the_cancel_in_the_report()
 {
    let dir = common::scratch("i1494fix-failed");
    let stall = stalling_command(&dir);
    let failing = "sh -c 'echo \"1 failed in 0.01s\"; exit 1'";
    let file = format!("{failing}\n{PASS}\n{PASS}\n{}\n{PASS}\n", stall.display());
    let d = rig(&file).await;
    let resp = cancel_in_the_stall(&d, &dir).await;
    let r = checked(&d, &resp);
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(3, 5).as_str()));
    ran(&r.steps[0], 0, 1, 1);
    let s = r.summary();
    assert_eq!(s.claim(), None, "{s:?}");
    assert_eq!(
        s.sentence(),
        "1 of 5 test commands failed in a clean checkout. `sh -c 'echo \"1 failed in 0.01s\"; exit 1'` exited 1; the runner reported 0 passed, 1 failed for it. ham cancel stopped the report after 3 of 5 test commands had ended."
    );
    assert_eq!(
        s.reason.as_deref().and_then(|r| r.lines().next()),
        Some(stopped_reason(3, 5).as_str())
    );
    let stopped_line = format!("`{}`: not run (stopped by ham cancel).", stall.display());
    assert!(s.details.contains(&stopped_line), "{:?}", s.details);
    let kept_out = format!("`{PASS}`: not run (not started: the run was cancelled).");
    assert!(s.details.contains(&kept_out), "{:?}", s.details);
}

// ---- what counts as finished ----------------------------------------------------------------------------------------------------

/// A command that cannot be read: an unbalanced quote.
const UNREADABLE: &str = "echo \"unbalanced";

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_first_command_that_was_not_run_then_the_cancel_is_a_report_not_run() {
    let dir = common::scratch("i1494fix-none");
    let stall = stalling_command(&dir);
    let d = rig(&format!("{UNREADABLE}\n{}\n{PASS}\n", stall.display())).await;
    cancel_in_the_stall(&d, &dir).await;
    stopped_before_a_command(&d);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_command_that_was_not_run_is_not_counted_as_finished() {
    let dir = common::scratch("i1494fix-count");
    let stall = stalling_command(&dir);
    let d = rig(&format!(
        "{UNREADABLE}\n{PASS}\n{}\n{PASS}\n",
        stall.display()
    ))
    .await;
    let resp = cancel_in_the_stall(&d, &dir).await;
    let r = checked(&d, &resp);
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(1, 4).as_str()));
    assert!(r.steps[0].is_not_run(), "{:?}", r.steps[0]);
    ran(&r.steps[1], 1, 0, 0);
    not_run_with(&r.steps[2], "stopped by ham cancel");
    let (_, text) = ended_event(&d);
    assert_eq!(
        text,
        "Stopped by ham cancel: 1 of 4 commands had finished; the report is saved with the run."
    );
}

// ---- the npm cache of a command that finished -----------------------------------------------------------------------------------

/// A command that fills its npm cache, writes where the cache is to `named` and passes.
fn filling_command(dir: &Path, named: &Path) -> PathBuf {
    let script = dir.join("fill.sh");
    let mut text = String::from("#!/bin/sh\n");
    text.push_str("mkdir -p \"$npm_config_cache/_cacache\" && echo blob > \"$npm_config_cache/_cacache/entry\"\n");
    text.push_str(&format!(
        "echo \"$npm_config_cache\" > '{}'\n",
        named.display()
    ));
    text.push_str("echo \"1 passed in 0.01s\"\n");
    executable(&script, &text);
    script
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_the_npm_cache_of_a_finished_command_is_emptied_when_the_cancel_comes_as_it_ends()
{
    let dir = common::scratch("i1494fix-npm-cache");
    let named = dir.join("cache-of-the-step");
    let script = filling_command(&dir, &named);
    let d = rig(&format!("{}\n{PASS}\n", script.display())).await;
    // The cancel is raised when the first command has ended and before its npm cache is emptied (the step watch's `ended`).
    run_cancelling_after(&d, 1).await;
    let cache = PathBuf::from(std::fs::read_to_string(&named).unwrap().trim());
    let left = || -> Vec<u32> {
        std::fs::read_dir(&cache)
            .map(|d| d.flatten().map(|_| 0u32).collect())
            .unwrap_or_default()
    };
    assert!(
        gone(left).await.is_empty(),
        "the npm cache of the finished command stays: {}",
        cache.display()
    );
    let r = report_of(&d).expect("the report was stored");
    ran(&r.steps[0], 1, 0, 0);
    not_run_with(&r.steps[1], "not started: the run was cancelled");
}

// ---- the cancel right before a command starts -----------------------------------------------------------------------------------

/// The step watch of the report: right before the `nth` command starts (`wrap`, the last step before `spawn`), it raises the cancel, and it
/// keeps whether a command was started after that.
struct CancelBeforeStart {
    nth: usize,
    seen: Mutex<usize>,
    raised: Mutex<bool>,
    started_after: Mutex<bool>,
    controls: Controls,
}

impl StepWatch for CancelBeforeStart {
    fn wrap(&self, argv: Vec<String>, _path: &[PathBuf]) -> Vec<String> {
        let mut n = self.seen.lock().unwrap();
        *n += 1;
        if *n == self.nth
            && let Some(c) = self.controls.lock().unwrap().clone()
        {
            raise(&c);
            *self.raised.lock().unwrap() = true;
        }
        argv
    }
    fn started(&self, _command: &str, _pid: Option<u32>) {
        if *self.raised.lock().unwrap() {
            *self.started_after.lock().unwrap() = true;
        }
    }
    fn output(&self, _bytes: &[u8]) {}
    fn ended(&self, _pid: Option<u32>) {}
}

/// Runs `d` with a step watch that raises the cancel right before the `nth` command the report starts; whether a command was started after
/// the cancel.
async fn run_cancelling_before_start(d: &Direct, nth: usize) -> bool {
    let controls: Controls = Arc::default();
    let watch = Arc::new(CancelBeforeStart {
        nth,
        seen: Mutex::new(0),
        raised: Mutex::new(false),
        started_after: Mutex::new(false),
        controls: controls.clone(),
    });
    STEP_WATCH
        .scope(
            watch.clone() as Arc<dyn StepWatch>,
            run_with(d, cue(&controls), settings()),
        )
        .await
        .expect("the run ended within the test's wait");
    assert!(*watch.raised.lock().unwrap(), "the cancel was raised");
    *watch.started_after.lock().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_cancel_right_before_a_command_starts_starts_it_not() {
    let dir = common::scratch("i1494fix-spawn");
    let marker = dir.join("second");
    let d = rig(&format!("{PASS}\ntouch {}\n{PASS}\n", marker.display())).await;
    let started_after = run_cancelling_before_start(&d, 2).await;
    assert!(
        !started_after,
        "the second command was started after the cancel"
    );
    assert!(
        !marker.exists(),
        "the second command started after the cancel"
    );
    let r = report_of(&d).expect("the report was stored");
    assert_eq!(r.reason.as_deref(), Some(stopped_reason(1, 3).as_str()));
    ran(&r.steps[0], 1, 0, 0);
    not_run_with(&r.steps[1], "stopped by ham cancel");
    not_run_with(&r.steps[2], "not started: the run was cancelled");
}

// ---- a command that had ended when the cancel came ------------------------------------------------------------------------------

/// The step watch of the report: when the first command has started, it waits until that command has ended (its process is a zombie that
/// nobody reaped yet) and raises the cancel then, so the cancel is up while the end of the command is not yet seen.
struct CancelAfterTheEnd {
    controls: Controls,
    done: Mutex<bool>,
}

impl StepWatch for CancelAfterTheEnd {
    fn wrap(&self, argv: Vec<String>, _path: &[PathBuf]) -> Vec<String> {
        argv
    }
    fn started(&self, _command: &str, pid: Option<u32>) {
        let mut done = self.done.lock().unwrap();
        if *done {
            return;
        }
        *done = true;
        let pid = pid.expect("the system named the pid");
        let until = Instant::now() + GONE;
        while !zombie(pid) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(zombie(pid), "the command {pid} did not end");
        if let Some(c) = self.controls.lock().unwrap().clone() {
            raise(&c);
        }
    }
    fn output(&self, _bytes: &[u8]) {}
    fn ended(&self, _pid: Option<u32>) {}
}

/// Whether `pid` has ended and is not reaped yet.
fn zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| rest.starts_with('Z')))
        .unwrap_or(false)
}

/// On a runtime of one thread the end of the command reaches the report only when that thread waits for events: the cancel, raised in the
/// same turn as the command started, is seen first.
#[tokio::test]
async fn i1494fix_a_command_that_had_ended_when_the_cancel_came_keeps_its_exit_code() {
    let failing = "sh -c 'echo \"1 failed in 0.01s\"; exit 3'";
    let d = rig(&format!("{failing}\n{PASS}\n")).await;
    let controls: Controls = Arc::default();
    let watch = Arc::new(CancelAfterTheEnd {
        controls: controls.clone(),
        done: Mutex::new(false),
    });
    STEP_WATCH
        .scope(
            watch as Arc<dyn StepWatch>,
            run_with(&d, cue(&controls), settings()),
        )
        .await
        .expect("the run ended within the test's wait");
    let r = report_of(&d).expect("the report was stored");
    assert_eq!(
        r.reason.as_deref(),
        Some(stopped_reason(1, 2).as_str()),
        "{r:?}"
    );
    ran(&r.steps[0], 0, 1, 3);
    not_run_with(&r.steps[1], "not started: the run was cancelled");
}

// ---- the services ---------------------------------------------------------------------------------------------------------------

/// A Compose file with one service the report has a local server for.
const COMPOSE: (&str, &str) = ("compose.yaml", "services:\n  db:\n    image: postgres:16\n");

/// A stand-in for `ham-services` whose start writes `started` and whose stop writes `stopped` in `dir`.
fn recording_services(dir: &Path) -> String {
    let mut s = String::from("#!/bin/sh\n");
    s.push_str(&format!(
        "if [ \"$1\" = postgres ]; then echo started >> '{}'; fi\n",
        dir.join("started").display()
    ));
    s.push_str(&format!(
        "if [ \"$1\" = stop ]; then echo stopped >> '{}'; fi\n",
        dir.join("stopped").display()
    ));
    s.push_str("exit 0\n");
    s
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_cancel_before_any_service_start_began_starts_and_stops_no_server() {
    let dir = common::scratch("i1494fix-no-stop");
    let marker = dir.join("ran");
    let d = rig_with(
        &format!("touch {}\n", marker.display()),
        3600,
        vec![COMPOSE],
    )
    .await;
    executable(
        &d.dir.join("engine-bin").join("ham-services"),
        &recording_services(&dir),
    );
    // The first command the report starts is the start of the service: the cancel comes right before it.
    let started_after = run_cancelling_before_start(&d, 1).await;
    assert!(
        !dir.join("stopped").exists(),
        "the report stopped servers although no start began"
    );
    assert!(
        !started_after,
        "the start of the service was started after the cancel"
    );
    assert!(
        !dir.join("started").exists(),
        "the start of the service ran after the cancel"
    );
    assert!(!marker.exists(), "a command started after the cancel");
    stopped_before_a_command(&d);
}

/// A stand-in for `ham-services` whose start launches a server in a session of its own, as `ham-services` does, before any pid file: the
/// server names the data folder of the services in its command line (as PostgreSQL's `-D <folder>` does), the start writes the server's pid
/// to `server` and waits. Its stop does nothing.
fn setsid_services(server: &Path) -> String {
    let mut s = String::from("#!/bin/sh\n");
    s.push_str("if [ \"$1\" = postgres ]; then\n");
    s.push_str("  trap '' TERM\n");
    s.push_str("  mkdir -p \"$TMPDIR/ham-services/postgres/data\"\n");
    s.push_str("  setsid sh -c 'trap \"\" TERM; while :; do sleep 1; done' server \"$TMPDIR/ham-services/postgres/data\" &\n");
    s.push_str(&format!(
        "  echo \"$!\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n",
        server.display()
    ));
    s.push_str("  wait\nfi\nexit 0\n");
    s
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_server_launched_with_setsid_before_its_pid_file_is_ended() {
    let dir = common::scratch("i1494fix-setsid");
    let marker = dir.join("ran");
    let d = rig_with(
        &format!("touch {}\n", marker.display()),
        3600,
        vec![COMPOSE],
    )
    .await;
    let server = dir.join("server");
    executable(
        &d.dir.join("engine-bin").join("ham-services"),
        &setsid_services(&server),
    );
    let controls: Controls = Arc::default();
    let seen = server.clone();
    let raised = cancel_when(&controls, move || seen.exists());
    let (_, ended) = run_with(&d, cue(&controls), settings())
        .await
        .expect("the report was still starting its service when the test's wait ended");
    within_bound(&raised, ended);
    let pid: u32 = std::fs::read_to_string(&server)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let left = gone(|| [pid].into_iter().filter(|&p| alive(p)).collect()).await;
    // A server the report left is ended here, so a red run leaves nothing behind either.
    end(pid);
    assert!(
        left.is_empty(),
        "the server {pid} the start launched still runs"
    );
    assert!(!marker.exists(), "a command started after the cancel");
    stopped_before_a_command(&d);
}

// ---- the report's git calls -----------------------------------------------------------------------------------------------------

/// The variable that tells the second process where the stand-in git and its hold files are; no product code reads it.
const STAND_IN_VAR: &str = "I1494FIX_GIT_DIR";

/// The git of this machine's search path, before the stand-in leads it.
fn real_git() -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|git| git.is_file() && !git.starts_with(std::env::temp_dir()))
        })
        .expect("git on the search path")
}

/// A `git` that holds the first call `clone` or `ls-tree` of the report (one whose folder or arguments name a folder `report-...`) whose hold
/// file `<dir>/hold-<word>` is there, as a clone from a bundle holds while the `git index-pack` it started reads: it starts a child that waits,
/// writes `<its pid> <the child's pid>` to `<dir>/held` and waits for the child. Every other call is the real git as it is.
fn holding_git(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mut s = String::from("#!/bin/sh\n");
    s.push_str(&format!("D='{}'\n", dir.display()));
    s.push_str("w=\nfor a in \"$@\"; do if [ \"$a\" = clone ] || [ \"$a\" = ls-tree ]; then w=$a; break; fi; done\n");
    s.push_str("here=\"$PWD $*\"\n");
    s.push_str("if [ -n \"$w\" ] && [ -f \"$D/hold-$w\" ] && [ \"${here#*/report-}\" != \"$here\" ]; then\n");
    s.push_str("  mv \"$D/hold-$w\" \"$D/taken-$w\"\n  sleep 600 &\n");
    s.push_str("  echo \"$$ $!\" > \"$D/held.tmp\" && mv \"$D/held.tmp\" \"$D/held\"\n  wait\n  exit 1\nfi\n");
    // A call `ls-tree` of the report whose mark file is there is the real git, and says when it is over.
    s.push_str("if [ -n \"$w\" ] && [ -f \"$D/mark-$w\" ] && [ \"${here#*/report-}\" != \"$here\" ]; then\n");
    s.push_str(&format!("  '{}' \"$@\"\n  c=$?\n", real_git().display()));
    s.push_str(
        "  echo $$ > \"$D/marked.tmp\" && mv \"$D/marked.tmp\" \"$D/marked\"\n  exit $c\nfi\n",
    );
    s.push_str(&format!("exec '{}' \"$@\"\n", real_git().display()));
    executable(&bin.join("git"), &s);
    bin
}

/// The program `name` of this machine's search path.
fn on_the_path(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|p| p.is_file())
        })
        .unwrap_or_else(|| panic!("{name} on the search path"))
}

/// Puts a `chown` beside the stand-in git of `dir`: it holds the call for the folder `<name>` of a report whose hold file
/// `<dir>/hold-<name>` is there, as the walk of a very large folder would: it writes its pid twice to `<dir>/held` (it starts no other
/// process) and sleeps. Every other call is the real `chown`.
fn holding_chown(dir: &Path) {
    let mut s = String::from("#!/bin/sh\n");
    s.push_str(&format!("D='{}'\n", dir.display()));
    s.push_str("for a in \"$@\"; do last=$a; done\nw=${last##*/}\n");
    s.push_str("if [ -f \"$D/hold-$w\" ] && [ \"${last#*/report-}\" != \"$last\" ]; then\n");
    s.push_str("  mv \"$D/hold-$w\" \"$D/taken-$w\"\n");
    s.push_str("  echo \"$$ $$\" > \"$D/held.tmp\" && mv \"$D/held.tmp\" \"$D/held\"\n");
    s.push_str("  exec sleep 600 > /dev/null 2>&1\nfi\n");
    s.push_str(&format!(
        "exec '{}' \"$@\"\n",
        on_the_path("chown").display()
    ));
    executable(&dir.join("bin").join("chown"), &s);
}

/// Puts a `kill` beside the stand-in git of `dir`: it holds the first call that signals a process group (`-KILL -- -<group>`) when the hold
/// file `<dir>/hold-kill` is there: it writes its pid twice to `<dir>/held`, signals nothing and sleeps. Every other call is the real `kill`.
fn holding_kill(dir: &Path) {
    let mut s = String::from("#!/bin/sh\n");
    s.push_str(&format!("D='{}'\n", dir.display()));
    s.push_str("if [ \"$2\" = -- ] && mv \"$D/hold-kill\" \"$D/taken-kill\" 2> /dev/null; then\n");
    s.push_str("  echo \"$$ $$\" > \"$D/held.tmp\" && mv \"$D/held.tmp\" \"$D/held\"\n");
    s.push_str("  exec sleep 600 > /dev/null 2>&1\nfi\n");
    s.push_str(&format!(
        "exec '{}' \"$@\"\n",
        on_the_path("kill").display()
    ));
    executable(&dir.join("bin").join("kill"), &s);
}

/// What the held program wrote: its own pid and its child's; `None` until it wrote it.
fn held(dir: &Path) -> Option<(u32, u32)> {
    let text = std::fs::read_to_string(dir.join("held")).ok()?;
    let mut words = text.split_whitespace();
    Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
}

/// In the first process the stand-in is made and the test starts itself once more with it first on the search path, waits for that process
/// and wants it to have passed; the answer is then `None`. In the second process the answer is the folder of the stand-in, and the test goes on.
fn second_process(test: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(STAND_IN_VAR) {
        return Some(PathBuf::from(dir));
    }
    let dir = common::scratch("i1494fix-git");
    let bin = holding_git(&dir);
    holding_chown(&dir);
    holding_kill(&dir);
    let search = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("PATH", search)
        .env(STAND_IN_VAR, &dir)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    // A held child the second process left is ended here, so a failed run leaves nothing behind either.
    if let Some((_, child)) = held(&dir) {
        end(child);
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "{test}, in the process whose search path leads with the stand-in git:\n{text}"
    );
    print!("{}", String::from_utf8_lossy(&out.stdout));
    None
}

/// The folders `report-...` in the agent data folder of `d`.
fn report_folders(d: &Direct) -> Vec<String> {
    std::fs::read_dir(d.agent_data())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("report-"))
                .collect()
        })
        .unwrap_or_default()
}

/// Holds the report's git call `word`, raises the cancel while it is held, and wants the held git and its child gone, no folder of the report
/// left and the report stored as stopped before a command finished.
async fn cancel_while_git_holds(dir: &Path, word: &str, label: &str) {
    std::fs::write(dir.join(format!("hold-{word}")), "").unwrap();
    let scratch = common::scratch(label);
    let marker = scratch.join("ran");
    let d = rig(&format!("touch {}\n", marker.display())).await;
    let controls: Controls = Arc::default();
    let seen = dir.to_path_buf();
    let raised = cancel_when(&controls, move || held(&seen).is_some());
    let (_, ended) = run_with(&d, cue(&controls), settings())
        .await
        .expect("the report was still in its git call when the test's wait ended");
    within_bound(&raised, ended);
    let (git, child) = held(dir).expect("the stand-in held the call");
    // Right after the report: a process the cancel left would still write in the folder that went.
    let left: Vec<u32> = [git, child].into_iter().filter(|&p| alive(p)).collect();
    end(child);
    assert!(
        left.is_empty(),
        "the held git {git} or the child {child} it started still runs after the report: {left:?}"
    );
    let folders = report_folders(&d);
    assert!(
        folders.is_empty(),
        "a folder of the report stays: {folders:?}"
    );
    assert!(!marker.exists(), "a command started after the cancel");
    stopped_before_a_command(&d);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_cancel_during_the_clone_ends_the_helper_git_started() {
    let Some(dir) = second_process(
        "i1494fix_cancel_words::i1494fix_a_cancel_during_the_clone_ends_the_helper_git_started",
    ) else {
        return;
    };
    cancel_while_git_holds(&dir, "clone", "i1494fix-clone").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_cancel_during_the_read_of_the_base_log_ends_its_git_and_removes_the_folder() {
    let Some(dir) = second_process(
        "i1494fix_cancel_words::i1494fix_a_cancel_during_the_read_of_the_base_log_ends_its_git_and_removes_the_folder",
    ) else {
        return;
    };
    cancel_while_git_holds(&dir, "ls-tree", "i1494fix-ls-tree").await;
}

// ---- the change of the checkout's owner -----------------------------------------------------------------------------------------

/// A stand-in for `chown` that does not end: it writes its pid to `<dir>/chown.pid` and sleeps.
fn endless_chown(dir: &Path) -> PathBuf {
    let program = dir.join("chown-stand-in");
    let mut text = String::from("#!/bin/sh\n");
    text.push_str(&format!(
        "echo \"$$\" > '{0}/chown.tmp' && mv '{0}/chown.tmp' '{0}/chown.pid'\n",
        dir.display()
    ));
    text.push_str("exec sleep 600\n");
    executable(&program, &text);
    program
}

/// The change of the checkout's owner ends with the cancel: the `chown` is killed and reaped, and the call answers within the bound of its
/// reap, not when the walk would end.
#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_the_change_of_the_checkouts_owner_ends_with_the_cancel() {
    let dir = common::scratch("i1494fix-chown");
    let program = endless_chown(&dir);
    let (tx, rx) = tokio::sync::watch::channel(false);
    let cancel = agentd::direct::report::cancel::Cancel::of(rx);
    let (seen, at) = (dir.clone(), Instant::now());
    let raiser = tokio::spawn(async move {
        while !seen.join("chown.pid").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.send_replace(true);
    });
    let answered = tokio::time::timeout(
        Duration::from_secs(10),
        agentd::direct::report::chown_until_with(&program, &dir, (1, 1), &cancel),
    )
    .await;
    raiser.await.unwrap();
    assert!(
        answered.is_ok(),
        "the change of the owner went on 10 s after the cancel"
    );
    assert!(
        at.elapsed() < Duration::from_secs(10),
        "the call took {} ms",
        at.elapsed().as_millis()
    );
    let pid: u32 = std::fs::read_to_string(dir.join("chown.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let left = gone(|| [pid].into_iter().filter(|&p| alive(p)).collect()).await;
    end(pid);
    assert!(
        left.is_empty(),
        "the chown {pid} still runs after the cancel"
    );
}

// ---- a removal that does not end ------------------------------------------------------------------------------------------------

/// The threads for blocking work of the runtime of [`on_a_small_pool`].
const POOL: usize = 4;
/// How long the pool is held for a report that does not go on after the cancel. The waits of a report that the held pool reaches have
/// bounds that add up to less than half of it.
const HELD: Duration = Duration::from_secs(20);

/// Runs `test` on a runtime with [`POOL`] threads for blocking work, which [`PoolHold`] can hold.
fn on_a_small_pool(test: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(POOL)
        .enable_all()
        .build()
        .unwrap()
        .block_on(test);
}

/// Holds every thread for blocking work: a removal the report asks for then does not begin, so a wait for its end without a bound goes on
/// until the pool is free, as the wait for a very large folder would.
#[derive(Default)]
struct PoolHold {
    free: Mutex<Vec<mpsc::Sender<()>>>,
    holding: Arc<AtomicUsize>,
}

impl PoolHold {
    /// Asks for every thread at the first call; whether all of them are held now.
    fn take(&self) -> bool {
        let mut free = self.free.lock().unwrap();
        if free.is_empty() {
            for _ in 0..POOL {
                let (tx, rx) = mpsc::channel::<()>();
                free.push(tx);
                let holding = self.holding.clone();
                tokio::task::spawn_blocking(move || {
                    holding.fetch_add(1, Ordering::SeqCst);
                    let _ = rx.recv();
                });
            }
        }
        self.holding.load(Ordering::SeqCst) == POOL
    }

    fn free(&self) {
        self.free.lock().unwrap().clear();
    }
}

/// What a run whose pool was held from its cancel on did meanwhile.
struct WhileHeld {
    /// How long after the cancel the report was made; `None` when it still waited after [`HELD`].
    went_on: Option<Duration>,
    /// Whether the folder was still there then.
    there: bool,
}

/// Drives `run` while `pool` is held, until the log line of the cancelled report (written when the report is made, before its store) or for
/// [`HELD`] after the cancel, looks at `there`, frees the pool and lets the run end.
async fn while_the_pool_is_held(
    d: &Direct,
    run: impl std::future::Future<Output = Option<(InvocationResponse, Instant)>>,
    raised: &Raised,
    pool: &PoolHold,
    there: impl Fn() -> bool,
) -> WhileHeld {
    let look = async {
        let until = Instant::now() + WAIT;
        let at = loop {
            if let Some(at) = *raised.lock().unwrap() {
                break at;
            }
            assert!(Instant::now() < until, "the cancel was not raised");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let made = |l: &String| l.starts_with("direct report stopped by the user's cancel");
        let went_on = loop {
            if d.log.lines().iter().any(made) {
                break Some(at.elapsed());
            }
            if at.elapsed() > HELD {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let there = there();
        pool.free();
        WhileHeld { went_on, there }
    };
    let (ended, held) = tokio::join!(run, look);
    ended.expect("the run ended within the test's wait");
    held
}

/// The folders of the agent data folder of `d` whose name starts with `prefix`, as [`gone`] counts them.
fn left_folders(d: &Direct, prefix: &str) -> Vec<u32> {
    std::fs::read_dir(d.agent_data())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
                .map(|_| 0)
                .collect()
        })
        .unwrap_or_default()
}

/// The cancel comes during the clone, before the plan was read: the report goes on although the removal of its folder has not ended, and
/// the removal goes on in its thread.
#[test]
fn i1494fix_a_removal_of_the_reports_folder_that_does_not_end_does_not_hold_the_cancel() {
    let Some(dir) = second_process(
        "i1494fix_cancel_words::i1494fix_a_removal_of_the_reports_folder_that_does_not_end_does_not_hold_the_cancel",
    ) else {
        return;
    };
    on_a_small_pool(async move {
        std::fs::write(dir.join("hold-clone"), "").unwrap();
        let d = rig(&format!("{PASS}\n")).await;
        let pool = Arc::new(PoolHold::default());
        let controls: Controls = Arc::default();
        let (seen, hold) = (dir.clone(), pool.clone());
        let raised = cancel_when(&controls, move || held(&seen).is_some() && hold.take());
        let run = run_with(&d, cue(&controls), settings());
        let there = || !left_folders(&d, "report-").is_empty();
        let w = while_the_pool_is_held(&d, run, &raised, &pool, there).await;
        assert!(
            w.went_on.is_some(),
            "{} s after the cancel the report still waited for the removal of its folder",
            HELD.as_secs()
        );
        assert!(w.there, "the removal was not held");
        assert!(
            gone(|| left_folders(&d, "report-")).await.is_empty(),
            "the removal did not go on after the report"
        );
        stopped_before_a_command(&d);
    });
}

/// The cancel comes during the start of a service: neither the npm cache that is emptied behind `ham-services stop` nor the last look for
/// a server holds the report, and the look goes on in its thread and ends the server.
#[test]
fn i1494fix_an_npm_cache_that_does_not_empty_does_not_hold_the_stop_of_the_servers() {
    on_a_small_pool(async {
        let dir = common::scratch("i1494fix-stop-held");
        let d = rig_with(&format!("{PASS}\n"), 3600, vec![COMPOSE]).await;
        let server = dir.join("server");
        executable(
            &d.dir.join("engine-bin").join("ham-services"),
            &setsid_services(&server),
        );
        let pool = Arc::new(PoolHold::default());
        let controls: Controls = Arc::default();
        let (seen, hold) = (server.clone(), pool.clone());
        let raised = cancel_when(&controls, move || seen.exists() && hold.take());
        let run = run_with(&d, cue(&controls), settings());
        let w = while_the_pool_is_held(&d, run, &raised, &pool, || true).await;
        let pid: u32 = std::fs::read_to_string(&server)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let left = gone(|| [pid].into_iter().filter(|&p| alive(p)).collect()).await;
        end(pid);
        assert!(
            w.went_on.is_some(),
            "{} s after the cancel the report still waited behind the stop of its servers",
            HELD.as_secs()
        );
        assert!(
            left.is_empty(),
            "the look for the server {pid} did not go on after the report"
        );
        stopped_before_a_command(&d);
    });
}

/// The cancel comes while a command runs: the report goes on although the removal of the commands' temp folder has not ended, and the
/// removal goes on in its thread.
#[test]
fn i1494fix_a_removal_of_the_commands_temp_folder_that_does_not_end_does_not_hold_the_cancel() {
    on_a_small_pool(async {
        let dir = common::scratch("i1494fix-tmp-held");
        let stall = stalling_command(&dir);
        let d = rig(&format!("{PASS}\n{}\n", stall.display())).await;
        let pool = Arc::new(PoolHold::default());
        let controls: Controls = Arc::default();
        let (seen, hold) = (dir.clone(), pool.clone());
        let raised = cancel_when(&controls, move || written(&seen).is_some() && hold.take());
        let run = run_with(&d, cue(&controls), settings());
        let tmp = || written(&dir).expect("the command wrote its folder").2;
        let w = while_the_pool_is_held(&d, run, &raised, &pool, || tmp().exists()).await;
        assert!(
            w.went_on.is_some(),
            "{} s after the cancel the report had not gone on",
            HELD.as_secs()
        );
        assert!(
            w.there,
            "the report waited for the whole removal of the commands' temp folder"
        );
        let left = || tmp().exists().then_some(0).into_iter().collect();
        assert!(
            gone(left).await.is_empty(),
            "the removal did not go on after the report"
        );
        let r = report_of(&d).expect("the report was stored");
        assert_eq!(r.reason.as_deref(), Some(stopped_reason(1, 2).as_str()));
    });
}

// ---- a change of owner through the whole report ---------------------------------------------------------------------------------

/// A module in front of the report that gives it a test user, as a stage whose engine has a user of its own does: the user of this process,
/// so no right is needed.
struct TestUser((u32, u32));

impl DirectHook for TestUser {
    fn name(&self) -> &'static str {
        "i1494fix-test-user"
    }
    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> agentd::BoxFuture<'a, Result<(), String>> {
        ctx.engine_uid = Some(self.0);
        Box::pin(async { Ok(()) })
    }
}

/// Holds the `chown` of the report's folder `name`, raises the cancel while it is held, and wants the report to end within the bound of a
/// cancel, the held `chown` gone and the report stored as stopped before a command finished. No command starts.
async fn cancel_while_chown_holds(dir: &Path, name: &str, label: &str) -> Direct {
    use std::os::unix::fs::MetadataExt;
    std::fs::write(dir.join(format!("hold-{name}")), "").unwrap();
    let scratch = common::scratch(label);
    let marker = scratch.join("ran");
    let own = std::fs::metadata(&scratch).unwrap();
    let d = rig(&format!("touch {}\n", marker.display())).await;
    let controls: Controls = Arc::default();
    let seen = dir.to_path_buf();
    let raised = cancel_when(&controls, move || held(&seen).is_some());
    let modules: Vec<Arc<dyn DirectHook>> = vec![
        Arc::new(TestUser((own.uid(), own.gid()))),
        Arc::new(cue(&controls)),
        Arc::new(ReportHook::new(settings())),
    ];
    let (_, ended) = run_modules(&d, modules).await.unwrap_or_else(|| {
        if let Some((chown, _)) = held(dir) {
            end(chown);
        }
        panic!(
            "the report still waited for the chown of its folder {name} {} s after it began",
            WAIT.as_secs()
        )
    });
    within_bound(&raised, ended);
    let (chown, _) = held(dir).expect("the stand-in held the call");
    let left = alive(chown);
    end(chown);
    assert!(!left, "the held chown {chown} still runs after the report");
    assert!(!marker.exists(), "a command started after the cancel");
    stopped_before_a_command(&d);
    d
}

/// The change of the checkout's owner, before the plan was read: the cancel ends it and the report's folder goes.
#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_cancel_during_the_change_of_the_checkouts_owner_ends_the_report_and_removes_the_folder()
 {
    let Some(dir) = second_process(
        "i1494fix_cancel_words::i1494fix_a_cancel_during_the_change_of_the_checkouts_owner_ends_the_report_and_removes_the_folder",
    ) else {
        return;
    };
    let d = cancel_while_chown_holds(&dir, "checkout", "i1494fix-owner").await;
    let folders = report_folders(&d);
    assert!(
        folders.is_empty(),
        "a folder of the report stays: {folders:?}"
    );
}

/// The change of the owner of the folders made for the commands, right before the first command starts: the cancel ends it too.
#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_cancel_during_the_change_of_the_commands_folders_owner_ends_the_report() {
    let Some(dir) = second_process(
        "i1494fix_cancel_words::i1494fix_a_cancel_during_the_change_of_the_commands_folders_owner_ends_the_report",
    ) else {
        return;
    };
    cancel_while_chown_holds(&dir, "home", "i1494fix-home-owner").await;
}

/// The folders of the tree the search below lists.
const FOLDERS: usize = 20_000;

/// The search for a variable's name behind `ham-services env` lists every folder of the checkout. The cancel comes as it opens the first of
/// [`FOLDERS`] folders, which the start of the service moved into the checkout: the search ends and leaves most of them unopened. An inotify
/// watch on their parent counts the opens.
#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_cancel_during_the_search_for_a_variables_name_ends_the_search() {
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, Reader, WatchFlags};
    let dir = common::scratch("i1494fix-search");
    let many = dir.join("many");
    std::fs::create_dir(&many).unwrap();
    for n in 0..FOLDERS {
        std::fs::create_dir(many.join(format!("d{n}"))).unwrap();
    }
    let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&fd, &many, WatchFlags::OPEN).unwrap();
    let d = rig_with(&format!("{PASS}\n"), 3600, vec![COMPOSE]).await;
    let mut services = String::from("#!/bin/sh\ncase \"$1\" in\n");
    services.push_str(&format!("  postgres) mv '{}' . ;;\n", many.display()));
    services
        .push_str("  env) echo \"export DATABASE_URL='postgres://app@127.0.0.1:5432/app'\" ;;\n");
    services.push_str("esac\n");
    executable(&d.dir.join("engine-bin").join("ham-services"), &services);
    let controls: Controls = Arc::default();
    let (known, over) = (controls.clone(), Arc::new(AtomicUsize::new(0)));
    let ended = over.clone();
    let counter = std::thread::spawn(move || {
        let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 64 * 1024];
        let mut reader = Reader::new(&fd, &mut buf);
        let mut opened = 0;
        loop {
            match reader.next() {
                // An event of the watched folder itself has no name.
                Ok(e) if e.events().contains(ReadFlags::OPEN) && e.file_name().is_some() => {
                    if opened == 0
                        && let Some(c) = known.lock().unwrap().clone()
                    {
                        raise(&c);
                    }
                    opened += 1;
                }
                Ok(e) => assert!(!e.events().contains(ReadFlags::QUEUE_OVERFLOW), "the queue"),
                Err(_) if ended.load(Ordering::SeqCst) == 1 => return opened,
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    });
    let run = run_with(&d, cue(&controls), settings()).await;
    over.store(1, Ordering::SeqCst);
    let opened = counter.join().unwrap();
    run.expect("the run ended within the test's wait");
    println!("the search opened {opened} of {FOLDERS} folders");
    assert!(opened > 0, "the search did not reach the folders");
    assert!(
        opened < FOLDERS / 2,
        "the search went on after the cancel: it opened {opened} of {FOLDERS} folders"
    );
    stopped_before_a_command(&d);
}

// ---- a `kill` that does not end -------------------------------------------------------------------------------------------------

/// The `kill` of the stopped command's group does not end: the report goes on after its bound, and the kill that follows the command's own
/// end takes the rest of the group.
#[tokio::test(flavor = "multi_thread")]
async fn i1494fix_a_kill_that_does_not_end_does_not_hold_the_cancel() {
    let Some(dir) = second_process(
        "i1494fix_cancel_words::i1494fix_a_kill_that_does_not_end_does_not_hold_the_cancel",
    ) else {
        return;
    };
    let scratch = common::scratch("i1494fix-kill");
    let stall = stalling_command(&scratch);
    let d = rig(&format!("{}\n", stall.display())).await;
    std::fs::write(dir.join("hold-kill"), "").unwrap();
    let controls: Controls = Arc::default();
    let seen = scratch.clone();
    let raised = cancel_when(&controls, move || written(&seen).is_some());
    let ended = run_with(&d, cue(&controls), settings()).await;
    let (_, child, _) = written(&scratch).expect("the command wrote its pids");
    let left = gone(|| [child].into_iter().filter(|&p| alive(p)).collect()).await;
    end(child);
    if let Some((kill, _)) = held(&dir) {
        end(kill);
    }
    let (_, ended) =
        ended.expect("the report still waited for its kill when the test's wait ended");
    within_bound(&raised, ended);
    assert!(dir.join("taken-kill").exists(), "no kill was held");
    assert!(left.is_empty(), "the command's child {child} still runs");
    stopped_before_a_command(&d);
}

// ---- a reading of the repository's files that takes long ------------------------------------------------------------------------

/// Runs a report without a test command file on a repository with `files`, raises the cancel once the last git call before the plan is over
/// and wants the report to end within the bound of a cancel. The readings of the manifests take time in the square of the lines of an array;
/// the test does not wait for the one the cancel left (`shutdown_background`). A thread of its own raises the cancel: a reading on a thread
/// of the runtime can hold the runtime's timers.
fn cancel_while_the_files_are_read(
    test: &str,
    files: Vec<(&'static str, &'static str)>,
    settings: Settings,
) {
    let Some(dir) = second_process(test) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        std::fs::write(dir.join("mark-ls-tree"), "").unwrap();
        let d = Direct::start(direct_support::Opts {
            scenario: "report_none",
            timeout_s: 3600,
            repo_files: files,
            ..direct_support::Opts::default()
        })
        .await;
        let controls: Controls = Arc::default();
        let raised: Raised = Arc::default();
        let (marked, known, at) = (dir.join("marked"), controls.clone(), raised.clone());
        std::thread::spawn(move || {
            // The report has the answer of the marked git once it is reaped; the reading begins right behind it.
            let over = |pid: u32| !Path::new(&format!("/proc/{pid}")).exists();
            let pid = || std::fs::read_to_string(&marked).ok()?.trim().parse().ok();
            while !pid().is_some_and(over) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(300));
            let c = known.lock().unwrap().clone().expect("the run's controls");
            *at.lock().unwrap() = Some(Instant::now());
            raise(&c);
        });
        let (_, ended) = run_with(&d, cue(&controls), settings)
            .await
            .expect("the run ended within the test's wait");
        within_bound(&raised, ended);
        stopped_before_a_command(&d);
    });
    runtime.shutdown_background();
}

/// An array of `lines` lines that does not end, behind `head`.
fn long_array(head: &str, lines: usize) -> &'static str {
    Box::leak(format!("{head}{}", "\"a\",\n".repeat(lines)).into_boxed_str())
}

#[test]
fn i1494fix_a_cancel_while_the_plan_is_read_does_not_wait_for_it() {
    cancel_while_the_files_are_read(
        "i1494fix_cancel_words::i1494fix_a_cancel_while_the_plan_is_read_does_not_wait_for_it",
        vec![(
            "pyproject.toml",
            long_array("[project]\nname = \"a\"\ndependencies = [\n", 6_000),
        )],
        settings(),
    );
}

#[test]
fn i1494fix_a_cancel_while_the_workspace_members_are_counted_does_not_wait_for_it() {
    cancel_while_the_files_are_read(
        "i1494fix_cancel_words::i1494fix_a_cancel_while_the_workspace_members_are_counted_does_not_wait_for_it",
        vec![(
            "Cargo.toml",
            long_array("[workspace]\nmembers = [\n", 12_000),
        )],
        settings(),
    );
}

/// The same for a stage that switched the guess of a whole workspace off: the members are counted before the first command is looked at.
#[test]
fn i1494fix_a_cancel_while_the_members_are_counted_for_a_guess_that_is_off_does_not_wait_for_it() {
    cancel_while_the_files_are_read(
        "i1494fix_cancel_words::i1494fix_a_cancel_while_the_members_are_counted_for_a_guess_that_is_off_does_not_wait_for_it",
        vec![(
            "Cargo.toml",
            long_array("[workspace]\nmembers = [\n", 12_000),
        )],
        Settings {
            guess_workspace: false,
            ..settings()
        },
    );
}
