//! Issue 1475: the setting `ui.failed_output_lines`, how many of the last lines of each failed step's output `ham pull` and `ham watch` print
//! under the `Tests` line. A whole number from 0 to 16, 16 by default (the protocol's `MAX_SUMMARY_DETAILS`, the lines under the Tests
//! sentence of EVIDENCE.md); 0 prints no block. No flag and no environment variable take part and it rides in no request. One registry row,
//! before `ui.decisions_days` (issue 1542). The card prints the blocks it gives right after its `Tests` line.
#![allow(clippy::unwrap_used)]

use ham_core::config::{
    Config, DEFAULT_FAILED_OUTPUT_LINES, failed_output_lines, get_key, parse_config, set_key,
    unset_key,
};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, Order};

const KEY: &str = "ui.failed_output_lines";

#[test]
fn i1475_the_key_is_a_row_of_the_registry_a_number_from_0_to_16() {
    let key = Key::lookup(KEY).expect("the registry knows ui.failed_output_lines");
    assert_eq!(Key::TagsMeaningSearch as usize + 1, key as usize);
    assert_eq!(
        Key::UiFailedOutputLines as usize + 1,
        Key::UiDecisionsDays as usize
    );
    assert_eq!(
        Key::UiDecisionsDays as usize + 1,
        Key::RunRustOnInstances as usize
    );
    assert_eq!(
        Key::RunRustOnInstances as usize + 1,
        Key::RunModelRegion as usize
    );
    let row = key.row();
    assert_eq!(row.file, ("ui", "failed_output_lines"));
    assert_eq!(
        row.kind,
        Kind::Number {
            min: 0,
            max: 16,
            unit: "lines"
        }
    );
    assert_eq!(row.default, DefaultValue::Number(16));
    assert_eq!(row.default_text, "16 lines");
    assert_eq!((row.env, row.flag), ("", ""));
    assert_eq!(row.order, Order::FileOnly);
    assert_eq!(row.group, Group::Interface);
    assert_eq!(row.applies, Applies::Now);
    assert_eq!(row.wire, None, "the key rides in no request");
    assert!(!row.security);
    assert_eq!(
        usize::try_from(DEFAULT_FAILED_OUTPUT_LINES).unwrap(),
        harness_protocol::direct::MAX_SUMMARY_DETAILS
    );
    for words in ["ham pull", "ham watch", "Tests", "0 prints no block"] {
        assert!(row.help.contains(words), "{words}: {}", row.help);
    }
}

#[test]
fn i1475_the_reader_gives_16_unless_the_file_says_otherwise() {
    assert_eq!(failed_output_lines(&Config::default()), 16);
    for (value, want) in [("0", 0), ("3", 3), ("16", 16)] {
        let cfg = set_key(&Config::default(), KEY, value).unwrap();
        assert_eq!(failed_output_lines(&cfg), want, "{value}");
        assert_eq!(get_key(&cfg, KEY).unwrap().as_deref(), Some(value));
        assert_eq!(unset_key(&cfg, KEY).unwrap(), Config::default());
    }
    for bad in ["17", "-1", "many"] {
        assert!(set_key(&Config::default(), KEY, bad).is_err(), "{bad}");
    }
    let cfg = parse_config("configVersion = 1\n[ui]\nfailed_output_lines = 5\n").unwrap();
    assert_eq!(failed_output_lines(&cfg), 5);
    // A file written by hand past the bound is refused with the range.
    let why = parse_config("configVersion = 1\n[ui]\nfailed_output_lines = 99\n").unwrap_err();
    assert!(format!("{why:?}").contains("from 0 to 16"), "{why:?}");
}

/// The lines of the card of a fresh run with the given `FinalCard` (no events, no zip, no link, no usage).
fn card_lines(card: &ham_core::render::FinalCard) -> Vec<String> {
    let v = ham_core::state::RunState::new("01M4XTESTRUNDIRECT00000001").view();
    ham_core::render::final_card(&v, card)
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn i1475_the_card_prints_the_blocks_right_after_the_tests_line_and_only_with_it() {
    use ham_core::render::FinalCard;
    let blocks = vec![
        "Last output of `make test`:".to_string(),
        "  boom".to_string(),
    ];
    let with = FinalCard {
        tests: Some("`make test` exited 2 in a clean checkout.".into()),
        failed_output: blocks.clone(),
        flow: Some("quick".into()),
        ..FinalCard::default()
    };
    let lines = card_lines(&with);
    let at = lines
        .iter()
        .position(|l| l.starts_with("Tests     "))
        .expect("a Tests line");
    assert_eq!(lines[at + 1..at + 3], blocks[..], "{lines:?}");
    assert_eq!(lines[at + 3], "Flow      quick", "{lines:?}");
    // The card without the blocks is the same card less those lines.
    let plain = card_lines(&FinalCard {
        failed_output: Vec::new(),
        ..with.clone()
    });
    let mut expected = lines.clone();
    expected.drain(at + 1..at + 3);
    assert_eq!(plain, expected);
    // No Tests line, no block.
    let alone = card_lines(&FinalCard {
        tests: None,
        failed_output: blocks,
        ..FinalCard::default()
    });
    assert!(
        !alone.iter().any(|l| l.starts_with("Last output of")),
        "{alone:?}"
    );
}
