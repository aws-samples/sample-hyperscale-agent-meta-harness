//! What the memory guard says: the event for the user, the worker's log line
//! and the sentence for the engine's next prompt.
//!
//! - **The event** is a `turn.progress` event of kind `notify` with the reason [`REASON`], written at once: its `detail` is the
//!   worker's sentences as one paragraph, and its `memoryGuard` member holds the same sentences one by one (`lines`) and the
//!   numbers (`what`: `ended`, `ended_left`, `not_ended` or `off`). A client shows one notice line of at most 160 characters for an event, so
//!   each sentence is written to fit one such line ([`LINE_CHARS`]) and a client that knows the member shows every sentence on a
//!   line of its own. A client that does not know it shows the first sentence whole and cuts the paragraph after it.
//! - **For each end** the sentence says that a command of the engine was ended because the session machine was running out of
//!   memory, how many MiB were left, the first words of the command, how many MiB it held, the count of the guard's ends in this
//!   session (command ends and ends of a group left to process 1 share it), that the guard changed no file of the work, that the
//!   copies go on, and the command that downloads the latest copy. The count is the session's: the worker keeps nothing across
//!   sessions.
//! - **The first words of the command** are its command line on one line, through the redaction of the tool-call record (the
//!   run's secret values, key ids, named secrets), cut to [`COMMAND_CHARS`] characters.
//! - **The log lines** carry the same facts and the process ids: `direct turn memory guard on floor_mib=<n> interval_ms=<n>` at the
//!   start (`off by=setting` when the run switched it off), `... ended n=<count> ...` for each end, `... ended left n=<count> ...`
//!   for each end of a group left to process 1, `... ended nothing ...` once for a crossing at which nothing qualified, and
//!   `... off for this session: <why>`.
//! - **The engine** sees its command end by signal 9. The next prompt the harness writes into the session carries
//!   [`ENGINE_NOTE`] after it, once for any number of ends since the prompt before, and one sentence ([`left_note`]) for each
//!   process left to process 1 that was ended (issue 1356): each program and pid once, with the MiB of its newest end.

use crate::acp::Activity;
use crate::direct::classify::redact_key_ids;
use crate::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, Holder, LeftFacts, Outside, Parts, PartsMaker, Running,
    Say, Seen, Unreadable, spawn,
};
use crate::direct::memory_procs::Ended;
use crate::events::EventRecorder;
use crate::logging::LogSink;
use crate::secrets::SecretSet;
use harness_protocol::direct::DIRECT_TURN;
use harness_protocol::envelope::EventType;
use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

/// The reason word of the guard's notices.
pub const REASON: &str = "memory_guard";

/// The most characters one sentence of a notice may hold: the length of one notice line of the client
/// (`ham_core::notice::NOTICE_MAX_CHARS`). A test holds every sentence of the guard to it.
pub const LINE_CHARS: usize = 160;

/// The most characters of the ended command that an event or a log line shows. With them the sentence that names the command
/// fits [`LINE_CHARS`].
pub const COMMAND_CHARS: usize = 60;

/// The sentence the harness adds to the next prompt it writes to the engine after an end.
pub const ENGINE_NOTE: &str = "The harness ended a command of this session because the session machine was running out of memory, and it will end the same command again if memory runs low again unless the command needs less memory.";

/// The first sentence of what the run is told when the available memory cannot be read.
pub const OFF_UNREAD_WHY: &str = "The memory guard is off for this session because the worker could not read how much memory the session machine has left.";

/// The first sentence of what the run is told when the guard's thread did not start.
pub const OFF_NO_THREAD_WHY: &str =
    "The memory guard is off for this session because the worker could not start its thread.";

/// The last sentence of both: the session is not ended by a guard that is off.
pub const SESSION_GOES_ON: &str = "The session goes on.";

/// What the run is told when the available memory cannot be read: [`OFF_UNREAD_WHY`] and [`SESSION_GOES_ON`].
pub const OFF_UNREAD: &str = "The memory guard is off for this session because the worker could not read how much memory the session machine has left. The session goes on.";

/// The first words of a command as an event and a log line may show them: on one line, redacted like the title of a tool call,
/// cut to [`COMMAND_CHARS`] characters. `None` when nothing is left to show.
pub fn shown_command(raw: &str, secrets: &SecretSet) -> Option<String> {
    let redacted = redacted_line(raw, secrets);
    let cut: String = redacted.trim().chars().take(COMMAND_CHARS).collect();
    let cut = cut.trim_end();
    (!cut.is_empty()).then(|| cut.to_string())
}

