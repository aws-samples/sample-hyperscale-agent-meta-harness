//! Issue 1262: `ham decisions [--all] [--json] [--download <file>]` parses; a bad option or a missing file name is refused with one sentence; the
//! word is a subcommand of the registry, its help and the chat box's router, and its argv reads back the same.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, SUBCOMMANDS, parse};
use ham_core::registry::{EffectClass, class_of};
use ham_core::router::{RouteContext, RouteOutcome, route};

fn one_sentence(e: &str) -> bool {
    e.starts_with("usage: ")
        && !e.contains('\n')
        && e.trim_end().ends_with(|c: char| c != ',' && c != ';')
}

#[test]
fn i1262_decisions_parses_with_json_and_download() {
    let inv = parse(&["decisions"]).unwrap();
    assert_eq!(
        inv.command,
        Command::Decisions {
            all: false,
            download: None
        }
    );
    assert!(!inv.json);
    let inv = parse(&["decisions", "--json"]).unwrap();
    assert_eq!(
        inv.command,
        Command::Decisions {
            all: false,
            download: None
        }
    );
    assert!(inv.json);
    let inv = parse(&["--json", "decisions", "--download", "open.md"]).unwrap();
    assert_eq!(
        inv.command,
        Command::Decisions {
            all: false,
            download: Some("open.md".into())
        }
    );
    assert!(inv.json);
    assert!(SUBCOMMANDS.contains(&"decisions"));
}

#[test]
fn i1262_a_bad_option_or_a_missing_file_name_is_refused_with_one_sentence() {
    for args in [
        &["decisions", "--every"][..],
        &["decisions", "--download"][..],
        &["decisions", "--download", ""][..],
        &["decisions", "01K5ZQ4T8M3N6P7R9S0V1W2X3A"][..],
        &["decisions", "--download", "a.md", "--download", "b.md"][..],
    ] {
        let e = parse(args).unwrap_err().to_string();
        assert!(one_sentence(&e), "{args:?}: {e}");
        assert!(e.contains("ham decisions"), "{args:?}: {e}");
    }
}

#[test]
fn i1262_the_list_reads_and_the_download_writes_one_local_file() {
    assert_eq!(
        class_of(&Command::Decisions {
            all: false,
            download: None
        }),
        EffectClass::ReadOnly
    );
    assert_eq!(
        class_of(&Command::Decisions {
            all: false,
            download: Some("x.md".into())
        }),
        EffectClass::LocalWrite
    );
}

#[test]
fn i1262_the_chat_box_routes_the_word_to_the_shell_parser() {
    match route("/decisions", &RouteContext::default()) {
        RouteOutcome::Command { invocation, .. } => {
            assert_eq!(
                invocation.command,
                Command::Decisions {
                    all: false,
                    download: None
                }
            );
        }
        other => panic!("{other:?}"),
    }
    match route("ham decisions --json", &RouteContext::default()) {
        RouteOutcome::Command {
            invocation, argv, ..
        } => {
            assert!(invocation.json);
            assert_eq!(parse(&argv).unwrap(), invocation);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1262_help_names_the_command_its_options_and_how_to_answer() {
    let text = ham_core::help::command_text("decisions").expect("help for decisions");
    for want in [
        "ham decisions",
        "--download <file>",
        "--json",
        "ham say <runId>",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
}

/// Issue 1542: `--all` parses, its argv reads back the same, and the days of the list are a setting: 7 by default, 0 for no limit.
#[test]
fn i1542_all_is_an_option_and_the_days_are_a_setting_of_7() {
    use ham_core::settings::{DefaultValue, Key, Kind};
    let inv = parse(&["decisions", "--all"]).expect("--all is an option");
    assert_ne!(inv.command, parse(&["decisions"]).unwrap().command);
    match route("/decisions --all", &RouteContext::default()) {
        RouteOutcome::Command { argv, .. } => assert_eq!(parse(&argv).unwrap(), inv),
        other => panic!("{other:?}"),
    }
    let row = Key::lookup("ui.decisions_days").expect("the key").row();
    assert_eq!(row.default, DefaultValue::Number(7));
    assert!(matches!(row.kind, Kind::Number { min: 0, .. }));
}
