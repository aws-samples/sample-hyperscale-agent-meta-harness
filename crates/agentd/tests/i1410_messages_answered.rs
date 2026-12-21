//! Issue 1410: a run took two `next` messages, the control plane held each delivered, the run ended done, and neither its last message
//! nor its report named either message. The goal now asks the engine for one line per quoted message (`heard::ANSWER_RULE`), and at the
//! run's end the goal module tells the user of each message the engine's last message gives no line for (`goal-loop` phase
//! `unanswered`) or says it did not act on (phase `not-acted`, with the engine's reason). The outcome label is not touched.
//!
//! Whole runs of the REAL goal module and the REAL message module in the real driver, as in `b1056_goal_follows_messages.rs`: OpenCode's
//! loop (the harness drives it) with the fake engine whose answers the prompt's `@fake{...}` scripts (the goal prompts quote the run's
//! prompt, so they get its script), and Cline's loop with the engine simulator that plays the goal plugin. Each test of a case where
//! nothing is checked runs the case where it is checked first, so it fails where the check is missing.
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
use agentd::direct::hooks::{DirectHook, TurnEnd, TurnVote, UserMessages};
use agentd::direct::messages::{MemoryStore, MessagesHook, Mode};
use agentd::engine::goal::goal_engine;
use common::plugin_folder;
use direct_messages_world::*;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::envelope::EventType;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const NONCE: &str = "TESTNONCE0000000";
/// The sentence the goal ends with when it quotes messages, in the words of the lead's design (the pure tests hold
/// `heard::ANSWER_RULE` to it).
const RULE: &str = "Before you end, do what each message asks. In your last message, after the checks of the goal, write one line for each \
message: `Message <N>: <what you did>`, or `NOT DONE: message <N> - <why>; <what someone must do>`.";
const README: &str = "Please also add a README line.";
const NAME_IT: &str = "And name the function in that README line.";
/// A last message that names no message of the user.
const SAYS_NOTHING: &str = "Every check passes.\nGOAL COMPLETE TESTNONCE0000000: wrote the file";
/// A last message that answers message 1 and says NOT DONE for message 2.
const ANSWERS: &str = "Every check passes.\n- Message 1: added the README line.\n- NOT DONE: message 2 - superseded by message 1; nothing\n\
GOAL COMPLETE TESTNONCE0000000: wrote the file";
const CLINE_SCENARIO: &str = "goal_message_after_cancel";
const COMMAND_TOOL: &str = "run_commands: sleep 600; echo done";
const OFF: (&str, &str) = ("AGENTD_GOAL_MESSAGE_ANSWERS", "off");

fn settings_from(base: &[(&str, &str)], extra: &[(&str, &str)]) -> GoalSettings {
    let mut m: BTreeMap<String, String> = base
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    for (k, v) in extra {
        m.insert((*k).to_string(), (*v).to_string());
    }
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

fn oc_settings(extra: &[(&str, &str)]) -> GoalSettings {
    settings_from(
        &[
            ("AGENTD_GOAL_POLL_MS", "20"),
            ("AGENTD_GOAL_EVENTS_EVERY_S", "0"),
            ("AGENTD_GOAL_LOOK_EVERY_MS", "50"),
        ],
        extra,
    )
}

/// The settings of `b857_now_in_follow_up_rounds.rs`: the plugin folder of the repository and times short enough to run in seconds.
fn cline_settings(extra: &[(&str, &str)]) -> GoalSettings {
    let dir = plugin_folder().display().to_string();
    settings_from(
        &[
            ("AGENTD_GOAL_PLUGIN_DIR", dir.as_str()),
            ("AGENTD_GOAL_POLL_MS", "20"),
            ("AGENTD_GOAL_SETTLE_MS", "150"),
            ("AGENTD_GOAL_DEAD_GRACE_MS", "150"),
            ("AGENTD_GOAL_KICK_AFTER_S", "1"),
            ("AGENTD_GOAL_DRAIN_S", "3"),
            ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200"),
            ("AGENTD_GOAL_FALLBACK_QUIET_S", "1"),
            ("AGENTD_GOAL_CLAIM_WAIT_MS", "300"),
            ("AGENTD_GOAL_EVENTS_EVERY_S", "0"),
        ],
        extra,
    )
}

/// The request's `goal` member of a user who set `run.prompt_as_goal = false`.
fn prompt_not_goal() -> Option<serde_json::Value> {
    Some(serde_json::json!({"enabled": true, "promptAsGoal": false}))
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

fn progress_of(d: &direct_support::Direct, phase: &str) -> Vec<serde_json::Value> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == phase)
        .collect()
}

fn goal_events(w: &World, phase: &str) -> Vec<serde_json::Value> {
    progress_of(&w.d, phase)
}

/// The notes of issue 1410, of both phases, in the order they were recorded.
fn answer_notes_of(d: &direct_support::Direct) -> Vec<serde_json::Value> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == "unanswered" || v["phase"] == "not-acted")
        .collect()
}

fn answer_notes(w: &World) -> Vec<serde_json::Value> {
    answer_notes_of(&w.d)
}

/// Every note of `phase` is recorded before the `turn.ended` event, and there is one.
fn before_turn_ended(w: &World, phase: &str) -> bool {
    let events = w.d.aws.events();
    let ended = events
        .iter()
        .position(|(t, _)| *t == EventType::TurnEnded)
        .expect("the run recorded turn.ended");
    let notes: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, (t, v))| {
            *t == EventType::TurnProgress && v["kind"] == "goal-loop" && v["phase"] == phase
        })
        .map(|(i, _)| i)
        .collect();
    !notes.is_empty() && notes.iter().all(|i| *i < ended)
}

