//! Issue 1337: Codex 0.172.0 starts a curated plugin sync (a git fetch, then GitHub's HTTP API, then an archive of the vendor's backend) and a
//! remote-control loop (a login check of the vendor's backend every second) in every app-server, before any client message. agentd keeps
//! both off in every Codex session: the session `config.toml` holds `[features] plugins = false`, which the kill-switch table requires by
//! name, and the launch carries `CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED=1` (only `1` turns the loop off), which the table
//! requires too, as the bundled profile's `[env]` sets it. The names are written out here, not taken from agentd, so a rename fails this test.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::i524_support;

use agentd::emit::{EmitContext, emit_engine};
use agentd::engine::codex::config::SWITCHES;
use agentd::engine::layout::{check_kill_switches, kill_switches};
use harness_core::engine_profile::{bundled_profile, known_engine};
use i524_support::{config_file, ctx, read_toml, worktree};
use std::collections::BTreeMap;

/// The variable of the app-server's remote-control loop, and the one value that turns it off.
const REMOTE_CONTROL: (&str, &str) = ("CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED", "1");

/// A context of [`ctx`] with its work tree, as a direct run builds it.
fn with_tree() -> EmitContext {
    let c = ctx();
    EmitContext {
        workspace: Some(worktree(&c)),
        ..c
    }
}

/// What the emitter of a Codex turn sets in the launch environment, with its file written.
fn emitted(c: &EmitContext) -> BTreeMap<String, String> {
    emit_engine(c).unwrap().env
}

#[test]
fn i1337_the_written_config_turns_the_plugin_feature_off() {
    let c = with_tree();
    emitted(&c);
    let doc =
        read_toml(&config_file(&c)).expect("the session config.toml is written into CODEX_HOME");
    assert_eq!(
        doc["features"]["plugins"],
        serde_json::Value::Bool(false),
        "features: {}",
        doc["features"]
    );
}

#[test]
fn i1337_the_kill_switch_table_requires_features_plugins_false_and_refuses_a_file_without_it() {
    assert!(
        SWITCHES.contains(&("features.plugins", "false")),
        "SWITCHES does not require features.plugins = false: {SWITCHES:?}"
    );
    let c = with_tree();
    let env = emitted(&c);
    check_kill_switches("codex", &env, None).expect("the written file carries every switch");
    // The line taken out of its table: the launch is refused and the refusal names the key.
    let path = config_file(&c);
    let written = std::fs::read_to_string(&path).unwrap();
    let mut in_features = false;
    let mut dropped = false;
    let mut without = String::new();
    for l in written.lines() {
        if l.starts_with('[') {
            in_features = l == "[features]";
        }
        if in_features && l == "plugins = false" {
            dropped = true;
            continue;
        }
        without.push_str(l);
        without.push('\n');
    }
    assert!(
        dropped,
        "the line plugins = false is not under [features]:\n{written}"
    );
    std::fs::write(&path, &without).unwrap();
    let err = check_kill_switches("codex", &env, None).unwrap_err();
    assert!(err.contains("features.plugins"), "{err}");
    // Turned back on is refused by name too.
    std::fs::write(
        &path,
        written.replace("\nplugins = false\n", "\nplugins = true\n"),
    )
    .unwrap();
    let err = check_kill_switches("codex", &env, None).unwrap_err();
    assert!(err.contains("features.plugins"), "{err}");
}

#[test]
fn i1337_the_emitted_launch_environment_turns_remote_control_off() {
    let c = with_tree();
    let env = emitted(&c);
    assert_eq!(
        env.get(REMOTE_CONTROL.0).map(String::as_str),
        Some(REMOTE_CONTROL.1),
        "{env:?}"
    );
}

#[test]
fn i1337_the_kill_switch_table_requires_the_remote_control_variable_and_refuses_a_launch_without_it()
 {
    let k = kill_switches("codex").expect("codex has a kill-switch table");
    assert!(k.env.contains(&REMOTE_CONTROL), "{:?}", k.env);
    let c = with_tree();
    let mut env = emitted(&c);
    env.remove(REMOTE_CONTROL.0);
    let err = check_kill_switches("codex", &env, None).unwrap_err();
    assert!(err.contains(REMOTE_CONTROL.0), "{err}");
    // Any other value leaves the loop on (only `1` disables it), so it is refused as well.
    env.insert(REMOTE_CONTROL.0.to_string(), "true".to_string());
    let err = check_kill_switches("codex", &env, None).unwrap_err();
    assert!(err.contains(REMOTE_CONTROL.0), "{err}");
}

#[test]
fn i1337_the_bundled_codex_profile_sets_the_remote_control_variable() {
    let profile = bundled_profile(known_engine("codex").unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        profile.env.get(REMOTE_CONTROL.0).map(String::as_str),
        Some(REMOTE_CONTROL.1),
        "{:?}",
        profile.env
    );
}

/// Issue 1531: Codex 0.172.0 writes every trace line of its AWS libraries into its log database, the session token among them, and no key sets
/// that database's level. A `log_dir` that can be no folder leaves Codex without the database, and a launch without the key is refused.
#[test]
fn i1531_a_codex_session_has_no_folder_for_its_log_database_and_no_launch_without_that_key() {
    let c = with_tree();
    let env = emitted(&c);
    let path = config_file(&c);
    let doc = read_toml(&path).unwrap();
    let dir = doc["log_dir"]
        .as_str()
        .expect("config.toml names no log_dir");
    // Codex makes this folder before it opens the database. That fails for every user, root included.
    assert!(std::fs::create_dir_all(dir).is_err(), "{dir} can be made");
    check_kill_switches("codex", &env, None).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    let line = format!("log_dir = \"{dir}\"\n");
    assert!(written.contains(&line), "{written}");
    for other in ["", "log_dir = \"/tmp\"\n"] {
        std::fs::write(&path, written.replace(&line, other)).unwrap();
        let err = check_kill_switches("codex", &env, None).unwrap_err();
        assert!(err.contains("log_dir"), "{err}");
    }
}
