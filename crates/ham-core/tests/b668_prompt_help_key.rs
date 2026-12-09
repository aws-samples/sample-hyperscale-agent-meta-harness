//! The client key `run.prompt_help`. On (the default), the New run form asks the helper model for a clearer wording of the prompt
//! when it is sent and shows it beside the typed text. Off, the prompt goes as typed and no helper is asked. The key belongs to the
//! terminal app alone: it never reaches a request, so a request with the key on, off or unset is byte for byte the same, and the command
//! line reads it nowhere.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{KEYS, PROMPT_HELP_DEFAULT, parse_config, prompt_help_on};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, Order, ROWS};

fn resolved(config: &str) -> ham_core::request::ResolvedRun {
    let args = match parse(&["Add a health check", "--s3-only", "--direct"])
        .unwrap()
        .command
    {
        Command::StartDirect(args) | Command::Continue(args, _) => args,
        other => panic!("not a start: {other:?}"),
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false).unwrap()
}

fn request_bytes(config: &str) -> Vec<u8> {
    serde_json::to_vec(&resolved(config).request(DirectInputs::default()).unwrap()).unwrap()
}

const OFF: &str = "configVersion = 1\n[run]\nprompt_help = false\n";
const ON: &str = "configVersion = 1\n[run]\nprompt_help = true\n";
const PLAIN: &str = "configVersion = 1\n";

#[test]
fn b668_the_registry_has_the_key_as_a_switch_that_is_on_by_default() {
    let key = Key::lookup("run.prompt_help").expect("the registry knows the key");
    assert_eq!(key, Key::RunPromptHelp);
    let row = key.row();
    assert_eq!(row.key, Key::RunPromptHelp);
    assert_eq!(row.file, ("run", "prompt_help"));
    assert_eq!(row.name, "run.prompt_help");
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, None, "the key adds nothing to a request");
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.label, "Prompt help");
    assert_eq!(row.order, Order::FileOnly);
    assert_eq!(row.applies, Applies::NextRun);
    assert_eq!((row.flag, row.env), ("", ""));
    assert!(!row.security);
    assert_eq!(
        row.help,
        "On, the New run form asks the helper model for a clearer wording of your prompt when you send it and shows it beside yours: Enter sends yours, s sends the suggestion. The helper reads the typed prompt and nothing else. Off, the prompt goes as typed."
    );
    assert!(!row.help.contains("300"), "prompt help has no length rule");
    // The row is the fourth from the end, after the row of the prompt as
    // the goal.
    assert_eq!(Key::ALL.len(), 64);
    assert_eq!(ROWS.len(), 64);
    assert_eq!(KEYS.len(), 64);
    assert_eq!(Key::ALL[Key::ALL.len() - 11], Key::RunPromptHelp);
    assert_eq!(Key::ALL[Key::ALL.len() - 12], Key::RunPromptAsGoal);
    assert_eq!(ROWS[ROWS.len() - 11].key, Key::RunPromptHelp);
    assert_eq!(
        KEYS[KEYS.len() - 11],
        ("run.prompt_help", "run.prompt_help")
    );
}

#[test]
fn b668_prompt_help_is_on_unless_the_file_says_false() {
    const { assert!(PROMPT_HELP_DEFAULT) };
    assert!(prompt_help_on(&parse_config(PLAIN).unwrap()));
    assert!(prompt_help_on(&parse_config(ON).unwrap()));
    assert!(!prompt_help_on(&parse_config(OFF).unwrap()));
    // Another key of the same table does not switch it.
    assert!(prompt_help_on(
        &parse_config("configVersion = 1\n[run]\ngoal = false\n").unwrap()
    ));
}

#[test]
fn b668_the_key_never_reaches_a_request() {
    let plain = request_bytes(PLAIN);
    assert_eq!(plain, request_bytes(ON), "on: the same request");
    assert_eq!(plain, request_bytes(OFF), "off: the same request");
    let text = String::from_utf8(plain).unwrap().to_lowercase();
    assert!(
        !text.contains("prompthelp") && !text.contains("prompt_help"),
        "{text}"
    );
}

#[test]
fn b668_the_resolved_run_says_where_the_value_came_from() {
    assert_eq!(resolved(OFF).origin(Key::RunPromptHelp), Some(Origin::File));
    assert_eq!(resolved(ON).origin(Key::RunPromptHelp), Some(Origin::File));
    assert_eq!(
        resolved(PLAIN).origin(Key::RunPromptHelp),
        Some(Origin::Default)
    );
}

#[test]
fn b668_the_file_takes_the_key_only_in_its_table_and_as_a_boolean() {
    assert!(parse_config(OFF).is_ok());
    assert!(parse_config(ON).is_ok());
    assert!(parse_config("configVersion = 1\n[run]\nprompt_help = \"off\"\n").is_err());
    assert!(parse_config("configVersion = 1\nprompt_help = false\n").is_err());
    assert!(parse_config("configVersion = 1\n[ui]\nprompt_help = false\n").is_err());
}
