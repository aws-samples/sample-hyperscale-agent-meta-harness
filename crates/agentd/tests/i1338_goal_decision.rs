//! Issue 1338: a goal-loop run whose engine ends two rounds with the same `BLOCKED:` line that names options (a decision record in the
//! run's decisions folder, two option labels, or `either ... or`) asks the person to choose when the run has an answer window, also when
//! the run changed files, instead of ending on `blocked-twice`. The real `goal` module in the real driver against the fake ACP engine,
//! which plays the engine's goal plugin (`goal.json` of the `goal_decision_*` scenarios; the first prompt is served by `writes_files`, a
//! turn that changes a file and ends with a message), with the `decisions` module after it, as the product registers them. A line that
//! names no options, a run with no window or a window of 0, an expired window and the person's finish end the run with the brake's words.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::config::Config;
use agentd::direct::Deps;
use agentd::direct::decisions::DecisionsHook;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::goal::state::{GoalState, read_state};
use agentd::direct::hooks::{DirectHook, Hooks, Shutdown, StartupCtx, TurnEnd, TurnVote};
use common::plugin_folder;
use direct_support::{Answer, CfgEdit, Direct, Opts, PROMPT};
use harness_protocol::direct::{DirectOutcome, DirectSummary, InstructAction};
use harness_protocol::envelope::{EventType, Payload};
use harness_protocol::runtime::InvocationResponse;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The line of `goal_decision_labels`: two option labels (the issue's first line, with the commits named in words).
const LABELS_LINE: &str = "BLOCKED: goal check 4 (no change under dante/) contradicts S3/T1 (@metrics.initialize must be on the handlers in dante/*/main.py); the owner must choose option A (revert the two handler commits) or option B (keep them and drop check 4), see .ham/decisions/dante-handler-edits.md";
/// The line of `goal_decision_record`: a decision record the run wrote, and `either ... or` (the issue's second line).
const RECORD_LINE: &str = "BLOCKED: check 4 needs your pick in .ham/decisions/unit3-pending-file.md: either allow the two-line change to the shared test/standards/gate.test.js here, or have a shared-layer run make it; then test/standards/pending/unit-3.json can be deleted.";
/// The record `goal_decision_record` writes in its first round.
const RECORD_PATH: &str = ".ham/decisions/unit3-pending-file.md";
/// The person's answer.
const SAY: &str = "Allow the two-line change here.";

fn settings() -> GoalSettings {
    settings_with(&[])
}

/// [`settings`] with the values of `over` in place of the ones it names.
fn settings_with(over: &[(&str, &str)]) -> GoalSettings {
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
    for (k, v) in over {
        m.insert((*k).to_string(), (*v).to_string());
    }
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// The config of a run with an answer window: no margin before the deadline and a smallest window of a second, as `direct_input.rs` has it.
fn tuned() -> Option<CfgEdit> {
    Some(Box::new(|c: &mut Config| {
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
    }))
}

async fn start(scenario: &'static str, wait_s: Option<u32>) -> Direct {
    Direct::start(Opts {
        scenario,
        timeout_s: 120,
        input_wait_s: wait_s,
        edit_cfg: tuned(),
        ..Opts::default()
    })
    .await
}

/// The `decisions` module of the product, made with the run's own module environment when the run starts (its events go to the run's
/// recorder), and asked after the goal module, as `Hooks::standard` orders them.
#[derive(Default)]
struct Decisions(OnceLock<DecisionsHook>);

impl DirectHook for Decisions {
    fn name(&self) -> &'static str {
        "decisions"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        let hook = self.0.get_or_init(|| DecisionsHook::new(ctx.env));
        hook.on_startup(ctx)
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        match self.0.get() {
            Some(hook) => hook.on_turn_end(end),
            None => Box::pin(std::future::ready(TurnVote::Done)),
        }
    }

    fn on_shutdown<'a>(&'a self, end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        match self.0.get() {
            Some(hook) => hook.on_shutdown(end),
            None => Box::pin(std::future::ready(())),
        }
    }

    fn before_decision_question(&self) {
        if let Some(hook) = self.0.get() {
            hook.before_decision_question();
        }
    }
}

/// The run with the goal module and the decisions module after it.
async fn run_goal(d: &Direct) -> InvocationResponse {
    run_goal_with(d, settings()).await
}

