//! What the memory guard says (`agentd::direct::memory_words`): the event for the user, the worker's log lines, the
//! sentence for the engine's next prompt, and that the guard shares no lock with the task that saves the copies. Every figure is
//! scripted and every process is made up.
#![allow(clippy::unwrap_used)]

use agentd::acp::Activity;
use agentd::direct::memory_guard::{
    Config, EndFacts, Figures, Guard, HeldFacts, Holder, MemSource, OrphanSeen, Parts, PartsMaker,
    Say, Seen, Tick, Unreadable,
};
use agentd::direct::memory_procs::{Ended, Proc, Scanner, Signals, Table};
use agentd::direct::memory_words::{
    COMMAND_CHARS, ENGINE_NOTE, LINE_CHARS, OFF_NO_THREAD_WHY, OFF_UNREAD, OFF_UNREAD_WHY,
    PROGRAM_CHARS, REASON, RunSay, SESSION_GOES_ON, ended_left_lines, ended_line, ended_lines,
    ended_sentence, left_note, not_ended_line, not_ended_lines, not_ended_seen_line,
    not_ended_seen_lines, not_ended_sentence, off_line, shown_command, shown_program, start,
    start_line, with_note,
};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use agentd::secrets::SecretSet;
use harness_protocol::envelope::{EventType, Payload};
use serde_json::Value;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RUN: &str = "01JMEMORYGUARDRUN0000000000";
/// A value of the run's set of secret values, as a canary: no event and no log line may print it.
const SECRET: &str = "canary-value-the-guard-must-never-print";

struct Rig {
    rec: Arc<EventRecorder>,
    log: Arc<MemoryLog>,
    activity: Arc<Activity>,
    say: RunSay,
}

fn rig() -> Rig {
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let activity = Activity::new();
    let say = RunSay {
        rec: rec.clone(),
        log: log.clone(),
        secrets: SecretSet::new(vec![SECRET.to_string()]),
        activity: activity.clone(),
        run_id: RUN.to_string(),
        engine: "Cline".to_string(),
    };
    Rig {
        rec,
        log,
        activity,
        say,
    }
}

/// The notices of the guard among the recorded events.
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

fn end_facts() -> EndFacts {
    EndFacts {
        left_mib: 812,
        floor_mib: 1_024,
        command: Some(format!(
            "bash -c cargo test --workspace -- --token={SECRET}"
        )),
        held_mib: 3_120,
        engine_mib: 610,
        engine_pid: 45,
        processes: vec![
            (211, Ended::Signalled { pinned: true }),
            (212, Ended::Signalled { pinned: false }),
            (215, Ended::Gone),
            (216, Ended::Changed),
            (217, Ended::Refused),
        ],
        count: 2,
    }
}

// ---- the sentences ----

#[test]
fn b1034_the_sentence_of_an_end_states_each_fact() {
    let s = ended_sentence("Cline", RUN, 812, Some("bash -c cargo test"), 3_120, 2);
    assert_eq!(
        s,
        format!(
            "The harness ended a command of Cline because the session machine was running out of memory, with 812 MiB left. The command starts with `bash -c cargo test`, held 3120 MiB and is end number 2 in this session. The guard changed no file of the work and the copies of the work go on. `ham pull {RUN} --snapshot` downloads the latest copy."
        )
    );
    // A command line that could not be read is not made up.
    let unread = ended_sentence("OpenCode", RUN, 70, None, 5_000, 1);
    assert!(
        unread.starts_with("The harness ended a command of OpenCode because"),
        "{unread}"
    );
    assert!(
        unread.contains(
            "with 70 MiB left. The command held 5000 MiB and is end number 1 in this session."
        ),
        "{unread}"
    );
    assert!(!unread.contains("starts with"), "{unread}");
    for s in [&s, &unread] {
        assert!(s.contains("changed no file of the work"), "{s}");
        assert!(s.contains("the copies of the work go on"), "{s}");
        assert!(
            s.ends_with(&format!(
                "`ham pull {RUN} --snapshot` downloads the latest copy."
            )),
            "{s}"
        );
    }
}