/// A command line on one line, redacted like the title of a tool call (the run's values, key ids, named secrets), not cut.
fn redacted_line(raw: &str, secrets: &SecretSet) -> String {
    // The run's values first: one wrapped over lines is found before its line breaks become spaces (issue 1167).
    let one_line: String = secrets
        .redact(raw)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    crate::direct::recorder::redact_named_secrets(&redact_key_ids(&secrets.redact(&one_line)))
}

/// Issue 1356: the program of a command line as a notice, a member and a log field may show it: the whole line is redacted first
/// ([`shown_command`]'s redaction, before any cut), then its first word is taken without its folder and cut to [`PROGRAM_CHARS`]
/// ([`program_of`]). `None` when nothing is left.
pub fn shown_program(raw: &str, secrets: &SecretSet) -> Option<String> {
    program_of(&redacted_line(raw, secrets))
}

/// The sentence that names the command that downloads the latest copy of the run's work.
fn pull_line(run: &str) -> String {
    format!("`ham pull {run} --snapshot` downloads the latest copy.")
}

/// The sentences of one end, each a line of its own. `engine` is the name a person reads, `command` the first words
/// ([`shown_command`]).
pub fn ended_lines(
    engine: &str,
    run: &str,
    left_mib: u64,
    command: Option<&str>,
    held_mib: u64,
    count: u32,
) -> Vec<String> {
    vec![
        format!(
            "The harness ended a command of {engine} because the session machine was running out of memory, with {left_mib} MiB left."
        ),
        match command {
            Some(c) => format!(
                "The command starts with `{c}`, held {held_mib} MiB and is end number {count} in this session."
            ),
            None => format!(
                "The command held {held_mib} MiB and is end number {count} in this session."
            ),
        },
        "The guard changed no file of the work and the copies of the work go on.".to_string(),
        pull_line(run),
    ]
}

/// The sentences of one end as one paragraph ([`ended_lines`]).
pub fn ended_sentence(
    engine: &str,
    run: &str,
    left_mib: u64,
    command: Option<&str>,
    held_mib: u64,
    count: u32,
) -> String {
    ended_lines(engine, run, left_mib, command, held_mib, count).join(" ")
}

/// The sentences of a crossing at which nothing was ended, each a line of its own.
pub fn not_ended_lines(engine: &str, run: &str, left_mib: u64) -> Vec<String> {
    vec![
        format!("The session machine is running out of memory and has {left_mib} MiB left."),
        format!(
            "No command of {engine} holds more memory than {engine} itself, so the harness ended nothing and does not protect a run from this case."
        ),
        pull_line(run),
    ]
}

/// The sentences of a crossing at which nothing was ended as one paragraph ([`not_ended_lines`]).
pub fn not_ended_sentence(engine: &str, run: &str, left_mib: u64) -> String {
    not_ended_lines(engine, run, left_mib).join(" ")
}

/// Issue 1356: the most characters of a program's name that a notice shows ([`program_of`]).
pub const PROGRAM_CHARS: usize = 32;

/// Issue 1356: the most characters of a folder that a notice shows; a longer one keeps its end, after `...`.
pub const FOLDER_CHARS: usize = 80;

/// Issue 1356: the program of a command line: its first word without its folder, cut to [`PROGRAM_CHARS`] characters. `None` when
/// nothing is left.
pub fn program_of(command: &str) -> Option<String> {
    let first = command.split_whitespace().next()?;
    let name = first.rsplit('/').next().unwrap_or(first);
    let cut: String = name.chars().take(PROGRAM_CHARS).collect();
    (!cut.is_empty()).then_some(cut)
}

fn mib_of(kb: Option<u64>) -> Option<u64> {
    kb.map(|kb| kb / 1024)
}

fn amount(mib: Option<u64>) -> String {
    mib.map_or_else(|| "an unread amount".to_string(), |m| format!("{m} MiB"))
}

fn shown_folder(path: &std::path::Path) -> String {
    let text = crate::direct::messages::reap::loggable(&path.display().to_string());
    let n = text.chars().count();
    if n <= FOLDER_CHARS {
        text
    } else {
        let tail: String = text.chars().skip(n - (FOLDER_CHARS - 3)).collect();
        format!("...{tail}")
    }
}

