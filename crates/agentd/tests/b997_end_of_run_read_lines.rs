//! The pass on the start lines that no look of the goal module read: the read of the rounds log at the run's end writes
//! their lines too.
//!
//! The goal module reads the observer's rounds log in its looks, and it looks only when the driver asks the modules. Once the
//! user's cancel is up the driver asks no module, and a run that reaches its time limit in a hold is not asked again. So a
//! start line that the engine wrote after the last look was read by nothing but the read at the run's end
//! (`usage_outside_prompts`, which took only the tokens), and the worker's log had no line for it: the follow-up round the
//! engine began right before a cancel or a time limit, and every round of a run that was cancelled before its first ask.
//!
//! Now the read at the run's end hands the start lines it is first to read to the same place as a look. Each gets its line
//! before the line of the turn's end, once; a start that a look noted is not written again.
//!
//! The end of every round is logged beside the starts: one line with the round's number, the engine's own time of the end
//! and the worker's clock at its read, for each end line the worker reads, in a look and in the read at the run's end:
//! `direct turn goal loop round <n> ended: engine time <t> ms, seen at <ms> ms`. Every run of this file holds that the
//! lines for the starts and the ends stand in the worker's log in the order of the observer's file.
//!
//! How a test holds the worker at its instant (the way of `b995_cancel_in_the_claim_wait_today.rs`): a module of the test
//! stands in the driver's own call (the event of the first answer, or a turn-end question after the goal module's look of
//! that question) until the engine has written a start line that no look has read, and acts there: it delivers the user's
//! cancel, lets the run's time limit pass, or ends the engine process. The driver stands in that call meanwhile, so no look
//! is made, no clock decides the instant, and a slow machine changes nothing. Each test asserts that its instant was met.
//!
//! The engine is the simulator's `goal_message_in_round`: it answers the first prompt, goes on by itself with a round 2 that
//! lasts 3 s and ends its goal in round 3. The driver begins one prompt in an engine process, so every run numbered 2 or
//! more is a round of the engine's own.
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
use agentd::direct::hooks::{DirectHook, Event, TurnEnd, TurnVote};
use agentd::direct::messages::MemoryStore;
use agentd::logging::MemoryLog;
use common::plugin_folder;
use direct_messages_world::*;
use direct_support::{Direct, Opts};
use harness_protocol::direct::DirectOutcome;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SCENARIO: &str = "goal_message_in_round";
/// The run's time limit of the test of the time limit, as `b995_cancel_in_the_claim_wait_today.rs` sets it: a machine too slow
/// to answer the first prompt and start a round in 20 s fails the trigger.
const TIME_LIMIT_S: u32 = 20;

/// The goal module's settings of `b988_cancel_before_the_first_ask.rs`: the plugin folder of the repository and times short
/// enough to run in seconds.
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

fn goal() -> Arc<dyn DirectHook> {
    GoalHook::for_engine("cline", goal_settings()).expect("the plugin folder is in the repository")
        as Arc<dyn DirectHook>
}

/// The observer's own file of a run.
fn rounds_file(d: &Direct) -> PathBuf {
    d.agent_data()
        .join("data/plugins/harness-rounds/rounds.jsonl")
}

/// One start or end line of the observer's file: its number and the engine's time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Observed {
    start: bool,
    n: u64,
    t: u64,
}

/// The start and end lines of the observer's file whose end is written, in the order of the file.
fn observed(path: &Path) -> Vec<Observed> {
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
            Some(Observed {
                start,
                n: v["n"].as_u64()?,
                t: v["t"].as_u64()?,
            })
        })
        .collect()
}

/// The starts of the file that are rounds of the engine's own when one prompt was begun in each engine process: every start
/// numbered 2 or more, with the engine's time, in the order of the file.
fn own_starts_of(file: &[Observed]) -> Vec<(u64, u64)> {
    file.iter()
        .filter(|o| o.start && o.n >= 2)
        .map(|o| (o.n, o.t))
        .collect()
}

/// A time of 13 digits: milliseconds since the epoch.
fn ms(s: &str) -> Option<u64> {
    (s.len() == 13 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u64>().ok())?
}

