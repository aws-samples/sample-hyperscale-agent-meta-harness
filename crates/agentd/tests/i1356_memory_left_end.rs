//! Issue 1356 (b): the memory guard ends a group of processes that earlier commands left to process 1 when it holds the most and
//! carries the marks of this run's reap, the way the reap at a session's end stops such chains; it never ends the engine, the
//! worker, process 1, a process of another user, one without the run's marks, one that runs the worker's own program or one the
//! reap protects. The `/proc` is planted and the figures are scripted: no process is started and no signal reaches the kernel.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::Activity;
use agentd::direct::memory_guard::{
    Config, Figures, Guard, LeftFacts, MemSource, Outside, Parts, Tick, Unreadable,
};
use agentd::direct::memory_procs::{Ended, ProcFs, Signals};
use agentd::direct::memory_words::{
    ENGINE_NOTE, LINE_CHARS, REASON, RunSay, left_note, outside_of, with_note,
};
use agentd::direct::messages::reap::{Reaper, TAG_ENV};
use agentd::engine::LaunchSpec;
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use agentd::secrets::SecretSet;
use harness_protocol::envelope::{EventType, Payload};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};

const RUN: &str = "01JI1356LEFTEND0000000000";
const TAG: &str = "run-i1356";
const WORKER: u32 = 8;
const ENGINE: u32 = 45;
const COMMAND: u32 = 211;
const MIB: u64 = 1024;

/// One planted process: its folder holds `stat`, `status`, `environ` and `cmdline`.
struct P<'a> {
    pid: u32,
    ppid: u32,
    uid: u32,
    mib: u64,
    tagged: bool,
    cmdline: &'a str,
}

fn plant(root: &Path, p: &P<'_>) {
    let d = root.join(p.pid.to_string());
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("stat"),
        format!(
            "{} (made up) S {} {} {} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0 0\n",
            p.pid,
            p.ppid,
            p.pid,
            p.pid,
            1000 + p.pid
        ),
    )
    .unwrap();
    std::fs::write(
        d.join("status"),
        format!(
            "Name:\tmade up\nUid:\t{u}\t{u}\t{u}\t{u}\nVmRSS:\t{:>8} kB\n",
            p.mib * MIB,
            u = p.uid
        ),
    )
    .unwrap();
    let env = if p.tagged {
        format!("PATH=/usr/bin\0{TAG_ENV}={TAG}\0")
    } else {
        "PATH=/usr/bin\0".to_string()
    };
    std::fs::write(d.join("environ"), env).unwrap();
    std::fs::write(d.join("cmdline"), p.cmdline.replace(' ', "\0") + "\0").unwrap();
}

/// The machine of the issue in small: the engine and its command hold little, a chain an earlier command left to process 1 holds
/// the most. `left` says how the chain is planted: its user, whether it carries the run's tag, and its size.
fn machine(left_uid: u32, left_tagged: bool, left_mib: u64) -> PathBuf {
    let root = common::scratch("i1356l");
    let mut all = vec![
        P {
            pid: 1,
            ppid: 0,
            uid: 901,
            mib: 4,
            tagged: false,
            cmdline: "agentd first",
        },
        P {
            pid: WORKER,
            ppid: 1,
            uid: 901,
            mib: 40,
            tagged: false,
            cmdline: "agentd serve",
        },
        P {
            pid: ENGINE,
            ppid: WORKER,
            uid: 901,
            mib: 300,
            tagged: true,
            cmdline: "cline --acp",
        },
        P {
            pid: COMMAND,
            ppid: ENGINE,
            uid: 901,
            mib: 200,
            tagged: true,
            cmdline: "bash -c lake build",
        },
    ];
    all.extend([
        P {
            pid: 500,
            ppid: 1,
            uid: left_uid,
            mib: 2,
            tagged: left_tagged,
            cmdline: "/bin/bash -c timeout 900 lean big.lean",
        },
        P {
            pid: 501,
            ppid: 500,
            uid: left_uid,
            mib: 1,
            tagged: left_tagged,
            cmdline: "timeout 900 lean big.lean",
        },
        P {
            pid: 502,
            ppid: 501,
            uid: left_uid,
            mib: left_mib,
            tagged: left_tagged,
            cmdline: "/usr/bin/lean big.lean",
        },
    ]);
    for p in &all {
        plant(&root, p);
    }
    root
}

