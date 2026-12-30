//! What the report reads from a command's output: its end, and the facts a line of it states.
//!
//! A report keeps the end of a command's output and never the rest. [`OutputScan`] reads the stream as it arrives: lines of at most
//! [`MAX_LINE_BYTES`] and a ring of the last bytes. Memory and work stay in proportion to the stream, whatever the command prints.
//!
//! No count is read here (issue 1543): a test can print the whole output of another run, and no rule over the text can tell whose summary a line
//! is. The counts come from the file the tool wrote ([`super::results`]).

use super::command::EXPLAINED_PREFIX;
use harness_core::refusal::redact;
use harness_protocol::direct::{is_build_line, is_test_line, tail_bytes};

/// The longest line the scanner reads; the rest of a longer line is dropped.
pub const MAX_LINE_BYTES: usize = 8 * 1024;
/// How far in front of the kept end of an output the reading for values to hide begins (issue 1339): more than a private key or a long token with
/// its name takes.
pub(super) const BEFORE_THE_EDGE: usize = 16 * 1024;
/// How much of the start of that reading is never kept: more than a token or a private key of 4,096 bits takes.
pub(super) const AT_THE_START: usize = BEFORE_THE_EDGE / 4;

/// What a scan found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scanned {
    /// The end of the output, at most the cap given to [`OutputScan::new`] bytes, without control characters other than newline and tab.
    pub tail: String,
    /// More output came than the tail holds.
    pub truncated: bool,
    /// A line of the output says the command found no container runtime to talk to (Testcontainers, the Docker client, Compose and the
    /// Python Docker library each have their own words, [`says_no_container_runtime`]). Read from the whole stream, not only the tail.
    pub container_runtime_missing: bool,
    /// A line of the output says that a test failed ([`says_a_test_failed`]).
    pub failed_test: bool,
    /// The first program a line of the output says the shell could not find ([`missing_program_in`]): `cargo` for `sh: 1: cargo: not found`.
    /// Read from the whole stream. It says what the output claims; the caller decides whether it explains the exit code.
    pub missing_program: Option<String>,
    /// The first line of the output that says the disk is full ([`out_of_disk_line`]). Read from the whole stream, not only the tail.
    pub out_of_disk: Option<String>,
    /// The word of the first line in which pytest says it found no file or directory. Read from the whole stream.
    /// It says what the output claims; the caller checks the command and the checkout.
    pub pytest_not_found: Option<String>,
    /// The ports of this machine that a line of the output says a connection to was refused ([`refused_port`]), each once. Read from the whole
    /// stream, not only the tail, because the first error is often cut off from it.
    pub refused_ports: Vec<u16>,
    /// The lines of the output that concern the container runtime, from the whole stream, in the order they came, each
    /// cut to [`RUNTIME_LINE_BYTES`] and at most [`RUNTIME_LOG_BYTES`] in all. A step marked not run for want of a runtime shows them, because
    /// the first of them is often cut off from the tail.
    pub runtime_lines: Vec<String>,
}

/// The longest runtime line kept, in bytes.
pub const RUNTIME_LINE_BYTES: usize = 300;
/// The most bytes of runtime lines a scan keeps.
pub const RUNTIME_LOG_BYTES: usize = 2048;

/// The ports the report knows a local server for: PostgreSQL and RabbitMQ.
const SERVICE_PORTS: [u16; 2] = [5432, 5672];

