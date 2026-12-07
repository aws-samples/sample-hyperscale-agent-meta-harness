//! The worker notes the end of every round by the engine's own clock, beside the start of a round of the engine's
//! own. When the goal module reads an end line in the observer's rounds log, in a look or in the read at the run's end, the
//! worker's log gets one line with the round's number, the engine's own time of the end as the log gives it and the worker's
//! clock at the read, both in milliseconds since the epoch:
//! `direct turn goal loop round <n> ended: engine time <t> ms, seen at <ms> ms`.
//!
//! With the line of a round's start this gives the time from the engine's first answer to the start of its follow-up round
//! as the difference of two times of the engine's own clock: the start line of that round and the end line right before
//! it. When the prompt's first try answers, these are the end of round 1 and the start of round 2. A try that failed has
//! an end line too, so after a retry the first end line is the failed try's.
//!
//! Every end line the worker reads gets a line, the run of a prompt of the driver's too, once per number for one engine
//! process. The observer numbers the ends of one engine process from 1: an end numbered 1 opens the ends of a process, and so
//! does a start numbered 1, the first line a process writes. The lines of one read stand in the order the log holds them.
//!
//! The rule and the line are tested on their own, without a clock; the whole runs are in `b997_end_of_run_read_lines.rs`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::goal::rounds::{
    EndsNoted, OwnStarts, RoundEnded, RoundStart, RoundsReader, parse_ended, round_end_line,
    round_lines,
};
use common::scratch;
use std::io::Write;
use std::path::Path;

fn end(n: u64, t_ms: u64) -> RoundEnded {
    RoundEnded {
        n,
        t_ms: Some(t_ms),
    }
}

/// The starts with one prompt begun: the user's first prompt.
fn one_prompt_begun() -> OwnStarts {
    let mut own = OwnStarts::default();
    own.prompt_begun();
    own
}

