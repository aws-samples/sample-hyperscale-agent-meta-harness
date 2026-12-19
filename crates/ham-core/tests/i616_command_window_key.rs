//! Issue 616: a run's own command window. `run.command_window_minutes` (whole minutes, 0 to 1,440, unset by default) sends `commandWindowS` in
//! seconds (protocol 1.90.0): how far back the evidence that a command is running reaches, so a job whose CPU comes in bursts still holds the
//! stop rule. 0 judges each sample interval alone. Unset sends no member, so the run keeps the stage's window and the request is byte for byte
//! the one an older client sends.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{Config, parse_config};
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind, ROWS};
use serde_json::Value;

const PROMPT: &str = "Run the slow suite and fix what fails";
const KEY: &str = "run.command_window_minutes";

fn request(cfg: &Config) -> Value {
    let words = [PROMPT, "--s3-only", "--direct"];
    let Command::StartDirect(a) = parse(&words).unwrap().command else {
        panic!("not a direct start");
    };
    let run = resolve_run_settings(cfg, &|_| None, &a, false).unwrap();
    serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
}

fn with(minutes: &str) -> Config {
    parse_config(&format!(
        "configVersion = 1\n[run]\ncommand_window_minutes = {minutes}\n"
    ))
    .unwrap()
}

#[test]
fn i616_the_key_sends_its_minutes_in_seconds() {
    assert_eq!(request(&with("10"))["commandWindowS"], 600);
    assert_eq!(request(&with("240"))["commandWindowS"], 14_400);
    // 0 is a choice of its own: each interval alone.
    assert_eq!(request(&with("0"))["commandWindowS"], 0);
}

/// Guard: unset sends no member, so the request is byte for byte the one an older client sends.
#[test]
fn i616_unset_sends_no_member() {
    let body = request(&Config::default());
    assert!(body.get("commandWindowS").is_none(), "{body}");
}

#[test]
fn i616_the_key_refuses_1441() {
    let e = parse_config("configVersion = 1\n[run]\ncommand_window_minutes = 1441\n")
        .err()
        .unwrap_or_else(|| panic!("TRIGGER: run.command_window_minutes = 1441 is refused"))
        .to_string();
    assert!(e.contains(KEY) && e.contains("0 to 1440"), "{e}");
}

#[test]
fn i616_the_row_is_a_limit_of_the_file_on_the_wire_member() {
    let row = Key::lookup(KEY)
        .expect("TRIGGER: the registry has run.command_window_minutes")
        .row();
    assert_eq!(row.file, ("run", "command_window_minutes"));
    assert_eq!(row.wire, Some("commandWindowS"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.default, DefaultValue::Absent);
    assert!(
        matches!(
            row.kind,
            Kind::Number {
                min: 0,
                max: 1440,
                ..
            }
        ),
        "{:?}",
        row.kind
    );
    for words in ["0", "stage", "30 minutes"] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn i616_the_key_is_the_74th_after_engine_preview() {
    assert_eq!(Key::ALL.len(), 81);
    assert_eq!(ROWS.len(), 81);
    assert_eq!(Key::ALL[73], Key::EnginePreview);
    assert_eq!(Key::ALL.get(77).copied(), Key::lookup(KEY));
    assert_eq!(ham_core::config::KEYS.get(77).copied(), Some((KEY, KEY)));
}

/// Issue 616, the review of the command window: the key takes up to 1,440 minutes (86,400 s, the longest command grace) and refuses 1,441.
#[test]
fn i616_the_key_takes_1440_minutes_and_refuses_1441() {
    assert_eq!(request(&with("1440"))["commandWindowS"], 86_400);
    let e = parse_config("configVersion = 1\n[run]\ncommand_window_minutes = 1441\n")
        .err()
        .unwrap_or_else(|| panic!("run.command_window_minutes = 1441 is refused"))
        .to_string();
    assert!(e.contains(KEY) && e.contains("0 to 1440"), "{e}");
}
