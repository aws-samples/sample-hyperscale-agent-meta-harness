//! Issue 590, the base leg of the clean-checkout test report: an untracked file that appears in the base checkout while it is handed to the
//! engine's user gives no result; the session's CPU takes no step that has exited but is not reaped yet off, and an orphan of the leg
//! that it does take off makes one interval read busier by at most its last life, and the next reading no longer holds it.
//!
//! The tests of the checkout start their own program once more with stand-ins first on the search path (`d590qfixfix_base::second_process`).
//! No sandboxed process is started.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::d590qfix_support;
#[allow(unused_imports)]
use crate::d590qfixfix_base;

use agentd::direct::goal::busy::BusyProbe;
use agentd::direct::report::base::{BaseLeg, LegPids, Started};
use d590qfix_support::*;
use d590qfixfix_base::{
    AGENTD, CHANGED, ENGINE, SETPRIV_AS_IS, own_ids, path_with, probe, put_proc, second_process,
    stand_ins, total,
};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

// ---- an untracked file planted while the checkout is handed over ---------------------------------------------------------------------

/// The `chown` stand-in: before it gives the base checkout away, it writes an untracked `conftest.py` into it (what the engine's user could
/// do once it has the folder).
const CHOWN_PLANTS: &str = "for a; do last=\"$a\"; done\ncase \"$last\" in */checkout) printf 'collect_ignore = []\\n' > \"$last/conftest.py\";; esac";

/// A new untracked `conftest.py` appears in the base checkout while it is given to the engine's user. Such a file changes what pytest runs,
/// so the leg gives no result and lists no test as failing at the base.
#[test]
fn d590qfixfixfix_an_untracked_conftest_planted_in_the_hand_over_gives_no_result() {
    const VAR: &str = "D590QFIXFIXFIX_SECOND_PLANT";
    let bin = std::env::var_os(VAR).is_none().then(|| {
        stand_ins(
            "d590qfixfixfix-plant-bin",
            &[("chown", CHOWN_PLANTS), ("setpriv", SETPRIV_AS_IS)],
        )
    });
    if !second_process(
        "d590qfixfixfix_base::d590qfixfixfix_an_untracked_conftest_planted_in_the_hand_over_gives_no_result",
        VAR,
        &bin.map(|b| vec![("PATH", path_with(&b))])
            .unwrap_or_default(),
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let r = repo_with(
        "d590qfixfixfix-plant",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", FAILS)],
    );
    let mut input = r.input(Duration::from_secs(60));
    input.engine_uid = Some(own_ids());
    let text = rt.block_on(async {
        let started = BaseLeg::start(input, WAIT, agentd::logging::MemoryLog::new()).await;
        assert!(matches!(started, Started::Running(_)), "{started:?}");
        wait_ended(&r.md(), WAIT).await
    });
    assert!(
        text.lines().next().unwrap().contains(CHANGED),
        "an untracked conftest.py planted in the hand-over kept the result: {text}"
    );
    assert!(named(&text).is_empty(), "a failing test was named: {text}");
}

// ---- the session's CPU: an orphan below a reaped step within its bound, no step that is not reaped yet ---------------------------------

/// The review's case: at the last reading the step (900) had used 10 and its child (910) 30. The step then uses 40 more and is killed at its
/// limit; agentd reaps it (its waited CPU grows by 50). The child, an orphan of process 1, uses nothing more and is reaped there. The
/// machine used 40 in the interval, all of it the step's. The orphan's 30 fit in what agentd's waited CPU grew by beyond the step's last
/// reading, so it is taken off: that interval reads busier by at most the orphan's last life (30), and the next reading no longer holds it.
#[test]
fn d590qfixfixfix_a_small_orphan_below_a_reaped_step_reads_busy_for_one_interval_at_most() {
    let root = common::scratch("d590qfixfixfix-busy-small-orphan");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 910, 900, 30, 0, 31);
    total(&root, 1040);
    assert_eq!(p.read(), Some(0));
    for pid in [900, 910] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
        leg.remove(pid);
    }
    put_proc(&root, AGENTD, 1, 0, 50, 10);
    total(&root, 1080);
    let taken = p.read().unwrap();
    assert!(
        taken <= 30,
        "a stalled engine looks busier than the orphan's last life (30): {taken}"
    );
    // Nothing more runs: the next reading takes nothing of the orphan off again.
    total(&root, 1080);
    assert_eq!(
        p.read(),
        Some(taken),
        "the next reading still holds the orphan of the leg"
    );
}

