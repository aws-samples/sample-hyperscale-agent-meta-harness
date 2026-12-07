//! Issue 917: the real `agentd serve` process of the test rig (`direct_support::Process`) names its process only while that process
//! runs. Many test files share `Process::alive` and `Process::signal`. They used the remembered process number: a process that had
//! ended and that nobody had waited for yet still answered `kill -0`, and once something had waited for it, the machine could give
//! its number to any other process while the program that made the namespace still ran.
//!
//! The rig holds the process by a handle that the kernel gives for one process (a pidfd), taken while the process is known to be the
//! rig's. A process that has ended is not alive, and a signal to it fails the test before any signal goes out.
//!
//! The tests need no process-id namespace: one starts `agentd serve` as an ordinary process, two start it under a stand-in for the
//! namespace program (`StartTest::namespace_program`) whose child ends while the program runs on, which the real `unshare` does only
//! for a moment. The one signal each test sends itself is KILL to the worker the rig started for it, while the worker runs.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts, StartTest};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// The words with which the rig refuses a signal to a process that has ended.
const REFUSED: &str = "has ended, and no signal went out";

/// The state letter of process `pid` (`Z`: it has ended and nobody has waited for it); `None` when no such process is listed.
fn state_of(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat[stat.rfind(')')? + 1..].trim_start().chars().next()
}

/// Whether process `pid` has ended as a whole and nobody has waited for it: its first thread is an ended entry and no other thread of
/// it is left. The first thread of a process with many threads (`agentd serve`) reads `Z` while its other threads still end; the
/// kernel counts the process as ended, and lets its parent wait for it, only once they have.
fn ended_unwaited(pid: u32) -> bool {
    let threads = std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("Threads:"))
                .and_then(|n| n.trim().parse::<u32>().ok())
        });
    state_of(pid) == Some('Z') && threads == Some(1)
}

/// Waits until `seen` holds, at most 20 s.
async fn until(what: &str, mut seen: impl FnMut() -> bool) {
    let began = Instant::now();
    while !seen() {
        assert!(began.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The words of the panic of `call`, or `None` when it returned.
fn panic_words(call: impl FnOnce()) -> Option<String> {
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).err()?;
    Some(
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_default(),
    )
}

/// A stand-in for the namespace program: the shell script `body` in `dir`. The rig gives it the four arguments it gives `unshare`,
/// then the worker's command line.
fn stand_in(dir: &Path, body: &str) -> Vec<String> {
    let script = dir.join("namespace-program.sh");
    std::fs::write(&script, format!("shift 4\n{body}\n")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
    vec!["/bin/sh".to_string(), script.display().to_string()]
}

/// The worker is the program's one child, and the program never waits for it: once it has ended, it stays an ended entry.
const NEVER_WAITS: &str = "\"$@\" &\nexec sleep 600";

/// The worker is the program's one child; the program waits for it and then runs on without a child, as `unshare` does for a moment
/// after process 1 has ended. The number of the worker is then free for any other process of the machine.
const WAITS_AND_RUNS_ON: &str = "\"$@\" &\nwait\nexec sleep 600";

fn under(program: Vec<String>) -> Opts {
    Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            ..StartTest::default()
        },
        ..Opts::default()
    }
}

/// `agentd serve` as an ordinary process: once it has ended it is not alive, even while the test has not waited for it, and a
/// signal to it fails the test before it goes out.
#[tokio::test(flavor = "multi_thread")]
async fn i917_an_ended_worker_that_nobody_waited_for_is_not_alive_and_gets_no_signal() {
    let d = Direct::start_process(Opts::default()).await;
    let agentd = d.process.as_ref().unwrap();
    let pid = agentd.pid();
    assert!(agentd.alive(), "agentd serve runs");
    agentd.signal("KILL");
    until("agentd serve has ended and nobody waited for it", || {
        ended_unwaited(pid)
    })
    .await;
    assert!(
        !agentd.alive(),
        "TRIGGER PRESENT: agentd serve has ended (an ended entry nobody waited for), and the rig says it runs"
    );
    let words = panic_words(|| agentd.signal("TERM"));
    assert!(
        words.as_deref().is_some_and(|w| w.contains(REFUSED)),
        "TRIGGER PRESENT: a signal to an agentd serve that has ended was not refused before it went out ({words:?})"
    );
}

/// Under a namespace program that runs on and never waits for the worker: the worker has ended and the program still runs, so a
/// look at the program alone would name the worker. The rig says it is not alive and sends it nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i917_a_worker_that_ended_under_a_program_that_runs_on_is_not_alive_and_gets_no_signal() {
    let dir = common::scratch("i917-never-waits");
    let mut d = Direct::start_process(under(stand_in(&dir, NEVER_WAITS))).await;
    let agentd = d.process.as_mut().unwrap();
    let worker = agentd.pid();
    assert!(agentd.alive(), "the worker runs");
    agentd.signal("KILL");
    until("the worker has ended and nobody waited for it", || {
        ended_unwaited(worker)
    })
    .await;
    assert_eq!(agentd.ended(), None, "the namespace program runs on");
    assert!(
        !agentd.alive(),
        "TRIGGER PRESENT: the worker has ended under a program that runs on, and the rig says it runs"
    );
    let words = panic_words(|| agentd.signal("TERM"));
    assert!(
        words.as_deref().is_some_and(|w| w.contains(REFUSED)),
        "TRIGGER PRESENT: a signal to a worker that has ended was not refused before it went out ({words:?})"
    );
}

/// Under a namespace program that waited for the worker and runs on: the worker's number is free for any other process of the
/// machine while the program still runs. The rig sends nothing to that number and says before any signal that the worker has ended.
#[tokio::test(flavor = "multi_thread")]
async fn i917_a_worker_whose_program_waited_for_it_and_runs_on_gets_no_signal_by_its_number() {
    let dir = common::scratch("i917-waits");
    let mut d = Direct::start_process(under(stand_in(&dir, WAITS_AND_RUNS_ON))).await;
    let agentd = d.process.as_mut().unwrap();
    let worker = agentd.pid();
    agentd.signal("KILL");
    until("the program has waited for the worker", || {
        state_of(worker).is_none()
    })
    .await;
    assert_eq!(agentd.ended(), None, "the namespace program runs on");
    assert!(!agentd.alive(), "the worker has ended");
    let words = panic_words(|| agentd.signal("TERM"));
    assert!(
        words.as_deref().is_some_and(|w| w.contains(REFUSED)),
        "TRIGGER PRESENT: the rig did not refuse TERM to the number of a worker that its program had waited for ({words:?})"
    );
}
