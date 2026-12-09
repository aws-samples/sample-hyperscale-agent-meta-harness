//! Facts agentd reads at the end of a run and records as it found them. Today one: the last test run of the run log
//! (`.ham/lifecycle/LOG.md`, the lifecycle pack's record of what was run) when it is a red run; a run of the pack's self-check or scanner
//! kit, or a run its note places at the base commit, is no test run and is read past ([`is_test_run`]). The harness does not judge the work and
//! never uses a word that claims it; it writes down what the log says, so the card can show it beside the label. The lines are the
//! pack's (`RUN | <command> | exit <n> | pass <n or unknown> fail <n or unknown> | <note>` and `NOT RUN | <what> | <reason>`).
//!
//! The file belongs to the engine: no link is followed (not the file, not a folder above it) and only the tail is read. It sits in
//! `.ham/lifecycle` unless `.ham/records` names another folder ([`Records`]; the value `docs` gives `docs/lifecycle`), and when the repository
//! turned the records off nothing is read.

use crate::direct::records::Records;
use crate::direct::report::plan::names_base;
use harness_protocol::direct::{DirectObservation, DirectSelfCheckNotRun};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// The run log, below the work tree, when no `.ham/records` names another folder.
pub const LOG_FILE: &str = ".ham/lifecycle/LOG.md";
/// How much of the end of the log is read.
const TAIL_BYTES: u64 = 256 * 1024;

/// Whether a logged count or code is not zero.
fn nonzero(text: &str) -> bool {
    text.parse::<i128>() != Ok(0)
}

/// The last entry of a run log (the last line that starts a `RUN` or `NOT RUN` entry, a `RUN` row that is no test run left out:
/// [`is_test_run`]), as an observation when it is a run with a non-zero exit code or failed tests. `None` for a green last entry, a
/// `NOT RUN` last entry, a line the format does not allow and a log with no entry.
pub fn parse_last_entry(text: &str) -> Option<DirectObservation> {
    let line = text
        .lines()
        .map(str::trim_end)
        .filter(|l| *l == "RUN" || l.starts_with("RUN |") || l.starts_with("NOT RUN"))
        .rfind(|l| parse_run(l).is_none_or(|r| is_test_run(r.cmd)))?;
    let run = parse_run(line)?;
    let red = nonzero(run.code)
        || (run.failed != "unknown" && nonzero(run.failed) && !note_says_pass(run.note));
    red.then(|| DirectObservation::last_log_entry_red(run.cmd, run.code, Some(run.failed)))
}

/// The fields of a `RUN` line.
struct RunLine<'a> {
    cmd: &'a str,
    code: &'a str,
    failed: &'a str,
    note: &'a str,
}

/// Whether the note of a row says PASS for itself: the upper-case word PASS (a wrapper script that compares a failing suite with the failures the
/// base commit already has writes `NEW-FAILURES PASS`), not after `not`, `no`, `never` or the `t` of `n't`, and no upper-case word FAIL, FAILS,
/// FAILED or FAILING. The words are the letters and digits between other characters, so `NEW-FAILURES` is the words NEW and FAILURES. A row
/// whose note says so is a row whose own verdict is PASS, and a count of failures beside it is not read as a red run. The exit code is not
/// weighed against the note: a non-zero code is red whatever the note says.
/// The self-check script and the scorer read a row the same way; `fixtures/lifecycle/pass-notes.json` holds the cases all three read.
pub fn note_says_pass(note: &str) -> bool {
    let words: Vec<&str> = note
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words
        .iter()
        .any(|w| matches!(*w, "FAIL" | "FAILS" | "FAILED" | "FAILING"))
    {
        return false;
    }
    words.iter().enumerate().any(|(i, w)| {
        *w == "PASS"
            && !(i > 0
                && matches!(
                    words[i - 1].to_ascii_lowercase().as_str(),
                    "not" | "no" | "never" | "t"
                ))
    })
}

/// The scripts of the lifecycle pack's check skill: a `RUN` row whose every step runs one of them checks the records or scans files.
const CHECK_SCRIPTS: [&str; 2] = ["lifecycle_check.py", "scanner_kit.py"];

/// Whether a `RUN` row with this command is a test run of this checkout: not when every step runs the self-check or the scanner kit (issue
/// 1127), and not when a note at the end of the command places it at the base commit (`at_base`, issue 1098). The steps are the command
/// split at `;`, `&&` and `||`, each without the spaces and tabs at its ends, a `cd`, `export` or `source` step not counted; a step runs a
/// script when a word of it (split at spaces and tabs, without its quotes) is the script's file name or a path that ends with it. The
/// self-check script and the scorer read a row the same way; `fixtures/lifecycle/last-test-run.json` holds the cases all three read.
pub fn is_test_run(command: &str) -> bool {
    if at_base(command) {
        return false;
    }
    let joined = command.replace("&&", ";").replace("||", ";");
    let steps: Vec<&str> = joined
        .split(';')
        .map(|s| s.trim_matches([' ', '\t']))
        .filter(|s| {
            !s.is_empty()
                && !["cd ", "export ", "source "]
                    .iter()
                    .any(|p| s.starts_with(p))
        })
        .collect();
    steps.is_empty()
        || !steps.iter().all(|s| {
            s.split([' ', '\t']).filter(|w| !w.is_empty()).any(|w| {
                let w = w.trim_matches(['\'', '"']);
                CHECK_SCRIPTS.contains(&w.rsplit('/').next().unwrap_or(w))
            })
        })
}