/// Issue 1356: the sentences of what a look under the floor saw outside the engine's tree: the machine's total with the engine,
/// its largest command and the worker; what earlier commands left to process 1; shared and process memory.
fn seen_lines(engine: &str, held: &HeldFacts, seen: &Seen) -> Vec<String> {
    let total = match mib_of(seen.figures.total_kb) {
        Some(m) => format!("Of {m} MiB"),
        None => "Of an unread total".to_string(),
    };
    let commands = match held.largest {
        Some((pid, mib)) => format!("its largest command (pid {pid}) {mib} MiB"),
        None => "its commands nothing".to_string(),
    };
    let left = match &seen.orphans {
        None => "What earlier commands left to process 1 could not be read.".to_string(),
        Some(o) => match &o.largest {
            None => {
                "No process that an earlier command left to process 1 holds memory.".to_string()
            }
            Some((pid, program, kb)) => {
                let which = match program {
                    Some(p) => format!("`{p}` (pid {pid})"),
                    None => format!("pid {pid}"),
                };
                format!(
                    "Processes that earlier commands left to process 1 hold {} MiB; the largest is {which} with {} MiB.",
                    o.total_kb / 1024,
                    kb / 1024
                )
            }
        },
    };
    vec![
        format!(
            "{total}, {engine} holds {}, {commands} and the worker {}.",
            amount(held.engine_mib),
            amount(mib_of(seen.worker_kb))
        ),
        left,
        format!(
            "Shared memory (Shmem) holds {} and process memory (AnonPages) {}.",
            amount(mib_of(seen.figures.shmem_kb)),
            amount(mib_of(seen.figures.anon_kb))
        ),
    ]
}

/// Issue 1356: one sentence for each memory-backed folder of a look whose holder is shared memory, or the sentence that none holds
/// what the engine writes.
fn folder_lines(engine: &str, folders: &[(std::path::PathBuf, Option<u64>)]) -> Vec<String> {
    if folders.is_empty() {
        return vec![format!(
            "No memory-backed folder holds the TMPDIR of {engine}, the work tree or a shared scratch folder."
        )];
    }
    folders
        .iter()
        .map(|(path, kb)| {
            format!(
                "The memory-backed folder `{}` holds {}.",
                shown_folder(path),
                amount(mib_of(*kb))
            )
        })
        .collect()
}

/// Issue 1356: the sentence of an end of a command at a look whose holder is shared memory, before the folder sentences.
pub const SHMEM_END: &str =
    "Shared memory holds the most, and ending the command frees only the memory it held itself.";

/// Issue 1356: the sentences of an end of a command at a look whose holder is shared memory ([`ended_lines`] with [`SHMEM_END`] and
/// one sentence for each memory-backed folder after the command's), each a line of its own.
pub fn ended_shmem_lines(
    engine: &str,
    run: &str,
    left_mib: u64,
    command: Option<&str>,
    held_mib: u64,
    count: u32,
    folders: &[(std::path::PathBuf, Option<u64>)],
) -> Vec<String> {
    let mut lines = ended_lines(engine, run, left_mib, command, held_mib, count);
    let mut more = vec![SHMEM_END.to_string()];
    more.extend(folder_lines(engine, folders));
    lines.splice(2..2, more);
    lines
}

/// Issue 1356: the sentences of a crossing at which nothing was ended, with what the look saw outside the engine's tree, each a
/// line of its own.
pub fn not_ended_seen_lines(engine: &str, run: &str, held: &HeldFacts, seen: &Seen) -> Vec<String> {
    let mut lines = vec![format!(
        "The session machine is running out of memory and has {} MiB left.",
        held.left_mib
    )];
    lines.extend(seen_lines(engine, held, seen));
    match seen.holder {
        Holder::Shmem => {
            lines.push("Shared memory holds the most and ending a process frees none of it, so the harness ended nothing.".to_string());
            lines.extend(folder_lines(engine, &seen.folders));
        }
        // Issue 1356: the left group holds the most at a look that could not read the engine's memory; such a look ends nothing.
        Holder::Left if held.engine_mib.is_none() => lines.push(format!(
            "Processes that earlier commands left to process 1 hold the most, but the memory of {engine} could not be read at this look, so the harness ended nothing."
        )),
        Holder::Left => lines.push(
            "That left process holds the most but carries no mark of this run, so the harness ended nothing.".to_string(),
        ),
        Holder::Worker => lines.push(
            "The worker holds the most and the harness never ends it, so it ended nothing.".to_string(),
        ),
        Holder::Engine | Holder::Command | Holder::Unread => lines.push(format!(
            "No command of {engine} holds more memory than {engine} itself, so the harness ended nothing and does not protect a run from this case."
        )),
    }
    lines.push(pull_line(run));
    lines
}

