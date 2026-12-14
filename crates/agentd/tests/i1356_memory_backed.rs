//! Issue 1356 (c): when shared memory (`Shmem`) holds the most at a look under the floor, ending a process frees none of it: the
//! memory guard names each memory-backed folder that holds the engine's TMPDIR, the work tree or a shared scratch folder, with the
//! MiB its files use, and ends only a command below the engine that holds more than the engine (that frees its own memory); with no
//! such command it ends nothing. The mount table is planted and the figures are scripted: no memory is filled.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::Activity;
use agentd::direct::memory_guard::{
    Config, Figures, Folders, Guard, MemSource, Outside, Parts, Tick, Unreadable,
};
use agentd::direct::memory_mounts::{Mounts, holding, parse_memory_mounts, parse_mounts};
use agentd::direct::memory_procs::{Ended, Proc, Scanner, Signals, Table};
use agentd::direct::memory_words::{LINE_CHARS, REASON, RunSay, with_note};
use agentd::direct::messages::reap::Reaper;
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use agentd::secrets::SecretSet;
use harness_protocol::envelope::{EventType, Payload};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};

const RUN: &str = "01JI1356MEMORYBACKED000000";
const WORKER: u32 = 8;
const ENGINE: u32 = 45;
const MIB: u64 = 1024;
const TMP: &str = "/var/lib/agentd/run/direct/tmp";
const TREE: &str = "/mnt/workspace/run/repo";

/// A mount table in the form of `/proc/self/mountinfo`: an overlay root, the work tree's volume, a memory-backed TMPDIR, the
/// memory-backed /dev/shm, a memory-backed folder below the work tree whose name holds a space, and memory-backed folders that
/// hold nothing the engine writes.
const MOUNTINFO: &str = "847 764 0:50 / / rw,relatime - overlay overlay rw,lowerdir=/l,upperdir=/u,workdir=/w
849 847 0:63 / /dev rw,nosuid - tmpfs tmpfs rw,size=65536k,mode=755
851 849 0:65 / /dev/shm rw,nosuid,nodev,noexec,relatime - tmpfs shm rw,size=65536k
863 847 0:28 /systemd/resolve/resolv.conf /etc/resolv.conf ro,nosuid,nodev - tmpfs tmpfs rw,size=12929360k
870 847 259:1 / /mnt/workspace rw,relatime shared:1 - ext4 /dev/nvme1n1 rw
880 847 0:70 / /var/lib/agentd/run/direct/tmp rw,relatime - tmpfs tmpfs rw,size=40g
881 870 0:71 / /mnt/workspace/run/repo/.lake\\040build rw,relatime - ramfs ramfs rw
882 847 0:72 / /run/user/0 rw - tmpfs tmpfs rw
not a line of the table
";

fn watched() -> Vec<PathBuf> {
    [TMP, TREE, "/tmp", "/var/tmp", "/dev/shm"]
        .map(PathBuf::from)
        .to_vec()
}

#[test]
fn i1356_the_memory_backed_mounts_of_the_table_are_read_with_their_escapes() {
    assert_eq!(
        parse_memory_mounts(MOUNTINFO),
        [
            "/dev",
            "/dev/shm",
            "/etc/resolv.conf",
            TMP,
            "/mnt/workspace/run/repo/.lake build",
            "/run/user/0"
        ]
        .map(PathBuf::from)
    );
    assert!(parse_memory_mounts("").is_empty());
    // Of the folders the engine writes: the memory-backed TMPDIR, /dev/shm (and not /dev, which holds /dev/shm only through a deeper
    // mount), the folder below the work tree; never the overlay, the volume, resolv.conf or /run/user/0.
    assert_eq!(
        holding(&parse_mounts(MOUNTINFO), &watched()),
        ["/dev/shm", TMP, "/mnt/workspace/run/repo/.lake build"].map(PathBuf::from)
    );
}