/// A step's `stat` as `/proc` shows it after the step exited and before agentd reaped it: state `Z`, the same start.
fn put_zombie(root: &std::path::Path, pid: u32, ppid: u32, ticks: u64, start: u64) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("stat"),
        format!("{pid} (made up) Z {ppid} {pid} {pid} 0 -1 0 10 0 0 0 {ticks} 0 0 0 20 0 1 0 {start} 0 0 0\n"),
    )
    .unwrap();
}

/// A step (900, life 50 at the last reading) has exited and is a zombie: agentd has not reaped it. In the same interval agentd's git used
/// 60, so agentd's waited CPU grew by more than the step's last reading. The step is not in that growth and is not taken off: a stalled
/// engine stays idle, at that reading and at the next, when agentd reaps the step.
#[test]
fn d590qfixfixfix_a_step_not_reaped_yet_is_not_taken_off_through_agentds_git() {
    let root = common::scratch("d590qfixfixfix-busy-zombie");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    leg.insert(900, 30);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 50, 0, 30);
    total(&root, 1050);
    assert_eq!(p.read(), Some(0));
    // The step exited and is a zombie; agentd's git used 60 and was reaped.
    put_zombie(&root, 900, AGENTD, 50, 30);
    put_proc(&root, AGENTD, 1, 0, 60, 10);
    total(&root, 1110);
    assert_eq!(
        p.read(),
        Some(0),
        "a stalled engine looks busy: a step not reaped yet was taken off through agentd's git"
    );
    // agentd reaps the step (its whole life, 50); nothing else ran.
    std::fs::remove_dir_all(root.join("900")).unwrap();
    leg.remove(900);
    put_proc(&root, AGENTD, 1, 0, 110, 10);
    assert_eq!(
        p.read(),
        Some(0),
        "a stalled engine looks busy after the reap"
    );
}

// ---- the hash of the base checkout runs after the first prompt's answer ---------------------------------------------------------------

/// The `git` stand-in: the last call of the clean checkout (`rev-parse` in the leg's `checkout` folder) leaves the checkout's index as a
/// named pipe, with the index itself beside it. Each read of the checkout's state then waits until the test writes the index into the pipe,
/// as the hash of a large tree would wait.
const GIT_INDEX_PIPE: &str = "case \"$(pwd -P)\" in */checkout) for a; do if [ \"$a\" = rev-parse ]; then \"$real\" \"$@\" || exit $?; mv .git/index .git/index.real && mkfifo .git/index; exit 0; fi; done;; esac";

