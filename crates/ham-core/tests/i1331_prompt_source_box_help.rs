//! Issue 1331: the message box and the help of the two new prompt sources. A start line, a check line or a follow-up typed in the message box
//! with `--prompt-file <path>` or `--prompt -` is refused with one sentence that names the shell form: the box has no standard input to read
//! and opens no form that would drop the file. The help lists `--prompt-file <path>` and `--prompt -` for a new run and for `ham continue`.
#![allow(clippy::unwrap_used)]

use ham_core::help;
use ham_core::router::{RouteContext, RouteOutcome, route};

const RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

/// The sentence of the box, word for word.
const IN_A_SHELL: &str = "--prompt-file and --prompt - run from a shell: the message box has no standard input and opens no form for a file; start the run from a shell with ham --prompt-file <path> <target> --direct, or cat <path> | ham --prompt - <target> --direct";

fn focus() -> RouteContext {
    RouteContext {
        focused_run: Some(RUN.to_string()),
        tainted: false,
    }
}

#[test]
fn i1331_the_message_box_refuses_both_forms_with_one_sentence() {
    for line in [
        "ham --prompt-file brief.md --s3-only --direct",
        "ham --prompt - --s3-only --direct",
        "ham --prompt-file brief.md --repo cc:hamh-e2e-calc --direct --check",
        "ham --prompt - --s3-only --direct --check",
        "ham \"--prompt-file\" brief.md --s3-only --direct",
        &format!("ham continue {RUN} --prompt-file brief.md"),
        &format!("ham continue {RUN} --prompt -"),
        "ham continue --ref PROJ-7 --prompt-file brief.md",
    ] {
        match route(line, &focus()) {
            RouteOutcome::Refused { reason, .. } => assert_eq!(reason, IN_A_SHELL, "{line}"),
            other => panic!("{line}: {other:?}"),
        }
    }
}

#[test]
fn i1331_the_message_box_still_opens_the_form_for_a_prompt_given_as_text() {
    for line in [
        "ham \"fix the parser\" --s3-only --direct",
        "ham --prompt \"-x is a flag\" --s3-only --direct",
    ] {
        assert!(
            matches!(route(line, &focus()), RouteOutcome::StartForm { .. }),
            "{line}: {:?}",
            route(line, &focus())
        );
    }
}

#[test]
fn i1331_the_help_lists_both_forms_for_a_new_run_and_for_continue() {
    let top = help::top_text();
    let cont = help::command_text("continue").unwrap();
    for (what, text) in [("the top help", &top), ("ham help continue", &cont)] {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("--prompt-file <path>"), "{what}:\n{text}");
        assert!(flat.contains("--prompt -"), "{what}:\n{text}");
        assert!(flat.contains("standard input"), "{what}:\n{text}");
    }
    // `ham continue` lists the option as a row of its Options section.
    let section = cont.split("\nOptions:\n").nth(1).unwrap();
    assert!(
        section
            .lines()
            .any(|l| l.trim_start().starts_with("--prompt-file <path>")),
        "{cont}"
    );
}

#[test]
fn i1331_the_value_of_prompt_file_is_never_a_flag_of_its_own() {
    // `--json` and `--help` after `--prompt-file` are its value, as after `--prompt` (the shared table of options that take a value).
    assert_eq!(
        help::request(&["--prompt-file", "--help", "--s3-only", "--direct"]),
        None
    );
    let inv =
        ham_core::command::parse(&["--prompt-file", "--json", "--s3-only", "--direct"]).unwrap();
    assert!(!inv.json, "{inv:?}");
}
