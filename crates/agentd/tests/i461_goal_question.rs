//! Issue 461: a goal-loop run that stops on a question and changed no file asks that question when the run has an answer window, instead of
//! ending on a brake of the goal loop first. The real `goal` module in the real driver against the fake ACP engine, which plays the engine's
//! goal plugin (`goal.json` of the `goal_question_*` scenarios; the first prompt is served by `gave_up_no_change`, a turn that ends with a
//! message and changes no file). The brakes `blocked-twice`, `text-only-stall`, `no-progress` and `dead-loop` hand such a stop to the
//! driver's own question rule (`input::assess`); with no answer window, with a changed file and for `round-no-progress` the run ends as before.
//! Issue 1439: the machine no longer takes `dead-loop` (a dead loop gets two continues and then the checks of the goal card), so the scenario
//! `goal_question_dead_loop` now ends on `no-progress`: the rounds those prompts start are the fourth and fifth in a row with no change.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::command::CommandProbe;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::goal::state::{GoalState, read_state};
use agentd::direct::goal::watch::Command;
use agentd::direct::hooks::{DirectHook, Hooks};
use common::plugin_folder;
use direct_support::{Answer, CfgEdit, Direct, Opts, PROMPT};
use harness_protocol::direct::{DirectOutcome, DirectSummary, InstructAction};
use harness_protocol::runtime::InvocationResponse;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The question the scenarios' rounds end with (the `BLOCKED:` form and the plain form).
const BLOCKED_LINE: &str = "BLOCKED: should percent_change return a fraction or a percent?";
const PLAIN_QUESTION: &str = "Should percent_change return a fraction or a percent?";
/// The stop of `no-progress` since issue 1439: the rounds it compared and what was equal.
const NOTHING_NEW: &str = "The harness ended the run: 5 rounds in a row changed no file and brought nothing new. Rule: no-progress. Rounds 1 to 5 were compared: the files were the same, and the harness saw no new tool answer, no new check result and no new line in the records.";
/// The person's answer.
const SAY: &str = "A percent, please: return (b - a) / a * 100.";

fn settings(extra: &[(&str, &str)]) -> GoalSettings {
    let mut m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "20".to_string()),
        // longer than the 300 ms between two rounds of the scenarios: the drain after a brake ends when no round is due any more
        ("AGENTD_GOAL_SETTLE_MS", "600".to_string()),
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

/// The config of a run with an answer window: no margin before the deadline and a smallest window of a second, as `direct_input.rs` has it.
fn tuned(more: impl FnOnce(&mut Config) + 'static) -> Option<CfgEdit> {
    Some(Box::new(move |c: &mut Config| {
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
        more(c);
    }))
}

async fn start(scenario: &'static str, wait_s: Option<u32>) -> Direct {
    start_with(scenario, wait_s, vec![], tuned(|_| {})).await
}

async fn start_with(
    scenario: &'static str,
    wait_s: Option<u32>,
    engine_env: Vec<(&'static str, String)>,
    edit_cfg: Option<CfgEdit>,
) -> Direct {
    Direct::start(Opts {
        scenario,
        timeout_s: 120,
        input_wait_s: wait_s,
        engine_env,
        edit_cfg,
        ..Opts::default()
    })
    .await
}

async fn run_modules(d: &Direct, modules: Vec<Arc<dyn DirectHook>>) -> InvocationResponse {
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

async fn run_goal(d: &Direct) -> InvocationResponse {
    let goal = GoalHook::for_engine("cline", settings(&[])).expect("the plugin folder");
    run_modules(d, vec![goal]).await
}

fn questions(d: &Direct) -> Vec<Value> {
    d.aws
        .progress("needs-input")
        .into_iter()
        .map(|(_, v)| v)
        .collect()
}

fn phases(d: &Direct) -> Vec<String> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v["phase"].as_str().unwrap().to_string())
        .collect()
}

fn brakes(d: &Direct) -> Vec<Value> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == "brake")
        .collect()
}

fn state(d: &Direct) -> GoalState {
    read_state(&d.agent_data().join("data/plugins/goal/goals.json"))
}

fn cleared() -> GoalState {
    GoalState::Seen {
        pending: false,
        active: 0,
    }
}

/// The end of a run as the person sees it: outcome, detail, label and the summary's `goalStop`.
fn end_of(s: &DirectSummary) -> (DirectOutcome, Option<String>, String, Option<String>) {
    (
        s.outcome,
        s.detail.clone(),
        s.label.clone(),
        s.goal_stop.as_ref().map(|g| g.rule.clone()),
    )
}

/// The kinds of the progress events of the question's life, in order.
fn life(d: &Direct) -> Vec<String> {
    const OURS: [&str; 4] = [
        "needs-input",
        "input-received",
        "input-closed",
        "new-session",
    ];
    d.aws
        .progress_kinds()
        .into_iter()
        .filter(|k| OURS.contains(&k.as_str()))
        .collect()
}