/// The port of this machine that `line` says a connection could not be made to: a line that names a local address (`127.0.0.1`, `localhost`,
/// `::1`), one of [`SERVICE_PORTS`] and a refusal (`connection refused`, `ECONNREFUSED`, `could not connect`, `connection failed`). `None` for any other
/// line, so a test that only mentions a port, or an error about another host, adds nothing.
pub fn refused_port(line: &str) -> Option<u16> {
    let lower = line.to_ascii_lowercase();
    let local = lower.contains("127.0.0.1") || lower.contains("localhost") || lower.contains("::1");
    let refused = [
        "refused",
        "econnrefused",
        "could not connect",
        "connection failed",
    ]
    .iter()
    .any(|w| lower.contains(w));
    if !local || !refused {
        return None;
    }
    SERVICE_PORTS.into_iter().find(|p| {
        let n = p.to_string();
        lower.contains(&format!(":{n}"))
            || lower.contains(&format!("port {n}"))
            || lower.contains(&format!(" {n} "))
    })
}

/// The system's words for a full disk (`strerror(ENOSPC)`), looked for without regard to letter case. Node's `ENOSPC: System limit for number of file
/// watchers reached` is a limit of the kernel and no full disk, so the code name alone does not count.
const DISK_FULL_PHRASE: &str = "no space left on device";
/// The same as a report prints them when a hidden value reached over them.
const DISK_FULL_WORDS: &str = "No space left on device";
/// Rust's `io::Error` adds the errno to the phrase; it belongs to it.
const DISK_FULL_ERRNO: &str = " (os error 28)";
/// The most characters of the line a report keeps.
pub const MAX_DISK_LINE_CHARS: usize = 100;

/// The line of the output that says the disk is full, cut to what names the cause: the text up to the end of the system's phrase (and the errno that
/// follows it), without a leading `error: `, and at most [`MAX_DISK_LINE_CHARS`] characters of its end. `None` for any other line. A path or a
/// message after the phrase is dropped; the line is plain text, without escape codes and control characters. A value of a form the report knows
/// is hidden before the cut (issue 1346): behind it, a part of the value would match no form.
pub fn out_of_disk_line(line: &str) -> Option<String> {
    let whole = full_disk_line(line)?;
    disk_excerpt(&redact(&whole))
}

/// `line` as plain text when it says that the disk is full, whole.
fn full_disk_line(line: &str) -> Option<String> {
    let clean: String = strip_ansi(line)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let says = clean.to_ascii_lowercase().contains(DISK_FULL_PHRASE);
    says.then_some(clean)
}

/// The part of [`out_of_disk_line`] that is kept of `clean`, a line whose values are hidden.
fn disk_excerpt(clean: &str) -> Option<String> {
    let text = clean.trim();
    // ASCII lower-casing keeps every byte offset, so the position found in the folded copy is the position in `text`.
    let lower = text.to_ascii_lowercase();
    let at = lower.find(DISK_FULL_PHRASE)?;
    let mut end = at + DISK_FULL_PHRASE.len();
    if lower[end..].starts_with(DISK_FULL_ERRNO) {
        end += DISK_FULL_ERRNO.len();
    }
    let mut kept = &text[..end];
    if kept
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("error: "))
    {
        kept = &kept[7..];
    }
    let skip = kept.chars().count().saturating_sub(MAX_DISK_LINE_CHARS);
    let kept: String = kept.chars().skip(skip).collect();
    Some(kept.trim().to_string())
}

/// The word pytest says it found no file or directory for, in its usage error: `at` for `ERROR: file or directory not found: at`
/// (pytest 7 and later) and for `ERROR: file not found: at` (earlier). `None` for any other line.
pub fn pytest_not_found(line: &str) -> Option<String> {
    let line = line.trim();
    let word = line
        .strip_prefix("ERROR: file or directory not found: ")
        .or_else(|| line.strip_prefix("ERROR: file not found: "))?
        .trim();
    (!word.is_empty()).then(|| word.to_string())
}

/// The bare program name a shell's "not found" line names: `cargo` for `sh: 1: cargo: not found` (dash) and for `bash: line 2: cargo: command
/// not found` (bash), `None` for any other line. A name with a slash is a file of the repository (`./gradlew`, `scripts/test.sh`) and no
/// program of the environment, and an option, a word group or an empty name is no program either.
pub fn missing_program_in(line: &str) -> Option<String> {
    let line = line.trim_end();
    let head = line
        .strip_suffix(": command not found")
        .or_else(|| line.strip_suffix(": not found"))?;
    let name = head.rsplit(": ").next().unwrap_or(head);
    let bare = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    bare.then(|| name.to_string())
}

