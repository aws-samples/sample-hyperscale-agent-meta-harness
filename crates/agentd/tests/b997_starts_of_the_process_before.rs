//! The pass on the start lines an engine process left unread when it was started anew.
//!
//! The observer appends to one rounds log and counts the runs of one engine process from 1, so the first line an engine
//! process writes is its start numbered 1, and the lines of the process before stand in the log before it. The worker reads
//! the log in order. After a restart, a start that is read before the next start numbered 1 is a line of the process before:
//! it is judged by the count of begun prompts and the highest number of THAT process and gets its line as a round of that
//! process. It never moves the highest number of the new process, so every round of the new process's own gets its line, and
//! one number is written once for one process.
//!
//! When the worker had read no start line of the process before (it made no look while that process ran), nothing is kept of
//! it: its unread starts stand between two starts numbered 1, are judged by the count of the process that runs now, and the
//! highest number starts anew at the new process's start numbered 1. No round of the new process is hidden there either.
//!
//! The rule is tested on its own, without a clock and without a file, as the rule of `b997_own_round_start_line.rs` is.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::rounds::{OwnStarts, RoundStart};

fn start(n: u64, t_ms: u64) -> RoundStart {
    RoundStart {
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

/// The check's case. The start of round 2 was noted; the engine process is started anew and one prompt is begun in it; one
/// look then reads a start 5 that the process before left unread, and the starts 1, 2 and 3 of the new process. The start 5
/// is a round of the process before and gets its line; the rounds 2 and 3 of the new process get theirs.
#[test]
fn b997_a_start_the_process_before_left_unread_does_not_hide_the_rounds_of_the_new_process() {
    let mut own = one_prompt_begun();
    assert_eq!(own.take(&[start(1, 10), start(2, 20)]), [start(2, 20)]);
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(5, 50), start(1, 100), start(2, 200), start(3, 300)]),
        [start(5, 50), start(2, 200), start(3, 300)]
    );
}

/// The author's case. The process before had begun its round 4 and that line was not read; after the restart one look reads
/// it with the first two starts of the new process, and the next look reads the new process's rounds 3 and 4. Round 4 is
/// written twice, once for each process.
#[test]
fn b997_the_last_start_of_the_process_before_gets_its_line_and_the_new_process_gets_every_one_of_its_own()
 {
    let mut own = one_prompt_begun();
    assert_eq!(
        own.take(&[start(1, 1_000), start(2, 1_250), start(3, 1_900)]),
        [start(2, 1_250), start(3, 1_900)]
    );
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(4, 4_000), start(1, 5_000), start(2, 5_400)]),
        [start(4, 4_000), start(2, 5_400)]
    );
    assert_eq!(
        own.take(&[start(3, 5_900), start(4, 6_300)]),
        [start(3, 5_900), start(4, 6_300)]
    );
    // the new process's own round 5 is written though a look may meet the same number again: once for one process
    assert_eq!(own.take(&[start(5, 7_000)]), [start(5, 7_000)]);
    assert!(own.take(&[start(5, 7_000)]).is_empty());
}

/// A start of the process before is read in a look of its own, before any line of the new process is in the log. It is
/// judged as the process before's, and the new process's rounds that are read later are not hidden by its number.
#[test]
fn b997_a_start_of_the_process_before_read_alone_does_not_move_the_highest_number_of_the_new_process()
 {
    let mut own = one_prompt_begun();
    assert_eq!(own.take(&[start(1, 10), start(2, 20)]), [start(2, 20)]);
    own.engine_restarted();
    // the look comes before the first prompt of the new process is begun, and before the new process wrote a line
    assert_eq!(
        own.take(&[start(3, 30), start(4, 40)]),
        [start(3, 30), start(4, 40)]
    );
    own.prompt_begun();
    assert!(own.take(&[start(1, 100)]).is_empty());
    assert_eq!(
        own.take(&[start(2, 200), start(3, 300), start(4, 400)]),
        [start(2, 200), start(3, 300), start(4, 400)]
    );
}

