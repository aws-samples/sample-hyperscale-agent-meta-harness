//! The review of issue 1439 (the lead's rulings 1 and 3):
//!
//! * ruling 1: a continue that follows a round that ended aborted is the prompt of the open checks of the goal card ([`abort_checks_prompt`],
//!   the numbered checks as the prompt of `Decision::Checks` quotes them, read through `read_source` and held to `MAX_GOAL_TEXT`); each new
//!   aborted round gets them again, spaced by the quiet time the machine already has. Such a prompt counts toward no stop only when a round
//!   ended since the previous prompt of the loop: a continue that starts no round is counted as on the base, so a loop whose prompts start no
//!   round reaches the checks of the card and never sends plain continues for ever. A task with no numbered checks of a goal card keeps the
//!   plain continue (there are no open checks to quote).
//! * ruling 3: a cause of an aborted round that the spacing of round events held back is written when the run ends (a done claim, a brake, the
//!   user's cancel, the deadline), in one last round event with no spacing: the vote of a done claim or a brake writes it before its own
//!   event, and the module's shutdown, reached at every end of a run, writes what is left.
//!
//! The machine tests are pure and move time by hand; the whole-agent tests run the real goal module in the real driver against the fake ACP
//! engine (`i1439_abort_after_card`, `i1439_cause_at_the_end`), each ending on the engine's own done claim.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::machine::{Decision, Fp, Limits, Machine, Obs};
use agentd::direct::goal::rounds::RoundEnd;
use agentd::direct::goal::settings::{GoalSettings, MAX_GOAL_TEXT};
use agentd::direct::goal::{GoalHook, KICK_PROMPT, abort_checks_prompt};
use agentd::direct::hooks::{DirectHook, Hooks};
use common::plugin_folder;
use direct_support::{Direct, Opts};
use harness_protocol::direct::DirectOutcome;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CARD_PATH: &str = ".ham/lifecycle/GOAL.md";

const CARD: &str = "# Goal card\n\nSPECIFIC: add percent_change.\nMEASURABLE: the goal is met when every check passes.\n1. `python -m pytest -q` -> exit 0\n2. `ruff check src` -> exit 0\nVERIFY: run every check last.\n";

struct Clock(Instant);

impl Clock {
    fn new() -> Self {
        Self(Instant::now())
    }
    fn at(&self, s: u64) -> Instant {
        self.0 + Duration::from_secs(s)
    }
}

fn machine(kicks_max: u32) -> Machine {
    Machine::new(Limits {
        who: "Cline",
        kicks_max,
        ..Limits::default()
    })
    .with_base(Some("t0".to_string()))
}

/// Round `n` starts and ends at second `s` with `status` and no change of the tree.
fn round(m: &mut Machine, c: &Clock, s: u64, n: u64, status: &str) {
    m.observe(c.at(s), Obs::Start { n });
    m.observe(
        c.at(s),
        Obs::End {
            end: RoundEnd {
                n,
                status: status.to_string(),
                iterations: 3,
                text: "I looked at the parser.".to_string(),
                error: None,
            },
            fp: Fp::Same,
        },
    );
}

fn scratch_repo(card: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    if let Some(text) = card {
        std::fs::create_dir_all(dir.path().join(".ham/lifecycle")).unwrap();
        std::fs::write(dir.path().join(CARD_PATH), text).unwrap();
    }
    let root = dir.path().canonicalize().unwrap();
    (dir, root)
}

// ---- ruling 1: the open checks after an aborted round ------------------------------------------------------------------------------