fn or_word<T: std::fmt::Display>(v: Option<T>, word: &str) -> String {
    v.map_or_else(|| word.to_string(), |v| v.to_string())
}

/// Issue 1356: the fields of a log line that carry what a look saw outside the engine's tree.
fn seen_fields(seen: &Seen) -> String {
    let (pid, program, mib) = match seen.orphans.as_ref().and_then(|o| o.largest.as_ref()) {
        Some((pid, program, kb)) => (
            pid.to_string(),
            program.as_deref().map_or_else(
                || "unread".to_string(),
                crate::direct::messages::reap::loggable,
            ),
            (kb / 1024).to_string(),
        ),
        None => ("none".to_string(), "none".to_string(), "none".to_string()),
    };
    let folders = if seen.folders.is_empty() {
        "none".to_string()
    } else {
        seen.folders
            .iter()
            .map(|(path, kb)| {
                format!(
                    "{}:{}",
                    crate::direct::messages::reap::loggable(&path.display().to_string())
                        .replace(' ', "\\x20"),
                    or_word(mib_of(*kb), "unread")
                )
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "total_mib={} shmem_mib={} anon_mib={} worker_mib={} orphan_total_mib={} orphan_pid={pid} orphan_program={program} orphan_mib={mib} holder={} folders={folders}",
        or_word(mib_of(seen.figures.total_kb), "unread"),
        or_word(mib_of(seen.figures.shmem_kb), "unread"),
        or_word(mib_of(seen.figures.anon_kb), "unread"),
        or_word(mib_of(seen.worker_kb), "unread"),
        or_word(seen.orphans.as_ref().map(|o| o.total_kb / 1024), "unread"),
        seen.holder.word(),
    )
}

/// Issue 1356: the log line of a crossing at which nothing was ended, with what the look saw outside the engine's tree. It keeps
/// the fields of [`not_ended_line`] first and last.
pub fn not_ended_seen_line(held: &HeldFacts, seen: &Seen) -> String {
    let (largest_pid, largest_mib) = match held.largest {
        Some((pid, mib)) => (pid.to_string(), mib.to_string()),
        None => ("none".to_string(), "none".to_string()),
    };
    format!(
        "direct turn memory guard ended nothing left_mib={} floor_mib={} engine_pid={} engine_mib={} {} largest_pid={largest_pid} largest_mib={largest_mib}",
        held.left_mib,
        held.floor_mib,
        held.engine_pid,
        or_word(held.engine_mib, "unread"),
        seen_fields(seen),
    )
}

/// Issue 1356: the members of the `memoryGuard` member that carry what a look saw, beside `what`, `leftMib` and `floorMib`.
fn seen_member(
    member: &mut serde_json::Value,
    engine_pid: u32,
    engine_mib: Option<u64>,
    largest: Option<(u32, u64)>,
    seen: &Seen,
) {
    let orphan = seen.orphans.as_ref().and_then(|o| o.largest.as_ref());
    let fields = serde_json::json!({
        "enginePid": engine_pid,
        "engineMib": engine_mib,
        "largestPid": largest.map(|(pid, _)| pid),
        "largestMib": largest.map(|(_, mib)| mib),
        "totalMib": mib_of(seen.figures.total_kb),
        "shmemMib": mib_of(seen.figures.shmem_kb),
        "anonMib": mib_of(seen.figures.anon_kb),
        "workerMib": mib_of(seen.worker_kb),
        "orphanTotalMib": seen.orphans.as_ref().map(|o| o.total_kb / 1024),
        "orphanPid": orphan.map(|(pid, _, _)| *pid),
        "orphanProgram": orphan.and_then(|(_, program, _)| program.clone()),
        "orphanMib": orphan.map(|(_, _, kb)| kb / 1024),
        "holder": seen.holder.word(),
        "folders": folders_member(&seen.folders),
    });
    if let (Some(m), serde_json::Value::Object(f)) = (member.as_object_mut(), fields) {
        m.extend(f);
    }
}

/// Issue 1356: the memory-backed folders of a look as the `folders` member: each with its `path` and `usedMib`.
fn folders_member(folders: &[(std::path::PathBuf, Option<u64>)]) -> Vec<serde_json::Value> {
    folders
        .iter()
        .map(|(path, kb)| {
            serde_json::json!({
                "path": path.display().to_string(),
                "usedMib": mib_of(*kb),
            })
        })
        .collect()
}

/// Issue 1356: the sentences of the end of a group that an earlier command left to process 1, each a line of its own. `program`
/// is the shown program (redacted); the engine is told the same in its next prompt ([`left_note`]).
pub fn ended_left_lines(
    engine: &str,
    run: &str,
    left_mib: u64,
    program: Option<&str>,
    pid: u32,
    held_mib: u64,
    count: u32,
) -> Vec<String> {
    let which = match program {
        Some(p) => format!("It was `{p}` (pid {pid})"),
        None => format!("It was pid {pid}"),
    };
    vec![
        format!(
            "The harness ended a process that an earlier command left to process 1 because the session machine was running out of memory, with {left_mib} MiB left."
        ),
        format!(
            "{which}, held {held_mib} MiB with what ran below it and is end number {count} in this session."
        ),
        format!(
            "{engine} is told so in its next prompt and can start it again if the work still needs it."
        ),
        "The guard changed no file of the work and the copies of the work go on.".to_string(),
        pull_line(run),
    ]
}

/// Issue 1356: the one sentence the next prompt carries after the end of a group left to process 1.
pub fn left_note(program: Option<&str>, pid: u32, held_mib: u64) -> String {
    let which = match program {
        Some(p) => format!("`{p}` (pid {pid}, {held_mib} MiB)"),
        None => format!("pid {pid} ({held_mib} MiB)"),
    };
    format!(
        "The harness ended {which}, a process an earlier command of this session left running, because the session machine was running out of memory; start it again if the work still needs it."
    )
}

/// Issue 1356: the log line of the end of a group left to process 1.
pub fn ended_left_line(facts: &LeftFacts, program: Option<&str>) -> String {
    let pids: Vec<String> = facts
        .processes
        .iter()
        .map(|(pid, e)| format!("{pid}:{}", came(*e)))
        .collect();
    format!(
        "direct turn memory guard ended left n={} left_mib={} floor_mib={} held_mib={} pid={} engine_pid={} engine_mib={} {} pids={} program={}",
        facts.count,
        facts.left_mib,
        facts.floor_mib,
        facts.held_mib,
        facts.pid,
        facts.engine_pid,
        or_word(facts.engine_mib, "unread"),
        seen_fields(&facts.seen),
        pids.join(","),
        program.map_or_else(
            || "unread".to_string(),
            crate::direct::messages::reap::loggable
        ),
    )
}

/// The log line of the guard's state at the start of a session: `Some` its floor and interval, `None` switched off by the run.
pub fn start_line(cfg: Option<&Config>) -> String {
    match cfg {
        Some(cfg) => format!(
            "direct turn memory guard on floor_mib={} interval_ms={}",
            cfg.floor_mib,
            cfg.interval.as_millis()
        ),
        None => "direct turn memory guard off by=setting".to_string(),
    }
}

fn came(e: Ended) -> &'static str {
    match e {
        Ended::Signalled { pinned: true } => "pidfd",
        Ended::Signalled { pinned: false } => "kill",
        Ended::Gone => "gone",
        Ended::Changed => "changed",
        Ended::Refused => "refused",
    }
}

/// The log line of one end. `command` is the shown command ([`shown_command`]); it stands last and is written so that it cannot
/// end the line.
pub fn ended_line(facts: &EndFacts, command: Option<&str>) -> String {
    let pids: Vec<String> = facts
        .processes
        .iter()
        .map(|(pid, e)| format!("{pid}:{}", came(*e)))
        .collect();
    format!(
        "direct turn memory guard ended n={} left_mib={} floor_mib={} held_mib={} engine_pid={} engine_mib={} pids={} command={}",
        facts.count,
        facts.left_mib,
        facts.floor_mib,
        facts.held_mib,
        facts.engine_pid,
        facts.engine_mib,
        pids.join(","),
        command.map_or_else(
            || "unread".to_string(),
            crate::direct::messages::reap::loggable
        ),
    )
}

/// The log line of a crossing at which nothing was ended.
pub fn not_ended_line(facts: &HeldFacts) -> String {
    let (largest_pid, largest_mib) = match facts.largest {
        Some((pid, mib)) => (pid.to_string(), mib.to_string()),
        None => ("none".to_string(), "none".to_string()),
    };
    format!(
        "direct turn memory guard ended nothing left_mib={} floor_mib={} engine_pid={} engine_mib={} largest_pid={largest_pid} largest_mib={largest_mib}",
        facts.left_mib,
        facts.floor_mib,
        facts.engine_pid,
        facts
            .engine_mib
            .map_or_else(|| "unread".to_string(), |mib| mib.to_string()),
    )
}

/// The log line of a guard that is off for its session.
pub fn off_line(why: &str) -> String {
    format!("direct turn memory guard off for this session: {why}")
}

/// `prompt` with [`ENGINE_NOTE`] after it and one empty line between the two, when the guard ended a command since the last
/// prompt the harness wrote into the session; `prompt` as it is otherwise. Taking the note clears it: one note stands for any
/// number of ends.
pub fn with_note<'a>(activity: &Activity, prompt: &'a str) -> Cow<'a, str> {
    match next_note(activity) {
        Some(note) => Cow::Owned(format!("{prompt}\n\n{note}")),
        None => Cow::Borrowed(prompt),
    }
}