/// While the read of the base checkout's state cannot finish, the start of the leg (which the engine's first prompt waits for) still
/// returns as soon as the plan is known, long before its wait runs out; once the read finishes, the leg runs and names its failure.
#[test]
fn d590qfixfixfix_the_first_prompt_does_not_wait_for_the_hash_of_the_base_checkout() {
    const VAR: &str = "D590QFIXFIXFIX_SECOND_PIPE";
    let bin = std::env::var_os(VAR)
        .is_none()
        .then(|| stand_ins("d590qfixfixfix-pipe-bin", &[("git", GIT_INDEX_PIPE)]));
    if !second_process(
        "d590qfixfixfix_base::d590qfixfixfix_the_first_prompt_does_not_wait_for_the_hash_of_the_base_checkout",
        VAR,
        &bin.map(|b| vec![("PATH", path_with(&b))])
            .unwrap_or_default(),
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let r = repo_with(
        "d590qfixfixfix-pipe",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", FAILS)],
    );
    let wait = Duration::from_secs(30);
    let text = rt.block_on(async {
        let at = std::time::Instant::now();
        let started = BaseLeg::start(
            r.input(Duration::from_secs(60)),
            wait,
            agentd::logging::MemoryLog::new(),
        )
        .await;
        let took = at.elapsed();
        // From here on every read of the index finds a writer: a thread of its own writes it into the pipe, once per read.
        let checkout = std::fs::read_dir(r.root.join("agent"))
            .unwrap()
            .flatten()
            .map(|e| e.path().join("checkout/.git"))
            .find(|p| p.join("index.real").exists())
            .expect("the checkout's index was made a pipe");
        let index = std::fs::read(checkout.join("index.real")).unwrap();
        std::thread::spawn(move || {
            loop {
                let _ = std::fs::write(checkout.join("index"), &index);
            }
        });
        assert!(matches!(started, Started::Running(_)), "{started:?}");
        assert!(
            took < wait,
            "the first prompt waited for the hash of the base checkout: the start took {took:?}, its whole wait"
        );
        wait_ended(&r.md(), WAIT).await
    });
    assert!(text.starts_with("state: done\n"), "{text}");
    assert_eq!(
        named(&text),
        ["  - sh check.sh :: tests/test_calc.py::test_old"]
    );
}

// ---- the guard's tick returns while the removal of the leg's folders is held -----------------------------------------------------------

/// A base leg whose step waits. The removal of its folders is held (`BaseLeg::hold_removal`, a gate the test opens). The guard's tick, on a
/// thread of its own as in the product, returns while the removal cannot go on: report.md says `state: stopped: low memory`, the step is
/// killed and the work folder is still there; once the gate opens, the folder goes.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfixfixfix_the_guards_tick_returns_while_the_removal_is_held() {
    use agentd::direct::memory_guard::{Config, Guard, Parts, Tick};
    use d590qfixfix_base::{GUARD_ENGINE, Low, NoSignals, Procs, Quiet, WORKER, work_folders};
    let pidfile = common::scratch("d590qfixfixfix-hold-pid").join("step.pid");
    let busy: &'static str =
        Box::leak(format!("echo $$ > {}\nexec sleep 600\n", pidfile.display()).into_boxed_str());
    let r = repo_with(
        "d590qfixfixfix-hold",
        &[(".ham/test-command", "sh busy.sh\n"), ("busy.sh", busy)],
    );
    let (started, _log) = r.start(Duration::from_secs(300)).await;
    let Started::Running(leg) = &started else {
        panic!("{started:?}")
    };
    let gate = agentd::direct::report::base::Gate::new();
    leg.hold_removal(gate.clone());
    let step = pid_in(&pidfile, WAIT)
        .await
        .expect("the leg's step started");
    let work = work_folders(&r.root.join("agent"));
    assert_eq!(work.len(), 1, "one work folder: {work:?}");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut guard = Guard::new(
            Config::default(),
            Parts {
                mem: Box::new(Low),
                procs: Box::new(Procs),
                signals: Box::new(NoSignals),
            },
            Arc::new(AtomicU32::new(GUARD_ENGINE)),
            WORKER,
            Box::new(Quiet),
        );
        let _ = tx.send(guard.tick());
    });
    let tick = rx.recv_timeout(Duration::from_secs(30));
    let text = std::fs::read_to_string(r.md()).unwrap();
    let there = work[0].exists();
    gate.open();
    assert_eq!(
        tick,
        Ok(Tick::BaseLegStopped),
        "the guard's tick did not return while the removal was held"
    );
    assert_eq!(
        text.lines().next(),
        Some("state: stopped: low memory"),
        "{text}"
    );
    assert!(
        there,
        "the work folder was removed while its removal was held"
    );
    assert!(
        gone_within(step, Duration::from_secs(20)).await,
        "the step outlived the stop"
    );
    let until = std::time::Instant::now() + WAIT;
    while work[0].exists() && std::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!work[0].exists(), "the leg's work folder was never removed");
}

// ---- below a reaped step, an orphan larger than what is left of agentd's waited growth is not taken off, also beside a git -----------

/// The review's case with a git of agentd's (950) that ran across the last reading: it had used 5 then and was reaped in this interval, so
/// agentd's waited CPU grew by the step's whole life (50) and the git's (5). The 5 are no CPU of this interval and no step's: they never let
/// the orphan (910, 100 at the last reading) be taken off, and the stalled engine reads what it read before (the git's 5, read while it ran).
#[test]
fn d590qfixfixfix_review_a_git_across_a_reading_lets_no_orphan_be_taken_off() {
    let root = common::scratch("d590qfixfixfix-busy-git-across");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    put_proc(&root, 950, AGENTD, 0, 0, 50);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 910, 900, 100, 0, 31);
    put_proc(&root, 950, AGENTD, 5, 0, 50);
    total(&root, 1115);
    let before = p.read();
    assert_eq!(before, Some(5), "the running git is read as before");
    // The step used 40 more and was reaped by agentd (50); the git ended (5); the orphan, reaped by process 1, used nothing more.
    for pid in [900, 910, 950] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
    }
    leg.remove(900);
    leg.remove(910);
    put_proc(&root, AGENTD, 1, 0, 55, 10);
    total(&root, 1155);
    assert_eq!(
        p.read(),
        before,
        "a stalled engine looks busy: an orphan was taken off through a git that ran across the last reading"
    );
}

