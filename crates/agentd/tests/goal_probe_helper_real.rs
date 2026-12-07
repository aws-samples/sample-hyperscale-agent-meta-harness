//! The evidence of a running command behind the identity helper (issue 1063), with real small processes and the machine's own
//! `/proc`. The processes are short shell scripts: a stand-in helper that starts a stand-in engine as its child and waits for it, as
//! the identity helper of the nobody route does, and a second child of the helper in a session of its own that uses some CPU for a
//! few seconds (it is not the engine's: the real helper makes one child only). The test process stands where the worker stands: it
//! is the parent of the stand-in helper and holds its pid as the driver control does. No machine is put under load: the busy child
//! is one small loop for a few seconds.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::goal::command::{CommandProbe, ProcProbe, parse_stat};
use agentd::direct::goal::watch::Command as Evidence;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(60);

/// Ends the stand-in helper's process group and the busy child's session when the test ends, however it ends.
struct Family(Child, Vec<u32>);

impl Drop for Family {
    fn drop(&mut self) {
        let groups = std::iter::once(self.0.id()).chain(self.1.iter().copied());
        for group in groups.filter_map(|id| {
            i32::try_from(id)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
        }) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = self.0.wait();
    }
}

fn script(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

/// The live children of `parent` in the machine's process table.
fn children(parent: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read(entry.path().join("stat")) else {
            continue;
        };
        if parse_stat(stat).is_some_and(|s| s.ppid == parent && s.state != 'Z') {
            out.push(pid);
        }
    }
    out
}

fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Starts `bash <helper>` in a process group of its own, as the worker starts the process of a launch. With `busy_child` the helper
/// waits for the marker file `go` and then starts a second child in a session of its own, so the baseline is taken before it.
fn start(dir: &Path, busy_child: bool) -> Family {
    let engine = script(dir, "engine.sh", "sleep 600 &\nwait\n");
    let busy = script(
        dir,
        "busy.sh",
        "end=$((SECONDS + 4))\nwhile [ \"$SECONDS\" -lt \"$end\" ]; do :; done\nsleep 600\n",
    );
    let mut helper = format!("bash {} &\n", engine.display());
    if busy_child {
        helper.push_str(&format!(
            "while [ ! -e {go} ]; do sleep 0.05; done\nsetsid bash {busy} &\n",
            go = dir.join("go").display(),
            busy = busy.display()
        ));
    }
    helper.push_str("wait\n");
    let helper = script(dir, "helper.sh", &helper);
    Family(
        Command::new("bash")
            .arg(helper)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap(),
        Vec::new(),
    )
}

/// Takes the baseline, lets the helper go on and samples `probe` every 500 ms for three seconds; gives every answer.
fn samples(probe: &ProcProbe, dir: &Path) -> Vec<Evidence> {
    probe.rebaseline();
    std::fs::write(dir.join("go"), "").unwrap();
    let mut out = Vec::new();
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(500));
        out.push(probe.sample(Instant::now()));
    }
    out
}

#[test]
fn behind_a_real_helper_a_second_child_of_the_helper_is_no_command_of_the_engine() {
    let dir = common::scratch("probe-helper-real");
    let mut family = start(&dir, true);
    let helper = family.0.id();
    let engine = until("the stand-in engine did not start", || {
        let c = children(helper);
        (c.len() == 1).then(|| c[0])
    });
    let probe =
        ProcProbe::for_engine_family_in(Path::new("/proc"), Arc::new(AtomicU32::new(helper)), 5)
            .with_helper_in_front(true);
    let seen = samples(&probe, &dir);
    family.1 = children(helper)
        .into_iter()
        .filter(|pid| *pid != engine)
        .collect();
    assert_eq!(family.1.len(), 1, "the busy child stands beside the engine");
    assert!(
        seen.iter().all(|e| matches!(e, Evidence::Unknown)),
        "a helper with two children names no engine, so its busy child is no command: {seen:?}"
    );
}

#[test]
fn without_the_helper_a_busy_child_of_the_started_process_is_a_command() {
    let dir = common::scratch("probe-plain-real");
    let mut family = start(&dir, true);
    let started = family.0.id();
    until("the stand-in engine did not start", || {
        (children(started).len() == 1).then_some(())
    });
    // The same tree read as a launch without the helper reads it: the started process is the engine.
    let probe =
        ProcProbe::for_engine_family_in(Path::new("/proc"), Arc::new(AtomicU32::new(started)), 5);
    let seen = samples(&probe, &dir);
    family.1 = children(started);
    assert!(
        seen.iter().any(|e| matches!(e, Evidence::Active { .. })),
        "a busy child of the engine in a session of its own is a command: {seen:?}"
    );
}

#[test]
fn behind_a_real_helper_with_its_one_child_the_engine_is_named_and_quiet() {
    let dir = common::scratch("probe-helper-idle");
    let family = start(&dir, false);
    let helper = family.0.id();
    until("the stand-in engine did not start", || {
        (children(helper).len() == 1).then_some(())
    });
    let probe =
        ProcProbe::for_engine_family_in(Path::new("/proc"), Arc::new(AtomicU32::new(helper)), 5)
            .with_helper_in_front(true);
    let seen = samples(&probe, &dir);
    assert!(
        seen[1..].iter().all(|e| matches!(e, Evidence::Idle)),
        "the helper's one child is the engine: a quiet engine reads Idle, not Unknown: {seen:?}"
    );
}
