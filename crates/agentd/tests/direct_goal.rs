//! The goal loop, whole: the real `goal` module in the real driver against the fake ACP engine, which
//! emulates the engine's goal plugin and the harness's observer (`goal.json` in a scenario directory: after the first prompt the engine goes
//! on by itself with follow-up rounds, writes the rounds log and the state file, ignores `session/cancel`, queues a prompt that arrives
//! during a round, and counts a call of the completion tool only after a verification round, as the plugin does). The scenarios are the
//! offline versions of the fit study's 27: loop until the goal is complete, BLOCKED twice, a
//! text-only stall, rounds that change nothing, a loop that dies, a runaway, a user's message during a round, the user's cancel, the silence
//! limit, a goal the engine never claims, a missing observer, a call that came too early, and a plugin folder that does not match its lock.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::config::Config;
use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::files::place_plugins;
use agentd::direct::goal::rounds::POLL_BYTES;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::goal::state::{GoalState, pending_state, read_state, write_state};
use agentd::direct::hooks::{DirectHook, Event, Hooks, StartupCtx, TurnEnd, TurnVote, Wire};
use agentd::logging::MemoryLog;
use common::plugin_folder;
use direct_support::{CfgEdit, Direct, Opts, PROMPT};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::common::Usage;
use harness_protocol::direct::{DirectAttemptKind, DirectAttemptResult, DirectOutcome};
use harness_protocol::runtime::{InvocationResponse, TurnOutcome};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// The settings of a test: a plugin folder like the image's (`common::plugin_folder`) and times short enough to run in seconds.
fn settings_at(plugin_dir: &Path, extra: &[(&str, &str)]) -> GoalSettings {
    let mut m: BTreeMap<String, String> = [
        ("AGENTD_GOAL_PLUGIN_DIR", plugin_dir.display().to_string()),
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

fn settings(extra: &[(&str, &str)]) -> GoalSettings {
    settings_at(&plugin_folder(), extra)
}

async fn run_with_modules(d: &Direct, modules: Vec<Arc<dyn DirectHook>>) -> InvocationResponse {
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

async fn run_goal(
    d: &Direct,
    s: GoalSettings,
    others: Vec<Arc<dyn DirectHook>>,
) -> InvocationResponse {
    let goal = GoalHook::for_engine("cline", s).expect("the plugin folder is in the repository");
    let mut modules: Vec<Arc<dyn DirectHook>> = vec![goal];
    modules.extend(others);
    run_with_modules(d, modules).await
}

async fn start(scenario: &'static str) -> Direct {
    Direct::start(Opts {
        scenario,
        timeout_s: 60,
        ..Opts::default()
    })
    .await
}

/// The lines of the observer's log, as the engine wrote them.
fn rounds(d: &Direct) -> Vec<serde_json::Value> {
    std::fs::read_to_string(
        d.agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
    )
    .unwrap_or_default()
    .lines()
    .map(|l| serde_json::from_str(l).unwrap())
    .collect()
}

fn count_ev(d: &Direct, ev: &str) -> usize {
    rounds(d).iter().filter(|r| r["ev"] == ev).count()
}

fn state(d: &Direct) -> GoalState {
    read_state(&d.agent_data().join("data/plugins/goal/goals.json"))
}

/// The phases of the `goal-loop` progress events, in order.
fn phases(d: &Direct) -> Vec<String> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v["phase"].as_str().unwrap().to_string())
        .collect()
}

fn cancels_written(d: &Direct) -> usize {
    d.fake_engine_log()
        .lines()
        .filter(|l| *l == "notification session/cancel")
        .count()
}

fn detail(d: &Direct) -> String {
    d.summary().detail.clone().unwrap_or_default()
}

/// The number in "... N rounds in a row ...".
fn rounds_in_a_row(detail: &str) -> u32 {
    let before = detail.split(" rounds in a row").next().unwrap();
    before.rsplit(' ').next().unwrap().parse().unwrap()
}

const FIRST_MESSAGE: &str = "Added percent_change with tests.";

// ---- the loop runs until the goal is complete --------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_loop_runs_until_the_engine_completes_the_goal_and_the_run_ends_with_the_engines_own_words()
 {
    let d = start("goal_loop_passes").await;
    let resp = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    // the engine's last message is the run's message, not the first prompt's
    assert_eq!(
        s.cline_message.as_deref(),
        Some("Goal marked complete."),
        "{}",
        d.fake_engine_log()
    );
    // ONE prompt went to the engine: the rest of the work was the engine's own loop
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    // TRIGGER PRESENT: the engine looped by itself (three rounds), which a run without the module does not (see the goal-off case)
    assert_eq!(
        (count_ev(&d, "start"), count_ev(&d, "end")),
        (3, 3),
        "{:?}",
        rounds(&d)
    );
    // the plugin removed the goal when it was completed
    assert_eq!(
        state(&d),
        GoalState::Seen {
            pending: false,
            active: 0
        }
    );
    assert_eq!(
        cancels_written(&d),
        0,
        "the loop's rounds ignore session/cancel: it is not used to end a loop"
    );
    let p = phases(&d);
    assert_eq!(p.first().map(String::as_str), Some("on"), "{p:?}");
    assert_eq!(p.last().map(String::as_str), Some("done"), "{p:?}");
    // the events carry their numbers and words as fields, so a screen need not read the sentences
    let events: Vec<_> = d
        .aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    let rounds_seen: Vec<_> = events.iter().filter(|v| v["phase"] == "round").collect();
    assert!(!rounds_seen.is_empty(), "{events:?}");
    assert!(
        rounds_seen
            .iter()
            .all(|v| v["rounds"].as_u64().is_some_and(|n| n >= 1) && v["status"].is_string()),
        "{rounds_seen:?}"
    );
    let done = events.iter().find(|v| v["phase"] == "done").unwrap();
    assert_eq!(done["summary"], "all done", "{done}");
}

/// Issue 885: the round counter's sentence in the worker's log and in the event says "1 round ended" for one round, as the run screen
/// does, and "N rounds ended" for more. The module writes one event for the rounds one look reads (`round_note`), so the scenario must let
/// each end line be read alone: `goal_loop_counts_changed_files` keeps 400 ms of silence after each start of the engine's own rounds, far
/// longer than the 20 ms between two looks (issue 1110). In `goal_helper_returns` the second round ended 20 ms after the first, and a look
/// that came later than that (a loaded machine) read both and wrote one event of 2 rounds and none of 1.
#[tokio::test(flavor = "multi_thread")]
async fn the_round_counter_says_one_round_in_the_singular_and_more_rounds_in_the_plural() {
    let d = start("goal_loop_counts_changed_files").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    let rounds_seen: Vec<_> = d
        .aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == "round")
        .collect();
    assert!(
        rounds_seen.iter().any(|v| v["rounds"] == 1),
        "{rounds_seen:?}"
    );
    assert!(
        rounds_seen
            .iter()
            .any(|v| v["rounds"].as_u64().is_some_and(|n| n > 1)),
        "{rounds_seen:?}"
    );
    for v in &rounds_seen {
        let n = v["rounds"].as_u64().unwrap();
        let noun = if n == 1 { "round" } else { "rounds" };
        let want = format!(
            "Goal loop: {n} {noun} ended, the last one {}.",
            v["status"].as_str().unwrap()
        );
        assert_eq!(v["text"], want.as_str(), "{v}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_plugin_and_the_observer_are_placed_read_only_with_the_plugin_mode_set_and_the_goal_written_before_the_first_prompt()
 {
    let d = start("goal_loop_passes").await;
    let plugins = plugin_folder();
    let _ = run_goal(&d, settings_at(&plugins, &[]), vec![]).await;
    let config = d.agent_data().join("config/plugins");
    for rel in [
        "goal/index.js",
        "goal/package.json",
        "goal/LICENSE",
        "goal/NOTICE",
        "goal/PROVENANCE",
        "harness-rounds/index.js",
        "harness-rounds/package.json",
    ] {
        let placed = config.join(rel);
        assert_eq!(
            std::fs::read(&placed).unwrap(),
            std::fs::read(plugins.join(rel)).unwrap(),
            "{rel}"
        );
        assert_eq!(
            std::fs::metadata(&placed).unwrap().permissions().mode() & 0o777,
            0o444,
            "{rel}"
        );
    }
    for dir in ["goal", "harness-rounds", "."] {
        assert_eq!(
            std::fs::metadata(config.join(dir))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o555,
            "{dir}"
        );
    }
    assert!(
        d.engine_probe().contains("CLINE_PLUGIN_MODE=in_process"),
        "{}",
        d.engine_probe()
    );
    // the goal text the engine was given (the log of the fake engine keeps what it read from the state file at its first run)
    assert!(
        d.fake_engine_log().contains("goal claimed"),
        "{}",
        d.fake_engine_log()
    );
    // the user's first prompt went out as typed
    assert_eq!(d.prompts_received()[0], PROMPT);
    for dir in ["goal", "harness-rounds", "."] {
        std::fs::set_permissions(config.join(dir), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_check_is_fixed_and_checked_again_until_the_goal_is_complete() {
    let d = start("goal_loop_fixes_then_passes").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert_eq!(count_ev(&d, "end"), 4, "{:?}", rounds(&d));
    // the fix the engine made in round 2 is in the work tree the user receives
    let calc = std::fs::read_to_string(d.worktree().join("src/calc.py")).unwrap();
    assert!(calc.contains("fixed in round 2"), "{calc}");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_of_the_completion_tool_that_the_plugin_refused_is_not_a_done_claim() {
    let d = start("goal_early_claim_refused").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    // round 2 called the tool and was refused (`completed:false`); the run went on to round 4 where the plugin accepted it
    assert_eq!(count_ev(&d, "end"), 4, "{:?}", rounds(&d));
    assert!(
        d.fake_engine_log().contains("completion refused"),
        "{}",
        d.fake_engine_log()
    );
}

// ---- the brakes --------------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn two_identical_blocked_replies_end_the_run_and_the_engines_loop_is_stopped_by_clearing_its_goal()
 {
    let d = start("goal_blocked_twice").await;
    let resp = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    let detail = detail(&d);
    assert!(
        detail.starts_with("The harness ended the run: Cline reported the same blocker "),
        "{detail}"
    );
    assert!(
        detail.ends_with(
            " rounds in a row. Rule: blocked-twice. Its words: \"BLOCKED: need the API key\""
        ),
        "{detail}"
    );
    // rounds that end within one read of the log are counted together, so the count can pass the limit of 2
    assert!(rounds_in_a_row(&detail) >= 2, "{detail}");
    // the loop is stopped: a few rounds ran, not an endless number (the scenario repeats its last round for ever)
    let ends = count_ev(&d, "end");
    assert!((3..=40).contains(&ends), "{ends}");
    assert_eq!(
        state(&d),
        GoalState::Seen {
            pending: false,
            active: 0
        }
    );
    assert_eq!(cancels_written(&d), 0);
    let p = phases(&d);
    assert!(p.contains(&"brake".to_string()), "{p:?}");
    let brake = d
        .aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .find(|v| v["phase"] == "brake")
        .unwrap();
    assert_eq!(brake["rule"], "blocked-twice", "{brake}");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    // no label says the work is good
    for banned in ["verified", "tested", "gated", "evaluated"] {
        assert!(!detail.to_lowercase().contains(banned), "{detail}");
    }
    // the label of the card says the harness ended the run, from the outcome and the detail alone
    assert_eq!(s.label, s.outcome.label_for(s.detail.as_deref()));
    assert!(
        s.label.starts_with(
            "Cline stopped: the harness ended the run (Cline reported the same blocker "
        ),
        "{}",
        s.label
    );
    assert!(
        !s.label.contains("unknown stop reason") && !s.label.contains("BLOCKED"),
        "{}",
        s.label
    );
    // the final event of agentd carries the same label
    let ended = d.events_of(harness_protocol::envelope::EventType::TurnEnded);
    assert_eq!(
        ended.last().unwrap()["label"],
        s.label.as_str(),
        "{ended:?}"
    );
}

/// What the goal module does for the first prompt, with none of the brakes: it places the plugins and the goal and then holds the run open
/// for ever. The baseline that shows the scenarios would not end on their own.
struct NoBrake;

/// `NoBrake` asks to be asked again shortly while the driver's own clock read says that more than this is left of the run's time limit of
/// 5 s: half of it.
const NO_BRAKE_ASKS_AGAIN_ABOVE: std::time::Duration = std::time::Duration::from_millis(2_500);

/// How far past the time limit the last hold of `NoBrake` reaches. A driver that did not end that hold at the limit would end it this long
/// after the limit; the next question would find no time left, and the driver would end the run as its time limit there, so the
/// outcome alone does not show such a driver. `b902_a_hold_that_outlasts_the_time_left_ends_at_the_deadline_and_not_at_its_own_end` in
/// `direct_hold.rs` shows it on a stopped clock.
const NO_BRAKE_PAST_THE_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

impl DirectHook for NoBrake {
    fn name(&self) -> &'static str {
        "no-brake"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            place_plugins(
                &plugin_folder(),
                ctx.config_dir,
                &["goal", "harness-rounds"],
            )?;
            let state = ctx.data_dir.join("plugins/goal/goals.json");
            std::fs::create_dir_all(state.parent().unwrap()).map_err(|e| e.to_string())?;
            write_state(&state, &pending_state("goal", "2026-10-16T00:00:00Z"), None)
                .map_err(|e| e.to_string())?;
            ctx.engine_env
                .insert("CLINE_PLUGIN_MODE".into(), "in_process".into());
            Ok(())
        })
    }

    /// While more than half of the time limit is left (`TurnEnd::time_left`, the driver's own clock read), the module asks to be asked
    /// again after 50 ms, as the goal module does while the engine works. From then on it asks for one hold that outlasts the limit: the
    /// limit comes up inside that hold, and a hold ends at the limit as a prompt does (`driver::hold` returns `Watched::TimedOut`; the
    /// outcome is `stopped_timeout`). So a hold of this module ends near the limit only on a machine that stood still for more than two
    /// seconds at one question. A hold that ends just before the limit leaves the next question no time; the driver then asks no module
    /// (`driver::consult`) and ends the run as its time limit itself. Before that repair the run kept the outcome
    /// of the last answered prompt there, and with holds of 50 ms up to the limit this test met that end by chance of the clock.
    /// `ShortHolds` below holds that way again; this baseline keeps its one long hold.
    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        let left = end.time_left;
        Box::pin(async move {
            let until = if left > NO_BRAKE_ASKS_AGAIN_ABOVE {
                std::time::Duration::from_millis(50)
            } else {
                left + NO_BRAKE_PAST_THE_LIMIT
            };
            TurnVote::Wait { until }
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn trigger_present_without_the_brakes_the_blocked_scenario_never_ends_on_its_own() {
    let d = Direct::start(Opts {
        scenario: "goal_blocked_twice",
        timeout_s: 5,
        ..Opts::default()
    })
    .await;
    let _ = run_with_modules(&d, vec![Arc::new(NoBrake)]).await;
    // only the time limit ends the run, inside the module's last hold
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedTimeout,
        "{}",
        d.engine_trace()
    );
    assert!(count_ev(&d, "end") > 15, "{}", count_ev(&d, "end"));
}

/// `NoBrake` with the holds of the goal module: it asks to be asked again after 50 ms at every question, up to the run's time limit. So
/// the limit comes up inside a hold, while the modules are asked, or between the end of a hold and the next question.
struct ShortHolds(NoBrake);

impl DirectHook for ShortHolds {
    fn name(&self) -> &'static str {
        "short-holds"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        self.0.on_startup(ctx)
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async {
            TurnVote::Wait {
                until: std::time::Duration::from_millis(50),
            }
        })
    }
}

/// A run that is held 50 ms at a time ends as its time limit wherever the limit falls, and the engine is told once. Before, a
/// limit that fell between the end of a hold and the next question's clock read left the run the outcome of its first prompt
/// (`reported_done`) and nothing told the engine; this test met that by chance of the clock.
#[tokio::test(flavor = "multi_thread")]
async fn b902_holds_of_50_ms_up_to_the_time_limit_end_the_run_as_its_time_limit() {
    let d = Direct::start(Opts {
        scenario: "goal_blocked_twice",
        timeout_s: 5,
        ..Opts::default()
    })
    .await;
    let _ = run_with_modules(&d, vec![Arc::new(ShortHolds(NoBrake))]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedTimeout,
        "{}",
        d.engine_trace()
    );
    assert_eq!(
        cancels_written(&d),
        1,
        "the engine is told once that the run is over: {}",
        d.engine_trace()
    );
    assert!(count_ev(&d, "end") > 15, "{}", count_ev(&d, "end"));
}

#[tokio::test(flavor = "multi_thread")]
async fn three_text_only_rounds_with_an_unchanged_tree_end_the_run() {
    let d = start("goal_text_only_stall").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    let detail = detail(&d);
    assert!(
        detail.starts_with("The harness ended the run: "),
        "{detail}"
    );
    assert!(
        detail.ends_with(
            " rounds in a row had no tool call and changed no file. Rule: text-only-stall."
        ),
        "{detail}"
    );
    // rounds that end within one read of the log are counted together, so the count can pass the limit of 3
    assert!(rounds_in_a_row(&detail) >= 3, "{detail}");
    let ends = count_ev(&d, "end");
    assert!((4..=40).contains(&ends), "{ends}");
}

#[tokio::test(flavor = "multi_thread")]
async fn five_rounds_with_tool_calls_and_no_change_end_the_run() {
    let d = start("goal_idle_rounds").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    assert!(
        detail(&d).contains(
            " rounds in a row changed no file and brought nothing new. Rule: no-progress. Rounds "
        ),
        "{}",
        detail(&d)
    );
    assert!(rounds_in_a_row(&detail(&d)) >= 5, "{}", detail(&d));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loop_that_died_gets_one_continue_through_the_drivers_sender_and_runs_on() {
    let d = start("goal_dead_loop_then_done").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    // the second prompt of the run is the continue, sent as an instruction in the same session
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0], PROMPT);
    assert_eq!(prompts[1], agentd::direct::goal::KICK_PROMPT);
    assert!(phases(&d).contains(&"kick".to_string()), "{:?}", phases(&d));
    assert_eq!(d.engine_sessions().len(), 0, "no fresh session was needed");
}

/// The user can leave the sentence about work outside the checkout out of the goal prompts (`goal.outsideCheckoutNote: false` in the
/// request). The goal text the loop is armed with and the continue prompt both lose it; the rest of the prompts stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_turns_the_outside_sentence_off_gets_the_plain_continue_and_the_shorter_goal_text()
 {
    let d = Direct::start(Opts {
        scenario: "goal_dead_loop_then_done",
        timeout_s: 60,
        goal: Some(serde_json::json!({"enabled": true, "outsideCheckoutNote": false})),
        ..Opts::default()
    })
    .await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    let plain = agentd::direct::goal::kick_prompt(false);
    assert_eq!(prompts[1], plain);
    assert!(!prompts[1].to_lowercase().contains("outside this checkout"));
    assert!(phases(&d).contains(&"kick".to_string()), "{:?}", phases(&d));
    // TRIGGER PRESENT: the loop was armed with the goal text the request left the sentence out of: the run's prompt and the tail without
    // it.
    let bytes = agentd::direct::goal::settings::goal_from_prompt(
        PROMPT,
        &agentd::direct::goal::settings::strip_outside_note(
            agentd::direct::goal::settings::DEFAULT_GOAL_TEXT,
        ),
    )
    .expect("the test prompt gives a goal")
    .len();
    assert_eq!(
        bytes,
        PROMPT.trim().len()
            + 2
            + agentd::direct::goal::settings::strip_outside_note(
                agentd::direct::goal::settings::DEFAULT_GOAL_TEXT,
            )
            .len()
            - agentd::direct::goal::settings::GOAL_FIRST_SENTENCE.len()
            + "show when this goal is met".len()
            - "are the goal".len()
    );
    let armed = format!("goal text {bytes} bytes");
    assert!(
        d.log.lines().iter().any(|l| l.contains(&armed)),
        "{armed}: {:?}",
        d.log.lines()
    );
}

/// Issue 1439: the rounds the engine stops again and again (`goal_runaway_aborts`: one completed round, four that end aborted, then one that
/// calls the completion tool) each get a continue, and those continues count toward no stop: the dead-loop rule never ends the run, which
/// ends on the engine's claim.
#[tokio::test(flavor = "multi_thread")]
async fn a_runaway_whose_rounds_the_engine_stops_again_and_again_gets_continues_that_count_toward_no_stop_and_ends_on_its_claim()
 {
    let d = start("goal_runaway_aborts").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    let prompts = d.prompts_received();
    assert!(
        prompts
            .iter()
            .filter(|p| *p == agentd::direct::goal::KICK_PROMPT)
            .count()
            > 2,
        "{prompts:?}"
    );
    let brakes: Vec<_> = d
        .aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == "brake" && v["rule"] == "dead-loop")
        .collect();
    assert!(brakes.is_empty(), "{brakes:?}");
    assert!(phases(&d).contains(&"done".to_string()), "{:?}", phases(&d));
}

// ---- no loop ------------------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_never_claims_the_goal_runs_as_a_plain_run_and_the_module_says_so() {
    let d = start("goal_not_claimed").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert_eq!(s.cline_message.as_deref(), Some(FIRST_MESSAGE));
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    assert_eq!(phases(&d), ["off"]);
    let (_, off) = d.aws.progress("goal-loop").remove(0);
    assert!(
        off["text"]
            .as_str()
            .unwrap()
            .contains("did not claim the goal"),
        "{off}"
    );
    // nothing is left in the state file for a later session to claim
    assert_eq!(
        state(&d),
        GoalState::Seen {
            pending: false,
            active: 0
        }
    );
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.contains("direct turn goal loop off")),
        "{:?}",
        d.log.lines()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_goal_loop_off_a_run_is_what_it_was_no_plugin_no_state_file_one_prompt() {
    assert!(GoalHook::for_engine("cline", settings(&[("AGENTD_GOAL", "off")])).is_none());
    assert!(
        GoalHook::for_engine("fake-acp", settings(&[])).is_none(),
        "an engine with no goal plugin"
    );
    assert!(
        GoalHook::for_engine("cline", settings_at(Path::new("/nonexistent"), &[])).is_none(),
        "an image without the plugin folder"
    );
    let d = start("goal_loop_passes").await;
    let resp = run_with_modules(&d, vec![]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert_eq!(s.cline_message.as_deref(), Some(FIRST_MESSAGE));
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    assert!(!d.agent_data().join("config/plugins").exists());
    assert!(!d.agent_data().join("data/plugins").exists());
    assert!(!d.engine_probe().contains("CLINE_PLUGIN_MODE"));
    assert!(d.aws.progress("goal-loop").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_folder_that_does_not_match_its_lock_is_not_placed_and_the_run_goes_on_without_the_loop()
 {
    let d = start("goal_loop_passes").await;
    let changed_plugins = d.dir.join("plugins-changed");
    copy_dir(&plugin_folder(), &changed_plugins);
    std::fs::write(
        changed_plugins.join("goal/index.js"),
        "export default { name: 'goal', hooks: {} };\n",
    )
    .unwrap();
    let resp = run_goal(&d, settings_at(&changed_plugins, &[]), vec![]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    assert!(
        !d.agent_data().join("config/plugins").exists(),
        "nothing is placed when one file does not match"
    );
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.contains("direct turn goal loop off")
                && l.contains("goal/index.js does not match lock.json")),
        "{:?}",
        d.log.lines()
    );
    assert!(
        !d.agent_data().join("data/plugins/goal/goals.json").exists()
            || state(&d)
                != GoalState::Seen {
                    pending: true,
                    active: 0
                }
    );
}

fn copy_dir(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "build" {
            continue;
        }
        let dest = to.join(&name);
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&dest).unwrap();
            copy_dir(&entry.path(), &dest);
        } else {
            std::fs::create_dir_all(to).unwrap();
            std::fs::copy(entry.path(), &dest).unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_observers_log_the_done_claim_still_ends_the_run_after_a_quiet_engine_and_the_module_says_it_works_without_the_log()
 {
    let d = start("goal_no_observer").await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert!(rounds(&d).is_empty(), "the scenario writes no rounds log");
    assert!(
        phases(&d).contains(&"fallback".to_string()),
        "{:?}",
        phases(&d)
    );
}

// ---- a user's message, the user's cancel, the silence limit -------------------------------------------------------------------------------

/// A second module (the messages module's place in the order): votes one prompt at its first turn end.
struct Messenger {
    sent: AtomicBool,
    asks: AtomicU32,
}

impl DirectHook for Messenger {
    fn name(&self) -> &'static str {
        "messenger"
    }
    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            self.asks.fetch_add(1, Ordering::SeqCst);
            if self.sent.swap(true, Ordering::SeqCst) {
                TurnVote::Done
            } else {
                TurnVote::Prompt("Please also add a README line.".into())
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_users_message_during_the_loop_goes_out_once_through_the_one_sender_and_the_loop_goes_on_to_the_end()
 {
    let d = start("goal_user_message").await;
    let m = Arc::new(Messenger {
        sent: AtomicBool::new(false),
        asks: AtomicU32::new(0),
    });
    let _ = run_goal(&d, settings(&[]), vec![m.clone()]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    // the goal's own prompts and the user's message share the driver's sender: one prompt at a time, in order
    assert_eq!(
        d.prompts_received(),
        [
            PROMPT.to_string(),
            "Please also add a README line.".to_string()
        ]
    );
    // the engine queued the message behind the round in flight (its answer came at once) and the loop still ended with the goal complete
    assert!(
        d.fake_engine_log().contains("prompt queued during a round"),
        "{}",
        d.fake_engine_log()
    );
    assert_eq!(
        d.summary().cline_message.as_deref(),
        Some("Goal marked complete.")
    );
    assert!(
        m.asks.load(Ordering::SeqCst) >= 2,
        "the messages module is asked again while the goal module holds the run"
    );
}

/// Raises the user's cancel when the engine says a marker.
struct CancelOn {
    marker: &'static str,
    controls: Mutex<Option<Arc<agentd::events::TurnControls>>>,
}

impl DirectHook for CancelOn {
    fn name(&self) -> &'static str {
        "cancel-on"
    }
    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            *self.controls.lock().unwrap() = Some(ctx.env.controls.clone());
            Ok(())
        })
    }
    fn on_wire(&self, w: &Wire<'_>) {
        if w.msg.to_string().contains(self.marker)
            && let Some(c) = self.controls.lock().unwrap().clone()
        {
            c.deliver(&[PendingControl::Cancel]);
        }
    }
    fn on_event(&self, _e: &Event<'_>) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn the_users_cancel_during_a_round_stops_the_loop_by_clearing_the_goal_and_the_stop_is_the_users()
 {
    let d = start("goal_cancel_midloop").await;
    let c = Arc::new(CancelOn {
        marker: "ROUND-TWO-WORKING",
        controls: Mutex::new(None),
    });
    let resp = run_goal(&d, settings(&[]), vec![c]).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Cancelled,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedByUser);
    assert_eq!(cancels_written(&d), 1);
    assert_eq!(
        state(&d),
        GoalState::Seen {
            pending: false,
            active: 0
        },
        "the loop is told to stop: the round's own cancel is ignored by the engine"
    );
    // no round started after the cancel (the scenario would run on for ever)
    let starts = count_ev(&d, "start");
    assert!(starts <= 3, "{starts}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_round_that_goes_silent_ends_the_run_at_the_silence_limit_like_a_prompt_does() {
    let d = Direct::start(Opts {
        scenario: "goal_silent_round",
        timeout_s: 60,
        provider_silence_s: Some(2),
        edit_cfg: Some(Box::new(|c: &mut Config| c.direct.auto_sessions_max = 0)),
        ..Opts::default()
    })
    .await;
    let t0 = std::time::Instant::now();
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedSilence,
        "{}",
        d.engine_trace()
    );
    assert!(t0.elapsed().as_secs() < 40, "{:?}", t0.elapsed());
    // the silence ladder ran as for a prompt: a cancel at the stall (the loop's rounds ignore it), one resume sentence, a second silence
    // and the end; the stall is not the user's stop, so the loop is not told to stop (the engine is reaped with the run)
    assert_eq!(cancels_written(&d), 2, "{}", d.engine_trace());
    assert_eq!(d.prompts_received().len(), 2, "{:?}", d.prompts_received());
    assert!(
        d.aws
            .progress("goal-loop")
            .iter()
            .all(|(_, v)| v["phase"] != "brake"),
        "{:?}",
        phases(&d)
    );
}

#[test]
fn the_module_exists_only_for_an_engine_with_a_plugin_a_plugin_folder_and_the_switch_on() {
    assert!(GoalHook::for_engine("fake-acp", settings(&[])).is_none());
    assert!(GoalHook::for_engine("cline", settings(&[("AGENTD_GOAL", "off")])).is_none());
    let nowhere = settings_at(Path::new("/nonexistent/plugins"), &[]);
    assert!(GoalHook::for_engine("cline", nowhere).is_none());
    let hook = GoalHook::for_engine("cline", settings(&[])).unwrap();
    assert_eq!(hook.name(), "goal");
    assert!(format!("{hook:?}").contains("GoalHook"));
}

/// A fresh session (the saved conversation was rejected, so the harness starts session 2 by itself) has no goal: the engine claims goals
/// per session, so the module writes the goal again, and the new session claims it and finishes the loop.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_session_gets_the_goal_written_again_and_the_new_session_claims_it() {
    let d = Direct::start(Opts {
        scenario: "goal_fresh_session",
        timeout_s: 60,
        engine_env: vec![
            ("FAKE_ACP_NEW_SESSION_SCENARIO", "fresh_session_done".into()),
            ("FAKE_ACP_RESTART_SCENARIO", "fresh_session_done".into()),
        ],
        edit_cfg: Some(Box::new(|c| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = std::time::Duration::from_millis(10);
            c.direct.input_margin = std::time::Duration::ZERO;
            c.direct.input_min_window = std::time::Duration::from_secs(1);
        })),
        ..Opts::default()
    })
    .await;
    let resp = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    // TRIGGER PRESENT: the harness started a second session
    assert_eq!(s.fresh_sessions.len(), 1, "{s:?}\n{}", d.engine_trace());
    let p = phases(&d);
    assert!(p.contains(&"rearm".to_string()), "{p:?}");
    // the new session claimed the goal that was written again for it
    let log = d.fake_engine_log();
    assert!(
        log.contains("goal claimed for fake-session-0002"),
        "{log}\n{p:?}"
    );
    assert!(p.contains(&"done".to_string()), "{p:?}");
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
}

