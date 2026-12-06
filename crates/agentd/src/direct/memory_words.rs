//! What the memory guard says: the event for the user, the worker's log line
//! and the sentence for the engine's next prompt.
//!
//! - **The event** is a `turn.progress` event of kind `notify` with the reason [`REASON`], written at once: its `detail` is the
//!   worker's sentences as one paragraph, and its `memoryGuard` member holds the same sentences one by one (`lines`) and the
//!   numbers (`what`: `ended`, `not_ended` or `off`). A client shows one notice line of at most 160 characters for an event, so
//!   each sentence is written to fit one such line ([`LINE_CHARS`]) and a client that knows the member shows every sentence on a
//!   line of its own. A client that does not know it shows the first sentence whole and cuts the paragraph after it.
//! - **For each end** the sentence says that a command of the engine was ended because the session machine was running out of
//!   memory, how many MiB were left, the first words of the command, how many MiB it held, the count of such ends in this session,
//!   that the guard changed no file of the work, that the copies go on, and the command that downloads the latest copy. The count
//!   is the session's: the worker keeps nothing across sessions.
//! - **The first words of the command** are its command line on one line, through the redaction of the tool-call record (the
//!   run's secret values, key ids, named secrets), cut to [`COMMAND_CHARS`] characters.
//! - **The log lines** carry the same facts and the process ids: `direct turn memory guard on floor_mib=<n> interval_ms=<n>` at the
//!   start (`off by=setting` when the run switched it off), `... ended n=<count> ...` for each end, `... ended nothing ...` once
//!   for a crossing at which no command qualified, and `... off for this session: <why>`.
//! - **The engine** sees its command end by signal 9. The next prompt the harness writes into the session carries
//!   [`ENGINE_NOTE`] after it, once for any number of ends since the prompt before.

use crate::acp::Activity;
use crate::direct::classify::redact_key_ids;
use crate::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, Parts, PartsMaker, Running, Say, Unreadable, spawn,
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
    // The run's values first: one wrapped over lines is found before its line breaks become spaces (issue 1167).
    let one_line: String = secrets
        .redact(raw)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let redacted =
        crate::direct::recorder::redact_named_secrets(&redact_key_ids(&secrets.redact(&one_line)));
    let cut: String = redacted.trim().chars().take(COMMAND_CHARS).collect();
    let cut = cut.trim_end();
    (!cut.is_empty()).then(|| cut.to_string())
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
                "The command starts with `{c}`, held {held_mib} MiB and is end number {count} of this kind in this session."
            ),
            None => format!(
                "The command held {held_mib} MiB and is end number {count} of this kind in this session."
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
    if activity.take_memory_ends() == 0 {
        Cow::Borrowed(prompt)
    } else {
        Cow::Owned(format!("{prompt}\n\n{ENGINE_NOTE}"))
    }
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

    fn not_ended(&mut self, facts: &HeldFacts) {
        self.log.line(&not_ended_line(facts));
        self.notify(
            &not_ended_lines(&self.engine, &self.run_id, facts.left_mib),
            serde_json::json!({
                "what": "not_ended",
                "leftMib": facts.left_mib,
                "floorMib": facts.floor_mib,
            }),
        );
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
    start_launch(cfg, maker, engine, Launch::default(), say)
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

/// As [`start`], for the launch of a run. `started` holds the pid of the process the worker started for the engine, and `launch`
/// says what the worker knows of that launch ([`launch_of`]): with the identity helper in front of the engine the guard takes the
/// helper's one child as the engine, and for an engine that runs its session in a server it starts as its one child the guard
/// takes that child as the engine's server.
pub fn start_launch(
    cfg: Option<Config>,
    maker: Option<&Arc<dyn PartsMaker>>,
    started: Arc<AtomicU32>,
    launch: Launch,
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
            .server_child(launch.server_child),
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
