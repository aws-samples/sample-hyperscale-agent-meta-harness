//! Issue 1356 (a): what the memory guard reads under the floor besides `MemAvailable`. In the runs of the issue the engine held at
//! most 349 MiB and its largest command 9 MiB while about 60 GiB sat where the guard did not look. Under the floor the one look
//! also reads `MemTotal`, `Shmem` and `AnonPages` from the same bytes of `/proc/meminfo`, the worker's own resident memory, and the
//! processes that earlier commands left to process 1; a crossing that ends nothing says every number in its log line, in the
//! `memoryGuard` member of its event and in sentences of at most 160 characters. Every figure is scripted and every process is
//! made up: no machine is put under memory pressure and no signal is sent.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::Activity;
use agentd::direct::memory_guard::{
    Config, Figures, Guard, HeldFacts, Holder, MemSource, Meminfo, OrphanSeen, Parts, Seen, Tick,
    Unreadable, parse_figures,
};
use agentd::direct::memory_procs::{
    Choice, Ended, Proc, ProcFs, Scanner, Signals, Started, Table, look, orphans,
};
use agentd::direct::memory_words::{
    LINE_CHARS, REASON, RunSay, not_ended_seen_line, not_ended_seen_lines, program_of,
};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use agentd::secrets::SecretSet;
use harness_protocol::envelope::{EventType, Payload};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

const RUN: &str = "01JI1356MEMORYOUTSIDE00000";
const WORKER: u32 = 8;
const ENGINE: u32 = 45;
const COMMAND: u32 = 211;
const MIB: u64 = 1024;

// ---- the figures of /proc/meminfo ----

const MEMINFO: &[u8] = b"MemTotal:       64646784 kB\nMemFree:          123456 kB\nMemAvailable:     655360 kB\nBuffers:           12096 kB\nCached:          4633432 kB\nAnonPages:      62464000 kB\nMapped:           180404 kB\nShmem:            122880 kB\nShmemHugePages:   999999 kB\nAnonHugePages:    777777 kB\n";

const READ: Figures = Figures {
    total_kb: Some(64_646_784),
    shmem_kb: Some(122_880),
    anon_kb: Some(62_464_000),
};

#[test]
fn i1356_total_shmem_and_anon_pages_are_read_from_the_bytes_of_meminfo() {
    assert_eq!(
        parse_figures(MEMINFO, true),
        READ,
        "ShmemHugePages and AnonHugePages are other lines"
    );
}

#[test]
fn i1356_a_missing_or_cut_figure_reads_as_unread_and_is_never_guessed() {
    assert_eq!(
        parse_figures(b"MemAvailable: 9 kB\n", true),
        Figures::default()
    );
    assert_eq!(
        parse_figures(b"MemTotal: 100 kB\nShmem: many kB\nAnonPages: 3 MB\n", true),
        Figures {
            total_kb: Some(100),
            shmem_kb: None,
            anon_kb: None,
        }
    );
    // A read that filled its buffer may have cut the last line.
    assert_eq!(
        parse_figures(b"MemTotal: 100 kB\nShmem: 12", false),
        Figures {
            total_kb: Some(100),
            shmem_kb: None,
            anon_kb: None,
        }
    );
    // Only the names at the start of a line count.
    assert_eq!(
        parse_figures(b"XMemTotal: 1 kB\nShmemPmdMapped: 2 kB\n", true),
        Figures::default()
    );
}

