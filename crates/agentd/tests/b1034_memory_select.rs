//! Which command the memory guard ends (`agentd::direct::memory_procs`), on made-up process tables and on a made-up
//! `/proc` folder. No process is started and no signal is sent here.
//!
//! The rule: the candidates are the processes whose parent links reach the engine's main process; they are grouped by the engine's
//! direct child; the group with the largest sum of resident memory is ended, only when that sum is larger than the engine's own.
//! Never a candidate: process 1, the worker, the engine, a process the worker started that is not the engine, a process of another
//! user, a kernel thread, a process that is no descendant of the engine. A process that ends or changes while it is read is left out.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::memory_procs::{
    Choice, Group, PF_KTHREAD, Proc, ProcFs, Scanner, Table, choose, parse_stat, parse_status,
};
use std::path::Path;

const WORKER: u32 = 8;
const ENGINE: u32 = 45;
const ENGINE_USER: (u32, u32) = (901, 901);

/// A process of the engine's user with `rss_mib` of resident memory.
fn proc_(pid: u32, ppid: u32, rss_mib: u64) -> Proc {
    Proc {
        pid,
        ppid,
        start: u64::from(pid) * 10,
        state: 'S',
        kernel: false,
        users: Some(ENGINE_USER),
        rss_kb: Some(rss_mib * 1024),
    }
}

/// Process 1, the worker (user 0) below it and the engine below the worker, holding `engine_mib`.
fn machine(engine_mib: u64) -> Table {
    let mut t = Table::new();
    let mut first = proc_(1, 0, 4);
    first.users = Some((0, 0));
    let mut worker = proc_(WORKER, 1, 60);
    worker.users = Some((0, 0));
    t.insert(1, first);
    t.insert(WORKER, worker);
    t.insert(ENGINE, proc_(ENGINE, WORKER, engine_mib));
    t
}

fn with(mut t: Table, procs: &[Proc]) -> Table {
    for p in procs {
        t.insert(p.pid, p.clone());
    }
    t
}

fn ended(choice: &Choice) -> &Group {
    match choice {
        Choice::End { group, .. } => group,
        Choice::Nothing { .. } => panic!("nothing was chosen: {choice:?}"),
    }
}

fn pids(group: &Group) -> Vec<u32> {
    group.members.iter().map(|m| m.pid).collect()
}

#[test]
fn b1034_one_command_with_one_large_process_is_ended() {
    let t = with(machine(600), &[proc_(111, ENGINE, 3_000)]);
    let choice = choose(&t, ENGINE, WORKER);
    let g = ended(&choice);
    assert_eq!((g.head, pids(g), g.rss_kb), (111, vec![111], 3_000 * 1024));
    assert_eq!(
        g.members[0].start, 1_110,
        "the start time of the look travels with the pid"
    );
    assert!(matches!(choice, Choice::End { engine_kb, .. } if engine_kb == 600 * 1024));
}

#[test]
fn b1034_a_parallel_build_of_many_small_processes_counts_as_one_command() {
    // One build (pid 200) with 20 compilers of 100 MiB each below a job runner, beside one test run that holds 900 MiB alone: no
    // single process of the build is larger than the test run, the build as a whole is.
    let mut procs = vec![
        proc_(200, ENGINE, 10),
        proc_(201, 200, 20),
        proc_(300, ENGINE, 900),
    ];
    procs.extend((0..20).map(|i| proc_(210 + i, 201, 100)));
    let t = with(machine(600), &procs);
    let choice = choose(&t, ENGINE, WORKER);
    let g = ended(&choice);
    assert_eq!(g.head, 200);
    assert_eq!(g.rss_kb, (10 + 20 + 20 * 100) * 1024);
    assert_eq!(g.members.len(), 22);
    assert_eq!(
        g.members[0].pid, 200,
        "the command itself is signalled first"
    );
    assert!(
        !pids(g).contains(&300),
        "the other command is no part of the build"
    );
}

#[test]
fn b1034_of_two_commands_the_larger_sum_is_ended() {
    let t = with(
        machine(600),
        &[
            proc_(111, ENGINE, 5),
            proc_(112, 111, 1_500),
            proc_(121, ENGINE, 5),
            proc_(122, 121, 900),
            proc_(123, 121, 900),
        ],
    );
    let g = ended(&choose(&t, ENGINE, WORKER)).clone();
    assert_eq!((g.head, g.rss_kb), (121, 1_805 * 1024));
    // The command first, then the largest holder first; of two equal holders the lower pid.
    assert_eq!(pids(&g), vec![121, 122, 123]);
}

#[test]
fn b1034_of_two_equal_sums_the_command_with_the_lower_pid_is_ended() {
    let t = with(
        machine(100),
        &[proc_(131, ENGINE, 700), proc_(121, ENGINE, 700)],
    );
    assert_eq!(ended(&choose(&t, ENGINE, WORKER)).head, 121);
}

