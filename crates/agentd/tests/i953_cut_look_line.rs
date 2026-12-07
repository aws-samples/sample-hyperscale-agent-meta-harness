//! Issue 953: a look of the copy task that the end of the engine's turn cuts while it waits for the store's answer writes its save
//! line. Release 5.28's changelog says that the worker logs one line for each save that stored a copy or failed; before this issue
//! such a look wrote none, even when the bucket had already stored its record. The copy of the end follows it at once with the next
//! number, so no work is lost: the gap was only in the log.
//!
//! The end of the engine's turn ends the copy task (it is aborted before the engine is reaped), and that drops the look where it
//! waits. The look does not know whether the bucket stored its copy, so its line says `ended why=store`: what ended it is the end
//! of the copy task, and the step it was in is the store.
//!
//! The turn runs in process, with the stand-in engine and the stand-in bucket. The engine is stepped (`FAKE_ACP_STEP_FILE`): its
//! first edit asks for a look, and it then works on until the test lets it go. The timer and the floor are an hour, so that look is
//! the only one before the end. The bucket stores the record of that look's copy and gives no answer to it; the test then lets the
//! engine end. The worker gives an answer that does not come up after 30 s (`s3::NO_PROGRESS`) and tries again: a turn whose engine
//! ended later than that shows no trigger, and the test says so.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts, PutFailure, RUN};
use harness_protocol::direct::s3 as keys;
use harness_protocol::runtime::TurnOutcome;
use std::time::Duration;

/// The worker's save lines: one per look or copy of the end that stored a copy, failed, or was ended in its store.
fn save_lines(d: &Direct) -> Vec<String> {
    d.log
        .lines()
        .into_iter()
        .filter(|l| l.contains("direct turn copy look n="))
        .collect()
}

/// The value of `name=` in a save line.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_whitespace()
        .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
}

/// Every field of the save line is in `line` once, and the times and sizes are numbers.
fn has_every_field_once(line: &str) {
    for name in [
        "n", "by", "engine", "total", "tidy", "tree", "head", "commit", "bundle", "hash", "store",
        "keep", "bytes", "kept",
    ] {
        let times = line
            .split_whitespace()
            .filter(|w| {
                w.strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with('='))
            })
            .count();
        assert_eq!(times, 1, "the field {name} of the line: {line}");
    }
    for name in [
        "total", "tidy", "tree", "head", "commit", "bundle", "hash", "store", "bytes", "kept",
    ] {
        assert!(
            field(line, name).unwrap().parse::<u64>().is_ok(),
            "{name} is a number: {line}"
        );
    }
}

/// Every record of a copy that the bucket holds, oldest first: every version of `snapshot.json`.
fn records(d: &Direct) -> Vec<serde_json::Value> {
    d.aws
        .versions_of(&keys::snapshot_json_key(RUN))
        .iter()
        .map(|(_, b)| serde_json::from_slice(b).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn i953_a_look_that_the_engines_end_cuts_while_it_waits_for_the_store_writes_its_save_line() {
    // Neither a tick nor the floor of a second look comes inside the time limit of the turn.
    const FAR: Duration = Duration::from_secs(3600);
    // What the worker waits for an answer that does not come (`s3::NO_PROGRESS`) before it tries the request again.
    const NO_PROGRESS: Duration = Duration::from_secs(30);
    let steps = common::scratch("i953-cut-look").join("engine-steps");
    // The first two messages of the reply are the first edit: a tool call and its update.
    std::fs::write(&steps, "2\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        timeout_s: 900,
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(FAR);
            c.direct.snapshot_floor = Some(FAR);
            c.direct.upload_retry_pause = Duration::from_millis(100);
        })),
        ..Opts::default()
    })
    .await;
    // The bucket stores the next record of a copy and never answers that write.
    d.aws
        .fail_puts_after_store("snapshot.json", 1, PutFailure::Hang);
    let watcher = async {
        loop {
            if !records(&d).is_empty() {
                break;
            }
            if d.result_path().exists() {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The record of the look is in the bucket and the look waits for the answer: the engine ends now.
        std::fs::write(
            d.worktree().join("late.txt"),
            "written while the look waited\n",
        )
        .unwrap();
        let let_go = std::time::Instant::now();
        std::fs::write(&steps, "1000000\n").unwrap();
        Some(let_go)
    };
    let ((_, resp), let_go) = tokio::join!(d.invoke(), watcher);
    let let_go = let_go.unwrap_or_else(|| {
        panic!("TRIGGER PRESENT is not shown: no record of a look was stored before the turn ended: {resp:?}")
    });
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");

    let records = records(&d);
    let look = records.first().unwrap();
    let end = records.last().unwrap();
    assert_ne!(
        look["final"], true,
        "TRIGGER PRESENT is not shown: the first record is the copy of the end's: {look}"
    );
    assert_eq!(end["final"], true, "{end}");
    let n = look["count"].as_u64().unwrap();
    // The look did not try its record again: the next record in the bucket is the copy of the end's, with the next number.
    assert_eq!(
        (records.len(), end["count"].as_u64()),
        (2, Some(n + 1)),
        "TRIGGER PRESENT is not shown: the look tried its record again before the engine's end cut it ({:?} after the engine was \
         let go, and the worker tries a write that gets no answer again after {NO_PROGRESS:?}); records: {records:?}",
        let_go.elapsed()
    );

    let lines = save_lines(&d);
    let of_the_look: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| field(l, "n") == Some(n.to_string().as_str()))
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        of_the_look.len(),
        1,
        "TRIGGER PRESENT: the look whose record the bucket stored as copy {n}, cut by the engine's end while it waited for the \
         store's answer, has {} save lines; save lines:\n{}",
        of_the_look.len(),
        lines.join("\n")
    );
    let line = &lines[of_the_look[0]];
    has_every_field_once(line);
    assert!(
        line.contains(" ended why=store by=tool "),
        "the look of the tool call was ended in its store, and the worker does not know whether the store took it: {line}"
    );
    assert!(
        field(line, "bytes").unwrap().parse::<u64>().unwrap() > 0,
        "the look made its bundle: {line}"
    );
    assert_eq!(field(line, "keep"), Some("0"), "no keep followed: {line}");
    // The line of the copy of the end follows it, with the next number.
    let end_line = lines
        .iter()
        .position(|l| field(l, "by") == Some("final"))
        .unwrap_or_else(|| panic!("the copy of the end writes its line:\n{}", lines.join("\n")));
    assert!(
        of_the_look[0] < end_line,
        "the look's line comes before the copy of the end's:\n{}",
        lines.join("\n")
    );
    assert_eq!(
        field(&lines[end_line], "n"),
        Some((n + 1).to_string().as_str())
    );
    // A look that was cut is no failed copy: nothing is counted.
    assert_eq!(
        d.summary().snapshots.failures,
        0,
        "{:?}",
        d.summary().snapshots
    );
}