/// A round that ended aborted is answered, after the quiet time of an aborted round, with the open checks of the goal card; the prompt
/// quotes the card's numbered checks and holds to the bound; once it went out the next stop with no new round is a plain continue; a new
/// aborted round gets the open checks again, after the same quiet time.
#[test]
fn d1439fix_an_aborted_round_is_answered_with_the_open_checks() {
    let c = Clock::new();
    let mut m = machine(2);
    m.goal_seen(c.at(0), true);
    round(&mut m, &c, 0, 1, "aborted");
    assert_eq!(
        m.decide(c.at(1)),
        Decision::Wait,
        "the quiet time of an aborted round"
    );
    assert_eq!(m.decide(c.at(2)), Decision::Kick);
    assert!(
        m.continue_follows_abort(),
        "TRIGGER PRESENT: the stop after a round that ended aborted is answered with a plain continue, not the open checks"
    );
    m.kicked(c.at(2));
    assert!(
        !m.continue_follows_abort(),
        "the open checks went out for that round"
    );
    // the prompt starts a round that ends aborted again: the open checks again, after the same quiet time
    round(&mut m, &c, 3, 2, "aborted");
    assert!(
        m.continue_follows_abort(),
        "a new aborted round gets the open checks again"
    );
    assert_eq!(
        m.decide(c.at(4)),
        Decision::Wait,
        "spaced by the quiet time"
    );
    assert_eq!(m.decide(c.at(5)), Decision::Kick);

    let (_dir, root) = scratch_repo(Some(CARD));
    let p = abort_checks_prompt(&root, Some(CARD_PATH), true)
        .expect("TRIGGER PRESENT: no prompt of the open checks for a card with numbered checks");
    assert!(p.contains("aborted"), "{p}");
    assert!(p.contains(CARD_PATH), "{p}");
    assert!(
        p.contains("\n1. `python -m pytest -q` -> exit 0\n2. `ruff check src` -> exit 0\n"),
        "{p}"
    );
    assert!(!p.contains("SPECIFIC:"), "{p}");
    assert!(p.contains("BLOCKED:"), "{p}");
    assert!(p.contains("NOT DONE"), "{p}");
    let short = abort_checks_prompt(&root, Some(CARD_PATH), false).unwrap();
    assert!(!short.contains("NOT DONE"), "{short}");
    assert_ne!(p, KICK_PROMPT);

    // many checks: the quoted lines stay within the bound of a goal text
    let mut many = String::from("# Goal card\n\nMEASURABLE:\n");
    for n in 1..=200 {
        many.push_str(&format!(
            "{n}. `cargo test -p crate{n} --test suite{n}` -> exit 0\n"
        ));
    }
    let (_many_dir, many_root) = scratch_repo(Some(&many));
    let p = abort_checks_prompt(&many_root, Some(CARD_PATH), true).unwrap();
    let quoted: usize = p
        .lines()
        .filter(|l| l.contains("` -> exit 0"))
        .map(|l| l.len() + 1)
        .sum();
    assert!(quoted <= MAX_GOAL_TEXT, "{quoted} bytes");
    assert!(p.len() < MAX_GOAL_TEXT + 1000, "{} bytes", p.len());

    // no card, records off, no numbered line: no open checks to quote, so the plain continue stays
    let (_none, none) = scratch_repo(None);
    let (_plain, plain) = scratch_repo(Some("# Goal card\n\nSPECIFIC: nothing numbered.\n"));
    assert_eq!(abort_checks_prompt(&none, Some(CARD_PATH), true), None);
    assert_eq!(abort_checks_prompt(&none, None, true), None);
    assert_eq!(abort_checks_prompt(&plain, Some(CARD_PATH), true), None);
}

/// A continue after an aborted round that starts no round (the engine dropped the prompt, or is dead): the next continue, after the
/// quiet time, counts as on the base, so the loop reaches the checks of the card and does not send plain continues for ever.
#[test]
fn d1439fix_a_continue_with_no_round_after_an_aborted_round_is_counted() {
    let c = Clock::new();
    let mut m = machine(2);
    m.goal_seen(c.at(0), true);
    round(&mut m, &c, 0, 1, "aborted");
    assert_eq!(m.decide(c.at(2)), Decision::Kick);
    m.kicked(c.at(2));
    assert_eq!(
        m.kicks(),
        0,
        "the first prompt after the aborted round counts toward no stop"
    );
    // no round starts
    assert_eq!(
        m.decide(c.at(16)),
        Decision::Wait,
        "the quiet time after a continue"
    );
    assert_eq!(m.decide(c.at(17)), Decision::Kick);
    assert!(
        !m.continue_follows_abort(),
        "no round ended since the last prompt: a plain continue"
    );
    m.kicked(c.at(17));
    assert_eq!(
        m.kicks(),
        1,
        "TRIGGER PRESENT: a continue that started no round after an aborted round was not counted"
    );
    assert_eq!(m.decide(c.at(32)), Decision::Kick);
    m.kicked(c.at(32));
    assert_eq!(m.kicks(), 2);
    assert_eq!(
        m.decide(c.at(47)),
        Decision::Checks,
        "past the continues the stage allows: the checks of the goal card"
    );
}