struct Low;

impl MemSource for Low {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(700 * MIB)
    }
    fn figures(&mut self) -> Figures {
        Figures {
            total_kb: Some(64_000 * MIB),
            shmem_kb: Some(100 * MIB),
            anon_kb: Some(62_000 * MIB),
        }
    }
}

/// The signals of a test: each pid is recorded, and a process that is still the one of the look counts as signalled.
struct Recorded(Arc<Mutex<Vec<u32>>>);

impl Signals for Recorded {
    fn end(&mut self, pid: u32, same: &dyn Fn() -> Option<bool>) -> Ended {
        self.0.lock().unwrap().push(pid);
        match same() {
            Some(true) => Ended::Signalled { pinned: true },
            Some(false) => Ended::Changed,
            None => Ended::Gone,
        }
    }
}

struct Rig {
    rec: Arc<EventRecorder>,
    log: Arc<MemoryLog>,
    activity: Arc<Activity>,
    signals: Arc<Mutex<Vec<u32>>>,
}

fn guard(root: &Path, reaper: Option<Reaper>) -> (Guard, Rig) {
    guard_with(root, reaper, SecretSet::new(vec![]))
}

/// [`guard`] whose sayer knows the run's secret values `secrets`.
fn guard_with(root: &Path, reaper: Option<Reaper>, secrets: SecretSet) -> (Guard, Rig) {
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let activity = Activity::new();
    let signals = Arc::new(Mutex::new(Vec::new()));
    let say = RunSay {
        rec: rec.clone(),
        log: log.clone(),
        secrets,
        activity: activity.clone(),
        run_id: RUN.to_string(),
        engine: "Cline".to_string(),
    };
    let g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(ProcFs::at(root.to_path_buf()).with_worker(WORKER)),
            signals: Box::new(Recorded(signals.clone())),
        },
        Arc::new(AtomicU32::new(ENGINE)),
        WORKER,
        Box::new(say),
    )
    .outside(Outside {
        marks: reaper.map(|r| Box::new(r) as Box<dyn agentd::direct::memory_guard::Marks>),
        folders: None,
        watched: Vec::new(),
    });
    (
        g,
        Rig {
            rec,
            log,
            activity,
            signals,
        },
    )
}

