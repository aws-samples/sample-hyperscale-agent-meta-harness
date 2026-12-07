//! The kill path of the messages module on an engine that runs its session in a server of its own
//! (`agentd::direct::messages::reap::Reaper::with_server_child`).
//!
//! After a cancel the engine answered, the reap ends what the engine's tools started and keeps the engine. OpenCode's `acp` command,
//! the process the worker starts, runs the session in a server it starts as its one child (`opencode serve --stdio --port 0`), and the
//! tools run below that server. The server carries the run's tag and the engine's user like every tool, so a reap that keeps the
//! engine alone ends the engine's session. The worker tells the reaper that the engine runs a server
//! (`agentd::engine::session_in_server_child`), and the reap keeps the server with the engine. An engine with no child or with more
//! than one names no server. Cline runs its session itself: only the engine is kept, as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::messages::reap::{Reaper, TAG_ENV};
use std::path::Path;
use std::time::{Duration, Instant};

const SELF: u32 = 100;
const ENGINE: u32 = 200;
const SERVER: u32 = 210;
const TOOL: u32 = 220;
const TAG: &str = "run-b1050";

/// Writes the three files of `/proc/<pid>` the scan reads, in the format of the kernel: a sleeping process of the user 0 that
/// carries the run's tag.
fn plant(root: &Path, pid: u32, ppid: u32, comm: &str) {
    let d = root.join(pid.to_string());
    std::fs::create_dir_all(&d).unwrap();
    // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime cutime cstime prio nice threads itreal start ...
    std::fs::write(
        d.join("stat"),
        format!(
            "{pid} ({comm}) S {ppid} 1 1 0 -1 4194560 100 0 0 0 1 1 0 0 20 0 1 0 {} 123456 100 18446744073709551615\n",
            1000 + pid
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

/// The made-up OpenCode: the engine below agentd, its server as its one child, a tool below the server, and what `more` adds.
fn opencode(more: &[(u32, u32)]) -> std::path::PathBuf {
    let root = common::scratch("b1050reap");
    plant(&root, ENGINE, SELF, "opencode");
    plant(&root, SERVER, ENGINE, "opencode");
    plant(&root, TOOL, SERVER, "python3");
    for (pid, ppid) in more {
        plant(&root, *pid, *ppid, "bash");
    }
    root
}

#[test]
fn b1050_the_reaper_of_an_engine_with_a_server_keeps_the_server_with_the_engine() {
    let root = opencode(&[]);
    // TRIGGER PRESENT: without the word, the reap keeps the engine alone, and the server is one of what it ends.
    let plain = Reaper::with_root(root.clone(), SELF, TAG, None);
    assert_eq!(plain.engine_pids(), [ENGINE]);
    let r = Reaper::with_root(root.clone(), SELF, TAG, None).with_server_child(true);
    assert_eq!(r.engine_pids(), [ENGINE, SERVER]);
    r.mark_engine_pid(ENGINE);
    assert_eq!(
        r.engine_pids(),
        [ENGINE, SERVER],
        "the marked engine keeps its server too"
    );
    assert_eq!(r.scan().len(), 3, "the tool is still one of the family");
}

#[test]
fn b1050_an_engine_with_no_child_or_with_two_names_no_server_to_keep() {
    // Two children: which one is the server is never guessed.
    let r = Reaper::with_root(opencode(&[(211, ENGINE)]), SELF, TAG, None).with_server_child(true);
    assert_eq!(r.engine_pids(), [ENGINE]);
    // No child: there is no server yet.
    let root = common::scratch("b1050reap");
    plant(&root, ENGINE, SELF, "opencode");
    let r = Reaper::with_root(root, SELF, TAG, None).with_server_child(true);
    assert_eq!(r.engine_pids(), [ENGINE]);
}

#[cfg(target_os = "linux")]
mod live {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    /// A stand-in OpenCode: a script (the engine) that starts a server script as its one child and waits; the server starts two tools
    /// the way a shell tool does, one in a session of its own (`setsid`) and one plain child, and then becomes a process that stays
    /// (`exec sleep`). Each script is a file, so no command line holds more than `bash <file>`.
    fn engine(dir: &Path, tag: &str) -> Child {
        let server = dir.join("server.sh");
        let acp = dir.join("acp.sh");
        std::fs::write(
            &server,
            "setsid sleep 600 &\nsleep 601 &\nexec sleep 1000\n",
        )
        .unwrap();
        std::fs::write(&acp, format!("bash {} &\nwait\n", server.display())).unwrap();
        Command::new("bash")
            .arg(&acp)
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

    /// The server and its two tools, once the engine has its one child and the server its two, found by the run's tag.
    fn family_of(tag: &str, engine: u32) -> (u32, Vec<u32>) {
        let r = Reaper::new(tag, None);
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let all = r.scan();
            let below = |of: u32| -> Vec<u32> {
                all.iter().filter(|p| p.ppid == of).map(|p| p.pid).collect()
            };
            let servers = below(engine);
            if servers.len() == 1 {
                let tools = below(servers[0]);
                if tools.len() == 2 {
                    return (servers[0], tools);
                }
            }
            assert!(
                Instant::now() < end,
                "the stand-in engine started {servers:?}"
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

    #[test]
    fn b1050_after_a_cancel_the_reap_ends_the_tools_below_the_server_and_keeps_the_engine_and_its_server()
     {
        let dir = common::scratch("b1050reaplive");
        let tag = Reaper::new_tag();
        let mut family = Family {
            child: engine(&dir, &tag),
            tag: tag.clone(),
        };
        let engine = family.child.id();
        let (server, tools) = family_of(&tag, engine);
        // TRIGGER PRESENT: without the word, the reap keeps the engine alone, and the server is one of what it ends.
        assert_eq!(Reaper::new(&tag, None).engine_pids(), [engine]);
        let r = Reaper::new(&tag, None).with_server_child(true);
        assert_eq!(r.engine_pids(), [engine, server]);
        let report = r.reap_blocking(true, Duration::from_secs(10));
        assert!(report.remaining.is_empty(), "{report:?}");
        assert!(all_gone(&tools, Duration::from_secs(5)), "{tools:?}");
        assert!(
            alive(engine) && alive(server) && !report.killed.contains(&server),
            "the engine and its server are kept: {report:?}"
        );
        // and then everything goes
        let report = r.reap_blocking(false, Duration::from_secs(10));
        assert!(
            report.killed.contains(&engine) && report.killed.contains(&server),
            "{report:?}"
        );
        let _ = family.child.wait();
        assert!(!alive(engine) && !alive(server));
    }
}