#[test]
fn b1034_the_sentence_of_a_crossing_without_an_end_says_that_this_case_is_not_protected() {
    assert_eq!(
        not_ended_sentence("Cline", RUN, 640),
        format!(
            "The session machine is running out of memory and has 640 MiB left. No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case. `ham pull {RUN} --snapshot` downloads the latest copy."
        )
    );
}

#[test]
fn b1034_no_sentence_of_the_guard_calls_a_run_verified_or_lost() {
    let all = [
        ended_sentence("Cline", RUN, 1, Some("x"), 2, 3),
        not_ended_sentence("Cline", RUN, 1),
        OFF_UNREAD.to_string(),
        ENGINE_NOTE.to_string(),
    ];
    for s in &all {
        let lower = s.to_lowercase();
        for word in [
            "verified",
            "tested",
            "gated",
            "evaluated",
            "lost",
            "failed",
            "killed",
        ] {
            assert!(!lower.contains(word), "{word:?} in {s:?}");
        }
    }
    // The note for the engine is one sentence.
    assert_eq!(ENGINE_NOTE.matches('.').count(), 1);
    assert!(ENGINE_NOTE.ends_with('.') && !ENGINE_NOTE.contains('\n'));
}

#[test]
fn b1034_every_sentence_of_a_notice_fits_one_notice_line_of_the_client() {
    // The largest numbers a session machine can show, the longest engine name, a run id and a command of the most characters.
    let command = "c".repeat(COMMAND_CHARS);
    let mut lines = ended_lines("OpenCode", RUN, 99_999, Some(&command), 999_999, 9_999);
    lines.extend(ended_lines("OpenCode", RUN, 99_999, None, 999_999, 9_999));
    lines.extend(not_ended_lines("OpenCode", RUN, 99_999));
    // Issue 1356: an end under shared memory, with a folder of the most characters shown.
    let folder = std::path::PathBuf::from(format!("/{}", "f".repeat(200)));
    lines.extend(agentd::direct::memory_words::ended_shmem_lines(
        "OpenCode",
        RUN,
        99_999,
        Some(&command),
        999_999,
        9_999,
        &[(folder, Some(999_999 * 1024))],
    ));
    // Issue 1356: the end of a group left to process 1 with the largest numbers and a program as long as a notice shows one: the
    // program of a command line passes the redaction first and is then cut ([`shown_program`]).
    let secrets = SecretSet::new(vec![SECRET.to_string()]);
    let program = shown_program(&format!("/opt/{}{SECRET} serve", "p".repeat(60)), &secrets)
        .expect("a program");
    assert_eq!(program.chars().count(), PROGRAM_CHARS, "{program}");
    let left = ended_left_lines(
        "OpenCode",
        RUN,
        99_999,
        Some(&program),
        u32::MAX,
        999_999,
        9_999,
    );
    lines.extend(left.iter().cloned());
    lines.extend(ended_left_lines(
        "OpenCode",
        RUN,
        99_999,
        None,
        u32::MAX,
        999_999,
        9_999,
    ));
    // The sentence of the next prompt is no notice line: it stays one sentence and names the program as the notice shows it.
    for note in [
        left_note(Some(&program), u32::MAX, 999_999),
        left_note(None, u32::MAX, 999_999),
    ] {
        assert_eq!(note.matches(". ").count(), 0, "one sentence: {note}");
        assert!(note.ends_with('.') && !note.contains('\n'), "{note}");
    }
    assert!(
        left_note(Some(&program), u32::MAX, 999_999)
            .contains(&format!("`{program}` (pid 4294967295, 999999 MiB)"))
    );
    // A program that holds a run's value after its first characters: the value is redacted before the cut, so no part shows.
    let at_the_cut = shown_program(&format!("{}{SECRET}", "q".repeat(20)), &secrets).unwrap();
    assert!(!at_the_cut.contains("canary"), "{at_the_cut}");
    lines.extend([OFF_UNREAD_WHY, OFF_NO_THREAD_WHY, SESSION_GOES_ON].map(str::to_string));
    for line in &lines {
        let n = line.chars().count();
        assert!(n <= LINE_CHARS, "{n} characters: {line}");
        assert!(line.ends_with('.') && !line.contains('\n'), "{line}");
    }
    assert_eq!(LINE_CHARS, 160);
    // The first sentence of an end fits the room an older client leaves a notice it has no wording for: 160 characters less
    // the words in front of it.
    let room = LINE_CHARS - "Notice from the run (memory_guard). ".len();
    assert!(lines[0].chars().count() <= room, "{}", lines[0]);
    // The paragraphs are the lines with one space between them.
    assert_eq!(
        ended_sentence("Cline", RUN, 1, Some("x"), 2, 3),
        ended_lines("Cline", RUN, 1, Some("x"), 2, 3).join(" ")
    );
    assert_eq!(
        not_ended_sentence("Cline", RUN, 1),
        not_ended_lines("Cline", RUN, 1).join(" ")
    );
    assert_eq!(OFF_UNREAD, [OFF_UNREAD_WHY, SESSION_GOES_ON].join(" "));
}