fn reaper(root: &Path) -> Reaper {
    Reaper::with_root(root.to_path_buf(), WORKER, TAG, None)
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
fn i1356_a_left_chain_of_the_run_that_holds_the_most_is_ended_and_named_and_the_rest_lives() {
    let root = machine(901, true, 61_000);
    let (mut g, r) = guard(&root, Some(reaper(&root)));
    assert_eq!(g.tick(), Tick::Ended);
    // Every member of the chain was signalled, the head first, then the largest holder; nothing else.
    assert_eq!(*r.signals.lock().unwrap(), vec![500, 502, 501]);
    for alive in [1, WORKER, ENGINE, COMMAND] {
        assert!(
            !r.signals.lock().unwrap().contains(&alive),
            "{alive} was signalled"
        );
    }
    assert_eq!(g.ends(), 1);
    let lines = r.log.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0],
        "direct turn memory guard ended left n=1 left_mib=700 floor_mib=1024 held_mib=61003 pid=500 engine_pid=45 engine_mib=300 total_mib=64000 shmem_mib=100 anon_mib=62000 worker_mib=40 orphan_total_mib=61003 orphan_pid=500 orphan_program=bash orphan_mib=61003 holder=left folders=none pids=500:pidfd,502:pidfd,501:pidfd program=bash"
    );
    let events = notices(&r.rec);
    assert_eq!(events.len(), 1, "{events:?}");
    let m = &events[0]["memoryGuard"];
    assert_eq!(
        (
            m["what"].as_str(),
            m["pid"].as_u64(),
            m["program"].as_str(),
            m["heldMib"].as_u64(),
            m["count"].as_u64()
        ),
        (
            Some("ended_left"),
            Some(500),
            Some("bash"),
            Some(61_003),
            Some(1)
        )
    );
    assert_eq!(
        (
            m["engineMib"].as_u64(),
            m["workerMib"].as_u64(),
            m["holder"].as_str()
        ),
        (Some(300), Some(40), Some("left"))
    );
    let card: Vec<&str> = m["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(
        card,
        vec![
            "The harness ended a process that an earlier command left to process 1 because the session machine was running out of memory, with 700 MiB left.",
            "It was `bash` (pid 500), held 61003 MiB with what ran below it and is end number 1 in this session.",
            "Cline is told so in its next prompt and can start it again if the work still needs it.",
            "The guard changed no file of the work and the copies of the work go on.",
            &format!("`ham pull {RUN} --snapshot` downloads the latest copy."),
        ]
    );
    for line in &card {
        assert!(line.chars().count() <= LINE_CHARS, "{line}");
    }
    // The next prompt names what was ended, in one sentence; the note of an ended command is not added for it.
    let prompt = with_note(&r.activity, "Go on.");
    assert_eq!(
        prompt,
        format!("Go on.\n\n{}", left_note(Some("bash"), 500, 61_003))
    );
    assert!(!prompt.contains(ENGINE_NOTE));
    assert_eq!(
        left_note(Some("bash"), 500, 61_003),
        "The harness ended `bash` (pid 500, 61003 MiB), a process an earlier command of this session left running, because the session machine was running out of memory; start it again if the work still needs it."
    );
    assert_eq!(
        left_note(Some("x"), 1, 2).matches(". ").count(),
        0,
        "one sentence"
    );
    assert_eq!(with_note(&r.activity, "Next."), "Next.", "taken once");
    // While a signalled process is still there the guard waits; no count ends the run.
    assert_eq!(g.tick(), Tick::Waiting);
}

#[test]
fn i1356_a_left_chain_without_the_runs_marks_or_of_another_user_is_never_ended() {
    for (uid, tagged, why) in [
        (901, false, "no mark of the run"),
        (2000, true, "another user"),
        (2000, false, "another user, no mark"),
    ] {
        let root = machine(uid, tagged, 61_000);
        let (mut g, r) = guard(&root, Some(reaper(&root)));
        assert_eq!(g.tick(), Tick::NotEnded { said: true }, "{why}");
        assert!(
            r.signals.lock().unwrap().is_empty(),
            "{why}: {:?}",
            r.signals.lock().unwrap()
        );
        let line = &r.log.lines()[0];
        assert!(
            line.starts_with("direct turn memory guard ended nothing "),
            "{why}: {line}"
        );
        let m = &notices(&r.rec)[0]["memoryGuard"];
        assert_eq!(m["what"], "not_ended", "{why}");
        if uid == 901 {
            assert_eq!(
                (m["holder"].as_str(), m["orphanPid"].as_u64()),
                (Some("left"), Some(500)),
                "{why}"
            );
            let card: Vec<&str> = m["lines"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l.as_str().unwrap())
                .collect();
            assert!(card.contains(&"That left process holds the most but carries no mark of this run, so the harness ended nothing."), "{card:?}");
        } else {
            assert_eq!(
                m["orphanTotalMib"], 0,
                "{why}: another user's processes are not counted"
            );
        }
        assert_eq!(r.activity.take_left_ends(), Vec::<String>::new());
    }
    // A guard given no marks at all ends nothing outside the engine's tree.
    let root = machine(901, true, 61_000);
    let (mut g, r) = guard(&root, None);
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(r.signals.lock().unwrap().is_empty());
}