#[test]
fn i1356_the_figures_come_from_the_same_read_as_the_available_memory() {
    let dir = common::scratch("i1356m");
    let path = dir.join("meminfo");
    std::fs::write(&path, MEMINFO).unwrap();
    let mut source = Meminfo::open(&path).unwrap();
    assert_eq!(source.figures(), Figures::default(), "nothing read yet");
    assert_eq!(source.available_kb(), Ok(655_360));
    // The file changes after the read: the figures are those of the bytes that read took, not of a second read.
    std::fs::write(
        &path,
        b"MemTotal: 1 kB\nMemAvailable: 1 kB\nShmem: 1 kB\nAnonPages: 1 kB\n",
    )
    .unwrap();
    assert_eq!(source.figures(), READ);
    assert_eq!(source.available_kb(), Ok(1));
    assert_eq!(
        source.figures(),
        Figures {
            total_kb: Some(1),
            shmem_kb: Some(1),
            anon_kb: Some(1),
        }
    );
}

// ---- the processes left to process 1, on a planted /proc ----

/// Writes one process folder of a made-up `/proc`: `stat`, `status` (with `uid`) and `cmdline`.
fn plant(root: &Path, pid: u32, ppid: u32, uid: u32, rss_mib: u64, cmdline: &str) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("stat"),
        format!(
            "{pid} (made up) S {ppid} {pid} {pid} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0 0\n",
            u64::from(pid) * 10
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("status"),
        format!(
            "Name:\tmade up\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nVmRSS:\t{:>8} kB\n",
            rss_mib * MIB
        ),
    )
    .unwrap();
    std::fs::write(dir.join("cmdline"), cmdline.replace(' ', "\0") + "\0").unwrap();
}

fn planted() -> std::path::PathBuf {
    let root = common::scratch("i1356p");
    plant(&root, 1, 0, 901, 4, "agentd first");
    plant(&root, WORKER, 1, 901, 40, "/usr/local/bin/agentd serve");
    plant(&root, ENGINE, WORKER, 901, 300, "cline --acp");
    plant(&root, COMMAND, ENGINE, 901, 200, "bash -c lake build");
    // A process the worker started itself is below the worker, not left to process 1.
    plant(&root, 60, WORKER, 901, 3000, "git gc");
    // A chain an earlier command left behind: bash, timeout, python3.
    plant(
        &root,
        500,
        1,
        901,
        2,
        "/bin/bash -c timeout 900 python3 fill.py",
    );
    plant(&root, 501, 500, 901, 1, "timeout 900 python3 fill.py");
    plant(&root, 502, 501, 901, 249, "/usr/bin/python3 fill.py");
    // A smaller one, and one of another user that is never counted.
    plant(&root, 510, 1, 901, 5, "sleep 1000");
    plant(&root, 600, 1, 2000, 9000, "postgres -D /data");
    root
}

const STARTED: Started = Started {
    pid: ENGINE,
    behind_helper: false,
    server_child: false,
};

#[test]
fn i1356_a_planted_proc_gives_the_total_and_the_largest_group_left_to_process_1() {
    let fs = ProcFs::at(planted()).with_worker(WORKER);
    let table = fs.scan(ENGINE).unwrap();
    // The scan reads the memory of what was left to process 1 too, and still not of process 1, the worker or the worker's own child.
    assert_eq!(table[&502].rss_kb, Some(249 * MIB));
    assert_eq!(table[&502].users, Some((901, 901)));
    assert_eq!(
        (table[&1].rss_kb, table[&WORKER].rss_kb, table[&60].rss_kb),
        (None, None, None)
    );
    let found = orphans(&table, ENGINE, WORKER, &|_| None).unwrap();
    assert_eq!(
        found.total_kb,
        257 * MIB,
        "2 + 1 + 249 + 5, and not another user's 9000"
    );
    let largest = found.largest().unwrap();
    assert_eq!((largest.head, largest.rss_kb), (500, 252 * MIB));
    assert_eq!(
        largest.members.iter().map(|m| m.pid).collect::<Vec<_>>(),
        vec![500, 502, 501],
        "the head first, then the largest holder first"
    );
    assert_eq!(
        found.groups.iter().map(|g| g.head).collect::<Vec<_>>(),
        vec![500, 510],
        "every group, the largest first"
    );
    // The worker's own memory is read by itself.
    assert_eq!(fs.rss_kb(WORKER), Some(40 * MIB));
    assert_eq!(fs.rss_kb(999), None);
    // The program of a group is the first word of its head's command line, without its folder.
    assert_eq!(
        fs.command(500).as_deref().and_then(program_of).as_deref(),
        Some("bash")
    );
    // The decision about the commands below the engine is unchanged: the command holds less than the engine.
    let choice = look(&table, STARTED, WORKER, &|_| None, &|_| false).choice;
    assert!(
        matches!(choice, Choice::Nothing { engine_kb: Some(kb), .. } if kb == 300 * MIB),
        "{choice:?}"
    );
}