// ---- the brake inside one round --------------------------------------------------------------------

/// The label of a stop by the no-progress brake inside a round.
const POLLING_LABEL: &str = "Cline stopped: the harness ended the run (Cline made no progress in ";

fn brake_rule(d: &Direct) -> serde_json::Value {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .find(|v| v["phase"] == "brake")
        .expect("a brake event")["rule"]
        .clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn varied_polling_calls_inside_one_follow_up_round_end_the_run_with_a_label_that_says_no_progress()
 {
    let d = start("goal_round_polling").await;
    let t0 = std::time::Instant::now();
    let resp = run_goal(&d, settings(&[("AGENTD_GOAL_LOOK_EVERY_MS", "50")]), vec![]).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}\n{:?}\n{:#?}",
        d.engine_trace(),
        phases(&d),
        d.log.lines()
    );
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    assert!(s.label.starts_with(POLLING_LABEL), "{}", s.label);
    assert!(
        s.label
            .ends_with(" tool calls in a row: no file changed and no new text appeared)"),
        "{}",
        s.label
    );
    // TRIGGER PRESENT: the engine made the calls inside ONE follow-up round (the first run ended, the second never did) and they were varied
    assert_eq!(
        (count_ev(&d, "start"), count_ev(&d, "end")),
        (2, 1),
        "{:?}",
        rounds(&d)
    );
    assert!(s.tool_calls >= 40, "{}", s.tool_calls);
    let calls: std::collections::BTreeSet<_> = d
        .fake_engine_log()
        .lines()
        .filter(|l| l.starts_with("out ") && l.contains("\"sessionUpdate\":\"tool_call\""))
        .map(str::to_string)
        .collect();
    assert!(calls.len() >= 40, "{}", calls.len());
    assert_eq!(brake_rule(&d), "round-no-progress");
    assert_eq!(
        state(&d),
        GoalState::Seen {
            pending: false,
            active: 0
        }
    );
    assert_eq!(
        d.prompts_received(),
        [PROMPT.to_string()],
        "no continue was sent"
    );
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(25),
        "{:?}",
        t0.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn varied_polling_calls_inside_the_first_prompt_are_cancelled_and_end_the_run() {
    let d = start("goal_first_polling").await;
    let t0 = std::time::Instant::now();
    let resp = run_goal(&d, settings(&[("AGENTD_GOAL_LOOK_EVERY_MS", "50")]), vec![]).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}\n{:?}\n{:#?}",
        d.engine_trace(),
        phases(&d),
        d.log.lines()
    );
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    assert!(s.label.starts_with(POLLING_LABEL), "{}", s.label);
    // TRIGGER PRESENT: the 40 calls were the first prompt's own run, which would have held the run to its deadline of 60 s
    assert!(s.tool_calls >= 40, "{}", s.tool_calls);
    assert_eq!(cancels_written(&d), 1, "the open prompt was cancelled once");
    assert_eq!(brake_rule(&d), "round-no-progress");
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(25),
        "{:?}",
        t0.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_calls_that_come_with_a_changed_file_are_not_polling() {
    let d = start("goal_round_edits").await;
    let resp = run_goal(&d, settings(&[("AGENTD_GOAL_LOOK_EVERY_MS", "50")]), vec![]).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    // TRIGGER PRESENT: the same 40 varied calls as the polling scenario, and a file changed in the round
    assert!(s.tool_calls >= 40, "{}", s.tool_calls);
    assert!(d.worktree().join("notes/a.txt").exists());
    assert!(
        !phases(&d).contains(&"brake".to_string()),
        "{:?}",
        phases(&d)
    );
}

// ----: the usage of a run counts every engine run, not only the prompts that answered --------------------------------------------

/// One retry after a provider failure and the review round on, with the review's guard at the least the setting allows.
fn b824_stage() -> Option<CfgEdit> {
    Some(Box::new(|cfg: &mut Config| {
        cfg.direct.provider_retries = 1;
        cfg.direct.review_round = true;
        cfg.direct.review_guard = std::time::Duration::from_secs(60);
    }))
}

/// The tokens of one scripted run of `goal_usage_failed_prompt` (input without the cache tokens).
fn b824_run(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: output,
        cache_read_input_tokens: cache_read,
        cache_write_input_tokens: cache_write,
    }
}