#[test]
fn i1356_a_left_chain_the_reap_protects_or_that_runs_the_workers_program_is_never_ended() {
    // The chain is the container runtime the reap protects: it and everything below it are out of the family.
    let root = machine(901, true, 61_000);
    let r0 = reaper(&root);
    assert!(r0.protect_pid(500));
    let (mut g, r) = guard(&root, Some(r0));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(
        r.signals.lock().unwrap().is_empty(),
        "{:?}",
        r.signals.lock().unwrap()
    );

    // The chain's head runs the worker's own program (the engine's credentials program), by the file itself.
    let root = machine(901, true, 61_000);
    let program = root.join("agentd-program");
    std::fs::write(&program, b"the worker").unwrap();
    std::fs::create_dir_all(root.join("self")).unwrap();
    std::os::unix::fs::symlink(&program, root.join("self").join("exe")).unwrap();
    std::os::unix::fs::symlink(&program, root.join("500").join("exe")).unwrap();
    let (mut g, r) = guard(&root, Some(reaper(&root)));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(
        r.signals.lock().unwrap().is_empty(),
        "{:?}",
        r.signals.lock().unwrap()
    );
}

#[test]
fn i1356_a_left_group_smaller_than_the_engine_is_not_ended() {
    let root = machine(901, true, 100);
    let (mut g, r) = guard(&root, Some(reaper(&root)));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(r.signals.lock().unwrap().is_empty());
    let m = &notices(&r.rec)[0]["memoryGuard"];
    assert_eq!(
        (m["holder"].as_str(), m["orphanMib"].as_u64()),
        (Some("engine"), Some(103))
    );
}

#[test]
fn i1356_a_command_below_the_engine_that_holds_the_most_is_still_ended_as_before() {
    let root = machine(901, true, 400);
    // The command grows past the engine and the left chain.
    plant(
        &root,
        &P {
            pid: COMMAND,
            ppid: ENGINE,
            uid: 901,
            mib: 5_000,
            tagged: true,
            cmdline: "bash -c lake build",
        },
    );
    let (mut g, r) = guard(&root, Some(reaper(&root)));
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(*r.signals.lock().unwrap(), vec![COMMAND]);
    assert!(
        r.log.lines()[0].starts_with(
            "direct turn memory guard ended n=1 left_mib=700 floor_mib=1024 held_mib=5000 "
        ),
        "{:?}",
        r.log.lines()
    );
    assert_eq!(
        with_note(&r.activity, "Go on."),
        format!("Go on.\n\n{ENGINE_NOTE}")
    );
}

#[test]
fn i1356_the_guard_of_a_launch_takes_the_runs_tag_user_and_folders_from_the_launch() {
    let mut env = std::collections::BTreeMap::new();
    env.insert(
        "TMPDIR".to_string(),
        "/var/lib/agentd/run/direct/tmp".to_string(),
    );
    let spec = |env: std::collections::BTreeMap<String, String>| LaunchSpec {
        argv: vec!["cline".to_string()],
        env,
        cwd: PathBuf::from("/mnt/workspace/run/repo"),
        path: Vec::new(),
        stderr_log: PathBuf::from("/dev/null"),
        run_as: None,
        sandbox: None,
    };
    // Without the run's tag there are no marks: the guard ends nothing outside the engine's tree.
    let o = outside_of(&spec(env.clone()), "cline", &[]);
    assert!(o.marks.is_none());
    assert!(o.folders.is_some());
    assert_eq!(
        o.watched,
        [
            "/var/lib/agentd/run/direct/tmp",
            "/mnt/workspace/run/repo",
            "/tmp",
            "/var/tmp",
            "/dev/shm"
        ]
        .map(PathBuf::from)
    );
    env.insert(TAG_ENV.to_string(), TAG.to_string());
    assert!(outside_of(&spec(env), "cline", &[]).marks.is_some());
}

