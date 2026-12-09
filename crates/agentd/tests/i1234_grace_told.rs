//! Issue 1234: what the engine is told about the grace before its first tool call, and the last turn that names the rule that fired. Whole
//! runs of the real `goal` module in the real driver against the fake engine; the evidence that a command runs comes from a probe the test
//! names, as in `direct_goal_command_run.rs`.
//!
//! Nothing the engine read explained the grace: a run planned its final CI with about 64 of the 120 minutes left and was ended at 91
//! percent. The goal module now writes one rules file beside the user's rules with the run's own numbers (the grace in minutes, the hard cap,
//! from when they count, and that records do not reset them). Rules are loaded by the engine before the first prompt, so the engine reads them
//! before its first tool call.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::command::CommandProbe;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::goal::watch::Command;
use agentd::direct::hooks::{DirectHook, Hooks};
use common::plugin_folder;
use direct_support::{Direct, Opts, PROMPT};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::TurnOutcome;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

/// The rules file the goal module places for the run.
const LIMITS_RULE: &str = "harness-run-limits.md";

#[derive(Debug)]
struct Always(Command);

impl CommandProbe for Always {
    fn rebaseline(&self) {}
    fn sample(&self, _now: Instant) -> Command {
        self.0
    }
}

fn settings() -> GoalSettings {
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
        ("AGENTD_GOAL_LOOK_EVERY_MS", "50".to_string()),
        ("AGENTD_GOAL_ROUND_WINDOW_S", "10".to_string()),
        ("AGENTD_GOAL_ROUND_MIN_CALLS", "3".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

async fn run(scenario: &'static str, goal: Option<serde_json::Value>) -> Direct {
    let d = Direct::start(Opts {
        scenario,
        timeout_s: 90,
        goal,
        ..Opts::default()
    })
    .await;
    let hook =
        GoalHook::for_engine_with_probe("cline", settings(), Arc::new(Always(Command::Idle)))
            .expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![hook as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    d
}

/// The rules the engine found in its rules directory when it started, by file name.
fn rules_at_start(d: &Direct) -> Vec<String> {
    d.engine_probe()
        .lines()
        .skip_while(|l| *l != "--- rules")
        .skip(1)
        .take_while(|l| !l.starts_with("---"))
        .filter_map(|l| l.split_whitespace().last().map(str::to_string))
        .collect()
}

fn limits_text(d: &Direct) -> Option<String> {
    std::fs::read_to_string(d.agent_data().join("config/rules").join(LIMITS_RULE)).ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1234_the_engine_reads_the_grace_its_cap_and_what_resets_them_before_its_first_call() {
    let d = run("goal_loop_passes", None).await;
    let rules = rules_at_start(&d);
    assert!(
        rules.iter().any(|r| r == LIMITS_RULE),
        "the rules directory when the engine started: {rules:?}"
    );
    assert!(
        rules.iter().any(|r| r == "00-my-rules.md"),
        "the user's rule stays: {rules:?}"
    );
    let text = limits_text(&d).expect("the file is in the rules directory");
    for want in [
        "120 minutes",
        "240 minutes",
        "the later of the last changed file and the start of the newest command",
        "from the last changed file",
        ".ham/lifecycle",
        "do not reset",
        "run.command_grace_minutes",
        "--command-grace-minutes",
    ] {
        assert!(text.contains(want), "{want:?} in:\n{text}");
    }
    assert_eq!(
        harness_protocol::direct::banned_claim_word(&text),
        None,
        "{text}"
    );
    // The file is one of the run's placed rules: the preflight compared the engine's listing with it.
    assert!(d.summary().rules_preflight.ran);
    assert_eq!(
        d.prompts_received()[0],
        PROMPT,
        "the first prompt is the user's text as typed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1234_the_numbers_are_the_runs_own_and_a_grace_of_0_places_no_file() {
    let d = run(
        "goal_loop_passes",
        Some(json!({"enabled": true, "commandGraceS": 10800})),
    )
    .await;
    let text = limits_text(&d).expect("the file is in the rules directory");
    assert!(
        text.contains("180 minutes") && text.contains("360 minutes"),
        "{text}"
    );
    let d = run(
        "goal_loop_passes",
        Some(json!({"enabled": true, "commandGraceS": 0})),
    )
    .await;
    assert_eq!(
        limits_text(&d),
        None,
        "no command is looked for, so there is no grace to tell"
    );
    assert!(!rules_at_start(&d).iter().any(|r| r == LIMITS_RULE));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1234_the_last_turn_of_the_window_names_the_window() {
    let d = run("goal_command_polling_brake", None).await;
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{}", s.label);
    assert!(
        s.label.contains("in 10 seconds: no file changed and "),
        "{}",
        s.label
    );
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].contains("the window rule") && prompts[1].contains("10 seconds"),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[1].contains("Write your final message now"),
        "{}",
        prompts[1]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1234_the_last_turn_of_the_calls_rule_names_the_calls() {
    let d = run("goal_round_polling_ends", None).await;
    let s = d.summary();
    assert!(s.label.contains("tool calls in a row"), "{}", s.label);
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].contains("the calls rule") && prompts[1].contains("30 tool calls in a row"),
        "{}",
        prompts[1]
    );
}

/// A job the model started an hour ago: every poll is a wait for it, so neither the calls nor the window ends the run, and the grace does.
const JOB: Command = Command::Active {
    age: std::time::Duration::from_secs(3600),
};

#[tokio::test(flavor = "multi_thread")]
async fn i1234_a_grace_stop_while_a_command_runs_names_the_controls_and_the_unfinished_check() {
    // `goal_first_polling`: 40 calls, then the first prompt's run stays open for 60 s; the grace of the request is the least, 60 s.
    let d = Direct::start(Opts {
        scenario: "goal_first_polling",
        timeout_s: 180,
        // The calls rule is set to its highest so that a burst of calls counted before the first sample (a loaded machine) cannot end
        // the run before the grace this test is about.
        goal: Some(json!({"enabled": true, "commandGraceS": 60, "roundCalls": 1000})),
        ..Opts::default()
    })
    .await;
    let hook = GoalHook::for_engine_with_probe("cline", settings(), Arc::new(Always(JOB)))
        .expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![hook as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{}", s.label);
    // The label is the first sentence, as before.
    assert_eq!(
        s.label,
        "Cline stopped: the harness ended the run (Cline made no progress in 1 minute: a command was running, but no file changed)"
    );
    let detail = s.detail.clone().unwrap_or_default();
    for want in [
        "did not finish",
        "unfinished",
        "run.command_grace_minutes",
        "--command-grace-minutes",
        "the grace of 1 minute",
    ] {
        assert!(detail.contains(want), "{want:?} in: {detail}");
    }
    assert!(detail.chars().count() <= 1000, "{detail}");
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].contains("the grace rule") && prompts[1].contains("did not finish"),
        "{}",
        prompts[1]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1234_a_rule_of_the_user_with_the_same_name_is_the_users() {
    let mine = "My own limits.\n";
    let d = Direct::start(Opts {
        scenario: "goal_loop_passes",
        timeout_s: 90,
        rules: vec![direct_support::rule(LIMITS_RULE, mine)],
        ..Opts::default()
    })
    .await;
    let hook =
        GoalHook::for_engine_with_probe("cline", settings(), Arc::new(Always(Command::Idle)))
            .expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![hook as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(limits_text(&d).as_deref(), Some(mine));
    assert_eq!(
        d.summary().rules.len(),
        1,
        "the summary lists the user's rules"
    );
}