/// Whether `line` is a runner's or a client's way of saying that there is no container runtime to reach.
pub fn says_no_container_runtime(line: &str) -> bool {
    const SIGNS: [&str; 12] = [
        "could not find a valid docker environment",
        "cannot connect to the docker daemon",
        "is the docker daemon running",
        "docker daemon is not running",
        "docker: command not found",
        "docker: not found",
        "podman: command not found",
        "podman: not found",
        "docker.sock: connect",
        "error during connect",
        "error while fetching server api version",
        "is not a docker command",
    ];
    let lower = line.to_ascii_lowercase();
    SIGNS.iter().any(|s| lower.contains(s))
}

/// Whether `word` of a command line names gotestsum: its last path segment, before any `@version`, is `gotestsum` (`gotestsum`, `/go/bin/gotestsum`,
/// `gotest.tools/gotestsum@v1.13.0`).
pub fn is_gotestsum_word(word: &str) -> bool {
    word.split('@')
        .next()
        .and_then(|head| head.rsplit('/').next())
        == Some("gotestsum")
}

/// Whether the arguments after gotestsum (or after the module of `go run`) start a test run: not `--version`, `--help`, `-h`, `help` or the `tool`
/// subcommands (`tool slowest`, `tool ci-matrix`), which print and run no test. Only the words before `--` are gotestsum's own.
pub fn gotestsum_runs_tests(args: &[&str]) -> bool {
    let own: Vec<&str> = args.iter().copied().take_while(|a| *a != "--").collect();
    if own
        .iter()
        .any(|a| matches!(*a, "--version" | "--help" | "-h"))
    {
        return false;
    }
    !own.iter()
        .find(|a| !a.starts_with('-'))
        .is_some_and(|a| matches!(*a, "tool" | "help"))
}

/// Whether `line` is a stack frame of a Java exception (`at java.base/...`): never kept as a runtime line, whatever it names.
fn is_stack_frame(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("at ") && (t.contains('(') || t.contains('/'))
}

/// Whether `line` concerns the container runtime: Testcontainers' words about the strategies it tried, the endpoint named by
/// `DOCKER_HOST`, the socket, the Docker client's and the front socket's own messages. Read from the whole stream by the scan, so what the
/// 4 KiB tail of a step cuts off is still there for a step that is marked not run for want of a runtime.
pub fn runtime_line(line: &str) -> bool {
    const SIGNS: [&str; 11] = [
        "docker_host",
        "docker.sock",
        "docker environment",
        "attempted configurations",
        "clientproviderstrategy",
        "docker daemon",
        "testcontainers version",
        "container runtime is not ready",
        "libpod",
        "podman",
        "valid configuration was found",
    ];
    let lower = line.to_ascii_lowercase();
    SIGNS.iter().any(|s| lower.contains(s))
}

/// Whether `line` begins an exception (`java.net.ConnectException: Connection refused`, `Caused by: ...`): the cause under a warning.
fn exception_head(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("Caused by:")
        || ((t.starts_with("java.") || t.starts_with("javax.") || t.starts_with("org."))
            && (t.contains("Exception") || t.contains("Error")))
}

/// `line` without a leading time of day (`12:55:54.431 `), so the same warning at two times is one line.
fn without_time(line: &str) -> &str {
    let b = line.as_bytes();
    let timed = b.len() > 8
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b':'
        && b[5] == b':';
    if timed {
        line.split_once(' ').map_or(line, |(_, rest)| rest)
    } else {
        line
    }
}