#[test]
fn i1356_the_engine_process_1_the_worker_and_what_runs_the_workers_program_are_never_left_groups() {
    let fs = ProcFs::at(planted()).with_worker(WORKER);
    let table = fs.scan(ENGINE).unwrap();
    let found = orphans(&table, ENGINE, WORKER, &|pid| Some(pid == 500)).unwrap();
    assert_eq!(
        found.groups.iter().map(|g| g.head).collect::<Vec<_>>(),
        vec![510],
        "a head that runs the worker's own program heads no group"
    );
    for g in &found.groups {
        for m in &g.members {
            assert!(
                ![0, 1, WORKER, ENGINE, COMMAND, 60].contains(&m.pid),
                "{g:?}"
            );
        }
    }
    // An engine that cannot be read names no user: nothing is counted, and nothing is guessed.
    let mut t: Table = table.clone();
    t.remove(&ENGINE);
    assert!(orphans(&t, ENGINE, WORKER, &|_| None).is_none());
    assert!(orphans(&table, 0, WORKER, &|_| None).is_none());
    // A machine where nothing was left: a total of nothing.
    let root = common::scratch("i1356q");
    plant(&root, 1, 0, 901, 4, "agentd first");
    plant(&root, WORKER, 1, 901, 40, "agentd serve");
    plant(&root, ENGINE, WORKER, 901, 300, "cline");
    let t = ProcFs::at(root).with_worker(WORKER).scan(ENGINE).unwrap();
    let none = orphans(&t, ENGINE, WORKER, &|_| None).unwrap();
    assert_eq!((none.total_kb, none.largest()), (0, None));
}

#[test]
fn i1356_the_program_of_a_command_line_is_its_first_word_without_its_folder() {
    assert_eq!(
        program_of("/usr/bin/python3 fill.py").as_deref(),
        Some("python3")
    );
    assert_eq!(program_of("lean").as_deref(), Some("lean"));
    assert_eq!(program_of("  "), None);
    assert_eq!(program_of("/usr/bin/"), None);
    let long = program_of(&"x".repeat(500)).unwrap();
    assert_eq!(
        long.chars().count(),
        32,
        "cut so that every sentence fits one line"
    );
}

// ---- a crossing that ends nothing says every number ----

struct Low(Figures);

impl MemSource for Low {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(640 * MIB)
    }
    fn figures(&mut self) -> Figures {
        self.0
    }
}

fn p(pid: u32, ppid: u32, mib: u64) -> Proc {
    Proc {
        pid,
        ppid,
        start: u64::from(pid) * 10,
        state: 'S',
        kernel: false,
        users: Some((901, 901)),
        rss_kb: Some(mib * MIB),
    }
}

struct Fixed(Table, Option<u64>);

impl Scanner for Fixed {
    fn scan(&self, _engine: u32) -> Option<Table> {
        Some(self.0.clone())
    }
    fn same(&self, _pid: u32, _start: u64) -> Option<bool> {
        Some(true)
    }
    fn command(&self, pid: u32) -> Option<String> {
        match pid {
            500 => Some("/bin/bash -c timeout 900 python3 fill.py".to_string()),
            COMMAND => Some("bash -c lake build".to_string()),
            _ => None,
        }
    }
    fn rss_kb(&self, pid: u32) -> Option<u64> {
        if pid == WORKER { self.1 } else { None }
    }
}