/// A brake's end, as the run with no answer window gives it: the harness's words with the rule, `stopped_other`, the label that says the
/// harness ended the run and the rule in `goalStop`.
fn assert_brake_end(d: &Direct, rule: &str) -> DirectSummary {
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    let detail = s.detail.clone().unwrap_or_default();
    assert!(
        detail.starts_with("The harness ended the run: "),
        "{detail}"
    );
    // every rule but `round-no-progress` names itself in the detail (that one says what the engine did in the round)
    if rule != "round-no-progress" {
        assert!(detail.contains(&format!("Rule: {rule}.")), "{detail}");
    }
    assert!(
        s.label
            .starts_with("Cline stopped: the harness ended the run ("),
        "{}",
        s.label
    );
    assert_eq!(s.label, s.outcome.label_for(s.detail.as_deref()));
    assert_eq!(s.goal_stop.as_ref().map(|g| g.rule.as_str()), Some(rule));
    s
}

/// One question, reason `no_changes`, whose evidence carries the engine's question.
fn assert_one_question(d: &Direct, words: &str) -> Value {
    let q = questions(d);
    assert_eq!(
        q.len(),
        1,
        "{:?}\n{:?}\n{}",
        d.aws.progress_kinds(),
        phases(d),
        d.engine_trace()
    );
    let q = q[0].clone();
    assert_eq!(q["reason"], "no_changes", "{q}");
    assert_eq!(q["stopOutcome"], "stopped_no_changes", "{q}");
    assert_eq!(q["evidence"]["filesChanged"], 0, "{q}");
    assert!(
        q["lastMessage"]
            .as_str()
            .unwrap_or_default()
            .contains(words),
        "{q}"
    );
    q
}

// ---- with an answer window the question opens before the run ends ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i461_a_blocked_question_with_an_answer_window_opens_one_needs_input_before_the_run_ends() {
    let d = start("goal_question_blocked", Some(2)).await;
    run_goal(&d).await;
    assert_one_question(&d, BLOCKED_LINE);
    // the brake is reported once
    assert_eq!(brakes(&d).len(), 1, "{:?}", phases(&d));
    assert_eq!(brakes(&d)[0]["rule"], "blocked-twice");
}

#[tokio::test(flavor = "multi_thread")]
async fn i461_a_plain_question_with_an_answer_window_opens_one_needs_input_before_the_run_ends() {
    let d = start("goal_question_plain", Some(2)).await;
    run_goal(&d).await;
    assert_one_question(&d, PLAIN_QUESTION);
    assert_eq!(brakes(&d)[0]["rule"], "text-only-stall", "{:?}", brakes(&d));
}

#[tokio::test(flavor = "multi_thread")]
async fn i461_rounds_with_tool_calls_and_no_change_ask_before_the_no_progress_brake_ends_the_run() {
    let d = start("goal_question_no_progress", Some(2)).await;
    run_goal(&d).await;
    assert_one_question(&d, PLAIN_QUESTION);
    assert_eq!(brakes(&d)[0]["rule"], "no-progress", "{:?}", brakes(&d));
}

#[tokio::test(flavor = "multi_thread")]
async fn i461_a_loop_that_stopped_with_a_question_asks_before_the_no_progress_brake_ends_the_run() {
    let d = start("goal_question_dead_loop", Some(2)).await;
    run_goal(&d).await;
    assert_one_question(&d, PLAIN_QUESTION);
    // Issue 1439: the loop that stopped gets its continues and the checks of the goal card; the rounds they start change nothing, so the
    // run ends on `no-progress`, never on `dead-loop`.
    assert_eq!(brakes(&d)[0]["rule"], "no-progress", "{:?}", brakes(&d));
}

// ---- the window expires, the person finishes: the brake's end as with no window --------------------------------------------------------