#[test]
fn i1356_a_left_chain_with_one_member_outside_the_runs_family_is_never_ended() {
    // The head and its child carry the run's tag; the largest member scrubbed its environment and, outside a sandbox and with the
    // engine sharing the worker's user, carries no mark the reap reads: the chain holds a process that is not the run's.
    let root = machine(901, true, 61_000);
    plant(
        &root,
        &P {
            pid: 502,
            ppid: 501,
            uid: 901,
            mib: 61_000,
            tagged: false,
            cmdline: "/usr/bin/lean big.lean",
        },
    );
    let (mut g, r) = guard(&root, Some(reaper(&root)));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(
        r.signals.lock().unwrap().is_empty(),
        "{:?}",
        r.signals.lock().unwrap()
    );
    assert_eq!(notices(&r.rec)[0]["memoryGuard"]["holder"], "left");
}

#[test]
fn i1356_a_left_chain_is_never_ended_at_a_look_that_could_not_read_the_engine() {
    // The engine's memory is unread at this look (its `status` holds no `VmRSS` line, as when the engine's server is not named):
    // the look names no engine figure, so no left chain can be the holder, whatever it holds.
    let root = machine(901, true, 61_000);
    std::fs::write(
        root.join(ENGINE.to_string()).join("status"),
        "Name:\tmade up\nUid:\t901\t901\t901\t901\n",
    )
    .unwrap();
    let (mut g, r) = guard(&root, Some(reaper(&root)));
    assert_eq!(
        g.tick(),
        Tick::NotEnded { said: true },
        "TRIGGER PRESENT: a left chain was ended at a look that read no engine figure"
    );
    assert!(
        r.signals.lock().unwrap().is_empty(),
        "{:?}",
        r.signals.lock().unwrap()
    );
    let m = &notices(&r.rec)[0]["memoryGuard"];
    assert_eq!(m["what"], "not_ended");
    assert!(m["engineMib"].is_null(), "{m}");
    // Issue 1356: the holder is the one the look's own figures give; only the end of the left chain waits for the engine's figure.
    assert_eq!(m["holder"], "left", "{m}");
    assert_eq!(r.activity.take_left_ends(), Vec::<String>::new());
}

/// Issue 1356: at a look that could not read the engine's memory, a left chain that holds the most is named as the holder, nothing is
/// ended, and the card says why in a conclusion of its own: the engine's memory could not be read, so the harness ended nothing.
#[test]
fn i1356_an_unread_engine_names_the_left_holder_ends_nothing_and_says_why() {
    let root = machine(901, true, 61_000);
    std::fs::write(
        root.join(ENGINE.to_string()).join("status"),
        "Name:\tmade up\nUid:\t901\t901\t901\t901\n",
    )
    .unwrap();
    let (mut g, r) = guard(&root, Some(reaper(&root)));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(r.signals.lock().unwrap().is_empty());
    let n = &notices(&r.rec)[0];
    let m = &n["memoryGuard"];
    assert_eq!(
        m["holder"], "left",
        "TRIGGER PRESENT: the look's figures name the left chain, the holder names another: {m}"
    );
    let lines: Vec<&str> = m["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            "The session machine is running out of memory and has 700 MiB left.",
            "Of 64000 MiB, Cline holds an unread amount, its commands nothing and the worker 40 MiB.",
            "Processes that earlier commands left to process 1 hold 61003 MiB; the largest is `bash` (pid 500) with 61003 MiB.",
            "Shared memory (Shmem) holds 100 MiB and process memory (AnonPages) 62000 MiB.",
            MEMORY_UNREAD_LEFT_HELD,
            &format!("`ham pull {RUN} --snapshot` downloads the latest copy."),
        ],
        "{m}"
    );
    for line in &lines {
        assert!(line.chars().count() <= LINE_CHARS, "{line}");
    }
}

const MEMORY_UNREAD_LEFT_HELD: &str = "Processes that earlier commands left to process 1 hold the most, but the memory of Cline could not be read at this look, so the harness ended nothing.";

