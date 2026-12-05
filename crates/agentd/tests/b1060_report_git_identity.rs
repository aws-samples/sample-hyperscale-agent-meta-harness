//! The global git identity of the clean-checkout report's commands.
//!
//! The engine's home holds the run's agent identity as its global git identity (`<home>/.gitconfig`). The report's commands run with a
//! home of their own, so a test that makes a repository and commits in it must find the same identity there, or it passes in the
//! engine's session and fails only in the report. Every command here is harmless: `git init`, `git config`, an empty commit and
//! `git log` in a scratch folder. No AWS call is made.
#![allow(clippy::unwrap_used)]

mod common;

use agentd::direct::report::plan::PlannedStep;
use agentd::direct::report::run::{RunEnv, capture, run_step};
use agentd::workspace::AGENT_AUTHOR;
use harness_protocol::direct::{TestCommandSource, TestStepRole};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn env_for(work: &Path) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: work.to_path_buf(),
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
    }
}

fn step(command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    }
}

/// A scratch report folder with its checkout, and the environment of its steps.
fn report(label: &str) -> (RunEnv, PathBuf) {
    let work = common::scratch(label);
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    (env_for(&work), cwd)
}

async fn run_in(env: &RunEnv, cwd: &Path, command: &str) -> harness_protocol::direct::TestStep {
    run_step(env, &step(command), cwd, Duration::from_secs(60), 8192).await
}

fn agent_line() -> String {
    format!("{}/{}", AGENT_AUTHOR.0, AGENT_AUTHOR.1)
}

#[tokio::test]
async fn b1060_a_step_reads_the_agent_as_its_global_git_identity_and_nothing_else() {
    let (env, cwd) = report("b1060-global-list");
    let s = run_in(&env, &cwd, "git config --global --list").await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    let lines: Vec<&str> = s.output_tail.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!("user.name={}", AGENT_AUTHOR.0),
            format!("user.email={}", AGENT_AUTHOR.1)
        ],
        "{}",
        s.output_tail
    );
}

#[tokio::test]
async fn b1060_a_step_that_commits_in_a_fresh_repository_with_no_identity_commits_as_the_agent() {
    // `user.useConfigOnly` stands in for the worker's microVM, where git finds no system configuration and cannot guess an address: the
    // commit needs an identity from a configuration file, as it does there.
    let (env, cwd) = report("b1060-fresh-commit");
    let s = run_in(
        &env,
        &cwd,
        "git init -q fixture && cd fixture && git -c user.useConfigOnly=true commit --allow-empty -q -m first && git log -1 --format=%an/%ae",
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    assert_eq!(
        s.output_tail.lines().last(),
        Some(agent_line().as_str()),
        "{}",
        s.output_tail
    );
}

#[tokio::test]
async fn b1060_a_fixture_repository_with_its_own_identity_commits_under_it_in_the_report() {
    // Regression: a repository's own user.name and user.email outrank the global identity.
    let (env, cwd) = report("b1060-fixture-identity");
    let s = run_in(
        &env,
        &cwd,
        "git init -q fixture && cd fixture && git config user.name Fixture && git config user.email fixture@example.invalid && git commit --allow-empty -q -m first && git log -1 --format=%an/%ae",
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    assert_eq!(
        s.output_tail.lines().last(),
        Some("Fixture/fixture@example.invalid"),
        "{}",
        s.output_tail
    );
}

#[tokio::test]
async fn b1060_the_engines_own_gitconfig_never_reaches_a_step() {
    // The engine may change the file in its home; the steps get the harness's text, never a file the engine wrote.
    let (mut env, cwd) = report("b1060-engine-file");
    let engine_home = env.work.join("engine-home");
    std::fs::create_dir_all(&engine_home).unwrap();
    std::fs::write(
        engine_home.join(".gitconfig"),
        "[user]\n\tname = engine changed\n\temail = engine@example.invalid\n[alias]\n\tst = status\n",
    )
    .unwrap();
    env.engine_home = Some(engine_home);
    let s = run_in(&env, &cwd, "git config --global --list").await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    assert!(
        s.output_tail
            .lines()
            .any(|l| l == format!("user.name={}", AGENT_AUTHOR.0)),
        "{}",
        s.output_tail
    );
    assert!(!s.output_tail.contains("engine"), "{}", s.output_tail);
}

#[tokio::test]
async fn b1060_a_helper_of_the_report_reads_the_same_identity() {
    let (env, cwd) = report("b1060-capture");
    let out = capture(
        &env,
        "git config --global user.name",
        &cwd,
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(
        out.as_deref(),
        Some(format!("{}\n", AGENT_AUTHOR.0).as_str())
    );
}

#[tokio::test]
async fn b1060_a_command_that_names_no_global_file_runs_without_the_identity() {
    // The way to run a command of the report without the identity: `.ham/test-command` names the variable on its line.
    let (env, cwd) = report("b1060-no-global");
    let s = run_in(
        &env,
        &cwd,
        "GIT_CONFIG_GLOBAL=/dev/null git config --global user.name",
    )
    .await;
    assert_eq!(s.exit_code, Some(1), "{}", s.output_tail);
    assert!(!s.output_tail.contains(AGENT_AUTHOR.0), "{}", s.output_tail);
}