// ---- the first words of the command ----

#[test]
fn b1034_the_first_words_of_the_command_are_redacted_like_a_tool_call_and_cut() {
    let secrets = SecretSet::new(vec![SECRET.to_string()]);
    // A value of the run's secret set, a named secret and a key id (made here, so that no key-shaped text is in the source).
    let key_id = format!("AKIA{}", "ABCDEFGHIJKLMNOP");
    let name = ["pass", "word"].concat();
    let value = "stand-in".repeat(2);
    let raw = format!("deploy --token {SECRET} {name}={value} {key_id} end");
    let shown = shown_command(&raw, &secrets).unwrap();
    assert!(
        !shown.contains(SECRET) && !shown.contains(&value) && !shown.contains(&key_id),
        "{shown}"
    );
    assert_eq!(
        shown,
        format!("deploy --token <redacted> {name}=<redacted> <redacted> end")
    );
    // One line, and at most the first characters.
    let long = format!("make\tall\nthen {}", "word ".repeat(60));
    let shown = shown_command(&long, &secrets).unwrap();
    assert!(shown.starts_with("make all then word"), "{shown}");
    assert!(
        shown.chars().count() <= COMMAND_CHARS,
        "{}",
        shown.chars().count()
    );
    assert!(!shown.contains('\n') && !shown.contains('\t') && !shown.ends_with(' '));
    assert_eq!(COMMAND_CHARS, 60);
    // A secret that the cut would split is redacted before the cut: no part of it is shown.
    let at_the_cut = format!("{} {SECRET}", "a".repeat(55));
    let shown = shown_command(&at_the_cut, &secrets).unwrap();
    assert!(!shown.contains("canary"), "{shown}");
    assert_eq!(shown_command("  \n ", &secrets), None, "nothing to show");
}

// ---- the log lines ----

#[test]
fn b1034_the_log_lines_carry_the_facts_and_the_process_ids() {
    assert_eq!(
        start_line(Some(&Config::default())),
        "direct turn memory guard on floor_mib=1024 interval_ms=100"
    );
    let own = Config {
        floor_mib: 512,
        interval: Duration::from_millis(250),
    };
    assert_eq!(
        start_line(Some(&own)),
        "direct turn memory guard on floor_mib=512 interval_ms=250"
    );
    assert_eq!(start_line(None), "direct turn memory guard off by=setting");
    assert_eq!(
        ended_line(&end_facts(), Some("bash -c cargo test")),
        "direct turn memory guard ended n=2 left_mib=812 floor_mib=1024 held_mib=3120 engine_pid=45 engine_mib=610 pids=211:pidfd,212:kill,215:gone,216:changed,217:refused command=bash -c cargo test"
    );
    // A command that could not be read, and one whose text would break a line.
    assert!(ended_line(&end_facts(), None).ends_with(" command=unread"));
    let odd = ended_line(&end_facts(), Some("caf\u{e9} \\ x"));
    assert!(odd.ends_with(" command=caf\\u{e9} \\\\ x"), "{odd}");
    assert_eq!(
        not_ended_line(&HeldFacts {
            left_mib: 640,
            floor_mib: 1_024,
            engine_pid: 45,
            engine_mib: Some(5_200),
            largest: Some((211, 300)),
        }),
        "direct turn memory guard ended nothing left_mib=640 floor_mib=1024 engine_pid=45 engine_mib=5200 largest_pid=211 largest_mib=300"
    );
    assert_eq!(
        not_ended_line(&HeldFacts {
            left_mib: 640,
            floor_mib: 1_024,
            engine_pid: 0,
            engine_mib: None,
            largest: None,
        }),
        "direct turn memory guard ended nothing left_mib=640 floor_mib=1024 engine_pid=0 engine_mib=unread largest_pid=none largest_mib=none"
    );
    assert_eq!(
        off_line(&Unreadable::NoFigure.to_string()),
        "direct turn memory guard off for this session: the file has no MemAvailable line in kB"
    );
}