#[test]
fn i1356_the_program_of_a_left_chain_is_redacted_in_every_sentence_member_and_log_field() {
    // A value of the run's secret set in the program's own name, built from parts at run time.
    let secret = format!("{}-{}", "canary", "leftprog42");
    let plant_head = |root: &Path| {
        plant(
            root,
            &P {
                pid: 500,
                ppid: 1,
                uid: 901,
                mib: 2,
                tagged: true,
                cmdline: &format!("/opt/tools/run-{secret} serve"),
            },
        );
    };
    let leaks = |r: &Rig, what: &str| {
        let events = notices(&r.rec);
        assert!(!events.is_empty(), "{what}: no notice");
        for e in &events {
            let text = e.to_string();
            assert!(
                !text.contains(&secret),
                "TRIGGER PRESENT: {what}: the notice shows the program unredacted: {text}"
            );
            let m = &e["memoryGuard"];
            assert_eq!(m["orphanProgram"], "run-<redacted>", "{what}: {m}");
        }
        for line in r.log.lines() {
            assert!(
                !line.contains(&secret),
                "TRIGGER PRESENT: {what}: the log shows the program unredacted: {line}"
            );
            assert!(
                line.contains("orphan_program=run-<redacted>"),
                "{what}: {line}"
            );
        }
        for note in r.activity.take_left_ends() {
            assert!(!note.contains(&secret), "{what}: {note}");
        }
    };
    // No marks: nothing is ended, and the card, the member and the log line name the program.
    let root = machine(901, true, 61_000);
    plant_head(&root);
    let (mut g, r) = guard_with(&root, None, SecretSet::new(vec![secret.clone()]));
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    leaks(&r, "a crossing with nothing ended");
    // The run's marks: the chain is ended, and its sentences, member, log line and the next prompt name the program.
    let root = machine(901, true, 61_000);
    plant_head(&root);
    let (mut g, r) = guard_with(
        &root,
        Some(reaper(&root)),
        SecretSet::new(vec![secret.clone()]),
    );
    assert_eq!(g.tick(), Tick::Ended);
    let prompt = with_note(&r.activity, "Go on.");
    assert!(!prompt.contains(&secret), "{prompt}");
    assert!(prompt.contains("`run-<redacted>` (pid 500"), "{prompt}");
    leaks(&r, "an end of a left chain");
}

#[test]
fn i1356_the_next_prompt_names_each_ended_left_process_once() {
    // Three ends of left groups before the next prompt, two of them the same program and pid (a chain that came back under the same
    // pid between two reads is still one process to name): the prompt names each program and pid once, with the MiB of its newest
    // end, in the order of their first ends, one sentence each.
    let activity = Activity::new();
    let say = RunSay {
        rec: EventRecorder::new(RUN, "direct"),
        log: MemoryLog::new(),
        secrets: SecretSet::new(vec![]),
        activity: activity.clone(),
        run_id: RUN.to_string(),
        engine: "Cline".to_string(),
    };
    let mut say: Box<dyn agentd::direct::memory_guard::Say> = Box::new(say);
    let facts = |pid: u32, program: &str, held_mib: u64, count: u32| LeftFacts {
        left_mib: 700,
        floor_mib: 1_024,
        pid,
        program: Some(program.to_string()),
        held_mib,
        engine_pid: ENGINE,
        engine_mib: Some(300),
        processes: vec![(pid, Ended::Signalled { pinned: true })],
        count,
        seen: agentd::direct::memory_guard::Seen::unread(),
    };
    say.ended_left(&facts(500, "bash", 61_003, 1));
    say.ended_left(&facts(600, "lean", 2_000, 2));
    say.ended_left(&facts(500, "bash", 60_500, 3));
    let prompt = with_note(&activity, "Go on.");
    assert_eq!(
        prompt,
        format!(
            "Go on.\n\n{} {}",
            left_note(Some("bash"), 500, 60_500),
            left_note(Some("lean"), 600, 2_000)
        ),
        "TRIGGER PRESENT: the next prompt names a left process once per end"
    );
    assert_eq!(with_note(&activity, "Next."), "Next.", "taken once");
}