#[test]
fn i1356_a_planted_table_names_each_folder_with_its_used_space() {
    let dir = common::scratch("i1356t");
    let file = dir.join("mountinfo");
    std::fs::write(&file, MOUNTINFO).unwrap();
    let mounts = Mounts::at(file).with_usage(Box::new(|p: &Path| match p.to_str() {
        Some(TMP) => Some(30_000 * MIB),
        Some("/dev/shm") => Some(12 * MIB),
        _ => None,
    }));
    assert_eq!(
        mounts.memory_backed(&watched()),
        vec![
            (PathBuf::from("/dev/shm"), Some(12 * MIB)),
            (PathBuf::from(TMP), Some(30_000 * MIB)),
            (PathBuf::from("/mnt/workspace/run/repo/.lake build"), None),
        ]
    );
    // A table that cannot be read names nothing.
    assert!(
        Mounts::at(dir.join("none"))
            .memory_backed(&watched())
            .is_empty()
    );
    // The space of a real folder is read by statvfs: the scratch folder of this test has some.
    assert!(agentd::direct::memory_mounts::used_kb(&dir).is_some());
}

struct Shared;

impl MemSource for Shared {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(800 * MIB)
    }
    fn figures(&mut self) -> Figures {
        Figures {
            total_kb: Some(64_000 * MIB),
            shmem_kb: Some(30_100 * MIB),
            anon_kb: Some(2_000 * MIB),
        }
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

/// The engine, its command and a chain left to process 1 that holds more than both: shared memory holds more than all of them.
/// `command_mib` is what the command holds: above the engine's 300 MiB it qualifies to be ended (issue 1356: under shared memory
/// such a command is still ended, since ending it frees its own memory).
struct Fixed {
    command_mib: u64,
}

/// A command that holds less than the engine: no command qualifies.
const SMALL: Fixed = Fixed { command_mib: 200 };
/// A command that holds more than the engine: it qualifies.
const LARGE: Fixed = Fixed { command_mib: 900 };

impl Scanner for Fixed {
    fn scan(&self, _engine: u32) -> Option<Table> {
        Some(
            [
                p(1, 0, 4),
                p(WORKER, 1, 40),
                p(ENGINE, WORKER, 300),
                p(211, ENGINE, self.command_mib),
                p(500, 1, 1_500),
            ]
            .into_iter()
            .map(|p| (p.pid, p))
            .collect(),
        )
    }
    fn same(&self, _pid: u32, _start: u64) -> Option<bool> {
        Some(true)
    }
    fn command(&self, pid: u32) -> Option<String> {
        match pid {
            500 => Some("python3 -m http.server".to_string()),
            211 => Some("bash -c lake build".to_string()),
            _ => None,
        }
    }
    fn rss_kb(&self, pid: u32) -> Option<u64> {
        (pid == WORKER).then_some(40 * MIB)
    }
}

struct Recorded(Arc<Mutex<Vec<u32>>>);

impl Signals for Recorded {
    fn end(&mut self, pid: u32, _same: &dyn Fn() -> Option<bool>) -> Ended {
        self.0.lock().unwrap().push(pid);
        Ended::Signalled { pinned: true }
    }
}

/// Marks that own every process: the test of ends left out of this case.
struct OwnsAll;

impl agentd::direct::memory_guard::Marks for OwnsAll {
    fn owns_all(&self, _members: &[agentd::direct::memory_procs::Member]) -> bool {
        true
    }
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

#[test]
fn i1356_with_shared_memory_the_holder_nothing_is_ended_and_the_notice_names_each_folder_and_its_mib()
 {
    let dir = common::scratch("i1356s");
    let file = dir.join("mountinfo");
    std::fs::write(&file, MOUNTINFO).unwrap();
    let mounts = Mounts::at(file).with_usage(Box::new(|p: &Path| match p.to_str() {
        Some(TMP) => Some(30_000 * MIB),
        Some("/dev/shm") => Some(12 * MIB),
        _ => None,
    }));
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let activity = Activity::new();
    let signals = Arc::new(Mutex::new(Vec::new()));
    let say = RunSay {
        rec: rec.clone(),
        log: log.clone(),
        secrets: SecretSet::new(vec![]),
        activity: activity.clone(),
        run_id: RUN.to_string(),
        engine: "Cline".to_string(),
    };
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Shared),
            procs: Box::new(SMALL),
            signals: Box::new(Recorded(signals.clone())),
        },
        Arc::new(AtomicU32::new(ENGINE)),
        WORKER,
        Box::new(say),
    )
    .outside(Outside {
        marks: Some(Box::new(OwnsAll)),
        folders: Some(Box::new(mounts)),
        watched: watched(),
    });
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(
        signals.lock().unwrap().is_empty(),
        "ending a process frees no shared memory: {:?}",
        signals.lock().unwrap()
    );
    assert_eq!(
        log.lines(),
        vec![
            "direct turn memory guard ended nothing left_mib=800 floor_mib=1024 engine_pid=45 engine_mib=300 total_mib=64000 shmem_mib=30100 anon_mib=2000 worker_mib=40 orphan_total_mib=1500 orphan_pid=500 orphan_program=python3 orphan_mib=1500 holder=shmem folders=/dev/shm:12,/var/lib/agentd/run/direct/tmp:30000,/mnt/workspace/run/repo/.lake\\x20build:unread largest_pid=211 largest_mib=200"
        ]
    );
    let events = notices(&rec);
    assert_eq!(events.len(), 1);
    let m = &events[0]["memoryGuard"];
    assert_eq!(
        (
            m["what"].as_str(),
            m["holder"].as_str(),
            m["shmemMib"].as_u64()
        ),
        (Some("not_ended"), Some("shmem"), Some(30_100))
    );
    assert_eq!(
        m["folders"],
        serde_json::json!([
            {"path": "/dev/shm", "usedMib": 12},
            {"path": TMP, "usedMib": 30000},
            {"path": "/mnt/workspace/run/repo/.lake build", "usedMib": null},
        ])
    );
    let card: Vec<&str> = m["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(
        card[4..8],
        [
            "Shared memory holds the most and ending a process frees none of it, so the harness ended nothing.",
            "The memory-backed folder `/dev/shm` holds 12 MiB.",
            "The memory-backed folder `/var/lib/agentd/run/direct/tmp` holds 30000 MiB.",
            "The memory-backed folder `/mnt/workspace/run/repo/.lake build` holds an unread amount.",
        ]
    );
    for line in &card {
        assert!(line.chars().count() <= LINE_CHARS, "{line}");
    }
    assert_eq!(
        with_note(&activity, "Go on."),
        "Go on.",
        "nothing was ended: the engine is told nothing"
    );
}

