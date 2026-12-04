//! The memory guard behind the identity helper, with real processes, the machine's own process table and the kernel's
//! signals (`agentd::direct::memory_procs::{ProcFs, KernelSignals}`).
//!
//! The processes are small shell scripts that wait: a stand-in helper that starts a stand-in engine as its one child and waits for
//! it, as the identity helper of the nobody route does, and commands below that engine. What a script holds is a shell variable of
//! a few MiB. The figure of the available memory is scripted: no machine is put under memory pressure. The test process stands
//! where the worker stands: it is the parent of the stand-in helper, and it tells the guard that the launch has a helper.
#![allow(clippy::unwrap_used)]

mod common;

use agentd::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, MemSource, Parts, Say, Tick, Unreadable,
};
use agentd::direct::memory_procs::{
    Choice, Ended, KernelSignals, PF_FORKNOEXEC, ProcFs, Scanner, Started, Table, look, parse_stat,
};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(60);
const KB_OF_MIB: u64 = 1024;

/// Ends the stand-in helper and everything in its process group when the test ends, however it ends.
struct Family(Child);

impl Drop for Family {
    fn drop(&mut self) {
        if let Some(group) = i32::try_from(self.0.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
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

/// A script that keeps `mib` million characters in a variable (a builtin: no further process) and waits beside one child.
fn holds(mib: u32) -> String {
    format!("printf -v held '%{mib}000000s' ''\nsleep 600 &\nwait\n")
}

/// Starts `bash <helper script>` in a process group of its own. Each script is a file, so no command line holds more than
/// `bash <file>`.
fn start(helper: &Path) -> Family {
    Family(
        Command::new("bash")
            .arg(helper)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap(),
    )
}

/// The stand-in helper of the nobody route: it starts the engine as its one child and waits for it.
fn helper_script(dir: &Path, engine: &Path) -> PathBuf {
    script(
        dir,
        "helper.sh",
        &format!("bash {} &\nwait\n", engine.display()),
    )
}

/// The stand-in engine: it holds `mib` and starts each of `commands` as a child of its own.
fn engine_script(dir: &Path, mib: u32, commands: &[&Path]) -> PathBuf {
    let mut text = format!("printf -v held '%{mib}000000s' ''\n");
    for c in commands {
        text.push_str(&format!("bash {} &\n", c.display()));
    }
    text.push_str("wait\n");
    script(dir, "engine.sh", &text)
}

struct Scripted(Vec<u64>, usize);

impl MemSource for Scripted {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        let mib = self.0[self.1.min(self.0.len() - 1)];
        self.1 += 1;
        Ok(mib * KB_OF_MIB)
    }
}

#[derive(Default)]
struct Heard {
    ended: Mutex<Vec<EndFacts>>,
    held: Mutex<Vec<HeldFacts>>,
}

struct Told(Arc<Heard>);

impl Say for Told {
    fn ended(&mut self, facts: &EndFacts) {
        self.0.ended.lock().unwrap().push(facts.clone());
    }
    fn not_ended(&mut self, facts: &HeldFacts) {
        self.0.held.lock().unwrap().push(facts.clone());
    }
    fn off(&mut self, _why: &Unreadable) {}
}

/// The guard of a launch behind the helper `helper`: the machine's own process table and signals, and a figure that is above the
/// floor, under it for `low` reads, and above it again.
fn guard(helper: u32, low: usize, heard: &Arc<Heard>) -> Guard {
    guard_of(helper, low, heard).behind_helper(true)
}

/// The guard of a launch whose started process is `started`, as [`guard`] builds it, not yet told of a helper.
fn guard_of(started: u32, low: usize, heard: &Arc<Heard>) -> Guard {
    let mut figures = vec![6_000];
    figures.extend(std::iter::repeat_n(700, low));
    figures.push(6_000);
    Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Scripted(figures, 0)),
            procs: Box::new(ProcFs::default()),
            signals: Box::new(KernelSignals::default()),
        },
        Arc::new(AtomicU32::new(started)),
        std::process::id(),
        Box::new(Told(heard.clone())),
    )
}

fn children(table: &Table, parent: u32) -> Vec<u32> {
    table
        .values()
        .filter(|p| p.ppid == parent)
        .map(|p| p.pid)
        .collect()
}