/// The sentences of [`with_note`] alone, taken; `None` when the guard ended nothing since. The driver sends them behind the prompt on the wire
/// only (issue 1511): a module knows its own prompt by the text it asked for.
pub fn next_note(activity: &Activity) -> Option<String> {
    let ends = activity.take_memory_ends();
    // Issue 1356: one sentence for each process left to process 1 that the guard ended (each program and pid once, with its newest
    // end), after the note of the commands.
    let left = activity.take_left_ends();
    if ends == 0 && left.is_empty() {
        return None;
    }
    let mut notes: Vec<&str> = Vec::with_capacity(left.len() + 1);
    if ends > 0 {
        notes.push(ENGINE_NOTE);
    }
    notes.extend(left.iter().map(String::as_str));
    Some(notes.join(" "))
}

/// Where the guard of a run says what it did: the run's events, the worker's log and the note for the engine's next prompt.
#[derive(Clone, Debug)]
pub struct RunSay {
    pub rec: Arc<EventRecorder>,
    pub log: Arc<dyn LogSink>,
    pub secrets: SecretSet,
    pub activity: Arc<Activity>,
    pub run_id: String,
    /// The name of the engine as a person reads it.
    pub engine: String,
}

impl RunSay {
    /// One notice: `lines` as one paragraph in `detail` and one by one in the member, beside the member's own numbers.
    fn notify(&self, lines: &[String], mut member: serde_json::Value) {
        member["lines"] = serde_json::json!(lines);
        self.rec.record_urgent(
            EventType::TurnProgress,
            serde_json::json!({
                "turn": DIRECT_TURN,
                "kind": "notify",
                "reason": REASON,
                "outageMinutes": null,
                "detail": lines.join(" "),
                "memoryGuard": member,
            }),
        );
    }

