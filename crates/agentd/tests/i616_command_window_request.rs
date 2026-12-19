//! Issue 616: the run's own command window. The start request's `commandWindowS` (protocol 1.90.0) comes first, then the stage's
//! `AGENTD_GOAL_COMMAND_WINDOW_S`, then the default, the longer of the run's stall window and 30 minutes. 0 from the request judges each
//! interval alone, as 0 from the stage does; a value outside the range (which control-api refuses) is cut to 5 to 86,400 as the stage's is.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::settings::GoalSettings;
use harness_protocol::direct::GoalOptions;
use std::collections::BTreeMap;
use std::time::Duration;

fn from(pairs: &[(&str, &str)]) -> GoalSettings {
    let m: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

#[test]
fn i616_the_request_window_wins_over_the_stage_and_the_default() {
    let stage = from(&[("AGENTD_GOAL_COMMAND_WINDOW_S", "900")]);
    assert_eq!(
        stage.with_run_command_window(Some(600)).command_window(),
        Duration::from_secs(600)
    );
    assert_eq!(
        from(&[])
            .with_run_command_window(Some(7_200))
            .command_window(),
        Duration::from_secs(7_200)
    );
}

#[test]
fn i616_without_the_member_the_stage_then_the_default() {
    let stage = from(&[("AGENTD_GOAL_COMMAND_WINDOW_S", "900")]);
    assert_eq!(
        stage.with_run_command_window(None).command_window(),
        Duration::from_secs(900)
    );
    assert_eq!(
        from(&[]).with_run_command_window(None).command_window(),
        Duration::from_secs(1_800)
    );
    // The default still follows a longer stall window of the request.
    let longer = from(&[])
        .with_request(&GoalOptions {
            round_window_s: Some(3_600),
            ..GoalOptions::switch(true)
        })
        .with_run_command_window(None);
    assert_eq!(longer.command_window(), Duration::from_secs(3_600));
}

#[test]
fn i616_zero_judges_each_interval_alone_and_the_bounds_are_the_stages() {
    let stage = from(&[("AGENTD_GOAL_COMMAND_WINDOW_S", "900")]);
    assert_eq!(
        stage.with_run_command_window(Some(0)).command_window(),
        Duration::ZERO
    );
    assert_eq!(
        from(&[]).with_run_command_window(Some(1)).command_window(),
        Duration::from_secs(5)
    );
    assert_eq!(
        from(&[])
            .with_run_command_window(Some(99_999))
            .command_window(),
        Duration::from_secs(86_400)
    );
}

/// Issue 616, the review of the command window: the request's window and the stage's `AGENTD_GOAL_COMMAND_WINDOW_S` are cut to 86,400 s,
/// the longest command grace; 86,400 is kept as it is.
#[test]
fn i616_the_window_is_cut_to_86400_seconds() {
    assert_eq!(
        from(&[])
            .with_run_command_window(Some(86_400))
            .command_window(),
        Duration::from_secs(86_400)
    );
    assert_eq!(
        from(&[])
            .with_run_command_window(Some(86_401))
            .command_window(),
        Duration::from_secs(86_400)
    );
    assert_eq!(
        from(&[("AGENTD_GOAL_COMMAND_WINDOW_S", "86400")]).command_window(),
        Duration::from_secs(86_400)
    );
    assert_eq!(
        from(&[("AGENTD_GOAL_COMMAND_WINDOW_S", "86401")]).command_window(),
        Duration::from_secs(86_400)
    );
}