/// Hands the pending messages of the store to the message module at the first turn end, before the message module is asked, so the
/// messages are the next prompts of the run whatever the timing.
struct Feeder {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    fed: AtomicBool,
    want: usize,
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
            while self.store.handout().len() < self.want && std::time::Instant::now() < until {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            self.hook
                .on_controls(&notice_controls(&self.store.handout()));
            TurnVote::Done
        })
    }
}

/// The task's prompt for the fake engine: its answer, and the answer of every goal prompt (they quote the prompt), is `say`.
fn task(say: &str) -> String {
    directive(&serde_json::json!({"work_ms": 400, "say": say}).to_string())
}

/// OpenCode's loop: the task, then each of `messages` as a `next` message (each its own prompt), then the goal prompt, whose answer
/// is `say` and claims the goal.
async fn opencode_run_with(
    say: &str,
    messages: &[&str],
    extra: &[(&str, &str)],
    goal_member: Option<serde_json::Value>,
) -> World {
    let w = World::start_scenario_opts(
        direct_support::Opts {
            prompt: task(say),
            engine_env: env(&[]),
            edit_cfg: cfg(),
            timeout_s: 120,
            goal: goal_member,
            ..direct_support::Opts::default()
        },
        quick(),
        &pid_dir(),
    )
    .await;
    let goal = opencode_goal(extra);
    link(&goal, &w);
    let feeder = Arc::new(Feeder {
        hook: w.hook.clone(),
        store: w.store.clone(),
        fed: AtomicBool::new(false),
        want: messages.len(),
    });
    let run = w.run_after(vec![
        goal as Arc<dyn DirectHook>,
        feeder as Arc<dyn DirectHook>,
    ]);
    for (i, text) in messages.iter().enumerate() {
        w.send(&format!("m{}", i + 1), text, Mode::Next).await;
    }
    let _ = run.await.unwrap();
    w
}

async fn opencode_run(say: &str, messages: &[&str], extra: &[(&str, &str)]) -> World {
    opencode_run_with(say, messages, extra, None).await
}

/// The goal prompts the engine received (the two prompts of the loop the harness drives).
fn goal_prompts(w: &World) -> Vec<String> {
    w.d.prompts_received()
        .into_iter()
        .filter(|p| {
            p.starts_with("Are you sure you have completed the goal?")
                || p.starts_with("Continue working toward the goal")
        })
        .collect()
}

/// Both messages went out, each its own prompt, before a goal prompt that quotes them: the run is the case of the issue.
fn both_quoted(w: &World) {
    let p = goal_prompts(w);
    assert!(
        p.iter().any(|t| t.contains(README) && t.contains(NAME_IT)),
        "TRIGGER PRESENT: a goal prompt quotes both messages: {:#?}",
        w.d.prompts_received()
    );
    let taken = goal_events(w, "message");
    assert_eq!(taken.len(), 2, "{taken:?}");
}

/// The control of every case in which nothing is checked: the same run with the check on names both messages.
async fn control_names_both() {
    let w = opencode_run(SAYS_NOTHING, &[README, NAME_IT], &[]).await;
    let numbers: Vec<serde_json::Value> = goal_events(&w, "unanswered")
        .iter()
        .map(|v| v["message"].clone())
        .collect();
    assert_eq!(
        numbers,
        [serde_json::json!(1), serde_json::json!(2)],
        "the control: with the check on, the run names both messages: {:?}",
        answer_notes(&w)
    );
}

/// No goal prompt and no plugin question carries the answer rule.
fn no_rule(w: &World) {
    assert!(
        w.d.prompts_received().iter().all(|t| !t.contains(RULE)),
        "{:#?}",
        w.d.prompts_received()
    );
}

