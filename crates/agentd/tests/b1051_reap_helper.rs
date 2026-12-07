//! The reap after a cancel the engine answered, on the route where the identity helper stands in front of the engine
//! (`agentd::direct::messages::reap::Reaper::with_helper_in_front`).
//!
//! When a user's message interrupts a prompt and the engine answers the cancel, the reap ends what the cancelled turn's tools left and
//! keeps the engine. On the nobody route the worker starts the identity helper `ham-nobody-exec`, which makes the engine as its one child
//! and stays as its parent. The helper carries the run's tag and is the worker's child, so it is the process the reaper marks. Without the
//! launch's word the reap kept the helper alone and ended the engine, whatever the engine; with the server word it kept the helper and its
//! child and ended the server one level further down. The worker now tells the reaper that the helper stands in front
//! (`agentd::engine::sandbox_starts_behind_helper`), and the reap keeps the helper, its one child (the engine) and, for an engine that
//! runs its session in a server, the engine's one child. A helper with no child or with more than one names no engine, and the reap then
//! stops nothing. The route without a helper keeps what it kept before. The test of the run reaper's word from the run's sandbox is in
//! `direct_messages_reap_sandboxed.rs`, with the sandboxed reaper's other tests.
//!
//! The made-up process tables use pids above the largest pid a Linux kernel gives out (4,194,303), so the kill a reap sends for them
//! can never reach a process of the machine, and the report says what the reap would stop. The real-process tests start stand-in scripts;
//! no command line holds more than `bash <file>`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::messages::reap::{Reaper, Report, TAG_ENV, survived_line};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SELF: u32 = 4_200_100;
const HELPER: u32 = 4_200_150;
const ENGINE: u32 = 4_200_200;
const SERVER: u32 = 4_200_210;
const TOOL: u32 = 4_200_220;
const TOOL_CHILD: u32 = 4_200_221;
/// A tool's process that was left to agentd (agentd is the first process of its machine where no first process stands in front).
const ORPHAN: u32 = 4_200_240;
const TAG: &str = "run-b1051";

/// Writes the three files of `/proc/<pid>` the scan reads, in the format of the kernel: a sleeping process of the user 0 that carries
/// the run's tag.
fn plant(root: &Path, pid: u32, ppid: u32, comm: &str) {
    let d = root.join(pid.to_string());
    std::fs::create_dir_all(&d).unwrap();
    // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime cutime cstime prio nice threads itreal start ...
    std::fs::write(
        d.join("stat"),
        format!(
            "{pid} ({comm}) S {ppid} 1 1 0 -1 4194560 100 0 0 0 1 1 0 0 20 0 1 0 {} 123456 100 18446744073709551615\n",
            u64::from(pid) - 4_190_000
        ),
    )
    .unwrap();
    std::fs::write(
        d.join("status"),
        format!("Name:\t{comm}\nState:\tS\nPid:\t{pid}\nPPid:\t{ppid}\nUid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\n"),
    )
    .unwrap();
    std::fs::write(d.join("environ"), format!("{TAG_ENV}={TAG}\0")).unwrap();
}

/// The made-up session: below agentd the identity helper when `helper`, then the engine; below the engine its server when `server`;
/// below the server (or the engine) a tool with a child of its own.
fn session(helper: bool, server: bool) -> PathBuf {
    let root = common::scratch("b1051reap");
    let engine_parent = if helper {
        plant(&root, HELPER, SELF, "python3");
        HELPER
    } else {
        SELF
    };
    plant(&root, ENGINE, engine_parent, "engine");
    let tool_parent = if server {
        plant(&root, SERVER, ENGINE, "engine");
        SERVER
    } else {
        ENGINE
    };
    plant(&root, TOOL, tool_parent, "bash");
    plant(&root, TOOL_CHILD, TOOL, "sleep");
    root
}

/// The reaper of the made-up session, with the engine marked as at the start of a session and the orphan planted after the mark (it
/// is the cancelled turn's, so it did not exist when the session started).
fn reaper(root: &Path, helper: bool, server: bool) -> Reaper {
    let r = Reaper::with_root(root.to_path_buf(), SELF, TAG, None)
        .with_helper_in_front(helper)
        .with_server_child(server);
    r.mark_engine();
    plant(root, ORPHAN, SELF, "sleep");
    r
}

/// What a reap that keeps the engine would stop: its processes cannot die (they are files), so it sends its kills until its bound and
/// reports them.
fn would_stop(r: &Reaper) -> (BTreeSet<u32>, Report) {
    let report = r.reap_blocking(true, Duration::from_millis(150));
    (report.killed.iter().copied().collect(), report)
}

fn set(pids: &[u32]) -> BTreeSet<u32> {
    pids.iter().copied().collect()
}

