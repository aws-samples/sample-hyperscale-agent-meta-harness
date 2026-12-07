//! What the worker hands the memory guard about its launch, in a whole run of the worker on the nobody route (in process,
//! with the stand-in engine and the stand-in bucket).
//!
//! The kernel's Landlock and user namespaces are not needed: the launcher and the identity helper are replaced by scripts, as in
//! `sandbox_nobody_driver.rs`. The stand-in helper does what the real one does for the process tree: it starts the launcher as its
//! one child and waits for it, so the process the worker started is the helper and the engine is the helper's child. The figure of
//! the available memory is scripted, the process table is the machine's own and no signal is sent: the signals are recorded. The
//! stand-in launcher waits one second before it becomes the engine, so the test does not depend on how long the short run lasts.
//!
//! The last test holds a rule of the rig itself: a real `agentd serve` process of the rig runs with its guard switched off by the
//! request, because it would read the memory of the machine the test runs on.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use agentd::direct::Deps;
use agentd::direct::memory_guard::{MemSource, Parts, PartsMaker, Unreadable};
use agentd::direct::memory_procs::{Ended, ProcFs, Scanner, Signals, Table};
use agentd::sandbox::{IdentityPreflight, IdentitySetting, Mode, Preflight, SandboxError, Setting};
use direct_support::{CfgEdit, Direct, Opts};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

struct AllowLandlock;

impl Preflight for AllowLandlock {
    fn check(&self) -> Result<(), SandboxError> {
        Ok(())
    }
}

struct HelperIsFine;

impl IdentityPreflight for HelperIsFine {
    fn check(&self, _helper: &Path) -> Result<(), SandboxError> {
        Ok(())
    }
}

fn script(dir: &Path, name: &str, text: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    let mut perm = std::fs::metadata(&p).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
    std::fs::set_permissions(&p, perm).unwrap();
    p
}

/// The stand-in launcher: `$1` is `sandbox-exec`, `$3` the policy, the program follows `--`. It waits one second at a fifo that
/// nobody writes to (a builtin of the shell: no further process), then replaces itself by the program. For that second the
/// process the helper started stands still with nothing below it, however fast the machine and however short the run: the guard
/// reads often enough in it to look at least once.
fn stand_in_launcher(dir: &Path) -> PathBuf {
    let fifo = dir.join("pause.fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    script(
        dir,
        "launcher.sh",
        &format!(
            "#!/bin/bash\nread -t 1 -r _ <> '{}'\nshift 4\nexec \"$@\"\n",
            fifo.display()
        ),
    )
}

/// The stand-in helper: it drops the `--`, runs the rest as its one child and waits for it.
fn stand_in_helper(dir: &Path) -> PathBuf {
    script(
        dir,
        "helper.sh",
        "#!/bin/sh\nshift 1\n\"$@\"\ncode=$?\nexit \"$code\"\n",
    )
}

/// What the scripted parts saw.
#[derive(Default)]
struct World {
    reads: AtomicU32,
    /// The pid the guard gave its look: the process the worker started for the engine.
    started: AtomicU32,
    /// The one child of that process, once the test's own read of the process table found exactly one.
    engine: AtomicU32,
    signalled: Mutex<Vec<u32>>,
}

/// The first read is low, so that the guard looks once and the test learns which process the worker started. The second read is
/// plenty and closes that crossing. From the third read on the figure is low while the started process has exactly one child and
/// that child is the launcher at its wait, by the test's own read of the machine's process table: the process that becomes the
/// session's engine stands behind its helper, with nothing below it.
struct LowWhileTheEngineStands(Arc<World>);

impl MemSource for LowWhileTheEngineStands {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        const LOW: u64 = 700 * 1024;
        const PLENTY: u64 = 64 * 1024 * 1024;
        let read = self.0.reads.fetch_add(1, Ordering::SeqCst) + 1;
        if read == 1 {
            return Ok(LOW);
        }
        let started = self.0.started.load(Ordering::SeqCst);
        if read == 2 || started == 0 {
            return Ok(PLENTY);
        }
        let fs = ProcFs::default();
        let children: Vec<u32> = fs
            .scan(started)
            .map(|t| {
                t.values()
                    .filter(|p| p.ppid == started)
                    .map(|p| p.pid)
                    .collect()
            })
            .unwrap_or_default();
        let [engine] = children.as_slice() else {
            return Ok(PLENTY);
        };
        let at_its_wait = fs
            .command(*engine)
            .is_some_and(|c| c.contains("launcher.sh"));
        if !at_its_wait {
            return Ok(PLENTY);
        }
        self.0.engine.store(*engine, Ordering::SeqCst);
        Ok(LOW)
    }
}

/// The machine's own process table; it notes which process the guard's look starts from.
struct Seen(Arc<World>, ProcFs);

impl Scanner for Seen {
    fn scan(&self, started: u32) -> Option<Table> {
        self.0.started.store(started, Ordering::SeqCst);
        self.1.scan(started)
    }
    fn same(&self, pid: u32, start: u64) -> Option<bool> {
        self.1.same(pid, start)
    }
    fn command(&self, pid: u32) -> Option<String> {
        self.1.command(pid)
    }
}

/// Records each process the guard would signal and sends nothing.
struct Recorded(Arc<World>);

impl Signals for Recorded {
    fn end(&mut self, pid: u32, _same: &dyn Fn() -> Option<bool>) -> Ended {
        self.0.signalled.lock().unwrap().push(pid);
        Ended::Gone
    }
}