/// Whether `line` is one a runner prints for a test that failed. It counts nothing and may be of a run inside the run: a full disk never hides
/// a failed test (issue 1346), so a doubtful line leaves the command one that ran and failed. A module pytest could not collect is no test.
fn says_a_test_failed(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let some = |n: &str| n.parse::<u32>().is_ok_and(|n| n > 0);
    let counted =
        |w: &[&str]| (some(w[0]) && w[1].starts_with("failed")) || (w[0] == "fail" && some(w[1]));
    failing_name(line).is_some_and(|name| !line.starts_with("ERROR ") || name.contains("::"))
        || line.starts_with("=== FAIL: ")
        || line.starts_with("not ok ")
        || line.contains("<<< FAILURE!")
        || line.contains("<<< ERROR!")
        || (line.ends_with(" FAILED") && line.contains(" > "))
        || words.windows(2).any(counted)
}

/// The first `max` bytes of `s` at a character boundary, and whether anything was cut.
pub(super) fn first_bytes(s: &str, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s.to_string(), false);
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

/// A bounded reader of a command's output.
#[derive(Debug)]
pub struct OutputScan {
    cap: usize,
    tail: Vec<u8>,
    total: usize,
    line: Vec<u8>,
    line_cut: bool,
    container_runtime_missing: bool,
    failed_test: bool,
    missing_program: Option<String>,
    /// The first line that says the disk is full, whole: it is cut when its values are hidden ([`OutputScan::finish_hiding`]).
    out_of_disk: Option<String>,
    pytest_not_found: Option<String>,
    refused_ports: Vec<u16>,
    /// The lines about the container runtime, whole for the same reason.
    runtime_lines: Vec<String>,
    /// The bytes of `runtime_lines` once each is cut, one more for each line's newline.
    runtime_bytes: usize,
    /// Lines after a runtime line that may still be its cause: an exception head. Counts down; a stack frame does not count.
    runtime_follow: u8,
    /// A line of the stream is one a build or a package download prints.
    build_seen: bool,
    /// A line of the stream is one a runner prints once its tests begin.
    test_seen: bool,
}

impl OutputScan {
    /// A scan that keeps the last `tail_bytes` of the stream.
    pub fn new(tail_bytes: usize) -> Self {
        Self {
            cap: tail_bytes.max(1),
            tail: Vec::new(),
            total: 0,
            line: Vec::new(),
            line_cut: false,
            container_runtime_missing: false,
            failed_test: false,
            missing_program: None,
            out_of_disk: None,
            pytest_not_found: None,
            refused_ports: Vec::new(),
            runtime_lines: Vec::new(),
            runtime_bytes: 0,
            runtime_follow: 0,
            build_seen: false,
            test_seen: false,
        }
    }

    /// The lines read so far show build work and no test that began: the summary's reading of a stopped command, over the whole stream, so a line cut off
    /// from the tail still counts. A line not yet ended is not read.
    pub fn only_building(&self) -> bool {
        self.build_seen && !self.test_seen
    }

    /// A line read so far says that the disk is full ([`out_of_disk_line`], issue 1346).
    pub fn names_full_disk(&self) -> bool {
        self.out_of_disk.is_some()
    }