// ---- what a run is told ----

#[test]
fn b1034_an_end_is_one_event_one_log_line_and_one_note_for_the_engine() {
    let mut r = rig();
    r.say.ended(&end_facts());
    let events = notices(&r.rec);
    assert_eq!(events.len(), 1, "{events:?}");
    let e = &events[0];
    let shown = "bash -c cargo test --workspace -- --token=<redacted>";
    assert_eq!(
        e["detail"],
        ended_sentence("Cline", RUN, 812, Some(shown), 3_120, 2)
    );
    assert!(
        !e.to_string().contains(SECRET),
        "the secret of the command line is in the event"
    );
    assert_eq!(
        e["memoryGuard"],
        serde_json::json!({"what": "ended", "leftMib": 812, "floorMib": 1024, "heldMib": 3120, "count": 2,
            "lines": ended_lines("Cline", RUN, 812, Some(shown), 3_120, 2)})
    );
    assert_eq!(
        (e["turn"].as_u64(), e["outageMinutes"].is_null()),
        (Some(1), true)
    );
    let lines = r.log.lines();
    assert_eq!(lines, vec![ended_line(&end_facts(), Some(shown))]);
    assert!(lines[0].contains("pids=211:pidfd,212:kill,215:gone,216:changed,217:refused"));
    assert!(!lines[0].contains(SECRET));
    assert_eq!(
        r.activity.take_memory_ends(),
        1,
        "the next prompt is owed the note"
    );
}

#[test]
fn b1034_a_crossing_without_an_end_and_an_unreadable_figure_are_each_one_event_and_one_log_line() {
    let mut r = rig();
    let held = HeldFacts {
        left_mib: 640,
        floor_mib: 1_024,
        engine_pid: 45,
        engine_mib: Some(5_200),
        largest: Some((211, 300)),
    };
    // The product says a crossing through `not_ended_seen` (`Guard::tick`); what the look saw outside the engine's tree is the
    // member's new keys (issue 1356).
    let seen = Seen {
        figures: Figures {
            total_kb: Some(8_000 * 1024),
            shmem_kb: Some(100 * 1024),
            anon_kb: Some(6_000 * 1024),
        },
        worker_kb: Some(40 * 1024),
        orphans: Some(OrphanSeen {
            total_kb: 0,
            largest: None,
        }),
        holder: Holder::Engine,
        folders: Vec::new(),
    };
    r.say.not_ended_seen(&held, &seen);
    let events = notices(&r.rec);
    assert_eq!(events.len(), 1);
    let lines = not_ended_seen_lines("Cline", RUN, &held, &seen);
    assert_eq!(events[0]["detail"], lines.join(" "));
    assert_eq!(
        events[0]["memoryGuard"],
        serde_json::json!({"what": "not_ended", "leftMib": 640, "floorMib": 1024,
            "enginePid": 45, "engineMib": 5200, "largestPid": 211, "largestMib": 300,
            "totalMib": 8000, "shmemMib": 100, "anonMib": 6000, "workerMib": 40,
            "orphanTotalMib": 0, "orphanPid": null, "orphanProgram": null, "orphanMib": null,
            "holder": "engine", "folders": [],
            "lines": lines})
    );
    // The first and the last of its sentences are those of a crossing without what the look saw.
    let old = not_ended_lines("Cline", RUN, 640);
    assert_eq!(lines.first(), old.first());
    assert_eq!(lines.last(), old.last());
    assert_eq!(r.log.lines(), vec![not_ended_seen_line(&held, &seen)]);
    assert!(r.log.lines()[0].starts_with("direct turn memory guard ended nothing left_mib=640 floor_mib=1024 engine_pid=45 engine_mib=5200 "));
    assert_eq!(
        r.activity.take_memory_ends(),
        0,
        "nothing was ended: the engine is told nothing"
    );
    // `not_ended`, which the guard no longer calls, says the same through `not_ended_seen` with nothing read outside the tree.
    let mut r = rig();
    r.say.not_ended(&held);
    let unread = Seen::unread();
    assert_eq!(
        notices(&r.rec)[0]["memoryGuard"]["lines"],
        serde_json::json!(not_ended_seen_lines("Cline", RUN, &held, &unread))
    );
    assert_eq!(r.log.lines(), vec![not_ended_seen_line(&held, &unread)]);

    let mut r = rig();
    r.say
        .off(&Unreadable::File("permission denied".to_string()));
    let events = notices(&r.rec);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["detail"], OFF_UNREAD);
    assert_eq!(
        events[0]["memoryGuard"],
        serde_json::json!({"what": "off", "lines": [OFF_UNREAD_WHY, SESSION_GOES_ON]})
    );
    assert_eq!(
        r.log.lines(),
        vec![
            "direct turn memory guard off for this session: the file could not be read (permission denied)"
        ]
    );
    assert!(OFF_UNREAD.contains("The session goes on."));
}

