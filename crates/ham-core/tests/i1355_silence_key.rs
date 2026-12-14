//! Issue 1355: a run's own silence limit. `run.silence_minutes` (whole minutes, 1 to 60, unset by default) and `--silence-minutes
//! <minutes>` (the same range, wins over the key for that run) send `providerSilenceS` in seconds (protocol 1.88.0): the seconds the engine may
//! go without output before the harness cancels the prompt, and the engine's own limit on one silent model request is that value less 120 s.
//! Unset sends no member, so the run keeps the stage's value and the request is byte for byte the one an older client sends.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{Config, parse_config};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use serde_json::Value;

const PROMPT: &str = "Think for a long time, then add the tests";
const KEY: &str = "run.silence_minutes";

fn parse_start(extra: &[&str]) -> Result<Command, String> {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    parse(&words).map(|i| i.command).map_err(|e| e.to_string())
}

fn request(cfg: &Config, extra: &[&str]) -> Value {
    let Command::StartDirect(a) = parse_start(extra).unwrap() else {
        panic!("{extra:?} is not a direct start");
    };
    let run = resolve_run_settings(cfg, &|_| None, &a, false).unwrap();
    serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
}

#[test]
fn i1355_the_key_sends_its_minutes_in_seconds() {
    let cfg = parse_config("configVersion = 1\n[run]\nsilence_minutes = 60\n").unwrap();
    assert_eq!(request(&cfg, &[])["providerSilenceS"], 3_600);
    // A set value is always sent, also 15 minutes: the stage may differ from 900 s.
    let cfg = parse_config("configVersion = 1\n[run]\nsilence_minutes = 15\n").unwrap();
    assert_eq!(request(&cfg, &[])["providerSilenceS"], 900);
}

#[test]
fn i1355_the_option_wins_over_the_key_for_its_run() {
    let cfg = parse_config("configVersion = 1\n[run]\nsilence_minutes = 60\n").unwrap();
    assert_eq!(
        request(&cfg, &["--silence-minutes", "30"])["providerSilenceS"],
        1_800
    );
    assert_eq!(
        request(&Config::default(), &["--silence-minutes", "1"])["providerSilenceS"],
        60
    );
    // The option needs no goal loop.
    assert_eq!(
        request(
            &Config::default(),
            &["--goal", "off", "--silence-minutes", "60"]
        )["providerSilenceS"],
        3_600
    );
}

/// Guard: unset sends no member, so the request is byte for byte the one an older client sends.
#[test]
fn i1355_unset_sends_no_member() {
    let body = request(&Config::default(), &[]);
    assert!(body.get("providerSilenceS").is_none(), "{body}");
}

#[test]
fn i1355_the_key_refuses_0_and_61() {
    for bad in ["0", "61"] {
        let text = format!("configVersion = 1\n[run]\nsilence_minutes = {bad}\n");
        let e = parse_config(&text)
            .err()
            .unwrap_or_else(|| panic!("TRIGGER: run.silence_minutes = {bad} is refused"));
        let e = e.to_string();
        assert!(e.contains(KEY) && e.contains("1 to 60"), "{bad}: {e}");
    }
    assert!(parse_config("configVersion = 1\n[run]\nsilence_minutes = 1\n").is_ok());
}

#[test]
fn i1355_the_option_refuses_0_61_and_a_word() {
    for (bad, want) in [
        (vec!["--silence-minutes", "0"], "1 to 60"),
        (vec!["--silence-minutes", "61"], "1 to 60"),
        (vec!["--silence-minutes", "soon"], "1 to 60"),
        (vec!["--silence-minutes", "1.5"], "1 to 60"),
        (vec!["--silence-minutes"], "--silence-minutes"),
        (
            vec!["--silence-minutes", "30", "--silence-minutes", "40"],
            "given twice",
        ),
    ] {
        let e = parse_start(&bad).unwrap_err();
        assert!(
            e.contains(want) && e.contains("--silence-minutes"),
            "{bad:?}: {e}"
        );
    }
    for good in ["1", "15", "60"] {
        assert!(parse_start(&["--silence-minutes", good]).is_ok(), "{good}");
    }
}

#[test]
fn i1355_the_settings_row_has_its_wire_member_and_flag() {
    let key = Key::lookup(KEY).expect("TRIGGER: the registry knows run.silence_minutes");
    let row = key.row();
    assert_eq!(row.file, ("run", "silence_minutes"));
    assert_eq!(
        row.kind,
        Kind::Number {
            min: 1,
            max: 60,
            unit: "minutes"
        }
    );
    assert_eq!(row.default, DefaultValue::Absent);
    assert_eq!(row.wire, Some("providerSilenceS"));
    assert_eq!(row.flag, "--silence-minutes <minutes>");
    assert_eq!(row.group, Group::Limits);
    for words in ["120", "stage", "--silence-minutes"] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

/// The registry holds 72 client keys: issue 1319's `run.delivery_workflow_files` is the 71st and this key the 72nd, the last.
#[test]
fn i1355_the_key_is_the_72nd_after_the_workflow_files_key() {
    assert_eq!(Key::ALL.len(), 72);
    assert_eq!(Key::ALL[70], Key::RunDeliveryWorkflowFiles);
    assert_eq!(Key::ALL.get(71).copied(), Key::lookup(KEY));
    assert_eq!(ham_core::config::KEYS.get(71).copied(), Some((KEY, KEY)));
}

#[test]
fn i1355_the_origin_is_the_flag_then_the_file_and_the_flag_is_written_back() {
    let cfg = parse_config("configVersion = 1\n[run]\nsilence_minutes = 60\n").unwrap();
    let origin = |extra: &[&str]| {
        let Command::StartDirect(a) = parse_start(extra).unwrap() else {
            panic!("a direct start");
        };
        resolve_run_settings(&cfg, &|_| None, &a, false)
            .unwrap()
            .origins()
            .iter()
            .find(|(k, _)| k.row().name == KEY)
            .map(|(_, o)| *o)
    };
    assert_eq!(origin(&["--silence-minutes", "20"]), Some(Origin::Flag));
    assert_eq!(origin(&[]), Some(Origin::File));
    let inv = parse(&[PROMPT, "--s3-only", "--direct", "--silence-minutes", "20"]).unwrap();
    let argv = inv.to_argv();
    assert!(
        argv.windows(2).any(|w| w == ["--silence-minutes", "20"]),
        "{argv:?}"
    );
    assert_eq!(
        parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap(),
        inv
    );
}

#[test]
fn i1355_the_user_guide_table_names_the_key() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    assert!(guide.contains(KEY));
    assert!(guide.contains("--silence-minutes"));
}

/// The Silence row of the user guide's limits table names the run's own setting. Only the key is pinned, not the wording. The glossary and
/// the feature list are pinned by the repository's documentation tests instead: the public export leaves those two pages out, so a crate
/// test, which it keeps, does not read them.
#[test]
fn i1355_the_silence_rows_of_the_docs_name_the_key() {
    let (rel, start) = ("docs/user-guide.md", "| Silence | ");
    let text =
        std::fs::read_to_string(format!("{}/../../{rel}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let line = text
        .lines()
        .find(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("{rel} has no line starting {start:?}"));
    assert!(line.contains(KEY), "{rel}: {line}");
}