/// The same scenario with no window and with a window nobody answers end alike: the same outcome, detail, label and `goalStop`.
async fn expired_ends_as_no_window(scenario: &'static str, rule: &str) {
    let base = start(scenario, None).await;
    run_goal(&base).await;
    assert!(questions(&base).is_empty());
    let want = end_of(&assert_brake_end(&base, rule));

    let d = start(scenario, Some(2)).await;
    let t0 = Instant::now();
    run_goal(&d).await;
    assert!(t0.elapsed() >= Duration::from_secs(2), "{:?}", t0.elapsed());
    assert_eq!(questions(&d).len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(life(&d), ["needs-input", "input-closed"]);
    let s = assert_brake_end(&d, rule);
    assert_eq!(end_of(&s), want);
    assert_eq!(s.interventions.len(), 1);
    assert_eq!(s.interventions[0].outcome, "expired");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    // the engine's loop stays stopped, and the brake is reported once
    assert_eq!(state(&d), cleared());
    assert_eq!(brakes(&d).len(), 1, "{:?}", phases(&d));
}

#[tokio::test(flavor = "multi_thread")]
async fn i461_an_expired_window_after_a_blocked_question_ends_with_the_brakes_words() {
    expired_ends_as_no_window("goal_question_blocked", "blocked-twice").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i461_an_expired_window_after_a_plain_question_ends_with_the_brakes_words() {
    expired_ends_as_no_window("goal_question_plain", "text-only-stall").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i461_finish_after_a_blocked_question_ends_with_the_brakes_words() {
    let base = start("goal_question_blocked", None).await;
    run_goal(&base).await;
    let want = end_of(&assert_brake_end(&base, "blocked-twice"));

    let d = start("goal_question_blocked", Some(30)).await;
    d.aws
        .instruct_on("needs-input", Answer::new(InstructAction::Finish));
    run_goal(&d).await;
    assert_eq!(questions(&d).len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(life(&d), ["needs-input", "input-received", "input-closed"]);
    let s = assert_brake_end(&d, "blocked-twice");
    assert_eq!(end_of(&s), want);
    assert_eq!(s.interventions[0].outcome, "finish");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    assert_eq!(state(&d), cleared());
}

// ---- an answer: the same session, the goal set again, the loop goes on ------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i461_an_answer_goes_into_the_same_session_the_goal_is_set_again_and_the_run_can_end_reported_done()
 {
    let d = start("goal_question_blocked", Some(30)).await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(SAY),
    );
    run_goal(&d).await;
    assert_one_question(&d, BLOCKED_LINE);
    // the engine's next prompt is the person's message, word for word, in the same session; no other prompt went before it
    assert_eq!(d.prompts_received(), [PROMPT.to_string(), SAY.to_string()]);
    assert!(d.engine_sessions().is_empty(), "{:?}", d.engine_sessions());
    // the goal was written again after the answer and the engine claimed it again
    let p = phases(&d);
    let at = |w: &str| p.iter().position(|x| x == w);
    assert!(at("brake") < at("rearm") && at("rearm").is_some(), "{p:?}");
    let log = d.fake_engine_log();
    assert_eq!(
        log.matches("goal claimed for fake-session-0001").count(),
        2,
        "{log}"
    );
    // the loop pursued the goal with the answer: the engine edited a file and its completion counted
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert!(p.contains(&"done".to_string()), "{p:?}");
    assert!(s.goal_stop.is_none(), "{:?}", s.goal_stop);
    assert!(
        !s.detail
            .clone()
            .unwrap_or_default()
            .contains("The harness ended the run"),
        "{:?}",
        s.detail
    );
    let calc = std::fs::read_to_string(d.worktree().join("src/calc.py")).unwrap();
    assert!(calc.contains("as a percent"), "{calc}");
    assert_eq!(s.interventions.len(), 1);
    assert_eq!(s.interventions[0].outcome, "answered");
    assert_eq!(
        state(&d),
        cleared(),
        "the plugin removed the completed goal"
    );
}

/// An answer that does not unblock: the engine answers with the same question, the brake fires again and the second question opens; the
/// run's question budget (2 here) is used up at the third brake, and the run ends with the brake's words.
#[tokio::test(flavor = "multi_thread")]
async fn i461_answers_that_do_not_unblock_open_a_question_per_brake_until_the_budget_and_then_the_brake_ends_the_run()
 {
    let d = start_with(
        "goal_question_blocked_again",
        Some(30),
        vec![],
        tuned(|c| c.direct.input_max_requests = 2),
    )
    .await;
    for n in 1..=2 {
        d.aws.instruct_rule(
            "needs-input",
            n,
            "needs-input",
            vec![
                Answer::new(InstructAction::ContinueWithPrompt)
                    .text(SAY)
                    .control(),
            ],
            1,
        );
    }
    run_goal(&d).await;
    assert_eq!(questions(&d).len(), 2, "{:?}", d.aws.progress_kinds());
    assert_eq!(
        d.prompts_received(),
        [PROMPT.to_string(), SAY.to_string(), SAY.to_string()]
    );
    assert_eq!(brakes(&d).len(), 3, "{:?}", phases(&d));
    assert_brake_end(&d, "blocked-twice");
    assert_eq!(state(&d), cleared());
}

/// An answer that asks for a fresh session: the new session gets the goal again and claims it.
#[tokio::test(flavor = "multi_thread")]
async fn i461_a_fresh_session_answer_after_a_brake_sets_the_goal_again_through_the_new_session() {
    let d = start_with(
        "goal_question_blocked",
        Some(30),
        vec![
            ("FAKE_ACP_NEW_SESSION_SCENARIO", "fresh_session_done".into()),
            ("FAKE_ACP_RESTART_SCENARIO", "fresh_session_done".into()),
        ],
        tuned(|_| {}),
    )
    .await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::NewSessionWithPrompt).text(SAY),
    );
    run_goal(&d).await;
    assert_one_question(&d, BLOCKED_LINE);
    let s = d.summary();
    assert_eq!(s.fresh_sessions.len(), 1, "{s:?}");
    assert!(
        phases(&d).contains(&"rearm".to_string()),
        "{:?}",
        phases(&d)
    );
    let log = d.fake_engine_log();
    assert!(log.contains("goal claimed for fake-session-0002"), "{log}");
}

/// After an answer the brake inside a round watches again: the engine polls inside one follow-up round with no change, the brake of
/// `round-no-progress` fires a second time (its monitor stopped at the first brake and is started again with the goal) and ends the run.
#[tokio::test(flavor = "multi_thread")]
async fn i461_after_an_answer_the_brake_inside_a_round_watches_again() {
    let d = start("goal_question_then_polling", Some(30)).await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(SAY),
    );
    let goal = GoalHook::for_engine("cline", settings(&[("AGENTD_GOAL_LOOK_EVERY_MS", "50")]))
        .expect("the plugin folder");
    let t0 = Instant::now();
    run_modules(&d, vec![goal]).await;
    assert_one_question(&d, BLOCKED_LINE);
    let rules: Vec<Value> = brakes(&d).iter().map(|b| b["rule"].clone()).collect();
    assert_eq!(
        rules,
        ["blocked-twice", "round-no-progress"],
        "{:?}",
        phases(&d)
    );
    assert_brake_end(&d, "round-no-progress");
    assert!(t0.elapsed() < Duration::from_secs(40), "{:?}", t0.elapsed());
}

