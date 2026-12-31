//! The rounds log of the goal loop: one JSON line when an engine run starts and one when it ends, written by the observer
//! plugin into the engine's data directory. The goal plugin queues its follow-up prompts itself, so those runs have no `session/prompt`
//! response; this file is the only place that shows where each round begins and ends and how it ended.
//!
//! The engine user can write the file, so it is read as untrusted data: opened without following a link, never more than a bounded piece at
//! a time, each line bounded, and a file that shrank or changed identity is "damaged" (the supervisor then falls back to the ACP stream, the
//! silence watchdog and the deadline). It steers and measures the loop; the done claim rests on the ACP stream, which the model cannot write.

use harness_protocol::common::{Usage, rfc3339_of_unix};
use harness_protocol::direct::{
    DirectGoalRound, DirectGoalRounds, MAX_DIRECT_ATTEMPTS, MAX_DIRECT_DETAIL_CHARS,
};
use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

/// The most bytes one poll reads.
pub const POLL_BYTES: usize = 256 * 1024;
/// The longest line kept; a longer one is counted as bad and skipped to its end.
pub const MAX_LINE: usize = 64 * 1024;
/// The most characters of a round's final text kept (the observer writes at most 1,500).
pub const MAX_TEXT_CHARS: usize = 2000;
/// The most tokens of one kind one end line is believed to count: ten thousand calls of a one-million-token context. The file is the
/// engine user's to write, so a larger number is not taken.
pub const MAX_RUN_TOKENS: u64 = 10_000_000_000;

/// How one engine run ended, from its end line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundEnd {
    pub n: u64,
    /// The engine's own word for the end of the run (`completed`, `aborted`, `failed`, ...); `unknown` when the line has none.
    pub status: String,
    /// Model calls in the run; 1 is a text answer with no tool call.
    pub iterations: u32,
    /// The end of the run's final text.
    pub text: String,
    /// One short line, when the run ended with an error.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoundLine {
    Start { n: u64 },
    End(RoundEnd),
}

/// The start of one engine run, from its start line: the run's number and the engine's own time of the start (`t`,
/// milliseconds since the epoch by the engine's clock) when the line gives it as a whole number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundStart {
    pub n: u64,
    pub t_ms: Option<u64>,
}

/// The number and the time of a start line; `None` for any other line.
pub fn parse_start(line: &str) -> Option<RoundStart> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v.get("ev")?.as_str()? != "start" {
        return None;
    }
    Some(RoundStart {
        n: v.get("n")?.as_u64()?,
        t_ms: v.get("t").and_then(Value::as_u64),
    })
}

/// Which starts of the rounds log the worker notes as rounds of the engine's own. The observer numbers the runs of one
/// engine process from 1, and every `session/prompt` of the driver starts at most one run. So a start numbered above the
/// count of the prompts begun in the engine process that runs now is a run no prompt started, as [`follow_up_open`] reads it:
/// a count of 0 reads as 1. The count can be too low after rounds of the engine's own in the same process: the run of a later
/// prompt of the driver is then numbered above it and is noted too. Each number is noted once for one engine process.
///
/// The log holds the lines of each engine process in the order the processes ran, and the first line a process writes is its
/// start numbered 1. So after a restart a start that is read before the next start numbered 1 is a line the process before
/// left unread. It is judged by the count and the highest number of that process ([`ProcessBefore`]) and gets its line as a
/// round of that process; it moves nothing of the process that runs now, so no round of the new process is hidden by its
/// number. A start numbered 1 opens the lines of a process: the highest number starts anew with it. When no start line of
/// the process before was read, nothing is kept of it: its unread starts stand between two starts numbered 1 and are judged
/// by the count of the process that runs now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnStarts {
    /// `session/prompt`s begun in the engine process that runs now.
    prompts_begun: u32,
    /// The highest start that was noted of the process whose lines are read now.
    noted: u64,
    /// A start line of the engine process that runs now was read.
    read: bool,
    /// The engine process before, from a restart until the next start numbered 1 is read.
    before: Option<ProcessBefore>,
}

/// An engine process that was replaced after the worker had read a start line of it, so its last start lines may be
/// unread: the count of the prompts begun in it and the highest start noted of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessBefore {
    prompts_begun: u32,
    noted: u64,
}

impl OwnStarts {
    /// The driver began a `session/prompt`.
    pub fn prompt_begun(&mut self) {
        self.prompts_begun = self.prompts_begun.saturating_add(1);
    }

    /// The engine process was started anew: its runs are numbered from 1 again and no prompt was begun in it. The process
    /// that ran is kept as the process before when a start line of it was read: its last start lines may be unread. A
    /// process of which none was read leaves nothing, and an older process whose lines are still awaited stays.
    pub fn engine_restarted(&mut self) {
        let before = if self.read {
            Some(ProcessBefore {
                prompts_begun: self.prompts_begun,
                noted: self.noted,
            })
        } else {
            self.before
        };
        *self = Self {
            before,
            ..Self::default()
        };
    }