#[test]
fn i1356_with_shared_memory_the_holder_and_no_memory_backed_folder_the_notice_says_so() {
    let dir = common::scratch("i1356n");
    let file = dir.join("mountinfo");
    std::fs::write(&file, "847 764 0:50 / / rw - overlay overlay rw\n").unwrap();
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let say = RunSay {
        rec: rec.clone(),
        log: log.clone(),
        secrets: SecretSet::new(vec![]),
        activity: Activity::new(),
        run_id: RUN.to_string(),
        engine: "Cline".to_string(),
    };
    let signals = Arc::new(Mutex::new(Vec::new()));
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Shared),
            procs: Box::new(SMALL),
            signals: Box::new(Recorded(signals.clone())),
        },
        Arc::new(AtomicU32::new(ENGINE)),
        WORKER,
        Box::new(say),
    )
    .outside(Outside {
        marks: Some(Box::new(Reaper::with_root(dir.clone(), WORKER, "t", None))),
        folders: Some(Box::new(Mounts::at(file))),
        watched: watched(),
    });
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(signals.lock().unwrap().is_empty());
    assert!(
        log.lines()[0].contains(" holder=shmem folders=none "),
        "{:?}",
        log.lines()
    );
    let m = &notices(&rec)[0]["memoryGuard"];
    assert_eq!(m["folders"], serde_json::json!([]));
    assert!(
        m["lines"].as_array().unwrap().iter().any(|l| l == "No memory-backed folder holds the TMPDIR of Cline, the work tree or a shared scratch folder."),
        "{m}"
    );
}

