//! What a round that changed no file brought (issue 1439): the reader behind [`News`], which the goal machine weighs before it ends a run for
//! rounds without a changed file. It reads what agentd sees anyway: the tool calls on the wire (as [`watch`](super::watch) reads them) and
//! the lifecycle records.
//!
//! A line of an answer is new when no earlier answer of the run had it and it says something beside the words of its call that was not said
//! before. A line the engine wrote itself since the last changed file (the input of a call, the text of an edit) is one it had seen, and so is a
//! line of the lifecycle records that they held at the last round, numbers left out ([`record_key`]). What it wrote in the round after a changed
//! file is let go when that round ends: it can be that file, heard late ([`Reader::files_same`]). These are news every time:
//!
//! - an answer with at least [`MIN_NEW_LINES`] new lines; or a shorter one with a new line, of a call that succeeded and was not made before
//!   (two calls that differ only in how many lines they take, how long they wait or how they describe themselves are one call, [`call_key`]);
//! - a check of the goal card (a call whose input holds the command a numbered line names) with a result it did not have since the last
//!   changed file, at most [`RESULTS_MAX`] results for each check between two changed files.
//!
//! These are news in at most [`RESULTS_MAX`] rounds between two changed files, each kind on its own count, and a round with other news uses none:
//!
//! - any other answer with a new line: a repeated call whose short answer changed, a new call that failed with a short error, a call that
//!   chose another of its own words (`... && echo yes || echo no`);
//! - an answer with no new line that this call did not give before: a new call with an answer seen before;
//! - a line in the lifecycle records they did not hold before, its numbers left out.
//!
//! Past that bound they are told as [`Over`], and the stop says that only they changed.
//!
//! What was read is forgotten when the engine starts a new session or its conversation was shortened ([`Reader::forget`]), at most
//! [`RESULTS_MAX`] times between two changed files; the counts above stay.
//!
//! What differs between two runs of one command with one result is left out of the lines ([`settled`]): durations, clock times, dates,
//! progress counters, addresses, hashes, thread numbers and names under `/tmp`. The answer of a call that writes a file is no news: the tree and
//! the records say what it changed. Neither is the answer of a helper agent, a model's words as the text of a round is. The calls a helper makes
//! are read like any other where the engine shows them (`GoalEngine::delegate_tool` in `crate::engine::goal` says which engine does). The limit: output of
//! three lines or more that is different each time for another reason reads as new, and so does the answer of a call that is worded differently each time, succeeds and prints something else each time.
//!
//! A round that only waited (issue 1508, [`wait`](super::wait)), or that started nothing while a command works, brings no news and uses no bound,
//! whatever its look printed.
//!
//! Pure but for [`record_lines`] and the clock that times the calls. The engine's answers are data: only hashes of them are kept.

use super::machine::{News, Over};
use super::wait::{Round, WAITED_MIN, waits_for};
use super::watch::{MIN_NEW_LINES, WireTools, answer_texts};
use crate::direct::snapshot::read_regular_nofollow;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Instant;

/// The most hashes a set keeps. A full set starts empty again: what is repeated then reads as new once, and no real work is ended.
const SEEN_MAX: usize = 1_000_000;
/// The most calls that wait for their answer; past it the ones that wait are forgotten.
const OPEN_MAX: usize = 1024;
/// The most lines of one answer that are read.
const LINES_MAX: usize = 5_000;
/// The most results of one check that are news between two changed files, and the most rounds that short answers, known answers or new record
/// lines alone are news in: output that is never the same twice is no endless news.
pub const RESULTS_MAX: usize = 5;
/// The most files and folders, and the most bytes, of the lifecycle records one read takes.
const RECORD_ENTRIES_MAX: usize = 10_000;
const RECORD_BYTES_MAX: usize = 4 << 20;

static UNSETTLED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2}(?:[.,]\d+)?)?Z?)?",
        r"|\b\d{1,2}:\d{2}(?::\d{2}(?:[.,]\d+)?)?\b",
        r"|\b\d+(?:\.\d+)?\s?(?:ms|µs|us|ns|seconds?|secs?|minutes?|mins?|hours?|s|m|h)\b",
        r"|\(\s*\d+/\d+\)|\(\d{3,}\)|0x[0-9a-fA-F]+|/tmp/[^\s/:]+",
    ))
    .ok()
});