/// [`run_goal`] with the goal module's settings `goal_settings`.
async fn run_goal_with(d: &Direct, goal_settings: GoalSettings) -> InvocationResponse {
    let goal = GoalHook::for_engine("cline", goal_settings).expect("the plugin folder");
    let modules: Vec<Arc<dyn DirectHook>> = vec![goal, Arc::new(Decisions::default())];
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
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

/// The end of a run as the person sees it: outcome, detail, label and the summary's `goalStop`.
fn end_of(s: &DirectSummary) -> (DirectOutcome, Option<String>, String, Option<String>) {
    (
        s.outcome,
        s.detail.clone(),
        s.label.clone(),
        s.goal_stop.as_ref().map(|g| g.rule.clone()),
    )
}

/// The brake's end of `blocked-twice`: the harness's words that quote the engine's line, `stopped_other`, the label that says the harness
/// ended the run and the rule in `goalStop`.
fn assert_blocked_end(d: &Direct, line: &str) -> DirectSummary {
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
    assert!(
        detail.ends_with(&format!("Rule: blocked-twice. Its words: \"{line}\"")),
        "{detail}"
    );
    assert!(
        s.label
            .starts_with("Cline stopped: the harness ended the run ("),
        "{}",
        s.label
    );
    assert_eq!(s.label, s.outcome.label_for(s.detail.as_deref()));
    assert_eq!(
        s.goal_stop.as_ref().map(|g| g.rule.as_str()),
        Some("blocked-twice")
    );
    s
}

/// One question with the reason word `decision`, whose words name the engine and say what the person can do, and whose evidence carries
/// the engine's last message and the changed files.
fn assert_one_decision(d: &Direct, line: &str) -> Value {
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
    assert_eq!(q["reason"], "decision", "{q}");
    assert_eq!(q["title"], "Cline asks you to choose", "{q}");
    assert!(
        q["text"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Needs your input: Cline asks you to choose ("),
        "{q}"
    );
    let words = q["question"].as_str().unwrap_or_default();
    for want in [
        "Cline",
        "options",
        "decision record",
        "`ham say`",
        "`ham finish`",
    ] {
        assert!(words.contains(want), "{want}: {q}");
    }
    assert!(
        q["evidence"]["filesChanged"].as_u64().unwrap_or(0) >= 1,
        "{q}"
    );
    assert!(q["filesTotal"].as_u64().unwrap_or(0) >= 1, "{q}");
    assert!(
        q["files"]
            .as_array()
            .is_some_and(|f| f.iter().any(|p| p == "src/calc.py")),
        "{q}"
    );
    assert!(
        q["lastMessage"].as_str().unwrap_or_default().contains(line),
        "{q}"
    );
    assert_eq!(q["canContinue"], true, "{q}");
    q
}

// ---- the question ---------------------------------------------------------------------------------------------------------------------

/// Changed files and the same options line twice: one question, reason `decision`, with the actions of the `no_changes` question; the run
/// waits for the window before it ends.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_changed_files_and_the_same_options_line_twice_open_one_decision_question_and_the_run_waits()
 {
    // the actions of the question a stop that changed no file asks, in the same rig
    let plain = start("goal_question_blocked", Some(1)).await;
    run_goal(&plain).await;
    let no_changes = questions(&plain);
    assert_eq!(no_changes.len(), 1, "{:?}", plain.aws.progress_kinds());
    assert_eq!(no_changes[0]["reason"], "no_changes");

    let d = start("goal_decision_labels", Some(2)).await;
    let t0 = Instant::now();
    run_goal(&d).await;
    let q = assert_one_decision(&d, LABELS_LINE);
    assert_eq!(q["options"], no_changes[0]["options"], "{q}");
    assert_eq!(q["blocking"], true, "{q}");
    assert_eq!(q["waitS"], 2, "{q}");
    // the run waited for the answer until the window ended
    assert!(t0.elapsed() >= Duration::from_secs(2), "{:?}", t0.elapsed());
    assert_eq!(life(&d), ["needs-input", "input-closed"]);
    let s = d.summary();
    assert_eq!(s.interventions.len(), 1, "{s:?}");
    assert_eq!(s.interventions[0].reason, "decision");
    assert_eq!(s.interventions[0].outcome, "expired");
    // the brake is reported once
    assert_eq!(brakes(&d).len(), 1, "{:?}", phases(&d));
    assert_eq!(brakes(&d)[0]["rule"], "blocked-twice");
}

/// A goal stage that changed no file and whose `BLOCKED:` line names options asks with the word `decision` too (before issue 1338 it said
/// `no_changes`): `goal_decision_no_changes` is the line of `goal_decision_labels` after a first prompt that changed nothing
/// (`gave_up_no_change`). The actions are the ones of the `no_changes` question.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_a_stage_that_changed_no_file_and_names_options_asks_with_the_word_decision() {
    let plain = start("goal_question_blocked", Some(1)).await;
    run_goal(&plain).await;
    let no_changes = questions(&plain);
    assert_eq!(no_changes.len(), 1, "{:?}", plain.aws.progress_kinds());
    let d = start("goal_decision_no_changes", Some(1)).await;
    run_goal(&d).await;
    let q = questions(&d);
    assert_eq!(q.len(), 1, "{:?}", d.aws.progress_kinds());
    let q = q[0].clone();
    assert_eq!(q["reason"], "decision", "{q}");
    assert_eq!(q["title"], "Cline asks you to choose", "{q}");
    assert_eq!(q["filesTotal"], 0, "{q}");
    assert!(
        q["lastMessage"]
            .as_str()
            .unwrap_or_default()
            .contains(LABELS_LINE),
        "{q}"
    );
    assert_eq!(q["options"], no_changes[0]["options"], "{q}");
    let s = d.summary();
    assert_eq!(s.git.files_changed, 0, "the stage changed no file");
    assert_eq!(s.interventions.len(), 1, "{s:?}");
    assert_eq!(s.interventions[0].reason, "decision");
}

/// The run's decision record reaches the stage (`decision.records`) before the question opens, so `ham decisions` lists it while the run
/// waits.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_the_decision_records_event_comes_before_the_question() {
    let d = start("goal_decision_record", Some(2)).await;
    run_goal(&d).await;
    assert_one_decision(&d, RECORD_LINE);
    let all = d.aws.envelopes();
    let records: Vec<(usize, String, Value)> = all
        .iter()
        .enumerate()
        .filter(|(_, e)| e.event_type == EventType::DecisionRecords)
        .map(|(i, e)| match &e.payload {
            Payload::Inline { value } => (i, e.event_id.clone(), value.clone()),
            other => panic!("not inline: {other:?}"),
        })
        .collect();
    assert!(!records.is_empty(), "{:?}", d.aws.progress_kinds());
    let (at, id, value) = records[0].clone();
    assert_eq!(value["records"][0]["path"], RECORD_PATH, "{value}");
    assert!(
        value["records"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Question: "),
        "{value}"
    );
    let (question_id, _) = d.aws.progress("needs-input").remove(0);
    let question_at = all.iter().position(|e| e.event_id == question_id).unwrap();
    assert!(
        at < question_at,
        "decision.records at {at}, needs-input at {question_at}"
    );
    assert!(id < question_id, "{id} does not sort before {question_id}");
}

/// The order is structural, not the luck of a wait: with no settle after a round (`AGENTD_GOAL_SETTLE_MS=0`) and the record written in the
/// last round, after the goal module's last wait (`goal_decision_late_record`), the record still reaches the stage before the question.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_the_decision_records_event_comes_before_the_question_with_no_settle_and_a_late_record()
 {
    let d = start("goal_decision_late_record", Some(2)).await;
    run_goal_with(
        &d,
        settings_with(&[
            ("AGENTD_GOAL_SETTLE_MS", "0"),
            ("AGENTD_GOAL_POLL_MS", "2000"),
        ]),
    )
    .await;
    assert_one_decision(&d, RECORD_LINE);
    let all = d.aws.envelopes();
    let (question_id, _) = d.aws.progress("needs-input").remove(0);
    let question_at = all.iter().position(|e| e.event_id == question_id).unwrap();
    let records_at = all
        .iter()
        .position(|e| e.event_type == EventType::DecisionRecords)
        .unwrap_or(usize::MAX);
    assert!(
        records_at < question_at,
        "TRIGGER PRESENT: the question opened before decision.records (records at {records_at}, needs-input at {question_at}): {:?}",
        d.aws.progress_kinds()
    );
}

/// A module that stops on a choice at the first turn end, as the goal module does once its drain is over: it writes the run's decision
/// record just before it votes (a record written after the last wait) and votes [`TurnVote::StopUnlessAsked`], so no wait gives the modules
/// after it a turn end of their own.
#[derive(Default)]
struct StopsOnAChoice {
    repo: OnceLock<std::path::PathBuf>,
    asked: std::sync::atomic::AtomicBool,
}

impl DirectHook for StopsOnAChoice {
    fn name(&self) -> &'static str {
        "goal"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        let _ = self.repo.set(ctx.repo.to_path_buf());
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        let vote = if self.asked.swap(true, std::sync::atomic::Ordering::SeqCst) {
            TurnVote::Done
        } else {
            let repo = self.repo.get().expect("the module started");
            let folder = repo.join(".ham/decisions");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("unit3-pending-file.md"),
                "Question: May this unit change the shared gate test?\nOptions:\n- allow\n- shared\n",
            )
            .unwrap();
            TurnVote::StopUnlessAsked {
                detail: "Cline ended 2 rounds in a row with the same last line.".to_string(),
            }
        };
        Box::pin(std::future::ready(vote))
    }

    fn asks_to_choose(&self) -> bool {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The order of the record and the question rests on no wait: a module before the decisions module stops on a choice at the first turn
/// end, after it wrote the record, so the decisions module is not asked at that turn end; the driver still has the record reach the stage
/// before the question opens.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_the_decision_records_event_comes_before_the_question_when_no_wait_came_after_the_record()
 {
    let d = start("writes_files", Some(2)).await;
    let modules: Vec<Arc<dyn DirectHook>> = vec![
        Arc::new(StopsOnAChoice::default()),
        Arc::new(Decisions::default()),
    ];
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let q = questions(&d);
    assert_eq!(q.len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(q[0]["reason"], "decision", "{}", q[0]);
    let all = d.aws.envelopes();
    let (question_id, _) = d.aws.progress("needs-input").remove(0);
    let question_at = all.iter().position(|e| e.event_id == question_id).unwrap();
    let records_at = all
        .iter()
        .position(|e| e.event_type == EventType::DecisionRecords)
        .unwrap_or(usize::MAX);
    assert!(
        records_at < question_at,
        "TRIGGER PRESENT: the question opened before decision.records (records at {records_at}, needs-input at {question_at})"
    );
}

// ---- the answer: the same session, the goal set again, the loop goes on ------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1338_an_answer_goes_into_the_same_session_sets_the_goal_again_and_the_run_can_end_reported_done()
 {
    let d = start("goal_decision_record", Some(30)).await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(SAY),
    );
    run_goal(&d).await;
    assert_one_decision(&d, RECORD_LINE);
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
    let gate = std::fs::read_to_string(d.worktree().join("test/standards/gate.test.js")).unwrap();
    assert!(gate.contains("the owner allowed"), "{gate}");
    assert_eq!(s.interventions.len(), 1);
    assert_eq!(s.interventions[0].reason, "decision");
    assert_eq!(s.interventions[0].outcome, "answered");
    assert_eq!(
        state(&d),
        cleared(),
        "the plugin removed the completed goal"
    );
}

/// An answer that asks for a fresh session: the new session's first prompt says why the earlier one stopped in the words of the question
/// on a choice, not in the words of a stop that changed no file, and the fresh session keeps `no_changes` as its reason.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_a_fresh_session_after_a_decision_question_is_told_the_choice() {
    let d = Direct::start(Opts {
        scenario: "goal_decision_labels",
        timeout_s: 120,
        input_wait_s: Some(30),
        engine_env: vec![
            ("FAKE_ACP_NEW_SESSION_SCENARIO", "fresh_session_done".into()),
            ("FAKE_ACP_RESTART_SCENARIO", "fresh_session_done".into()),
        ],
        edit_cfg: tuned(),
        ..Opts::default()
    })
    .await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::NewSessionWithPrompt).text(SAY),
    );
    run_goal(&d).await;
    // the scenario's rounds play again in the new session, so its brake asks again; the first question is the one answered
    let q = questions(&d);
    assert!(!q.is_empty(), "{:?}", d.aws.progress_kinds());
    assert!(q.iter().all(|q| q["reason"] == "decision"), "{q:?}");
    let s = d.summary();
    assert_eq!(s.fresh_sessions.len(), 1, "{s:?}");
    assert_eq!(s.fresh_sessions[0].reason, "no_changes");
    let prompts = d.prompts_received();
    let fresh = prompts
        .iter()
        .find(|p| p.contains(SAY) && *p != SAY)
        .unwrap_or_else(|| panic!("no fresh-session prompt: {prompts:?}"));
    assert!(fresh.contains("Cline asks you to choose. "), "{fresh}");
    assert!(
        !fresh.contains("Cline ended without changing files"),
        "{fresh}"
    );
}