    /// Says that the guard is off for this session: the log line with `why` and the event with `sentence` and
    /// [`SESSION_GOES_ON`].
    fn off_with(&self, why: &str, sentence: &str) {
        self.log.line(&off_line(why));
        self.notify(
            &[sentence.to_string(), SESSION_GOES_ON.to_string()],
            serde_json::json!({"what": "off"}),
        );
    }
}

impl Say for RunSay {
    fn ended(&mut self, facts: &EndFacts) {
        let command = facts
            .command
            .as_deref()
            .and_then(|c| shown_command(c, &self.secrets));
        self.log.line(&ended_line(facts, command.as_deref()));
        self.notify(
            &ended_lines(
                &self.engine,
                &self.run_id,
                facts.left_mib,
                command.as_deref(),
                facts.held_mib,
                facts.count,
            ),
            serde_json::json!({
                "what": "ended",
                "leftMib": facts.left_mib,
                "floorMib": facts.floor_mib,
                "heldMib": facts.held_mib,
                "count": facts.count,
            }),
        );
        self.activity.note_memory_end();
    }

    fn ended_shmem(&mut self, facts: &EndFacts, folders: &[(std::path::PathBuf, Option<u64>)]) {
        let command = facts
            .command
            .as_deref()
            .and_then(|c| shown_command(c, &self.secrets));
        self.log.line(&ended_line(facts, command.as_deref()));
        self.notify(
            &ended_shmem_lines(
                &self.engine,
                &self.run_id,
                facts.left_mib,
                command.as_deref(),
                facts.held_mib,
                facts.count,
                folders,
            ),
            serde_json::json!({
                "what": "ended",
                "leftMib": facts.left_mib,
                "floorMib": facts.floor_mib,
                "heldMib": facts.held_mib,
                "count": facts.count,
                "holder": Holder::Shmem.word(),
                "folders": folders_member(folders),
            }),
        );
        self.activity.note_memory_end();
    }