fn b824_sum(runs: &[Usage]) -> Usage {
    runs.iter().fold(Usage::default(), |a, u| Usage {
        input_tokens: a.input_tokens + u.input_tokens,
        output_tokens: a.output_tokens + u.output_tokens,
        cache_read_input_tokens: a.cache_read_input_tokens + u.cache_read_input_tokens,
        cache_write_input_tokens: a.cache_write_input_tokens + u.cache_write_input_tokens,
    })
}

/// The owner's run of 2026-11-11 showed 67.6% of the metered cost: the prompt that ended in a provider error and the goal-loop round the engine
/// started between two prompts were left out, because the engine reports usage only in the answer of a prompt. Here the first prompt fails after
/// spending tokens, the resumed attempt answers, the engine's goal plugin runs one round with no prompt, and the review round answers: the usage
/// of the run is the sum of all four runs, in every class. The round waits 300 ms before its first update, as a real round waits for its
/// first model call: a run is matched to a prompt by when it ended, and the round must not end inside the moment the resume was answered.
#[tokio::test(flavor = "multi_thread")]
async fn b824_the_run_usage_counts_the_failed_prompt_the_goal_loop_round_and_the_review_round() {
    let d = Direct::start(Opts {
        scenario: "goal_usage_failed_prompt",
        timeout_s: 900,
        edit_cfg: b824_stage(),
        ..Opts::default()
    })
    .await;
    let resp = run_goal(&d, settings(&[]), vec![]).await;
    let failed = b824_run(3, 4100, 91_000, 21_000);
    let resumed = b824_run(5, 7300, 402_000, 31_000);
    let round = b824_run(4, 900, 120_000, 60_000);
    let review = b824_run(2, 1500, 150_000, 2500);
    let s = d.summary();

    // TRIGGER PRESENT: the first try failed and the resume answered, the engine ran a round of its own, the review round ran.
    let tries: Vec<_> = s.attempts.iter().map(|a| (a.kind, a.result)).collect();
    assert_eq!(
        tries,
        vec![
            (
                DirectAttemptKind::Prompt,
                DirectAttemptResult::ProviderError
            ),
            (DirectAttemptKind::Resume, DirectAttemptResult::Ok),
            (DirectAttemptKind::Instruction, DirectAttemptResult::Ok),
        ],
        "{:?}",
        s.attempts
    );
    let ends: Vec<String> = rounds(&d)
        .iter()
        .filter(|r| r["ev"] == "end")
        .map(|r| r["status"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        ends,
        ["failed", "completed", "completed", "completed"],
        "{:?}",
        rounds(&d)
    );
    assert_eq!(
        d.prompts_received().len(),
        3,
        "the prompt, the resume, the review: {:?}",
        d.prompts_received()
    );
    assert_eq!(
        s.review.as_ref().map(|r| r.status.as_str()),
        Some("ran"),
        "{:?}",
        s.review
    );

    let all = b824_sum(&[failed, resumed, round, review]);
    assert_eq!(
        s.usage,
        Some(all),
        "summary.json: the answered prompts alone are {:?}",
        b824_sum(&[resumed, review])
    );
    assert_eq!(
        resp.usage,
        Some(all),
        "turn-complete carries the same usage as the summary"
    );
}

/// The engine ends its first try by itself (`cancelled`, after spending tokens) and the harness resumes it: the ladder drops that answer, so
/// its tokens are not in what the prompts reported and come from the rounds log. The usage of the run is the sum of all four runs.
#[tokio::test(flavor = "multi_thread")]
async fn b824_the_run_usage_counts_a_try_the_engine_ended_itself_and_the_harness_resumed() {
    let d = Direct::start(Opts {
        scenario: "goal_usage_engine_stop",
        timeout_s: 900,
        edit_cfg: Some(Box::new(|cfg: &mut Config| {
            cfg.direct.provider_retries = 1;
            cfg.direct.engine_stop_resumes = 1;
            cfg.direct.review_round = true;
            cfg.direct.review_guard = std::time::Duration::from_secs(60);
        })),
        ..Opts::default()
    })
    .await;
    let resp = run_goal(&d, settings(&[]), vec![]).await;
    let stopped = b824_run(6, 2200, 60_000, 18_000);
    let resumed = b824_run(5, 7300, 402_000, 31_000);
    let round = b824_run(4, 900, 120_000, 60_000);
    let review = b824_run(2, 1500, 150_000, 2500);
    let s = d.summary();

    // TRIGGER PRESENT: the engine cancelled the first try itself and the resume answered; one round of its own; the review round ran.
    let tries: Vec<_> = s.attempts.iter().map(|a| (a.kind, a.result)).collect();
    assert_eq!(
        tries,
        vec![
            (
                DirectAttemptKind::Prompt,
                DirectAttemptResult::EngineCancelled
            ),
            (DirectAttemptKind::Resume, DirectAttemptResult::Ok),
            (DirectAttemptKind::Instruction, DirectAttemptResult::Ok),
        ],
        "{:?}",
        s.attempts
    );
    let ends: Vec<String> = rounds(&d)
        .iter()
        .filter(|r| r["ev"] == "end")
        .map(|r| r["status"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        ends,
        ["aborted", "completed", "completed", "completed"],
        "{:?}",
        rounds(&d)
    );
    assert_eq!(
        s.review.as_ref().map(|r| r.status.as_str()),
        Some("ran"),
        "{:?}",
        s.review
    );

    let all = b824_sum(&[stopped, resumed, round, review]);
    assert_eq!(
        s.usage,
        Some(all),
        "without the dropped try: {:?}",
        b824_sum(&[resumed, round, review])
    );
    assert_eq!(resp.usage, Some(all));
}

/// The engine time of the end line that [`WritesARunsEndAtTheLastAnswer`] writes: no engine's clock gives it, so it lies in
/// the window of no prompt.
const B824_TAIL_T: u64 = 9_000_000_000_000;

/// What [`WritesARunsEndAtTheLastAnswer`] kept.
#[derive(Clone, Debug)]
struct RunsEndWritten {
    /// The file's start and end lines before the module wrote, as `start <n>` and `end <n>`.
    file_before: Vec<String>,
    /// The number of the end it wrote: one above the highest end the file held.
    n: u64,
    /// The worker's lines for starts and ends of rounds when the engine process was reaped, as `start <n>` and `end <n>`;
    /// `None` until then.
    noted_at_the_reap: Option<Vec<String>>,
}

/// A module of the test that writes into the observer's file as the engine's user can. When the answer of the run's last
/// prompt has been read, it appends ONE end line with token counts and the engine time [`B824_TAIL_T`]: a run of the engine
/// that no prompt reported. The driver stands in this event meanwhile. The engine wrote the end of its last run before it
/// answered and has nothing left to run, so nothing else writes the file from here on.
///
/// When the engine process has been reaped, the module keeps the worker's lines so far. The driver raises that event after
/// the goal module's last look and right before it asks the modules for the usage outside the prompts, which is the goal
/// module's read at the run's end.
struct WritesARunsEndAtTheLastAnswer {
    log: Arc<MemoryLog>,
    rounds: PathBuf,
    last_prompt: u64,
    wrote: Mutex<Option<RunsEndWritten>>,
}

impl DirectHook for WritesARunsEndAtTheLastAnswer {
    fn name(&self) -> &'static str {
        "writes-a-runs-end-at-the-last-answer"
    }

    fn on_event(&self, event: &Event<'_>) {
        use agentd::direct::hooks::EngineStop;
        let mut wrote = self.wrote.lock().unwrap();
        match event {
            Event::PromptReplied(r) if u64::from(r.no) == self.last_prompt && wrote.is_none() => {
                let lines: Vec<serde_json::Value> = std::fs::read_to_string(&self.rounds)
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect();
                let file_before: Vec<String> = lines
                    .iter()
                    .filter_map(|r| Some(format!("{} {}", r["ev"].as_str()?, r["n"].as_u64()?)))
                    .collect();
                let highest_end = lines
                    .iter()
                    .filter(|r| r["ev"] == "end")
                    .filter_map(|r| r["n"].as_u64())
                    .max()
                    .unwrap_or(0);
                let n = highest_end + 1;
                let line = format!(
                    "{{\"ev\":\"end\",\"n\":{n},\"t\":{B824_TAIL_T},\"status\":\"completed\",\"inputTokens\":1207,\"outputTokens\":77,\"cacheReadTokens\":1000,\"cacheWriteTokens\":200}}\n"
                );
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&self.rounds)
                    .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()))
                    .unwrap();
                *wrote = Some(RunsEndWritten {
                    file_before,
                    n,
                    noted_at_the_reap: None,
                });
            }
            Event::EngineStopped(EngineStop::Reaped) => {
                if let Some(w) = wrote.as_mut()
                    && w.noted_at_the_reap.is_none()
                {
                    w.noted_at_the_reap = Some(b997_noted(&self.log.lines()));
                }
            }
            _ => {}
        }
    }
}

