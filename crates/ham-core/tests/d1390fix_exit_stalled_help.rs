//! Review of issue 1390: a stop of the goal loop for no progress ends a run `stalled` whatever files it changed, so the exit-16 row of
//! `ham --help` names that cause as "the goal loop stopped it for no progress". The row said "with no file changed outside its records", the
//! rule before issue 1390, and a user whose run changed files and exited with 16 read a false cause. It names no state of the goal: the stop
//! `round-no-progress` also ends a run whose goal module switched itself off after its round watch started.
#![allow(clippy::unwrap_used)]

use ham_core::exit::exit_code;
use ham_core::help::top_text;
use harness_protocol::goal::GoalStatus;

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The row of exit code `code` of `ham --help`, its wrapped lines joined and flattened.
fn exit_row(top: &str, code: &str) -> String {
    let lines: Vec<&str> = top.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.trim_start().starts_with(&format!("{code}  ")))
        .unwrap_or_else(|| panic!("no exit row {code}:\n{top}"));
    let indent = lines[start].len() - lines[start].trim_start().len();
    let mut row = vec![lines[start]];
    for l in &lines[start + 1..] {
        let i = l.len() - l.trim_start().len();
        if l.trim().is_empty() || i <= indent {
            break;
        }
        row.push(l);
    }
    flat(&row.join(" "))
}

#[test]
fn d1390fix_the_exit_row_of_a_stalled_run_names_a_no_progress_stop_of_the_goal_loop() {
    let code = exit_code(Some(GoalStatus::Stalled)).to_string();
    let row = exit_row(&top_text(), &code);
    assert!(
        row.contains("the goal loop stopped it for no progress"),
        "row {code}: {row}"
    );
    assert!(
        !row.contains("while its goal was open"),
        "row {code} ties the stop to an open goal, which round-no-progress does not need: {row}"
    );
    assert!(
        !row.contains("no file changed outside its records"),
        "row {code} still states the rule before issue 1390: {row}"
    );
}