struct NoSignals;

impl Signals for NoSignals {
    fn end(&mut self, pid: u32, _same: &dyn Fn() -> Option<bool>) -> Ended {
        panic!("nothing may be signalled, and {pid} was");
    }
}

fn table() -> Table {
    [
        p(1, 0, 4),
        p(WORKER, 1, 40),
        p(ENGINE, WORKER, 300),
        p(COMMAND, ENGINE, 200),
        p(500, 1, 2),
        p(501, 500, 1),
        p(502, 501, 249),
        p(510, 1, 5),
    ]
    .into_iter()
    .map(|p| (p.pid, p))
    .collect()
}

fn notices(rec: &EventRecorder) -> Vec<Value> {
    rec.drain()
        .into_iter()
        .filter(|e| e.event_type == EventType::TurnProgress)
        .filter_map(|e| match e.payload {
            Payload::Inline { value } => Some(value),
            _ => None,
        })
        .filter(|v| v["kind"] == "notify" && v["reason"] == REASON)
        .collect()
}

struct Rig {
    rec: Arc<EventRecorder>,
    log: Arc<MemoryLog>,
    activity: Arc<Activity>,
}

fn guard(engine: &str, mem: Low, procs: Fixed) -> (Guard, Rig) {
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let activity = Activity::new();
    let say = RunSay {
        rec: rec.clone(),
        log: log.clone(),
        secrets: SecretSet::new(vec![]),
        activity: activity.clone(),
        run_id: RUN.to_string(),
        engine: engine.to_string(),
    };
    let g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(mem),
            procs: Box::new(procs),
            signals: Box::new(NoSignals),
        },
        Arc::new(AtomicU32::new(ENGINE)),
        WORKER,
        Box::new(say),
    );
    (g, Rig { rec, log, activity })
}

const SCRIPTED: Figures = Figures {
    total_kb: Some(64_000 * MIB),
    shmem_kb: Some(120 * MIB),
    anon_kb: Some(61_000 * MIB),
};

#[test]
fn i1356_a_crossing_that_ends_nothing_carries_every_number_in_the_log_line_the_member_and_the_card()
{
    let (mut g, r) = guard("Cline", Low(SCRIPTED), Fixed(table(), Some(40 * MIB)));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(
        r.log.lines(),
        vec![
            "direct turn memory guard ended nothing left_mib=640 floor_mib=1024 engine_pid=45 engine_mib=300 total_mib=64000 shmem_mib=120 anon_mib=61000 worker_mib=40 orphan_total_mib=257 orphan_pid=500 orphan_program=bash orphan_mib=252 holder=engine folders=none largest_pid=211 largest_mib=200"
        ]
    );
    let events = notices(&r.rec);
    assert_eq!(events.len(), 1, "{events:?}");
    let lines = vec![
        "The session machine is running out of memory and has 640 MiB left.".to_string(),
        "Of 64000 MiB, Cline holds 300 MiB, its largest command (pid 211) 200 MiB and the worker 40 MiB.".to_string(),
        "Processes that earlier commands left to process 1 hold 257 MiB; the largest is `bash` (pid 500) with 252 MiB.".to_string(),
        "Shared memory (Shmem) holds 120 MiB and process memory (AnonPages) 61000 MiB.".to_string(),
        "No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case.".to_string(),
        format!("`ham pull {RUN} --snapshot` downloads the latest copy."),
    ];
    assert_eq!(
        events[0]["memoryGuard"],
        serde_json::json!({
            "what": "not_ended", "leftMib": 640, "floorMib": 1024,
            "enginePid": 45, "engineMib": 300, "largestPid": 211, "largestMib": 200,
            "totalMib": 64000, "shmemMib": 120, "anonMib": 61000, "workerMib": 40,
            "orphanTotalMib": 257, "orphanPid": 500, "orphanProgram": "bash", "orphanMib": 252,
            "holder": "engine", "folders": [],
            "lines": lines,
        })
    );
    assert_eq!(events[0]["detail"], lines.join(" "));
    for line in &lines {
        assert!(line.chars().count() <= LINE_CHARS, "{line}");
    }
    assert_eq!(r.activity.take_memory_ends(), 0, "nothing was ended");
    // Said once for the crossing.
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert_eq!(r.log.lines().len(), 1);
}

