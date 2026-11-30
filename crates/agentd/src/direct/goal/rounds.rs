//! The rounds log of the goal loop: one JSON line when an engine run starts and one when it ends, written by the observer
//! plugin into the engine's data directory. The goal plugin queues its follow-up prompts itself, so those runs have no `session/prompt`
//! response; this file is the only place that shows where each round begins and ends and how it ended.
//!
//! The engine user can write the file, so it is read as untrusted data: opened without following a link, never more than a bounded piece at
//! a time, each line bounded, and a file that shrank or changed identity is "damaged" (the supervisor then falls back to the ACP stream, the
//! silence watchdog and the deadline). It steers and measures the loop; the done claim rests on the ACP stream, which the model cannot write.

use harness_protocol::common::Usage;
use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use serde_json::Value;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

/// The most bytes one poll reads.
pub const POLL_BYTES: usize = 256 * 1024;
/// The longest line kept; a longer one is counted as bad and skipped to its end.
pub const MAX_LINE: usize = 64 * 1024;
/// The most characters of a round's final text kept (the observer writes at most 1,500).
pub const MAX_TEXT_CHARS: usize = 2000;
/// The most characters of a blocked line shown in words a person reads.
pub const SHOWN_CHARS: usize = 120;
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

/// The tokens one engine run spent, from its end line: when the run ended, by the engine's clock, in milliseconds since the epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunUsage {
    pub t_ms: u64,
    /// Input without the cache tokens, as the run's usage is kept everywhere else.
    pub usage: Usage,
}

/// The tokens of an end line: its time `t` and the four counts the observer writes as the engine counts a run (`inputTokens` with
/// both cache counts in it, `outputTokens`, `cacheReadTokens`, `cacheWriteTokens`). `None` for a start line, a line without the time or
/// without all four counts (an observer older than the cache counts, whose input could not be priced), a count that is not a whole number
/// or is larger than [`MAX_RUN_TOKENS`], and cache counts larger than the input they are part of.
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
/// session that keeps the process.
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
    // The runs numbered up to this may be the runs of the driver's own prompts.
    let driver_runs = u64::from(prompts_begun.max(1));
    let mut reader = RoundsReader::new(path.to_path_buf());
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
    /// The start of the line as written, for words a person reads.
    pub shown: String,
}

pub fn blocked_line(text: &str) -> Option<BlockedLine> {
    let line = last_line(text)?;
    line.starts_with("BLOCKED:").then(|| BlockedLine {
        key: line.to_lowercase(),
        shown: line.chars().take(SHOWN_CHARS).collect(),
    })
}

/// What one read of the log found.
#[derive(Debug, Default)]
pub struct Polled {
    /// The file exists and is a regular file that was not reached through a link.
    pub present: bool,
    pub lines: Vec<RoundLine>,
    /// The tokens of the end lines among them that carry counts ([`parse_usage`]), in the order read.
    pub usage: Vec<RunUsage>,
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
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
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
                    if matches!(l, RoundLine::End(_))
                        && let Some(u) = parse_usage(&text)
                    {
                        out.usage.push(u);
                    }
                    out.lines.push(l);
                }
                None => out.bad_lines += 1,
            }
        }
        out
    }
}