/// The number, the engine's time and the worker's time of the worker's line for a round's start; `None` for any other line.
fn parse_started(line: &str) -> Option<(u64, u64, u64)> {
    let rest = line.strip_prefix("direct turn goal loop round ")?;
    let (n, rest) = rest.split_once(" started by the engine itself: engine time ")?;
    let (t, rest) = rest.split_once(" ms, seen at ")?;
    Some((n.parse().ok()?, ms(t)?, ms(rest.strip_suffix(" ms")?)?))
}

/// The worker's lines for the starts of rounds, in the order of its log.
fn started_lines(log: &[String]) -> Vec<(u64, u64, u64)> {
    log.iter().filter_map(|l| parse_started(l)).collect()
}

/// The number, the engine's time and the worker's time of the worker's line for a round's end; `None` for any other line.
fn parse_ended(line: &str) -> Option<(u64, u64, u64)> {
    let rest = line.strip_prefix("direct turn goal loop round ")?;
    let (n, rest) = rest.split_once(" ended: engine time ")?;
    let (t, rest) = rest.split_once(" ms, seen at ")?;
    Some((n.parse().ok()?, ms(t)?, ms(rest.strip_suffix(" ms")?)?))
}

/// The worker's lines for the starts and the ends of rounds, in the order of its log: whether it is a start's, the round's
/// number, the engine's time and the worker's time.
fn round_lines(log: &[String]) -> Vec<(bool, u64, u64, u64)> {
    log.iter()
        .filter_map(|l| {
            parse_started(l)
                .map(|(n, t, seen)| (true, n, t, seen))
                .or_else(|| parse_ended(l).map(|(n, t, seen)| (false, n, t, seen)))
        })
        .collect()
}

/// The lines the worker owes for the observer's file when one prompt was begun in each engine process, in the order of the
/// file: one for the start of every round of the engine's own (numbered 2 or more) and one for every end.
fn lines_owed_for(file: &[Observed]) -> Vec<(bool, u64, u64)> {
    file.iter()
        .filter(|o| !o.start || o.n >= 2)
        .map(|o| (o.start, o.n, o.t))
        .collect()
}

/// What must hold at the end of every run of this file: each round of the engine's own that the observer's file holds has
/// exactly one line for its start in the worker's log, and each end of a round has exactly one line, with the engine's own
/// times, in the order of the file, and every such line stands before the line of the turn's end.
fn every_own_start_has_its_line_before_the_turns_end(log: &[String], file: &[Observed]) {
    let noted: Vec<(bool, u64, u64)> = round_lines(log)
        .into_iter()
        .map(|(start, n, t, _)| (start, n, t))
        .collect();
    assert_eq!(
        noted,
        lines_owed_for(file),
        "the worker's lines for the starts and the ends (left; true is a start) are not those of the observer's file (right)\n{log:#?}\n{file:?}"
    );
    for (start, n, t, seen) in round_lines(log) {
        assert!(
            t <= seen,
            "round {n} (start: {start}): seen before the engine wrote it\n{log:#?}"
        );
    }
    let ended = log
        .iter()
        .position(|l| l.starts_with("direct turn ended:"))
        .expect("the run wrote the line of the turn's end");
    let last = log
        .iter()
        .rposition(|l| parse_started(l).is_some() || parse_ended(l).is_some());
    assert!(
        last.is_none_or(|i| i < ended),
        "a line for a start or an end stands after the line of the turn's end\n{log:#?}"
    );
}

// ---- a run cancelled before its first ask ---------------------------------------------------------------------------------------------

/// Delivers the user's cancel when the answer of the first prompt has been read and the engine has started a round of its
/// own: the driver stands in this event meanwhile and has not asked a module. Counts how often it is asked afterwards.
struct CancelAtTheAnswer {
    canceller: Arc<Canceller>,
    rounds: PathBuf,
    done: AtomicBool,
    asked: AtomicU32,
}