// ---- guards: green on the base too ---------------------------------------------------------------------------------------------------------

/// With no answer window the four rules end the run as before: no question, no prompt of the harness but continues, the brake's words.
#[tokio::test(flavor = "multi_thread")]
async fn i461_with_no_window_each_brake_of_a_no_change_stop_ends_the_run_as_before() {
    for (scenario, rule) in [
        ("goal_question_blocked", "blocked-twice"),
        ("goal_question_plain", "text-only-stall"),
        ("goal_question_no_progress", "no-progress"),
        // Issue 1439: the dead loop gets two continues and the checks of the goal card; their rounds end the run on `no-progress`.
        ("goal_question_dead_loop", "no-progress"),
    ] {
        let d = start(scenario, None).await;
        run_goal(&d).await;
        assert!(questions(&d).is_empty(), "{scenario}");
        assert!(life(&d).is_empty(), "{scenario}: {:?}", life(&d));
        assert_brake_end(&d, rule);
        assert_eq!(brakes(&d).len(), 1, "{scenario}: {:?}", phases(&d));
        assert!(
            !phases(&d).contains(&"rearm".to_string()),
            "{scenario}: {:?}",
            phases(&d)
        );
        let prompts = d.prompts_received();
        assert_eq!(prompts[0], PROMPT, "{scenario}");
        assert!(
            prompts[1..]
                .iter()
                .all(|p| p == agentd::direct::goal::KICK_PROMPT
                    || (scenario == "goal_question_dead_loop"
                        && p.starts_with(agentd::direct::goal::CHECKS_FIRST))),
            "{scenario}: {prompts:?}"
        );
        assert_eq!(state(&d), cleared(), "{scenario}");
    }
}

/// A brake after the first prompt changed files asks nothing, also with an answer window: the run ends with the brake's words.
#[tokio::test(flavor = "multi_thread")]
async fn i461_a_brake_after_changed_files_asks_nothing_with_an_answer_window() {
    let d = start("goal_blocked_twice", Some(30)).await;
    run_goal(&d).await;
    assert!(questions(&d).is_empty(), "{:?}", d.aws.progress_kinds());
    let s = assert_brake_end(&d, "blocked-twice");
    assert!(
        s.detail
            .clone()
            .unwrap()
            .ends_with("Rule: blocked-twice. Its words: \"BLOCKED: need the API key\""),
        "{:?}",
        s.detail
    );
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
}

/// With the goal loop off, the stop that changed no file asks as it always did.
#[tokio::test(flavor = "multi_thread")]
async fn i461_with_the_goal_loop_off_the_no_change_stop_asks_as_before() {
    let d = start("goal_question_blocked", Some(2)).await;
    run_modules(&d, vec![]).await;
    let q = questions(&d);
    assert_eq!(q.len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(q[0]["reason"], "no_changes");
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedNoChanges);
}

/// The evidence the module samples: nothing is running, so the polls of the scenario are a stall.
#[derive(Debug)]
struct Idle;

impl CommandProbe for Idle {
    fn rebaseline(&self) {}
    fn sample(&self, _now: Instant) -> Command {
        Command::Idle
    }
}

/// The brake inside a round keeps its last turn with an answer window: one more prompt asks for the final message, no question opens and
/// the run ends with the brake's words.
#[tokio::test(flavor = "multi_thread")]
async fn i461_a_round_no_progress_brake_keeps_its_last_turn_with_an_answer_window() {
    let d = start("goal_command_polling_brake", Some(30)).await;
    let s = settings(&[
        ("AGENTD_GOAL_LOOK_EVERY_MS", "50"),
        ("AGENTD_GOAL_ROUND_WINDOW_S", "10"),
        ("AGENTD_GOAL_ROUND_MIN_CALLS", "3"),
    ]);
    let goal = GoalHook::for_engine_with_probe("cline", s, Arc::new(Idle)).unwrap();
    run_modules(&d, vec![goal as Arc<dyn DirectHook>]).await;
    assert!(questions(&d).is_empty(), "{:?}", d.aws.progress_kinds());
    let p = phases(&d);
    let at = |w: &str| p.iter().position(|x| x == w);
    assert!(at("brake") < at("final") && at("final").is_some(), "{p:?}");
    assert_eq!(d.prompts_received().len(), 2, "{:?}", d.prompts_received());
    assert_brake_end(&d, "round-no-progress");
}