#[test]
fn b1051_behind_the_helper_a_cancel_keeps_the_helper_and_the_engine_and_ends_the_tools() {
    let root = session(true, false);
    // TRIGGER PRESENT: the marked process is the helper, and without the word the reap keeps the helper alone.
    let plain = Reaper::with_root(root.clone(), SELF, TAG, None);
    plain.mark_engine();
    assert_eq!(plain.engine_pids(), [HELPER]);
    let r = reaper(&root, true, false);
    assert_eq!(r.engine_pids(), [HELPER, ENGINE]);
    let (stopped, report) = would_stop(&r);
    assert_eq!(
        stopped,
        set(&[TOOL, TOOL_CHILD, ORPHAN]),
        "the cancelled turn's processes, and only they: {report:?}"
    );
    assert!(!report.unnamed && !report.unverified, "{report:?}");
}

#[test]
fn b1051_behind_the_helper_an_engine_with_a_server_keeps_the_server_too() {
    let root = session(true, true);
    // TRIGGER PRESENT: with the server word alone the reap keeps the helper and its child, and the server is one level further down.
    let server_only = Reaper::with_root(root.clone(), SELF, TAG, None).with_server_child(true);
    server_only.mark_engine();
    assert_eq!(server_only.engine_pids(), [HELPER, ENGINE]);
    let r = reaper(&root, true, true);
    assert_eq!(r.engine_pids(), [HELPER, ENGINE, SERVER]);
    let (stopped, report) = would_stop(&r);
    assert_eq!(stopped, set(&[TOOL, TOOL_CHILD, ORPHAN]), "{report:?}");
}

#[test]
fn b1051_without_the_helper_the_reap_keeps_what_it_kept_before() {
    for server in [false, true] {
        let root = session(false, server);
        let r = reaper(&root, false, server);
        let kept: &[u32] = if server { &[ENGINE, SERVER] } else { &[ENGINE] };
        assert_eq!(r.engine_pids(), kept, "server={server}");
        let (stopped, report) = would_stop(&r);
        assert_eq!(
            stopped,
            set(&[TOOL, TOOL_CHILD, ORPHAN]),
            "server={server}: {report:?}"
        );
        assert!(!report.unnamed && !report.unverified, "{report:?}");
    }
}

#[test]
fn b1051_a_helper_with_no_child_or_with_two_names_no_engine_and_the_reap_stops_nothing() {
    // Two children: the helper makes one, so which one is the engine is never guessed.
    let two = session(true, false);
    plant(&two, 4_200_201, HELPER, "engine");
    // No child: the engine is gone (or not started yet).
    let none = common::scratch("b1051reap");
    plant(&none, HELPER, SELF, "python3");
    for (label, root) in [("two", two), ("none", none)] {
        let r = reaper(&root, true, true);
        assert_eq!(r.engine_pids(), Vec::<u32>::new(), "{label}");
        let (stopped, report) = would_stop(&r);
        assert!(
            stopped.is_empty(),
            "{label}: nothing is stopped: {report:?}"
        );
        assert!(
            report.unnamed && report.unverified,
            "{label}: the reap does not vouch: {report:?}"
        );
    }
}

#[test]
fn b1051_a_reap_that_keeps_nothing_stops_the_helper_and_everything_below_it() {
    let root = session(true, true);
    let r = reaper(&root, true, true);
    let report = r.reap_blocking(false, Duration::from_millis(150));
    let stopped: BTreeSet<u32> = report.killed.iter().copied().collect();
    assert_eq!(
        stopped,
        set(&[HELPER, ENGINE, SERVER, TOOL, TOOL_CHILD, ORPHAN]),
        "{report:?}"
    );
    assert!(!report.unnamed, "{report:?}");
}

#[test]
fn b1051_the_line_of_a_reap_that_could_not_name_the_engine_says_so() {
    let unnamed = Report {
        unnamed: true,
        unverified: true,
        ..Report::default()
    };
    let none = Vec::<u32>::new();
    assert_eq!(
        survived_line(&unnamed),
        format!(
            "processes of the engine survived the kill: {none:?} (the engine behind the identity helper could not be named)"
        )
    );
    let unread = Report {
        unverified: true,
        ..Report::default()
    };
    assert_eq!(
        survived_line(&unread),
        format!(
            "processes of the engine survived the kill: {none:?} (the process list could not be read)"
        )
    );
    let left = Report {
        remaining: vec![TOOL],
        ..Report::default()
    };
    assert_eq!(
        survived_line(&left),
        format!(
            "processes of the engine survived the kill: {:?}",
            left.remaining
        )
    );
}