    /// The starts of one look that are noted now, in the order read: numbered above the count of begun prompts and above
    /// every start noted before, both of the process that wrote the line.
    pub fn take(&mut self, starts: &[RoundStart]) -> Vec<RoundStart> {
        let mut own = Vec::new();
        for start in starts {
            if start.n == 1 {
                // The first line an engine process writes: the lines of the process before have ended and the numbers
                // start anew. The first run of an engine process is never a round of its own.
                self.before = None;
                self.read = true;
                self.noted = 0;
                continue;
            }
            let (prompts_begun, noted) = match &mut self.before {
                // A line the process before left unread.
                Some(before) => (before.prompts_begun, &mut before.noted),
                None => {
                    self.read = true;
                    (self.prompts_begun, &mut self.noted)
                }
            };
            if start.n > u64::from(prompts_begun.max(1)) && start.n > *noted {
                *noted = start.n;
                own.push(*start);
            }
        }
        own
    }
}

/// The worker's log line for the start of a round of the engine's own: the round's number, the engine's own time of
/// the start as the log gives it, and the worker's clock when it read the line (`seen_ms`), both in milliseconds since the
/// epoch. The log is the engine user's to write: only its two whole numbers reach the line.
pub fn own_start_line(start: &RoundStart, seen_ms: u64) -> String {
    let engine = match start.t_ms {
        Some(t) => format!("engine time {t} ms"),
        None => "engine time unknown".to_string(),
    };
    format!(
        "direct turn goal loop round {} started by the engine itself: {engine}, seen at {seen_ms} ms",
        start.n
    )
}

/// The end of one engine run, from its end line: the run's number and the engine's own time of the end (`t`,
/// milliseconds since the epoch by the engine's clock) when the line gives it as a whole number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundEnded {
    pub n: u64,
    pub t_ms: Option<u64>,
}

/// The number and the time of an end line; `None` for any other line.
pub fn parse_ended(line: &str) -> Option<RoundEnded> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v.get("ev")?.as_str()? != "end" {
        return None;
    }
    Some(RoundEnded {
        n: v.get("n")?.as_u64()?,
        t_ms: v.get("t").and_then(Value::as_u64),
    })
}

/// Which end lines of the rounds log get a line of the worker's log: every one the worker reads, once per number for
/// one engine process. The observer numbers the ends of one engine process from 1, so an end numbered 1 opens the ends of a
/// process, and so does a start numbered 1, the first line a process writes ([`EndsNoted::process_began`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EndsNoted {
    /// The highest end that was noted of the process whose lines are read now.
    noted: u64,
}

impl EndsNoted {
    /// A start numbered 1 was read: the lines of an engine process begin.
    pub fn process_began(&mut self) {
        self.noted = 0;
    }

    /// Whether this end is noted now: its number is above every end noted of its process.
    pub fn take(&mut self, end: &RoundEnded) -> bool {
        if end.n == 1 {
            self.noted = 0;
        }
        let new = end.n > self.noted;
        if new {
            self.noted = end.n;
        }
        new
    }
}

/// The worker's log line for the end of a round, in the shape of [`own_start_line`]: the round's number, the engine's
/// own time of the end as the log gives it, and the worker's clock when it read the line (`seen_ms`), both in milliseconds
/// since the epoch. Only the two whole numbers of the end line reach the worker's line.
pub fn round_end_line(end: &RoundEnded, seen_ms: u64) -> String {
    let engine = match end.t_ms {
        Some(t) => format!("engine time {t} ms"),
        None => "engine time unknown".to_string(),
    };
    format!(
        "direct turn goal loop round {} ended: {engine}, seen at {seen_ms} ms",
        end.n
    )
}

/// The worker's lines for the start and end lines of one read of the rounds log, in the order the log holds them:
/// [`own_start_line`] for each start that is a round of the engine's own ([`OwnStarts::take`]) and [`round_end_line`] for
/// each end ([`EndsNoted::take`]). A look and the read at the run's end both write what this gives.
pub fn round_lines(
    polled: &Polled,
    starts: &mut OwnStarts,
    ends: &mut EndsNoted,
    seen_ms: u64,
) -> Vec<String> {
    let mut lines = Vec::new();
    let (mut next_start, mut next_end) = (polled.starts.iter(), polled.ends.iter());
    for line in &polled.lines {
        match line {
            RoundLine::Start { .. } => {
                let Some(start) = next_start.next() else {
                    continue;
                };
                if start.n == 1 {
                    ends.process_began();
                }
                for own in starts.take(std::slice::from_ref(start)) {
                    lines.push(own_start_line(&own, seen_ms));
                }
            }
            RoundLine::End(_) => {
                if let Some(end) = next_end.next()
                    && ends.take(end)
                {
                    lines.push(round_end_line(end, seen_ms));
                }
            }
        }
    }
    lines
}

/// The tokens one engine run spent, from its end line: when the run ended, by the engine's clock, in milliseconds since the epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunUsage {
    pub t_ms: u64,
    /// Input without the cache tokens, as the run's usage is kept everywhere else.
    pub usage: Usage,
    /// Issue 1290: when the run began and beside which others; `None` when the log did not say ([`OpenRuns`]).
    pub span: Option<RunSpan>,
}

