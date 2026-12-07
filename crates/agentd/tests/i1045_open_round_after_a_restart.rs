//! Issue 1045: after a restart of the engine process, the question about an open round (`DirectHook::round_open`) read the
//! dead process's last start as an open round.
//!
//! The observer appends the lines of every engine process to one rounds log and numbers the runs of each process from 1. The
//! goal module answers the question from that log: a round is open when the log's last round line is a start numbered above
//! the count of the prompts the driver began in the engine process that runs now. An engine process that dies inside a round
//! of its own leaves that round's start as the log's last line. From the restart until the new process writes its first line,
//! the question read that start as a round of the process that runs now, which had begun no round at all. A cancel read in
//! that window would end the run as the user's stop and tell an engine that is not at work.
//!
//! The test holds the run in that window by state, with no clock: the real goal module and the real driver run against the
//! engine simulator (`goal_message_in_round`, whose round 2 is silent for 3 s). A module of the test ends the engine process
//! while its round 2 is open; the driver starts the engine again in a fresh session. When the driver begins the first prompt
//! of the new process (`Event::PromptSent`), the prompt has not been written to the engine yet, so the new process has written
//! no line: the module puts the question there, with the count of that process (one begun prompt). Then, when the new process
//! has answered that prompt and opened a round of its own, the module puts it again: a round of the process that runs now is
//! still read as open.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{DirectHook, EngineStop, Event, TurnEnd, TurnVote};
use agentd::direct::messages::MemoryStore;
use common::plugin_folder;
use direct_messages_world::*;
use direct_support::{Direct, Opts};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SCENARIO: &str = "goal_message_in_round";

/// The goal module's settings of the other whole-run tests of the question: the plugin folder of the repository and times
/// short enough to run in seconds.
fn goal_settings() -> GoalSettings {
    let m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "20".to_string()),
        ("AGENTD_GOAL_SETTLE_MS", "150".to_string()),
        ("AGENTD_GOAL_DEAD_GRACE_MS", "150".to_string()),
        ("AGENTD_GOAL_KICK_AFTER_S", "1".to_string()),
        ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
        ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200".to_string()),
        ("AGENTD_GOAL_FALLBACK_QUIET_S", "1".to_string()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".to_string()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// One start or end line of the observer's file: whether it is a start, and its number.
type Line = (bool, u64);

/// The start and end lines of the observer's file whose end is written, in the order of the file.
fn observed(path: &Path) -> Vec<Line> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let start = match v["ev"].as_str()? {
                "start" => true,
                "end" => false,
                _ => return None,
            };
            Some((start, v["n"].as_u64()?))
        })
        .collect()
}

/// How many engine processes wrote lines into the file: each writes its start numbered 1 first.
fn processes(file: &[Line]) -> usize {
    file.iter().filter(|l| **l == (true, 1)).count()
}

/// `process` engine processes wrote the file, and its last round line is the start of a round of the engine's own (numbered 2
/// or more), so of the last of them.
fn own_round_open_in(file: &[Line], process: usize) -> bool {
    processes(file) == process && file.last().is_some_and(|(start, n)| *start && *n >= 2)
}

/// What the file held when the module put the question, and the answer.
#[derive(Clone, Debug)]
struct Asked {
    file: Vec<Line>,
    open: bool,
}

/// The module of the test, registered after the goal module and the message module.
struct AtTheRestart {
    goal: Arc<GoalHook>,
    rounds: PathBuf,
    /// The tag of the engine's processes (`AGENTD_ENGINE_TAG`).
    tag: String,
    /// The engine processes it ended.
    ended: Mutex<Vec<u32>>,
    /// The driver raised `EngineStopped(Restarted)`: the process that ran is gone and a new one is started.
    restarted: AtomicBool,
    /// The question at the first prompt the driver began in the new process, before the prompt reached it.
    in_the_window: Mutex<Option<Asked>>,
    /// The number of that prompt.
    first_of_the_new_process: Mutex<Option<u32>>,
    /// The question once the new process answered that prompt and opened a round of its own.
    in_a_round_of_the_new_process: Mutex<Option<Asked>>,
}

impl AtTheRestart {
    /// Ends every process of the engine's family that is the engine itself, with a signal it cannot catch.
    fn end_the_engine(&self) -> Vec<u32> {
        let want = format!("AGENTD_ENGINE_TAG={}", self.tag);
        let mut ended = Vec::new();
        for e in std::fs::read_dir("/proc").unwrap().filter_map(Result::ok) {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let tagged = std::fs::read(e.path().join("environ"))
                .is_ok_and(|b| b.split(|x| *x == 0).any(|x| x == want.as_bytes()));
            let engine = std::fs::read_to_string(e.path().join("comm"))
                .is_ok_and(|c| c.trim().starts_with("fake-acp"));
            if tagged && engine {
                let _ = std::process::Command::new("kill")
                    .args(["-s", "KILL", &pid.to_string()])
                    .status();
                ended.push(pid);
            }
        }
        ended
    }

    /// The question as the driver puts it, with the count of the prompts begun in the engine process that runs now.
    fn ask(&self, prompts_begun: u32) -> Asked {
        Asked {
            file: observed(&self.rounds),
            open: self.goal.round_open(prompts_begun),
        }
    }
}