    /// Reads the next bytes of the stream.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len());
        self.tail.extend_from_slice(bytes);
        let keep = self.cap + BEFORE_THE_EDGE;
        if self.tail.len() > keep * 2 {
            let excess = self.tail.len() - keep;
            self.tail.drain(..excess);
        }
        for &b in bytes {
            if b == b'\n' || b == b'\r' {
                self.end_line();
            } else if self.line.len() < MAX_LINE_BYTES {
                self.line.push(b);
            } else {
                self.line_cut = true;
            }
        }
    }

    fn end_line(&mut self) {
        let cut = std::mem::take(&mut self.line_cut);
        let bytes = std::mem::take(&mut self.line);
        if cut || bytes.is_empty() {
            return;
        }
        let text = strip_ansi(&String::from_utf8_lossy(&bytes));
        let own = before_report_line(&text);
        let trimmed = own.trim();
        if trimmed.is_empty() {
            return;
        }
        self.on_line(trimmed);
    }

    /// Keeps the line when it concerns the container runtime ([`runtime_line`]) or is the exception head right under one, once, while the lines,
    /// each cut to [`RUNTIME_LINE_BYTES`], fit in [`RUNTIME_LOG_BYTES`]. The earliest lines are kept: they are nearest the cause.
    fn runtime_scan(&mut self, line: &str) {
        if is_stack_frame(line) {
            return;
        }
        let keep = if runtime_line(line) {
            self.runtime_follow = 2;
            true
        } else if self.runtime_follow > 0 && exception_head(line) {
            self.runtime_follow -= 1;
            true
        } else {
            self.runtime_follow = 0;
            false
        };
        if !keep {
            return;
        }
        let (cut, _) = first_bytes(line, RUNTIME_LINE_BYTES);
        let key = without_time(&cut);
        if self
            .runtime_lines
            .iter()
            .any(|kept| without_time(&first_bytes(kept, RUNTIME_LINE_BYTES).0) == key)
        {
            return;
        }
        if self.runtime_bytes + cut.len() + 1 > RUNTIME_LOG_BYTES {
            return;
        }
        self.runtime_bytes += cut.len() + 1;
        self.runtime_lines.push(line.to_string());
    }

    fn on_line(&mut self, line: &str) {
        if is_test_line(line) {
            self.test_seen = true;
        } else if is_build_line(line) {
            self.build_seen = true;
        }
        if !self.container_runtime_missing && says_no_container_runtime(line) {
            self.container_runtime_missing = true;
        }
        self.failed_test |= says_a_test_failed(line);
        self.runtime_scan(line);
        if self.missing_program.is_none() {
            self.missing_program = missing_program_in(line);
        }
        if self.out_of_disk.is_none() {
            self.out_of_disk = full_disk_line(line);
        }
        if self.pytest_not_found.is_none() {
            self.pytest_not_found = pytest_not_found(line);
        }
        if let Some(port) = refused_port(line)
            && !self.refused_ports.contains(&port)
        {
            self.refused_ports.push(port);
        }
    }

    /// What the stream held. The tail holds no value of a form the report knows ([`redact`]).
    pub fn finish(self) -> Scanned {
        self.finish_hiding(&[])
    }

    /// [`OutputScan::finish`] with each of `secrets` hidden too: the values of the report's own servers, which have no form to know them by.
    pub fn finish_hiding(self, secrets: &[String]) -> Scanned {
        let mut scan = self;
        // A last line with no newline after it.
        scan.end_line();
        // What the report hides is hidden before the cut (issue 1339): behind it, a part of a value, or a value whose name was cut off, would match
        // no form. So the reading begins [`BEFORE_THE_EDGE`] bytes in front of the end that is kept.
        let start = scan.tail.len().saturating_sub(scan.cap + BEFORE_THE_EDGE);
        let text = strip_ansi(&String::from_utf8_lossy(&scan.tail[start..]));
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
            .collect();
        let hide = |text: &str| {
            let known = |text: String, secret: &String| text.replace(secret.as_str(), "***");
            redact(&secrets.iter().fold(text.to_string(), known))
        };
        let clean = hide(&clean);
        // The first bytes that were read can be a part of a value themselves, and where much was hidden the kept end reaches back to them: they never
        // stay. A value longer than [`AT_THE_START`] that lies there is the one case this does not cover.
        let whole = scan.total <= scan.tail.len() - start;
        let clean = if whole {
            clean
        } else {
            last_bytes(&clean, clean.len().saturating_sub(AT_THE_START)).0
        };
        let (tail, cut) = last_bytes(&clean, scan.cap);
        // The lines the reasons and the runtime block quote are hidden whole too, and cut then (issue 1346).
        let out_of_disk = scan
            .out_of_disk
            .map(|line| disk_excerpt(&hide(&line)).unwrap_or_else(|| DISK_FULL_WORDS.to_string()));
        let runtime_lines = scan
            .runtime_lines
            .iter()
            .map(|line| first_bytes(&hide(line), RUNTIME_LINE_BYTES).0)
            .collect();
        Scanned {
            tail,
            truncated: scan.total > scan.cap || cut,
            container_runtime_missing: scan.container_runtime_missing,
            failed_test: scan.failed_test,
            missing_program: scan.missing_program,
            out_of_disk,
            pytest_not_found: scan.pytest_not_found,
            refused_ports: scan.refused_ports,
            runtime_lines,
        }
    }
}