/// Issue 1290: where a run stands among the runs of its engine process, by the engine's clock in milliseconds since the epoch. A stretch of
/// work is the time in which at least one run was open: the run of a prompt with the helper agents it started is one stretch, and a round
/// the engine begins when no run is open begins the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunSpan {
    /// The time of the run's start line.
    pub began_ms: u64,
    /// The newest start in the stretch before the run's own, in the same process; `None` for a run of the first one.
    pub before_ms: Option<u64>,
}

/// The most open runs whose start is kept. A run begun beyond it ends with no span, and is counted by its end alone.
const MAX_OPEN_RUNS: usize = 4096;
/// The longest run id kept.
const MAX_RUN_ID: usize = 128;

/// Issue 1290: the runs the log shows as open, by the run id both lines of a run carry, for the [`RunSpan`] of each end line.
#[derive(Debug, Default)]
struct OpenRuns {
    open: HashMap<String, RunSpan>,
    /// The time of the newest start line.
    newest_ms: Option<u64>,
    /// The newest start in the stretch before the one the newest start is in.
    before_ms: Option<u64>,
    /// The run of the round that is open: the run begun when none was. A run begun beside it is a helper agent's and can outlive it.
    round: Option<String>,
    /// The rounds begun, over every engine process.
    rounds: u64,
    /// The runs begun, those of helper agents too, over every engine process.
    runs: u64,
}

impl OpenRuns {
    /// The line is a start: the run is open. A start numbered 1 is the first line of an engine process, so what an earlier process left open
    /// has ended with it.
    fn began(&mut self, line: &str, start: RoundStart) {
        if start.n == 1 {
            *self = Self {
                rounds: self.rounds,
                runs: self.runs,
                ..Self::default()
            };
        }
        let (Some(id), Some(began_ms)) = (run_id(line), start.t_ms) else {
            return;
        };
        self.runs += 1;
        if self.round.is_none() {
            self.round = Some(id.clone());
            self.rounds += 1;
        }
        if self.open.is_empty() {
            self.before_ms = self.newest_ms;
        }
        self.newest_ms = Some(began_ms);
        if self.open.len() < MAX_OPEN_RUNS {
            let before_ms = self.before_ms;
            self.open.insert(
                id,
                RunSpan {
                    began_ms,
                    before_ms,
                },
            );
        }
    }

    /// The line is an end, with or without counts: the run is open no longer.
    fn ended(&mut self, line: &str) -> Option<RunSpan> {
        let id = run_id(line)?;
        self.round.take_if(|round| *round == id);
        self.open.remove(&id)
    }
}

fn run_id(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    v.get("runId")?
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= MAX_RUN_ID)
        .map(String::from)
}

/// The tokens of an end line: its time `t` and the four counts the observer writes as the engine counts a run (`inputTokens` with
/// both cache counts in it, `outputTokens`, `cacheReadTokens`, `cacheWriteTokens`). `None` for a start line, a line without the time or
/// without all four counts (an observer older than the cache counts, whose input could not be priced), a count that is not a whole number
/// or is larger than [`MAX_RUN_TOKENS`], and cache counts larger than the input they are part of. One line does not say when its run began:
/// `span` is `None` here and [`RoundsReader::poll`] fills it in.
pub fn parse_usage(line: &str) -> Option<RunUsage> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v.get("ev")?.as_str()? != "end" {
        return None;
    }
    let count = |k: &str| -> Option<u64> { v.get(k)?.as_u64().filter(|n| *n <= MAX_RUN_TOKENS) };
    let read = count("cacheReadTokens")?;
    let write = count("cacheWriteTokens")?;
    let input = count("inputTokens")?
        .checked_sub(read)?
        .checked_sub(write)?;
    Some(RunUsage {
        t_ms: v.get("t")?.as_u64()?,
        usage: Usage {
            input_tokens: input,
            output_tokens: count("outputTokens")?,
            cache_read_input_tokens: read,
            cache_write_input_tokens: write,
        },
        span: None,
    })
}

/// Reads the log to its end, at most `max_reads` reads, and hands each read to `each`. It stops
/// when a read moved nothing or found the file damaged: a read that only skipped part of an overlong line returns no line and still moved.
pub fn read_to_end(reader: &mut RoundsReader, max_reads: usize, mut each: impl FnMut(Polled)) {
    for _ in 0..max_reads {
        let before = reader.offset();
        let polled = reader.poll();
        let stop = polled.damaged || reader.offset() == before;
        each(polled);
        if stop {
            break;
        }
    }
}

/// The most reads [`follow_up_open`] makes: a log of 16 MiB with [`POLL_BYTES`] a read.
pub const OPEN_READS: usize = 64;