impl DirectHook for AtTheRestart {
    fn name(&self) -> &'static str {
        "at-the-restart"
    }

    fn on_event(&self, event: &Event<'_>) {
        match event {
            Event::EngineStopped(EngineStop::Restarted) => {
                self.restarted.store(true, Ordering::SeqCst);
            }
            // The first prompt the driver begins in the new process. The driver raises the event before it writes the
            // prompt, so the new process has written no line yet; one prompt is begun in it.
            Event::PromptSent(p) if self.restarted.load(Ordering::SeqCst) => {
                let mut first = self.first_of_the_new_process.lock().unwrap();
                if first.is_none() {
                    *first = Some(p.no);
                    *self.in_the_window.lock().unwrap() = Some(self.ask(1));
                }
            }
            // The new process answered that prompt. The driver stands in this event until the new process has opened a
            // round of its own; the cap is long on purpose, the wait ends as soon as the round has started.
            Event::PromptReplied(r)
                if *self.first_of_the_new_process.lock().unwrap() == Some(r.no)
                    && self.in_a_round_of_the_new_process.lock().unwrap().is_none() =>
            {
                let until = Instant::now() + Duration::from_secs(60);
                while !own_round_open_in(&observed(&self.rounds), 2) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                }
                *self.in_a_round_of_the_new_process.lock().unwrap() = Some(self.ask(1));
            }
            _ => {}
        }
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.session != 1 || !self.ended.lock().unwrap().is_empty() {
                return TurnVote::Done;
            }
            // The first stop of the run: the goal module holds it while the engine goes on by itself. The module waits
            // until the engine has opened its round 2 (silent for 3 s) and ends the engine inside it.
            let until = Instant::now() + Duration::from_secs(60);
            while !own_round_open_in(&observed(&self.rounds), 1) && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            *self.ended.lock().unwrap() = self.end_the_engine();
            TurnVote::Done
        })
    }
}

/// The engine process dies inside a round of its own and is started again. In the window from the restart to the new
/// process's first line, the log's last line is the start the dead process left open: the question is judged by the process
/// that runs now, which has opened no round, so no round is open. Once the new process has opened a round of its own, the
/// question reads it as open.
#[tokio::test(flavor = "multi_thread")]
async fn i1045_after_a_restart_the_start_the_dead_process_left_open_is_no_open_round() {
    let d = Direct::start(Opts {
        scenario: SCENARIO,
        timeout_s: 120,
        ..Opts::default()
    })
    .await;
    let w = World::around(d, MemoryStore::new(), quick(), &pid_dir());
    let goal = GoalHook::for_engine("cline", goal_settings())
        .expect("the plugin folder is in the repository");
    let at = Arc::new(AtTheRestart {
        goal: goal.clone(),
        rounds: w
            .d
            .agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
        tag: w.hook.tag().to_string(),
        ended: Mutex::new(Vec::new()),
        restarted: AtomicBool::new(false),
        in_the_window: Mutex::new(None),
        first_of_the_new_process: Mutex::new(None),
        in_a_round_of_the_new_process: Mutex::new(None),
    });
    let run = w.run_around(
        vec![goal as Arc<dyn DirectHook>],
        vec![at.clone() as Arc<dyn DirectHook>],
    );
    let _ = run.await.unwrap();
    let log = w.d.log.lines();
    let s = w.d.summary();
    let window = at.in_the_window.lock().unwrap().clone();
    let later = at.in_a_round_of_the_new_process.lock().unwrap().clone();
    println!(
        "outcome {:?}, engine processes ended {:?}, fresh sessions {}, in the window {window:?}, in a round of the new process {later:?}, observer's file {:?}",
        s.outcome,
        at.ended.lock().unwrap(),
        s.fresh_sessions.len(),
        observed(&at.rounds)
    );

    // TRIGGER PRESENT: the engine process was ended inside its round 2 and started again in one fresh session.
    assert!(
        !at.ended.lock().unwrap().is_empty(),
        "no engine process was found to end: the test proves nothing\n{log:#?}"
    );
    assert_eq!(
        s.fresh_sessions.len(),
        1,
        "no fresh session began\n{log:#?}"
    );
    assert!(
        s.fresh_sessions[0].restarted_process,
        "the engine process was not started again: the test proves nothing\n{log:#?}"
    );
    // TRIGGER PRESENT: the question was put in the window: the log holds the lines of the dead process alone, and its last
    // line is the start of the round that process left open.
    let window =
        window.expect("the driver began no prompt in the new process: the test proves nothing");
    assert!(
        own_round_open_in(&window.file, 1),
        "the question was not put in the window, with the dead process's open start as the log's last line: the test proves nothing: {:?}",
        window.file
    );
    assert!(
        !window.open,
        "the question read the start the dead process left open as an open round of the process that runs now: {:?}",
        window.file
    );

    // A round the new process opened is an open round.
    let later =
        later.expect("the new process's first prompt was not answered: the test proves nothing");
    assert!(
        own_round_open_in(&later.file, 2),
        "the new process opened no round of its own: the test proves nothing: {:?}",
        later.file
    );
    assert!(
        later.open,
        "the round the new process opened was not read as open: {:?}",
        later.file
    );
}