/// The rules whose stop goes through the question rule: the four rules of rounds that ended; the brake inside a round and the brakes of a
/// claim keep their own stop.
#[test]
fn i461_only_the_four_round_rules_hand_their_stop_to_the_question_rule() {
    use agentd::direct::goal::asks_first;
    use agentd::direct::goal::machine::Rule;
    let table = [
        (Rule::Blocked, true),
        (Rule::TextOnly, true),
        (Rule::NoProgress, true),
        (Rule::DeadLoop, true),
        (Rule::Unfinished, false),
        (Rule::Cleared, false),
        (Rule::RoundNoProgress, false),
    ];
    for (rule, asks) in table {
        assert_eq!(asks_first(rule), asks, "{}", rule.word());
    }
}

/// With no answer window the four scenarios end exactly as the base ends them, but for the words of `no-progress` (issue 1439; the lines were read from a run of this test's scenarios on
/// the base code, f4f597a8707b): the outcome, the detail, the label, `goalStop`, the goal-loop phases without the round notes, and no other
/// progress kind but the messages.
#[tokio::test(flavor = "multi_thread")]
async fn i461_with_no_window_the_end_and_the_events_are_the_bases() {
    let base: [(&str, &str, &str, &str, &[&str]); 4] = [
        (
            "goal_question_blocked",
            "The harness ended the run: Cline ended 2 rounds in a row with the same last line. Rule: blocked-twice. Its words: \"BLOCKED: should percent_change return a fraction or a percent?\"",
            "Cline stopped: the harness ended the run (Cline ended 2 rounds in a row with the same last line)",
            "blocked-twice",
            &["on", "brake"],
        ),
        // Issue 1439: the dead loop gets two continues and the checks of the goal card (three `kick` notes); the rounds they start end the
        // run on `no-progress`, no longer on `dead-loop` as on the base.
        (
            "goal_question_dead_loop",
            NOTHING_NEW,
            "Cline stopped: the harness ended the run (5 rounds in a row changed no file and brought nothing new)",
            "no-progress",
            &["on", "kick", "kick", "kick", "brake"],
        ),
        (
            "goal_question_no_progress",
            NOTHING_NEW,
            "Cline stopped: the harness ended the run (5 rounds in a row changed no file and brought nothing new)",
            "no-progress",
            &["on", "brake"],
        ),
        (
            "goal_question_plain",
            "The harness ended the run: 3 rounds in a row had no tool call and changed no file. Rule: text-only-stall.",
            "Cline stopped: the harness ended the run (3 rounds in a row had no tool call and changed no file)",
            "text-only-stall",
            &["on", "brake"],
        ),
    ];
    for (scenario, detail, label, rule, want) in base {
        let d = start(scenario, None).await;
        run_goal(&d).await;
        let s = d.summary();
        assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{scenario}");
        assert_eq!(s.detail.as_deref(), Some(detail), "{scenario}");
        assert_eq!(s.label, label, "{scenario}");
        assert_eq!(
            s.goal_stop.as_ref().map(|g| g.rule.as_str()),
            Some(rule),
            "{scenario}"
        );
        let mut p = phases(&d);
        p.retain(|x| x != "round");
        assert_eq!(p, want, "{scenario}");
        let kinds: Vec<String> = d
            .aws
            .progress_kinds()
            .into_iter()
            .filter(|k| k != "message" && k != "goal-loop")
            .collect();
        assert!(kinds.is_empty(), "{scenario}: {kinds:?}");
    }
}

/// the first prompt ended `max_tokens` and wrote a file, then the plugin's rounds end on the same `BLOCKED:` line twice. The
/// stage's last answered prompt is still the first one (the plugin's rounds answer no prompt), so the stage classifies as `stopped_max_tokens`
/// and not as `stopped_no_changes`: the brake asks nothing, also with an answer window, and the run ends with the brake's words exactly as
/// the run with no answer window ends.
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_a_brake_after_a_first_prompt_that_ended_max_tokens_and_changed_a_file_asks_nothing()
 {
    let base = start("goal_question_changed_max_tokens", None).await;
    run_goal(&base).await;
    let want = end_of(&assert_brake_end(&base, "blocked-twice"));

    let d = start("goal_question_changed_max_tokens", Some(30)).await;
    run_goal(&d).await;
    assert!(
        questions(&d).is_empty(),
        "{:?}\n{:?}",
        questions(&d),
        d.aws.progress_kinds()
    );
    assert!(life(&d).is_empty(), "{:?}", life(&d));
    let s = assert_brake_end(&d, "blocked-twice");
    assert_eq!(end_of(&s), want);
    assert!(s.interventions.is_empty(), "{:?}", s.interventions);
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    let calc = std::fs::read_to_string(d.worktree().join("src/calc.py")).unwrap();
    assert!(calc.contains("as a percent"), "{calc}");
    assert_eq!(brakes(&d).len(), 1, "{:?}", phases(&d));
}