/// Whether the log at `path` shows a round of the engine's own loop that is open now. Its last round line is a start
/// line whose number is greater than `prompts_begun`, the count of `session/prompt`s the driver has begun in the engine
/// process that runs now. The observer counts
/// the runs of one engine process from 1, and every `session/prompt` starts at most one run, as a round of the engine's own
/// does. So at most `prompts_begun` of the runs are the driver's, and a start numbered above that count is a run no prompt
/// started: with one begun prompt a start numbered 2 or more, after one resume of the retry ladder 3 or more. A start numbered
/// up to the count may be the run of a later prompt of the driver whose end line is not written yet, and says nothing. A count
/// of 0 reads as 1: the first run of an engine process is never a round of its own. The caller's count is made against the
/// process whose runs the log numbers: it starts anew when a fresh session starts the engine anew, and goes on in a fresh
/// session that keeps the process. The goal module puts the look with [`follow_up_open_from`], which reads only the
/// lines of the engine process that runs now (issue 1045).
///
/// The log is read from its start with a reader of its own: no other reader's place moves and nothing is written. The answer is
/// yes only from a log that was read to its end: the size read of a poll found the reader's place at the file's length. It is
/// `false` whenever the log does not say so beyond doubt: no file, a file reached through a link, a damaged file, a line whose end
/// is not written yet, a read that failed, a file that was cut between the size read and the read of one poll (a part of the
/// log says nothing), or a log too long to read to its end in [`OPEN_READS`] reads. The engine's user can write the file; a
/// forged line can only make a run the user cancelled read as the user's stop, or leave it as it would read without this look.
pub fn follow_up_open(path: &std::path::Path, prompts_begun: u32) -> bool {
    follow_up_open_with(path, prompts_begun, &mut |file, buf, at| {
        file.read_at(buf, at)
    })
}

/// One read of the log's file at a place: the file, the buffer to fill and the place, to the number of bytes read. The product
/// reads the file itself ([`FileExt::read_at`]). A test hands in a read that fails or comes back short: no file can be made to
/// do that without changing it between the size read and the read of one poll, and a test that did so would race.
pub type ReadAt<'a> = &'a mut dyn FnMut(&std::fs::File, &mut [u8], u64) -> std::io::Result<usize>;

/// [`follow_up_open`] with the read of the file handed in ([`ReadAt`]).
pub fn follow_up_open_with(path: &std::path::Path, prompts_begun: u32, read: ReadAt<'_>) -> bool {
    open_from(path, 0, prompts_begun, read)
}

/// Issue 1045: [`follow_up_open`] judged by the engine process that runs now. `from` is the length the log had when that
/// process was started ([`log_len`] at the restart; 0 for the first process of a run). The log holds the lines of each
/// process in the order the processes ran, so a line before `from` was written by a process that is gone. A process that died
/// inside a round of its own leaves that round's start as the log's last line until the new process writes its first line,
/// and that start is no round of the process that runs now. So the log is read from `from` on: no line there says nothing.
/// A log shorter than `from` was cut and says nothing too.
pub fn follow_up_open_from(path: &std::path::Path, from: u64, prompts_begun: u32) -> bool {
    open_from(path, from, prompts_begun, &mut |file, buf, at| {
        file.read_at(buf, at)
    })
}

/// Issue 1045: the length of the log at `path` now, in bytes; 0 when there is no regular file reached without a link.
pub fn log_len(path: &std::path::Path) -> u64 {
    open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
    .and_then(|fd| fstat(&fd).ok())
    .filter(|st| FileType::from_raw_mode(st.st_mode) == FileType::RegularFile)
    .map_or(0, |st| u64::try_from(st.st_size).unwrap_or(0))
}

fn open_from(path: &std::path::Path, from: u64, prompts_begun: u32, read: ReadAt<'_>) -> bool {
    // The runs numbered up to this may be the runs of the driver's own prompts.
    let driver_runs = u64::from(prompts_begun.max(1));
    let mut reader = RoundsReader::new(path.to_path_buf());
    reader.offset = from;
    let mut open = false;
    for _ in 0..OPEN_READS {
        let polled = reader.poll_with(&mut *read);
        if !polled.present || polled.damaged {
            return false;
        }
        for line in &polled.lines {
            open = matches!(line, RoundLine::Start { n } if *n > driver_runs);
        }
        match reader.reach {
            // The log was read to its end. A line that is still being written is not the log's last word yet.
            Reach::End => return open && reader.partial.is_empty() && !reader.skipping,
            Reach::More => {}
            // A part of the log says nothing.
            Reach::Short | Reach::Unread => return false,
        }
    }
    false
}

/// Issue 1035: the highest run number of the engine process whose lines the log at `path` holds last, read when a fresh
/// session keeps the engine process. The observer appends the lines of every engine process of a run to one file and numbers
/// the runs of one process from 1, so the lines of the process that runs now begin at the log's last start numbered 1; the
/// answer is the highest number of a start or an end line from there.
///
/// The log is read as [`follow_up_open`] reads it: from its start, with a reader of its own, so no other reader's place moves
/// and nothing is written. The answer is a number only from a log that was read to its end. It is `None` for no file, a file
/// reached through a link, a damaged file, a line whose end is not written yet, a part of the log (a read that failed, a file
/// cut inside one poll), a log too long to read to its end in [`OPEN_READS`] reads, and a log with no start or end line. The
/// engine's user can write the file: a forged number can only raise the count of the question about an open round, which then
/// says no more often, and a run the user cancelled reads as it would without the look.
pub fn highest_run(path: &std::path::Path) -> Option<u64> {
    highest_run_with(path, &mut |file, buf, at| file.read_at(buf, at))
}

