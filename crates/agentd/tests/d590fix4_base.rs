//! Issue 590, the base leg of the clean-checkout test report: the session's CPU takes the waited descendants of a step agentd reaped off
//! the leg's count while the engine's commands work, so none of the engine's command CPU is hidden unless an orphan taken first used the
//! room of a waited child, and then at most that child's subtree (with its own gone waited descendants) less the orphan's last life,
//! which is capped by the dead step's growth plus agentd's own git CPU since the last reading; the read of the base checkout right before the first step lists the paths outside the
//! tracked set read before the hand-over, reads no tracked file and trusts no index the hand-over wrote.
//!
//! The test of the checkout starts its own program once more with stand-ins first on the search path (`d590qfixfix_base::second_process`).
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
use std::time::Duration;

// ---- the session's CPU: a waited child below a reaped step, beside the engine's command --------------------------------------------------

/// At the last reading the step (900) had used 10 and its child (910) 30. In the interval the child exits and the step waits for it; the
/// step then exits and agentd reaps it (its waited CPU grows by both lives, 40). Neither used more CPU. In the same interval the engine's
/// command (5000, below the engine) used 100. The step and its child were counted up to the last reading and are counted again in agentd's
/// waited CPU, so both are taken off once: the session's CPU of the interval is the command's 100, none of it hidden.
#[test]
fn d590fix4_a_waited_child_below_a_reaped_step_hides_no_cpu_of_the_engines_command() {
    let root = common::scratch("d590fix4-busy-waited-child");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    put_proc(&root, 5000, ENGINE, 0, 0, 40);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 910, 900, 30, 0, 31);
    total(&root, 1040);
    assert_eq!(p.read(), Some(0), "the leg's own CPU is no session work");
    // 910 exits and 900 waits for it; 900 exits and agentd reaps it; the engine's command used 100.
    for pid in [900, 910] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
        leg.remove(pid);
    }
    put_proc(&root, AGENTD, 1, 0, 40, 10);
    put_proc(&root, 5000, ENGINE, 100, 0, 40);
    total(&root, 1140);
    assert_eq!(
        p.read(),
        Some(100),
        "the engine's command CPU was hidden: a waited child below a step agentd reaped was counted again"
    );
}

/// At the last reading the step (900) had used 10, an orphan below it (905) 25 and a waited child (910) 30. In the interval 910 exits and
/// the step waits for it; the step exits and agentd reaps it (its waited CPU grows by 40: the step and 910). 905 is reaped by process 1.
/// The engine's command (5000) used 100, and nothing else ran. The descent takes the step and then, parents first, the orphan (it fits in
/// what is left), and 910 no longer fits and is counted again: the interval hides at most 910's last life less the orphan's (30 - 25 = 5)
/// of the engine's command CPU.
#[test]
fn d590fix4_an_orphan_taken_first_hides_at_most_the_last_life_of_the_waited_child_left_out() {
    let root = common::scratch("d590fix4-busy-orphan-first");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 905, 900, 0, 0, 35);
    put_proc(&root, 910, 900, 0, 0, 31);
    put_proc(&root, 5000, ENGINE, 0, 0, 40);
    for (pid, start) in [(900, 30), (905, 35), (910, 31)] {
        leg.insert(pid, start);
    }
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 905, 900, 25, 0, 35);
    put_proc(&root, 910, 900, 30, 0, 31);
    total(&root, 1065);
    assert_eq!(p.read(), Some(0), "the leg's own CPU is no session work");
    for pid in [900, 905, 910] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
        leg.remove(pid);
    }
    put_proc(&root, AGENTD, 1, 0, 40, 10);
    put_proc(&root, 5000, ENGINE, 100, 0, 40);
    total(&root, 1165);
    let work = p.read().unwrap();
    assert!(
        (95..=100).contains(&work),
        "the engine's command used 100; the reading may hide at most the waited child's last life (30) less the orphan's (25): {work}"
    );
}

// ---- the read right before the first step lists the untracked paths only ---------------------------------------------------------------

/// The `chown` stand-in: before it gives the base checkout away, it writes a new file into it and adds it to the checkout's index, so the
/// index of the hand-over names it as tracked.
const CHOWN_PLANTS_AND_ADDS: &str = "for a; do last=\"$a\"; done\ncase \"$last\" in */checkout) printf 'collect_ignore = []\\n' > \"$last/planted_here.py\"; git -C \"$last\" add planted_here.py;; esac";

