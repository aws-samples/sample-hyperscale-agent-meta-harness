//! Protocol 1.90.0, a whole run: a run started with `commandWindowS` has the goal module build its evidence of a
//! running command with that window. The real `goal` module in the real driver against the fake ACP engine; the stored request names the
//! member (`Opts::request_extra`), the stage names another window (`AGENTD_GOAL_COMMAND_WINDOW_S`), and the module chooses its evidence
//! as the product does, over a `/proc` tree of the test's (`GoalHook::for_engine_over_proc`, an engine user of its own). Once the run has
//! armed it, the module says the window of the probe it built (`GoalHook::command_window`, the probe's own `CommandProbe::window`).
//! Without the member the stage's window is used.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{DirectHook, Hooks};
use common::{plugin_folder, scratch};
use direct_support::{Direct, Opts};
use harness_protocol::runtime::TurnOutcome;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// The waits of the goal module's own tests, so the run ends in seconds, and the stage's command window of 900 s.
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
        ("AGENTD_GOAL_COMMAND_WINDOW_S", "900".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// Runs the agent with the goal module and gives the module back.
async fn run(extra: Option<serde_json::Value>) -> Arc<GoalHook> {
    let d = Direct::start(Opts {
        timeout_s: 90,
        request_extra: extra,
        ..Opts::default()
    })
    .await;
    let proc = scratch("i616-command-window-run").join("proc");
    std::fs::create_dir_all(&proc).unwrap();
    let goal = GoalHook::for_engine_over_proc("cline", settings(), Some((4242, 4343)), proc)
        .expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal.clone() as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    goal
}

#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fix_a_run_started_with_command_window_s_builds_its_evidence_with_that_window()
{
    let goal = run(Some(serde_json::json!({"commandWindowS": 600}))).await;
    assert_eq!(
        goal.command_window(),
        Some(Duration::from_secs(600)),
        "the request's window, over the stage's 900 s"
    );
    // TRIGGER ABSENT: the same run without the member uses the stage's window.
    let goal = run(None).await;
    assert_eq!(goal.command_window(), Some(Duration::from_secs(900)));
}