/// A look whose store returns writes its own line once, as before this issue: the guard that writes the line of a look the end of
/// the copy task cut is disarmed when the store returns, so no stored copy also gets an `ended` line.
///
/// The look is made certain, not left to the speed of the machine. The engine is stepped (`FAKE_ACP_STEP_FILE`): its first edit
/// asks for a look, and it then works on until the test lets it go. The timer and the floor are an hour, so that look is the only
/// one before the end. The bucket answers that look's store as usual; the test lets the engine end only when the bucket holds the
/// look's record and the worker has read the store's answer to it (`FakeAws::put_answers`), so the store has returned before the
/// end of the copy task can cut anything.
#[tokio::test(flavor = "multi_thread")]
async fn i953_a_look_whose_store_returns_writes_one_line_and_no_ended_line() {
    // Neither a tick nor the floor of a second look comes inside the time limit of the turn.
    const FAR: Duration = Duration::from_secs(3600);
    let steps = common::scratch("i953-returned-look").join("engine-steps");
    // The first two messages of the reply are the first edit: a tool call and its update.
    std::fs::write(&steps, "2\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        // The time limit of the turn ends a run in which the look never comes.
        timeout_s: 900,
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(FAR);
            c.direct.snapshot_floor = Some(FAR);
        })),
        ..Opts::default()
    })
    .await;
    let watcher = async {
        // The look of the first edit has returned from its store when the bucket holds its record and the worker has read
        // the store's answer to it (`Copies::store`).
        loop {
            let (given, read) = d.aws.put_answers("snapshot.json");
            if !records(&d).is_empty() && given >= 1 && read == given {
                break;
            }
            if d.result_path().exists() {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The engine ends now; the copy of the end has something new to take.
        std::fs::write(
            d.worktree().join("late.txt"),
            "written after the look stored its copy\n",
        )
        .unwrap();
        std::fs::write(&steps, "1000000\n").unwrap();
        true
    };
    let ((_, resp), looked) = tokio::join!(d.invoke(), watcher);
    assert!(
        looked,
        "TRIGGER PRESENT is not shown: no look of the copy task stored a copy before the end: {resp:?}"
    );
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");

    let records = records(&d);
    let look = records.first().unwrap();
    let end = records.last().unwrap();
    assert_ne!(
        look["final"], true,
        "TRIGGER PRESENT is not shown: the first record is the copy of the end's: {look}"
    );
    assert_eq!(end["final"], true, "{end}");
    let n = look["count"].as_u64().unwrap();
    // The look is the only one before the end, and the copy of the end follows it with the next number.
    assert_eq!(
        (records.len(), end["count"].as_u64()),
        (2, Some(n + 1)),
        "records: {records:?}"
    );

    let lines = save_lines(&d);
    let of_the_look: Vec<&String> = lines
        .iter()
        .filter(|l| field(l, "n") == Some(n.to_string().as_str()))
        .collect();
    assert_eq!(
        of_the_look.len(),
        1,
        "the look that stored copy {n} has one save line; save lines:\n{}",
        lines.join("\n")
    );
    has_every_field_once(of_the_look[0]);
    assert!(
        of_the_look[0].contains(" stored by=tool "),
        "{}",
        of_the_look[0]
    );
    assert!(
        !lines.iter().any(|l| l.contains(" ended why=")),
        "no look was cut in this turn; save lines:\n{}",
        lines.join("\n")
    );
    let end_line = lines
        .iter()
        .position(|l| field(l, "by") == Some("final"))
        .unwrap_or_else(|| panic!("the copy of the end writes its line:\n{}", lines.join("\n")));
    assert_eq!(
        field(&lines[end_line], "n"),
        Some((n + 1).to_string().as_str()),
        "save lines:\n{}",
        lines.join("\n")
    );
    assert_eq!(
        d.summary().snapshots.failures,
        0,
        "{:?}",
        d.summary().snapshots
    );
}
