//! The goal loop after a user's message (issue 1155): a later message is part of the goal the loop's prompts quote, and a message whose
//! first word is "stop" ends the loop (issue 1163 leaves a message whose next word makes Stop part of a noun in the goal: `i1163_goal_message_follow_ups.rs`), so no goal prompt follows the engine's answer to it. The pure pieces first; then whole runs of the
//! REAL goal module and the REAL message module in the real driver against the fake engine: OpenCode's loop (the harness drives it) with
//! the fake engine's scripted turns and its Cline-like shell tool, and Cline's loop with the engine simulator that plays the goal plugin
//! (scenario `goal_message_after_cancel`: a first run that holds its command until it is cancelled, a run that answers the message, and a
//! follow-up run that runs the command again when the plugin asks).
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
use agentd::direct::goal::heard::{goal_with_messages, is_stop_message};
use agentd::direct::goal::settings::{GoalSettings, MAX_GOAL_TEXT};
use agentd::direct::goal::state::with_goal;
use agentd::direct::hooks::{
    DirectHook, DriverCtl, Event, HookEnv, Hooks, StartupCtx, TurnEnd, TurnVote, UserMessages,
};
use agentd::direct::messages::{MemoryStore, MessagesHook, Mode, State};
use agentd::engine::goal::goal_engine;
use agentd::events::{EventRecorder, TurnControls};
use common::plugin_folder;
use direct_messages_world::*;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::direct_goal::GoalOptions;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const NONCE: &str = "TESTNONCE0000000";
const README: &str = "Please also add a README line.";
/// The words of the live check that found the defect, with the fake engine's answer.
const STOP: &str =
    r#"Stop the sleep now and run no more commands. @fake{"say": "Stopped the sleep."}"#;
const STOP_PLAIN: &str = "Stop the sleep now and run no more commands.";
const CLINE_SCENARIO: &str = "goal_message_after_cancel";
/// The command the first run of the Cline scenario holds and the follow-up run runs again.
const COMMAND_TOOL: &str = "run_commands: sleep 600; echo done";

// ---- the pure pieces -----------------------------------------------------------------------------------------------------------------

#[test]
fn b1056_a_message_whose_first_word_is_stop_ends_the_loop_and_no_other_does() {
    for text in [
        "Stop the sleep now and run no more commands",
        "stop",
        "STOP!",
        "Stop, please.",
        "  stop the build",
        "Stop.\nNothing more.",
    ] {
        assert!(is_stop_message(text), "{text:?} begins with the word stop");
    }
    for text in [
        "Please stop the loop",
        "Stopping is fine, go on",
        "stopwatch the build",
        "Don't stop",
        "",
        "s top",
        "Stop2 now",
    ] {
        assert!(
            !is_stop_message(text),
            "{text:?} does not begin with the word stop"
        );
    }
}

#[test]
fn b1056_later_messages_follow_the_goal_oldest_first_each_within_its_own_bounds() {
    let goal = "Make hello.txt say 42.";
    assert_eq!(goal_with_messages(goal, &[]), goal);
    let text = goal_with_messages(goal, &["Use 43 instead.".into(), README.into()]);
    assert!(text.starts_with("Make hello.txt say 42.\n\n"), "{text}");
    assert!(
        text.contains("Message 1:\nUse 43 instead.\n(end of message 1)"),
        "{text}"
    );
    assert!(
        text.contains(&format!("Message 2:\n{README}\n(end of message 2)")),
        "{text}"
    );
    assert!(text.find("Use 43").unwrap() < text.find(README).unwrap());
    assert!(text.contains("follow the later one"), "{text}");
}

#[test]
fn b1056_a_message_that_does_not_fit_is_named_and_never_cut() {
    let goal = "G.";
    let big = "x".repeat(MAX_GOAL_TEXT + 10);
    let text = goal_with_messages(
        goal,
        &["first small".into(), big.clone(), "newest small".into()],
    );
    assert!(!text.contains(&big[..100]), "no part of the long message");
    assert!(
        text.contains("Message 2 is not quoted here because of its length."),
        "{text}"
    );
    assert!(text.contains("newest small") && text.contains("first small"));
    assert!(text.len() - goal.len() <= MAX_GOAL_TEXT);
    let many: Vec<String> = (0..60)
        .map(|i| format!("message number {i} {}", "y".repeat(60)))
        .collect();
    let text = goal_with_messages(goal, &many);
    assert!(text.len() - goal.len() <= MAX_GOAL_TEXT, "{}", text.len());
    assert!(text.contains(&many[59]), "the newest is quoted");
    assert!(!text.contains(&many[0]), "the oldest is not");
    assert!(text.contains("Messages 1 to "), "{text}");
}