/// The other stop reasons of a first prompt the plugin's rounds follow: `refusal` and `max_turn_requests` with a changed file,
/// and `max_tokens` with no changed file. None classifies as `stopped_no_changes`, so none asks (on the base they asked `refused`,
/// `request_limit` and `output_limit`, reasons of the old prompt and not of the stall).
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_a_brake_whose_stage_does_not_classify_as_no_changes_asks_nothing() {
    for scenario in [
        "goal_question_changed_refusal",
        "goal_question_changed_max_turn_requests",
        "goal_question_max_tokens",
    ] {
        let d = start(scenario, Some(30)).await;
        run_goal(&d).await;
        assert!(questions(&d).is_empty(), "{scenario}: {:?}", questions(&d));
        let s = assert_brake_end(&d, "blocked-twice");
        assert!(
            s.interventions.is_empty(),
            "{scenario}: {:?}",
            s.interventions
        );
        assert_eq!(d.prompts_received(), [PROMPT.to_string()], "{scenario}");
    }
}

/// The classification half of the guard (`driver.rs`, `TurnVote::StopUnlessAsked`): a first prompt that ends `end_turn` with no final
/// message and changes no file (`goal_question_no_message`, served by `end_turn_empty`), then rounds that read the calculator file and say
/// nothing, until the `no-progress` brake. The run's last message stays empty, so the stage classifies as `stopped_no_message` and not as
/// `stopped_no_changes`: the brake opens no question although the run has an answer window (the driver's question rule would ask
/// `no_message` about it), and the run ends with the brake's words exactly as the run with no answer window ends.
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_a_brake_after_a_first_prompt_with_no_final_message_asks_nothing_with_a_window() {
    let base = start("goal_question_no_message", None).await;
    run_goal(&base).await;
    let want = end_of(&assert_brake_end(&base, "no-progress"));

    let d = start("goal_question_no_message", Some(30)).await;
    run_goal(&d).await;
    assert!(
        questions(&d).is_empty(),
        "{:?}\n{:?}",
        questions(&d),
        d.aws.progress_kinds()
    );
    assert!(life(&d).is_empty(), "{:?}", life(&d));
    let s = assert_brake_end(&d, "no-progress");
    assert_eq!(end_of(&s), want);
    assert!(s.interventions.is_empty(), "{:?}", s.interventions);
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    assert_eq!(brakes(&d).len(), 1, "{:?}", phases(&d));
}

// ---- the precedence of the time limit, the stall rule after an answer, earlier changes, the module's votes ----------

/// Precedence: the run's time limit passes while the question of a brake is open. The time limit wins over the brake
/// and over the window: the question closes as `deadline`, the run ends `stopped_timeout` with the time limit's label, and the summary names
/// no goal stop (the end is the time limit's, not the brake's; issue 1174 keeps `goalStop` only for a run that ends with the module's stop).
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_the_time_limit_inside_the_answer_window_ends_the_run_as_its_time_limit() {
    let d = Direct::start(Opts {
        scenario: "goal_question_blocked",
        timeout_s: 10,
        input_wait_s: Some(30),
        edit_cfg: tuned(|_| {}),
        ..Opts::default()
    })
    .await;
    let t0 = Instant::now();
    run_goal(&d).await;
    assert_one_question(&d, BLOCKED_LINE);
    assert_eq!(life(&d), ["needs-input", "input-closed"]);
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedTimeout,
        "{}",
        d.engine_trace()
    );
    assert_eq!(s.label, "Cline stopped: the run reached its time limit");
    assert!(s.goal_stop.is_none(), "{:?}", s.goal_stop);
    assert_eq!(s.interventions.len(), 1);
    assert_eq!(s.interventions[0].outcome, "deadline");
    assert_eq!(brakes(&d).len(), 1, "{:?}", phases(&d));
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    // the window of 30 s did not hold the run past its limit of 10 s
    assert!(t0.elapsed() < Duration::from_secs(40), "{:?}", t0.elapsed());
}