/// The same with the git's CPU of the last reading in a child of its own (951), which the git waited for before agentd reaped it.
#[test]
fn d590qfixfixfix_review_a_git_whose_child_ran_across_a_reading_lets_no_orphan_be_taken_off() {
    let root = common::scratch("d590qfixfixfix-busy-git-child");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    put_proc(&root, 950, AGENTD, 0, 0, 50);
    put_proc(&root, 951, 950, 0, 0, 51);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 910, 900, 100, 0, 31);
    put_proc(&root, 951, 950, 5, 0, 51);
    total(&root, 1115);
    let before = p.read();
    assert_eq!(before, Some(5), "the running git is read as before");
    for pid in [900, 910, 950, 951] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
    }
    leg.remove(900);
    leg.remove(910);
    put_proc(&root, AGENTD, 1, 0, 55, 10);
    total(&root, 1155);
    assert_eq!(
        p.read(),
        before,
        "a stalled engine looks busy: an orphan was taken off through the child of a git that ran across the last reading"
    );
}

/// A process of the leg that the leg's look found only after the last reading (930, 20 of CPU then) and an orphan (910, 150 at the last
/// reading) below a step agentd reaped: the orphan fits in agentd's waited growth beyond the step's life and is taken off, so that interval
/// reads busier than before (the 20, read while 930 was not known) by at most the orphan's last life (150), and the next reading no longer
/// holds it.
#[test]
fn d590qfixfixfix_review_a_leg_process_found_late_bounds_the_orphan_taken_off() {
    let root = common::scratch("d590qfixfixfix-busy-found-late");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 910, 900, 150, 0, 31);
    put_proc(&root, 930, 1, 20, 0, 33);
    total(&root, 1180);
    let before = p.read();
    assert_eq!(
        before,
        Some(20),
        "a process the leg does not know yet is read as before"
    );
    // The step used 200 more and was reaped by agentd (210); the orphan is gone; the leg's look found 930, which used nothing more.
    for pid in [900, 910] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
        leg.remove(pid);
    }
    leg.insert(930, 33);
    put_proc(&root, AGENTD, 1, 0, 210, 10);
    total(&root, 1380);
    let taken = p.read().unwrap();
    assert!(
        taken <= before.unwrap() + 150,
        "a stalled engine looks busier than the orphan's last life (150): {taken}, {before:?} before"
    );
    // Nothing more runs: the next reading takes nothing of the orphan off again.
    total(&root, 1380);
    assert_eq!(
        p.read(),
        Some(taken),
        "the next reading still holds the orphan of the leg"
    );
}

/// A step (900, life 50 at the last reading) was forgotten by the leg's set when the leg killed it, but it has not died yet (it is still in
/// `/proc` with its start, not a zombie). In the same interval agentd's git used 60. The step is not reaped, so it is not taken off: a
/// stalled engine stays idle.
#[test]
fn d590qfixfixfix_review_a_step_still_in_proc_is_not_taken_off_through_agentds_git() {
    let root = common::scratch("d590qfixfixfix-busy-dying");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    leg.insert(900, 30);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 50, 0, 30);
    total(&root, 1050);
    assert_eq!(p.read(), Some(0));
    // The leg forgot the step when it killed it; the step is still there. agentd's git used 60 and was reaped.
    leg.remove(900);
    put_proc(&root, AGENTD, 1, 0, 60, 10);
    total(&root, 1110);
    assert_eq!(
        p.read(),
        Some(0),
        "a stalled engine looks busy: a step still in /proc was taken off through agentd's git"
    );
}

/// A child of a live step (910, life 50 at the last reading) has exited and is a zombie: the step has not reaped it. In the same interval
/// the step waited for a short child of its own that used 60, so the step's waited CPU grew by more than 910's last reading. 910 is in no
/// waited CPU yet and is not taken off: the short child's 60 are the leg's, and a stalled engine stays idle.
#[test]
fn d590qfixfixfix_review_a_zombie_below_a_live_step_is_not_taken_off() {
    let root = common::scratch("d590qfixfixfix-busy-live-zombie");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 910, 900, 50, 0, 31);
    total(&root, 1050);
    assert_eq!(p.read(), Some(0));
    // 910 exited and is a zombie; the step reaped a short child that used 60.
    put_zombie(&root, 910, 900, 50, 31);
    leg.remove(910);
    put_proc(&root, 900, AGENTD, 0, 60, 30);
    total(&root, 1110);
    assert_eq!(
        p.read(),
        Some(0),
        "a stalled engine looks busy: a zombie below a live step was taken off"
    );
}