/// A file planted in the hand-over and added to the checkout's index there, and the index put back by the first step (which leaves the
/// file in place): the read before the first step compares the paths outside the tracked set of the read before the hand-over, not of the
/// index the engine's user could write, so the planted file is a change and the leg gives no result.
#[test]
fn d590fix4_a_file_added_to_the_index_in_the_hand_over_gives_no_result() {
    const VAR: &str = "D590FIX4_SECOND_INDEX";
    let bin = std::env::var_os(VAR).is_none().then(|| {
        stand_ins(
            "d590fix4-index-bin",
            &[("chown", CHOWN_PLANTS_AND_ADDS), ("setpriv", SETPRIV_AS_IS)],
        )
    });
    if !second_process(
        "d590fix4_base::d590fix4_a_file_added_to_the_index_in_the_hand_over_gives_no_result",
        VAR,
        &bin.map(|b| vec![("PATH", path_with(&b))])
            .unwrap_or_default(),
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let check: &'static str =
        Box::leak(format!("git rm -q --cached planted_here.py\n{FAILS}").into_boxed_str());
    let r = repo_with(
        "d590fix4-index",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", check)],
    );
    let mut input = r.input(Duration::from_secs(60));
    input.engine_uid = Some(own_ids());
    let text = rt.block_on(async {
        let started = BaseLeg::start(input, WAIT, agentd::logging::MemoryLog::new()).await;
        assert!(matches!(started, Started::Running(_)), "{started:?}");
        wait_ended(&r.md(), WAIT).await
    });
    assert!(
        std::fs::read_to_string(r.dir().join("logs/1.log")).is_ok_and(|l| l.contains("test_old")),
        "the step ran: {text}"
    );
    assert!(
        text.lines().next().unwrap().contains(CHANGED),
        "a file planted and added to the index in the hand-over kept the result: {text}"
    );
    assert!(named(&text).is_empty(), "a failing test was named: {text}");
}

/// The access time the `chown` stand-in gives a tracked file of the base checkout: 2000-01-01 00:00:00 UTC.
const OLD_ATIME: &str = "946684800";

/// The `chown` stand-in: before it gives the base checkout away, it sets the access time of the tracked `data.txt` back to [`OLD_ATIME`]
/// (no byte, no mode changes).
const CHOWN_AGES: &str = "for a; do last=\"$a\"; done\ncase \"$last\" in */checkout) touch -a -d '2000-01-01 00:00:00 UTC' \"$last/data.txt\";; esac";

/// The read of the checkout between the hand-over and the first step lists the untracked paths and reads no tracked file: the first step
/// finds the access time of a tracked file as the hand-over set it. (The hash of every tracked file in that read made the untracked
/// snapshot older than the first step by the time of the whole hash.) The leg then runs and names its failure.
#[test]
fn d590fix4_the_read_before_the_first_step_reads_no_tracked_file() {
    const VAR: &str = "D590FIX4_SECOND_ATIME";
    let bin = std::env::var_os(VAR).is_none().then(|| {
        stand_ins(
            "d590fix4-atime-bin",
            &[("chown", CHOWN_AGES), ("setpriv", SETPRIV_AS_IS)],
        )
    });
    if !second_process(
        "d590fix4_base::d590fix4_the_read_before_the_first_step_reads_no_tracked_file",
        VAR,
        &bin.map(|b| vec![("PATH", path_with(&b))])
            .unwrap_or_default(),
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let seen = common::scratch("d590fix4-atime-seen").join("atime.txt");
    let check: &'static str =
        Box::leak(format!("stat -c %X data.txt > {}\n{FAILS}", seen.display()).into_boxed_str());
    let r = repo_with(
        "d590fix4-atime",
        &[
            (".ham/test-command", "sh check.sh\n"),
            ("check.sh", check),
            ("data.txt", "the base\n"),
        ],
    );
    let mut input = r.input(Duration::from_secs(60));
    input.engine_uid = Some(own_ids());
    let text = rt.block_on(async {
        let started = BaseLeg::start(input, WAIT, agentd::logging::MemoryLog::new()).await;
        assert!(matches!(started, Started::Running(_)), "{started:?}");
        wait_ended(&r.md(), WAIT).await
    });
    let atime = std::fs::read_to_string(&seen).unwrap_or_default();
    assert_eq!(
        atime.trim(),
        OLD_ATIME,
        "a tracked file was read between the hand-over and the first step: {text}"
    );
    assert!(text.starts_with("state: done\n"), "{text}");
    assert_eq!(
        named(&text),
        ["  - sh check.sh :: tests/test_calc.py::test_old"]
    );
}