#[cfg(target_os = "linux")]
mod live {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    /// A stand-in identity helper: a script that runs the engine script as its one child, waits for it and exits with its status (the
    /// last line keeps the shell from replacing itself by the child). The engine, when `server`, starts a server script as its one
    /// child and waits; the server, or the engine itself, starts two tools the way a shell tool does, one in a session of its own
    /// (`setsid`) and one plain child, and then becomes a process that stays (`exec sleep`).
    fn helper(dir: &Path, tag: &str, server: bool) -> Child {
        let tools = "setsid sleep 600 &\nsleep 601 &\nexec sleep 1000\n";
        let engine = dir.join("engine.sh");
        if server {
            let srv = dir.join("server.sh");
            std::fs::write(&srv, tools).unwrap();
            std::fs::write(&engine, format!("bash {} &\nwait\n", srv.display())).unwrap();
        } else {
            std::fs::write(&engine, tools).unwrap();
        }
        let helper = dir.join("helper.sh");
        std::fs::write(
            &helper,
            format!("bash {}\ncode=$?\nexit \"$code\"\n", engine.display()),
        )
        .unwrap();
        Command::new("bash")
            .arg(&helper)
            .env(TAG_ENV, tag)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// Ends the stand-in and everything that carries the run's tag when the test ends, however it ends.
    struct Family {
        child: Child,
        tag: String,
    }

    impl Drop for Family {
        fn drop(&mut self) {
            let _ = Reaper::new(&self.tag, None).reap_blocking(false, Duration::from_secs(10));
            let _ = self.child.wait();
        }
    }

    /// The engine below the helper, the server below it when `server`, and the two tools, once they all stand, found by the run's tag.
    fn family_of(tag: &str, helper: u32, server: bool) -> (u32, Option<u32>, Vec<u32>) {
        let r = Reaper::new(tag, None);
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let all = r.scan();
            let below = |of: u32| -> Vec<u32> {
                all.iter().filter(|p| p.ppid == of).map(|p| p.pid).collect()
            };
            if let [engine] = below(helper)[..] {
                let (srv, tools) = if server {
                    match below(engine)[..] {
                        [srv] => (Some(srv), below(srv)),
                        _ => (None, Vec::new()),
                    }
                } else {
                    (None, below(engine))
                };
                if tools.len() == 2 && srv.is_some() == server {
                    return (engine, srv, tools);
                }
            }
            assert!(
                Instant::now() < end,
                "the stand-in helper started {:?}",
                below(helper)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Alive means a process that is not a zombie (a zombie is dead; its parent has not collected it).
    fn alive(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(s) => s
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.trim_start().chars().next())
                .is_some_and(|c| c != 'Z' && c != 'X'),
            Err(_) => false,
        }
    }

    fn all_gone(pids: &[u32], within: Duration) -> bool {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if pids.iter().all(|p| !alive(*p)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        pids.iter().all(|p| !alive(*p))
    }

    fn scenario(label: &str, server: bool) {
        let dir = common::scratch(label);
        let tag = Reaper::new_tag();
        let mut family = Family {
            child: helper(&dir, &tag, server),
            tag: tag.clone(),
        };
        let helper = family.child.id();
        let (engine, srv, tools) = family_of(&tag, helper, server);
        // TRIGGER PRESENT: the marked process is the helper, and without the helper's word the reap keeps the helper and, with the server
        // word, its one child: the engine itself, or the server, is one of what it ends.
        let plain = Reaper::new(&tag, None).with_server_child(server);
        plain.mark_engine();
        let mut before = vec![helper];
        if server {
            before.push(engine);
        }
        assert_eq!(plain.engine_pids(), before);
        let r = Reaper::new(&tag, None)
            .with_helper_in_front(true)
            .with_server_child(server);
        r.mark_engine();
        let mut kept = vec![helper, engine];
        kept.extend(srv);
        assert_eq!(r.engine_pids(), kept);
        let report = r.reap_blocking(true, Duration::from_secs(10));
        assert!(
            report.remaining.is_empty() && !report.unverified,
            "{report:?}"
        );
        assert!(all_gone(&tools, Duration::from_secs(5)), "{tools:?}");
        assert!(
            kept.iter().all(|p| alive(*p) && !report.killed.contains(p)),
            "the helper, the engine and its server are kept: {report:?}"
        );
        // and then everything goes
        let report = r.reap_blocking(false, Duration::from_secs(10));
        assert!(kept.iter().all(|p| report.killed.contains(p)), "{report:?}");
        let _ = family.child.wait();
        assert!(kept.iter().all(|p| !alive(*p)));
    }

    #[test]
    fn b1051_behind_a_stand_in_helper_a_cancel_keeps_the_helper_and_the_engine_and_ends_the_tools()
    {
        scenario("b1051live", false);
    }

    #[test]
    fn b1051_behind_a_stand_in_helper_a_cancel_keeps_the_engines_server_too() {
        scenario("b1051liveserver", true);
    }
}
