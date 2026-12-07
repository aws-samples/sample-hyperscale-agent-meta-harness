//! The engine's global git identity.
//!
//! In a stored run the engine's model looked up `git config --global --list`, found no file in its home, and then committed with
//! `git -c user.name=...` copying the newest commit's author, which was the harness's DOX starter. A direct run gives the engine the
//! run's agent identity as its global one (`<home>/.gitconfig`) before the engine starts, and sets no author or committer variable, so a
//! repository's own identity (a test fixture's) keeps precedence. These tests run the whole driver in process against the fake AWS and
//! the fake engine, which writes down its environment, and then run git with exactly that environment. No AWS call is made.
// Issue 1112, the identity half.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

/// The environment the fake engine was started with, as it wrote it down.
fn engine_env(d: &Direct) -> BTreeMap<String, String> {
    d.engine_probe()
        .lines()
        .skip_while(|l| *l != "--- env")
        .skip(1)
        .take_while(|l| !l.starts_with("---"))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// git as the engine's shell runs it: the engine's environment and nothing else. `PATH` is the test's, to find git; the system
/// configuration is left out as the worker image has none, so a setting of the host cannot answer for the engine.
fn git_as_engine(env: &BTreeMap<String, String>, dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(env)
        .env("PATH", std::env::var("PATH").unwrap())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// `git init` and one empty commit in `dir` under the engine's environment, after `setup` ran there; the commit's author and committer.
fn commit_in(env: &BTreeMap<String, String>, dir: &Path, setup: &[&[&str]]) -> String {
    std::fs::create_dir_all(dir).unwrap();
    let init = git_as_engine(env, dir, &["init", "-q"]);
    assert!(init.status.success(), "git init: {init:?}");
    for args in setup {
        let o = git_as_engine(env, dir, args);
        assert!(o.status.success(), "git {args:?}: {o:?}");
    }
    let commit = git_as_engine(env, dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
    assert!(commit.status.success(), "git commit: {commit:?}");
    text(&git_as_engine(
        env,
        dir,
        &["log", "-1", "--format=%an <%ae> | %cn <%ce>"],
    ))
}

const AGENT: &str = "ham agent <agent@harness.invalid> | ham agent <agent@harness.invalid>";

#[tokio::test(flavor = "multi_thread")]
async fn i1112_the_engines_global_git_identity_is_the_agent_identity() {
    let d = Direct::start(Opts::default()).await;
    d.invoke().await;
    let env = engine_env(&d);
    let home = env.get("HOME").cloned().unwrap_or_default();
    assert!(!home.is_empty(), "the engine's environment names its HOME");
    let outside = d.agent_data().join("tmp");
    let get = |key: &str| {
        let o = git_as_engine(&env, &outside, &["config", "--global", "--get", key]);
        (o.status.code(), text(&o))
    };
    assert_eq!(
        get("user.name"),
        (Some(0), "ham agent".to_string()),
        "git config --global user.name in the engine's environment (HOME {home})"
    );
    assert_eq!(
        get("user.email"),
        (Some(0), "agent@harness.invalid".to_string()),
        "git config --global user.email in the engine's environment (HOME {home})"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1112_a_commit_in_a_new_repository_of_the_engine_carries_the_agent_identity() {
    let d = Direct::start(Opts::default()).await;
    d.invoke().await;
    let env = engine_env(&d);
    let fresh = d.agent_data().join("tmp").join("fresh-repo");
    assert_eq!(commit_in(&env, &fresh, &[]), AGENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1112_a_fixture_repository_with_its_own_identity_keeps_it() {
    let d = Direct::start(Opts::default()).await;
    d.invoke().await;
    let env = engine_env(&d);
    let tmp = d.agent_data().join("tmp");
    // A repository's own settings outrank the global file.
    let local = commit_in(
        &env,
        &tmp.join("fixture-local"),
        &[
            &["config", "user.name", "fixture tester"],
            &["config", "user.email", "fixture@example.invalid"],
        ],
    );
    assert_eq!(
        local,
        "fixture tester <fixture@example.invalid> | fixture tester <fixture@example.invalid>"
    );
    // A test that points HOME at a fixture home of its own reads that home's file, not the engine's.
    let fixture_home = tmp.join("fixture-home");
    std::fs::create_dir_all(&fixture_home).unwrap();
    std::fs::write(
        fixture_home.join(".gitconfig"),
        "[user]\n\tname = home tester\n\temail = home@example.invalid\n",
    )
    .unwrap();
    let mut with_home = env.clone();
    with_home.insert("HOME".to_string(), fixture_home.display().to_string());
    let by_home = commit_in(&with_home, &tmp.join("fixture-home-repo"), &[]);
    assert_eq!(
        by_home,
        "home tester <home@example.invalid> | home tester <home@example.invalid>"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1112_the_engines_environment_names_no_author_committer_or_global_file() {
    let d = Direct::start(Opts::default()).await;
    d.invoke().await;
    let env = engine_env(&d);
    assert!(env.contains_key("HOME"), "the probe wrote the environment");
    let named: Vec<&String> = env
        .keys()
        .filter(|k| {
            k.starts_with("GIT_AUTHOR_")
                || k.starts_with("GIT_COMMITTER_")
                || k.as_str() == "GIT_CONFIG_GLOBAL"
        })
        .collect();
    assert!(
        named.is_empty(),
        "the engine's environment sets {named:?}: it would outrank a repository's own identity or a fixture home"
    );
}

#[test]
fn i1112_an_entry_already_at_the_engines_gitconfig_is_left_as_it_is() {
    use agentd::checked_write::Host;
    use agentd::workspace::{GlobalIdentity, write_global_identity};
    use std::os::unix::fs::symlink;
    let d = common::scratch("i1112-kept");
    let config_get = |file: &Path, key: &str| {
        text(
            &Command::new("git")
                .args(["config", "--file"])
                .arg(file)
                .args(["--get", key])
                .output()
                .unwrap(),
        )
    };
    // Nothing there: the file is made, and git reads the agent identity from it.
    let fresh = d.join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    assert_eq!(
        write_global_identity(&Host, &fresh).unwrap(),
        GlobalIdentity::Written
    );
    let made = fresh.join(".gitconfig");
    assert_eq!(config_get(&made, "user.name"), "ham agent");
    assert_eq!(config_get(&made, "user.email"), "agent@harness.invalid");
    // A later invocation of the run: what is there is kept as it is.
    let before = std::fs::read(&made).unwrap();
    assert_eq!(
        write_global_identity(&Host, &fresh).unwrap(),
        GlobalIdentity::Kept
    );
    assert_eq!(std::fs::read(&made).unwrap(), before);
    // The engine's own file of an earlier invocation stays as the engine left it.
    let own = d.join("own");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join(".gitconfig"), "[core]\n\tpager = cat\n").unwrap();
    assert_eq!(
        write_global_identity(&Host, &own).unwrap(),
        GlobalIdentity::Kept
    );
    assert_eq!(
        std::fs::read_to_string(own.join(".gitconfig")).unwrap(),
        "[core]\n\tpager = cat\n"
    );
    // A link at the path is not followed: its target is not written, and the link stays a link.
    let linked = d.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    let target = d.join("elsewhere.txt");
    std::fs::write(&target, "outside\n").unwrap();
    symlink(&target, linked.join(".gitconfig")).unwrap();
    assert_eq!(
        write_global_identity(&Host, &linked).unwrap(),
        GlobalIdentity::Kept
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "outside\n");
    assert!(
        std::fs::symlink_metadata(linked.join(".gitconfig"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // A link to nothing: nothing is made where it points.
    let dangling = d.join("dangling");
    std::fs::create_dir_all(&dangling).unwrap();
    symlink(d.join("missing.txt"), dangling.join(".gitconfig")).unwrap();
    assert_eq!(
        write_global_identity(&Host, &dangling).unwrap(),
        GlobalIdentity::Kept
    );
    assert!(!d.join("missing.txt").exists());
}

/// The host's file calls, but the write puts down the first half of the bytes and is then refused, or the close is refused.
#[derive(Debug)]
struct Refused {
    at_close: bool,
}

impl agentd::checked_write::FileCalls for Refused {
    fn write(&self, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write as _;
        if self.at_close {
            return file.write_all(bytes);
        }
        file.write_all(&bytes[..bytes.len() / 2])?;
        Err(std::io::Error::from_raw_os_error(28))
    }

    fn close(&self, file: std::fs::File) -> std::io::Result<()> {
        drop(file);
        if self.at_close {
            return Err(std::io::Error::from_raw_os_error(28));
        }
        Ok(())
    }
}

#[test]
fn i1112_a_refused_write_of_the_engines_gitconfig_leaves_no_half_file() {
    use agentd::checked_write::Host;
    use agentd::workspace::{GlobalIdentity, write_global_identity};
    let d = common::scratch("i1112-refused");
    for at_close in [false, true] {
        let home = d.join(format!("home-{at_close}"));
        std::fs::create_dir_all(&home).unwrap();
        let err = write_global_identity(&Refused { at_close }, &home).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(28), "the refusal is the answer");
        assert!(
            std::fs::symlink_metadata(home.join(".gitconfig")).is_err(),
            "a refused write (at close: {at_close}) leaves nothing that a later invocation would keep"
        );
        // The next invocation of the run writes the whole file.
        assert_eq!(
            write_global_identity(&Host, &home).unwrap(),
            GlobalIdentity::Written
        );
        assert!(
            std::fs::read_to_string(home.join(".gitconfig"))
                .unwrap()
                .contains("\tname = ham agent\n\temail = agent@harness.invalid\n")
        );
    }
}

#[test]
fn i1112_a_home_that_does_not_exist_is_an_error_and_never_a_kept_file() {
    // Only an entry already at the path is kept; any other error of the create is the answer, and the caller ends the invocation with
    // it.
    use agentd::checked_write::Host;
    use agentd::workspace::write_global_identity;
    let d = common::scratch("i1112-missing");
    let missing = d.join("no-such-home");
    let err = write_global_identity(&Host, &missing).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(
        std::fs::symlink_metadata(&missing).is_err(),
        "nothing is made"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1112_a_later_invocation_keeps_the_gitconfig_already_in_the_engines_home() {
    let d = Direct::start(Opts::default()).await;
    // The run's home as an earlier invocation left it: the engine changed its own global file there.
    let home = d.agent_data().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[user]\n\tname = earlier engine\n\temail = earlier@example.invalid\n",
    )
    .unwrap();
    d.invoke().await;
    let env = engine_env(&d);
    let o = git_as_engine(
        &env,
        &d.agent_data().join("tmp"),
        &["config", "--global", "--get", "user.name"],
    );
    assert_eq!(text(&o), "earlier engine", "the engine's own file is kept");
    assert!(
        d.log.lines().iter().any(|l| l
            .contains("direct engine git identity: the engine's home keeps its own .gitconfig")),
        "the log says the home kept its own file"
    );
}