/// The stall rule after an answer: the rounds after each answer stall again on the same line and nothing changed, so
/// each new brake is again a stage that classifies as `stopped_no_changes`: it asks again (reason `no_changes`, no changed file) until the
/// run's question budget is used up, and the next brake ends the run with its words.
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_after_an_answer_the_stall_rule_judges_the_new_stall_and_asks_again_while_nothing_changed()
 {
    let d = start_with(
        "goal_question_blocked_again",
        Some(30),
        vec![],
        tuned(|c| c.direct.input_max_requests = 2),
    )
    .await;
    for n in 1..=2 {
        d.aws.instruct_rule(
            "needs-input",
            n,
            "needs-input",
            vec![
                Answer::new(InstructAction::ContinueWithPrompt)
                    .text(SAY)
                    .control(),
            ],
            1,
        );
    }
    run_goal(&d).await;
    let q = questions(&d);
    assert_eq!(q.len(), 2, "{:?}", d.aws.progress_kinds());
    for one in &q {
        assert_eq!(one["reason"], "no_changes", "{one}");
        assert_eq!(one["stopOutcome"], "stopped_no_changes", "{one}");
        assert_eq!(one["evidence"]["filesChanged"], 0, "{one}");
    }
    let p = phases(&d);
    assert_eq!(p.iter().filter(|x| *x == "rearm").count(), 2, "{p:?}");
    assert_eq!(p.last().map(String::as_str), Some("brake"), "{p:?}");
    assert_brake_end(&d, "blocked-twice");
}

/// Earlier changes: the plugin's rounds wrote the calculator file and then put it back as it was, and the loop then
/// stalls with no change. The question rule counts the run's changed files against its base, so a tree that is back at its base is a stop
/// that changed no file: the brake asks (`no_changes`, no changed file).
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_changes_that_were_put_back_before_a_later_no_change_brake_still_ask() {
    let d = start("goal_question_restored", Some(2)).await;
    run_goal(&d).await;
    assert_one_question(&d, BLOCKED_LINE);
    assert_eq!(brakes(&d)[0]["rule"], "blocked-twice", "{:?}", brakes(&d));
    let log = d.fake_engine_log();
    assert_eq!(log.matches("edit src/calc.py written").count(), 2, "{log}");
    let calc = std::fs::read_to_string(d.worktree().join("src/calc.py")).unwrap();
    assert_eq!(calc, common::BASE_CALC);
    assert_brake_end(&d, "blocked-twice");
}

/// Earlier changes that stay: a round of the loop wrote the calculator file, and later rounds stall on a `BLOCKED:` line
/// with no change. The run's tree still differs from its base, so the stage is no stop that changed no file: the brake asks nothing, also
/// with an answer window, and ends the run with its words as with no window.
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_a_file_a_round_changed_before_a_later_no_change_brake_keeps_the_brake_from_asking()
{
    let base = start("goal_question_changed_in_round", None).await;
    run_goal(&base).await;
    let want = end_of(&assert_brake_end(&base, "blocked-twice"));

    let d = start("goal_question_changed_in_round", Some(30)).await;
    run_goal(&d).await;
    assert!(questions(&d).is_empty(), "{:?}", questions(&d));
    assert!(life(&d).is_empty(), "{:?}", life(&d));
    let s = assert_brake_end(&d, "blocked-twice");
    assert_eq!(end_of(&s), want);
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    let calc = std::fs::read_to_string(d.worktree().join("src/calc.py")).unwrap();
    assert!(calc.contains("def percent_change"), "{calc}");
}