impl DirectHook for CancelAtTheAnswer {
    fn name(&self) -> &'static str {
        "cancel-at-the-answer"
    }

    fn on_event(&self, event: &Event<'_>) {
        if let Event::PromptReplied(r) = event
            && r.no == 1
            && !self.done.swap(true, Ordering::SeqCst)
        {
            // The cap is long on purpose: the wait ends as soon as the round has started.
            let until = Instant::now() + Duration::from_secs(60);
            while own_starts_of(&observed(&self.rounds)).is_empty() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.canceller.cancel();
        }
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { TurnVote::Done })
    }

    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { TurnVote::Done })
    }
}

/// The window: the user's cancel is up when the answer of the first prompt has been read, and the engine
/// has begun a round of its own. No module is asked, so the goal module makes no look in the whole run. The start of the
/// engine's round is read by the read at the run's end, and the worker's log holds its line before the line of the turn's end.
#[tokio::test(flavor = "multi_thread")]
async fn b997_a_run_cancelled_before_its_first_ask_logs_the_start_of_the_round_the_engine_had_begun()
 {
    let w = World::start_scenario(SCENARIO, quick(), &pid_dir()).await;
    let rounds = rounds_file(&w.d);
    let at = Arc::new(CancelAtTheAnswer {
        canceller: w.canceller.clone(),
        rounds: rounds.clone(),
        done: AtomicBool::new(false),
        asked: AtomicU32::new(0),
    });
    let run = w.run_after(vec![goal(), at.clone() as Arc<dyn DirectHook>]);
    let _ = run.await.unwrap();
    let log = w.d.log.lines();
    let file = observed(&rounds);
    let s = w.d.summary();
    println!(
        "cancelled before the first ask: outcome {:?}, modules asked {} time(s), observer's file {file:?}",
        s.outcome,
        at.asked.load(Ordering::SeqCst)
    );
    // TRIGGER PRESENT: the cancel was delivered at the first answer while a round of the engine's own was open, the run is the
    // user's stop, and no module was asked: no look of the goal module read the rounds log.
    assert!(at.done.load(Ordering::SeqCst), "{log:#?}");
    assert_eq!(s.outcome, DirectOutcome::StoppedByUser, "{log:#?}");
    assert_eq!(w.d.prompts_received().len(), 1, "{log:#?}");
    assert_eq!(
        at.asked.load(Ordering::SeqCst),
        0,
        "a module was asked, so a look may have read the log: the test proves nothing\n{log:#?}"
    );
    assert!(
        !own_starts_of(&file).is_empty(),
        "the engine began no round of its own: the test proves nothing: {file:?}"
    );
    every_own_start_has_its_line_before_the_turns_end(&log, &file);
}

// ---- a start written after the last look -----------------------------------------------------------------------------------------------

/// What the module of the test does once the engine has written a start line that no look has read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// It delivers the user's cancel.
    Cancel,
    /// It stays in the call until the run's time limit has passed.
    PassTheTimeLimit,
    /// It ends the engine process.
    EndTheEngine,
}

/// A module of the test that is asked after the goal module in every turn-end question. Once a look of the goal module has
/// noted a start (the worker's log holds its line), it stands in the question until the observer's file holds a start that
/// has no line in the worker's log, and acts. The driver stands in the question meanwhile: no look reads that start.
struct AfterTheLastLook {
    then: Then,
    canceller: Arc<Canceller>,
    log: Arc<MemoryLog>,
    rounds: PathBuf,
    /// The tag of the engine's processes (`AGENTD_ENGINE_TAG`).
    tag: String,
    acted: AtomicBool,
    /// The numbers of the starts that looks had noted when the module acted.
    noted_by_looks: Mutex<Vec<u64>>,
    /// The starts of the observer's file that had no line in the worker's log when the module acted.
    unread: Mutex<Vec<(u64, u64)>>,
    /// The engine processes it ended.
    ended: Mutex<Vec<u32>>,
}

impl AfterTheLastLook {
    fn new(then: Then, w: &World) -> Arc<Self> {
        Arc::new(Self {
            then,
            canceller: w.canceller.clone(),
            log: w.d.log.clone(),
            rounds: rounds_file(&w.d),
            tag: w.hook.tag().to_string(),
            acted: AtomicBool::new(false),
            noted_by_looks: Mutex::new(Vec::new()),
            unread: Mutex::new(Vec::new()),
            ended: Mutex::new(Vec::new()),
        })
    }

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
}