/// The read at the run's end adds the tokens it reads to the run's usage. No module is asked once the user's cancel is up, and
/// a hold that reaches the run's time limit ends the run: the end line of the round the engine was in then is read only by the
/// read at the run's end, and its tokens belong to the run's usage like those of every other run that no prompt reported.
///
/// The run is that of `b824_the_run_usage_counts_the_failed_prompt_the_goal_loop_round_and_the_review_round`. When its last
/// prompt is answered, a module of the test appends one end line with counts: a fifth run. The goal module has ended its looks
/// by then: the worker has no line for that end when the engine is reaped, so only the read at the run's end reads it. The
/// usage of the run is the sum of the four runs of the scenario and of the fifth.
#[tokio::test(flavor = "multi_thread")]
async fn b824_the_run_usage_counts_a_run_whose_end_only_the_read_at_the_runs_end_reads() {
    let d = Direct::start(Opts {
        scenario: "goal_usage_failed_prompt",
        timeout_s: 900,
        edit_cfg: b824_stage(),
        ..Opts::default()
    })
    .await;
    let at = Arc::new(WritesARunsEndAtTheLastAnswer {
        log: d.log.clone(),
        rounds: d
            .agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
        last_prompt: 3,
        wrote: Mutex::new(None),
    });
    let resp = run_goal(&d, settings(&[]), vec![at.clone() as Arc<dyn DirectHook>]).await;
    let log = d.log.lines();
    let file = b997_file_lines(&d);
    let lines = b997_round_lines(&log);
    let s = d.summary();
    let wrote = at.wrote.lock().unwrap().clone();
    println!(
        "b824 the read at the run's end: the module wrote {wrote:?}\nthe worker's lines {lines:#?}\nthe usage of the run {:?}",
        s.usage
    );

    // TRIGGER PRESENT: the module wrote at the answer of the last of three prompts, after the nine lines of the scenario, and
    // its line is the last line of the file.
    assert_eq!(
        d.prompts_received().len(),
        3,
        "TRIGGER PRESENT is not shown: the engine did not receive three prompts: {:?}\n{log:#?}",
        d.prompts_received()
    );
    let Some(wrote) = wrote else {
        panic!(
            "TRIGGER PRESENT is not shown: the module of the test did not write: the answer of prompt 3 was not seen\n{log:#?}"
        );
    };
    assert_eq!(
        wrote.file_before,
        [
            "start 1", "start 2", "end 1", "start 3", "end 2", "start 4", "end 3", "start 5",
            "end 4"
        ],
        "TRIGGER PRESENT is not shown: the observer's file was not that of the scenario when the module wrote\n{log:#?}"
    );
    assert_eq!(wrote.n, 5, "TRIGGER PRESENT is not shown: {wrote:?}");
    assert_eq!(
        file.last().map(String::as_str),
        Some("end 5"),
        "TRIGGER PRESENT is not shown: the module's line is not the last line of the observer's file: {file:?}\n{log:#?}"
    );
    // TRIGGER PRESENT: no look read the module's line. When the engine was reaped, after the goal module's last look and
    // before the read at the run's end, the worker had no line for the end the module wrote.
    let Some(noted_at_the_reap) = &wrote.noted_at_the_reap else {
        panic!(
            "TRIGGER PRESENT is not shown: the module of the test did not see the engine reaped after it wrote\n{log:#?}"
        );
    };
    assert!(
        !noted_at_the_reap.contains(&"end 5".to_string()),
        "TRIGGER PRESENT is not shown: a look read the end the test wrote before the engine was reaped, so the read at the run's end is not the only read of it: {noted_at_the_reap:?}\n{log:#?}"
    );

    // The read at the run's end read the module's line: the end has its line in the worker's log.
    let ended = format!("direct turn goal loop round 5 ended: engine time {B824_TAIL_T} ms, ");
    assert!(
        lines.iter().any(|l| l.starts_with(&ended)),
        "the end the test wrote has no line in the worker's log: the read at the run's end did not read it\n{log:#?}"
    );
    // And it added that run's tokens to the usage of the run.
    let four = b824_sum(&[
        b824_run(3, 4100, 91_000, 21_000),
        b824_run(5, 7300, 402_000, 31_000),
        b824_run(4, 900, 120_000, 60_000),
        b824_run(2, 1500, 150_000, 2500),
    ]);
    let all = b824_sum(&[four, b824_run(7, 77, 1000, 200)]);
    assert_eq!(
        s.usage,
        Some(all),
        "summary.json: the tokens of the run whose end only the read at the run's end read are not in the run's usage; the four runs of the scenario alone are {four:?}\n{log:#?}"
    );
    assert_eq!(
        resp.usage,
        Some(all),
        "turn-complete carries the same usage as the summary"
    );
}

