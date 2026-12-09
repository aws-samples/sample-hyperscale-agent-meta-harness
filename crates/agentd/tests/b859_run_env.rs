//! Issue 877: a direct run starts its engine with git's settings for the run's own folders.
//!
//! `tests/b859_scratch_git.rs` proves with real git what the settings do. This test proves that the driver itself puts them in the
//! engine's home (`<home>/.gitconfig`, issue 1214) for the repository and the temp folder of that run, and none in git's variables of the
//! engine's environment: the whole run in process, against the fake AWS and the fake engine, which writes down the directory it was
//! started in and its environment. No AWS call is made.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts};
use std::collections::BTreeMap;

#[tokio::test(flavor = "multi_thread")]
async fn b859_a_direct_run_starts_the_engine_with_gits_settings_for_its_own_folders() {
    let d = Direct::start(Opts::default()).await;
    d.invoke().await;
    let probe = d.engine_probe();
    let started_in = probe.lines().next().unwrap_or_default().to_string();
    let env: BTreeMap<&str, &str> = probe
        .lines()
        .skip_while(|l| *l != "--- env")
        .skip(1)
        .take_while(|l| !l.starts_with("---"))
        .filter_map(|l| l.split_once('='))
        .collect();
    let repo = d.worktree().display().to_string();
    let tmp = d.agent_data().join("tmp").display().to_string();
    assert_eq!(
        started_in, repo,
        "the engine starts in the run's repository"
    );
    assert_eq!(env.get("TMPDIR").copied(), Some(tmp.as_str()));
    let git_vars: Vec<&&str> = env.keys().filter(|k| k.starts_with("GIT_")).collect();
    assert!(
        git_vars.is_empty(),
        "the engine's environment carries git variables {git_vars:?}"
    );
    let home = env.get("HOME").copied().unwrap_or_default();
    assert_eq!(home, d.agent_data().join("home").display().to_string());
    // git itself reads the three values from the engine's home, in their order.
    let out = std::process::Command::new("git")
        .args(["config", "--global", "--get-all", "safe.directory"])
        .current_dir("/")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let read: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    let wanted = [repo.clone(), format!("{repo}/*"), format!("{tmp}/*")];
    assert_eq!(
        read, wanted,
        "the engine's home should name three safe.directory settings for the run's folders"
    );
}