// ---- the sentence for the engine ----

#[test]
fn b1034_the_next_prompt_after_an_end_carries_the_note_once_for_any_number_of_ends() {
    let activity = Activity::new();
    let prompt = "Run the tests again.";
    assert!(matches!(with_note(&activity, prompt), std::borrow::Cow::Borrowed(p) if p == prompt));
    for _ in 0..3 {
        activity.note_memory_end();
    }
    assert_eq!(
        with_note(&activity, prompt),
        format!("{prompt}\n\n{ENGINE_NOTE}")
    );
    assert_eq!(
        with_note(&activity, prompt),
        prompt,
        "the note was taken: the prompt after it is as it was"
    );
    assert!(ENGINE_NOTE.contains("ended a command") && ENGINE_NOTE.contains("again"));
}

// ---- the start of a session's guard ----

struct Plenty;

impl MemSource for Plenty {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(64 * 1024 * 1024)
    }
}

struct NoProcs;

impl Scanner for NoProcs {
    fn scan(&self, _engine: u32) -> Option<Table> {
        Some(Table::new())
    }
    fn same(&self, _pid: u32, _start: u64) -> Option<bool> {
        None
    }
    fn command(&self, _pid: u32) -> Option<String> {
        None
    }
}

struct NoSignals;

impl Signals for NoSignals {
    fn end(&mut self, _pid: u32, _same: &dyn Fn() -> Option<bool>) -> Ended {
        Ended::Gone
    }
}

struct Calm;

impl PartsMaker for Calm {
    fn make(&self) -> Result<Parts, Unreadable> {
        Ok(Parts {
            mem: Box::new(Plenty),
            procs: Box::new(NoProcs),
            signals: Box::new(NoSignals),
        })
    }
}

struct Unread;

impl PartsMaker for Unread {
    fn make(&self) -> Result<Parts, Unreadable> {
        Err(Unreadable::File("not found".to_string()))
    }
}

