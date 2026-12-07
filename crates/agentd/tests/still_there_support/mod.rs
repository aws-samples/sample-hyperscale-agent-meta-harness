//! A git call of the worker that is given up while a real stand-in git runs: `tests/i974_git_still_there.rs` and the log test
//! of `tests/b854_recover.rs` use it.
//!
//! The stand-in ignores `SIGTERM`, writes its process id to a file and then sleeps for a minute as the same process. The call is the
//! product's own (`workspace::git_until_ended_by_for_tests`), whose group and process are ended with the signal the caller names:
//! `SIGTERM` leaves the stand-in there, the product's `SIGKILL` ends it.
#![allow(dead_code, clippy::unwrap_used)]

use agentd::direct::snapshot::GiveUp;
use agentd::workspace;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What the worker gives a git that it has ended to be gone (`GIT_END_LIMIT` in the worker's `workspace.rs`): 2 s.
pub const GIT_END: Duration = Duration::from_secs(2);

/// How long a caller waits at most for the stand-in to start or to be gone.
pub const LONG: Duration = Duration::from_secs(120);

/// The clock the call runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    /// A runtime of one thread whose clock is paused: it moves only to the next timer of the runtime, and only while nothing else can
    /// run (tokio's rule for a paused clock). The time the call took on it is the time its own timers made it wait, whatever the load
    /// of the machine. Only for a stand-in that stays: a git that ends races the timer of the wait, which a paused clock reaches at once.
    Paused,
    /// A runtime with threads on the wall clock.
    Wall,
}

/// What one given-up call answered and took.
#[derive(Debug)]
pub struct Ended {
    /// The call's answer, an error as its text.
    pub said: Result<String, String>,
    /// From the moment the give-up came to the call's return, on the runtime's clock (on [`Clock::Paused`], the time the call waited).
    pub took: Duration,
    /// The same on the wall clock.
    pub took_wall: Duration,
    /// The stand-in's process id.
    pub pid: u32,
}

/// The full path of `name` on this machine's search path.
pub fn program(name: &str) -> String {
    let found = std::process::Command::new("sh")
        .args(["-c", &format!("command -v {name}")])
        .output()
        .unwrap();
    let real = String::from_utf8(found.stdout).unwrap().trim().to_string();
    assert!(real.starts_with('/'), "{name} on the search path: {real:?}");
    real
}

/// The stand-in git in a folder of its own, which leads the call's search path. It ignores `SIGTERM` (a signal that is ignored stays
/// ignored across `exec`), writes its process id to `ready` once it does, and then sleeps for a minute.
fn stubborn_git(dir: &Path, ready: &Path) -> PathBuf {
    let bin = dir.join("stubborn-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\ntrap '' TERM\necho $$ > '{ready}.part'\n'{mv}' '{ready}.part' '{ready}'\nexec '{sleep}' 60\n",
        ready = ready.display(),
        mv = program("mv"),
        sleep = program("sleep"),
    );
    let git = bin.join("git");
    std::fs::write(&git, script).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// Whether the process `pid` has ended: it is gone, or only its exit status is left.
pub fn ended(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with('Z') || rest.starts_with('X'))
    })
}

/// Waits until the process `pid` has ended, at most [`LONG`].
pub fn wait_ended(pid: u32) {
    let asked = Instant::now();
    while !ended(pid) {
        assert!(
            asked.elapsed() < LONG,
            "the stand-in {pid} ended within {LONG:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// One call `git <step>` of the stand-in, given up once the stand-in has started, its group ended with `signal`, on `clock`. It runs on a
/// thread and a runtime of its own, so a test of any flavour can call it. The test file needs `mod common;` for its scratch folder.
pub fn given_up(label: &str, step: &str, signal: rustix::process::Signal, clock: Clock) -> Ended {
    let dir = crate::common::scratch(label);
    let step = step.to_string();
    std::thread::spawn(move || {
        let mut runtime = match clock {
            Clock::Paused => tokio::runtime::Builder::new_current_thread(),
            Clock::Wall => tokio::runtime::Builder::new_multi_thread(),
        };
        runtime.enable_all().start_paused(clock == Clock::Paused);
        runtime.build().unwrap().block_on(call(&dir, &step, signal))
    })
    .join()
    .unwrap()
}

async fn call(dir: &Path, step: &str, signal: rustix::process::Signal) -> Ended {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let ready = dir.join("stand-in-started");
    let bin = stubborn_git(dir, &ready);
    let give_up = GiveUp::at(None);
    let args = [step];
    let envs = [("PATH", bin.as_path())];
    let call = workspace::git_until_ended_by_for_tests(&repo, &args, &envs, &give_up, signal);
    let gives_up = async {
        // A blocking task that is outstanding keeps a paused clock where it is: the wait for the stand-in moves no clock.
        let seen = ready.clone();
        tokio::task::spawn_blocking(move || {
            let asked = Instant::now();
            while !seen.exists() {
                assert!(
                    asked.elapsed() < LONG,
                    "the stand-in git said within {LONG:?} that it had started"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        })
        .await
        .unwrap();
        let came = (tokio::time::Instant::now(), Instant::now());
        give_up.no_later_than(came.0);
        came
    };
    let (answer, came) = tokio::join!(call, gives_up);
    let took = came.0.elapsed();
    let took_wall = came.1.elapsed();
    let pid = std::fs::read_to_string(&ready)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    Ended {
        said: answer.map_err(|e| e.to_string()),
        took,
        took_wall,
        pid,
    }
}
