//! Issue 1174 (protocol 1.78.0): the summary of a run that the goal loop's brake ended names the stop (`DirectSummary.goalStop`): the brake's
//! rule, and how many files of the delivered work differ from the run's base outside the harness's own records (`workFiles`). run-session
//! reads it to end such a run `stalled`. The words of the detail are not the record.
//!
//! * A brake inside a round after the engine wrote only the goal card (`.ham/lifecycle/GOAL.md`): `round-no-progress` with no work file.
//! * Rounds in a row that changed no file, after a first prompt that wrote two source files: `no-progress` with those two files.
//! * A run the goal loop did not stop: no `goalStop`.
//! * The pure count: the records folders are left out, every other path counts.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::records::{Records, work_files};
use common::plugin_folder;
use direct_support::{Direct, Opts};
use harness_protocol::direct::{DirectGoalStop, DirectOutcome};
use std::collections::BTreeMap;
use std::sync::Arc;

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
        ("AGENTD_GOAL_LOOK_EVERY_MS", "50".to_string()),
        ("AGENTD_GOAL_ROUND_WINDOW_S", "10".to_string()),
        ("AGENTD_GOAL_ROUND_MIN_CALLS", "3".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    for (k, v) in extra {
        m.insert((*k).to_string(), (*v).to_string());
    }
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

async fn run(scenario: &'static str, s: GoalSettings) -> Direct {
    let d = Direct::start(Opts {
        scenario,
        timeout_s: 90,
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::for_engine("cline", s).expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn i1174_a_brake_after_an_edit_of_the_records_alone_records_the_rule_and_no_work_file() {
    let d = run(
        "goal_records_only",
        settings(&[
            ("AGENTD_GOAL_NEW_CALLS", "0"),
            ("AGENTD_STALL_BUSY_PCT", "0"),
        ]),
    )
    .await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    // TRIGGER PRESENT: the engine wrote the goal card, which the delivered commit holds and `filesChanged` counts.
    assert!(d.worktree().join(".ham/lifecycle/GOAL.md").exists());
    assert!(s.git.files_changed >= 1, "{:?}", s.git);
    assert_eq!(
        s.goal_stop,
        Some(DirectGoalStop {
            rule: "round-no-progress".into(),
            work_files: Some(0),
        }),
        "{:?}",
        s.git
    );
    let wire = serde_json::to_value(&s).unwrap();
    assert_eq!(wire["goalStop"]["rule"], "round-no-progress", "{wire}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1174_a_brake_after_source_files_changed_counts_them() {
    let d = run("goal_idle_rounds", settings(&[])).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    let stop = s
        .goal_stop
        .clone()
        .expect("the goal loop's brake ended the run");
    assert_eq!(stop.rule, "no-progress");
    assert!(
        stop.work_files.is_some_and(|n| n >= 1),
        "the first prompt wrote source files: {stop:?} {:?}",
        s.git
    );
    assert!(!stop.left_no_work());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1174_a_run_the_goal_loop_did_not_stop_has_no_goal_stop() {
    let d = run("goal_loop_passes", settings(&[])).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert_eq!(s.goal_stop, None);
    assert!(serde_json::to_value(&s).unwrap().get("goalStop").is_none());
}

fn paths(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn i1174_the_count_leaves_out_only_the_record_folders() {
    let records = paths(&[
        ".ham/lifecycle/GOAL.md",
        ".ham/lifecycle/LOG.md",
        ".ham/lifecycle/red/01-x.txt",
        ".ham/research/01-x.md",
        ".ham/context/INDEX.md",
        ".ham/records",
        ".cah/lifecycle/LOG.md", // COMPAT-CAH-DATA: the earlier records folder
    ]);
    assert_eq!(work_files(&records, &Records::Default), 0);
    let mut mixed = records.clone();
    mixed.extend(paths(&[
        "src/calc.py",
        ".hamster/x",
        "docs/lifecycle/LOG.md",
        "AGENTS.md",
        ".ham/test-command",
    ]));
    assert_eq!(work_files(&mixed, &Records::Default), 5);
    // A repository whose locator moves the records to `docs`: its lifecycle, research and context folders are records too.
    let moved = Records::Moved("docs".into());
    assert_eq!(work_files(&mixed, &moved), 4);
    assert_eq!(work_files(&paths(&["docs/user-guide.md"]), &moved), 1);
}

// The locator `records` lives only in the hidden folders (`.ham`, `.cah`; COMPAT-CAH-DATA). A folder the locator moves the records to holds them in its
// `lifecycle/`, `research/` and `context/` only: a project file named `records` in it, or a folder of that name, is work.
#[test]
fn i1174_a_moved_folder_has_no_locator_of_its_own() {
    let moved = Records::Moved("docs".into());
    assert_eq!(
        work_files(&paths(&["docs/records/customer.md"]), &moved),
        1,
        "TRIGGER PRESENT: docs/records/customer.md is a project file"
    );
    assert_eq!(work_files(&paths(&["docs/records"]), &moved), 1);
    assert_eq!(
        work_files(&paths(&[".ham/records", ".cah/records"]), &moved), // COMPAT-CAH-DATA
        0
    );
    // No folder under the hidden ones is a locator either: only the file.
    assert_eq!(
        work_files(&paths(&[".ham/records/notes.md"]), &Records::Default),
        1
    );
}

// A stop the end sequence replaced (an object of the end of the run that another writer had put first) is no goal-loop stop any more: the
// summary names the conflict, and `goalStop` is left out, so run-session does not read the run as stalled for the brake.
#[tokio::test(flavor = "multi_thread")]
async fn i1174_a_brake_whose_end_became_an_upload_conflict_has_no_goal_stop() {
    let d = Direct::start(Opts {
        scenario: "goal_records_only",
        timeout_s: 90,
        ..Opts::default()
    })
    .await;
    d.aws.put(
        &harness_protocol::direct::s3::bundle_key(direct_support::RUN),
        b"not a bundle".to_vec(),
    );
    let goal = GoalHook::for_engine(
        "cline",
        settings(&[
            ("AGENTD_GOAL_NEW_CALLS", "0"),
            ("AGENTD_STALL_BUSY_PCT", "0"),
        ]),
    )
    .expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let s = d.summary();
    assert!(s.label.contains("already existed"), "{}", s.label);
    assert_eq!(
        s.goal_stop, None,
        "TRIGGER PRESENT: the conflict keeps the brake's stop"
    );
}

// The summary's own conflict is reclassified after the modules wrote their members: `goalStop` goes with the old end.
#[test]
fn i1174_a_reclassified_summary_has_no_goal_stop() {
    let mut s: harness_protocol::direct::DirectSummary = serde_json::from_value(serde_json::json!({
        "schemaVersion": 1, "runId": "01M4XTESTRUNDIRECT00000001", "agentId": "direct", "turn": 1,
        "outcome": "stopped_other", "label": "Cline stopped: the harness ended the run (x)", "detail": "The harness ended the run: x.",
        "stopReason": null, "turnOutcome": "completed", "clineMessage": null, "error": null,
        "model": {"id": "m", "region": "us-east-1"}, "engine": {"name": "cline"}, "rules": [],
        "rulesPreflight": {"ran": false}, "request": {"sha256": "ab", "promptBytes": 1},
        "nudge": {"requested": false, "honored": false}, "usage": null, "toolCalls": 0,
        "timing": {"startedAt": "2026-12-06T00:00:00Z", "endedAt": "2026-12-06T00:00:01Z", "wallS": 1},
        "git": {"committedByHarness": false, "filesChanged": 0}, "snapshots": {"count": 0},
        "packages": {"enabled": false, "requests": 0, "bytes": 0, "byPrefix": {}, "statuses": {}},
        "faultHint": null, "versions": {"agentd": "0.1.0", "protocol": "1.80.0"},
        "goalStop": {"rule": "round-no-progress", "workFiles": 0}
    }))
    .unwrap();
    agentd::direct::summary::reclassify(
        &mut s,
        &agentd::direct::classify::upload_conflict("summary.json"),
        None,
    );
    assert_eq!(s.goal_stop, None);
}

// The end count uses the records the run chose at its start. A run that writes `.ham/records` naming `docs` and then `docs/lifecycle/GOAL.md`
// changed a project file of the repository as it was at the start: `docs/lifecycle` was no records folder then.
#[tokio::test(flavor = "multi_thread")]
async fn i1174_a_locator_the_run_wrote_does_not_move_the_records_of_the_count() {
    let d = run(
        "goal_locator_written_later",
        settings(&[
            ("AGENTD_GOAL_NEW_CALLS", "0"),
            ("AGENTD_STALL_BUSY_PCT", "0"),
        ]),
    )
    .await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    assert!(d.worktree().join(".ham/records").exists());
    assert!(d.worktree().join("docs/lifecycle/GOAL.md").exists());
    let stop = s
        .goal_stop
        .clone()
        .expect("the goal loop's brake ended the run");
    assert_eq!(
        stop.work_files,
        Some(1),
        "TRIGGER PRESENT: the locator written by the run moved the records of the count: {stop:?} {:?}",
        s.git
    );
}

// A repository whose locator names `docs` from the start: a file under `docs/records/` is a project file, and the run that wrote only it
// did work.
#[tokio::test(flavor = "multi_thread")]
async fn i1174_a_file_under_the_moved_folders_records_counts_in_a_run() {
    let d = Direct::start(Opts {
        scenario: "goal_moved_records_file",
        timeout_s: 90,
        repo_files: vec![(".ham/records", "docs\n")],
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::for_engine(
        "cline",
        settings(&[
            ("AGENTD_GOAL_NEW_CALLS", "0"),
            ("AGENTD_STALL_BUSY_PCT", "0"),
        ]),
    )
    .expect("the plugin folder is in the repository");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedOther,
        "{}",
        d.engine_trace()
    );
    assert!(d.worktree().join("docs/records/customer.md").exists());
    let stop = s
        .goal_stop
        .clone()
        .expect("the goal loop's brake ended the run");
    assert_eq!(stop.work_files, Some(1), "{stop:?} {:?}", s.git);
    assert!(!stop.left_no_work());
}
