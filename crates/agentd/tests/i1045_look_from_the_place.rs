//! Issue 1045: the look of the question about an open round from the place where the lines of the engine process that runs
//! now begin (`rounds::follow_up_open_from`, with the place taken by `rounds::log_len` at the restart). The whole run that
//! reaches the window after a restart is `i1045_open_round_after_a_restart.rs`; these tests hold the look on written logs.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use std::path::{Path, PathBuf};

const START_1: &str = r#"{"ev":"start","n":1,"t":1}"#;
const END_1: &str =
    r#"{"ev":"end","n":1,"t":2,"status":"completed","iterations":2,"text":"First answer."}"#;
const START_2: &str = r#"{"ev":"start","n":2,"t":3}"#;

/// A rounds log with these lines, in a scratch directory of its own.
fn rounds_log(lines: &[&str]) -> PathBuf {
    let path = common::scratch("i1045-rounds").join("rounds.jsonl");
    let mut text = String::new();
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(&path, text).unwrap();
    path
}

fn append(path: &Path, text: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

/// The lines before the place are the dead process's: its open start says nothing, and neither does a log with no line of the
/// process that runs now. The lines after the place are judged as before.
#[test]
fn i1045_the_look_reads_only_the_lines_of_the_process_that_runs_now() {
    use agentd::direct::goal::rounds::{follow_up_open, follow_up_open_from, log_len};
    let path = rounds_log(&[START_1, END_1, START_2]);
    assert!(follow_up_open(&path, 1), "the look over the whole log");
    let from = log_len(&path);
    assert_eq!(from, std::fs::metadata(&path).unwrap().len());
    assert!(
        !follow_up_open_from(&path, from, 1),
        "no line of the new process"
    );
    assert!(follow_up_open_from(&path, 0, 1), "from 0 is the whole log");
    append(&path, &format!("{START_1}\n"));
    assert!(
        !follow_up_open_from(&path, from, 1),
        "the new process's own first run"
    );
    append(&path, &format!("{END_1}\n{START_2}\n"));
    assert!(
        follow_up_open_from(&path, from, 1),
        "a round of the new process's own"
    );
    assert!(
        !follow_up_open_from(&path, from, 2),
        "the count is the new process's"
    );
}

/// A log shorter than the place was cut, and a log that is missing has length 0: neither says that a round is open.
#[test]
fn i1045_a_log_cut_below_the_place_or_missing_says_nothing() {
    use agentd::direct::goal::rounds::{follow_up_open_from, log_len};
    let path = rounds_log(&[START_1, END_1, START_2]);
    let from = log_len(&path);
    // The file is written anew with less than it held at the place: a start of a round of the engine's own.
    std::fs::write(&path, format!("{START_2}\n")).unwrap();
    assert!(log_len(&path) < from);
    assert!(!follow_up_open_from(&path, from, 1));
    let missing = common::scratch("i1045-rounds").join("no-such-file.jsonl");
    assert_eq!(log_len(&missing), 0);
    assert!(!follow_up_open_from(&missing, 0, 1));
}