/// A hash as git and the build tools print it. The regex crate has no look-around, so [`settled`] keeps a match that lacks a digit or a letter:
/// a word or a count.
static HASH: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\b[0-9a-f]{7,64}\b").ok());

/// `line` without what differs between two runs of one command, on single spaces.
fn settled(line: &str) -> String {
    let mut text = std::borrow::Cow::Borrowed(line);
    if let Some(re) = &*UNSETTLED {
        text = re.replace_all(line, "#");
    }
    if let Some(re) = &*HASH {
        let short = |m: &regex::Captures<'_>| {
            let digit = |c: char| c.is_ascii_digit();
            let mixed = m[0].contains(digit) && !m[0].chars().all(digit);
            if mixed { "#" } else { &m[0] }.to_string()
        };
        text = re.replace_all(&text, short).into_owned().into();
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// [`settled`] with every number left out: a run log that repeats a line with the next cycle number says nothing new.
fn unnumbered(line: &str) -> String {
    let mut out = String::new();
    for c in settled(line).chars() {
        if !c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('#') {
            out.push('#');
        }
    }
    out
}

/// A line of the lifecycle records as it is compared: [`unnumbered`], without the line number or the diff mark a tool prints before it.
fn record_key(line: &str) -> String {
    unnumbered(line.trim_start_matches(|c: char| c.is_ascii_digit() || "|+-:> \t".contains(c)))
}

/// `line` without the line number or the diff mark a tool prints before it.
/// A number that only a space follows is a part of the line (`12 files left`).
fn unmarked(line: &str) -> &str {
    let mark = |c: char| "|+-:>\t".contains(c);
    let rest = line.trim_start();
    let text = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    if text.trim_start_matches(' ').starts_with(mark) {
        text.trim_start_matches(|c: char| mark(c) || c == ' ')
    } else {
        rest
    }
}

/// `text` with the line breaks and tabs a program's text writes as `\n` and `\t`.
fn unescaped(text: &str) -> String {
    text.replace("\\n", "\n")
        .replace("\\r", " ")
        .replace("\\t", " ")
}

/// How long `sleep` and `timeout` wait, and the options of `head` and `tail`.
static LIMITS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(sleep|timeout)(?:\s+-\S+)*\s+\d+(?:\.\d+)?[smhd]?\b",
        r"|\b(head|tail)(?:\s+-[^\s;|&]+(?:\s+\+?\d+(?:[\s;|&]|$))?)+",
    ))
    .ok()
});

/// A call as it is compared with others: how many lines `head` and `tail` take and how long `sleep` and `timeout` wait is no part of it. So
/// `tail -n 20 a.log` and `tail -n 21 a.log` are one call; `grep -c 404 a.log` and `grep -c 500 a.log` are two.
fn call_key(asked: &str) -> u64 {
    let text = match &*LIMITS {
        Some(re) => re.replace_all(asked, "$1$2 #"),
        None => asked.into(),
    };
    hash_of(&text.split_whitespace().collect::<Vec<_>>())
}

/// A line `git commit` prints about the commit it made: the tree and the records say what changed.
fn of_a_commit(line: &str) -> bool {
    let line = line.trim();
    (line.starts_with('[') && line.contains("] "))
        || line.contains(" file changed")
        || line.contains(" files changed")
        || ["create mode ", "delete mode ", "rename ", "rewrite "]
            .iter()
            .any(|w| line.starts_with(w))
}

/// The words of a text: its runs of letters, digits and `_`.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
}

