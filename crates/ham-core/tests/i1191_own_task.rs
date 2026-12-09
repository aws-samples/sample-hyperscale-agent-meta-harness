//! Issue 1191: four runs started from briefs that shared a project header and a line that listed the four tasks were named for a sibling
//! task or for the header. A prompt that holds exactly one line that starts with `Task:` is named for that line's task: the run-name
//! model sees the excerpt of the task alone, and the seed is built from the task without its label. A prompt without exactly one such
//! line keeps today's user turn and seed.
#![allow(clippy::unwrap_used)]

use ham_core::run_index::prompt_head;
use ham_core::runname::{plan, seed_name};
use ham_core::utility::excerpt;

/// The shared header of the briefs of issue 1191, in the words of the issue where it quotes them.
const HEADER: &str = "Project: medical-testable-proofs, a Lean-style checker for medical-research claims. A claim is written first as a checkable statement, then proved against the data it cites.";
/// The line of the four sibling tasks.
const SIBLINGS: &str = "This run is one of four that run at the same time from the same base (M1 gate, M2 exact checker, M3 primitive slice, M4 data stager).";
const M4_TASK: &str = "M4 data stager, manifest and outcome isolation.";
const M2_TASK: &str = "M2 exact checker hardening.";

/// A brief of issue 1191: the shared header, the line of the siblings, the run's own task line and a closing paragraph.
fn brief(task_line: &str) -> String {
    format!(
        "{HEADER}\n\n{SIBLINGS}\n\n{task_line}\n\nWork only on the files of your task and leave the other three alone."
    )
}

/// The user turn the name plan builds around the excerpt of `text`.
fn wrapped(text: &str) -> String {
    format!(
        "<request>\n{}\n</request>\n\nWrite the title for the run above.",
        excerpt(text).escaped
    )
}

fn seed_of(prompt: &str) -> String {
    seed_name(&prompt_head(prompt).0)
}

#[test]
fn i1191_the_name_model_sees_only_the_run_s_own_task() {
    let m4 = brief(&format!("Task: {M4_TASK}"));
    let p = plan(&m4);
    assert!(
        p.user_text
            .contains("M4 data stager, manifest and outcome isolation"),
        "{}",
        p.user_text
    );
    assert!(!p.user_text.contains("Project:"), "{}", p.user_text);
    assert!(
        !p.user_text.contains("M3 primitive slice"),
        "{}",
        p.user_text
    );
    assert_eq!(p.user_text, wrapped(M4_TASK));
    assert!(p.ask);
    let m2 = plan(&brief(&format!("Task: {M2_TASK}")));
    assert_eq!(m2.user_text, wrapped(M2_TASK));
    assert_ne!(m2.user_text, p.user_text);
}

#[test]
fn i1191_the_seed_is_the_task_without_its_label() {
    // The user guide's example (section "Run names").
    assert_eq!(
        seed_of(&brief("Task: Fix the login bug")),
        "Fix the login bug"
    );
    let m4 = seed_of(&brief(&format!("Task: {M4_TASK}")));
    let m2 = seed_of(&brief(&format!("Task: {M2_TASK}")));
    assert!(!m4.starts_with("Task"), "{m4}");
    assert!(m4.starts_with("M4 data stager"), "{m4}");
    assert!(m2.starts_with("M2 exact checker"), "{m2}");
    assert_ne!(m4, m2);
}

#[test]
fn i1191_the_markdown_forms_of_the_label_name_the_task() {
    for line in [
        "Task: M4 data stager, manifest and outcome isolation.",
        "task: M4 data stager, manifest and outcome isolation.",
        "TASK:   M4 data stager, manifest and outcome isolation.  ",
        "## Task: M4 data stager, manifest and outcome isolation.",
        "- Task: M4 data stager, manifest and outcome isolation.",
        "* **Task:** M4 data stager, manifest and outcome isolation.",
        "+ **Task**: M4 data stager, manifest and outcome isolation.",
        "**Task:** M4 data stager, manifest and outcome isolation.",
        "  Task:M4 data stager, manifest and outcome isolation.",
    ] {
        let prompt = brief(line);
        let p = plan(&prompt);
        assert_eq!(p.user_text, wrapped(M4_TASK), "{line}");
        let seed = seed_of(&prompt);
        assert!(seed.starts_with("M4 data stager"), "{line}: {seed}");
    }
}

#[test]
fn i1191_the_seed_reads_only_the_task_line_of_the_prompt_head() {
    // The seed reads the stored head, the first 2,000 characters: a `Task:` line after it names the model's text and not the seed.
    let filler = "Background paragraph about the project. ".repeat(60);
    let prompt = format!("{HEADER}\n\n{filler}\n\nTask: {M4_TASK}");
    assert!(prompt.find("Task:").unwrap() > 2000);
    assert_eq!(plan(&prompt).user_text, wrapped(M4_TASK));
    assert!(
        seed_of(&prompt).starts_with("Project medical-testable-proofs"),
        "{}",
        seed_of(&prompt)
    );
}

#[test]
fn i1191_a_task_of_fewer_than_four_words_asks_no_model() {
    let p = plan(&brief("Task: Fix the stager."));
    assert!(!p.ask, "{}", p.user_text);
    assert_eq!(p.user_text, wrapped("Fix the stager."));
}

#[test]
fn i1191_a_prompt_without_exactly_one_task_line_keeps_today_s_plan_and_seed() {
    let none = format!("{HEADER}\n\n{SIBLINGS}\n\nBuild the data stager and isolate the manifest.");
    let two = format!(
        "{HEADER}\n\nTask: {M4_TASK}\nTask: {M2_TASK}\n\nEach of the two runs takes one of the tasks above."
    );
    let not_a_label = |line: &str| brief(line);
    let mut prompts = vec![none.clone(), two.clone()];
    for line in [
        "Tasks: M4 data stager, manifest and outcome isolation.",
        "Subtask: M4 data stager, manifest and outcome isolation.",
        "Task M4 data stager, manifest and outcome isolation.",
        "Task:",
        "Task:   ",
        "**Task:**",
        "The task: M4 data stager, manifest and outcome isolation.",
    ] {
        prompts.push(not_a_label(line));
    }
    prompts.push(brief(
        "```\nTask: M4 data stager, manifest and outcome isolation.\n```",
    ));
    prompts.push(brief(
        "~~~text\nTask: M4 data stager, manifest and outcome isolation.\n~~~",
    ));
    for prompt in &prompts {
        assert_eq!(plan(prompt).user_text, wrapped(prompt), "{prompt}");
    }
    // Today's seeds, as the base gives them: the header line when no line asks for anything, the first `Task:` line with its label when
    // two of them do.
    assert_eq!(
        seed_of(&none),
        "Project medical-testable-proofs, a Lean-style checker"
    );
    assert_eq!(seed_of(&two), "Task M4 data stager, manifest and outcome");
}