/// [`highest_run`] with the read of the file handed in ([`ReadAt`]), as [`follow_up_open_with`] has it.
pub fn highest_run_with(path: &std::path::Path, read: ReadAt<'_>) -> Option<u64> {
    let mut reader = RoundsReader::new(path.to_path_buf());
    let mut highest = None::<u64>;
    for _ in 0..OPEN_READS {
        let polled = reader.poll_with(&mut *read);
        if !polled.present || polled.damaged {
            return None;
        }
        for line in &polled.lines {
            let n = match line {
                // The first line an engine process writes: the numbers of the process before count no more.
                RoundLine::Start { n: 1 } => {
                    highest = Some(1);
                    continue;
                }
                RoundLine::Start { n } => *n,
                RoundLine::End(end) => end.n,
            };
            highest = Some(highest.map_or(n, |h| h.max(n)));
        }
        match reader.reach {
            Reach::End => {
                return highest.filter(|_| reader.partial.is_empty() && !reader.skipping);
            }
            Reach::More => {}
            Reach::Short | Reach::Unread => return None,
        }
    }
    None
}

/// How the last poll of a reader stood to the end of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    /// No read was made and the end was not seen: the reader is new, or the poll found no file, no log or a damaged one.
    Unread,
    /// The size read found the reader's place at the file's length: nothing was left to read.
    End,
    /// The read took every byte it asked for, and the file may hold more.
    More,
    /// The read failed, or it took fewer bytes than the size read before it had promised: the file was cut between the two.
    Short,
}

/// Issue 1410, the identity read: what a start or an end line says of the user messages the run carried. The observer names the ids of the
/// harness's marks in the run's input (`messageIds`) on both lines of the run, with the run's id; an end line also says how the run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunNamed {
    /// An end line (otherwise a start line).
    pub end: bool,
    /// The engine's word for the end of the run as the line writes it (empty when it has none); only an end line's says how a run ended.
    pub status: String,
    /// The model calls of the run (an end line; 0 when it has none).
    pub iterations: u32,
    /// The ids the line names, at most [`MAX_NAMED_IDS`], each of letters and digits and at most 64 long; others are left out.
    pub ids: Vec<String>,
}

/// The most message ids one line is believed to name (the observer writes at most 32).
pub const MAX_NAMED_IDS: usize = 32;

/// Issue 1410: the messages a start or an end line names ([`RunNamed`]); `None` for a line that names none or is no round line.
pub fn parse_named(line: &str) -> Option<RunNamed> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let end = match v.get("ev")?.as_str()? {
        "start" => false,
        "end" => true,
        _ => return None,
    };
    let ids: Vec<String> = v
        .get("messageIds")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| {
            !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .take(MAX_NAMED_IDS)
        .map(String::from)
        .collect();
    if ids.is_empty() {
        return None;
    }
    Some(RunNamed {
        end,
        status: v
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        iterations: v
            .get("iterations")
            .and_then(Value::as_u64)
            .map_or(0, |i| u32::try_from(i).unwrap_or(u32::MAX)),
        ids,
    })
}

/// One line of the log, or `None` for anything that is not a start or an end line.
pub fn parse_line(line: &str) -> Option<RoundLine> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let obj = v.as_object()?;
    let n = obj.get("n")?.as_u64()?;
    match obj.get("ev")?.as_str()? {
        "start" => Some(RoundLine::Start { n }),
        "end" => Some(RoundLine::End(RoundEnd {
            n,
            status: obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            iterations: obj
                .get("iterations")
                .and_then(Value::as_u64)
                .map_or(0, |i| u32::try_from(i).unwrap_or(u32::MAX)),
            text: obj
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(MAX_TEXT_CHARS)
                .collect(),
            error: obj
                .get("error")
                .and_then(Value::as_str)
                .map(|e| e.split_whitespace().collect::<Vec<_>>().join(" ")),
        })),
        _ => None,
    }
}

/// The last non-empty line of `text`, trimmed.
pub fn last_line(text: &str) -> Option<&str> {
    text.lines().rev().map(str::trim).find(|l| !l.is_empty())
}

/// The last line of a round when it starts with `BLOCKED:` (the pack's way to end a run that cannot go on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedLine {
    /// The whole line, lower case: two rounds are the same when the keys are equal.
    pub key: String,
    /// The line as written, whole, for words a person reads (issue 1104: the detail that quotes it fits it to its own room).
    pub shown: String,
}

pub fn blocked_line(text: &str) -> Option<BlockedLine> {
    let line = last_line(text)?;
    line.starts_with("BLOCKED:").then(|| BlockedLine {
        key: line.to_lowercase(),
        shown: line.to_string(),
    })
}