impl DirectHook for AfterTheLastLook {
    fn name(&self) -> &'static str {
        "after-the-last-look"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if self.acted.load(Ordering::SeqCst) {
                return TurnVote::Done;
            }
            let noted: Vec<u64> = started_lines(&self.log.lines())
                .into_iter()
                .map(|(n, _, _)| n)
                .collect();
            if noted.is_empty() {
                // No look has noted a start yet: the next question comes within one look.
                return TurnVote::Done;
            }
            self.acted.store(true, Ordering::SeqCst);
            // The cap is long on purpose: the wait ends as soon as the engine has written the next start.
            let until = Instant::now() + Duration::from_secs(60);
            let unread = loop {
                let unread: Vec<(u64, u64)> = own_starts_of(&observed(&self.rounds))
                    .into_iter()
                    .filter(|(n, _)| !noted.contains(n))
                    .collect();
                if !unread.is_empty() || Instant::now() >= until {
                    break unread;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            };
            *self.noted_by_looks.lock().unwrap() = noted;
            *self.unread.lock().unwrap() = unread;
            match self.then {
                Then::Cancel => self.canceller.cancel(),
                Then::PassTheTimeLimit => {
                    tokio::time::sleep(end.time_left + Duration::from_millis(300)).await;
                }
                Then::EndTheEngine => *self.ended.lock().unwrap() = self.end_the_engine(),
            }
            TurnVote::Done
        })
    }
}

/// What a run of the three tests below showed.
struct Seen {
    log: Vec<String>,
    file: Vec<Observed>,
    outcome: DirectOutcome,
    prompts: usize,
    noted_by_looks: Vec<u64>,
    unread: Vec<(u64, u64)>,
    ended: Vec<u32>,
}

async fn run_of(then: Then, timeout_s: u32) -> Seen {
    let d = Direct::start(Opts {
        scenario: SCENARIO,
        timeout_s,
        ..Opts::default()
    })
    .await;
    let w = World::around(d, MemoryStore::new(), quick(), &pid_dir());
    let at = AfterTheLastLook::new(then, &w);
    let run = w.run_around(vec![goal()], vec![at.clone() as Arc<dyn DirectHook>]);
    let _ = run.await.unwrap();
    let seen = Seen {
        log: w.d.log.lines(),
        file: observed(&rounds_file(&w.d)),
        outcome: w.d.summary().outcome,
        prompts: w.d.prompts_received().len(),
        noted_by_looks: at.noted_by_looks.lock().unwrap().clone(),
        unread: at.unread.lock().unwrap().clone(),
        ended: at.ended.lock().unwrap().clone(),
    };
    println!(
        "{then:?}: outcome {:?}, prompts {}, noted by looks {:?}, unread when the module acted {:?}, engine processes ended {:?}, observer's file {:?}",
        seen.outcome, seen.prompts, seen.noted_by_looks, seen.unread, seen.ended, seen.file
    );
    seen
}

/// TRIGGER PRESENT for the three tests: a look had noted a start, and the engine wrote a start after it that no look had
/// read when the module of the test acted.
fn a_start_was_written_after_the_last_look(s: &Seen) {
    assert!(
        !s.noted_by_looks.is_empty(),
        "no look had noted a start: the test proves nothing\n{:#?}",
        s.log
    );
    assert!(
        !s.unread.is_empty(),
        "the engine wrote no start after the last look: the test proves nothing\n{:#?}\n{:?}",
        s.log,
        s.file
    );
}

/// The engine begins a follow-up round after the goal module's last look, and the user's cancel comes up before the next
/// look. No module is asked once the cancel is up. The start gets its line from the read at the run's end, and the start that
/// a look had noted is not written again.
#[tokio::test(flavor = "multi_thread")]
async fn b997_a_start_written_after_the_last_look_and_before_a_cancel_gets_its_line_once() {
    let s = run_of(Then::Cancel, 120).await;
    a_start_was_written_after_the_last_look(&s);
    assert_eq!(s.outcome, DirectOutcome::StoppedByUser, "{:#?}", s.log);
    assert_eq!(s.prompts, 1, "{:#?}", s.log);
    every_own_start_has_its_line_before_the_turns_end(&s.log, &s.file);
}