/// What the user guide says about the totals: with the goal loop off, or with OpenCode (whose loop the harness drives and which writes no
/// rounds log), a prompt that ended in an error is not counted; nothing is added outside the answered prompts.
#[test]
fn b824_without_the_goal_loop_or_with_opencode_nothing_is_counted_outside_the_prompts() {
    use agentd::acp::AcpError;
    use agentd::direct::hooks::{PromptReplied, PromptSent};
    // Switched off: no module at all, so the seam adds nothing.
    assert!(GoalHook::for_engine("cline", settings(&[("AGENTD_GOAL", "off")])).is_none());
    assert_eq!(Hooks::none().usage_outside_prompts(), None);
    // OpenCode: the module is there (the harness drives the loop), a prompt fails, and there is nothing to add.
    let hook =
        GoalHook::for_engine("opencode", settings(&[])).expect("the harness loop of OpenCode");
    hook.on_event(&Event::PromptSent(PromptSent {
        no: 1,
        session_id: "s1",
        text: "build it",
        origin: None,
    }));
    hook.on_event(&Event::PromptReplied(PromptReplied {
        no: 1,
        session_id: "s1",
        stop_reason: None,
        usage: None,
        error: Some(&AcpError::Closed),
    }));
    assert_eq!(hook.usage_outside_prompts(), None);
}

// ----: the goal module judges the lines of the rounds log with its own records ---------------------------------------------------

/// The start and end lines of the observer's file, in its order, as `start <n>` and `end <n>`.
fn b997_file_lines(d: &Direct) -> Vec<String> {
    rounds(d)
        .iter()
        .filter_map(|r| {
            let ev = r["ev"]
                .as_str()
                .filter(|ev| matches!(*ev, "start" | "end"))?;
            Some(format!("{ev} {}", r["n"].as_u64()?))
        })
        .collect()
}