/// Issue 1338: whether a `BLOCKED:` line names options the person can choose between. True when the line
/// 1. names the path of a regular file that is in the run's decisions folder now (`<records>/decisions/<name>`, `records` the run's records
///    folder, `.ham` by default; `None` when the records are off, and then no path counts). A word counts once backticks, quotes and brackets
///    around it and the punctuation after it are taken away; a link is not followed and a name with a `/` past the folder does not count;
/// 2. names at least two different option labels, `option A` and `option B` or `option 1` and `option 2` (any case, a label is one letter
///    or one to three digits); or
/// 3. holds the word `either` with ` or ` after it.
///
/// Pure but for the look at the folder (no file is read).
pub fn names_options(line: &str, repo: &std::path::Path, records: Option<&str>) -> bool {
    names_a_record(line, repo, records) || two_option_labels(line) || either_or(line)
}

fn names_a_record(line: &str, repo: &std::path::Path, records: Option<&str>) -> bool {
    let Some(base) = records else {
        return false;
    };
    let folder = format!("{}/decisions/", base.trim_end_matches('/'));
    line.split_whitespace().any(|word| {
        let word = word
            .trim_start_matches(['`', '"', '\'', '(', '[', '<'])
            .trim_end_matches(['`', '"', '\'', ')', ']', '>', '.', ',', ';', ':', '!', '?']);
        let Some(name) = word.strip_prefix(&folder) else {
            return false;
        };
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return false;
        }
        std::fs::symlink_metadata(repo.join(&folder).join(name))
            .is_ok_and(|m| m.file_type().is_file())
    })
}