/// The module's vote per rule at the in-stage consult and at the seal, on the real module in the real driver: the four
/// rules of [`asks_first`](agentd::direct::goal::asks_first) vote `StopUnlessAsked` at the consult that ends the drain and the same
/// `StopUnlessAsked` with the same words at the seal (the run ends with the brake's words, `stopped_other`); `round-no-progress` votes the
/// last turn's prompt first and a plain `Stop` after it, and has no opinion at the seal. `unfinished-claim` and `goal-cleared` vote the plain
/// `Stop` from the same drain as `round-no-progress` (`Drained::Over` that `asks_first` refuses); their scenarios are not in this file, and the
/// unit table `i461_only_the_four_round_rules_hand_their_stop_to_the_question_rule` pins that branch for them.
#[tokio::test(flavor = "multi_thread")]
async fn d461fix_the_modules_vote_per_rule_at_the_consult_and_at_the_seal() {
    use agentd::BoxFuture;
    use agentd::direct::hooks::{Event, Shutdown, StartupCtx, SummaryCtx, TurnEnd, TurnVote, Wire};
    use std::sync::Mutex;

    /// The real goal module, with a note of each vote that is no wait: `(seal, vote)`.
    struct Votes {
        goal: Arc<GoalHook>,
        seen: Mutex<Vec<(bool, TurnVote)>>,
    }
    impl Votes {
        fn note(&self, seal: bool, v: &TurnVote) {
            if !matches!(
                v,
                TurnVote::Wait { .. } | TurnVote::WaitIdle { .. } | TurnVote::Done
            ) || seal
            {
                self.seen.lock().unwrap().push((seal, v.clone()));
            }
        }
    }
    impl DirectHook for Votes {
        fn name(&self) -> &'static str {
            self.goal.name()
        }
        fn on_startup<'a, 'b: 'a>(
            &'a self,
            ctx: &'a mut StartupCtx<'b>,
        ) -> BoxFuture<'a, Result<(), String>> {
            self.goal.on_startup(ctx)
        }
        fn on_wire(&self, wire: &Wire<'_>) {
            self.goal.on_wire(wire);
        }
        fn on_event(&self, event: &Event<'_>) {
            self.goal.on_event(event);
        }
        fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
            Box::pin(async move {
                let v = self.goal.on_turn_end(end).await;
                self.note(false, &v);
                v
            })
        }
        fn on_seal<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
            Box::pin(async move {
                let v = self.goal.on_seal(end).await;
                self.note(true, &v);
                v
            })
        }
        fn round_open(&self, prompts_begun: u32) -> bool {
            self.goal.round_open(prompts_begun)
        }
        fn usage_outside_prompts(&self) -> Option<harness_protocol::common::Usage> {
            self.goal.usage_outside_prompts()
        }
        fn on_shutdown<'a>(&'a self, end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
            self.goal.on_shutdown(end)
        }
        fn on_summary<'a>(&'a self, ctx: SummaryCtx<'a>) -> BoxFuture<'a, ()> {
            self.goal.on_summary(ctx)
        }
    }

    /// What a run's votes were, in order, as `(seal, kind)`: `ask` for `StopUnlessAsked`, `stop` for `Stop`, `prompt` for a prompt, `done`
    /// for no opinion at the seal; and the words of each stop.
    fn kinds(seen: &[(bool, TurnVote)]) -> (Vec<(bool, &'static str)>, Vec<String>) {
        let mut words = Vec::new();
        let kinds = seen
            .iter()
            .map(|(seal, v)| {
                let k = match v {
                    TurnVote::StopUnlessAsked { detail } => {
                        words.push(detail.clone());
                        "ask"
                    }
                    TurnVote::Stop { detail } => {
                        words.push(detail.clone());
                        "stop"
                    }
                    TurnVote::Prompt(_) => "prompt",
                    _ => "done",
                };
                (*seal, k)
            })
            .collect();
        (kinds, words)
    }

    // the four rules that ask first, with no window (the consult's vote ends the run; no seal is asked after a stop at a turn end) and
    // with a window nobody answers (the consult hands the stop on, the question expires, the seal votes the same stop)
    for (scenario, rule) in [
        ("goal_question_blocked", "blocked-twice"),
        ("goal_question_plain", "text-only-stall"),
        ("goal_question_no_progress", "no-progress"),
        // Issue 1439: the dead loop's scenario ends on `no-progress` after its continues and the checks of the goal card.
        ("goal_question_dead_loop", "no-progress"),
    ] {
        for wait in [None, Some(1)] {
            let d = start(scenario, wait).await;
            let goal = GoalHook::for_engine("cline", settings(&[])).unwrap();
            let spy = Arc::new(Votes {
                goal,
                seen: Mutex::new(Vec::new()),
            });
            run_modules(&d, vec![spy.clone() as Arc<dyn DirectHook>]).await;
            let seen = spy.seen.lock().unwrap().clone();
            let (k, words) = kinds(&seen);
            // the dead loop gives its two continues and the checks of the goal card first (issue 1439: the loop stopped; `no-progress` fires
            // when the rounds they start changed nothing)
            let kicks: &[(bool, &str)] = if scenario == "goal_question_dead_loop" {
                &[(false, "prompt"), (false, "prompt"), (false, "prompt")]
            } else {
                &[]
            };
            let tail: &[(bool, &str)] = match wait {
                None => &[(false, "ask")],
                Some(_) => &[(false, "ask"), (true, "ask")],
            };
            let want: Vec<(bool, &str)> = kicks.iter().chain(tail).copied().collect();
            assert_eq!(k, want, "{scenario} {wait:?}: {seen:?}");
            assert!(
                words.iter().all(|w| w.contains(&format!("Rule: {rule}."))),
                "{words:?}"
            );
            assert!(words.windows(2).all(|w| w[0] == w[1]), "{words:?}");
            assert_brake_end(&d, rule);
        }
    }

    // the brake inside a round: its last turn's prompt, then the plain stop; nothing at the seal is asked after a stop at a turn end
    let d = start("goal_command_polling_brake", Some(30)).await;
    let s = settings(&[
        ("AGENTD_GOAL_LOOK_EVERY_MS", "50"),
        ("AGENTD_GOAL_ROUND_WINDOW_S", "10"),
        ("AGENTD_GOAL_ROUND_MIN_CALLS", "3"),
    ]);
    let goal = GoalHook::for_engine_with_probe("cline", s, Arc::new(Idle)).unwrap();
    let spy = Arc::new(Votes {
        goal,
        seen: Mutex::new(Vec::new()),
    });
    run_modules(&d, vec![spy.clone() as Arc<dyn DirectHook>]).await;
    let seen = spy.seen.lock().unwrap().clone();
    let (k, _) = kinds(&seen);
    assert_eq!(k, [(false, "prompt"), (false, "stop")], "{seen:?}");
    assert_brake_end(&d, "round-no-progress");
}