/// The child of `parent` whose command line ends with `name`.
fn named(fs: &ProcFs, table: &Table, parent: u32, name: &str) -> Option<u32> {
    children(table, parent)
        .into_iter()
        .find(|pid| fs.command(*pid).is_some_and(|c| c.ends_with(name)))
}

fn rss_mib(table: &Table, pid: u32) -> u64 {
    table
        .get(&pid)
        .and_then(|p| p.rss_kb)
        .map_or(0, |kb| kb / KB_OF_MIB)
}

/// A command with its one child, the command first; `None` until both stand.
fn command_of(fs: &ProcFs, table: &Table, engine: u32, name: &str) -> Option<Vec<u32>> {
    let head = named(fs, table, engine, name)?;
    let below = children(table, head);
    (below.len() == 1).then(|| vec![head, below[0]])
}

fn gone(fs: &ProcFs, pid: u32) -> bool {
    fs.scan(0)
        .is_some_and(|t| t.get(&pid).is_none_or(|p| p.state == 'Z' || p.state == 'X'))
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

#[test]
fn b1034_behind_a_real_helper_the_command_is_ended_and_the_engine_lives() {
    let dir = common::scratch("b1034lr");
    let build = script(&dir, "build.sh", &holds(32));
    let check = script(&dir, "check.sh", "sleep 600 &\nwait\n");
    let engine_file = engine_script(&dir, 8, &[&build, &check]);
    let mut family = start(&helper_script(&dir, &engine_file));
    let helper = family.0.id();
    let worker = std::process::id();
    let fs = ProcFs::default();

    // The tree stands: helper, its one child the engine, the build with its child and the check with its child.
    let (engine, build_pids, check_pids) = until("the stand-in tree did not come up", || {
        let table = fs.scan(helper)?;
        let engine = named(&fs, &table, helper, "engine.sh")?;
        let build_pids = command_of(&fs, &table, engine, "build.sh")?;
        let check_pids = command_of(&fs, &table, engine, "check.sh")?;
        (children(&table, helper).len() == 1
            && rss_mib(&table, engine) >= 6
            && rss_mib(&table, build_pids[0]) >= 24)
            .then_some((engine, build_pids, check_pids))
    });
    // The look that takes the started process for the engine picks the engine's real main process: the reason for the worker's word.
    let table = fs.scan(helper).unwrap();
    let unaware = look(
        &table,
        Started {
            pid: helper,
            behind_helper: false,
            server_child: false,
        },
        worker,
        &|_| None,
        &|_| false,
    );
    assert!(
        matches!(&unaware.choice, Choice::End { group, .. } if group.head == engine),
        "TRIGGER PRESENT is not shown: {unaware:?}"
    );
    println!(
        "TRIGGER PRESENT helper={helper} engine={engine} ({} MiB) build={} ({} MiB) check={}",
        rss_mib(&table, engine),
        build_pids[0],
        rss_mib(&table, build_pids[0]),
        check_pids[0]
    );

    let heard = Arc::new(Heard::default());
    let mut guard = guard(helper, 1, &heard);
    assert_eq!(guard.tick(), Tick::Calm);
    assert_eq!(guard.tick(), Tick::Ended);

    let facts = heard.ended.lock().unwrap()[0].clone();
    let signalled: Vec<u32> = facts.processes.iter().map(|(pid, _)| *pid).collect();
    assert_eq!(
        signalled, build_pids,
        "the build and its child, the build first: {facts:?}"
    );
    assert!(
        facts
            .processes
            .iter()
            .all(|(_, came)| matches!(came, Ended::Signalled { .. })),
        "{facts:?}"
    );
    assert_eq!(
        facts.engine_pid, engine,
        "the facts name the engine: {facts:?}"
    );
    assert!(
        facts
            .command
            .as_deref()
            .is_some_and(|c| c.ends_with("build.sh")),
        "{facts:?}"
    );
    until("the ended command is still there", || {
        build_pids.iter().all(|pid| gone(&fs, *pid)).then_some(())
    });
    // The helper, the engine and the other command with its child live.
    assert!(
        family.0.try_wait().unwrap().is_none(),
        "the stand-in helper ended"
    );
    for pid in std::iter::once(&engine).chain(&check_pids) {
        assert!(
            !gone(&fs, *pid),
            "process {pid} was ended (engine {engine})"
        );
    }
    assert_eq!(guard.tick(), Tick::Calm, "the figure is back");
    assert_eq!(guard.ends(), 1);
    assert!(heard.held.lock().unwrap().is_empty());
}

#[test]
fn b1034_behind_a_real_helper_an_engine_that_holds_the_memory_is_not_ended() {
    let dir = common::scratch("b1034lh");
    let check = script(&dir, "check.sh", "sleep 600 &\nwait\n");
    let engine_file = engine_script(&dir, 32, &[&check]);
    let mut family = start(&helper_script(&dir, &engine_file));
    let helper = family.0.id();
    let fs = ProcFs::default();
    let (engine, check_pids) = until("the stand-in tree did not come up", || {
        let table = fs.scan(helper)?;
        let engine = named(&fs, &table, helper, "engine.sh")?;
        let check_pids = command_of(&fs, &table, engine, "check.sh")?;
        (children(&table, helper).len() == 1 && rss_mib(&table, engine) >= 24)
            .then_some((engine, check_pids))
    });
    println!("TRIGGER PRESENT helper={helper} engine={engine} holds the memory");

    let heard = Arc::new(Heard::default());
    let mut guard = guard(helper, 2, &heard);
    assert_eq!(guard.tick(), Tick::Calm);
    assert_eq!(guard.tick(), Tick::NotEnded { said: true });
    assert_eq!(guard.tick(), Tick::NotEnded { said: false });
    assert_eq!(guard.tick(), Tick::Calm);

    assert!(
        heard.ended.lock().unwrap().is_empty(),
        "nothing was ended: {:?}",
        heard.ended.lock().unwrap()
    );
    let held = heard.held.lock().unwrap().clone();
    assert_eq!(held.len(), 1, "said once for the crossing: {held:?}");
    assert_eq!(held[0].engine_pid, engine, "{held:?}");
    assert!(held[0].engine_mib.is_some_and(|mib| mib >= 24), "{held:?}");
    assert_eq!(
        held[0].largest.map(|(pid, _)| pid),
        Some(check_pids[0]),
        "{held:?}"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(family.0.try_wait().unwrap().is_none());
    for pid in std::iter::once(&engine).chain(&check_pids) {
        assert!(!gone(&fs, *pid), "process {pid} was ended");
    }
    assert_eq!(guard.ends(), 0);
}

#[test]
fn b1034_a_real_helper_with_two_children_names_no_engine_and_nothing_is_ended() {
    let dir = common::scratch("b1034l2");
    let build = script(&dir, "build.sh", &holds(32));
    let engine_file = engine_script(&dir, 8, &[&build]);
    let other = script(&dir, "other.sh", "sleep 600 &\nwait\n");
    // A helper that keeps a second child beside the engine: which of the two the engine is, is not for the guard to guess.
    let helper_file = script(
        &dir,
        "helper.sh",
        &format!(
            "bash {} &\nbash {} &\nwait\n",
            engine_file.display(),
            other.display()
        ),
    );
    let mut family = start(&helper_file);
    let helper = family.0.id();
    let fs = ProcFs::default();
    let (engine, build_pids) = until("the stand-in tree did not come up", || {
        let table = fs.scan(helper)?;
        let engine = named(&fs, &table, helper, "engine.sh")?;
        named(&fs, &table, helper, "other.sh")?;
        let build_pids = command_of(&fs, &table, engine, "build.sh")?;
        (rss_mib(&table, build_pids[0]) >= 24).then_some((engine, build_pids))
    });
    println!("TRIGGER PRESENT helper={helper} has two children; engine={engine}");

    let heard = Arc::new(Heard::default());
    let mut guard = guard(helper, 2, &heard);
    assert_eq!(guard.tick(), Tick::Calm);
    assert_eq!(guard.tick(), Tick::NotEnded { said: true });
    assert_eq!(guard.tick(), Tick::NotEnded { said: false });
    let held = heard.held.lock().unwrap().clone();
    assert_eq!(
        held,
        vec![HeldFacts {
            left_mib: 700,
            floor_mib: 1_024,
            engine_pid: 0,
            engine_mib: None,
            largest: None,
        }]
    );
    assert!(heard.ended.lock().unwrap().is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert!(family.0.try_wait().unwrap().is_none());
    for pid in std::iter::once(&engine).chain(&build_pids) {
        assert!(!gone(&fs, *pid), "process {pid} was ended");
    }
}

// ---- the worker's own program below the engine ----

/// The name of the variable that turns the next function into a stand-in.
const STAND_IN_MIB: &str = "B1034_STAND_IN_MIB";

/// No test of the guard. The stand-in engine of the test below starts this test program once more, under another name, with
/// [`STAND_IN_MIB`] set: that process then holds so many MiB and waits until it is ended. The test process stands where the worker
/// stands, so a process that runs this test program runs "the worker's own program", as the engine's credentials program does.
#[test]
fn b1034_this_test_program_started_again_as_a_stand_in_holds_memory_and_waits() {
    let Ok(mib) = std::env::var(STAND_IN_MIB) else {
        return;
    };
    let held = vec![1_u8; mib.parse::<usize>().unwrap() * 1024 * 1024];
    std::thread::sleep(Duration::from_secs(600));
    drop(std::hint::black_box(held));
}

#[test]
fn b1034_a_real_process_that_runs_the_workers_own_program_is_never_ended() {
    let dir = common::scratch("b1034lo");
    // This test program under another name: the kernel's link of the process leads to the file itself.
    let renamed = dir.join("some-tool");
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &renamed).unwrap();
    let build = script(&dir, "build.sh", &holds(8));
    // The stand-in engine holds a little, starts the stand-in of the worker's own program as its direct child (it holds the most
    // of all) and one build.
    let engine_file = script(
        &dir,
        "engine.sh",
        &format!(
            "printf -v held '%2000000s' ''\n{STAND_IN_MIB}=96 {} --exact b1034_this_test_program_started_again_as_a_stand_in_holds_memory_and_waits --nocapture &\nbash {} &\nwait\n",
            renamed.display(),
            build.display()
        ),
    );
    let mut family = start(&engine_file);
    let engine = family.0.id();
    let worker = std::process::id();
    let fs = ProcFs::default();
    assert_eq!(
        fs.own_program(worker),
        Some(true),
        "the test process runs its own program"
    );
    assert_eq!(
        fs.own_program(engine),
        Some(false),
        "the stand-in engine runs another"
    );

    let (stand_in, build_pids) = until("the stand-in tree did not come up", || {
        let table = fs.scan(engine)?;
        let stand_in = children(&table, engine)
            .into_iter()
            .find(|pid| fs.own_program(*pid) == Some(true))?;
        let build_pids = command_of(&fs, &table, engine, "build.sh")?;
        (rss_mib(&table, stand_in) >= 80 && rss_mib(&table, build_pids[0]) >= 6)
            .then_some((stand_in, build_pids))
    });
    // A look that does not know the programs picks the stand-in: it holds the most, and more than the engine.
    let table = fs.scan(engine).unwrap();
    let started = Started {
        pid: engine,
        behind_helper: false,
        server_child: false,
    };
    let unaware = look(&table, started, worker, &|_| None, &|_| false);
    assert!(
        matches!(&unaware.choice, Choice::End { group, .. } if group.head == stand_in),
        "TRIGGER PRESENT is not shown: {unaware:?}"
    );
    println!(
        "TRIGGER PRESENT engine={engine} ({} MiB) own-program stand-in={stand_in} ({} MiB) build={} ({} MiB)",
        rss_mib(&table, engine),
        rss_mib(&table, stand_in),
        build_pids[0],
        rss_mib(&table, build_pids[0])
    );

    let heard = Arc::new(Heard::default());
    let mut guard = guard_of(engine, 3, &heard);
    assert_eq!(guard.tick(), Tick::Calm);
    // Beside a command: the build is ended, though the stand-in holds more.
    assert_eq!(guard.tick(), Tick::Ended);
    let facts = heard.ended.lock().unwrap()[0].clone();
    let signalled: Vec<u32> = facts.processes.iter().map(|(pid, _)| *pid).collect();
    assert_eq!(signalled, build_pids, "{facts:?}");
    until("the ended command is still there", || {
        build_pids.iter().all(|pid| gone(&fs, *pid)).then_some(())
    });
    // Alone: nothing is ended, it is said once, and no largest command is named.
    assert_eq!(guard.tick(), Tick::NotEnded { said: true });
    assert_eq!(guard.tick(), Tick::NotEnded { said: false });
    let held = heard.held.lock().unwrap().clone();
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!((held[0].engine_pid, held[0].largest), (engine, None));
    assert_eq!(guard.tick(), Tick::Calm);
    assert_eq!(guard.ends(), 1);
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        family.0.try_wait().unwrap().is_none(),
        "the stand-in engine ended"
    );
    assert!(
        !gone(&fs, stand_in),
        "the process that runs the worker's own program was ended"
    );
}

// ---- a child of the engine that has not started its own program yet ----
//
// Between its fork and its exec a process still runs the image of its parent. The stand-in engine here is a shell script, and its
// child is a subshell that waits before it starts its program: a real process in that state, for as long as the test wants.

fn fifo(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    assert!(
        Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    path
}

/// Lets the process that waits at `fifo` go on. The open succeeds once that process stands at its end of it.
fn word(fifo: &Path) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut end = until("nobody waits at the fifo", || {
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
            .ok()
    });
    end.write_all(b"go\n").unwrap();
}

/// The kernel's flags of `pid` (`/proc/<pid>/stat`).
fn flags(pid: u32) -> Option<u64> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    parse_stat(&stat).map(|(_, _, flags, _)| flags)
}