fn two_option_labels(line: &str) -> bool {
    let lower = line.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut labels: Vec<&str> = words
        .windows(2)
        .filter(|w| w[0] == "option")
        .map(|w| w[1])
        .filter(|l| {
            (l.len() == 1 && l.chars().all(|c| c.is_ascii_alphabetic()))
                || (l.len() <= 3 && l.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    labels.sort_unstable();
    labels.dedup();
    labels.len() >= 2
}

fn either_or(line: &str) -> bool {
    let lower = line.to_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("either") {
        let at = from + i;
        let end = at + "either".len();
        let starts_word = lower[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let ends_word = lower[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if starts_word && ends_word && lower[end..].contains(" or ") {
            return true;
        }
        from = end;
    }
    false
}

/// The last millisecond the four-digit year of RFC 3339 can write (9999-12-31T23:59:59.999Z).
const LAST_RFC3339_MS: u64 = 253_402_300_799_999;

/// An engine time of the rounds log (milliseconds since the epoch) as RFC 3339 in whole seconds; `None` past the year 9999.
fn rfc3339_of_ms(ms: u64) -> Option<String> {
    if ms > LAST_RFC3339_MS {
        return None;
    }
    i64::try_from(ms / 1_000).ok().map(rfc3339_of_unix)
}

/// Issue 1110: the rounds of the goal loop as the worker read them in the rounds log, for the run's summary (`DirectSummary.goalRounds`):
/// the rounds a prompt of the harness started and the rounds the goal plugin started by itself. Every read of the log comes here (the
/// goal hook's `note_rounds`), and the reader reads each line once. A start line opens a round of its engine process (a start numbered 1,
/// and the first start read, opens a process); an end line closes the newest KEPT round of its number in the process, which is not the
/// round it ended when a newer round of that number is no longer kept; an end whose start was not read stands alone, unless its process
/// has rounds that are no longer kept: then it is dropped, as it may be the end of one of them; a second end of one round is not read again.
///
/// The log is the engine user's file and nothing bounds its length, so the collector keeps only what the summary can list: the first
/// [`HEAD_ROUNDS`] rounds, the newest [`TAIL_ROUNDS`] after them, and a count of the rounds between (the summary's `leftOut`). An end
/// line looks only at the rounds kept: it matches the newest kept round of its number, and an end with no start is dropped once its
/// process has rounds that are no longer kept. This keeps the list bounded; it is a rule of thumb, not an exact match of each end.
#[derive(Debug, Default)]
pub struct RoundsSeen {
    /// The first rounds read, at most [`HEAD_ROUNDS`].
    first: Vec<DirectGoalRound>,
    /// The newest rounds read after them, at most [`TAIL_ROUNDS`].
    last: VecDeque<DirectGoalRound>,
    /// The rounds read between the two that are no longer kept.
    left_out: u64,
    /// The engine process of the newest round no longer kept; 0 while every round is kept.
    left_out_process: u32,
    process: u32,
    /// Issue 1110 (protocol 1.75.0): the rounds (process, number) the last read ended, for [`Self::note_changed`].
    ended: Vec<(u32, u64)>,
}

/// The newest rounds [`RoundsSeen`] keeps after the first ones: the summary lists as many ([`MAX_DIRECT_ATTEMPTS`], as for the tries).
pub const TAIL_ROUNDS: usize = MAX_DIRECT_ATTEMPTS / 2;
/// The first rounds [`RoundsSeen`] keeps.
pub const HEAD_ROUNDS: usize = MAX_DIRECT_ATTEMPTS - TAIL_ROUNDS;

impl RoundsSeen {
    pub fn read(&mut self, polled: &Polled) {
        self.ended.clear();
        let (mut starts, mut ends) = (polled.starts.iter(), polled.ends.iter());
        for line in &polled.lines {
            match line {
                RoundLine::Start { .. } => {
                    let Some(start) = starts.next() else {
                        continue;
                    };
                    if start.n == 1 || self.process == 0 {
                        self.process += 1;
                    }
                    self.keep(DirectGoalRound {
                        process: self.process,
                        n: start.n,
                        started_at: start.t_ms.and_then(rfc3339_of_ms),
                        ended_at: None,
                        status: None,
                        iterations: None,
                        changed_files: None,
                    });
                }
                RoundLine::End(e) => {
                    let Some(ended) = ends.next() else {
                        continue;
                    };
                    self.process = self.process.max(1);
                    let process = self.process;
                    let ended_at = ended.t_ms.and_then(rfc3339_of_ms);
                    let status: String = e.status.chars().take(MAX_DIRECT_DETAIL_CHARS).collect();
                    let open = self
                        .last
                        .iter_mut()
                        .rev()
                        .chain(self.first.iter_mut().rev())
                        .take_while(|r| r.process == process)
                        .find(|r| r.n == e.n);
                    match open {
                        Some(r) if r.status.is_some() => {}
                        Some(r) => {
                            r.ended_at = ended_at;
                            r.status = Some(status);
                            r.iterations = Some(e.iterations);
                            self.ended.push((process, e.n));
                        }
                        // The process has rounds that are no longer kept: the end may be one of theirs, so it is dropped.
                        None if self.left_out_process == process => {}
                        None => {
                            self.keep(DirectGoalRound {
                                process,
                                n: e.n,
                                started_at: None,
                                ended_at,
                                status: Some(status),
                                iterations: Some(e.iterations),
                                changed_files: None,
                            });
                            self.ended.push((process, e.n));
                        }
                    }
                }
            }
        }
    }

    /// A round in the order read: among the first ones while they are fewer than [`HEAD_ROUNDS`], else among the newest ones, whose
    /// oldest is counted as left out once they are more than [`TAIL_ROUNDS`].
    fn keep(&mut self, round: DirectGoalRound) {
        if self.first.len() < HEAD_ROUNDS {
            self.first.push(round);
            return;
        }
        self.last.push_back(round);
        if self.last.len() > TAIL_ROUNDS
            && let Some(old) = self.last.pop_front()
        {
            self.left_out = self.left_out.saturating_add(1);
            self.left_out_process = old.process;
        }
    }

    /// Issue 1110 (protocol 1.75.0): `files`, the count the worker made when it read the tree after the last read, goes to the round that
    /// read ended, when it ended exactly one; a read that ended two or more measured the tree once for all of them, and gives none of them a
    /// count. Each read's rounds take one count at most.
    pub fn note_changed(&mut self, files: Option<u32>) {
        let ended = std::mem::take(&mut self.ended);
        let [(process, n)] = ended.as_slice() else {
            return;
        };
        if let Some(r) = self
            .last
            .iter_mut()
            .rev()
            .chain(self.first.iter_mut().rev())
            .find(|r| r.process == *process && r.n == *n && r.status.is_some())
        {
            r.changed_files = files;
        }
    }

    /// How many rounds the collector holds: at most [`MAX_DIRECT_ATTEMPTS`].
    pub fn kept(&self) -> usize {
        self.first.len() + self.last.len()
    }

    /// The rounds the summary lists: none for a log that held no round; past [`MAX_DIRECT_ATTEMPTS`] the first and the last ones, as for the
    /// tries, with how many were left out between them.
    pub fn listed(&self) -> Option<DirectGoalRounds> {
        if self.first.is_empty() {
            return None;
        }
        let rounds = self.first.iter().chain(&self.last).cloned().collect();
        let left_out = u32::try_from(self.left_out).unwrap_or(u32::MAX);
        Some(DirectGoalRounds { rounds, left_out })
    }
}

/// What one read of the log found.
#[derive(Debug, Default)]
pub struct Polled {
    /// The file exists and is a regular file that was not reached through a link.
    pub present: bool,
    pub lines: Vec<RoundLine>,
    /// The tokens of the end lines among them that carry counts ([`parse_usage`]), in the order read.
    pub usage: Vec<RunUsage>,
    /// The start lines among them with the engine's time of each ([`parse_start`]), in the order read.
    pub starts: Vec<RoundStart>,
    /// The end lines among them with the engine's time of each ([`parse_ended`]), in the order read.
    pub ends: Vec<RoundEnded>,
    /// Issue 1410: the start and end lines among them that name user messages ([`parse_named`]), in the order read.
    pub named: Vec<RunNamed>,
    /// Lines in this read that were not round lines or were too long.
    pub bad_lines: u32,
    /// The file shrank or is another file than the one first read: nothing it says is trusted from then on.
    pub damaged: bool,
}

/// Reads the log a piece at a time, keeping its place.
#[derive(Debug)]
pub struct RoundsReader {
    path: PathBuf,
    offset: u64,
    /// The start of a line whose end has not been written yet.
    partial: Vec<u8>,
    /// Inside a line longer than [`MAX_LINE`]: skip to the next newline.
    skipping: bool,
    /// Device and inode of the file first read.
    identity: Option<(u64, u64)>,
    damaged: bool,
    /// How the last poll stood to the end of the file.
    reach: Reach,
    /// Issue 1290: the runs begun and not ended in what was read so far.
    open: OpenRuns,
}

impl RoundsReader {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            partial: Vec::new(),
            skipping: false,
            identity: None,
            damaged: false,
            reach: Reach::Unread,
            open: OpenRuns::default(),
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Issue 894: the rounds begun in what was read so far, the run of a prompt too.
    pub fn rounds_begun(&self) -> u64 {
        self.open.rounds
    }

    /// Issue 894: the runs begun in what was read so far, those of helper agents too.
    pub fn runs_begun(&self) -> u64 {
        self.open.runs
    }

    /// Issue 894: a round begun in what was read so far has not ended.
    pub fn round_open(&self) -> bool {
        self.open.round.is_some()
    }

    /// Issue 894: the open round is of a session that is over: the next run that begins is a round.
    pub fn leave_round(&mut self) {
        self.open.round = None;
    }

    /// How far the file has been read, in bytes.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The file is there and is a regular file reached without a link (it has not been read).
    pub fn exists(&self) -> bool {
        open(
            &self.path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()
        .and_then(|fd| fstat(&fd).ok())
        .is_some_and(|st| FileType::from_raw_mode(st.st_mode) == FileType::RegularFile)
    }

    /// The new complete lines since the last call, at most [`POLL_BYTES`] bytes of them.
    pub fn poll(&mut self) -> Polled {
        self.poll_with(&mut |file, buf, at| file.read_at(buf, at))
    }

    /// [`Self::poll`] with the read of the file handed in ([`ReadAt`]).
    pub fn poll_with(&mut self, read: ReadAt<'_>) -> Polled {
        self.reach = Reach::Unread;
        let mut out = Polled {
            damaged: self.damaged,
            ..Polled::default()
        };
        let Ok(fd) = open(
            &self.path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            return out;
        };
        let Ok(st) = fstat(&fd) else {
            return out;
        };
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return out;
        }
        out.present = true;
        if self.damaged {
            return out;
        }
        let identity: (u64, u64) = (st.st_dev, st.st_ino);
        let len = u64::try_from(st.st_size).unwrap_or(0);
        match self.identity {
            None => self.identity = Some(identity),
            Some(first) if first != identity => {
                self.damaged = true;
                out.damaged = true;
                return out;
            }
            Some(_) => {}
        }
        if len < self.offset {
            self.damaged = true;
            out.damaged = true;
            return out;
        }
        if len == self.offset {
            self.reach = Reach::End;
            return out;
        }
        let want =
            usize::try_from((len - self.offset).min(POLL_BYTES as u64)).unwrap_or(POLL_BYTES);
        let mut buf = vec![0u8; want];
        let file = std::fs::File::from(fd);
        let Ok(got) = read(&file, &mut buf, self.offset) else {
            self.reach = Reach::Short;
            return out;
        };
        // A read never takes more than it asked for.
        let got = got.min(want);
        self.reach = if got == want {
            Reach::More
        } else {
            Reach::Short
        };
        buf.truncate(got);
        self.offset += got as u64;
        for chunk in buf.split_inclusive(|b| *b == b'\n') {
            let complete = chunk.ends_with(b"\n");
            if self.skipping {
                if complete {
                    self.skipping = false;
                }
                continue;
            }
            self.partial.extend_from_slice(chunk);
            if self.partial.len() > MAX_LINE {
                self.partial.clear();
                out.bad_lines += 1;
                self.skipping = !complete;
                continue;
            }
            if !complete {
                continue;
            }
            let line = std::mem::take(&mut self.partial);
            let text = String::from_utf8_lossy(&line);
            if text.trim().is_empty() {
                continue;
            }
            match parse_line(&text) {
                Some(l) => {
                    if matches!(l, RoundLine::End(_)) {
                        let span = self.open.ended(&text);
                        if let Some(u) = parse_usage(&text) {
                            out.usage.push(RunUsage { span, ..u });
                        }
                    }
                    if matches!(l, RoundLine::Start { .. })
                        && let Some(s) = parse_start(&text)
                    {
                        self.open.began(&text, s);
                        out.starts.push(s);
                    }
                    if matches!(l, RoundLine::End(_))
                        && let Some(e) = parse_ended(&text)
                    {
                        out.ends.push(e);
                    }
                    if let Some(n) = parse_named(&text) {
                        out.named.push(n);
                    }
                    out.lines.push(l);
                }
                None => out.bad_lines += 1,
            }
        }
        out
    }
}