/// Many aborted rounds in a row, each started by the prompt after the one before: each gets the open checks, none counts, and the machine
/// never brakes.
#[test]
fn d1439fix_each_new_aborted_round_gets_the_open_checks_again_and_counts_toward_no_stop() {
    let c = Clock::new();
    let mut m = machine(2);
    let mut s = 0;
    for n in 1..=20 {
        round(&mut m, &c, s, n, "aborted");
        s += 2;
        assert_eq!(m.decide(c.at(s)), Decision::Kick, "round {n}");
        assert!(m.continue_follows_abort(), "round {n}");
        m.kicked(c.at(s));
        assert_eq!(m.kicks(), 0, "round {n}");
        s += 1;
    }
}

/// `kicks_max` 0: the first stop after an aborted round is the checks of the goal card. Once that prompt went out, the round it answered
/// has had its prompt: the next stop with no new round is no first prompt after an aborted round, so it is counted.
#[test]
fn d1439fix_the_checks_of_the_card_are_the_prompt_after_an_aborted_round() {
    let c = Clock::new();
    let mut m = machine(0);
    round(&mut m, &c, 0, 1, "aborted");
    assert_eq!(m.decide(c.at(2)), Decision::Checks);
    m.checks_sent(c.at(2));
    assert!(
        !m.continue_follows_abort(),
        "TRIGGER PRESENT: the checks of the card sent after an aborted round left that round without its prompt"
    );
}

// ---- the whole agent ------------------------------------------------------------------------------------------------------------------