fn append(path: &Path, text: &str) {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

// ---- the line and the read of an end line ----------------------------------------------------------------------------------------------

#[test]
fn b997_the_line_of_an_end_holds_the_rounds_number_the_engines_time_and_the_workers_time_and_nothing_else()
 {
    assert_eq!(
        round_end_line(&end(1, 1_764_512_345_678), 1_764_512_345_702),
        "direct turn goal loop round 1 ended: engine time 1764512345678 ms, seen at 1764512345702 ms"
    );
    assert_eq!(
        round_end_line(&RoundEnded { n: 17, t_ms: None }, 1_764_512_345_702),
        "direct turn goal loop round 17 ended: engine time unknown, seen at 1764512345702 ms"
    );
}

#[test]
fn b997_an_end_line_gives_its_number_and_its_time_when_that_is_a_whole_number() {
    assert_eq!(
        parse_ended(r#"{"ev":"end","n":2,"t":1764512345678,"status":"completed","iterations":3}"#),
        Some(end(2, 1_764_512_345_678))
    );
    // the file is the engine user's to write: a time that is no whole number is no time, and nothing of it is kept
    for line in [
        r#"{"ev":"end","n":2}"#,
        r#"{"ev":"end","n":2,"t":"1764512345678"}"#,
        r#"{"ev":"end","n":2,"t":-5}"#,
        r#"{"ev":"end","n":2,"t":1.5}"#,
        r#"{"ev":"end","n":2,"t":null}"#,
        r#"{"ev":"end","n":2,"t":{"a":"text"}}"#,
    ] {
        assert_eq!(
            parse_ended(line),
            Some(RoundEnded { n: 2, t_ms: None }),
            "{line}"
        );
    }
    // no end line
    for line in [
        r#"{"ev":"start","n":2,"t":1764512345678}"#,
        r#"{"ev":"end","t":1764512345678}"#,
        r#"{"ev":"end","n":"2","t":1764512345678}"#,
        r#"{"n":2,"t":1764512345678}"#,
        "end 2",
        "",
    ] {
        assert_eq!(parse_ended(line), None, "{line}");
    }
}

/// The text of a round and the path of an error are the engine user's to write: only the two whole numbers of an end line
/// reach the worker's line.
#[test]
fn b997_an_end_line_puts_only_its_two_numbers_into_the_workers_line() {
    let ended = parse_ended(
        r#"{"ev":"end","n":3,"t":1764512345678,"status":"failed","text":"wrote /work/notes.txt","error":"no such file: /work/a b"}"#,
    )
    .unwrap();
    let line = round_end_line(&ended, 1_764_512_345_702);
    assert_eq!(
        line,
        "direct turn goal loop round 3 ended: engine time 1764512345678 ms, seen at 1764512345702 ms"
    );
    assert!(!line.contains("work") && !line.contains("failed"), "{line}");
}

#[test]
fn b997_a_read_of_the_rounds_log_hands_back_its_end_lines_with_their_times_in_the_order_read() {
    let dir = scratch("b997-ends");
    let path = dir.join("rounds.jsonl");
    append(
        &path,
        concat!(
            r#"{"ev":"start","n":1,"t":1000}"#,
            "\n",
            r#"{"ev":"end","n":1,"t":1200,"status":"completed","iterations":1}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":1250}"#,
            "\n",
            "not a line of the log\n",
            r#"{"ev":"end","n":2,"status":"completed"}"#,
            "\n",
        ),
    );
    let mut reader = RoundsReader::new(path.clone());
    let polled = reader.poll();
    assert_eq!(
        polled.ends,
        [end(1, 1_200), RoundEnded { n: 2, t_ms: None }]
    );
    // the start lines and the round lines are what they were
    assert_eq!(
        polled.starts,
        [
            RoundStart {
                n: 1,
                t_ms: Some(1_000)
            },
            RoundStart {
                n: 2,
                t_ms: Some(1_250)
            }
        ]
    );
    assert_eq!(polled.lines.len(), 4);
    assert_eq!(polled.bad_lines, 1);
    // nothing new: no end twice
    assert!(reader.poll().ends.is_empty());
    // an end line whose end is not written yet is no end yet
    append(&path, r#"{"ev":"end","n":3,"t":30"#);
    assert!(reader.poll().ends.is_empty());
    append(&path, "00}\n");
    assert_eq!(reader.poll().ends, [end(3, 3_000)]);
}

// ---- the rule --------------------------------------------------------------------------------------------------------------------------

#[test]
fn b997_every_end_is_noted_once_for_one_engine_process() {
    let mut ends = EndsNoted::default();
    // the run of the user's prompt is noted too: the gap to the follow-up round is measured from its end
    assert!(ends.take(&end(1, 1_200)));
    assert!(ends.take(&end(2, 2_000)));
    // a number that is met again notes nothing: once for a round
    assert!(!ends.take(&end(2, 2_000)));
    assert!(!ends.take(&end(2, 9_999)));
    assert!(ends.take(&end(3, 3_000)));
    assert!(!ends.take(&end(2, 2_000)));
    // an end numbered 0 is no end of the observer's
    assert!(!EndsNoted::default().take(&RoundEnded { n: 0, t_ms: None }));
}

/// The engine process is started anew: its ends are numbered from 1 again. An end that the process before left unread is
/// noted as that process's, and it hides no end of the new process.
#[test]
fn b997_an_end_numbered_one_opens_the_ends_of_a_new_engine_process() {
    let mut ends = EndsNoted::default();
    assert!(ends.take(&end(1, 10)));
    assert!(ends.take(&end(2, 20)));
    assert!(ends.take(&end(3, 30)));
    // the process before left its end 4 unread; then the new process's ends follow
    assert!(ends.take(&end(4, 40)));
    assert!(ends.take(&end(1, 100)));
    assert!(ends.take(&end(2, 200)));
    assert!(ends.take(&end(3, 300)));
    assert!(ends.take(&end(4, 400)));
    assert!(!ends.take(&end(4, 400)));
    // a start numbered 1 opens the lines of a process too: a new process whose end numbered 1 could not be read
    let mut ends = EndsNoted::default();
    assert!(ends.take(&end(1, 10)));
    assert!(ends.take(&end(2, 20)));
    ends.process_began();
    assert!(ends.take(&end(2, 200)));
}

/// One read of the log: the worker's lines stand in the order of the log's lines, the starts of the engine's own rounds and
/// the ends together. The run of the user's prompt has no line for its start and one for its end.
#[test]
fn b997_the_lines_of_one_read_stand_in_the_order_of_the_log() {
    let dir = scratch("b997-order");
    let path = dir.join("rounds.jsonl");
    append(
        &path,
        concat!(
            r#"{"ev":"start","n":1,"t":1000}"#,
            "\n",
            r#"{"ev":"end","n":1,"t":1200,"status":"completed"}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":1250}"#,
            "\n",
            r#"{"ev":"end","n":2,"t":2000,"status":"completed"}"#,
            "\n",
            r#"{"ev":"start","n":3}"#,
            "\n",
        ),
    );
    let mut reader = RoundsReader::new(path.clone());
    let (mut own, mut ends) = (one_prompt_begun(), EndsNoted::default());
    assert_eq!(
        round_lines(&reader.poll(), &mut own, &mut ends, 9_999),
        [
            "direct turn goal loop round 1 ended: engine time 1200 ms, seen at 9999 ms",
            "direct turn goal loop round 2 started by the engine itself: engine time 1250 ms, seen at 9999 ms",
            "direct turn goal loop round 2 ended: engine time 2000 ms, seen at 9999 ms",
            "direct turn goal loop round 3 started by the engine itself: engine time unknown, seen at 9999 ms",
        ]
    );
    // nothing new, nothing written
    assert!(round_lines(&reader.poll(), &mut own, &mut ends, 9_999).is_empty());
    // The engine process is started anew. The process before left the end of its round 3 unread; the new process answers its
    // first prompt and goes on by itself. The end of round 1 is written again: it is the new process's.
    own.engine_restarted();
    own.prompt_begun();
    append(
        &path,
        concat!(
            r#"{"ev":"end","n":3,"t":3000,"status":"aborted"}"#,
            "\n",
            r#"{"ev":"start","n":1,"t":5000}"#,
            "\n",
            r#"{"ev":"end","n":1,"t":5200,"status":"completed"}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":5250}"#,
            "\n",
        ),
    );
    assert_eq!(
        round_lines(&reader.poll(), &mut own, &mut ends, 19_999),
        [
            "direct turn goal loop round 3 ended: engine time 3000 ms, seen at 19999 ms",
            "direct turn goal loop round 1 ended: engine time 5200 ms, seen at 19999 ms",
            "direct turn goal loop round 2 started by the engine itself: engine time 5250 ms, seen at 19999 ms",
        ]
    );
}

/// The read at the run's end makes several reads of one log: the lines go on in the order of the log, and what an earlier
/// read noted is not noted again.
#[test]
fn b997_the_lines_of_two_reads_go_on_where_the_first_read_stopped() {
    let dir = scratch("b997-two-reads");
    let path = dir.join("rounds.jsonl");
    append(
        &path,
        concat!(
            r#"{"ev":"start","n":1,"t":1000}"#,
            "\n",
            r#"{"ev":"end","n":1,"t":1200}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":1250}"#,
            "\n",
        ),
    );
    let mut reader = RoundsReader::new(path.clone());
    let (mut own, mut ends) = (one_prompt_begun(), EndsNoted::default());
    assert_eq!(
        round_lines(&reader.poll(), &mut own, &mut ends, 7),
        [
            "direct turn goal loop round 1 ended: engine time 1200 ms, seen at 7 ms",
            "direct turn goal loop round 2 started by the engine itself: engine time 1250 ms, seen at 7 ms",
        ]
    );
    append(
        &path,
        concat!(
            r#"{"ev":"end","n":2,"t":2000}"#,
            "\n",
            r#"{"ev":"start","n":3,"t":2050}"#,
            "\n",
        ),
    );
    assert_eq!(
        round_lines(&reader.poll(), &mut own, &mut ends, 8),
        [
            "direct turn goal loop round 2 ended: engine time 2000 ms, seen at 8 ms",
            "direct turn goal loop round 3 started by the engine itself: engine time 2050 ms, seen at 8 ms",
        ]
    );
}

/// A start numbered 1 opens the ends of a new engine process in a read of the log, as an end numbered 1 does. The process
/// before had its ends numbered 1 and 2 noted. The new process's end numbered 1 is no round line (its number is no whole
/// number), so the first end of the new process that the worker reads is numbered 2: it gets its line, though the process
/// before had noted the same number.
#[test]
fn b997_a_start_numbered_one_opens_the_ends_of_a_new_engine_process_whose_end_numbered_one_is_missing()
 {
    let dir = scratch("b997-start-opens-ends");
    let path = dir.join("rounds.jsonl");
    append(
        &path,
        concat!(
            r#"{"ev":"start","n":1,"t":1000}"#,
            "\n",
            r#"{"ev":"end","n":1,"t":1200,"status":"completed"}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":1250}"#,
            "\n",
            r#"{"ev":"end","n":2,"t":2000,"status":"completed"}"#,
            "\n",
        ),
    );
    let mut reader = RoundsReader::new(path.clone());
    let (mut own, mut ends) = (one_prompt_begun(), EndsNoted::default());
    assert_eq!(
        round_lines(&reader.poll(), &mut own, &mut ends, 9_999),
        [
            "direct turn goal loop round 1 ended: engine time 1200 ms, seen at 9999 ms",
            "direct turn goal loop round 2 started by the engine itself: engine time 1250 ms, seen at 9999 ms",
            "direct turn goal loop round 2 ended: engine time 2000 ms, seen at 9999 ms",
        ]
    );
    own.engine_restarted();
    own.prompt_begun();
    append(
        &path,
        concat!(
            r#"{"ev":"start","n":1,"t":5000}"#,
            "\n",
            r#"{"ev":"end","n":"1","t":5200,"status":"completed"}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":5250}"#,
            "\n",
            r#"{"ev":"end","n":2,"t":6000,"status":"completed"}"#,
            "\n",
        ),
    );
    let polled = reader.poll();
    // the new process's end numbered 1 was no round line: the read hands back one end, numbered 2
    assert_eq!(polled.bad_lines, 1);
    assert_eq!(polled.ends, [end(2, 6_000)]);
    assert_eq!(
        round_lines(&polled, &mut own, &mut ends, 19_999),
        [
            "direct turn goal loop round 2 started by the engine itself: engine time 5250 ms, seen at 19999 ms",
            "direct turn goal loop round 2 ended: engine time 6000 ms, seen at 19999 ms",
        ],
        "the end of round 2 of the new engine process has no line: its start numbered 1 did not open the ends"
    );
}

/// A start that is not numbered 1 opens nothing: only the first line of an engine process starts the ends anew. The log of
/// one engine process repeats the number of an end after a later start of that process (the engine's user can write the
/// file). The repeated number keeps its one line, with the time of the engine's own end.
#[test]
fn b997_a_start_that_is_not_numbered_one_does_not_open_the_ends() {
    let dir = scratch("b997-later-start-opens-nothing");
    let path = dir.join("rounds.jsonl");
    append(
        &path,
        concat!(
            r#"{"ev":"start","n":1,"t":1000}"#,
            "\n",
            r#"{"ev":"end","n":1,"t":1200,"status":"completed"}"#,
            "\n",
            r#"{"ev":"start","n":2,"t":1250}"#,
            "\n",
            r#"{"ev":"end","n":2,"t":2000,"status":"completed"}"#,
            "\n",
            r#"{"ev":"start","n":3,"t":2050}"#,
            "\n",
            r#"{"ev":"end","n":2,"t":2100,"status":"completed"}"#,
            "\n",
            r#"{"ev":"end","n":3,"t":3000,"status":"completed"}"#,
            "\n",
        ),
    );
    let mut reader = RoundsReader::new(path);
    let (mut own, mut ends) = (one_prompt_begun(), EndsNoted::default());
    assert_eq!(
        round_lines(&reader.poll(), &mut own, &mut ends, 9_999),
        [
            "direct turn goal loop round 1 ended: engine time 1200 ms, seen at 9999 ms",
            "direct turn goal loop round 2 started by the engine itself: engine time 1250 ms, seen at 9999 ms",
            "direct turn goal loop round 2 ended: engine time 2000 ms, seen at 9999 ms",
            "direct turn goal loop round 3 started by the engine itself: engine time 2050 ms, seen at 9999 ms",
            "direct turn goal loop round 3 ended: engine time 3000 ms, seen at 9999 ms",
        ],
        "the end numbered 2 that the log repeats after the start numbered 3 has a second line: a start that is not numbered 1 opened the ends"
    );
}