/// The worker's lines for the starts and the ends of rounds, in the order of its log.
fn b997_round_lines(log: &[String]) -> Vec<String> {
    log.iter()
        .filter(|l| {
            l.strip_prefix("direct turn goal loop round ")
                .and_then(|rest| rest.split_once(' '))
                .is_some_and(|(n, rest)| {
                    n.parse::<u64>().is_ok()
                        && (rest.starts_with("started by the engine itself: ")
                            || rest.starts_with("ended: engine time "))
                })
        })
        .cloned()
        .collect()
}

/// The worker's lines for the starts and the ends of rounds as `start <n>` and `end <n>`.
fn b997_noted(log: &[String]) -> Vec<String> {
    b997_round_lines(log)
        .iter()
        .filter_map(|l| {
            let (n, rest) = l
                .strip_prefix("direct turn goal loop round ")?
                .split_once(' ')?;
            let what = if rest.starts_with("started") {
                "start"
            } else {
                "end"
            };
            Some(format!("{what} {n}"))
        })
        .collect()
}

/// What [`AtEachPrompt`] kept when the driver began a prompt.
#[derive(Clone, Debug)]
struct PromptBegun {
    /// The prompt's number.
    no: u32,
    /// The start and end lines the observer's file held, as `start <n>` and `end <n>`.
    file: Vec<String>,
    /// The worker's lines for starts and ends of rounds so far, as `start <n>` and `end <n>`.
    noted: Vec<String>,
}

/// A module of the test that only looks: at each prompt the driver begins it keeps the prompt's number, the lines the observer's
/// file holds and the lines the worker has written for starts and ends of rounds.
struct AtEachPrompt {
    log: Arc<MemoryLog>,
    rounds: PathBuf,
    seen: Mutex<Vec<PromptBegun>>,
}

impl DirectHook for AtEachPrompt {
    fn name(&self) -> &'static str {
        "at-each-prompt"
    }

    fn on_event(&self, event: &Event<'_>) {
        if let Event::PromptSent(p) = event {
            let file = std::fs::read_to_string(&self.rounds)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .filter_map(|r| Some(format!("{} {}", r["ev"].as_str()?, r["n"].as_u64()?)))
                .collect();
            self.seen.lock().unwrap().push(PromptBegun {
                no: p.no,
                file,
                noted: b997_noted(&self.log.lines()),
            });
        }
    }
}

/// The driver begins more than one prompt in one engine process: the first try of the prompt fails, the retry ladder resumes
/// it, the engine goes on with a round of its own, and the review round follows. The engine simulator writes two start lines
/// for the failed first run (one when the run begins and one for its scripted round), so its file holds five starts and four
/// ends, and the start numbered 2 stands before the end numbered 1.
///
/// The modules are asked only when a prompt with its retries has ended, and the goal module reads the rounds log only when it
/// is asked. So two prompts were begun when the start numbered 2 is first read: by the module's own count it may be the run of
/// a prompt of the driver's and has no line. The starts numbered 3, 4 and 5 are above the count and have theirs, and every end
/// has its line. A judge that does not know the module's count reads a count of 0 as 1 and writes a line for the start
/// numbered 2.
#[tokio::test(flavor = "multi_thread")]
async fn b997_the_goal_module_judges_a_start_by_its_own_count_of_the_prompts_begun_in_the_engine_process()
 {
    let d = Direct::start(Opts {
        scenario: "goal_usage_failed_prompt",
        timeout_s: 900,
        edit_cfg: b824_stage(),
        ..Opts::default()
    })
    .await;
    let at = Arc::new(AtEachPrompt {
        log: d.log.clone(),
        rounds: d
            .agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
        seen: Mutex::new(Vec::new()),
    });
    let _ = run_goal(&d, settings(&[]), vec![at.clone() as Arc<dyn DirectHook>]).await;
    let log = d.log.lines();
    let file = b997_file_lines(&d);
    let noted = b997_noted(&log);
    let seen = at.seen.lock().unwrap().clone();
    println!(
        "b997 the module's count: the observer's file {:?}\nthe worker's lines {:#?}\nat each prompt {seen:?}",
        rounds(&d)
            .iter()
            .map(|r| format!("{} {} t={}", r["ev"], r["n"], r["t"]))
            .collect::<Vec<_>>(),
        b997_round_lines(&log)
    );

    // TRIGGER PRESENT: three prompts were begun in ONE engine process (the prompt, the resume, the review), and the observer's
    // file holds the start numbered 2 of that process.
    assert_eq!(
        d.prompts_received().len(),
        3,
        "TRIGGER PRESENT is not shown: the engine did not receive three prompts (the prompt, the resume, the review): {:?}\n{log:#?}",
        d.prompts_received()
    );
    assert_eq!(
        file,
        [
            "start 1", "start 2", "end 1", "start 3", "end 2", "start 4", "end 3", "start 5",
            "end 4"
        ],
        "TRIGGER PRESENT is not shown: the observer's file is not that of one engine process with five starts and four ends\n{log:#?}"
    );
    // TRIGGER PRESENT: when the driver began its second prompt the file held the start numbered 2 and the worker had judged no
    // line of the log yet: the start numbered 2 was first read with two prompts begun.
    let second = seen.iter().find(|p| p.no == 2);
    assert!(
        second.is_some_and(|p| p.file.contains(&"start 2".to_string())),
        "TRIGGER PRESENT is not shown: the observer's file did not hold the start numbered 2 when the second prompt was begun: {seen:?}\n{log:#?}"
    );
    assert!(
        second.is_some_and(|p| p.noted.is_empty()),
        "TRIGGER PRESENT is not shown: the worker had judged lines of the rounds log before the second prompt was begun: {seen:?}\n{log:#?}"
    );

    // The start numbered 2 is judged by the module's count of two begun prompts: it has no line.
    assert!(
        !noted.contains(&"start 2".to_string()),
        "the start numbered 2 has a line though two prompts were begun in its engine process: the lines were not made with the goal module's own count of begun prompts: {noted:?}\n{log:#?}"
    );
    assert_eq!(
        noted,
        [
            "end 1", "start 3", "end 2", "start 4", "end 3", "start 5", "end 4"
        ],
        "{log:#?}"
    );
}

/// The engine time the test writes into its own lines of the rounds log: no engine's clock gives it.
const B997_REPEATED_T: u64 = 9_000_000_000_000;

/// What [`RepeatsEndsAtTheLastAnswer`] wrote into the observer's file.
#[derive(Clone, Debug)]
struct Repeated {
    /// The file's start and end lines before the module wrote, as `start <n>` and `end <n>`.
    file_before: Vec<String>,
    /// The numbers of the ends it wrote again, in the order written.
    again: Vec<u64>,
    /// The number of the end it wrote last, which the file did not hold: its line in the worker's log shows that a read
    /// reached the module's lines.
    mark: u64,
    /// The bytes between the engine's last line and the first end that is written again.
    between: usize,
}

/// A module of the test that writes into the observer's file as the engine's user can. When the answer of the run's last
/// prompt has been read, it appends lines that are no round lines, more of them than one read of the log takes
/// ([`POLL_BYTES`]), then one end line for every end numbered 2 or more that the file holds, and at last an end with a number
/// the file did not hold. The driver stands in this event meanwhile. The engine wrote the end of its last run before it
/// answered and has nothing left to run, so nothing else writes the file from here on.
struct RepeatsEndsAtTheLastAnswer {
    rounds: PathBuf,
    last_prompt: u64,
    wrote: Mutex<Option<Repeated>>,
}

impl DirectHook for RepeatsEndsAtTheLastAnswer {
    fn name(&self) -> &'static str {
        "repeats-ends-at-the-last-answer"
    }

    fn on_event(&self, event: &Event<'_>) {
        let Event::PromptReplied(r) = event else {
            return;
        };
        let mut wrote = self.wrote.lock().unwrap();
        if u64::from(r.no) != self.last_prompt || wrote.is_some() {
            return;
        }
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&self.rounds)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let file_before: Vec<String> = lines
            .iter()
            .filter_map(|r| Some(format!("{} {}", r["ev"].as_str()?, r["n"].as_u64()?)))
            .collect();
        let ends: Vec<u64> = lines
            .iter()
            .filter(|r| r["ev"] == "end")
            .filter_map(|r| r["n"].as_u64())
            .collect();
        // An end numbered 1 opens the ends of an engine process and is written again by the rule: it is not repeated here.
        let again: Vec<u64> = ends.iter().copied().filter(|n| *n >= 2).collect();
        let mark = ends.iter().copied().max().unwrap_or(0) + 1;
        let pad = format!(
            "{{\"ev\":\"pad\",\"n\":0,\"pad\":\"{}\"}}\n",
            "x".repeat(1000)
        );
        let mut tail = String::new();
        while tail.len() <= POLL_BYTES {
            tail.push_str(&pad);
        }
        let between = tail.len();
        for n in again.iter().chain([&mark]) {
            tail.push_str(&format!(
                "{{\"ev\":\"end\",\"n\":{n},\"t\":{}}}\n",
                B997_REPEATED_T + n
            ));
        }
        std::fs::OpenOptions::new()
            .append(true)
            .open(&self.rounds)
            .and_then(|mut f| std::io::Write::write_all(&mut f, tail.as_bytes()))
            .unwrap();
        *wrote = Some(Repeated {
            file_before,
            again,
            mark,
            between,
        });
    }
}

