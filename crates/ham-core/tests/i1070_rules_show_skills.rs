//! Issue 1070: `ham rules show` previews what a run sends from disk. The start line takes `--skills <dir>`, `--no-skills` and `--no-rules`,
//! and the preview took none of them, so a person who starts runs with another skills folder could not see its skills and their hashes.
//! The preview now parses the three options with the start line's rules: one of `--skills` and `--no-skills`, one of `--rules` and
//! `--no-rules`.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, RULES_FORMS, RulesCommand, parse};
use ham_core::help::command_text;

fn usage(args: &[&str]) -> String {
    parse(args).expect_err("must fail").to_string()
}

#[test]
fn i1070_rules_show_takes_the_start_lines_skills_and_rules_options() {
    for (args, want) in [
        (
            vec!["rules", "show", "--skills", "sk"],
            RulesCommand::Show {
                rules: None,
                no_rules: false,
                continue_file: None,
                skills: Some("sk".into()),
                no_skills: false,
            },
        ),
        (
            vec!["rules", "show", "--no-skills"],
            RulesCommand::Show {
                rules: None,
                no_rules: false,
                continue_file: None,
                skills: None,
                no_skills: true,
            },
        ),
        (
            vec!["rules", "show", "--no-rules", "--continue", "c.md"],
            RulesCommand::Show {
                rules: None,
                no_rules: true,
                continue_file: Some("c.md".into()),
                skills: None,
                no_skills: false,
            },
        ),
        (
            vec!["rules", "show", "--rules", "d", "--skills", "sk"],
            RulesCommand::Show {
                rules: Some("d".into()),
                no_rules: false,
                continue_file: None,
                skills: Some("sk".into()),
                no_skills: false,
            },
        ),
    ] {
        let inv = parse(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        assert_eq!(inv.command, Command::Rules(want), "{args:?}");
        assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{args:?}");
    }
}

#[test]
fn i1070_rules_show_refuses_opposite_options_as_the_start_line_does() {
    assert!(
        usage(&["rules", "show", "--skills", "sk", "--no-skills"])
            .contains("--no-skills and --skills say opposite things; give one")
    );
    assert!(
        usage(&["rules", "show", "--rules", "d", "--no-rules"])
            .contains("--no-rules and --rules say opposite things; give one")
    );
}

#[test]
fn i1070_the_forms_and_the_help_name_the_options() {
    assert!(
        RULES_FORMS.contains(
            "ham rules show [--rules <path>|--no-rules] [--continue <file>] [--skills <dir>|--no-skills]"
        ),
        "{RULES_FORMS}"
    );
    let help = command_text("rules").unwrap();
    for option in ["--skills <dir>", "--no-skills", "--no-rules"] {
        let shown = help
            .split("Options of ham rules show:")
            .nth(1)
            .unwrap_or_default();
        assert!(shown.contains(option), "{option}: {help}");
    }
}