fn settings(extra: &[(&str, &str)]) -> GoalSettings {
    let mut m: BTreeMap<String, String> = [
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
    for (k, v) in extra {
        m.insert((*k).to_string(), (*v).to_string());
    }
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

async fn run_goal(d: &Direct, s: GoalSettings) {
    let goal = GoalHook::for_engine("cline", s).expect("the plugin folder");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
}

fn goal_events(d: &Direct) -> Vec<Value> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .collect()
}

fn texts_of(events: &[Value], phase: &str) -> Vec<String> {
    events
        .iter()
        .filter(|e| e["phase"] == phase)
        .map(|e| e["text"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// The issue's sequence through the whole agent (`i1439_abort_after_card`): a round writes the goal card, then two rounds end aborted and a
/// round completes with no change, then the round the plugin queues calls the completion tool. Each aborted round is answered with the open
/// checks of the card (never a plain continue), no `dead-loop` brake ends the run, and it ends on the engine's claim.
#[tokio::test(flavor = "multi_thread")]
async fn d1439fix_the_issues_rounds_through_the_whole_agent_get_the_open_checks_and_end_on_the_claim()
 {
    let d = Direct::start(Opts {
        scenario: "i1439_abort_after_card",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    run_goal(&d, settings(&[])).await;
    let events = goal_events(&d);
    let brakes: Vec<&Value> = events.iter().filter(|e| e["phase"] == "brake").collect();
    assert!(
        brakes.iter().all(|b| b["rule"] != "dead-loop"),
        "{brakes:?}"
    );
    let prompts = d.prompts_received();
    assert!(
        !prompts.iter().any(|p| p == KICK_PROMPT),
        "TRIGGER PRESENT: a round that ended aborted was answered with a plain continue, not the open checks of the goal card: {prompts:#?}"
    );
    let card = abort_checks_prompt(&d.worktree().canonicalize().unwrap(), Some(CARD_PATH), true)
        .expect("the card the scenario wrote has numbered checks");
    assert!(
        card.contains("\n1. `python -m pytest -q` -> exit 0\n"),
        "{card}"
    );
    assert_eq!(
        prompts.iter().filter(|p| **p == card).count(),
        2,
        "each aborted round is answered with the open checks of the goal card: {prompts:#?}"
    );
    let kicks = texts_of(&events, "kick");
    assert_eq!(kicks.len(), 2, "{kicks:#?}");
    assert!(
        kicks
            .iter()
            .all(|t| t.contains("open checks of the goal card")
                && t.contains("follows a round that ended aborted")),
        "{kicks:#?}"
    );
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert!(events.iter().any(|e| e["phase"] == "done"), "{events:#?}");
}

// ---- ruling 3: a cause pending at the end is written --------------------------------------------------------------------------------

/// The spacing of round events holds back the event of a round that ended aborted (the stage spaces them 600 s here), and the run ends on
/// the engine's claim before the spacing passes: the cause of that round is written in one last round event, so none is dropped.
#[tokio::test(flavor = "multi_thread")]
async fn d1439fix_a_cause_pending_at_the_end_is_written() {
    let d = Direct::start(Opts {
        scenario: "i1439_cause_at_the_end",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    run_goal(&d, settings(&[("AGENTD_GOAL_EVENTS_EVERY_S", "600")])).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    let events = goal_events(&d);
    let rounds = texts_of(&events, "round");
    assert!(
        rounds
            .iter()
            .any(|t| t
                .contains("the engine's error: \"Stream ended: the model response was cut off\"")),
        "TRIGGER PRESENT: the cause of an aborted round held back by the spacing of round events was dropped at the run's end: {rounds:#?}"
    );
    let done_at = events.iter().position(|e| e["phase"] == "done");
    let last_round_at = events.iter().rposition(|e| e["phase"] == "round");
    assert!(done_at.is_some(), "{events:#?}");
    assert!(
        last_round_at < done_at,
        "the last round event comes before the done event: {events:#?}"
    );
}

/// Raises the user's cancel when the goal module's first prompt goes out.
struct CancelAtTheFirstGoalPrompt {
    controls: std::sync::Mutex<Option<Arc<agentd::events::TurnControls>>>,
    raised: std::sync::atomic::AtomicBool,
}

impl DirectHook for CancelAtTheFirstGoalPrompt {
    fn name(&self) -> &'static str {
        "cancel-at-the-first-goal-prompt"
    }
    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut agentd::direct::hooks::StartupCtx<'b>,
    ) -> agentd::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            *self.controls.lock().unwrap() = Some(ctx.env.controls.clone());
            Ok(())
        })
    }
    fn on_event(&self, e: &agentd::direct::hooks::Event<'_>) {
        if let agentd::direct::hooks::Event::PromptSent(p) = e
            && p.origin == Some("goal")
            && !self.raised.swap(true, std::sync::atomic::Ordering::SeqCst)
            && let Some(c) = self.controls.lock().unwrap().clone()
        {
            c.deliver(&[harness_protocol::api::internal::PendingControl::Cancel]);
        }
    }
}

/// The user's cancel ends the run while the spacing of round events still holds back the cause of an aborted round (`i1439_cause_at_the_end`,
/// round events spaced 600 s, the cancel raised as the loop's prompt after the aborted round goes out). The user's cancel reaches no seal,
/// so the cause is written when the module is told the engine is gone.
#[tokio::test(flavor = "multi_thread")]
async fn d1439fix_a_cause_pending_when_the_user_cancels_is_written() {
    let d = Direct::start(Opts {
        scenario: "i1439_cause_at_the_end",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::for_engine("cline", settings(&[("AGENTD_GOAL_EVENTS_EVERY_S", "600")]))
        .expect("the plugin folder");
    let cancel = Arc::new(CancelAtTheFirstGoalPrompt {
        controls: std::sync::Mutex::new(None),
        raised: std::sync::atomic::AtomicBool::new(false),
    });
    let deps = Deps {
        hooks: Some(Hooks::new(vec![
            goal as Arc<dyn DirectHook>,
            cancel.clone(),
        ])),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert!(
        cancel.raised.load(std::sync::atomic::Ordering::SeqCst),
        "the loop's prompt after the aborted round went out: {:#?}",
        d.prompts_received()
    );
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedByUser,
        "{}",
        d.engine_trace()
    );
    let rounds = texts_of(&goal_events(&d), "round");
    assert!(
        rounds
            .iter()
            .any(|t| t
                .contains("the engine's error: \"Stream ended: the model response was cut off\"")),
        "TRIGGER PRESENT: the cause of an aborted round held back by the spacing of round events was dropped when the user cancelled: {rounds:#?}"
    );
}

/// A brake ends the loop while the spacing of round events still holds back the cause of an aborted round (`i1439_cause_at_the_brake`: an
/// aborted round with an engine error, then two rounds with the same `BLOCKED:` line; round events spaced 600 s): the brake's vote writes the
/// cause in one last round event before the brake event.
#[tokio::test(flavor = "multi_thread")]
async fn d1439fix_a_cause_pending_at_a_brake_is_written_before_the_brake() {
    let d = Direct::start(Opts {
        scenario: "i1439_cause_at_the_brake",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    run_goal(&d, settings(&[("AGENTD_GOAL_EVENTS_EVERY_S", "600")])).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    let events = goal_events(&d);
    let brake_at = events
        .iter()
        .position(|e| e["phase"] == "brake" && e["rule"] == "blocked-twice");
    assert!(
        brake_at.is_some(),
        "the run ends on blocked-twice: {events:#?}"
    );
    let named_at = events.iter().position(|e| {
        e["phase"] == "round"
            && e["text"]
                .as_str()
                .unwrap_or_default()
                .contains("the engine's error: \"Stream ended: the model response was cut off\"")
    });
    assert!(named_at.is_some(), "the cause is written: {events:#?}");
    assert!(
        named_at < brake_at,
        "TRIGGER PRESENT: the brake's vote did not write the cause the spacing held back before the brake event: {events:#?}"
    );
}

/// The open checks after an aborted round go out and the engine drops them (`i1439_checks_dropped`: the first run's helper agent never
/// returns, the module cancels the prompt, and the engine still unwinding that run drops the next prompts at once). The prompt counts as
/// the loop's prompt for that round: the next stop gets the plain continue after the quiet time, never the open checks again and again.
#[tokio::test(flavor = "multi_thread")]
async fn d1439fix_open_checks_the_engine_dropped_are_followed_by_a_plain_continue() {
    let d = Direct::start(Opts {
        scenario: "i1439_checks_dropped",
        timeout_s: 90,
        ..Opts::default()
    })
    .await;
    run_goal(
        &d,
        settings(&[
            ("AGENTD_GOAL_HELPER_SILENCE_S", "2"),
            ("AGENTD_GOAL_LOOK_EVERY_MS", "50"),
        ]),
    )
    .await;
    let prompts = d.prompts_received();
    let card = abort_checks_prompt(&d.worktree().canonicalize().unwrap(), Some(CARD_PATH), true)
        .expect("the card the scenario wrote has numbered checks");
    assert!(
        d.fake_engine_log()
            .contains("prompt dropped: the cancelled run is still unwinding"),
        "the engine dropped prompts after the cancelled run: {}",
        d.engine_trace()
    );
    assert_eq!(
        prompts.iter().filter(|p| **p == card).count(),
        1,
        "TRIGGER PRESENT: the open checks that the engine dropped were sent again in place of a plain continue: {prompts:#?}"
    );
    let at_card = prompts.iter().position(|p| *p == card).unwrap();
    assert_eq!(
        prompts.get(at_card + 1).map(String::as_str),
        Some(KICK_PROMPT),
        "the next stop gets the plain continue: {prompts:#?}"
    );
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
}
