//! Issue 1371: the reader that says why a command of a record file cannot run as written, and the rule of which sources it covers.
//!
//! A command of the lifecycle log or of the goal card that holds `$(` or a backquote anywhere (inside single quotes too: the row is the
//! engine's note, and `bash -c '...'` would run the text inside), or a `<...>` placeholder, is the agent's shorthand and not a command. A
//! placeholder is a `<` that starts a word, a `>` that ends a word and is followed by a blank or the end of the line, and between them text
//! that starts with a letter and holds no quote, `<`, `>`, `|`, `;` or `&`. A redirect is no placeholder. The project's own statement
//! (`.ham/test-command`) and the test command file sent with the run are not read by this rule: they run as before.
//!
//! The tests call pure functions and the planner; they start no process.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::command::{Shorthand, record_shorthand};
use agentd::direct::report::plan::{Plan, PlannedStep, plan, plan_for_run};
use agentd::direct::report::run::as_written_detail;
use harness_protocol::direct::{TestCommandSource, TestStepRole};
use std::path::PathBuf;

const SUBSTITUTION: &str =
    "MTP_REQUIRE_LEAN=1 python3 -m pytest -q $(goal check 2 files: 28 files)";

fn tree(label: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = common::scratch(label).join("tree");
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root
}

fn planned(source: TestCommandSource, command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    }
}

#[test]
fn i1371_text_inside_a_substitution_or_backquotes_is_shorthand_wherever_it_stands() {
    for command in [
        SUBSTITUTION,
        "python3 -m pytest -q `goal check files`",
        // Inside single quotes too: the row is a note, and a shell the command starts would read the quotes' text.
        "python3 -m pytest -q --deselect '$(goal check 2 files)'",
        "bash -c 'pytest -q $(goal check 2 files)'",
        "pytest -q \"$(goal check 2 files)\"",
        "pytest -q $((1 + 1))",
    ] {
        assert_eq!(
            record_shorthand(command),
            Some(Shorthand::Substitution),
            "{command:?}"
        );
    }
}

#[test]
fn i1371_a_placeholder_in_angle_brackets_is_shorthand() {
    for command in [
        "MTP_REQUIRE_LEAN=1 python3 -m pytest -q <goal check 2 files>",
        "MTP_REQUIRE_LEAN=1 python3 -m pytest -q <goal check 2 files> (VERIFY, a87b6e9b)",
        "TMPDIR=/tmp/s MTP_REQUIRE_LEAN=1 python3 -m pytest -q -rs <goal check 2 files> (VERIFY, fe704314)",
        "python3 -m pytest -q <cone, gate_m1b f8, lean_library nodes>",
        "pytest -q <test_file>",
        "<test_file>",
    ] {
        assert_eq!(
            record_shorthand(command),
            Some(Shorthand::Placeholder),
            "{command:?}"
        );
    }
}

#[test]
fn i1371_a_redirect_is_no_placeholder() {
    for command in [
        "pytest -q < /dev/null",
        "pytest -q <in.txt >out.txt",
        "pytest -q 2>err.txt",
        "pytest -q <in.txt 2>err.txt",
        "pytest -q",
        "python3 -m pytest -q -m 'not slow'",
        // Text inside angle brackets that does not start with a letter, or holds a quote or a shell operator, is no placeholder.
        "pytest -q <1 file>",
        "pytest -q <a|b>",
        "pytest -q <a;b>",
        "pytest -q <a&b>",
        "pytest -q <'a'>",
        // A `<` that does not start a word, a `>` that does not end one, and a `>` with a character right after it.
        "pytest -q x<goal>",
        "pytest -q <goal >",
        "pytest -q <goal>x",
    ] {
        assert_eq!(record_shorthand(command), None, "{command:?}");
    }
}

#[test]
fn i1371_the_rule_marks_steps_of_the_log_and_the_card_and_says_which_kind_and_file() {
    let log = as_written_detail(&planned(TestCommandSource::LifecycleLog, SUBSTITUTION)).unwrap();
    assert!(log.starts_with("could not run as written: "), "{log}");
    assert!(log.contains("$( )") && log.contains("run log"), "{log}");
    let card = as_written_detail(&planned(
        TestCommandSource::GoalCard,
        "pytest -q <goal check 2 files>",
    ))
    .unwrap();
    assert!(card.starts_with("could not run as written: "), "{card}");
    assert!(
        card.contains("angle brackets") && card.contains("goal card"),
        "{card}"
    );
    // One line: the summary shows the second line of the step beside the reason.
    assert!(!log.contains('\n') && !card.contains('\n'));
    assert_eq!(
        as_written_detail(&planned(
            TestCommandSource::LifecycleLog,
            "python3 -m pytest -q"
        )),
        None
    );
}

#[test]
fn i1371_the_test_command_file_and_a_detected_command_are_not_marked() {
    for source in [
        TestCommandSource::TestCommandFile,
        TestCommandSource::Detected,
    ] {
        for command in [SUBSTITUTION, "pytest -q <goal check 2 files>"] {
            assert_eq!(
                as_written_detail(&planned(source, command)),
                None,
                "{source:?} {command:?}"
            );
        }
    }
}

/// The same text as a line of `.ham/test-command` and of the sent test command file: planned with the source of a test command file, which
/// the rule leaves to run as before.
#[test]
fn i1371_the_same_substitution_from_the_project_file_or_the_sent_file_is_not_marked() {
    let file = format!("{SUBSTITUTION}\n");
    let root = tree("i1371-project-file", &[(".ham/test-command", &file)]);
    let Plan::Steps(own) = plan(&root) else {
        panic!("no plan from .ham/test-command");
    };
    let bare = tree("i1371-sent-file", &[("README.md", "x\n")]);
    let Plan::Steps(sent) = plan_for_run(&bare, Some(&file), None).0 else {
        panic!("no plan from the sent file");
    };
    for steps in [own, sent] {
        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(steps[0].source, TestCommandSource::TestCommandFile);
        assert_eq!(steps[0].command, SUBSTITUTION);
        assert_eq!(as_written_detail(&steps[0]), None);
    }
}