/// Whether the kernel says that `pid` was forked and has not executed a program since.
fn unstarted(pid: u32) -> bool {
    flags(pid).is_some_and(|f| f & PF_FORKNOEXEC != 0)
}

/// A stand-in engine that holds 32 million characters, forks a child that waits at `child_fifo` before it starts its program,
/// starts each of `commands`, waits at `engine_fifo` and then lets go of its memory by becoming a small program itself.
fn forking_engine(
    dir: &Path,
    child_fifo: &Path,
    engine_fifo: &Path,
    commands: &[&Path],
) -> PathBuf {
    let mut text = format!(
        "printf -v held '%32000000s' ''\n( read -r go < {}; exec sleep 600 ) &\n",
        child_fifo.display()
    );
    for c in commands {
        text.push_str(&format!("bash {} &\n", c.display()));
    }
    text.push_str(&format!(
        "read -r go < {}\nexec sleep 600\n",
        engine_fifo.display()
    ));
    script(dir, "engine.sh", &text)
}

fn kb(table: &Table, pid: u32) -> u64 {
    table.get(&pid).and_then(|p| p.rss_kb).unwrap_or(0)
}

#[test]
fn b1034_a_real_child_that_has_started_no_program_reads_as_large_as_the_engine_and_is_not_ended() {
    let dir = common::scratch("b1034lf");
    let child_fifo = fifo(&dir, "child.fifo");
    let engine_fifo = fifo(&dir, "engine.fifo");
    let mut family = start(&forking_engine(&dir, &child_fifo, &engine_fifo, &[]));
    let engine = family.0.id();
    let fs = ProcFs::default();

    // The child stands, forked and with no program of its own. It has allocated nothing itself.
    let child = until("the stand-in engine did not fork its child", || {
        let table = fs.scan(engine)?;
        let &[only] = children(&table, engine).as_slice() else {
            return None;
        };
        (rss_mib(&table, engine) >= 24 && unstarted(only)).then_some(only)
    });
    let table = fs.scan(engine).unwrap();
    println!(
        "SHOWN before its exec: child={child} flags={:#x} VmRSS={} kB; engine={engine} flags={:#x} VmRSS={} kB; same command line: {}",
        flags(child).unwrap(),
        kb(&table, child),
        flags(engine).unwrap(),
        kb(&table, engine),
        fs.command(child) == fs.command(engine)
    );
    assert!(
        !unstarted(engine),
        "the stand-in engine was started by an exec"
    );
    assert!(
        rss_mib(&table, child) >= 24,
        "a child that has started no program reads the memory of the engine it was forked from"
    );
    assert_eq!(
        fs.command(child),
        fs.command(engine),
        "it still shows the engine's command line"
    );

    // The engine lets go of its memory. The child still holds what it was forked with and has still started nothing.
    word(&engine_fifo);
    until("the stand-in engine did not let go of its memory", || {
        let table = fs.scan(engine)?;
        (rss_mib(&table, engine) < 8).then_some(())
    });
    let table = fs.scan(engine).unwrap();
    println!(
        "SHOWN after the engine let go: child={child} flags={:#x} VmRSS={} kB; engine={engine} VmRSS={} kB",
        flags(child).unwrap(),
        kb(&table, child),
        kb(&table, engine)
    );
    assert!(unstarted(child) && kb(&table, child) > kb(&table, engine));

    // Under the floor: the child is no command yet. Nothing is ended, and it is said once.
    let heard = Arc::new(Heard::default());
    let mut guard = guard_of(engine, 2, &heard);
    assert_eq!(guard.tick(), Tick::Calm);
    let came = guard.tick();
    assert_eq!(
        came,
        Tick::NotEnded { said: true },
        "a child of the engine that has started no program was taken for a command: {:?}",
        heard.ended.lock().unwrap()
    );
    assert_eq!(guard.tick(), Tick::NotEnded { said: false });
    let held = heard.held.lock().unwrap().clone();
    assert_eq!((held.len(), held[0].engine_pid), (1, engine), "{held:?}");
    assert_eq!(held[0].largest, None, "{held:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!gone(&fs, child), "the child was ended");
    assert!(family.0.try_wait().unwrap().is_none());

    // The child starts its program: from then on the kernel says so.
    word(&child_fifo);
    until("the child did not start its program", || {
        (!unstarted(child) && !gone(&fs, child)).then_some(())
    });
    let table = fs.scan(engine).unwrap();
    println!(
        "SHOWN after its exec: child={child} flags={:#x} VmRSS={} kB command={:?}",
        flags(child).unwrap(),
        kb(&table, child),
        fs.command(child)
    );
    assert!(rss_mib(&table, child) < 8);
}

#[test]
fn b1034_a_real_command_beside_a_child_that_has_started_no_program_is_ended_at_the_same_read() {
    let dir = common::scratch("b1034lg");
    let child_fifo = fifo(&dir, "child.fifo");
    let engine_fifo = fifo(&dir, "engine.fifo");
    let never = fifo(&dir, "never.fifo");
    // A build that holds its memory and keeps a forked child of its own that never starts a program.
    let build = script(
        &dir,
        "build.sh",
        &format!(
            "printf -v held '%8000000s' ''\n( read -r go < {} ) &\nwait\n",
            never.display()
        ),
    );
    let mut family = start(&forking_engine(&dir, &child_fifo, &engine_fifo, &[&build]));
    let engine = family.0.id();
    let fs = ProcFs::default();
    let (child, build_pids) = until("the stand-in tree did not come up", || {
        let table = fs.scan(engine)?;
        let build_pids = command_of(&fs, &table, engine, "build.sh")?;
        let child = children(&table, engine)
            .into_iter()
            .find(|pid| *pid != build_pids[0])?;
        (unstarted(child) && unstarted(build_pids[1]) && rss_mib(&table, build_pids[0]) >= 6)
            .then_some((child, build_pids))
    });
    word(&engine_fifo);
    until("the stand-in engine did not let go of its memory", || {
        let table = fs.scan(engine)?;
        (rss_mib(&table, engine) < 8).then_some(())
    });
    let table = fs.scan(engine).unwrap();
    println!(
        "TRIGGER PRESENT engine={engine} ({} kB) unstarted child={child} ({} kB) build={} ({} kB) with its own unstarted child {} ({} kB)",
        kb(&table, engine),
        kb(&table, child),
        build_pids[0],
        kb(&table, build_pids[0]),
        build_pids[1],
        kb(&table, build_pids[1])
    );
    assert!(
        kb(&table, child) > kb(&table, build_pids[0]) + kb(&table, build_pids[1]),
        "the unstarted child reads larger than the whole build"
    );

    // One read under the floor: the build is ended at that read, with its own forked child, and the engine's unstarted child lives.
    let heard = Arc::new(Heard::default());
    let mut guard = guard_of(engine, 1, &heard);
    assert_eq!(guard.tick(), Tick::Calm);
    assert_eq!(guard.tick(), Tick::Ended);
    let facts = heard.ended.lock().unwrap()[0].clone();
    let mut signalled: Vec<u32> = facts.processes.iter().map(|(pid, _)| *pid).collect();
    assert_eq!(
        signalled.first(),
        Some(&build_pids[0]),
        "the build first: {facts:?}"
    );
    signalled.sort_unstable();
    let mut want = build_pids.clone();
    want.sort_unstable();
    assert_eq!(signalled, want, "{facts:?}");
    until("the ended command is still there", || {
        build_pids.iter().all(|pid| gone(&fs, *pid)).then_some(())
    });
    assert!(
        !gone(&fs, child),
        "the engine's child that has started no program was ended"
    );
    assert!(family.0.try_wait().unwrap().is_none());
}