    fn not_ended_seen(&mut self, facts: &HeldFacts, seen: &Seen) {
        self.log.line(&not_ended_seen_line(facts, seen));
        let mut member = serde_json::json!({
            "what": "not_ended",
            "leftMib": facts.left_mib,
            "floorMib": facts.floor_mib,
        });
        seen_member(
            &mut member,
            facts.engine_pid,
            facts.engine_mib,
            facts.largest,
            seen,
        );
        self.notify(
            &not_ended_seen_lines(&self.engine, &self.run_id, facts, seen),
            member,
        );
    }

    fn shown_program(&self, command: &str) -> Option<String> {
        shown_program(command, &self.secrets)
    }

    fn ended_left(&mut self, facts: &LeftFacts) {
        // The program was redacted where the look read it ([`Say::shown_program`]).
        let program = facts.program.clone();
        self.log.line(&ended_left_line(facts, program.as_deref()));
        let mut member = serde_json::json!({
            "what": "ended_left",
            "leftMib": facts.left_mib,
            "floorMib": facts.floor_mib,
            "heldMib": facts.held_mib,
            "count": facts.count,
            "pid": facts.pid,
            "program": program,
        });
        seen_member(
            &mut member,
            facts.engine_pid,
            facts.engine_mib,
            None,
            &facts.seen,
        );
        self.notify(
            &ended_left_lines(
                &self.engine,
                &self.run_id,
                facts.left_mib,
                program.as_deref(),
                facts.pid,
                facts.held_mib,
                facts.count,
            ),
            member,
        );
        self.activity.note_left_end(
            format!("{}:{}", facts.pid, program.as_deref().unwrap_or("")),
            left_note(program.as_deref(), facts.pid, facts.held_mib),
        );
    }

    /// The guard says every crossing through [`Say::not_ended_seen`]; a crossing without what the look saw says the same with
    /// nothing read outside the engine's tree ([`Seen::unread`]), so the run has one wording of it.
    fn not_ended(&mut self, facts: &HeldFacts) {
        self.not_ended_seen(facts, &Seen::unread());
    }

    fn off(&mut self, why: &Unreadable) {
        self.off_with(&why.to_string(), OFF_UNREAD_WHY);
    }
}

/// Starts the guard of a session and writes its start line. `cfg` is `None` when the run switched the guard off: the line says so
/// and nothing starts. `maker` gives the parts when a test set its own (`App::memory_parts`); otherwise they are the machine's. A
/// machine whose available memory cannot be read, or a thread that does not start, leaves the session without a guard: one log
/// line and one event say so, and the session goes on.
pub fn start(
    cfg: Option<Config>,
    maker: Option<&Arc<dyn PartsMaker>>,
    engine: Arc<AtomicU32>,
    say: RunSay,
) -> Option<Running> {
    start_outside(
        cfg,
        maker,
        engine,
        Launch::default(),
        Outside::default(),
        say,
    )
}

/// What the worker knows of its launch of the engine, from the launch itself and never from the process table. The guard is told
/// both facts ([`start_launch`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// The launch put the identity helper in front of the engine (`crate::engine::starts_behind_helper`).
    pub behind_helper: bool,
    /// The engine runs its session in a server it starts as its one child (`crate::engine::session_in_server_child`).
    pub server_child: bool,
}

/// The launch facts of a launch of `spec` for the engine profile `engine`.
pub fn launch_of(spec: &crate::engine::LaunchSpec, engine: &str) -> Launch {
    Launch {
        behind_helper: crate::engine::starts_behind_helper(spec),
        server_child: crate::engine::session_in_server_child(engine),
    }
}