struct Scripted(Arc<World>);

impl PartsMaker for Scripted {
    fn make(&self) -> Result<Parts, Unreadable> {
        Ok(Parts {
            mem: Box::new(LowWhileTheEngineStands(self.0.clone())),
            procs: Box::new(Seen(self.0.clone(), ProcFs::default())),
            signals: Box::new(Recorded(self.0.clone())),
        })
    }
}

fn edit(f: impl FnOnce(&mut Config) + 'static) -> Option<CfgEdit> {
    Some(Box::new(f))
}

#[tokio::test(flavor = "multi_thread")]
async fn b1034_a_run_on_the_nobody_route_tells_the_guard_that_the_helper_stands_in_front_of_the_engine()
 {
    let dir = common::scratch("b1034-launch-run");
    let launcher = stand_in_launcher(&dir);
    let helper = stand_in_helper(&dir);
    let world = Arc::new(World::default());
    let d = Direct::start(Opts {
        memory: Some(Arc::new(Scripted(world.clone()))),
        // The shortest interval the settings take, so that the guard reads often while the short run lasts.
        memory_guard: Some(serde_json::json!({"intervalMs": 50})),
        edit_cfg: edit(move |cfg| {
            cfg.engine_sandbox = Setting::Mode(Mode::Landlock);
            cfg.engine_identity = IdentitySetting::default();
            cfg.agentd_exe = launcher;
            cfg.identity_helper = helper;
            cfg.engine_path.push(common::fake_engine_dir());
        }),
        ..Opts::default()
    })
    .await;
    let deps = Deps {
        preflight: Arc::new(AllowLandlock),
        identity: Arc::new(HelperIsFine),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    d.wait_healthy().await;

    let started = world.started.load(Ordering::SeqCst);
    let engine = world.engine.load(Ordering::SeqCst);
    let log = d.log.lines();
    assert!(
        log.iter().any(|l| l.contains("identity nobody")),
        "the run is on the nobody route: {log:?}"
    );
    let guard: Vec<&str> = log
        .iter()
        .map(String::as_str)
        .filter(|l| l.starts_with("direct turn memory guard"))
        .collect();
    assert!(
        engine != 0 && started != 0 && engine != started,
        "TRIGGER PRESENT is not shown: no read found the started process ({started}) with the launcher as its one child ({engine}) in {} reads: {guard:?}\nthe worker's log:\n{}",
        world.reads.load(Ordering::SeqCst),
        log.join("\n")
    );
    assert_eq!(
        guard.first().copied(),
        Some("direct turn memory guard on floor_mib=1024 interval_ms=50")
    );
    // The stand-in engine starts no command, so nothing is below it: nothing is ended, and the line of the crossing at which the
    // engine stood behind its helper names the ENGINE, with its own size, and not the process the worker started.
    let line = guard.last().copied().unwrap();
    assert!(
        line.starts_with(&format!(
            "direct turn memory guard ended nothing left_mib=700 floor_mib=1024 engine_pid={engine} engine_mib="
        )) && line.ends_with(" largest_pid=none largest_mib=none")
            && !line.contains("engine_mib=unread"),
        "the guard takes the one child ({engine}) of the started process ({started}) as the engine: {guard:?}"
    );
    assert!(
        guard
            .iter()
            .all(|l| !l.contains(&format!("engine_pid={started} "))),
        "no line names the helper as the engine: {guard:?}"
    );
    assert!(
        guard.iter().all(|l| !l.contains(" ended n=")),
        "nothing was ended: {guard:?}"
    );
    assert!(
        world.signalled.lock().unwrap().is_empty(),
        "nothing was signalled: {:?}",
        world.signalled.lock().unwrap()
    );
    assert_eq!(
        d.summary().engine.identity.as_deref(),
        Some("nobody"),
        "the summary records the route"
    );
}

// ---- the rig: a real worker process never reads the memory of the machine the test runs on ----

fn guard_member(d: &Direct) -> serde_json::Value {
    serde_json::from_slice::<serde_json::Value>(&d.request_json).unwrap()["memoryGuard"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn b1034_a_real_worker_process_of_the_rig_runs_with_its_guard_switched_off_by_the_request() {
    // A real `agentd serve` process takes no scripted parts: the rig sends the guard off, and the worker says so and starts none.
    let d = Direct::start_process(Opts::default()).await;
    assert_eq!(guard_member(&d), serde_json::json!({"enabled": false}));
    let (_, resp) = d.invoke().await;
    assert_eq!(
        resp.outcome,
        harness_protocol::runtime::TurnOutcome::Completed,
        "{resp:?}"
    );
    d.wait_healthy().await;
    let log = d.process.as_ref().unwrap().log_text();
    let guard: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("direct turn memory guard"))
        .collect();
    assert_eq!(guard.len(), 1, "one line of the guard: {guard:?}");
    assert!(
        guard[0].ends_with("direct turn memory guard off by=setting"),
        "{guard:?}"
    );

    // A test that gives the member itself is taken at its word, also for a real process (not invoked here: no session starts).
    let own = Direct::start_process(Opts {
        memory_guard: Some(serde_json::json!({"floorMib": 128})),
        ..Opts::default()
    })
    .await;
    assert_eq!(guard_member(&own), serde_json::json!({"floorMib": 128}));

    // A run in process keeps its request without the member, and reads plenty of memory from the rig's own parts.
    let inside = Direct::start(Opts::default()).await;
    assert_eq!(guard_member(&inside), serde_json::Value::Null);
}
