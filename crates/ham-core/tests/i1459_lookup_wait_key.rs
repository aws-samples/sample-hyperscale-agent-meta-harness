//! Issue 1459: the client setting `api_endpoint_lookup_wait_seconds`, the seconds a command keeps trying a call while the stage address does
//! not resolve, counted from the first try. A top-level key of the Connection group, whole seconds from 0 to 3,600, 120 by default; it rides
//! in no request, has no flag and no environment variable, and `config::api_endpoint_lookup_wait` is its reader.
#![allow(clippy::unwrap_used)]

use ham_core::config::{
    Config, DEFAULT_LOOKUP_WAIT_S, KEYS, MAX_LOOKUP_WAIT_S, api_endpoint_lookup_wait, parse_config,
    set_key,
};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, ROWS};
use std::time::Duration;

const NAME: &str = "api_endpoint_lookup_wait_seconds";

#[test]
fn i1459_the_lookup_wait_is_a_row_of_the_registry() {
    let key = Key::lookup(NAME).expect("the registry knows api_endpoint_lookup_wait_seconds");
    assert_eq!(Key::lookup("apiEndpointLookupWaitSeconds"), Some(key));
    // Issue 569 added `tags.meaning_search` after it and issue 1475 `ui.failed_output_lines` after that, and issue 1542 `ui.decisions_days`: the row is the fourth from the end.
    assert_eq!(
        Key::ALL[Key::ALL.len() - 4],
        key,
        "the row is the fourth from the end"
    );
    assert_eq!(ROWS[ROWS.len() - 4].key, key);
    assert_eq!(ROWS.len(), Key::ALL.len());
    assert_eq!(KEYS.len(), Key::ALL.len());
    assert_eq!(
        KEYS[KEYS.len() - 4],
        (
            "apiEndpointLookupWaitSeconds",
            "api_endpoint_lookup_wait_seconds"
        )
    );
    let row = key.row();
    assert_eq!(row.name, NAME);
    assert_eq!(row.file, ("", "apiEndpointLookupWaitSeconds"));
    assert_eq!(row.file_name(), "apiEndpointLookupWaitSeconds");
    assert_eq!(
        row.kind,
        Kind::Number {
            min: 0,
            max: 3600,
            unit: "seconds"
        }
    );
    assert_eq!(MAX_LOOKUP_WAIT_S, 3600);
    assert_eq!(row.default, DefaultValue::Number(120));
    assert_eq!(row.default_text, "120 seconds");
    assert_eq!(DEFAULT_LOOKUP_WAIT_S, 120);
    assert_eq!(row.group, Group::Connection);
    assert_eq!(row.applies, Applies::Restart);
    assert_eq!(row.since, 1);
    assert_eq!((row.flag, row.env), ("", ""));
    assert_eq!(row.wire, None, "it adds nothing to a request");
    assert!(!row.security);
    assert_eq!(row.label, "Address lookup wait");
    assert!(row.help.contains("issue 1459"), "{}", row.help);
}

#[test]
fn i1459_the_reader_gives_120_s_by_default_0_and_the_file_value() {
    assert_eq!(
        api_endpoint_lookup_wait(&Config::default()),
        Duration::from_secs(120)
    );
    let zero = parse_config("apiEndpointLookupWaitSeconds = 0\nconfigVersion = 1\n").unwrap();
    assert_eq!(api_endpoint_lookup_wait(&zero), Duration::ZERO);
    let thirty = parse_config("apiEndpointLookupWaitSeconds = 30\nconfigVersion = 1\n").unwrap();
    assert_eq!(api_endpoint_lookup_wait(&thirty), Duration::from_secs(30));
    let snake = parse_config("api_endpoint_lookup_wait_seconds = 45\nconfigVersion = 1\n").unwrap();
    assert_eq!(api_endpoint_lookup_wait(&snake), Duration::from_secs(45));
    let refused = parse_config("apiEndpointLookupWaitSeconds = 3601\nconfigVersion = 1\n");
    assert!(refused.is_err(), "3601 is refused: {refused:?}");
    let set = set_key(&Config::default(), NAME, "3601");
    assert!(set.is_err(), "3601 is refused: {set:?}");
    let set = set_key(&Config::default(), NAME, "9").unwrap();
    assert_eq!(api_endpoint_lookup_wait(&set), Duration::from_secs(9));
}