#[test]
fn b1056_the_state_file_gets_the_goal_with_the_messages_and_keeps_its_other_members() {
    let before = r#"{"version":1,"activeGoals":{"s1":{"goal":"old","createdAt":"t","sessionId":"s1","awaitingVerification":true},"s2":{"goal":"done","createdAt":"t","completedAt":"t2"}}}"#;
    let after = with_goal(before.as_bytes(), "new goal").expect("an open goal is rewritten");
    let v: serde_json::Value = serde_json::from_str(&after).unwrap();
    assert_eq!(v["activeGoals"]["s1"]["goal"], "new goal");
    assert_eq!(v["activeGoals"]["s1"]["awaitingVerification"], true);
    assert_eq!(v["activeGoals"]["s1"]["createdAt"], "t");
    assert_eq!(
        v["activeGoals"]["s2"]["goal"], "done",
        "a completed goal is left alone"
    );
    assert!(
        with_goal(after.as_bytes(), "new goal").is_none(),
        "a file that holds the goal already is not written"
    );
    let pending = r#"{"version":1,"pendingGoal":{"goal":"old","createdAt":"t"},"activeGoals":{}}"#;
    let v: serde_json::Value =
        serde_json::from_str(&with_goal(pending.as_bytes(), "  new goal \n").unwrap()).unwrap();
    assert_eq!(
        v["pendingGoal"]["goal"], "new goal",
        "trimmed, as the plugin reads it"
    );
    assert!(with_goal(br#"{"version":1,"activeGoals":{}}"#, "g").is_none());
    assert!(with_goal(b"{half", "g").is_none());
}

#[test]
fn b1056_the_stage_switch_and_the_users_prompt_switch() {
    let on = GoalSettings::from_lookup(&|_| None);
    assert!(on.follow_messages && on.quote_messages);
    let off =
        GoalSettings::from_lookup(&|k| (k == "AGENTD_GOAL_MESSAGES").then(|| "off".to_string()));
    assert!(!off.follow_messages);
    let fixed = on.with_request(&GoalOptions {
        prompt_as_goal: Some(false),
        ..GoalOptions::switch(true)
    });
    assert!(fixed.follow_messages && !fixed.quote_messages);
    assert!(on.stop_messages && off.stop_messages && !fixed.stop_messages);
}

// ---- whole runs ------------------------------------------------------------------------------------------------------------------------

fn oc_settings(extra: &[(&str, &str)]) -> GoalSettings {
    let mut m: BTreeMap<String, String> = [
        ("AGENTD_GOAL_POLL_MS", "20"),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0"),
        ("AGENTD_GOAL_LOOK_EVERY_MS", "50"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for (k, v) in extra {
        m.insert((*k).to_string(), (*v).to_string());
    }
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// The settings of `b857_now_in_follow_up_rounds.rs`: the plugin folder of the repository and times short enough to run in seconds.
fn cline_settings() -> GoalSettings {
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

/// The request's `goal` member of a user who set `run.prompt_as_goal = false`.
fn prompt_not_goal() -> Option<serde_json::Value> {
    Some(serde_json::json!({"enabled": true, "promptAsGoal": false}))
}

/// The plugin's state file of a run.
fn state_file(w: &World) -> std::path::PathBuf {
    w.d.agent_data().join("data/plugins/goal/goals.json")
}

/// The open goals of the state file: the pending goal and the claimed goals not completed (none: the file is cleared).
fn open_goals(w: &World) -> Vec<String> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(state_file(w)).unwrap()).unwrap();
    let open = |g: &serde_json::Value| g["goal"].as_str().is_some() && g["completedAt"].is_null();
    let mut out: Vec<String> = Some(&v["pendingGoal"])
        .filter(|g| open(g))
        .map(|g| g["goal"].as_str().unwrap().to_string())
        .into_iter()
        .collect();
    for (_, g) in v["activeGoals"].as_object().into_iter().flatten() {
        if open(g) {
            out.push(g["goal"].as_str().unwrap().to_string());
        }
    }
    out
}

/// The product's wiring of the two modules: the message module tells the goal module of each delivery.
fn link(goal: &Arc<GoalHook>, w: &World) {
    let feed = Arc::new(UserMessages::default());
    goal.hear(&feed);
    w.hook.tell(feed);
}

fn opencode_goal(extra: &[(&str, &str)]) -> Arc<GoalHook> {
    let goal = GoalHook::new(oc_settings(extra), goal_engine("opencode").unwrap());
    goal.use_nonce(NONCE);
    goal
}

fn goal_events(w: &World, phase: &str) -> Vec<serde_json::Value> {
    w.d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == phase)
        .collect()
}

/// The text of each `session/prompt` the engine received, in order (the lines of the engine's log).
fn prompts(w: &World) -> Vec<String> {
    w.log()
        .lines()
        .filter(|l| l.starts_with("in ") && l.contains("\"session/prompt\""))
        .map(str::to_string)
        .collect()
}

/// The rounds the engine simulator started (one per run of the engine).
fn rounds_started(w: &World) -> usize {
    w.log()
        .lines()
        .filter(|l| l.starts_with("round ") && l.ends_with(" starts"))
        .count()
}

/// Hands the pending message of the store to the message module at the first turn end, before the message module is asked, so the
/// message is the second prompt of the run whatever the timing.
struct Feeder {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    fed: AtomicBool,
}

impl DirectHook for Feeder {
    fn name(&self) -> &'static str {
        "feeder"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n != 1 || self.fed.swap(true, Ordering::SeqCst) {
                return TurnVote::Done;
            }
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while self.store.handout().is_empty() && std::time::Instant::now() < until {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            self.hook
                .on_controls(&notice_controls(&self.store.handout()));
            TurnVote::Done
        })
    }
}

/// OpenCode's loop on the scenario of a foreign prompt: the task, the user's `next` message as the second prompt, then what the loop sends.
async fn opencode_message_run(text: &str, extra: &[(&str, &str)]) -> World {
    opencode_message_run_with(text, extra, None).await
}

/// As [`opencode_message_run`], with the request's `goal` member (`None` leaves it out).
async fn opencode_message_run_with(
    text: &str,
    extra: &[(&str, &str)],
    goal_member: Option<serde_json::Value>,
) -> World {
    let w = World::start_scenario_with("oc_goal_foreign_prompt", quick(), &pid_dir(), goal_member)
        .await;
    let goal = opencode_goal(extra);
    link(&goal, &w);
    let feeder = Arc::new(Feeder {
        hook: w.hook.clone(),
        store: w.store.clone(),
        fed: AtomicBool::new(false),
    });
    let run = w.run_after(vec![
        goal as Arc<dyn DirectHook>,
        feeder as Arc<dyn DirectHook>,
    ]);
    w.send("m1", text, Mode::Next).await;
    let _ = run.await.unwrap();
    w
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_opencode_a_now_message_that_says_stop_ends_the_loop_and_the_command_does_not_run_again()
 {
    let pids = pid_dir();
    let task = directive(&format!(
        r#"{{"work_ms": 100, "tool": {{"secs": 3, "pidfile": "{}"}}}}"#,
        pidfile(&pids, "sleep.pids")
    ));
    let w = World::start(&task, &[], quick(), &pids).await;
    let goal = opencode_goal(&[]);
    link(&goal, &w);
    let run = w.run_after(vec![goal as Arc<dyn DirectHook>]);
    w.pump();
    w.until("the task's command to run", 20, |w| {
        !w.pids_of("sleep.pids").is_empty()
    })
    .await;
    w.send("m1", STOP, Mode::Now).await;
    let _ = run.await.unwrap();
    w.cleanup();
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 2 }),
        "TRIGGER PRESENT: the stop message interrupted the command and went out as the second prompt\n{}",
        w.log()
    );
    assert_eq!(
        w.pids_of("sleep.pids").len(),
        1,
        "the stopped command ran again\n{}",
        w.log()
    );
    assert_eq!(
        w.count("prompt-open"),
        2,
        "a goal prompt followed the stop message\n{}",
        w.log()
    );
    assert_eq!(
        w.d.summary().outcome,
        DirectOutcome::ReportedDone,
        "the run ends as the engine stopped, with no words of the harness\n{}",
        w.log()
    );
    assert!(
        goal_events(&w, "brake").is_empty(),
        "{:?}",
        goal_events(&w, "brake")
    );
    let stops = goal_events(&w, "stop");
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert_eq!(stops[0]["message"], 1);
    assert!(
        stops[0]["text"].as_str().unwrap().contains("orders a stop"),
        "{stops:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_opencode_a_later_message_is_quoted_by_the_goal_prompt_that_follows_it() {
    let w = opencode_message_run(README, &[]).await;
    let p = prompts(&w);
    assert!(p.len() >= 3, "{p:#?}");
    assert!(
        p[1].contains(README),
        "TRIGGER PRESENT: the message is the second prompt: {}",
        p[1]
    );
    assert!(
        p[2].contains("Are you sure you have completed the goal?"),
        "{}",
        p[2]
    );
    assert!(
        p[2].contains(README),
        "the goal prompt after the message does not quote it: {}",
        p[2]
    );
    // The first kick is the question voted at the end of the task's round, which the message took the place of; the next is asked after it.
    let kicks = goal_events(&w, "kick");
    assert!(
        kicks.iter().any(|k| k["text"]
            .as_str()
            .unwrap()
            .ends_with("after your message 1.")),
        "{kicks:?}"
    );
    let taken = goal_events(&w, "message");
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0]["message"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_opencode_with_the_stage_switch_off_the_goal_prompt_quotes_no_message() {
    let w = opencode_message_run(README, &[("AGENTD_GOAL_MESSAGES", "off")]).await;
    let p = prompts(&w);
    assert!(p.len() >= 3, "{p:#?}");
    assert!(p[1].contains(README), "TRIGGER PRESENT: {}", p[1]);
    assert!(!p[2].contains(README), "{}", p[2]);
    assert!(goal_events(&w, "message").is_empty());
}

/// Issue 1528: how many prompts an engine that ends every turn with the same `BLOCKED:` line gets before the rule ends the run, with a
/// message of the person sent once prompt number `.1` is open.
async fn prompts_until_blocked(message: Option<(Mode, usize)>) -> usize {
    // The goal quotes the task with its script, so the harness's question runs it too.
    let say = r#""say": "\nBLOCKED: need the API key""#;
    let task = directive(&format!(r#"{{"work_ms": 1500, {say}}}"#));
    let w = World::start(&task, &[], quick(), &pid_dir()).await;
    let goal = opencode_goal(&[]);
    link(&goal, &w);
    let run = w.run_after(vec![goal as Arc<dyn DirectHook>]);
    w.pump();
    if let Some((mode, at)) = message {
        w.until("the prompt", 20, |w| w.count("prompt-open") == at)
            .await;
        w.send("m1", &format!("Use the test key. @fake{{{say}}}"), mode)
            .await;
    }
    let _ = run.await.unwrap();
    w.cleanup();
    let brakes = goal_events(&w, "brake");
    assert_eq!(brakes.len(), 1, "{brakes:?}\n{}", w.log());
    assert_eq!(brakes[0]["rule"], "blocked-twice", "{brakes:?}");
    assert_eq!(goal_events(&w, "message").len(), message.iter().count());
    w.count("prompt-open")
}

#[tokio::test(flavor = "multi_thread")]
async fn i1528_the_harnesss_own_prompt_leaves_the_blocked_count() {
    // The task and the harness's question.
    assert_eq!(prompts_until_blocked(None).await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1528_a_next_message_gives_a_blocked_engine_a_round() {
    // The task, the message in place of the harness's question, and the question after its answer.
    let n = prompts_until_blocked(Some((Mode::Next, 1))).await;
    assert_eq!(n, 3, "the run ended on the answer to the message");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1528_a_now_message_gives_a_blocked_engine_a_round() {
    // The task, the question the message interrupts, the message, and the question after its answer.
    let n = prompts_until_blocked(Some((Mode::Now, 2))).await;
    assert_eq!(n, 4, "the run ended on the answer to the message");
}

/// Issue 1528: the message comes in Cline's own rounds, after one of them ended with the `BLOCKED:` line. The round under way ends with
/// the same line, the message's own round does the work and the next one completes the goal.
#[tokio::test(flavor = "multi_thread")]
async fn i1528_cline_acts_on_a_message_that_comes_between_two_equal_blocked_lines() {
    let blocked =
        serde_json::json!({"text": "BLOCKED: need the API key", "delay_ms": 1500, "iterations": 3});
    let script = serde_json::json!({
        "transcripts": "writes_files",
        "rounds": [blocked, blocked, {"text": "Goal marked complete.", "complete": "all done", "iterations": 2}],
        "queued": {"text": "Used the test key.", "edit": {"path": "key.txt", "text": "test\n"}},
    });
    for mode in [Mode::Next, Mode::Now] {
        let dir = common::scratch("i1528-between");
        std::fs::write(dir.join("goal.json"), script.to_string()).unwrap();
        let scenario = Box::leak(dir.display().to_string().into_boxed_str());
        let w = World::start_scenario(scenario, quick(), &pid_dir()).await;
        let goal = GoalHook::for_engine("cline", cline_settings()).expect("the plugin folder");
        link(&goal, &w);
        let run = w.run_after(vec![goal as Arc<dyn DirectHook>]);
        w.pump();
        w.until("the second blocked round", 20, |w| rounds_started(w) == 2)
            .await;
        w.send("m1", "Use the test key.", mode).await;
        let _ = run.await.unwrap();
        w.cleanup();
        assert!(
            w.log().contains("prompt queued during a round"),
            "TRIGGER PRESENT: {mode:?}: the message came while Cline worked by itself\n{}",
            w.log()
        );
        assert_eq!(
            w.d.summary().label,
            "Cline reported done",
            "{mode:?}: the run ended before Cline could act on the message: {:?}",
            goal_events(&w, "brake")
        );
    }
}

/// Cline's loop: the first run holds its command, the user's `/now` message cancels it and goes out as the next prompt.
async fn cline_now_run(text: &str) -> World {
    cline_now_run_with(text, None).await
}

/// As [`cline_now_run`], with the request's `goal` member (`None` leaves it out).
async fn cline_now_run_with(text: &str, goal_member: Option<serde_json::Value>) -> World {
    let w = World::start_scenario_with(CLINE_SCENARIO, quick(), &pid_dir(), goal_member).await;
    let goal = GoalHook::for_engine("cline", cline_settings())
        .expect("the plugin folder is in the repository");
    link(&goal, &w);
    let run = w.run_after(vec![goal as Arc<dyn DirectHook>]);
    w.pump();
    w.until("the first run to hold its command", 20, |w| {
        w.log().contains(COMMAND_TOOL)
    })
    .await;
    w.send("m1", text, Mode::Now).await;
    let _ = run.await.unwrap();
    w
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_a_now_message_that_says_stop_ends_the_plugins_loop_and_no_round_follows() {
    let w = cline_now_run(STOP_PLAIN).await;
    assert!(
        matches!(w.store.state("m1"), Some(State::Delivered { .. })),
        "TRIGGER PRESENT: the stop message was delivered\n{}",
        w.log()
    );
    assert!(
        w.log().contains("session/cancel ends the round"),
        "TRIGGER PRESENT: the message cancelled the first run\n{}",
        w.log()
    );
    assert_eq!(
        rounds_started(&w),
        2,
        "a goal round followed the stop message (the first run, the message's run)\n{}",
        w.log()
    );
    assert!(
        !w.log().contains("verification queued"),
        "the plugin asked for the goal again\n{}",
        w.log()
    );
    assert_eq!(
        w.d.summary().outcome,
        DirectOutcome::ReportedDone,
        "the run ends as the engine stopped, with no words of the harness\n{}",
        w.log()
    );
    assert!(
        goal_events(&w, "brake").is_empty(),
        "{:?}",
        goal_events(&w, "brake")
    );
    let stops = goal_events(&w, "stop");
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert_eq!(stops[0]["message"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_a_later_message_is_part_of_the_goal_the_plugin_asks_about() {
    let w = cline_now_run(README).await;
    let asked: Vec<String> = w
        .log()
        .lines()
        .filter(|l| l.starts_with("verification queued"))
        .map(str::to_string)
        .collect();
    assert!(
        !asked.is_empty(),
        "TRIGGER PRESENT: the plugin asked whether the goal is met after the message\n{}",
        w.log()
    );
    assert!(
        asked.iter().all(|l| l.contains(README)),
        "the plugin's question quotes the first prompt only: {asked:?}"
    );
    let taken = goal_events(&w, "message");
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0]["message"], 1);
}

/// Writes the goal of before the message back into the plugin's state file once, at the end of the message's turn: the stale write of a
/// plugin that read the file before agentd wrote it.
struct StaleWrite {
    state: std::path::PathBuf,
    done: AtomicBool,
}

impl DirectHook for StaleWrite {
    fn name(&self) -> &'static str {
        "stale-write"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n == 2 && !self.done.swap(true, Ordering::SeqCst) {
                let mut v: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&self.state).unwrap()).unwrap();
                for (_, g) in v["activeGoals"].as_object_mut().unwrap().iter_mut() {
                    let old = g["goal"]
                        .as_str()
                        .unwrap()
                        .split("\n\nThe user's later messages")
                        .next()
                        .unwrap()
                        .to_string();
                    g["goal"] = serde_json::Value::String(old);
                }
                std::fs::write(&self.state, v.to_string()).unwrap();
            }
            TurnVote::Done
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_a_stale_write_of_the_plugin_is_followed_by_the_goal_with_the_message_again() {
    let w = World::start_scenario(CLINE_SCENARIO, quick(), &pid_dir()).await;
    let goal = GoalHook::for_engine("cline", cline_settings())
        .expect("the plugin folder is in the repository");
    link(&goal, &w);
    let stale = Arc::new(StaleWrite {
        state: w.d.agent_data().join("data/plugins/goal/goals.json"),
        done: AtomicBool::new(false),
    });
    let run = w.run_after(vec![
        goal as Arc<dyn DirectHook>,
        stale.clone() as Arc<dyn DirectHook>,
    ]);
    w.pump();
    w.until("the first run to hold its command", 20, |w| {
        w.log().contains(COMMAND_TOOL)
    })
    .await;
    w.send("m1", README, Mode::Now).await;
    let _ = run.await.unwrap();
    let asked: Vec<String> = w
        .log()
        .lines()
        .filter(|l| l.starts_with("verification queued"))
        .map(str::to_string)
        .collect();
    assert!(
        stale.done.load(Ordering::SeqCst),
        "TRIGGER PRESENT: the old goal was written back"
    );
    assert!(
        asked.len() >= 2,
        "TRIGGER PRESENT: the plugin asked after the stale write too\n{}",
        w.log()
    );
    assert!(
        asked.iter().all(|l| l.contains(README)),
        "a question after the stale write quotes the goal of before the message: {asked:?}"
    );
}

/// Hands the pending message out once a follow-up round of the plugin's own loop has started (the later ask of `b857_now_in_follow_up_rounds.rs`):
/// no prompt of the harness is open, so the engine takes the message behind that round.
struct LaterFeeder {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    engine_log: std::path::PathBuf,
    asks: std::sync::atomic::AtomicU32,
    fed: AtomicBool,
}

impl DirectHook for LaterFeeder {
    fn name(&self) -> &'static str {
        "later-feeder"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n != 1 || self.fed.load(Ordering::SeqCst) {
                return TurnVote::Done;
            }
            let ask = self.asks.fetch_add(1, Ordering::SeqCst) + 1;
            let started = std::fs::read_to_string(&self.engine_log)
                .unwrap_or_default()
                .lines()
                .any(|l| l.starts_with("round ") && l.ends_with(" starts"));
            if ask >= 3 && started && !self.store.handout().is_empty() {
                self.fed.store(true, Ordering::SeqCst);
                self.hook
                    .on_controls(&notice_controls(&self.store.handout()));
            }
            TurnVote::Done
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_a_stop_message_during_the_plugins_own_round_lets_that_round_finish_and_starts_no_other()
 {
    let w = World::start_scenario("goal_message_in_round", quick(), &pid_dir()).await;
    let goal = GoalHook::for_engine("cline", cline_settings())
        .expect("the plugin folder is in the repository");
    link(&goal, &w);
    let feeder = Arc::new(LaterFeeder {
        hook: w.hook.clone(),
        store: w.store.clone(),
        engine_log: w.d.agent_data().join("data/fake-acp.log"),
        asks: std::sync::atomic::AtomicU32::new(0),
        fed: AtomicBool::new(false),
    });
    let run = w.run_after(vec![
        goal as Arc<dyn DirectHook>,
        feeder.clone() as Arc<dyn DirectHook>,
    ]);
    w.send("m1", STOP_PLAIN, Mode::Now).await;
    let _ = run.await.unwrap();
    let log = w.log();
    assert!(
        feeder.fed.load(Ordering::SeqCst),
        "TRIGGER PRESENT: the message was handed out\n{log}"
    );
    assert_eq!(
        log.matches("prompt queued during a round").count(),
        1,
        "TRIGGER PRESENT once: the engine took the message behind its round, and it was not sent beside a round again\n{log}"
    );
    assert!(
        !log.contains("Goal marked complete."),
        "the plugin's next round ran after the stop\n{log}"
    );
    assert_eq!(
        log.matches("verification queued").count(),
        1,
        "only the question before the message\n{log}"
    );
    assert!(
        matches!(w.store.state("m1"), Some(State::Delivered { .. })),
        "the message was delivered\n{log}"
    );
    assert_eq!(
        w.d.summary().outcome,
        DirectOutcome::ReportedDone,
        "the run ends as the engine stopped, with no words of the harness\n{}",
        w.log()
    );
    assert!(
        goal_events(&w, "brake").is_empty(),
        "{:?}",
        goal_events(&w, "brake")
    );
    let stops = goal_events(&w, "stop");
    assert_eq!(stops.len(), 1, "{stops:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_the_standard_set_wires_the_message_module_to_the_goal_module() {
    let d = direct_support::Direct::start(direct_support::Opts::default()).await;
    let rec = EventRecorder::new(direct_support::RUN, "direct");
    let (controls, _) = TurnControls::new();
    let env = HookEnv::new(&d.app, &d.req, &rec, &controls);
    let dir = plugin_folder().display().to_string();
    let hooks = Hooks::standard_with(
        &env,
        GoalSettings::from_lookup(&move |k| (k == "AGENTD_GOAL_PLUGIN_DIR").then(|| dir.clone())),
    );
    let feed = hooks
        .user_messages()
        .expect("the standard set builds the feed");
    assert_eq!(
        feed.wiring(),
        (1, 1),
        "the goal module listens and the message module tells"
    );
    assert!(Hooks::new(Vec::new()).user_messages().is_none());
}

// ---- the user's switch: `run.prompt_as_goal = false` also turns the Stop rule off ----------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_with_prompt_as_goal_off_a_message_that_begins_with_stop_is_an_ordinary_message()
 {
    let w = cline_now_run_with(STOP_PLAIN, prompt_not_goal()).await;
    let log = w.log();
    assert!(
        matches!(w.store.state("m1"), Some(State::Delivered { .. })),
        "TRIGGER PRESENT: the message that begins with Stop was delivered\n{log}"
    );
    let stops = goal_events(&w, "stop");
    assert!(
        stops.is_empty(),
        "the message ended the goal loop although the user switched the prompt off as the goal: {stops:?}"
    );
    let asked: Vec<&str> = log
        .lines()
        .filter(|l| l.starts_with("verification queued"))
        .collect();
    assert!(
        !asked.is_empty(),
        "the plugin asked nothing after the message: the loop ended\n{log}"
    );
    assert!(
        asked.iter().all(|l| !l.contains(STOP_PLAIN)),
        "the fixed goal text quotes no message: {asked:?}"
    );
    let taken = goal_events(&w, "message");
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert!(
        taken[0]["text"]
            .as_str()
            .unwrap()
            .contains("the goal stays the fixed goal text"),
        "{taken:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_opencode_with_prompt_as_goal_off_a_message_that_begins_with_stop_is_an_ordinary_message()
 {
    let w = opencode_message_run_with(STOP_PLAIN, &[], prompt_not_goal()).await;
    let p = prompts(&w);
    assert!(
        p.len() >= 2 && p[1].contains(STOP_PLAIN),
        "TRIGGER PRESENT: the message is the second prompt: {p:#?}"
    );
    assert!(
        p.len() >= 3,
        "no goal prompt followed the message: the loop ended: {p:#?}"
    );
    assert!(
        p[2].contains("Are you sure you have completed the goal?"),
        "{}",
        p[2]
    );
    assert!(
        !p[2].contains(STOP_PLAIN),
        "the fixed goal text quotes no message: {}",
        p[2]
    );
    let stops = goal_events(&w, "stop");
    assert!(stops.is_empty(), "{stops:?}");
    assert_eq!(goal_events(&w, "message").len(), 1);
}

// ---- what the plugin loop does after a stop, and for a fresh session ------------------------------------------------------------------

/// Acts once, at the first turn end after the engine began the run that answers the user's message (its log says `prompt runs on a
/// dead loop`: the message went out to an engine whose loop had stopped with the first run's cancel).
struct AfterMessageRun {
    engine_log: std::path::PathBuf,
    ctl: std::sync::Mutex<Option<DriverCtl>>,
    done: AtomicBool,
    act: Box<dyn Fn(Option<DriverCtl>) + Send + Sync>,
}

impl AfterMessageRun {
    fn new(w: &World, act: Box<dyn Fn(Option<DriverCtl>) + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            engine_log: w.d.agent_data().join("data/fake-acp.log"),
            ctl: std::sync::Mutex::new(None),
            done: AtomicBool::new(false),
            act,
        })
    }
}

impl DirectHook for AfterMessageRun {
    fn name(&self) -> &'static str {
        "after-message-run"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            *self.ctl.lock().unwrap() = Some(ctx.env.ctl.clone());
            Ok(())
        })
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            let begun = std::fs::read_to_string(&self.engine_log)
                .unwrap_or_default()
                .contains("prompt runs on a dead loop");
            if begun && !self.done.swap(true, Ordering::SeqCst) {
                (self.act)(self.ctl.lock().unwrap().clone());
            }
            TurnVote::Done
        })
    }
}

/// The Cline scenario with the user's `/now` message and `hooks` after the goal module.
async fn cline_now_run_around(
    w: &World,
    goal: Arc<GoalHook>,
    hooks: Vec<Arc<dyn DirectHook>>,
    text: &str,
) -> tokio::task::JoinHandle<harness_protocol::runtime::InvocationResponse> {
    link(&goal, w);
    let mut first: Vec<Arc<dyn DirectHook>> = vec![goal as Arc<dyn DirectHook>];
    first.extend(hooks);
    let run = w.run_after(first);
    w.pump();
    w.until("the first run to hold its command", 20, |w| {
        w.log().contains(COMMAND_TOOL)
    })
    .await;
    w.send("m1", text, Mode::Now).await;
    run
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_a_message_after_a_stop_neither_joins_the_goal_nor_writes_it_back() {
    let w = World::start_scenario(CLINE_SCENARIO, quick(), &pid_dir()).await;
    let goal = GoalHook::for_engine("cline", cline_settings())
        .expect("the plugin folder is in the repository");
    // The second message is handed out at the turn end of the stop's answer, so it goes out while the loop stops or has stopped.
    let (store, hook) = (w.store.clone(), w.hook.clone());
    let second = AfterMessageRun::new(
        &w,
        Box::new(move |_| {
            store
                .accept(agentd::direct::messages::Message {
                    id: "m2".into(),
                    text: README.into(),
                    mode: Mode::Next,
                    epoch: store.current_epoch().unwrap(),
                    seq: 0,
                })
                .unwrap();
            hook.on_controls(&notice_controls(&store.handout()));
        }),
    );
    let run = cline_now_run_around(
        &w,
        goal,
        vec![second.clone() as Arc<dyn DirectHook>],
        STOP_PLAIN,
    )
    .await;
    let _ = run.await.unwrap();
    let log = w.log();
    assert!(
        second.done.load(Ordering::SeqCst),
        "TRIGGER PRESENT: the second message was handed out\n{log}"
    );
    assert!(
        matches!(w.store.state("m2"), Some(State::Delivered { .. })),
        "TRIGGER PRESENT: the second message was delivered after the stop\n{log}"
    );
    assert_eq!(goal_events(&w, "stop").len(), 1);
    let taken = goal_events(&w, "message");
    assert!(
        taken.is_empty(),
        "a message after the stop was taken into the goal: {taken:?}"
    );
    assert_eq!(
        open_goals(&w),
        Vec::<String>::new(),
        "the state file holds a goal again after the stop"
    );
    assert!(!log.contains("verification queued"), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_a_goal_the_plugin_writes_back_while_the_loop_stops_is_cleared_again() {
    let w = World::start_scenario(CLINE_SCENARIO, quick(), &pid_dir()).await;
    let goal = GoalHook::for_engine("cline", cline_settings())
        .expect("the plugin folder is in the repository");
    // The stale write of a plugin that read the file before agentd cleared it: an open goal of the session, back in the file.
    let state = state_file(&w);
    let back = AfterMessageRun::new(
        &w,
        Box::new(move |_| {
            let text = serde_json::json!({"version": 1, "activeGoals": {"fake-session-0001": {
                "goal": "written back", "createdAt": "t", "sessionId": "fake-session-0001"}}});
            std::fs::write(&state, text.to_string()).unwrap();
        }),
    );
    let run = cline_now_run_around(
        &w,
        goal,
        vec![back.clone() as Arc<dyn DirectHook>],
        STOP_PLAIN,
    )
    .await;
    let _ = run.await.unwrap();
    let log = w.log();
    assert!(
        back.done.load(Ordering::SeqCst),
        "TRIGGER PRESENT: the goal was written back while the loop stopped\n{log}"
    );
    assert_eq!(goal_events(&w, "stop").len(), 1);
    assert_eq!(
        open_goals(&w),
        Vec::<String>::new(),
        "the goal the plugin wrote back stayed in the state file"
    );
    assert_eq!(
        w.d.summary().outcome,
        DirectOutcome::ReportedDone,
        "the run ends as the engine stopped\n{log}"
    );
}

/// Keeps the pending goal of the state file at the start of each later session (the goal module, registered before it, wrote it
/// for that session).
struct RearmSpy {
    state: std::path::PathBuf,
    seen: std::sync::Mutex<Option<String>>,
}

impl DirectHook for RearmSpy {
    fn name(&self) -> &'static str {
        "rearm-spy"
    }

    fn on_event(&self, e: &Event<'_>) {
        if let Event::SessionStarted(s) = e
            && s.number >= 2
        {
            let v: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&self.state).unwrap_or_default())
                    .unwrap_or_default();
            *self.seen.lock().unwrap() = v["pendingGoal"]["goal"].as_str().map(str::to_string);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn b1056_cline_a_fresh_session_after_a_message_gets_the_goal_with_the_message() {
    let w = World::start_scenario(CLINE_SCENARIO, quick(), &pid_dir()).await;
    let goal = GoalHook::for_engine("cline", cline_settings())
        .expect("the plugin folder is in the repository");
    // The fault: the engine process is killed once the message's run has begun, while the plugin's loop goes on; the harness starts
    // a fresh session on a new process by itself.
    let kill = AfterMessageRun::new(
        &w,
        Box::new(|ctl| {
            let pid = ctl.and_then(|c| c.engine_pid()).expect("the engine runs");
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }),
    );
    let spy = Arc::new(RearmSpy {
        state: state_file(&w),
        seen: std::sync::Mutex::new(None),
    });
    let run = cline_now_run_around(
        &w,
        goal,
        vec![
            kill.clone() as Arc<dyn DirectHook>,
            spy.clone() as Arc<dyn DirectHook>,
        ],
        README,
    )
    .await;
    w.until("a second session", 60, |_| {
        spy.seen.lock().unwrap().is_some()
    })
    .await;
    // The goal of the new session is all the test reads: the run is ended by the user's cancel.
    w.canceller.cancel();
    let _ = run.await.unwrap();
    assert!(
        kill.done.load(Ordering::SeqCst),
        "TRIGGER PRESENT: the engine was killed after the message"
    );
    assert!(
        goal_events(&w, "rearm").len() == 1,
        "TRIGGER PRESENT: the goal was set again for the new session: {:?}",
        goal_events(&w, "rearm")
    );
    assert_eq!(goal_events(&w, "message").len(), 1);
    let pending = spy.seen.lock().unwrap().clone().unwrap();
    assert!(
        pending.contains(README),
        "the fresh session's goal lost the user's message: {pending}"
    );
}