/// A start of the process before is judged by the count of THAT process. The retry ladder had resumed its first prompt, so
/// two prompts were begun in it and its run numbered 2 may be the resume's own: it is not noted, though one prompt is begun
/// in the new process. Its start numbered 3 is a round of its own and is noted.
#[test]
fn b997_a_start_of_the_process_before_is_judged_by_the_count_of_the_process_before() {
    let mut own = one_prompt_begun();
    own.prompt_begun();
    assert!(own.take(&[start(1, 10)]).is_empty());
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(2, 20), start(3, 30), start(1, 100), start(2, 200)]),
        [start(3, 30), start(2, 200)]
    );
}

/// A start of the process before is judged by the highest number of THAT process too: a number that was noted for it is not
/// noted again, also when it is read once more after the restart.
#[test]
fn b997_a_number_noted_for_the_process_before_is_not_noted_again_after_the_restart() {
    let mut own = one_prompt_begun();
    assert_eq!(
        own.take(&[start(1, 10), start(2, 20), start(3, 30)]),
        [start(2, 20), start(3, 30)]
    );
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(3, 30), start(4, 40), start(1, 100), start(2, 200)]),
        [start(4, 40), start(2, 200)]
    );
}

/// The process before had begun a prompt and the worker had read none of its start lines: its start numbered 1 is unread
/// when the engine is started anew. One look reads the two starts of the process before and the two of the new process. The
/// round 2 of each process gets its line: the highest number starts anew at the new process's start numbered 1.
#[test]
fn b997_a_start_numbered_one_that_the_process_before_left_unread_hides_no_round_of_the_new_process()
{
    let mut own = one_prompt_begun();
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(1, 10), start(2, 20), start(1, 100), start(2, 200)]),
        [start(2, 20), start(2, 200)]
    );
    assert_eq!(own.take(&[start(3, 300)]), [start(3, 300)]);
}

/// The same, read in two looks: the lines of the process before first, the lines of the new process later.
#[test]
fn b997_the_unread_lines_of_the_process_before_and_the_lines_of_the_new_process_read_in_two_looks()
{
    let mut own = one_prompt_begun();
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(1, 10), start(2, 20), start(3, 30)]),
        [start(2, 20), start(3, 30)]
    );
    assert_eq!(
        own.take(&[start(1, 100), start(2, 200), start(3, 300)]),
        [start(2, 200), start(3, 300)]
    );
}

/// A process before that left only its start numbered 1 unread: nothing of it is noted, and the new process's round 2 is.
#[test]
fn b997_only_the_start_numbered_one_of_the_process_before_was_unread() {
    let mut own = one_prompt_begun();
    own.engine_restarted();
    own.prompt_begun();
    assert!(own.take(&[start(1, 10), start(1, 100)]).is_empty());
    assert_eq!(own.take(&[start(2, 200)]), [start(2, 200)]);
}

/// Two restarts in a row. The first process's round 3 was unread; the second process began a prompt, went on by itself and
/// was never looked at; the third process runs now. One look reads all of it. Each process's own rounds get their lines:
/// round 3 of the first, round 2 of the second, rounds 2 and 3 of the third.
#[test]
fn b997_two_restarts_in_a_row_keep_the_lines_of_every_process() {
    let mut own = one_prompt_begun();
    assert_eq!(own.take(&[start(1, 10), start(2, 20)]), [start(2, 20)]);
    own.engine_restarted();
    own.prompt_begun();
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[
            start(3, 30),
            start(1, 100),
            start(2, 200),
            start(1, 1_000),
            start(2, 2_000),
            start(3, 3_000)
        ]),
        [
            start(3, 30),
            start(2, 200),
            start(2, 2_000),
            start(3, 3_000)
        ]
    );
}

/// Two restarts in a row with a second process that wrote no line: the unread start of the first process is still judged
/// as the first process's, by its count of two begun prompts and its highest number.
#[test]
fn b997_two_restarts_in_a_row_with_a_process_that_wrote_no_line() {
    let mut own = one_prompt_begun();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(1, 10), start(2, 20), start(3, 30)]),
        [start(3, 30)]
    );
    own.engine_restarted();
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(3, 30), start(4, 40), start(1, 100), start(2, 200)]),
        [start(4, 40), start(2, 200)]
    );
}

