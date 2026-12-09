//! Issue 1227: a run of the direct rig does not take the goal plugin folder of the machine it runs on.
//!
//! A run of the rig with no modules of its own took `Hooks::standard`, whose goal settings read the machine (`AGENTD_GOAL_PLUGIN_DIR`,
//! else that folder), so the goal module joined the run there, switched the request's nudge off ("the goal loop sends the follow-up
//! prompts") and the fake engine got one prompt, not two or three. The rig now gives every run an empty plugin folder of its own unless
//! the test names one (`Opts::host_plugin_dir`): a run in process through `App::goal_settings`, a real `agentd serve` through
//! `AGENTD_GOAL_PLUGIN_DIR` in its environment. Outside a session the tests stand for the session's folder with an image-like one
//! (`common::plugin_folder`) named by `AGENTD_GOAL_PLUGIN_DIR`, which the rig read before this change. No AWS call is made.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use direct_support::{Direct, Opts};

/// The variable the goal settings read the plugin folder from (the default is the worker image's folder).
const PLUGIN_DIR_VAR: &str = "AGENTD_GOAL_PLUGIN_DIR";

/// The three tests that failed in a ham session at the base of issue 1227.
const NUDGE_TESTS: [&str; 3] = [
    "direct_invocation::a_nudge_is_sent_after_an_end_turn_that_did_not_say_done_and_stops_at_done",
    "direct_invocation::the_nudge_stops_when_two_prompts_in_a_row_changed_nothing",
    "direct_invocation::the_nudge_stops_at_its_count_while_the_tree_keeps_changing",
];

/// Issue 1227: the three nudge tests, run in a copy of this test program on a host whose goal plugin folder has a `lock.json` (as the
/// session's has), pass.
#[test]
fn i1227_the_nudge_tests_pass_on_a_host_with_a_goal_plugin_folder() {
    let plugins = common::plugin_folder();
    // TRIGGER PRESENT: read from the environment, this folder turns the goal module on, as the session's folder does.
    let settings = GoalSettings::from_lookup(&|k| {
        (k == PLUGIN_DIR_VAR).then(|| plugins.display().to_string())
    });
    assert!(
        GoalHook::for_engine("cline", settings).is_some(),
        "the folder {} does not turn the goal module on",
        plugins.display()
    );
    let mut args = vec!["--exact", "--nocapture", "--test-threads=1"];
    args.extend(NUDGE_TESTS);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(&args)
        .env(PLUGIN_DIR_VAR, &plugins)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 3 passed"),
        "the nudge tests with {PLUGIN_DIR_VAR}={}: {:?}\n{text}",
        plugins.display(),
        out.status
    );
}

/// Issue 1227: a run in process that names no plugin folder gets goal settings from the rig, whose folder holds no `lock.json`, so the
/// goal module is not in the run whatever the machine has.
#[tokio::test(flavor = "multi_thread")]
async fn i1227_a_run_in_process_gets_an_empty_plugin_folder_of_its_own() {
    let d = Direct::start(Opts::default()).await;
    let goal = d
        .app
        .goal_settings
        .get()
        .expect("a run of the rig takes its goal settings from the rig, not from the machine");
    assert!(goal.plugin_dir.is_dir(), "{}", goal.plugin_dir.display());
    assert!(
        goal.plugin_dir.starts_with(&d.dir),
        "{} is not the run's own folder",
        goal.plugin_dir.display()
    );
    assert_eq!(
        std::fs::read_dir(&goal.plugin_dir).unwrap().count(),
        0,
        "{}",
        goal.plugin_dir.display()
    );
    assert!(
        GoalHook::for_engine("cline", goal.clone()).is_none(),
        "the goal module is not in a run of the rig"
    );
}

/// Issue 1227: a test that names a plugin folder gets it, as the golden runs of issue 1169 do.
#[tokio::test(flavor = "multi_thread")]
async fn i1227_a_run_in_process_that_names_a_plugin_folder_gets_it() {
    let plugins = common::plugin_folder();
    let d = Direct::start(Opts {
        host_plugin_dir: Some(plugins.clone()),
        ..Opts::default()
    })
    .await;
    let goal = d.app.goal_settings.get().unwrap();
    assert_eq!(goal.plugin_dir, plugins);
    assert!(GoalHook::for_engine("cline", goal.clone()).is_some());
}

