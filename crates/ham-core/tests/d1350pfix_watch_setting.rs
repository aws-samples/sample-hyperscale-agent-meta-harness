//! Review of issue 1350: the client setting `run.watch_no_progress_after_minutes`. It is one row of the registry (whole minutes, 1 to
//! 1,440, no default, the Run group, the switch `--no-progress-after <minutes>`, no request member), the file takes it inside those bounds,
//! and the usage error of `--until no_progress` without a threshold names both the switch and the setting. `--oldest` takes the threshold
//! too, and its form line and the help say so.
#![allow(clippy::unwrap_used)]

use ham_core::command::parse;
use ham_core::config::parse_config;
use ham_core::settings::{DefaultValue, Group, Key, Kind};

const KEY: &str = "run.watch_no_progress_after_minutes";
const SENTENCE: &str = "no_progress needs a threshold: pass --no-progress-after <minutes> or set run.watch_no_progress_after_minutes";

#[test]
fn d1350pfix_the_setting_is_one_row_of_the_registry() {
    let key =
        Key::lookup(KEY).unwrap_or_else(|| panic!("TRIGGER: {KEY} is no key of the registry"));
    let row = key.row();
    assert_eq!(row.name, KEY);
    assert_eq!(row.file, ("run", "watch_no_progress_after_minutes"));
    assert_eq!(
        row.kind,
        Kind::Number {
            min: 1,
            max: 1_440,
            unit: "minutes"
        }
    );
    assert_eq!(row.default, DefaultValue::Absent);
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.flag, "--no-progress-after <minutes>");
    assert_eq!(row.wire, None, "the threshold rides in no request");
    assert!(
        row.env.is_empty(),
        "the setting has no environment variable"
    );
    // No run reads it: the next `ham watch` does, and the chat box at once, as `run.runway_ask_hours` is read by `ham runs`.
    assert_eq!(
        row.applies,
        ham_core::settings::Applies::Now,
        "TRIGGER: the row says a run reads the threshold"
    );
}

#[test]
fn d1350pfix_the_file_takes_1_to_1440_minutes() {
    for good in ["1", "20", "1440"] {
        let text = format!("configVersion = 1\n[run]\nwatch_no_progress_after_minutes = {good}\n");
        assert!(
            parse_config(&text).is_ok(),
            "TRIGGER: {good}: {:?}",
            parse_config(&text).err().map(|e| e.to_string())
        );
    }
    for bad in ["0", "1441"] {
        let text = format!("configVersion = 1\n[run]\nwatch_no_progress_after_minutes = {bad}\n");
        let e = parse_config(&text).err().unwrap().to_string();
        assert!(e.contains(KEY) && e.contains("1 to 1440"), "{bad}: {e}");
    }
}

#[test]
fn d1350pfix_the_usage_error_names_the_switch_and_the_setting() {
    let e = parse(&["watch", "--session", "s1", "--until", "no_progress"])
        .unwrap_err()
        .to_string();
    assert!(e.contains(SENTENCE), "TRIGGER: {e}");
    assert_eq!(ham_core::command::NO_PROGRESS_NEEDS_THRESHOLD, SENTENCE);
}

#[test]
fn d1350pfix_the_help_names_the_setting_and_the_threshold_of_oldest() {
    let text = ham_core::help::command_text("watch").unwrap();
    assert!(
        text.contains(
            "ham watch --session <name> --oldest [--heartbeat <seconds>] [--stale-after <seconds>] [--no-progress-after <minutes>]"
        ),
        "TRIGGER: {text}"
    );
    assert!(text.contains(KEY), "{text}");
}

/// The file's threshold is the threshold of a watch, never of an acknowledgment: `--ack` with the setting in the file carries none, so the
/// command's argv is one the parser takes again (`--ack` refuses `--no-progress-after`), and a watch with the setting carries it.
#[test]
fn d1350pfix_the_file_threshold_feeds_a_watch_and_never_an_ack() {
    use ham_core::command::{Command, FileInputs, parse_with_file};
    let file = FileInputs {
        preview: Vec::new(),
        no_progress_after_s: Some(1_200),
    };
    let ack = [
        "watch",
        "--session",
        "s1",
        "--ack",
        "01M5A2R7K3C9XJ4D8E6FQ0WT1N:01M5A2R7K3000000000000000R",
    ];
    let inv = parse_with_file(&ack, &file).unwrap();
    let Command::WatchSession(w) = &inv.command else {
        panic!("{inv:?}");
    };
    assert_eq!(
        w.no_progress_after_s, None,
        "TRIGGER: an ack took the file's threshold"
    );
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
    let watch = parse_with_file(&["watch", "--session", "s1", "--once"], &file).unwrap();
    let Command::WatchSession(w) = &watch.command else {
        panic!("{watch:?}");
    };
    assert_eq!(w.no_progress_after_s, Some(1_200));
}