/// The rounds log repeats the numbers of ends in a later read, with no new engine process. The engine's user can write the
/// file, so the log can hold an end's number twice. The reader hands every line once; what keeps a repeated number from a
/// second line is the goal module's own record of the ends it noted, which lasts from read to read.
///
/// The run is that of the test above. When its last prompt is answered, a module of the test appends more than one read's
/// worth of lines that are no round lines, then the ends numbered 2, 3 and 4 again, then an end numbered 5. The worker reads
/// the tail in reads of at most [`POLL_BYTES`] bytes each (the goal module has ended its looks by then, so it is the read at
/// the run's end): no read can take an engine's end and the end that repeats its number, because more bytes than one read
/// takes lie between. Each repeated number keeps its one line, with the engine's own time, and the end numbered 5 has its
/// line.
#[tokio::test(flavor = "multi_thread")]
async fn b997_an_end_whose_number_the_log_repeats_in_a_later_read_has_one_line() {
    let d = Direct::start(Opts {
        scenario: "goal_usage_failed_prompt",
        timeout_s: 900,
        edit_cfg: b824_stage(),
        ..Opts::default()
    })
    .await;
    let at = Arc::new(RepeatsEndsAtTheLastAnswer {
        rounds: d
            .agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl"),
        last_prompt: 3,
        wrote: Mutex::new(None),
    });
    let _ = run_goal(&d, settings(&[]), vec![at.clone() as Arc<dyn DirectHook>]).await;
    let log = d.log.lines();
    let file = b997_file_lines(&d);
    let lines = b997_round_lines(&log);
    let noted = b997_noted(&log);
    let wrote = at.wrote.lock().unwrap().clone();
    println!("b997 repeated ends: the module wrote {wrote:?}\nthe worker's lines {lines:#?}");

    // TRIGGER PRESENT: the module wrote at the answer of the last of three prompts; the file held the lines of one engine
    // process then, and holds no start numbered 1 after them: no new engine process.
    assert_eq!(
        d.prompts_received().len(),
        3,
        "TRIGGER PRESENT is not shown: the engine did not receive three prompts: {:?}\n{log:#?}",
        d.prompts_received()
    );
    let Some(wrote) = wrote else {
        panic!(
            "TRIGGER PRESENT is not shown: the module of the test did not write: the answer of prompt 3 was not seen\n{log:#?}"
        );
    };
    assert_eq!(
        wrote.file_before,
        [
            "start 1", "start 2", "end 1", "start 3", "end 2", "start 4", "end 3", "start 5",
            "end 4"
        ],
        "TRIGGER PRESENT is not shown: the observer's file was not that of one engine process with four ends when the module wrote\n{log:#?}"
    );
    assert_eq!(
        (wrote.again.as_slice(), wrote.mark),
        ([2, 3, 4].as_slice(), 5),
        "TRIGGER PRESENT is not shown: {wrote:?}"
    );
    assert_eq!(
        file,
        [
            "start 1", "start 2", "end 1", "start 3", "end 2", "start 4", "end 3", "start 5",
            "end 4", "end 2", "end 3", "end 4", "end 5"
        ],
        "TRIGGER PRESENT is not shown: the observer's file does not end with the repeated ends, or something else wrote after them\n{log:#?}"
    );
    // TRIGGER PRESENT: the repeated ends stand in a later read than the engine's own: more bytes than one read takes lie
    // between the engine's last line and the first of them.
    assert!(
        wrote.between > POLL_BYTES,
        "TRIGGER PRESENT is not shown: {} bytes between, one read takes {POLL_BYTES}",
        wrote.between
    );
    // The bytes are in the file by state (the checks above hold that), so from here on a failure is the product's. The
    // read at the run's end wrote the lines of a later read: the end with the new number, the last line of the file,
    // which stands behind more than one read's bytes, has its line with its time.
    let mark = format!(
        "direct turn goal loop round {} ended: engine time {} ms, ",
        wrote.mark,
        B997_REPEATED_T + wrote.mark
    );
    assert!(
        lines.iter().any(|l| l.starts_with(&mark)),
        "the end the test wrote behind more than one read's bytes has no line with its time: the read at the run's end did not write the lines of a later read: the worker's log has no line for the end numbered {} with the engine time {} ms\n{log:#?}",
        wrote.mark,
        B997_REPEATED_T + wrote.mark
    );

    // Each repeated number has one line, and it is the line of the engine's own end, not of the repeated one.
    for n in &wrote.again {
        let of_n: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with(&format!("direct turn goal loop round {n} ended: ")))
            .collect();
        assert_eq!(
            of_n.len(),
            1,
            "the end numbered {n} has {} lines: a number that the log repeats in a later read is written once for one engine process; the lines were not made with the goal module's own record of the ends: {of_n:#?}\n{log:#?}",
            of_n.len()
        );
        assert!(
            !of_n[0].contains(&format!("engine time {} ms", B997_REPEATED_T + n)),
            "the line of the end numbered {n} is the repeated line's: {of_n:?}\n{log:#?}"
        );
    }
    assert_eq!(
        noted,
        [
            "end 1", "start 3", "end 2", "start 4", "end 3", "start 5", "end 4", "end 5"
        ],
        "{log:#?}"
    );
}

// ----: the run's own first prompt is the goal -----------------------------------------------------------------------------------

/// Reads the goal plugin's state file each time the wire moves and keeps every goal text it saw, by where it stood: `pending` (written by
/// the worker, waiting to be claimed) or the id of the session that claimed it. The engine keeps a claimed goal in the file until the
/// goal is complete, so what each session was given is seen however the two processes interleave.
struct GoalSpy {
    state: std::path::PathBuf,
    seen: Mutex<BTreeMap<String, std::collections::BTreeSet<String>>>,
}

impl GoalSpy {
    fn of(d: &Direct) -> Arc<Self> {
        Arc::new(Self {
            state: d.agent_data().join("data/plugins/goal/goals.json"),
            seen: Mutex::new(BTreeMap::new()),
        })
    }

    fn look(&self) {
        let Some(v) = std::fs::read(&self.state)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        else {
            return;
        };
        let mut seen = self.seen.lock().unwrap();
        if let Some(text) = v["pendingGoal"]["goal"].as_str() {
            seen.entry("pending".to_string())
                .or_default()
                .insert(text.to_string());
        }
        for (sid, goal) in v["activeGoals"].as_object().into_iter().flatten() {
            if let Some(text) = goal["goal"].as_str() {
                seen.entry(sid.clone())
                    .or_default()
                    .insert(text.to_string());
            }
        }
    }

    /// Every goal text seen at `place`.
    fn at(&self, place: &str) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .get(place)
            .map(|texts| texts.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Every goal text seen anywhere.
    fn all(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let all: std::collections::BTreeSet<String> = seen.values().flatten().cloned().collect();
        all.into_iter().collect()
    }
}

impl DirectHook for GoalSpy {
    fn name(&self) -> &'static str {
        "goal-spy"
    }
    fn on_wire(&self, _w: &Wire<'_>) {
        self.look();
    }
}

/// The goal a run of the test prompt is armed with by default: the prompt, an empty line, the tail.
fn prompt_goal() -> String {
    agentd::direct::goal::settings::goal_from_prompt(
        PROMPT,
        agentd::direct::goal::settings::DEFAULT_GOAL_TEXT,
    )
    .expect("the test prompt gives a goal")
}

/// The sentences of the `on` notes of the goal loop, in order.
fn on_notes(d: &Direct) -> Vec<String> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .filter(|(_, v)| v["phase"] == "on")
        .map(|(_, v)| v["text"].as_str().unwrap().to_string())
        .collect()
}

const ON_PROMPT_IS_GOAL: &str =
    "Goal loop on: your prompt is the goal, and the engine checks it after each round.";
const ON_FIXED_GOAL: &str = "Goal loop on: the engine checks the goal after each round.";