fn hash_of(v: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Adds `v` to `set`; true when it was not there.
fn first_seen(set: &mut HashSet<u64>, v: u64) -> bool {
    if set.len() >= SEEN_MAX {
        set.clear();
    }
    set.insert(v)
}

/// Every string of a JSON value, in order.
fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(m) => m.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

/// What a call asked.
#[derive(Clone, Debug, Default)]
struct Asked {
    /// The strings of its input, one on each line; its title when it has none.
    text: String,
    /// [`call_key`] of them without the call's own description, which can change while the command stays.
    key: u64,
    /// Issue 1508: the commands it runs (empty for a tool that only reads), and its begin.
    command: Option<String>,
    began: Option<Instant>,
    /// A round ended while it had no answer, and it counted there.
    counted: bool,
}

impl Asked {
    fn of(text: String) -> Self {
        let mut asked = Self::default();
        (asked.key, asked.text) = (call_key(&text), text);
        asked
    }

    /// The input of an update; `None` when it carries no string.
    fn in_update(u: &Value) -> Option<Self> {
        let input = u.get("rawInput")?;
        let joined = |v: &Value| {
            let mut out = Vec::new();
            strings(v, &mut out);
            out.join("\n")
        };
        let mut asked = Self::of(joined(input));
        if asked.text.is_empty() {
            return None;
        }
        // An input with a switch in it (`background: true`) is no command that is known.
        let switch = |m: &serde_json::Map<_, _>| m.values().any(|v| v == &Value::Bool(true));
        let commands = input.get("commands").or_else(|| input.get("command"));
        asked.command = commands
            .filter(|_| !input.as_object().is_some_and(switch))
            .map(joined);
        let mut bare = input.clone();
        if bare
            .as_object_mut()
            .is_some_and(|m| m.remove("description").is_some())
        {
            let bare = joined(&bare);
            if !bare.is_empty() {
                asked.key = call_key(&bare);
            }
        }
        Some(asked)
    }
}

/// The commands the numbered lines `checks` of a goal card name: the first text between back quotes of each.
pub fn commands_of(checks: &str) -> Vec<String> {
    checks
        .lines()
        .filter_map(|l| l.split('`').nth(1))
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
        .collect()
}

/// What the round brought so far, before the bounds.
#[derive(Debug, Default)]
struct Brought {
    answers: bool,
    checks: bool,
    /// A check had yet another result past its bound.
    checks_over: bool,
    /// Such a result had three lines or more.
    checks_long: bool,
    /// A helper agent answered.
    helpers: bool,
    short: bool,
    known: bool,
    records: bool,
}

/// The rounds each bounded kind was the news of since the last changed file.
#[derive(Debug, Default)]
struct Used {
    short: usize,
    known: usize,
    records: usize,
    forgets: usize,
}

/// Uses one of [`RESULTS_MAX`] when one is left.
fn uses(n: &mut usize) -> bool {
    let left = *n < RESULTS_MAX;
    *n += usize::from(left);
    left
}

/// What the engine was told and wrote itself; a new session and a shortened conversation begin without it.
#[derive(Debug, Default)]
struct Memory {
    /// The calls made ([`call_key`]).
    asked: HashSet<u64>,
    lines: HashSet<u64>,
    /// What the lines said beside the words of their calls.
    said: HashSet<u64>,
    /// The answers each call gave ([`call_key`]).
    given: HashSet<u64>,
    /// The lines the engine wrote: the inputs of its calls and the texts of its edits.
    written: HashSet<u64>,
}

impl Memory {
    /// The engine wrote `text`: its lines, and the texts between quotes in it (`echo "..." >> notes`). A line of one word is left out: it is a path or
    /// a name as often as a note, and a search that finds it gives an answer.
    fn wrote(&mut self, text: &str) {
        if text.is_empty() || !first_seen(&mut self.written, hash_of(&("whole", text))) {
            return;
        }
        let text = unescaped(text);
        let pieces = text.split(['"', '\'']).flat_map(str::lines);
        for line in text.lines().take(LINES_MAX).chain(pieces.take(LINES_MAX)) {
            let line = settled(line);
            if line.contains(' ') {
                first_seen(&mut self.written, hash_of(&line));
            }
        }
    }

    /// `line` (its [`settled`] form is `text`) is one the engine wrote, also behind a line number or a diff mark.
    fn is_written(&self, line: &str, text: &str) -> bool {
        self.written.contains(&hash_of(&text))
            || self.written.contains(&hash_of(&settled(unmarked(line))))
    }
}

/// The size of the engine's model calls, from the token counts of the session (`_meta.harness.sessionUsage`, sent after each call): the one sign
/// of a shortened conversation in the rounds a goal plugin starts itself, which have no prompt whose answer could report it.
#[derive(Debug, Default)]
struct Sizes {
    total: Option<u64>,
    last: Option<u64>,
    /// The helper-agent calls that are open: a helper's calls are in the counts, with a conversation of their own.
    helpers: HashSet<String>,
    /// A shortened conversation was seen here that no answer of a prompt has reported yet.
    seen: bool,
}

impl Sizes {
    /// The session's input tokens are `total` now; true when the last call's input was more than a quarter smaller than the one before.
    fn call(&mut self, total: u64) -> bool {
        let size = self.total.and_then(|t| total.checked_sub(t));
        self.total = Some(total);
        if !self.helpers.is_empty() {
            self.last = None;
            return false;
        }
        let Some(size) = size.filter(|s| *s > 0) else {
            return false;
        };
        let before = self.last.replace(size);
        before.is_some_and(|b| size < b - b / 4)
    }
}

/// What the run has seen so far, and what it brought since the last [`Reader::take`].
#[derive(Debug, Default)]
pub struct Reader {
    /// The calls that wait for their answer.
    calls: HashMap<String, Asked>,
    memory: Memory,
    records: HashSet<u64>,
    checks: Vec<String>,
    /// The results of each check since the last changed file.
    results: HashMap<String, HashSet<u64>>,
    brought: Brought,
    used: Used,
    sizes: Sizes,
    /// A file changed as the last round ended: a write heard now can be a part of that change ([`Self::files_same`]).
    late: bool,
    /// Issue 1508: the calls of the round, the results of the checks as it began, and the program of the last command.
    round: Round,
    before: HashMap<String, HashSet<u64>>,
    pub look: Option<&'static str>,
    /// Issue 1508: a command the run started works as the round ends, so a round that starts nothing is neutral.
    pub held: bool,
}

impl Reader {
    /// One `session/update` of the engine (`u` is the update itself).
    pub fn update(&mut self, u: &Value, tools: WireTools<'_>) {
        self.look_for_shortening(u);
        let id = match u.get("toolCallId") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => return,
        };
        let word = |k: &str| u.get(k).and_then(Value::as_str);
        let input = Asked::in_update(u);
        if let Some(input) = &input {
            self.memory.wrote(&input.text);
        }
        for block in u
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(text) = block.get("newText").and_then(Value::as_str) {
                self.memory.wrote(text);
            }
        }
        if matches!(word("status"), Some(s) if !matches!(s, "pending" | "in_progress")) {
            self.brought.helpers |= self.sizes.helpers.remove(&id);
        }
        match word("sessionUpdate") {
            Some("tool_call") => {
                let title = word("title").unwrap_or("");
                let completion =
                    !tools.completion.is_empty() && title.starts_with(tools.completion);
                let helper = tools.delegate.is_some_and(|t| tools.title.calls(title, t));
                if helper && matches!(word("status"), Some("completed" | "failed")) {
                    self.brought.helpers = true;
                } else if helper {
                    self.sizes.helpers.insert(id.clone());
                }
                if completion
                    || helper
                    || matches!(word("kind"), Some("edit" | "delete" | "move" | "write"))
                {
                    self.round.work |= !completion;
                    return;
                }
                if self.calls.len() >= OPEN_MAX {
                    self.calls.clear();
                }
                let mut asked = input.unwrap_or_else(|| Asked::of(title.to_string()));
                let reads = matches!(word("kind"), Some("read" | "search" | "fetch" | "think"));
                asked.command = asked.command.or(reads.then(String::new));
                asked.began = Some(super::now());
                self.calls.insert(id.clone(), asked);
            }
            Some("tool_call_update") => {
                // A wire that tells the input late names it with the first running update.
                if let (Some(asked), Some(mut input)) = (self.calls.get_mut(&id), input) {
                    let known = asked.began.filter(|_| asked.command.is_some());
                    input.began = known.or_else(|| Some(super::now()));
                    input.counted = asked.counted;
                    input.command = input.command.or_else(|| asked.command.take());
                    *asked = input;
                }
            }
            _ => return,
        }
        if matches!(word("status"), Some("completed" | "failed"))
            && let Some(asked) = self.calls.remove(&id)
        {
            let command = asked.command.as_deref();
            // What did more than wait counted where it was open.
            if !asked.counted || command.and_then(waits_for).is_some() {
                self.round.call_ended(command, asked.began, super::now());
            }
            if let Some((texts, ok)) = answer_texts(u, tools.title.input_is_late()) {
                self.answered(&asked, &texts, ok);
            }
        }
    }

    /// The signs of a shortened conversation an update carries: the engine says it, or its token counts show it.
    fn look_for_shortening(&mut self, u: &Value) {
        let said = crate::engine::goal::says_shortened(u);
        let shrank = crate::acp::read_session_usage(u).is_some_and(|n| {
            self.sizes.call(
                n.input_tokens
                    .saturating_add(n.cache_read_input_tokens)
                    .saturating_add(n.cache_write_input_tokens),
            )
        });
        self.sizes.seen |= shrank;
        if said || shrank {
            self.forget();
        }
    }

    /// A prompt goes out: its answer reports only the compactions made while it runs.
    pub fn prompt_began(&mut self) {
        self.sizes.seen = false;
    }

    /// The answer of a prompt reports a compaction. One the token counts showed while the prompt ran is not taken twice.
    pub fn compaction_reported(&mut self) {
        if !std::mem::take(&mut self.sizes.seen) {
            self.forget();
        }
    }

    /// The engine no longer has what it read: a new session began or the conversation was shortened. The same reads are new again, at most
    /// [`RESULTS_MAX`] times between two changed files, so a circle that is shortened in every round ends. The counts of the bounded kinds stay.
    pub fn forget(&mut self) {
        if uses(&mut self.used.forgets) {
            self.memory = Memory::default();
        }
    }

    /// [`Self::forget`] for a new session, whose token counts begin again.
    pub fn session_began(&mut self) {
        self.sizes = Sizes::default();
        self.forget();
    }

    fn answered(&mut self, call: &Asked, texts: &[&str], ok: bool) {
        let asked = call.text.as_str();
        let first_ask = first_seen(&mut self.memory.asked, call.key);
        let plain = unescaped(asked);
        let own: HashSet<&str> = words(asked).chain(words(&plain)).collect();
        // The records' folder is `<folder>/lifecycle`: what a call reads there with other numbers in it is no other answer.
        let of_records = asked.contains("lifecycle");
        let commits = asked.contains("git commit");
        let (mut fresh, mut empty) = (0usize, true);
        // Every line; what the lines say beside the words of the call; the lines that say no more than those.
        let (mut all, mut told, mut echoed) = (Vec::new(), Vec::new(), Vec::new());
        for line in texts.iter().flat_map(|t| t.lines()).take(LINES_MAX) {
            if line.trim().is_empty() {
                continue;
            }
            empty = false;
            let text = settled(line);
            let said: Vec<&str> = words(&text).filter(|w| !own.contains(w)).collect();
            all.push(hash_of(&text));
            if commits && of_a_commit(line) {
                continue;
            }
            if said.is_empty() {
                echoed.push(hash_of(&text));
                continue;
            }
            let said = hash_of(&said);
            let recorded = self.records.contains(&hash_of(&record_key(line)));
            let seen = recorded || self.memory.is_written(line, &text);
            if seen && of_records {
                continue;
            }
            told.push(said);
            let new_line = first_seen(&mut self.memory.lines, hash_of(&text));
            let new_words = first_seen(&mut self.memory.said, said);
            fresh += usize::from(new_line && new_words && !seen);
        }
        let answers = fresh >= MIN_NEW_LINES || (ok && first_ask && fresh > 0);
        self.brought.answers |= answers;
        // The order of the lines is no part of a result: a test runner prints its tests as they end.
        let result = |mut lines: Vec<u64>| {
            lines.sort_unstable();
            lines.dedup();
            hash_of(&(ok, lines))
        };
        // A call that chose among its own words (`... && echo PASS || echo FAIL`) gave an answer; one that only printed them did not.
        let chose = told.is_empty() && !echoed.is_empty();
        let choice = asked.contains("||") || asked.contains("else");
        let nothing = told.is_empty() && !empty && !(chose && choice);
        let verdict = chose && !first_ask;
        let given = hash_of(&(call.key, result(told), result(echoed)));
        let first_given = first_seen(&mut self.memory.given, given);
        let lines = all.len();
        let result = result(all);
        let mut is_check = false;
        for check in self.checks.iter().filter(|c| asked.contains(c.as_str())) {
            is_check = true;
            let had = self.results.entry(check.clone()).or_default();
            if had.len() < RESULTS_MAX {
                self.brought.checks |= had.insert(result);
            } else if !had.contains(&result) {
                self.brought.checks_over = true;
                self.brought.checks_long |= lines >= MIN_NEW_LINES;
            }
        }
        // A check has its own bound.
        if !answers && !is_check {
            let short = fresh > 0 || (verdict && first_given);
            self.brought.short |= short;
            self.brought.known |= !short && !nothing && first_given;
        }
    }

    /// The commands of the goal card's checks as the card reads now ([`commands_of`]).
    pub fn set_checks(&mut self, checks: Vec<String>) {
        self.checks = checks;
    }

    /// The lines of the lifecycle records as they are now ([`record_lines`]).
    pub fn records_read(&mut self, lines: &[u64]) {
        for line in lines {
            self.brought.records |= first_seen(&mut self.records, *line);
        }
    }

    /// A file of the work changed: the results of the checks before it are no longer theirs, and every bound starts again. What the engine wrote until
    /// now can be that file, and reading the work again is no reading of its own notes.
    pub fn file_changed(&mut self) {
        self.memory.written.clear();
        self.late = true;
        self.results.clear();
        self.before.clear();
        self.used = Used::default();
    }

    /// A round ended with the files as they were. In the first one after a changed file, what the engine wrote since can be that file: the end of a
    /// round is read from a file and its calls from the engine's pipe, and the tree is measured while the engine works on, so a write can
    /// be in the tree before it is heard here. Reading it is no reading of its own notes either; the bounds stay as they are.
    pub fn files_same(&mut self) {
        if std::mem::take(&mut self.late) {
            self.memory.written.clear();
        }
    }

    /// The news since the last call. A bounded kind is used only by a round that brought nothing else that counts.
    pub fn take(&mut self) -> News {
        let b = std::mem::take(&mut self.brought);
        let mut round = std::mem::take(&mut self.round);
        // Issue 1508: a call with no answer yet took its time until now, once: it may never get one. One that is not known can have started anything.
        let (now, mut open) = (super::now(), self.calls.values_mut().collect::<Vec<_>>());
        open.sort_by_key(|c| c.began);
        for call in open {
            if !std::mem::replace(&mut call.counted, true) {
                round.call_ended(call.command.as_deref(), call.began, now);
                // A wait that was too short to count here can be the next round's, begun before this read: it keeps its time.
                if call.began.is_none_or(|b| now - b >= WAITED_MIN) {
                    call.began = Some(now);
                }
            }
        }
        self.look = round.look.or(self.look);
        let mut news = News {
            waited: round.waited_since(),
            quiet: !round.work,
            ..News::default()
        };
        if news.waited.is_some() || (news.quiet && self.held) {
            self.results.clone_from(&self.before);
            return news;
        }
        self.before.clone_from(&self.results);
        (news.answers, news.checks) = (b.answers, b.checks);
        if !news.any() {
            news.answers = b.short && uses(&mut self.used.short);
        }
        if !news.any() {
            news.calls = b.known && uses(&mut self.used.known);
        }
        if news.any() {
            news.records = b.records;
            return news;
        }
        news.records = b.records && uses(&mut self.used.records);
        if !news.records {
            news.over = Over {
                short: b.short || (b.checks_over && !b.checks_long),
                checks: b.checks_long,
                helpers: b.helpers,
                known: b.known,
                records: b.records,
            };
        }
        news
    }
}

/// The distinct lines of the regular files under the folders `dirs` of the repository `repo`, numbers left out, as hashes. A link is not
/// followed, nor a folder that leads out of the repository; past the bounds of one read the rest is left out.
pub fn record_lines(repo: &Path, dirs: Vec<PathBuf>) -> Vec<u64> {
    let Ok(root) = repo.canonicalize() else {
        return Vec::new();
    };
    let mut stack: Vec<PathBuf> = dirs
        .into_iter()
        .filter(|d| d.canonicalize().is_ok_and(|d| d.starts_with(&root)))
        .collect();
    let (mut entries, mut bytes) = (0usize, 0usize);
    let mut out = HashSet::new();
    while let Some(path) = stack.pop() {
        entries += 1;
        if entries > RECORD_ENTRIES_MAX || bytes > RECORD_BYTES_MAX {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(read) = std::fs::read_dir(&path) {
                stack.extend(read.flatten().map(|e| e.path()));
            }
        } else if let Some(content) = read_regular_nofollow(&path) {
            bytes += content.len();
            for line in String::from_utf8_lossy(&content).lines() {
                let line = record_key(line);
                if !line.is_empty() {
                    out.insert(hash_of(&line));
                }
            }
        }
    }
    out.into_iter().collect()
}