/// `line` without the line the report's own shell writes when it keeps an earlier failure (issue 1492, [`EXPLAINED_PREFIX`]) and what follows
/// it: that line names the failed command's text, which may hold any words, so it is read for nothing (no missing program, full disk, runtime,
/// port, count, build line or failing test). It stays in the tail. The two output streams are read into one scan, so when the command's own
/// output ends with no line break the report's line can follow its last text on the same line: the text in front of it is read as before.
pub fn before_report_line(line: &str) -> &str {
    line.find(EXPLAINED_PREFIX).map_or(line, |at| &line[..at])
}

/// The last `max` bytes of `s` at a character boundary, and whether anything was cut.
pub(crate) fn last_bytes(s: &str, max: usize) -> (String, bool) {
    (tail_bytes(s, max).to_string(), s.len() > max)
}

/// `s` without ANSI escape sequences (colours, cursor moves).
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for n in chars.by_ref() {
                if ('@'..='~').contains(&n) {
                    break;
                }
            }
        }
    }
    out
}

/// The failing tests a command's output names: three line forms, read line by
/// line ([`failing_name`]), each name once, in the order the output gave them. `None` when no line of these forms is there: the caller
/// marks the command `unknown`, as for a runner this reading does not know. Nothing here is trusted: the writer of the base report cuts each
/// name to one line of plain characters.
pub fn failing_names(output: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for name in output.lines().filter_map(failing_name) {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The failing test one line of output names: pytest `FAILED <nodeid>`, and `ERROR <nodeid>` only when the id has pytest's shape (a path
/// that ends in `.py`, alone or followed by `::<name>`), so a logging line such as `ERROR connection refused` names nothing (review of issue
/// 590); the id ends at ` - ` or at the end of the line. cargo `test <name> ... FAILED`, go `--- FAIL: <name>` (the name ends at its first
/// space; a subtest's line is read like its parent's).
pub fn failing_name(raw: &str) -> Option<String> {
    let line = before_report_line(raw.trim_end_matches('\r'));
    let id_of = |rest: &str| rest.split(" - ").next().unwrap_or(rest).trim().to_string();
    if let Some(rest) = line.strip_prefix("FAILED ") {
        Some(id_of(rest)).filter(|id| !id.is_empty())
    } else if let Some(rest) = line.strip_prefix("ERROR ") {
        Some(id_of(rest)).filter(|id| pytest_id(id))
    } else if let Some(rest) = line.strip_prefix("test ")
        && let Some(name) = rest.strip_suffix(" ... FAILED")
    {
        Some(name.trim().to_string()).filter(|n| !n.is_empty())
    } else {
        let rest = line.trim_start().strip_prefix("--- FAIL: ")?;
        rest.split_whitespace().next().map(str::to_string)
    }
}

/// Whether `id` has the shape of a pytest node id: `<path>.py` or `<path>.py::<name>`, with no space in the path.
fn pytest_id(id: &str) -> bool {
    let path = id.split("::").next().unwrap_or(id);
    path.len() > 3 && path.ends_with(".py") && !path.contains(char::is_whitespace)
}