/// The engine begins a follow-up round after the goal module's last look, and the run's time limit passes before the next
/// look: the hold ends the run without another question. The start gets its line from the read at the run's end. The test
/// lasts about 20 s.
#[tokio::test(flavor = "multi_thread")]
async fn b997_a_start_written_after_the_last_look_and_before_the_time_limit_gets_its_line_once() {
    let s = run_of(Then::PassTheTimeLimit, TIME_LIMIT_S).await;
    a_start_was_written_after_the_last_look(&s);
    assert_eq!(s.outcome, DirectOutcome::StoppedTimeout, "{:#?}", s.log);
    assert_eq!(s.prompts, 1, "{:#?}", s.log);
    every_own_start_has_its_line_before_the_turns_end(&s.log, &s.file);
}

/// The engine begins a follow-up round after the goal module's last look, and the engine process is ended before the next
/// look. Whatever the worker does about a dead engine, every round of the engine's own that the observer's file holds has its
/// line once: the last start of the dead process, and the rounds of an engine process the worker started in its place.
#[tokio::test(flavor = "multi_thread")]
async fn b997_a_start_written_after_the_last_look_and_before_the_engines_death_gets_its_line_once()
{
    let s = run_of(Then::EndTheEngine, 120).await;
    a_start_was_written_after_the_last_look(&s);
    assert!(
        !s.ended.is_empty(),
        "no engine process was found to end: the test proves nothing\n{:#?}",
        s.log
    );
    // One prompt was begun in each engine process: the file holds one start numbered 1 for each.
    assert_eq!(
        s.prompts,
        s.file.iter().filter(|o| o.start && o.n == 1).count(),
        "{:#?}\n{:?}",
        s.log,
        s.file
    );
    every_own_start_has_its_line_before_the_turns_end(&s.log, &s.file);
}

// ---- a run that nothing interrupts -----------------------------------------------------------------------------------------------------

/// A run that ends by itself: the engine answers the first prompt, goes on with two rounds of its own and ends its goal. The
/// worker's log holds one line for the end of every round, the run of the user's prompt among them, and one for the start of
/// each round of the engine's own, in the order of the observer's file. The end of round 1 stands before the start of round
/// 2, so the time from the engine's first answer to the start of its follow-up round is the difference of two engine times.
#[tokio::test(flavor = "multi_thread")]
async fn b997_a_real_run_logs_the_starts_and_the_ends_of_its_rounds_in_the_order_of_the_log() {
    let w = World::start_scenario(SCENARIO, quick(), &pid_dir()).await;
    let rounds = rounds_file(&w.d);
    let run = w.run_after(vec![goal()]);
    let _ = run.await.unwrap();
    let log = w.d.log.lines();
    let file = observed(&rounds);
    let s = w.d.summary();
    println!(
        "a run that ends by itself: outcome {:?}, observer's file {file:?}",
        s.outcome
    );
    // TRIGGER PRESENT: the run ended by itself after one prompt, and the engine made rounds of its own.
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{log:#?}");
    assert_eq!(w.d.prompts_received().len(), 1, "{log:#?}");
    assert!(
        own_starts_of(&file).len() >= 2,
        "the engine made fewer than two rounds of its own: the test proves nothing: {file:?}"
    );
    assert!(
        file.iter().filter(|o| !o.start).count() >= 3,
        "fewer than three rounds ended: the test proves nothing: {file:?}"
    );
    every_own_start_has_its_line_before_the_turns_end(&log, &file);
    // The gap as two lines give it: from the end of round 1 to the start of round 2, by the engine's own clock.
    let lines = round_lines(&log);
    let end_1 = lines
        .iter()
        .position(|l| !l.0 && l.1 == 1)
        .expect("the end of round 1 has its line");
    let start_2 = lines
        .iter()
        .position(|l| l.0 && l.1 == 2)
        .expect("the start of round 2 has its line");
    assert!(end_1 < start_2, "{log:#?}");
    assert!(lines[end_1].2 <= lines[start_2].2, "{log:#?}");
}