// ---- the brake's end where nobody can or does choose ---------------------------------------------------------------------------------

/// The options line with no window, with a window of 0 and with a window nobody answers ends alike, with the brake's words: the same
/// outcome, detail, label and `goalStop` as the run with no window, which is how the base ends this scenario.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_with_no_window_a_window_of_0_or_an_expired_window_the_options_line_ends_with_the_brakes_words()
 {
    let scenario = "goal_decision_labels";
    let base = start(scenario, None).await;
    run_goal(&base).await;
    assert!(
        questions(&base).is_empty(),
        "{:?}",
        base.aws.progress_kinds()
    );
    let want = end_of(&assert_blocked_end(&base, LABELS_LINE));

    let zero = start(scenario, Some(0)).await;
    run_goal(&zero).await;
    assert!(
        questions(&zero).is_empty(),
        "{:?}",
        zero.aws.progress_kinds()
    );
    assert!(life(&zero).is_empty(), "{:?}", life(&zero));
    assert_eq!(end_of(&assert_blocked_end(&zero, LABELS_LINE)), want);
    assert_eq!(zero.prompts_received(), [PROMPT.to_string()]);

    let d = start(scenario, Some(2)).await;
    let t0 = Instant::now();
    run_goal(&d).await;
    assert!(t0.elapsed() >= Duration::from_secs(2), "{:?}", t0.elapsed());
    assert_one_decision(&d, LABELS_LINE);
    assert_eq!(life(&d), ["needs-input", "input-closed"]);
    let s = assert_blocked_end(&d, LABELS_LINE);
    assert_eq!(end_of(&s), want);
    assert_eq!(s.interventions.len(), 1);
    assert_eq!(s.interventions[0].outcome, "expired");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    // the engine's loop stays stopped, and the brake is reported once
    assert_eq!(state(&d), cleared());
    assert_eq!(brakes(&d).len(), 1, "{:?}", phases(&d));
}