#[test]
fn b1034_the_start_of_a_session_writes_the_state_of_the_guard() {
    // On: one line with the floor and the interval, and a thread that runs.
    let r = rig();
    let calm: Arc<dyn PartsMaker> = Arc::new(Calm);
    let running = start(
        Some(Config::default()),
        Some(&calm),
        Arc::new(AtomicU32::new(0)),
        r.say.clone(),
    )
    .unwrap();
    running.stop();
    assert_eq!(
        r.log.lines(),
        vec!["direct turn memory guard on floor_mib=1024 interval_ms=100"]
    );
    assert!(
        notices(&r.rec).is_empty(),
        "a calm guard says nothing to the run"
    );

    // Switched off by the run: one line, no thread, no event.
    let r = rig();
    assert!(
        start(
            None,
            Some(&calm),
            Arc::new(AtomicU32::new(0)),
            r.say.clone()
        )
        .is_none()
    );
    assert_eq!(
        r.log.lines(),
        vec!["direct turn memory guard off by=setting"]
    );
    assert!(notices(&r.rec).is_empty());

    // The figure cannot be read: one line and one event, no thread, and the caller goes on.
    let r = rig();
    let unread: Arc<dyn PartsMaker> = Arc::new(Unread);
    assert!(
        start(
            Some(Config::default()),
            Some(&unread),
            Arc::new(AtomicU32::new(0)),
            r.say.clone()
        )
        .is_none()
    );
    assert_eq!(
        r.log.lines(),
        vec![
            "direct turn memory guard off for this session: the file could not be read (not found)"
        ]
    );
    let events = notices(&r.rec);
    assert_eq!(
        (events.len(), events[0]["detail"].as_str()),
        (1, Some(OFF_UNREAD))
    );
}

// ---- what it costs: no lock of the task that saves the copies ----

/// A look that stands still inside the process table until the test lets it go.
struct Held {
    entered: Mutex<Sender<()>>,
    go_on: Mutex<Receiver<()>>,
}

impl Scanner for Held {
    fn scan(&self, engine: u32) -> Option<Table> {
        self.entered.lock().unwrap().send(()).unwrap();
        self.go_on.lock().unwrap().recv().unwrap();
        let p = |pid: u32, ppid: u32, mib: u64| Proc {
            pid,
            ppid,
            start: 7,
            state: 'S',
            kernel: false,
            users: Some((901, 901)),
            rss_kb: Some(mib * 1024),
        };
        Some(
            [
                p(1, 0, 1),
                p(8, 1, 1),
                p(engine, 8, 100),
                p(211, engine, 900),
            ]
            .into_iter()
            .map(|p| (p.pid, p))
            .collect(),
        )
    }
    fn same(&self, _pid: u32, _start: u64) -> Option<bool> {
        Some(true)
    }
    fn command(&self, _pid: u32) -> Option<String> {
        Some("cargo build".to_string())
    }
}

struct Sent;

impl Signals for Sent {
    fn end(&mut self, _pid: u32, same: &dyn Fn() -> Option<bool>) -> Ended {
        match same() {
            Some(true) => Ended::Signalled { pinned: true },
            _ => Ended::Gone,
        }
    }
}

struct Low;

impl MemSource for Low {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(500 * 1024)
    }
}

#[test]
fn b1034_a_copy_that_is_saved_beside_a_look_of_the_guard_ends_in_its_own_time() {
    let r = rig();
    let (entered_tx, entered) = channel();
    let (go_on, go_on_rx) = channel();
    let mut guard = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(Held {
                entered: Mutex::new(entered_tx),
                go_on: Mutex::new(go_on_rx),
            }),
            signals: Box::new(Sent),
        },
        Arc::new(AtomicU32::new(45)),
        8,
        Box::new(r.say.clone()),
    );
    let looking = std::thread::spawn(move || guard.tick());
    entered.recv_timeout(Duration::from_secs(60)).unwrap();
    // The guard is inside its look. What the task that saves the copies shares with it is the run's events, the log, the set of
    // secrets and the session's activity: each of them answers while the look stands still.
    for n in 0..50 {
        r.rec.record(
            EventType::TurnProgress,
            serde_json::json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": format!("copy {n}")}),
        );
        r.log.lines();
        r.say.secrets.redact("a line of a copy");
        r.activity.cancel_sent();
        r.activity.take_memory_ends();
    }
    assert_eq!(
        r.rec.drain().len(),
        50,
        "the events of the copies were taken while the guard looked"
    );
    assert!(
        !looking.is_finished(),
        "the look still stands: the copy did not wait for it"
    );
    go_on.send(()).unwrap();
    assert_eq!(looking.join().unwrap(), Tick::Ended);
    assert_eq!(notices(&r.rec).len(), 1, "then the guard says its end");
}