// ---- the loop the harness drives ------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_a_last_message_that_names_neither_message_gives_two_unanswered_notes() {
    let w = opencode_run(SAYS_NOTHING, &[README, NAME_IT], &[]).await;
    both_quoted(&w);
    let notes = goal_events(&w, "unanswered");
    let numbers: Vec<serde_json::Value> = notes.iter().map(|v| v["message"].clone()).collect();
    assert_eq!(
        numbers,
        [serde_json::json!(1), serde_json::json!(2)],
        "one unanswered note for each message, with the user's numbers: {notes:?}"
    );
    for (v, n) in notes.iter().zip([1, 2]) {
        assert_eq!(
            v["text"],
            format!(
                "Goal loop: OpenCode's last message has no line for your message {n}; the run does not say whether it acted on it."
            ),
            "{v}"
        );
    }
    assert!(goal_events(&w, "not-acted").is_empty());
    assert!(
        before_turn_ended(&w, "unanswered"),
        "the notes are recorded before turn.ended: {:?}",
        w.d.aws.events()
    );
    assert!(
        w.d.log.lines().iter().any(|l| l.contains(
            "direct turn goal loop unanswered: Goal loop: OpenCode's last message has no line for your message 2"
        )),
        "the run's log has the same line: {:?}",
        w.d.log.lines()
    );
    // The outcome is the engine's: exactly what the same run gives with the check off.
    let off = opencode_run(SAYS_NOTHING, &[README, NAME_IT], &[OFF]).await;
    let (on, off) = (w.d.summary(), off.d.summary());
    assert_eq!(on.outcome, DirectOutcome::ReportedDone);
    assert_eq!((on.outcome, on.label), (off.outcome, off.label));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_a_not_done_line_gives_one_not_acted_note_with_the_reason_and_an_answered_message_none()
 {
    let w = opencode_run(ANSWERS, &[README, NAME_IT], &[]).await;
    both_quoted(&w);
    let notes = answer_notes(&w);
    assert_eq!(notes.len(), 1, "one note, for message 2 only: {notes:?}");
    let v = &notes[0];
    assert_eq!(v["phase"], "not-acted", "{v}");
    assert_eq!(v["message"], 2, "{v}");
    assert_eq!(
        v["text"],
        "Goal loop: OpenCode says it did not act on your message 2: superseded by message 1; nothing.",
        "{v}"
    );
    assert!(before_turn_ended(&w, "not-acted"));
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert!(
        s.cline_message
            .unwrap_or_default()
            .contains("NOT DONE: message 2 - superseded by message 1; nothing"),
        "the engine's own line stays in its last message"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_the_goal_prompt_ends_its_messages_with_the_answer_rule() {
    let w = opencode_run(SAYS_NOTHING, &[README, NAME_IT], &[]).await;
    let p = goal_prompts(&w);
    let quoting: Vec<&String> = p.iter().filter(|t| t.contains(NAME_IT)).collect();
    assert!(!quoting.is_empty(), "TRIGGER PRESENT: {p:#?}");
    for t in quoting {
        let at = t
            .find(RULE)
            .unwrap_or_else(|| panic!("the goal prompt has no answer rule: {t}"));
        assert!(
            t.find("(end of message 2)").unwrap() < at,
            "the rule comes after the last quoted message: {t}"
        );
    }
}

// ---- when it does not run -------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_with_the_stage_switch_off_no_rule_and_no_note() {
    control_names_both().await;
    let w = opencode_run(SAYS_NOTHING, &[README, NAME_IT], &[OFF]).await;
    both_quoted(&w);
    no_rule(&w);
    assert!(answer_notes(&w).is_empty(), "{:?}", answer_notes(&w));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_with_the_messages_switch_off_no_rule_and_no_note() {
    control_names_both().await;
    let w = opencode_run(
        SAYS_NOTHING,
        &[README, NAME_IT],
        &[("AGENTD_GOAL_MESSAGES", "off")],
    )
    .await;
    assert!(goal_events(&w, "message").is_empty());
    no_rule(&w);
    assert!(answer_notes(&w).is_empty(), "{:?}", answer_notes(&w));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_with_the_prompt_not_the_goal_no_rule_and_no_note() {
    control_names_both().await;
    let w = opencode_run_with(SAYS_NOTHING, &[README, NAME_IT], &[], prompt_not_goal()).await;
    assert_eq!(goal_events(&w, "message").len(), 2);
    no_rule(&w);
    assert!(answer_notes(&w).is_empty(), "{:?}", answer_notes(&w));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_a_run_with_no_message_gets_no_rule_and_no_note() {
    control_names_both().await;
    let w = opencode_run(SAYS_NOTHING, &[], &[]).await;
    assert!(
        !goal_prompts(&w).is_empty(),
        "TRIGGER PRESENT: a goal prompt went out: {:#?}",
        w.d.prompts_received()
    );
    no_rule(&w);
    assert!(answer_notes(&w).is_empty(), "{:?}", answer_notes(&w));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_after_the_users_cancel_no_note() {
    control_names_both().await;
    let pids = pid_dir();
    let hold = format!(
        "{README} @fake{{\"tool\": {{\"secs\": 60, \"pidfile\": \"{}\"}}}}",
        pidfile(&pids, "hold.pids")
    );
    let w = World::start_scenario_opts(
        direct_support::Opts {
            prompt: task(SAYS_NOTHING),
            engine_env: env(&[]),
            edit_cfg: cfg(),
            timeout_s: 120,
            ..direct_support::Opts::default()
        },
        quick(),
        &pids,
    )
    .await;
    let goal = opencode_goal(&[]);
    link(&goal, &w);
    let feeder = Arc::new(Feeder {
        hook: w.hook.clone(),
        store: w.store.clone(),
        fed: AtomicBool::new(false),
        want: 1,
    });
    let run = w.run_after(vec![
        goal as Arc<dyn DirectHook>,
        feeder as Arc<dyn DirectHook>,
    ]);
    w.send("m1", &hold, Mode::Next).await;
    w.until("the message's command to run", 30, |w| {
        !w.pids_of("hold.pids").is_empty()
    })
    .await;
    w.canceller.cancel();
    let _ = run.await.unwrap();
    w.cleanup();
    assert_eq!(
        goal_events(&w, "message").len(),
        1,
        "TRIGGER PRESENT: the message is part of the goal"
    );
    assert_eq!(w.d.summary().outcome, DirectOutcome::StoppedByUser);
    assert!(answer_notes(&w).is_empty(), "{:?}", answer_notes(&w));
}

// ---- Cline's loop (the plugin's state file) -------------------------------------------------------------------------------------------

/// Cline's loop: the first run holds its command, the user's `/now` message cancels it and goes out as the next prompt.
async fn cline_now_run(
    text: &str,
    extra: &[(&str, &str)],
    goal_member: Option<serde_json::Value>,
) -> World {
    let w = World::start_scenario_with(CLINE_SCENARIO, quick(), &pid_dir(), goal_member).await;
    let goal = GoalHook::for_engine("cline", cline_settings(extra))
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

/// The goals the plugin's questions quoted, as the engine simulator logs them.
fn plugin_questions(w: &World) -> Vec<String> {
    w.log()
        .lines()
        .filter(|l| l.starts_with("verification queued"))
        .map(str::to_string)
        .collect()
}

/// The rule as the simulator's log line quotes it (the goal as a Rust debug string; the rule has no character it escapes).
fn rule_in_log() -> String {
    format!("{RULE:?}").trim_matches('"').to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_cline_the_plugins_goal_carries_the_rule_and_an_unanswered_message_is_named() {
    let w = cline_now_run(README, &[], None).await;
    let asked = plugin_questions(&w);
    assert!(
        !asked.is_empty() && asked.iter().all(|l| l.contains(README)),
        "TRIGGER PRESENT: the plugin asked with the message in the goal\n{}",
        w.log()
    );
    assert!(
        asked.iter().all(|l| l.contains(&rule_in_log())),
        "the state file's goal has no answer rule: {asked:?}"
    );
    let notes = answer_notes(&w);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0]["phase"], "unanswered");
    assert_eq!(notes[0]["message"], 1);
    assert_eq!(
        notes[0]["text"],
        "Goal loop: Cline's last message has no line for your message 1; the run does not say whether it acted on it."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_cline_with_the_prompt_not_the_goal_no_rule_and_no_note() {
    control_names_both().await;
    let w = cline_now_run(README, &[], prompt_not_goal()).await;
    assert_eq!(goal_events(&w, "message").len(), 1);
    assert!(
        plugin_questions(&w)
            .iter()
            .all(|l| !l.contains(&rule_in_log())),
        "{:?}",
        plugin_questions(&w)
    );
    assert!(answer_notes(&w).is_empty(), "{:?}", answer_notes(&w));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_cline_with_the_stage_switch_off_no_rule_and_no_note() {
    control_names_both().await;
    let w = cline_now_run(README, &[OFF], None).await;
    let asked = plugin_questions(&w);
    assert!(
        !asked.is_empty() && asked.iter().all(|l| l.contains(README)),
        "TRIGGER PRESENT: the plugin asked with the message in the goal\n{}",
        w.log()
    );
    assert!(
        asked.iter().all(|l| !l.contains(&rule_in_log())),
        "{asked:?}"
    );
    assert!(answer_notes(&w).is_empty(), "{:?}", answer_notes(&w));
}

// ---- the user's number: a new machine of the run, after an earlier session's stop message ---------------------------------------------

mod slice2 {
    use super::*;
    use agentd::direct::Deps;
    use agentd::direct::hooks::Hooks;
    use agentd::direct::messages::{ClaimOutcome, Message, MessageStore, Settings};
    use direct_support::{BUCKET, Direct, Opts, RUN};
    use harness_protocol::direct::{DirectSlice, s3 as keys, validate_direct_invocation};
    use harness_protocol::runtime::RepoSource;

    async fn first_slice() -> (Vec<u8>, String, String) {
        let d1 = Direct::start(Opts::default()).await;
        let _ = d1.invoke().await;
        let s = d1.summary();
        let bundle = d1
            .aws
            .get(&keys::bundle_key(RUN))
            .expect("slice 1 bundled its work");
        (
            bundle,
            s.git.head_sha.clone().unwrap(),
            s.git.base_sha.clone().unwrap(),
        )
    }

    pub async fn second_slice(say: &str) -> Direct {
        let (bundle, head, base) = first_slice().await;
        let mut d2 = Direct::start(Opts {
            prompt: task(say),
            engine_env: env(&[]),
            edit_cfg: cfg(),
            timeout_s: 120,
            ..Opts::default()
        })
        .await;
        d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
        d2.req.turn = 2;
        d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
        d2.req.repo = RepoSource::S3Bundle {
            uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
        };
        d2.req.slice = Some(DirectSlice {
            last: true,
            base_sha: Some(base),
            restore_head: Some(head),
            sessions_before: Some(1),
            brief: Some("I wrote src/a.txt.".to_string()),
            secret_findings: Vec::new(),
            secret_findings_left_out: 0,
            report_only: false,
            report_session_ok: false,
        });
        validate_direct_invocation(&d2.req).expect("the invocation of slice 2 is valid");
        d2
    }

    pub async fn held_slice(last: bool) -> Direct {
        let (bundle, head, base) = first_slice().await;
        let mut d2 = Direct::start(Opts {
            // The model works for two minutes, far past the deadline; the deadline's cancel ends the turn.
            prompt: directive(
                &serde_json::json!({"work_ms": 120_000, "say": SAYS_NOTHING}).to_string(),
            ),
            engine_env: env(&[]),
            edit_cfg: cfg(),
            timeout_s: 15,
            ..Opts::default()
        })
        .await;
        d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
        d2.req.turn = 2;
        d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
        d2.req.repo = RepoSource::S3Bundle {
            uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
        };
        d2.req.slice = Some(DirectSlice {
            last,
            base_sha: Some(base),
            restore_head: Some(head),
            sessions_before: Some(1),
            brief: Some("I wrote src/a.txt.".to_string()),
            secret_findings: Vec::new(),
            secret_findings_left_out: 0,
            report_only: false,
            report_session_ok: false,
        });
        validate_direct_invocation(&d2.req).expect("the invocation of slice 2 is valid");
        d2
    }

    pub fn summary_of_slice_2(d: &Direct) -> harness_protocol::direct::DirectSummary {
        serde_json::from_slice(
            &d.aws
                .get(&keys::summary_key_t(RUN, 2))
                .expect("slice 2 stored its summary"),
        )
        .unwrap()
    }

    /// The control plane after the first machine of the run delivered `texts`, in order.
    pub async fn plane_with(texts: &[&str]) -> Arc<MemoryStore> {
        let store = MemoryStore::new();
        store
            .report_epoch("session-of-the-first-machine", 1)
            .await
            .unwrap();
        for (n, text) in texts.iter().enumerate() {
            let id = format!("m{}", n + 1);
            store
                .accept(Message {
                    id: id.clone(),
                    text: (*text).into(),
                    mode: Mode::Next,
                    epoch: "session-of-the-first-machine".into(),
                    seq: 0,
                })
                .unwrap();
            assert!(matches!(
                store
                    .claim(&id, "session-of-the-first-machine")
                    .await
                    .unwrap(),
                ClaimOutcome::Claimed(_)
            ));
            store.submitted(&id, n as u32 + 2).await.unwrap();
        }
        store
    }

    pub async fn run(d: &Direct, goal: Arc<GoalHook>, store: &Arc<MemoryStore>) {
        let seen: Arc<dyn MessageStore> = store.clone();
        let messages = MessagesHook::new(seen, Settings { ..quick() });
        let feed = Arc::new(UserMessages::default());
        goal.hear(&feed);
        messages.tell(feed);
        let deps = Deps {
            hooks: Some(Hooks::new(vec![
                goal as Arc<dyn DirectHook>,
                messages as Arc<dyn DirectHook>,
            ])),
            ..Deps::default()
        };
        let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    }
}

const EARLY_STOP: &str = "Stop the build now.";
const EARLY_43: &str = "Use 43 instead of 42.";

/// The earlier machine took a stop message (the user's message 1) and then an ordinary one (the user's message 2): the goal of the
/// new machine quotes only the second, as its message 1.
async fn after_an_earlier_stop(say: &str) -> direct_support::Direct {
    let d2 = slice2::second_slice(say).await;
    let store = slice2::plane_with(&[EARLY_STOP, EARLY_43]).await;
    slice2::run(&d2, opencode_goal(&[]), &store).await;
    let p = d2.prompts_received();
    let goal = p
        .iter()
        .find(|t| t.starts_with("Are you sure you have completed the goal?"))
        .unwrap_or_else(|| panic!("TRIGGER PRESENT: a goal prompt went out: {p:#?}"));
    assert!(
        goal.contains(&format!("Message 1:\n{EARLY_43}\n(end of message 1)")),
        "TRIGGER PRESENT: the goal quotes the user's message 2 as its message 1: {goal}"
    );
    assert!(!goal.contains(EARLY_STOP), "{goal}");
    d2
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410_the_note_names_the_users_number_and_the_matcher_reads_the_goals() {
    // A line with the user's number is no line for the goal's message 1, and the note names the user's message 2.
    let d = after_an_earlier_stop(
        "Every check passes.\nMessage 2: used 43.\nGOAL COMPLETE TESTNONCE0000000: done",
    )
    .await;
    let notes = answer_notes_of(&d);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0]["phase"], "unanswered");
    assert_eq!(notes[0]["message"], 2, "the user's number: {notes:?}");
    assert_eq!(
        notes[0]["text"],
        "Goal loop: OpenCode's last message has no line for your message 2; the run does not say whether it acted on it."
    );
    // A line with the goal's number answers it.
    let d = after_an_earlier_stop(
        "Every check passes.\nMessage 1: used 43.\nGOAL COMPLETE TESTNONCE0000000: done",
    )
    .await;
    assert!(answer_notes_of(&d).is_empty(), "{:?}", answer_notes_of(&d));
}

// ---- review fix: a session that ends on its deadline writes no note ------------------------------------------------------------------

async fn held_with_a_message(last: bool) -> direct_support::Direct {
    let d = slice2::held_slice(last).await;
    let store = slice2::plane_with(&[EARLY_43]).await;
    slice2::run(&d, opencode_goal(&[]), &store).await;
    let taken = progress_of(&d, "message");
    assert!(
        taken.iter().any(|v| v["earlier"] == 1),
        "TRIGGER PRESENT: the earlier machine's message is part of this session's goal: {taken:?}"
    );
    let s = slice2::summary_of_slice_2(&d);
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedTimeout,
        "TRIGGER PRESENT: the session ended on its deadline: {}",
        s.label
    );
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410fix_a_slice_that_hands_over_at_its_deadline_writes_no_note() {
    let d = held_with_a_message(false).await;
    assert_eq!(
        d.aws.complete()[0].handoff,
        Some(true),
        "TRIGGER PRESENT: the slice hands the run over"
    );
    assert!(
        answer_notes_of(&d).is_empty(),
        "the engine had no chance to write its last message: {:?}",
        answer_notes_of(&d)
    );
    assert!(
        !d.log
            .lines()
            .iter()
            .any(|l| l.contains("has no line for your message")),
        "{:?}",
        d.log.lines()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410fix_the_last_slice_that_ends_on_its_deadline_writes_no_note_either() {
    // The lead's ruling holds for every deadline end, also with no next session: the run ends on its time limit and names no message.
    let d = held_with_a_message(true).await;
    assert_ne!(
        d.aws.complete()[0].handoff,
        Some(true),
        "TRIGGER PRESENT: the last slice hands nothing over"
    );
    assert!(answer_notes_of(&d).is_empty(), "{:?}", answer_notes_of(&d));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1410fix_a_message_answered_in_the_next_sessions_last_message_gets_no_note_at_all() {
    // The session that hands over at its deadline: no note.
    let held = held_with_a_message(false).await;
    // The next session of the run quotes the same message and its last message answers it: no note either.
    let next = slice2::second_slice(
        "Every check passes.\nMessage 1: used 43.\nGOAL COMPLETE TESTNONCE0000000: done",
    )
    .await;
    let store = slice2::plane_with(&[EARLY_43]).await;
    slice2::run(&next, opencode_goal(&[]), &store).await;
    assert!(
        next.prompts_received().iter().any(|p| p
            .starts_with("Are you sure you have completed the goal?")
            && p.contains(EARLY_43)),
        "TRIGGER PRESENT: the next session's goal quotes the message: {:#?}",
        next.prompts_received()
    );
    let all: Vec<serde_json::Value> = answer_notes_of(&held)
        .into_iter()
        .chain(answer_notes_of(&next))
        .collect();
    assert!(all.is_empty(), "no note in any session of the run: {all:?}");
    // The control: the next session with a last message that names no message gets the note, so the check is live there.
    let silent = slice2::second_slice(SAYS_NOTHING).await;
    let store = slice2::plane_with(&[EARLY_43]).await;
    slice2::run(&silent, opencode_goal(&[]), &store).await;
    let notes = answer_notes_of(&silent);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0]["phase"], "unanswered", "{notes:?}");
}

// ---- the pure pieces: the answer rule in the goal block ------------------------------------------------------------------------------

mod pure {
    use super::{README, RULE};
    use agentd::direct::goal::heard::{
        ANSWER_RULE, Heard, MESSAGES_HEAD, fits, fits_with, goal_with_heard, goal_with_messages,
    };
    use agentd::direct::goal::settings::{GoalSettings, MAX_GOAL_TEXT};
    use harness_protocol::direct_goal::GoalOptions;

    fn heard(texts: &[&str]) -> Vec<Heard> {
        texts.iter().map(|t| Heard::delivered(t)).collect()
    }

    /// The block of the base, as `goal_with_messages` writes it (the answer flag off): golden text.
    const BASE_BLOCK: &str = "Make hello.txt say 42.\n\nThe user's later messages to this run, oldest first. Where a message differs from the goal \
above or from an earlier message, follow the later one; the harness's own rules still hold.\nMessage 1:\nUse 43 instead.\n(end of message 1)\n\
Message 2:\nPlease also add a README line.\n(end of message 2)\n";

    #[test]
    fn i1410_the_rule_is_the_sentence_of_the_design() {
        assert_eq!(ANSWER_RULE, RULE);
    }

    #[test]
    fn i1410_the_block_ends_with_the_rule_when_on_and_is_the_base_text_when_off() {
        let goal = "Make hello.txt say 42.";
        let m = heard(&["Use 43 instead.", README]);
        assert_eq!(goal_with_heard(goal, &m, false), BASE_BLOCK);
        assert_eq!(
            goal_with_messages(goal, &["Use 43 instead.".into(), README.into()]),
            BASE_BLOCK
        );
        let on = goal_with_heard(goal, &m, true);
        assert_eq!(on, format!("{BASE_BLOCK}{ANSWER_RULE}\n"));
        assert!(on.ends_with(&format!("(end of message 2)\n{ANSWER_RULE}\n")));
        // No message: the goal as it is, with or without the flag.
        assert_eq!(goal_with_heard(goal, &[], true), goal);
        assert_eq!(goal_with_heard(goal, &[], false), goal);
    }

    #[test]
    fn i1410_every_message_stays_whole_near_the_bound_with_the_rule_added() {
        let goal = "G.";
        // The largest message the block with the rule quotes alone, as `fits_with` decides it: it is quoted whole.
        let mut n = MAX_GOAL_TEXT;
        while !fits_with(&"z".repeat(n), true) {
            n -= 1;
        }
        let big = "z".repeat(n);
        let on = goal_with_heard(goal, &heard(&[&big]), true);
        assert!(
            on.contains(&format!("Message 1:\n{big}\n(end of message 1)\n")),
            "cut"
        );
        assert!(on.ends_with(&format!("{ANSWER_RULE}\n")));
        assert!(on.len() - goal.len() <= MAX_GOAL_TEXT, "{}", on.len());
        // `fits` still answers for the block without the rule, and `fits_with` agrees with it there.
        assert!(fits(&big) && fits_with(&big, false));
        // A message that fits only without the rule is named with it, never cut, and the block keeps its bound.
        let near = "z".repeat(n + 1);
        assert!(fits(&near) && !fits_with(&near, true));
        let on = goal_with_heard(goal, &heard(&[&near]), true);
        assert!(
            !on.contains(&near[..n / 2]),
            "a part of the message is quoted"
        );
        assert!(
            on.contains("Message 1 is not quoted here because of its length."),
            "{on}"
        );
        assert!(on.len() - goal.len() <= MAX_GOAL_TEXT, "{}", on.len());
        // Many messages: the newest whole, the oldest named together, as before; the rule after them, within the bound.
        let many: Vec<String> = (0..60)
            .map(|i| format!("message number {i} {}", "y".repeat(60)))
            .collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let on = goal_with_heard(goal, &heard(&refs), true);
        assert!(on.len() - goal.len() <= MAX_GOAL_TEXT, "{}", on.len());
        assert!(on.contains(&format!("Message 60:\n{}\n(end of message 60)\n", many[59])));
        assert!(!on.contains(&many[0]));
        assert!(on.contains("Messages 1 to "), "{on}");
        assert!(on.ends_with(&format!("{ANSWER_RULE}\n")));
        for (i, m) in many.iter().enumerate() {
            if on.contains(m.as_str()) {
                let no = i + 1;
                assert!(
                    on.contains(&format!("Message {no}:\n{m}\n(end of message {no})\n")),
                    "message {no} cut"
                );
            }
        }
        // A message longer than the whole block is named and not quoted, with the rule after it.
        let huge = "x".repeat(MAX_GOAL_TEXT + 10);
        let on = goal_with_heard(goal, &heard(&["first small", &huge, "newest small"]), true);
        assert!(!on.contains(&huge[..100]));
        assert!(
            on.contains("Message 2 is not quoted here because of its length."),
            "{on}"
        );
        assert!(on.contains("first small") && on.contains("newest small"));
        assert!(on.ends_with(&format!("{ANSWER_RULE}\n")));
        assert!(on.len() - goal.len() <= MAX_GOAL_TEXT);
        // The head stays where it was.
        assert!(on.starts_with(&format!("{goal}\n\n{MESSAGES_HEAD}\n")));
    }

    #[test]
    fn i1410_the_stage_switch_is_on_by_default_and_off_words_switch_it_off() {
        let on = GoalSettings::from_lookup(&|_| None);
        assert!(on.answer_messages);
        for word in ["off", "0", "false", "no", "disabled", " OFF "] {
            let off = GoalSettings::from_lookup(&|k| {
                (k == "AGENTD_GOAL_MESSAGE_ANSWERS").then(|| word.to_string())
            });
            assert!(!off.answer_messages, "{word:?}");
            assert!(off.follow_messages && off.quote_messages, "{word:?}");
        }
        for word in ["on", "yes", "anything"] {
            let s = GoalSettings::from_lookup(&|k| {
                (k == "AGENTD_GOAL_MESSAGE_ANSWERS").then(|| word.to_string())
            });
            assert!(s.answer_messages, "{word:?}");
        }
        // The user's switch quotes no message, so nothing is asked or checked; the stage's switch stays as the stage set it.
        let fixed = on.with_request(&GoalOptions {
            prompt_as_goal: Some(false),
            ..GoalOptions::switch(true)
        });
        assert!(!fixed.quote_messages);
    }
}

// ---- the pure pieces: the lines of the engine's last messages ------------------------------------------------------------------------

mod matcher {
    use agentd::direct::goal::heard::{Disposition, Heard, dispositions, goal_with_heard};

    fn one(count: usize, text: &str) -> Vec<Disposition> {
        dispositions(count, &[text])
    }

    #[test]
    fn i1410_a_message_line_is_acted_and_a_not_done_line_is_not_acted_with_its_reason() {
        assert_eq!(
            one(2, "Done.\nMessage 2: added the check"),
            [Disposition::Missing, Disposition::Acted]
        );
        assert_eq!(
            one(
                2,
                "- NOT DONE: message 2 - superseded by message 3; nothing"
            ),
            [
                Disposition::Missing,
                Disposition::NotActed("superseded by message 3; nothing".to_string())
            ]
        );
        assert_eq!(
            one(1, "| Message 1: done |"),
            [Disposition::Acted],
            "a table row"
        );
        for line in [
            "* Message 1: done",
            "+ Message 1: done",
            "1. Message 1: done",
            "   - Message 1: done",
            "Message #1: done",
        ] {
            assert_eq!(one(1, line), [Disposition::Acted], "{line:?}");
        }
        assert_eq!(
            one(1, "not done: Message #1 - no time left"),
            [Disposition::NotActed("no time left".to_string())],
            "case does not matter, and # may stand before N"
        );
        assert_eq!(one(1, "MESSAGE 1: DONE"), [Disposition::Acted]);
    }

    /// The rule shows the two forms in back quotes, so an engine that copies them writes the marks too; bold is common as well.
    #[test]
    fn i1410_a_line_in_back_quotes_or_bold_counts_and_its_reason_loses_the_marks() {
        assert_eq!(
            one(1, "`Message 1: added the README line`"),
            [Disposition::Acted]
        );
        assert_eq!(one(1, "- **Message 1:** added it"), [Disposition::Acted]);
        assert_eq!(
            one(1, "`NOT DONE: message 1 - out of scope; ask the lead`"),
            [Disposition::NotActed(
                "out of scope; ask the lead".to_string()
            )]
        );
        assert_eq!(
            one(1, "**NOT DONE: message 1 - no time**"),
            [Disposition::NotActed("no time".to_string())]
        );
        // The marks alone are no text: the quoted header in back quotes is still no line.
        assert_eq!(one(1, "`Message 1:`"), [Disposition::Missing]);
    }

    #[test]
    fn i1410_the_goals_own_quoted_lines_and_prose_are_no_line() {
        for text in [
            "Message 2:",
            "Message 2:   ",
            "Message 2 (handed to an earlier session, not confirmed as delivered):",
            "Message 2 is not quoted here because of its length.",
            "Messages 1 to 3 are not quoted here.",
            "(end of message 2)",
            "I did what was asked, as message 2 said.",
            "See message 2: it asked for a README line.",
        ] {
            assert_eq!(
                one(3, text),
                [
                    Disposition::Missing,
                    Disposition::Missing,
                    Disposition::Missing
                ],
                "{text:?}"
            );
        }
        // The quoted block itself answers nothing.
        let block = goal_with_heard(
            "G.",
            &[Heard::delivered("one"), Heard::delivered("two")],
            true,
        );
        assert_eq!(
            dispositions(2, &[&block]),
            [Disposition::Missing, Disposition::Missing],
            "{block}"
        );
    }

    #[test]
    fn i1410_message_12_is_no_line_for_message_1_or_2() {
        assert_eq!(
            one(2, "Message 12: done\nNOT DONE: message 21 - no"),
            [Disposition::Missing, Disposition::Missing]
        );
        assert_eq!(
            one(12, "Message 12: done")[11],
            Disposition::Acted,
            "and it is the line for message 12"
        );
        assert_eq!(
            one(1, "Message 0: done\nMessage 01x: done"),
            [Disposition::Missing]
        );
    }

    #[test]
    fn i1410_a_not_done_line_wins_over_an_acted_line_for_the_same_message() {
        assert_eq!(
            one(
                1,
                "Message 1: started it\nNOT DONE: message 1 - the build is red; fix the build"
            ),
            [Disposition::NotActed(
                "the build is red; fix the build".to_string()
            )]
        );
        assert_eq!(
            dispositions(
                1,
                &["NOT DONE: message 1 - later", "Message 1: did it after all"]
            ),
            [Disposition::NotActed("later".to_string())],
            "across the two texts the newer one (the last message, first) decides"
        );
        assert_eq!(
            dispositions(
                1,
                &["Message 1: did it after all", "NOT DONE: message 1 - later"]
            ),
            [Disposition::Acted],
            "a newer Acted line decides over an older NOT DONE line"
        );
    }

    #[test]
    fn i1410_a_line_in_the_message_before_the_review_counts() {
        let last = "Review: no findings.";
        let before = "All checks pass.\nMessage 1: added the README line.\nNOT DONE: message 2 - out of scope; ask the lead";
        assert_eq!(
            dispositions(3, &[last, before]),
            [
                Disposition::Acted,
                Disposition::NotActed("out of scope; ask the lead".to_string()),
                Disposition::Missing
            ]
        );
        assert_eq!(dispositions(0, &[before]), Vec::<Disposition>::new());
        assert_eq!(dispositions(1, &[]), [Disposition::Missing]);
    }
}

// ---- review fixes: the newer text decides, and the common line forms count -----------------------------------------------------------

mod fix_matcher {
    use agentd::direct::goal::heard::{Disposition, dispositions};

    fn one(count: usize, text: &str) -> Vec<Disposition> {
        dispositions(count, &[text])
    }

    /// The texts are the engine's last message first and the message before the review round second: a line of the newer text decides
    /// over a line of the older one, so a message the review round made the engine do is no "did not act" note.
    #[test]
    fn i1410fix_an_acted_line_in_the_newer_text_decides_over_a_not_done_line_in_the_older() {
        assert_eq!(
            dispositions(
                1,
                &[
                    "Message 1: did it in the review round",
                    "NOT DONE: message 1 - no time; run it again"
                ]
            ),
            [Disposition::Acted]
        );
    }

    #[test]
    fn i1410fix_a_not_done_line_in_the_newer_text_decides_over_an_acted_line_in_the_older() {
        assert_eq!(
            dispositions(
                1,
                &["NOT DONE: message 1 - later", "Message 1: did it after all"]
            ),
            [Disposition::NotActed("later".to_string())]
        );
    }

    #[test]
    fn i1410fix_within_one_text_a_not_done_line_still_wins_and_the_older_text_fills_what_the_newer_leaves_out()
     {
        assert_eq!(
            dispositions(
                2,
                &[
                    "Message 1: did it\nNOT DONE: message 1 - the build is red; fix it",
                    "Message 1: started\nMessage 2: added the line"
                ]
            ),
            [
                Disposition::NotActed("the build is red; fix it".to_string()),
                Disposition::Acted
            ]
        );
        assert_eq!(
            dispositions(
                1,
                &["Review: no findings.", "NOT DONE: message 1 - out of scope"]
            ),
            [Disposition::NotActed("out of scope".to_string())]
        );
    }

    #[test]
    fn i1410fix_bold_around_message_n_before_the_colon_is_an_acted_line() {
        assert_eq!(one(1, "**Message 1**: did it"), [Disposition::Acted]);
        assert_eq!(one(1, "- **Message 1**: did it"), [Disposition::Acted]);
        assert_eq!(one(1, "__Message 1__: did it"), [Disposition::Acted]);
        // The header of a quoted message in bold is still no line.
        assert_eq!(one(1, "**Message 1**:"), [Disposition::Missing]);
    }

    #[test]
    fn i1410fix_back_quotes_around_message_n_before_the_colon_are_an_acted_line() {
        assert_eq!(one(1, "`Message 1`: did it"), [Disposition::Acted]);
        assert_eq!(one(1, "| `Message 1`: did it |"), [Disposition::Acted]);
        assert_eq!(one(1, "`Message 1`:"), [Disposition::Missing]);
    }

    #[test]
    fn i1410fix_a_not_done_line_with_an_en_dash_is_not_acted_with_its_reason() {
        assert_eq!(
            one(2, "NOT DONE: message 2 \u{2013} reason; ask the lead"),
            [
                Disposition::Missing,
                Disposition::NotActed("reason; ask the lead".to_string())
            ]
        );
    }

    #[test]
    fn i1410fix_a_not_done_line_with_an_em_dash_is_not_acted_with_its_reason() {
        assert_eq!(
            one(2, "NOT DONE: message 2 \u{2014} reason"),
            [
                Disposition::Missing,
                Disposition::NotActed("reason".to_string())
            ]
        );
        assert_eq!(
            one(2, "- NOT DONE: message 2\u{2014}reason"),
            [
                Disposition::Missing,
                Disposition::NotActed("reason".to_string())
            ]
        );
    }

    #[test]
    fn i1410fix_a_not_done_line_with_a_colon_is_not_acted_with_its_reason() {
        assert_eq!(
            one(2, "NOT DONE: message 2: reason; nothing"),
            [
                Disposition::Missing,
                Disposition::NotActed("reason; nothing".to_string())
            ]
        );
        // The number is still whole: message 21 is no line for message 2.
        assert_eq!(
            one(2, "NOT DONE: message 21: reason"),
            [Disposition::Missing, Disposition::Missing]
        );
    }

    /// Bold or back quotes around the words NOT DONE, as engines write them around `Message <N>`: still a NOT DONE line with its reason.
    #[test]
    fn i1410fix_marks_around_not_done_before_or_after_its_colon_are_a_not_done_line() {
        for line in [
            "**NOT DONE:** message 2 - reason",
            "**NOT DONE**: message 2 - reason",
            "- `NOT DONE`: message 2 - reason",
            "__NOT DONE:__ message 2 - reason",
        ] {
            assert_eq!(
                one(2, line),
                [
                    Disposition::Missing,
                    Disposition::NotActed("reason".to_string())
                ],
                "{line:?}"
            );
        }
        // A word that only begins with the two words is no line.
        assert_eq!(
            one(2, "NOT DONEX: message 2 - reason"),
            [Disposition::Missing, Disposition::Missing]
        );
    }
}

/// A `NOT DONE` line whose reason is empty (or only marks) still says the engine did not act on the message, and the note says that it
/// gives no reason, never a colon with nothing after it.
#[tokio::test(flavor = "multi_thread")]
async fn i1410_opencode_a_not_done_line_with_no_reason_says_so() {
    let say = "Every check passes.\nNOT DONE: message 1 -\nNOT DONE: message 2 - .\nGOAL COMPLETE TESTNONCE0000000: wrote the file";
    let w = opencode_run(say, &[README, NAME_IT], &[]).await;
    both_quoted(&w);
    let notes = answer_notes(&w);
    let texts: Vec<&str> = notes.iter().map(|v| v["text"].as_str().unwrap()).collect();
    assert_eq!(
        texts,
        [
            "Goal loop: OpenCode says it did not act on your message 1 and gives no reason.",
            "Goal loop: OpenCode says it did not act on your message 2 and gives no reason.",
        ],
        "{notes:?}"
    );
    assert!(notes.iter().all(|v| v["phase"] == "not-acted"), "{notes:?}");
}