#[test]
fn i1356_a_watched_folder_on_a_disk_mounted_inside_a_memory_backed_folder_is_not_named() {
    // A memory-backed /var/lib with the data root on a disk mounted inside it: the engine's TMPDIR and the work tree are on disk,
    // so the memory-backed /var/lib holds none of their files and is not named; /dev/shm still is.
    let table = "1 0 0:1 / / rw - overlay overlay rw
2 1 0:2 / /var/lib rw - tmpfs tmpfs rw
3 2 259:1 / /var/lib/agentd rw - ext4 /dev/nvme0n1 rw
4 1 259:2 / /mnt/workspace rw - ext4 /dev/nvme1n1 rw
5 1 0:3 / /dev/shm rw - tmpfs shm rw
";
    let dir = common::scratch("i1356d");
    let file = dir.join("mountinfo");
    std::fs::write(&file, table).unwrap();
    let mounts = Mounts::at(file).with_usage(Box::new(|_: &Path| Some(MIB)));
    assert_eq!(
        mounts.memory_backed(&watched()),
        vec![(PathBuf::from("/dev/shm"), Some(MIB))]
    );
}

#[test]
fn i1356_with_shared_memory_the_holder_a_command_that_holds_more_than_the_engine_is_ended_and_its_notice_names_the_folders()
 {
    // Ending the command frees its own memory, so it is ended as before issue 1356; the folders that hold the shared memory are named.
    let dir = common::scratch("i1356e");
    let file = dir.join("mountinfo");
    std::fs::write(&file, MOUNTINFO).unwrap();
    let mounts = Mounts::at(file).with_usage(Box::new(|p: &Path| match p.to_str() {
        Some(TMP) => Some(30_000 * MIB),
        Some("/dev/shm") => Some(12 * MIB),
        _ => None,
    }));
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let activity = Activity::new();
    let signals = Arc::new(Mutex::new(Vec::new()));
    let say = RunSay {
        rec: rec.clone(),
        log: log.clone(),
        secrets: SecretSet::new(vec![]),
        activity: activity.clone(),
        run_id: RUN.to_string(),
        engine: "Cline".to_string(),
    };
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Shared),
            procs: Box::new(LARGE),
            signals: Box::new(Recorded(signals.clone())),
        },
        Arc::new(AtomicU32::new(ENGINE)),
        WORKER,
        Box::new(say),
    )
    .outside(Outside {
        marks: Some(Box::new(OwnsAll)),
        folders: Some(Box::new(mounts)),
        watched: watched(),
    });
    assert_eq!(
        g.tick(),
        Tick::Ended,
        "TRIGGER PRESENT: under shared memory the command that holds more than the engine is not ended"
    );
    assert_eq!(
        *signals.lock().unwrap(),
        vec![211],
        "the command alone, never the left chain"
    );
    let events = notices(&rec);
    assert_eq!(events.len(), 1);
    let m = &events[0]["memoryGuard"];
    assert_eq!(m["what"].as_str(), Some("ended"));
    let card: Vec<&str> = m["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    for folder in [
        "The memory-backed folder `/dev/shm` holds 12 MiB.",
        "The memory-backed folder `/var/lib/agentd/run/direct/tmp` holds 30000 MiB.",
        "The memory-backed folder `/mnt/workspace/run/repo/.lake build` holds an unread amount.",
    ] {
        assert!(card.contains(&folder), "{folder} is not in {card:?}");
    }
    assert_eq!(
        m["folders"],
        serde_json::json!([
            {"path": "/dev/shm", "usedMib": 12},
            {"path": TMP, "usedMib": 30000},
            {"path": "/mnt/workspace/run/repo/.lake build", "usedMib": null},
        ])
    );
    assert_eq!(
        card.last().copied(),
        Some(format!("`ham pull {RUN} --snapshot` downloads the latest copy.").as_str())
    );
    for line in &card {
        assert!(line.chars().count() <= LINE_CHARS, "{line}");
    }
    assert!(
        log.lines()[0].starts_with("direct turn memory guard ended n=1 "),
        "{:?}",
        log.lines()
    );
    assert_eq!(
        activity.take_memory_ends(),
        1,
        "the next prompt is owed the note"
    );
}