/// Whether a note in parentheses at the end of the command column, as the contract's `(at BASE)`, places the run at the base commit, outside
/// this checkout (the test-report planner's [`names_base`]): the groups are read from the end, each after a space or tab and holding no
/// parenthesis. A review round checks there that its new tests fail without the change, so such a row is expected to be red.
fn at_base(command: &str) -> bool {
    let mut text = command.trim_end_matches([' ', '\t']);
    while let Some(inner_end) = text.strip_suffix(')') {
        let Some(start) = inner_end.rfind('(') else {
            return false;
        };
        let inner = &inner_end[start + 1..];
        if start == 0 || !text[..start].ends_with([' ', '\t']) || inner.contains(')') {
            return false;
        }
        if names_base(inner) {
            return true;
        }
        text = text[..start].trim_end_matches([' ', '\t']);
    }
    false
}

fn is_count(s: &str) -> bool {
    s == "unknown" || (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn is_code(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// `RUN | <command> | exit <n> | pass <n or unknown> fail <n or unknown> | <note>`: the command is the shortest text that lets the rest
/// match, so a command may hold a ` | ` of its own.
fn parse_run(line: &str) -> Option<RunLine<'_>> {
    let rest = line.strip_prefix("RUN | ")?;
    rest.match_indices(" | exit ").find_map(|(at, sep)| {
        let cmd = &rest[..at];
        if cmd.is_empty() || cmd.starts_with(char::is_whitespace) {
            return None;
        }
        let (code, tail) = rest[at + sep.len()..].split_once(" | pass ")?;
        let (passed, tail) = tail.split_once(" fail ")?;
        let (failed, note) = tail.split_once(" | ")?;
        let note_ok = note.chars().next().is_some_and(|c| !c.is_whitespace());
        (is_code(code) && is_count(passed) && is_count(failed) && note_ok).then_some(RunLine {
            cmd,
            code,
            failed,
            note,
        })
    })
}

/// The end of the run log of the work tree `wt`, as [`parse_last_entry`] reads it. `None` when the records are off, or the file is missing,
/// is no regular file, or is reached through a link.
pub fn last_log_observation(wt: &Path) -> Option<DirectObservation> {
    last_log_observation_for(wt, &Records::read(wt))
}

/// [`last_log_observation`] with the records the run chose when it started (COMPAT-CAH-DATA: the folder is chosen once per run), so a folder the engine
/// made later in the other place cannot move the observation.
pub fn last_log_observation_for(wt: &Path, records: &Records) -> Option<DirectObservation> {
    parse_last_entry(&log_tail(wt, records)?)
}

/// Whether a line of the run log is an entry for the self-check: a `RUN` or `NOT RUN` line (as [`parse_last_entry`] finds them) that names
/// the file `lifecycle_check.py` as a word, with or without a folder before it and quotes around it (issue 1240).
fn names_self_check(line: &str) -> bool {
    let line = line.trim_end();
    (line == "RUN" || line.starts_with("RUN |") || line.starts_with("NOT RUN"))
        && line
            .split(|c: char| c.is_whitespace() || c == '|')
            .map(|w| w.trim_matches(['\'', '"', '`', '(', ')', ',', ';', ':']))
            .any(|w| w.rsplit('/').next() == Some(CHECK_SCRIPTS[0]))
}

/// Issue 1240: what the end sequence records for a run that the time limit ended before the engine ran the lifecycle self-check: the run's
/// records are on, its run log is a regular file reached through no link, and none of its entries in the tail that is read names
/// `lifecycle_check.py` ([`names_self_check`]). The count is the self-check's own fact for red-first: the regular `.txt` files directly in
/// the red folder ([`red_record_count`]). `None` when the records are off, the log is missing or the log has such an entry. The caller
/// decides which ends ask for it (a run the time limit ended that hands no slice over).
pub fn self_check_not_run_for(wt: &Path, records: &Records) -> Option<DirectSelfCheckNotRun> {
    let tail = log_tail(wt, records)?;
    if tail.lines().any(names_self_check) {
        return None;
    }
    Some(DirectSelfCheckNotRun {
        red_records: red_record_count(wt, records),
    })
}

/// How many red records the run's records hold, as the self-check counts them (`red/*.txt`): the regular files whose name ends with `.txt`
/// directly in [`Records::red_dir`], no link followed (not the folder, not a folder above it, not the file). 0 when the folder is missing.
pub fn red_record_count(wt: &Path, records: &Records) -> u32 {
    let Some(rel) = records.red_dir() else {
        return 0;
    };
    if !real_folders(wt, &rel) {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(wt.join(&rel)) else {
        return 0;
    };
    let n = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".txt"))
        .filter(|e| e.file_type().is_ok_and(|k| k.is_file()))
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Whether every folder of the relative path `rel` below `wt` is a real folder, no link.
fn real_folders(wt: &Path, rel: &str) -> bool {
    let mut at = String::new();
    for part in rel.split('/') {
        if !at.is_empty() {
            at.push('/');
        }
        at.push_str(part);
        match std::fs::symlink_metadata(wt.join(&at)) {
            Ok(meta) if meta.file_type().is_dir() => {}
            _ => return false,
        }
    }
    true
}

/// The tail of the run log of the work tree `wt`, read without following a link. `None` when the records are off, or the file is missing,
/// is no regular file, or is reached through a link.
fn log_tail(wt: &Path, records: &Records) -> Option<String> {
    let rel = records.log()?;
    let (folders, _) = rel.rsplit_once('/')?;
    let mut at = String::new();
    for part in folders.split('/') {
        if !at.is_empty() {
            at.push('/');
        }
        at.push_str(part);
        let meta = std::fs::symlink_metadata(wt.join(&at)).ok()?;
        if !meta.file_type().is_dir() {
            return None;
        }
    }
    let path = wt.join(&rel);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&path)
        .ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut tail = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut tail).ok()?;
    Some(String::from_utf8_lossy(&tail).into_owned())
}