#[test]
fn b1034_the_engine_as_the_largest_holder_ends_nothing() {
    let t = with(
        machine(5_000),
        &[proc_(111, ENGINE, 300), proc_(121, ENGINE, 200)],
    );
    match choose(&t, ENGINE, WORKER) {
        Choice::Nothing { engine_kb, largest } => {
            assert_eq!(engine_kb, Some(5_000 * 1024));
            assert_eq!(largest.map(|g| (g.head, g.rss_kb)), Some((111, 300 * 1024)));
        }
        other => panic!("{other:?}"),
    }
    // A group that holds exactly what the engine holds is not larger than it.
    let even = with(machine(300), &[proc_(111, ENGINE, 300)]);
    assert!(matches!(
        choose(&even, ENGINE, WORKER),
        Choice::Nothing { .. }
    ));
    // Nothing below the engine at all.
    assert_eq!(
        choose(&machine(5_000), ENGINE, WORKER),
        Choice::Nothing {
            engine_kb: Some(5_000 * 1024),
            largest: None
        }
    );
}

#[test]
fn b1034_a_helper_of_the_worker_that_holds_more_than_every_command_is_never_ended() {
    // The container runtime, a git of the copies and a report step: children of the worker, the report step as the engine's user.
    let mut runtime = proc_(30, WORKER, 6_000);
    runtime.users = Some((0, 0));
    let helpers = [
        runtime,
        proc_(31, 30, 4_000),
        proc_(60, WORKER, 7_000),
        proc_(61, 60, 7_000),
    ];
    let t = with(with(machine(600), &helpers), &[proc_(111, ENGINE, 900)]);
    let choice = choose(&t, ENGINE, WORKER);
    assert_eq!(
        pids(ended(&choice)),
        vec![111],
        "only the engine's command: {choice:?}"
    );
    // With no command that holds more than the engine nothing is ended, whatever the helpers hold.
    let quiet = with(with(machine(600), &helpers), &[proc_(111, ENGINE, 100)]);
    match choose(&quiet, ENGINE, WORKER) {
        Choice::Nothing { largest, .. } => assert_eq!(largest.map(|g| g.head), Some(111)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn b1034_a_process_of_another_user_below_the_engine_is_never_a_member() {
    let mut other_real = proc_(112, 111, 4_000);
    other_real.users = Some((0, 0));
    let mut other_effective = proc_(113, 111, 4_000);
    other_effective.users = Some((901, 0));
    let t = with(
        machine(600),
        &[
            proc_(111, ENGINE, 700),
            other_real,
            other_effective,
            proc_(114, 113, 50),
        ],
    );
    let g = ended(&choose(&t, ENGINE, WORKER)).clone();
    assert_eq!(
        pids(&g),
        vec![111, 114],
        "the two processes of another user are left out"
    );
    assert_eq!(g.rss_kb, 750 * 1024, "and what they hold is not counted");
    // When the processes of another user hold everything, nothing is ended.
    let mut only = proc_(111, ENGINE, 4_000);
    only.users = Some((0, 0));
    let t = with(machine(600), &[only]);
    assert_eq!(
        choose(&t, ENGINE, WORKER),
        Choice::Nothing {
            engine_kb: Some(600 * 1024),
            largest: None
        }
    );
}

#[test]
fn b1034_a_kernel_thread_process_one_and_the_worker_are_never_members() {
    // A table that changed while it was read can say anything: here it calls process 1, the worker and a kernel thread children of
    // the engine.
    let mut t = machine(600);
    t.get_mut(&1).unwrap().ppid = ENGINE;
    t.get_mut(&1).unwrap().users = Some(ENGINE_USER);
    t.get_mut(&WORKER).unwrap().users = Some(ENGINE_USER);
    let mut kthread = proc_(70, ENGINE, 9_000);
    kthread.kernel = true;
    let t = with(
        t,
        &[kthread, proc_(71, WORKER, 9_000), proc_(111, ENGINE, 700)],
    );
    let g = ended(&choose(&t, ENGINE, WORKER)).clone();
    assert_eq!(pids(&g), vec![111]);
    // The worker as the engine's child (a loop of two parent links): still never a member.
    let mut looped = machine(600);
    looped.get_mut(&WORKER).unwrap().ppid = ENGINE;
    looped.get_mut(&WORKER).unwrap().users = Some(ENGINE_USER);
    looped.get_mut(&WORKER).unwrap().rss_kb = Some(9_000 * 1024);
    assert!(matches!(
        choose(&looped, ENGINE, WORKER),
        Choice::Nothing { largest: None, .. }
    ));
}

#[test]
fn b1034_a_process_that_is_no_descendant_of_the_engine_is_never_a_member() {
    // Left to process 1 by a command that forked and exited, and a container below the runtime.
    let t = with(
        machine(600),
        &[
            proc_(150, 1, 6_000),
            proc_(151, 150, 6_000),
            proc_(111, ENGINE, 700),
        ],
    );
    assert_eq!(pids(ended(&choose(&t, ENGINE, WORKER))), vec![111]);
}

#[test]
fn b1034_a_process_that_ends_or_changes_while_it_is_read_is_left_out() {
    let mut zombie = proc_(112, 111, 3_000);
    zombie.state = 'Z';
    let mut dead = proc_(113, 111, 3_000);
    dead.state = 'X';
    let mut no_rss = proc_(114, 111, 0);
    no_rss.rss_kb = None;
    let mut unread = proc_(115, 111, 3_000);
    unread.users = None;
    let t = with(
        machine(600),
        &[proc_(111, ENGINE, 700), zombie, dead, no_rss, unread],
    );
    let g = ended(&choose(&t, ENGINE, WORKER)).clone();
    assert_eq!((pids(&g), g.rss_kb), (vec![111], 700 * 1024));
}

#[test]
fn b1034_without_an_engine_process_nothing_is_ended() {
    let nothing = Choice::Nothing {
        engine_kb: None,
        largest: None,
    };
    let t = with(machine(600), &[proc_(111, ENGINE, 3_000)]);
    assert_eq!(choose(&t, 0, WORKER), nothing, "no engine");
    assert_eq!(
        choose(&t, 999, WORKER),
        nothing,
        "an engine that is not in the table"
    );
    assert_eq!(
        choose(&t, 1, WORKER),
        nothing,
        "process 1 is never the engine"
    );
    assert_eq!(
        choose(&t, WORKER, WORKER),
        nothing,
        "the worker is never the engine"
    );
    let mut gone = t.clone();
    gone.get_mut(&ENGINE).unwrap().state = 'Z';
    assert_eq!(
        choose(&gone, ENGINE, WORKER),
        nothing,
        "an engine that has ended"
    );
    let mut unread = t.clone();
    unread.get_mut(&ENGINE).unwrap().rss_kb = None;
    assert_eq!(
        choose(&unread, ENGINE, WORKER),
        nothing,
        "an engine whose memory was not read"
    );
}

#[test]
fn b1034_the_stat_line_gives_state_parent_flags_and_start_time() {
    let line = b"111 (cc1 (x) y) R 45 111 111 0 -1 4194304 1 2 3 4 5 6 7 8 20 0 1 0 987654 1000 200 18446744073709551615\n";
    assert_eq!(parse_stat(line), Some(('R', 45, 4_194_304, 987_654)));
    let kthread = format!(
        "2 (kthreadd) S 0 0 0 0 -1 {} 0 0 0 0 0 0 0 0 20 0 1 0 5 0 0 0\n",
        0x0020_8040_u64
    );
    let (_, ppid, flags, _) = parse_stat(kthread.as_bytes()).unwrap();
    assert_eq!(ppid, 0);
    assert_ne!(flags & PF_KTHREAD, 0);
    assert_eq!(
        parse_stat(b"111 (sh) S 45 1 1\n"),
        None,
        "a line that is cut"
    );
    assert_eq!(parse_stat(b"no name here"), None);
}

#[test]
fn b1034_the_status_file_gives_both_users_and_the_resident_memory() {
    let status = b"Name:\tcc1 x\nUmask:\t0022\nUid:\t901\t901\t901\t901\nGid:\t901\t901\t901\t901\nVmPeak:\t  999 kB\nVmRSS:\t   20480 kB\n";
    assert_eq!(parse_status(status), (Some((901, 901)), Some(20_480)));
    let setuid = b"Name:\tx\nUid:\t901\t0\t0\t0\nVmRSS:\t 1 kB\n";
    assert_eq!(parse_status(setuid), (Some((901, 0)), Some(1)));
    let kthread = b"Name:\tkthreadd\nUid:\t0\t0\t0\t0\n";
    assert_eq!(parse_status(kthread), (Some((0, 0)), None), "no VmRSS line");
    assert_eq!(
        parse_status(b"Uid:\t901\t901\nVmRSS:\t12 MB\n").1,
        None,
        "another unit is not read"
    );
    assert_eq!(parse_status(b"Uid:\tx\ty\nVmRSS:\tmany kB\n"), (None, None));
}

/// Writes one process folder of a made-up `/proc`.
fn write_proc(
    root: &Path,
    pid: u32,
    ppid: u32,
    flags: u64,
    uid: u32,
    rss_kb: Option<u64>,
    cmdline: &[u8],
) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("stat"),
        format!(
            "{pid} (made up) S {ppid} {pid} {pid} 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0 0\n",
            u64::from(pid) * 10
        ),
    )
    .unwrap();
    let rss = rss_kb
        .map(|kb| format!("VmRSS:\t{kb:>8} kB\n"))
        .unwrap_or_default();
    std::fs::write(
        dir.join("status"),
        format!("Name:\tmade up\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n{rss}"),
    )
    .unwrap();
    std::fs::write(dir.join("cmdline"), cmdline).unwrap();
}

fn made_up_proc() -> (std::path::PathBuf, ProcFs) {
    let root = common::scratch("b1034p");
    // What a real `/proc` also holds beside the process folders.
    std::fs::write(root.join("meminfo"), b"MemTotal: 1 kB\n").unwrap();
    std::fs::create_dir_all(root.join("self")).unwrap();
    write_proc(&root, 1, 0, 0, 0, Some(4_096), b"/sbin/first\0");
    write_proc(&root, 2, 0, PF_KTHREAD, 0, None, b"");
    write_proc(&root, WORKER, 1, 0, 0, Some(61_440), b"worker\0serve\0");
    write_proc(&root, ENGINE, WORKER, 0, 901, Some(614_400), b"engine\0");
    write_proc(&root, 60, WORKER, 0, 901, Some(7_168_000), b"git\0status\0");
    write_proc(
        &root,
        111,
        ENGINE,
        0,
        901,
        Some(5_120),
        b"bash\0-c\0cargo build --release\0",
    );
    write_proc(
        &root,
        112,
        111,
        0,
        901,
        Some(3_072_000),
        b"cargo\0build\0--release\0",
    );
    let fs = ProcFs::at(root.clone());
    (root, fs)
}

#[test]
fn b1034_a_look_at_a_proc_folder_reads_the_table_and_picks_the_command() {
    let (_root, fs) = made_up_proc();
    let t = fs.scan(ENGINE).unwrap();
    assert_eq!(
        t.len(),
        7,
        "the folders that are no pid are not processes: {:?}",
        t.keys()
    );
    assert!(t[&2].kernel);
    assert_eq!(
        (t[&112].ppid, t[&112].start, t[&112].state),
        (111, 1_120, 'S')
    );
    // `status` is read for the engine and what is below it, the only processes the choice needs it of.
    assert_eq!(
        (t[&ENGINE].users, t[&ENGINE].rss_kb),
        (Some((901, 901)), Some(614_400))
    );
    assert_eq!(t[&112].rss_kb, Some(3_072_000));
    assert_eq!(
        (t[&60].users, t[&60].rss_kb),
        (None, None),
        "the worker's helper is not read"
    );
    assert_eq!((t[&WORKER].users, t[&1].rss_kb), (None, None));
    let g = ended(&choose(&t, ENGINE, WORKER)).clone();
    assert_eq!(
        (g.head, pids(&g), g.rss_kb),
        (111, vec![111, 112], 3_077_120)
    );
    assert_eq!(
        fs.command(111).as_deref(),
        Some("bash -c cargo build --release")
    );
    assert_eq!(fs.command(2), None, "a kernel thread has no command line");
    assert_eq!(fs.command(4_000), None);
}

#[test]
fn b1034_a_process_that_ends_during_the_look_is_skipped() {
    let (root, fs) = made_up_proc();
    // The folder is still listed and its files are gone: the process ended between the listing and the read.
    std::fs::remove_file(root.join("112").join("stat")).unwrap();
    let t = fs.scan(ENGINE).unwrap();
    assert!(!t.contains_key(&112));
    // Its `stat` was read and its `status` was gone: it is in the table with nothing read, and it is no member.
    write_proc(&root, 113, 111, 0, 901, Some(9_000_000), b"cc\0");
    std::fs::remove_file(root.join("113").join("status")).unwrap();
    let t = fs.scan(ENGINE).unwrap();
    assert_eq!((t[&113].users, t[&113].rss_kb), (None, None));
    assert!(matches!(
        choose(&t, ENGINE, WORKER),
        Choice::Nothing { largest: Some(g), .. } if g.members.len() == 1 && g.head == 111
    ));
    // A folder that is no table at all.
    assert!(ProcFs::at(root.join("none")).scan(ENGINE).is_none());
}

#[test]
fn b1034_the_start_time_tells_a_process_from_a_later_one_with_its_pid() {
    let (root, fs) = made_up_proc();
    assert_eq!(fs.same(112, 1_120), Some(true));
    assert_eq!(
        fs.same(112, 1_119),
        Some(false),
        "another process has the pid"
    );
    assert_eq!(fs.same(4_000, 1), None, "no such process");
    let stat = std::fs::read_to_string(root.join("112").join("stat")).unwrap();
    std::fs::write(root.join("112").join("stat"), stat.replace(") S ", ") Z ")).unwrap();
    assert_eq!(
        fs.same(112, 1_120),
        None,
        "a zombie holds no memory: it counts as gone"
    );
}
