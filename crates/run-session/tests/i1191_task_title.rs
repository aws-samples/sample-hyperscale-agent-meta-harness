//! Issue 1191: pull requests of parallel runs whose briefs began with the same project paragraph had the same title, that paragraph
//! cut at 120 characters. A prompt that holds exactly one line that starts with `Task:` gets the title `ham: ` and that line's task; a
//! prompt without exactly one such line keeps today's title.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::DirectOutcome;
use run_session::text::{TITLE_LINE_CHARS, title, title_for};

/// The shared header of the briefs of issue 1191 (longer than the 120 characters of the title, as in the issue).
const HEADER: &str = "Project: medical-testable-proofs, a Lean-style checker for medical-research claims. A claim is written first as a checkable statement, then proved against the data it cites.";
/// The line of the four sibling tasks.
const SIBLINGS: &str = "This run is one of four that run at the same time from the same base (M1 gate, M2 exact checker, M3 primitive slice, M4 data stager).";

fn brief(task_line: &str) -> String {
    format!(
        "{HEADER}\n\n{SIBLINGS}\n\n{task_line}\n\nWork only on the files of your task and leave the other three alone."
    )
}

/// Today's title of a brief: the header cut at 120 characters with `…`.
fn header_title() -> String {
    let cut: String = HEADER.chars().take(TITLE_LINE_CHARS).collect();
    format!("ham: {cut}…")
}

#[test]
fn i1191_two_runs_with_a_shared_header_get_titles_of_their_own_tasks() {
    let m4 = title(&brief(
        "Task: M4 data stager, manifest and outcome isolation.",
    ));
    let m2 = title(&brief("Task: M2 exact checker hardening."));
    assert_ne!(m4, m2);
    assert_eq!(m4, "ham: M4 data stager, manifest and outcome isolation.");
    assert_eq!(m2, "ham: M2 exact checker hardening.");
}

#[test]
fn i1191_the_markdown_forms_of_the_label_give_the_task_alone() {
    for line in [
        "task: Fix the stager",
        "## Task: Fix the stager",
        "- Task: Fix the stager",
        "* **Task:** Fix the stager",
        "+ **Task**: Fix the stager",
        "  TASK:   Fix the stager  ",
    ] {
        assert_eq!(title(&brief(line)), "ham: Fix the stager", "{line}");
    }
}

#[test]
fn i1191_a_long_task_is_cut_at_the_title_s_limit() {
    let task = "x".repeat(TITLE_LINE_CHARS + 30);
    let t = title(&brief(&format!("Task: {task}")));
    assert_eq!(t, format!("ham: {}…", "x".repeat(TITLE_LINE_CHARS)));
    let exact = "y".repeat(TITLE_LINE_CHARS);
    assert_eq!(
        title(&brief(&format!("Task: {exact}"))),
        format!("ham: {exact}")
    );
}

#[test]
fn i1191_a_control_character_in_the_task_is_a_blank_in_the_title() {
    // The rule of the first line: a tab or another control character in the line becomes a blank.
    assert_eq!(
        title(&brief("Task: Fix\tthe\u{7}stager")),
        "ham: Fix the stager"
    );
}

#[test]
fn i1191_the_provider_error_mark_stays_before_the_task() {
    let prompt = brief("Task: M4 data stager, manifest and outcome isolation.");
    assert_eq!(
        title_for(&prompt, DirectOutcome::StoppedProviderError),
        "ham: [provider error] M4 data stager, manifest and outcome isolation."
    );
    assert_eq!(
        title_for(&brief("Task:"), DirectOutcome::StoppedProviderError),
        format!(
            "ham: [provider error] {}…",
            HEADER.chars().take(TITLE_LINE_CHARS).collect::<String>()
        )
    );
}

#[test]
fn i1191_a_task_line_after_a_line_of_the_ban_names_the_run() {
    let prompt = format!("Write no AGENTS.md docs.\n{HEADER}\nTask: M2 exact checker hardening.\n");
    assert_eq!(title(&prompt), "ham: M2 exact checker hardening.");
}

#[test]
fn i1191_a_prompt_without_exactly_one_task_line_keeps_today_s_title() {
    let none = format!("{HEADER}\n\n{SIBLINGS}\n\nBuild the data stager.");
    assert_eq!(title(&none), header_title());
    let two = format!(
        "{HEADER}\n\nTask: M4 data stager, manifest and outcome isolation.\nTask: M2 exact checker hardening.\n"
    );
    assert_eq!(title(&two), header_title());
    for line in [
        "```\nTask: M4 data stager, manifest and outcome isolation.\n```",
        "~~~\nTask: M4 data stager, manifest and outcome isolation.\n~~~",
        "Tasks: M4 data stager, manifest and outcome isolation.",
        "Subtask: M4 data stager, manifest and outcome isolation.",
        "Task M4 data stager, manifest and outcome isolation.",
        "Task:",
        "**Task:**",
    ] {
        assert_eq!(title(&brief(line)), header_title(), "{line}");
    }
    // The heading marks of issue 1081 and the lines of the ban of issue 1105 still go from a prompt with no task line.
    assert_eq!(
        title("Write no AGENTS.md docs.\n# Fix the parser #\n"),
        "ham: Fix the parser"
    );
}

#[test]
fn i1191_a_task_line_in_a_fenced_block_is_not_counted() {
    assert_eq!(
        title(&format!(
            "{HEADER}\nTask: fix it\n```\nTask: inside a fence\n```\n"
        )),
        "ham: fix it"
    );
}