/// What stays as it was. A module that was shown prompts and read no start reads as new after a restart; without a restart
/// nothing changes; and the limit of the count stands: after rounds of the engine's own in one process the run of a later
/// prompt of the driver is numbered above the count and is noted.
#[test]
fn b997_what_stays_as_it_was_without_an_unread_line() {
    let mut own = one_prompt_begun();
    own.prompt_begun();
    own.engine_restarted();
    assert_eq!(own, OwnStarts::default());
    own.prompt_begun();
    assert_eq!(own, one_prompt_begun());
    // one process, no restart
    let mut own = one_prompt_begun();
    assert_eq!(
        own.take(&[start(1, 10), start(2, 20), start(3, 30)]),
        [start(2, 20), start(3, 30)]
    );
    assert!(own.take(&[start(2, 20), start(3, 30)]).is_empty());
    own.prompt_begun();
    assert_eq!(own.take(&[start(4, 40)]), [start(4, 40)]);
    // a restart after which the new process's lines are all that is read
    own.engine_restarted();
    own.prompt_begun();
    assert!(own.take(&[start(1, 100)]).is_empty());
    assert_eq!(own.take(&[start(2, 200)]), [start(2, 200)]);
}

/// The record of the process before is kept when ANY start line of it was read, also when its start numbered 1 never reached
/// the log (a line that was too long, damaged or not written): a start judged by the process that runs now marks that
/// process as read. Three prompts were begun in the process before and its start numbered 2 was read. After the restart its
/// starts numbered 3 and 4 are judged by its own count of three: the run numbered 3 may be a prompt's own and has no line,
/// the run numbered 4 is a round of its own. By the count of the new process, which is one, both would be written.
#[test]
fn b997_a_process_whose_start_numbered_one_was_never_read_is_kept_as_the_process_before() {
    let mut own = one_prompt_begun();
    own.prompt_begun();
    own.prompt_begun();
    // the first start line of this process that is read is its start numbered 2: no round of its own by a count of three
    assert!(own.take(&[start(2, 20)]).is_empty());
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(3, 30), start(4, 40), start(1, 100), start(2, 200)]),
        [start(4, 40), start(2, 200)],
        "the starts 3 and 4 of the process before were not judged by its own count of three begun prompts: its record was not kept"
    );

    // The highest number of such a process is kept too: its start numbered 2 was noted with one prompt begun, and is not
    // noted again when it is read once more after the restart.
    let mut own = one_prompt_begun();
    assert_eq!(own.take(&[start(2, 20)]), [start(2, 20)]);
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(2, 20), start(3, 30), start(1, 100), start(2, 200)]),
        [start(3, 30), start(2, 200)],
        "the start 2 of the process before was noted a second time: its record was not kept"
    );
}

/// A start line that the process before left unread says nothing about the process that runs now: it does not mark that
/// process as read. Three prompts were begun in the first process and its start numbered 1 was read. The second process is
/// started, and one more line of the first is read while it runs. The second process writes no line and is replaced too.
/// The record of the first process stays, and the rest of its lines is judged by its own count of three: the run numbered 3
/// may be a prompt's own and has no line, the run numbered 4 is a round of its own. A second process marked as read would
/// take the first one's place as the process before, and by its count of one both would be written.
#[test]
fn b997_a_line_of_the_process_before_does_not_mark_the_process_that_runs_now_as_read() {
    let mut own = one_prompt_begun();
    own.prompt_begun();
    own.prompt_begun();
    assert!(own.take(&[start(1, 10)]).is_empty());
    own.engine_restarted();
    own.prompt_begun();
    // a line of the first process, read while the second runs: by the first one's count of three it is no round of its own
    assert!(own.take(&[start(2, 20)]).is_empty());
    own.engine_restarted();
    own.prompt_begun();
    assert_eq!(
        own.take(&[start(3, 30), start(4, 40), start(1, 100), start(2, 200)]),
        [start(4, 40), start(2, 200)],
        "the starts 3 and 4 of the first process were not judged by its own count of three begun prompts: its record was replaced by that of a process of which no line was read"
    );
}
