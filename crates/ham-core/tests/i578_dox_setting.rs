//! Issue 578: the client setting `run.dox` picks the DOX starter `ham rules init` installs in the skill `lifecycle-delivery`: `off` (a starter whose
//! first line is `DOX off`, so the harness writes no DOX starter), `on` (the default: today's starter byte for byte) and `hard` (the starter with a
//! Verification section that names the shipped lint `scripts/dox_lint.py`). It is read by `ham rules init` and rides in no request. These tests pin
//! the registry row, the three words of `ham config set` and of the file, and the row of the reference table.
#![allow(clippy::unwrap_used)]

use ham_core::config::{Config, KEYS, get_key, read_config, set_key, unset_key};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Order, ROWS, reference_markdown};

fn key() -> Key {
    Key::lookup("run.dox").expect("the registry has a row for run.dox")
}

#[test]
fn i578_the_registry_has_a_run_dox_row_with_three_values_and_default_on() {
    let key = key();
    assert_eq!(
        Key::RunWatchNoProgressAfterMinutes as usize + 1,
        key as usize
    );
    assert_eq!(ROWS.len(), Key::ALL.len());
    assert_eq!(KEYS.len(), Key::ALL.len());
    let row = key.row();
    assert_eq!(row.name, "run.dox");
    assert_eq!(row.file, ("run", "dox"));
    assert_eq!(row.kind.word(), "dox");
    assert_eq!(row.kind.type_text(), "off, on or hard");
    assert_eq!(row.default_text, "on");
    assert_eq!(row.default, DefaultValue::Absent);
    assert_eq!((row.env, row.flag), ("", ""));
    assert_eq!(row.order, Order::FileOnly);
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.applies, Applies::NextRun);
    assert_eq!(row.since, 1);
    assert_eq!(
        row.wire, None,
        "the starter is a user file, not a request member"
    );
    assert!(!row.security);
    for word in [
        "off",
        "on",
        "hard",
        "ham rules init",
        "DOX off",
        "dox_lint.py",
    ] {
        assert!(
            row.help.contains(word),
            "the help names {word}: {}",
            row.help
        );
    }
}

#[test]
fn i578_config_set_takes_off_on_and_hard_in_any_case_and_refuses_another_word_with_the_three() {
    for word in ["off", "on", "hard"] {
        let cfg = set_key(&Config::default(), "run.dox", word).unwrap();
        assert_eq!(get_key(&cfg, "run.dox").unwrap().as_deref(), Some(word));
        let back = unset_key(&cfg, "run.dox").unwrap();
        assert_eq!(get_key(&back, "run.dox").unwrap(), None);
    }
    for (given, stored) in [("OFF", "off"), (" On ", "on"), ("HaRd", "hard")] {
        let cfg = set_key(&Config::default(), "run.dox", given).unwrap();
        assert_eq!(get_key(&cfg, "run.dox").unwrap().as_deref(), Some(stored));
    }
    for bad in ["strict", "true", "", "soft"] {
        let err = set_key(&Config::default(), "run.dox", bad)
            .unwrap_err()
            .to_string();
        assert!(err.contains("off, on or hard"), "{bad:?}: {err}");
    }
}

#[test]
fn i578_the_file_reads_each_value_under_run_and_refuses_another_with_the_three_words() {
    for word in ["off", "on", "hard"] {
        let read = read_config(&format!("configVersion = 1\n\n[run]\ndox = \"{word}\"\n"));
        assert!(!read.has_errors(), "{word}: {}", read.render_errors());
        assert_eq!(
            get_key(&read.config, "run.dox").unwrap().as_deref(),
            Some(word)
        );
    }
    for bad in ["\"strict\"", "true", "1"] {
        let read = read_config(&format!("configVersion = 1\n\n[run]\ndox = {bad}\n"));
        assert!(read.has_errors(), "{bad} is refused");
        let text = read.render_errors();
        assert!(text.contains("run.dox"), "{bad}: {text}");
        assert!(
            text.contains("\"off\", \"on\" or \"hard\""),
            "{bad}: the finding names the three words: {text}"
        );
    }
}

#[test]
fn i578_the_reference_table_lists_run_dox_with_its_type_and_default() {
    let table = reference_markdown();
    let line = table
        .lines()
        .find(|l| l.starts_with("| `run.dox` |"))
        .unwrap_or_else(|| panic!("no row in {table}"));
    assert!(line.contains("| off, on or hard |"), "{line}");
    assert!(line.contains("| on |"), "{line}");
    assert!(line.ends_with("| next run |"), "{line}");
}

#[test]
fn i578_the_crate_notes_name_a_row_by_its_place_and_not_the_number_of_rows() {
    let notes = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/AGENTS.md")).unwrap();
    let flat = notes.split_whitespace().collect::<Vec<_>>().join(" ");
    let counted = |before: &str| {
        let word = before.rsplit_once(" of the ").map(|(_, word)| word);
        word.is_some_and(|word| word.parse::<usize>().is_ok())
    };
    assert!(!flat.split(" registry row").any(counted));
    // Issue 1541: two changes that each add a row merge without a conflict and leave a wrong number.
    let source = include_str!("../src/settings.rs");
    let source = source.lines().filter(|l| l.starts_with("//!"));
    let words: Vec<&str> = source
        .chain([flat.as_str()])
        .flat_map(str::split_whitespace)
        .collect();
    // `the 74th;` and `the 38th row`, and not the 95th percentile.
    let numbered = |w: &[&str]| {
        let bare = w[1].trim_matches(|c: char| !c.is_alphanumeric());
        let digits = bare.trim_end_matches(char::is_alphabetic);
        let nth = digits.parse::<usize>().is_ok()
            && ["st", "nd", "rd", "th"].contains(&&bare[digits.len()..]);
        let alone = w[0].ends_with("the") && w[1].ends_with([';', ',', ')', ':']);
        nth && (alone || w[2].starts_with("row") || w[2].starts_with("registry"))
    };
    let numbered: Vec<_> = words.windows(3).filter(|w| numbered(w)).collect();
    assert!(numbered.is_empty(), "{numbered:?}");
}