/// Issue 1227: a real `agentd serve` started by the rig names an empty plugin folder of the run in its environment, so it does not
/// read the worker image's default folder of the machine.
#[tokio::test(flavor = "multi_thread")]
async fn i1227_a_real_agentd_serve_gets_an_empty_plugin_folder_of_its_own() {
    let d = Direct::start_process(Opts::default()).await;
    let pid = d.process.as_ref().unwrap().pid();
    let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    let prefix = format!("{PLUGIN_DIR_VAR}=");
    let named: Vec<String> = environ
        .split(|b| *b == 0)
        .filter_map(|e| std::str::from_utf8(e).ok())
        .filter_map(|e| e.strip_prefix(prefix.as_str()))
        .map(str::to_string)
        .collect();
    assert_eq!(
        named.len(),
        1,
        "agentd serve names no plugin folder: {named:?}"
    );
    let dir = std::path::PathBuf::from(&named[0]);
    assert!(
        dir.starts_with(&d.dir),
        "{} is not the run's own folder",
        dir.display()
    );
    assert!(dir.is_dir(), "{}", dir.display());
    assert!(!dir.join("lock.json").exists(), "{}", dir.display());
}

/// The goal setting the child run of [`i1227_the_other_goal_settings_of_a_run_in_process_come_from_the_environment`] sets, and its value.
const POLL_VAR: &str = "AGENTD_GOAL_POLL_MS";
const POLL_MS: u64 = 37;

/// Issue 1227: a run in process whose test names no folder reads every goal setting but the folder from the environment, as
/// `Hooks::standard` does: the loop the harness drives (OpenCode) runs without a plugin folder and keeps the stage's settings.
#[tokio::test(flavor = "multi_thread")]
async fn i1227_a_run_in_process_reads_its_other_goal_settings_from_the_environment() {
    let d = Direct::start(Opts::default()).await;
    let goal = d
        .app
        .goal_settings
        .get()
        .expect("a run of the rig takes its goal settings from the rig, not from the machine");
    let mut want = GoalSettings::from_env();
    want.plugin_dir.clone_from(&goal.plugin_dir);
    assert_eq!(*goal, want);
}

/// Issue 1227: the test above in a copy of this test program whose environment sets a goal setting, so that a rig that read no goal
/// setting from the environment fails it.
#[test]
fn i1227_the_other_goal_settings_of_a_run_in_process_come_from_the_environment() {
    // TRIGGER PRESENT: the value moves the setting away from its default.
    let set = GoalSettings::from_lookup(&|k| (k == POLL_VAR).then(|| POLL_MS.to_string()));
    assert_eq!(set.poll, std::time::Duration::from_millis(POLL_MS));
    assert_ne!(set.poll, GoalSettings::from_lookup(&|_| None).poll);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "--nocapture",
            "--test-threads=1",
            "i1227_host_plugin_folder::i1227_a_run_in_process_reads_its_other_goal_settings_from_the_environment",
        ])
        .env(POLL_VAR, POLL_MS.to_string())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "{POLL_VAR}={POLL_MS}: {:?}\n{text}",
        out.status
    );
}

/// Issue 1227: a test's own `AGENTD_GOAL_PLUGIN_DIR` for a real `agentd serve` (`Opts::agentd_env`) replaces the rig's empty folder.
#[tokio::test(flavor = "multi_thread")]
async fn i1227_a_real_agentd_serve_takes_the_plugin_folder_a_test_names() {
    let plugins = common::plugin_folder();
    let d = Direct::start_process(Opts {
        agentd_env: vec![(PLUGIN_DIR_VAR, plugins.display().to_string())],
        ..Opts::default()
    })
    .await;
    let pid = d.process.as_ref().unwrap().pid();
    let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    let prefix = format!("{PLUGIN_DIR_VAR}=");
    let named: Vec<String> = environ
        .split(|b| *b == 0)
        .filter_map(|e| std::str::from_utf8(e).ok())
        .filter_map(|e| e.strip_prefix(prefix.as_str()))
        .map(str::to_string)
        .collect();
    assert_eq!(named, vec![plugins.display().to_string()]);
}