/// Issue 1356: the marks of the reap ([`crate::direct::messages::reap::Reaper`]) as the guard asks them: every member is a process
/// of the reap's family at this call, with the start time of the look. The family is the reap's own: the run's tag, the engine's
/// own user where it has one, the sandbox's filter mark; never the worker, never a zombie, never a process the reap protects.
impl crate::direct::memory_guard::Marks for crate::direct::messages::reap::Reaper {
    fn owns_all(&self, members: &[crate::direct::memory_procs::Member]) -> bool {
        let Some(family) = self.scan_checked() else {
            return false;
        };
        !members.is_empty()
            && members
                .iter()
                .all(|m| family.iter().any(|p| p.pid == m.pid && p.start == m.start))
    }
}

/// Issue 1356: what the guard of a launch of `spec` is given to judge what lies outside the engine's tree. The marks are those of
/// the run's reap, made the way the messages module makes its reaper (`Reaper::for_run` from the run's tag in the engine's
/// environment, the engine's user and the sandbox), with the container runtime's processes (`runtime_pids`) protected as the
/// messages module protects them. A launch without the run's tag gets no marks: the guard then ends nothing outside the engine's
/// tree. The watched folders are the engine's `TMPDIR`, the work tree and the sandbox's shared scratch folders.
pub fn outside_of(spec: &crate::engine::LaunchSpec, engine: &str, runtime_pids: &[u32]) -> Outside {
    use crate::direct::messages::reap::{Reaper, TAG_ENV};
    let marks = spec.env.get(TAG_ENV).filter(|t| !t.is_empty()).map(|tag| {
        let reaper = Reaper::for_run(tag, spec.run_as.map(|(u, _)| u), spec.sandbox.as_ref())
            .with_server_child(crate::engine::session_in_server_child(engine));
        for pid in runtime_pids {
            reaper.protect_pid(*pid);
        }
        Box::new(reaper) as Box<dyn crate::direct::memory_guard::Marks>
    });
    let mut watched: Vec<std::path::PathBuf> = Vec::new();
    if let Some(tmp) = spec.env.get("TMPDIR").filter(|t| !t.is_empty()) {
        watched.push(std::path::PathBuf::from(tmp));
    }
    watched.push(spec.cwd.clone());
    watched.extend(
        crate::sandbox::policy::SHARED_TMP
            .iter()
            .map(std::path::PathBuf::from),
    );
    Outside {
        marks,
        folders: Some(Box::new(crate::direct::memory_mounts::Mounts::of_machine())),
        watched,
    }
}

/// As [`start`], for the launch of a run. `started` holds the pid of the process the worker started for the engine, and `launch`
/// says what the worker knows of that launch ([`launch_of`]): with the identity helper in front of the engine the guard takes the
/// helper's one child as the engine, and for an engine that runs its session in a server it starts as its one child the guard
/// takes that child as the engine's server.
pub fn start_launch(
    cfg: Option<Config>,
    maker: Option<&Arc<dyn PartsMaker>>,
    started: Arc<AtomicU32>,
    launch: Launch,
    say: RunSay,
) -> Option<Running> {
    start_outside(cfg, maker, started, launch, Outside::default(), say)
}

/// As [`start_launch`], with what the guard is given to judge what lies outside the engine's tree ([`outside_of`], issue 1356).
pub fn start_outside(
    cfg: Option<Config>,
    maker: Option<&Arc<dyn PartsMaker>>,
    started: Arc<AtomicU32>,
    launch: Launch,
    outside: Outside,
    mut say: RunSay,
) -> Option<Running> {
    let Some(cfg) = cfg else {
        say.log.line(&start_line(None));
        return None;
    };
    let parts = match maker {
        Some(maker) => maker.make(),
        None => Parts::of_machine(),
    };
    let parts = match parts {
        Ok(parts) => parts,
        Err(why) => {
            say.off(&why);
            return None;
        }
    };
    say.log.line(&start_line(Some(&cfg)));
    let fallback = say.clone();
    match spawn(
        Guard::new(cfg, parts, started, std::process::id(), Box::new(say))
            .behind_helper(launch.behind_helper)
            .server_child(launch.server_child)
            .outside(outside),
    ) {
        Ok(running) => Some(running),
        Err(e) => {
            fallback.off_with(
                &format!("its thread did not start ({})", e.kind()),
                OFF_NO_THREAD_WHY,
            );
            None
        }
    }
}
