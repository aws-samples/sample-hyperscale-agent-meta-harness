//! The helpers of the tests of the base leg of the test report: a small repository made for one test, the input of a base
//! leg that runs in the test's own process (no sandbox, no test user: the steps are `sh` scripts of the repository) and the waits for
//! what the leg writes. No test sleeps to decide: each waits for a file to say what it waits for.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::Settings as ReportSettings;
use agentd::direct::report::base::{BaseLeg, LegInput, Started};
use agentd::logging::MemoryLog;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a test waits for a leg to write what it waits for.
pub const WAIT: Duration = Duration::from_secs(90);

/// A failing pytest line and its summary, exit 1.
pub const FAILS: &str = "echo 'FAILED tests/test_calc.py::test_old - assert 1 == 2'\necho '1 failed, 1 passed in 0.01s'\nexit 1\n";

/// A repository made for one test: its folder, the repository and its one commit.
pub struct Repo {
    pub root: PathBuf,
    pub repo: PathBuf,
    pub base: String,
}

/// A repository with `files`, committed once.
pub fn repo_with(label: &str, files: &[(&str, &str)]) -> Repo {
    let root = common::scratch(label);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for (path, text) in files {
        let p = repo.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    common::git(&repo, &["init", "-q", "-b", "main"]);
    common::git(&repo, &["add", "."]);
    common::git(&repo, &["commit", "-q", "-m", "base"]);
    let base = common::git(&repo, &["rev-parse", "HEAD"]);
    Repo { root, repo, base }
}

pub fn settings(step: Duration) -> ReportSettings {
    ReportSettings {
        enabled: true,
        budget: Duration::ZERO,
        step,
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_build: None,
        guess_workspace: true,
    }
}

impl Repo {
    /// The folder the leg writes: `<root>/config/base-tests`.
    pub fn dir(&self) -> PathBuf {
        self.root.join("config/base-tests")
    }

    pub fn md(&self) -> PathBuf {
        self.dir().join("report.md")
    }

    /// The leg's input: this repository's base, no sandbox, no test user, the test's own `PATH`.
    pub fn input(&self, step: Duration) -> LegInput {
        for d in ["home", "agent"] {
            std::fs::create_dir_all(self.root.join(d)).unwrap();
        }
        LegInput {
            run_id: "01MA0000000000000000000590".to_string(),
            base: self.base.clone(),
            repo: self.repo.clone(),
            dir: self.dir(),
            agent_data: self.root.join("agent"),
            data_root: self.root.clone(),
            path: std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect(),
            settings: settings(step),
            engine_uid: None,
            sandbox: None,
            engine_env: std::collections::BTreeMap::new(),
            engine_home: self.root.join("home"),
            cargo_config: None,
            test_command: None,
        }
    }

    /// Starts the leg of this repository with a step limit of `step`.
    pub async fn start(&self, step: Duration) -> (Started, Arc<MemoryLog>) {
        let log = MemoryLog::new();
        let started = BaseLeg::start(self.input(step), WAIT, log.clone()).await;
        (started, log)
    }
}

/// Waits until `path` holds `needle` or the time is up; the text read then, if it holds the needle.
pub async fn wait_for(path: &Path, needle: &str, within: Duration) -> Option<String> {
    let until = Instant::now() + within;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.contains(needle)
        {
            return Some(text);
        }
        if Instant::now() > until {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until the first line of `path` is a state other than `state: running`; the text then.
pub async fn wait_ended(path: &Path, within: Duration) -> String {
    let until = Instant::now() + within;
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.starts_with("state: ") && !text.starts_with("state: running") {
            return text;
        }
        assert!(
            Instant::now() < until,
            "{} still says {text:?}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Whether `pid` is a live process (gone, or a zombie, is not).
pub fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        s.rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next().map(str::to_string))
            .is_some_and(|state| state != "Z" && state != "X")
    })
}

/// The pid in `file` once the file holds one.
pub async fn pid_in(file: &Path, within: Duration) -> Option<u32> {
    let until = Instant::now() + within;
    loop {
        if let Some(pid) = std::fs::read_to_string(file)
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok())
        {
            return Some(pid);
        }
        if Instant::now() > until {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until `pid` is gone; whether it went. A process still there is killed, so a failing test leaves none behind.
pub async fn gone_within(pid: u32, within: Duration) -> bool {
    let until = Instant::now() + within;
    while alive(pid) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let still = alive(pid);
    if still {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    !still
}

/// The lines of `text` that name a failing test (`  - <command> :: <name>`).
pub fn named(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.starts_with("  - ")).collect()
}