#[test]
fn i1356_figures_that_could_not_be_read_are_said_as_unread() {
    let t: Table = [p(1, 0, 4), p(WORKER, 1, 40), p(ENGINE, WORKER, 300)]
        .into_iter()
        .map(|p| (p.pid, p))
        .collect();
    let (mut g, r) = guard("OpenCode", Low(Figures::default()), Fixed(t, None));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(
        r.log.lines(),
        vec![
            "direct turn memory guard ended nothing left_mib=640 floor_mib=1024 engine_pid=45 engine_mib=300 total_mib=unread shmem_mib=unread anon_mib=unread worker_mib=unread orphan_total_mib=0 orphan_pid=none orphan_program=none orphan_mib=none holder=engine folders=none largest_pid=none largest_mib=none"
        ]
    );
    let e = &notices(&r.rec)[0]["memoryGuard"];
    for key in [
        "totalMib",
        "shmemMib",
        "anonMib",
        "workerMib",
        "orphanPid",
        "orphanProgram",
        "orphanMib",
        "largestPid",
        "largestMib",
    ] {
        assert!(e[key].is_null(), "{key}: {e}");
    }
    assert_eq!(e["orphanTotalMib"], 0);
    let lines: Vec<&str> = e["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(
        lines[1..4],
        [
            "Of an unread total, OpenCode holds 300 MiB, its commands nothing and the worker an unread amount.",
            "No process that an earlier command left to process 1 holds memory.",
            "Shared memory (Shmem) holds an unread amount and process memory (AnonPages) an unread amount.",
        ]
    );
}

#[test]
fn i1356_every_sentence_of_a_crossing_fits_one_notice_line_at_the_largest_numbers() {
    let big = 9_999_999 * MIB;
    let held = HeldFacts {
        left_mib: 99_999,
        floor_mib: 2_048,
        engine_pid: 4_194_304,
        engine_mib: Some(9_999_999),
        largest: Some((4_194_304, 9_999_999)),
    };
    for holder in [
        Holder::Engine,
        Holder::Shmem,
        Holder::Command,
        Holder::Left,
        Holder::Unread,
    ] {
        let seen = Seen {
            figures: Figures {
                total_kb: Some(big),
                shmem_kb: Some(big),
                anon_kb: Some(big),
            },
            worker_kb: Some(big),
            orphans: Some(OrphanSeen {
                total_kb: big,
                largest: Some((4_194_304, Some("p".repeat(32)), big)),
            }),
            holder,
            folders: vec![(
                std::path::PathBuf::from(format!("/{}", "d".repeat(300))),
                Some(big),
            )],
        };
        let lines = not_ended_seen_lines("OpenCode", RUN, &held, &seen);
        for line in &lines {
            let n = line.chars().count();
            assert!(n <= LINE_CHARS, "{n} characters: {line}");
            assert!(line.ends_with('.') && !line.contains('\n'), "{line}");
        }
        let log = not_ended_seen_line(&held, &seen);
        assert!(
            log.starts_with(
                "direct turn memory guard ended nothing left_mib=99999 floor_mib=2048 "
            ),
            "{log}"
        );
        assert!(!log.contains('\n'));
        assert!(
            log.contains(&format!(" holder={} ", holder.word())),
            "{log}"
        );
    }
    assert_eq!(Holder::Engine.word(), "engine");
}