#[tokio::test(flavor = "multi_thread")]
async fn b869_plugin_state_holds_the_prompt_as_pending_goal() {
    let d = Direct::start(Opts {
        scenario: "goal_fresh_session",
        timeout_s: 60,
        engine_env: vec![
            ("FAKE_ACP_NEW_SESSION_SCENARIO", "fresh_session_done".into()),
            ("FAKE_ACP_RESTART_SCENARIO", "fresh_session_done".into()),
        ],
        edit_cfg: Some(Box::new(|c| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = std::time::Duration::from_millis(10);
            c.direct.input_margin = std::time::Duration::ZERO;
            c.direct.input_min_window = std::time::Duration::from_secs(1);
        })),
        ..Opts::default()
    })
    .await;
    let spy = GoalSpy::of(&d);
    let resp = run_goal(&d, settings(&[]), vec![spy.clone()]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    // TRIGGER PRESENT: the harness started a second session and wrote the goal again for it.
    assert_eq!(d.summary().fresh_sessions.len(), 1, "{}", d.engine_trace());
    assert!(
        phases(&d).contains(&"rearm".to_string()),
        "{:?}",
        phases(&d)
    );

    // The goal is the run's own first prompt, then an empty line and the tail.
    let want = prompt_goal();
    assert!(want.starts_with(PROMPT.trim()), "{want}");
    assert!(
        want.contains("\n\nIf this task has a lifecycle goal card"),
        "{want}"
    );
    assert!(!want.contains("Finish the task you were given."), "{want}");
    // What `arm` wrote for the engine to claim, and what `rearm` wrote for the new session: the same text.
    assert_eq!(
        spy.at("pending"),
        std::slice::from_ref(&want),
        "written by arm"
    );
    assert_eq!(
        spy.at("fake-session-0002"),
        std::slice::from_ref(&want),
        "claimed by the new session after rearm: {:?}",
        spy.all()
    );
    assert_eq!(
        spy.all(),
        std::slice::from_ref(&want),
        "no other goal text was ever written"
    );
    // The engine's own log keeps the first characters of each goal it claimed: both sessions claimed the prompt.
    let first_line = PROMPT.lines().next().unwrap();
    let log = d.fake_engine_log();
    let claims = log
        .lines()
        .filter(|l| l.starts_with("goal claimed for ") && l.ends_with(first_line))
        .count();
    assert_eq!(claims, 2, "{log}");
    // The run's log names the size of the text the loop was armed with.
    let armed = format!("goal text {} bytes", want.len());
    assert!(
        d.log.lines().iter().any(|l| l.contains(&armed)),
        "{armed}: {:?}",
        d.log.lines()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b869_on_note_says_the_prompt_is_the_goal() {
    let d = start("goal_loop_passes").await;
    let spy = GoalSpy::of(&d);
    let _ = run_goal(&d, settings(&[]), vec![spy.clone()]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert_eq!(on_notes(&d), [ON_PROMPT_IS_GOAL]);
    assert_eq!(spy.all(), [prompt_goal()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn b869_with_the_switch_off_the_engine_gets_the_fixed_goal_text_and_the_note_of_before() {
    let d = Direct::start(Opts {
        scenario: "goal_loop_passes",
        timeout_s: 60,
        goal: Some(serde_json::json!({"enabled": true, "promptAsGoal": false})),
        ..Opts::default()
    })
    .await;
    let spy = GoalSpy::of(&d);
    let _ = run_goal(&d, settings(&[]), vec![spy.clone()]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    // The fixed text of the releases before, byte for byte, and the note they wrote.
    let fixed = agentd::direct::goal::settings::DEFAULT_GOAL_TEXT;
    assert_eq!(spy.all(), [fixed.to_string()]);
    assert_eq!(on_notes(&d), [ON_FIXED_GOAL]);
    let armed = format!("goal text {} bytes", fixed.len());
    assert!(
        d.log.lines().iter().any(|l| l.contains(&armed)),
        "{armed}: {:?}",
        d.log.lines()
    );
    // The first prompt is the user's text, as in every run.
    assert_eq!(d.prompts_received()[0], PROMPT);
}

/// Regression: passes before the change. The session's first prompt is what it was: the harness's block on how the run delivers, an empty
/// line and the user's text byte for byte. The goal's tail is no part of it.
#[tokio::test(flavor = "multi_thread")]
async fn b869_first_prompt_of_the_session_is_sent_as_before() {
    let d = Direct::start(Opts {
        scenario: "goal_loop_passes",
        timeout_s: 60,
        // The user kept the default of the delivery note, so the worker writes the block.
        delivery_note: None,
        ..Opts::default()
    })
    .await;
    let _ = run_goal(&d, settings(&[]), vec![]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    let block = agentd::direct::delivery_word::block(Some(
        &harness_protocol::direct::DirectDelivery::zip(),
    ))
    .expect("a zip run has a block");
    let first = d.prompts_received()[0].clone();
    assert_eq!(first, format!("{block}\n\n{PROMPT}"));
    for words in [
        "its numbered checks",
        "BLOCKED:",
        "Finish the task you were given.",
    ] {
        assert!(!first.contains(words), "{words}: {first}");
    }
    // And without the block (the default of these tests) it is the user's text alone.
    let plain = start("goal_loop_passes").await;
    let _ = run_goal(&plain, settings(&[]), vec![]).await;
    assert_eq!(plain.prompts_received()[0], PROMPT);
}

/// Regression: passes before the change. A message to a working run goes to the engine as typed and leaves the goal alone: the goal is
/// claimed once, it is not written again, and it holds no word of the message.
#[tokio::test(flavor = "multi_thread")]
async fn b869_a_message_goes_as_typed_and_leaves_the_goal() {
    let d = start("goal_user_message").await;
    let m = Arc::new(Messenger {
        sent: AtomicBool::new(false),
        asks: AtomicU32::new(0),
    });
    let spy = GoalSpy::of(&d);
    let _ = run_goal(&d, settings(&[]), vec![m.clone(), spy.clone()]).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    // TRIGGER PRESENT: the message reached the engine while a round ran.
    assert!(
        d.fake_engine_log().contains("prompt queued during a round"),
        "{}",
        d.fake_engine_log()
    );
    assert_eq!(
        d.prompts_received(),
        [
            PROMPT.to_string(),
            "Please also add a README line.".to_string()
        ],
        "the user's prompt and the message, each as typed"
    );
    // One goal for the whole run: written once, claimed once, never armed again, and without a word of the message.
    let goals = spy.all();
    assert_eq!(goals.len(), 1, "{goals:?}");
    assert!(!goals[0].contains("README"), "{}", goals[0]);
    let claims = d
        .fake_engine_log()
        .lines()
        .filter(|l| l.starts_with("goal claimed for "))
        .count();
    assert_eq!(claims, 1, "{}", d.fake_engine_log());
    assert!(
        !phases(&d).contains(&"rearm".to_string()),
        "{:?}",
        phases(&d)
    );
    assert_eq!(on_notes(&d).len(), 1, "{:?}", phases(&d));
}

/// What the tail of the goal must be in a run that works in the earlier records folder: the fixed goal text of the releases before with
/// that folder's name, without its first sentence and with the one clause reworded. Derived here from the fixed text and not taken from
/// the function `arm` calls.
fn tail_in_the_earlier_folder() -> String {
    use agentd::direct::goal::settings::DEFAULT_GOAL_TEXT;
    use agentd::direct::records::{DEFAULT_BASE, EARLIER_BASE};
    let fixed = DEFAULT_GOAL_TEXT.replace(DEFAULT_BASE, EARLIER_BASE);
    assert_eq!(
        fixed.matches(EARLIER_BASE).count(),
        3,
        "the fixed text names the folder three times"
    );
    fixed
        .strip_prefix("Finish the task you were given. ")
        .expect("the fixed text starts with its first sentence")
        .replacen(
            "its numbered checks are the goal",
            "its numbered checks show when this goal is met",
            1,
        )
}

/// `arm` has two steps whose order matters only here: the records folder of the run shapes the fixed text, and then the goal is made
/// from the prompt with that text as its tail. The repository holds the log of the earlier records folder and none of the current one,
/// and the prompt names the current folder itself. The tail names the folder of the run and the prompt keeps its own words.
#[tokio::test(flavor = "multi_thread")]
async fn b869_in_the_earlier_records_folder_the_plugin_goal_names_that_folder_in_its_tail_and_keeps_the_prompts_own_words()
 {
    use agentd::direct::records::{DEFAULT_BASE, EARLIER_BASE, prompt_line};
    let own = format!(
        "Move the card from {DEFAULT_BASE}/lifecycle to docs/, and leave {DEFAULT_BASE}/records as it is."
    );
    let log: &'static str = Box::leak(format!("{EARLIER_BASE}/lifecycle/LOG.md").into_boxed_str());
    let d = Direct::start(Opts {
        scenario: "goal_loop_passes",
        timeout_s: 60,
        prompt: own.clone(),
        repo_files: vec![(log, "# log\n")],
        ..Opts::default()
    })
    .await;
    let spy = GoalSpy::of(&d);
    let resp = run_goal(&d, settings(&[]), vec![spy.clone()]).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    spy.look();
    // TRIGGER PRESENT: the run works in the earlier folder: its first prompt opens with the line that names that folder, and the user's
    // text follows as typed.
    let line = prompt_line(EARLIER_BASE).expect("a run in the earlier records folder gets a line");
    let first = d.prompts_received()[0].clone();
    assert!(first.starts_with(line.trim_end()), "{first}");
    assert!(first.ends_with(&own), "{first}");
    // One goal text was written for the engine: the prompt, an empty line, the tail.
    let goals = spy.all();
    assert_eq!(goals.len(), 1, "{goals:#?}");
    let (head, tail) = goals[0]
        .split_once("\n\n")
        .expect("the goal is the prompt, an empty line and the tail");
    assert_eq!(head, own, "the prompt keeps the folder it named itself");
    assert_eq!(
        tail,
        tail_in_the_earlier_folder(),
        "the tail names the folder of the run"
    );
    assert!(!tail.contains(DEFAULT_BASE), "{tail}");
}

// ----, the second pass: the worker's line of the armed goal names the checksum and the form of the goal text ---------------------

/// The first 16 characters of the SHA-256 of a text, in hex, computed here and not by the worker's function.
fn sha16(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A whole run of each of the three forms of the goal text. The worker's one line of the armed goal names the size of the text, the first
/// 16 characters of its SHA-256 and the form, and it holds no word of the prompt or of the goal text. The text is read from the plugin's
/// state file, as the engine was given it.
#[tokio::test(flavor = "multi_thread")]
async fn b869_the_armed_line_of_the_plugin_loop_names_the_checksum_and_the_form_of_the_goal_text() {
    use agentd::direct::goal::settings::{DEFAULT_GOAL_TEXT, GOAL_NAMES_PROMPT};
    const MARKER: &str = "ZEBRAFINCH";
    let long = format!("{}{MARKER}", "Add percent_change with tests. ".repeat(80));
    let off = serde_json::json!({"enabled": true, "promptAsGoal": false});
    let cases = [
        ("prompt quoted", PROMPT.to_string(), None),
        ("prompt named", long, None),
        ("fixed text", PROMPT.to_string(), Some(off)),
    ];
    for (form, prompt, goal) in cases {
        let d = Direct::start(Opts {
            scenario: "goal_loop_passes",
            timeout_s: 60,
            prompt: prompt.clone(),
            goal,
            ..Opts::default()
        })
        .await;
        let spy = GoalSpy::of(&d);
        let resp = run_goal(&d, settings(&[]), vec![spy.clone()]).await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{form}: {resp:?}");
        spy.look();
        // TRIGGER PRESENT: one goal text was written for the engine, and it has the form this case is about.
        let goals = spy.all();
        assert_eq!(goals.len(), 1, "{form}: {goals:#?}");
        let text = &goals[0];
        match form {
            "prompt quoted" => assert!(
                text.starts_with(&format!("{}\n\n", prompt.trim())),
                "{form}: {text}"
            ),
            "prompt named" => {
                assert!(
                    text.starts_with(&format!("{GOAL_NAMES_PROMPT}\n\n")),
                    "{form}: {text}"
                );
                assert!(!text.contains(MARKER), "{form}: {text}");
            }
            _ => assert_eq!(text, DEFAULT_GOAL_TEXT, "{form}"),
        }
        let lines: Vec<String> = d
            .log
            .lines()
            .into_iter()
            .filter(|l| l.starts_with("direct turn goal loop armed: "))
            .collect();
        assert_eq!(
            lines,
            [format!(
                "direct turn goal loop armed: plugins placed, goal text {} bytes, sha256 {}, form {form}",
                text.len(),
                sha16(text)
            )],
            "{form}: the line names the size, the checksum and the form of the text the engine was given"
        );
        for word in ["percent_change", MARKER, "Finish", "lifecycle", "BLOCKED"] {
            assert!(
                !lines[0].contains(word),
                "{form}: the line holds no word of the prompt or of the goal text: {}",
                lines[0]
            );
        }
    }
}