/// The person's finish ends the run with the brake's words, as the run with no window ends.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_finish_after_a_decision_question_ends_with_the_brakes_words() {
    let base = start("goal_decision_record", None).await;
    run_goal(&base).await;
    let want = end_of(&assert_blocked_end(&base, RECORD_LINE));

    let d = start("goal_decision_record", Some(30)).await;
    d.aws
        .instruct_on("needs-input", Answer::new(InstructAction::Finish));
    run_goal(&d).await;
    assert_one_decision(&d, RECORD_LINE);
    assert_eq!(life(&d), ["needs-input", "input-received", "input-closed"]);
    let s = assert_blocked_end(&d, RECORD_LINE);
    assert_eq!(end_of(&s), want);
    assert_eq!(s.interventions[0].outcome, "finish");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    assert_eq!(state(&d), cleared());
}

/// Only the line decides: after changed files a line that names no options asks nothing, also when the run wrote a decision record and
/// has a window, and ends with the brake's words; the options line of the same kind of run asks.
#[tokio::test(flavor = "multi_thread")]
async fn i1338_only_a_blocked_line_that_names_options_asks_after_changed_files() {
    let none = start("goal_decision_no_options", Some(30)).await;
    run_goal(&none).await;
    assert!(
        questions(&none).is_empty(),
        "{:?}",
        none.aws.progress_kinds()
    );
    assert_blocked_end(&none, "BLOCKED: need the API key");
    assert_eq!(none.prompts_received(), [PROMPT.to_string()]);
    assert!(
        none.worktree()
            .join(".ham/decisions/api-access.md")
            .is_file(),
        "the run wrote its record"
    );

    let some = start("goal_decision_labels", Some(1)).await;
    run_goal(&some).await;
    assert_one_decision(&some, LABELS_LINE);
}
