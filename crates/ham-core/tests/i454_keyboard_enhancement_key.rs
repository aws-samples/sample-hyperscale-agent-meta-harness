//! Issue 454: the setting `ui.keyboard_enhancement`. On (the default), the terminal app asks the terminal at start whether it supports the
//! keyboard enhancement flags and pushes flag 1 where it does; `false` sends no question and no push. No flag and no environment variable
//! take part, it rides in no request, and a change applies at the next start of the terminal app.
#![allow(clippy::unwrap_used)]

use ham_core::config::{
    Config, KEYS, get_key, keyboard_enhancement_on, parse_config, read_config, render_config,
    set_key, unset_key,
};
use ham_core::config_write::plan_set;
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, Order, ROWS};

const KEY: &str = "ui.keyboard_enhancement";

#[test]
fn i454_the_key_is_the_fifth_row_from_the_end_of_the_registry() {
    let key = Key::lookup(KEY).expect("the registry knows ui.keyboard_enhancement");
    assert_eq!(Key::ALL[Key::ALL.len() - 8], key);
    assert_eq!(ROWS[ROWS.len() - 8].key, key);
    assert_eq!(KEYS[KEYS.len() - 8], (KEY, KEY));
    assert_eq!(
        Key::ALL.get(Key::ALL.len() - 2).copied(),
        Key::lookup("tags.meaning_search")
    );
    let row = key.row();
    assert_eq!(row.name, KEY);
    assert_eq!(row.file, ("ui", "keyboard_enhancement"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.env, "", "no environment variable takes part");
    assert_eq!(row.flag, "", "no flag sets it");
    assert_eq!(row.order, Order::FileOnly);
    assert_eq!(row.group, Group::Interface);
    assert_eq!(row.default_text, "on");
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.applies, Applies::Restart);
    assert_eq!(row.since, 1);
    assert_eq!(row.wire, None, "the key rides in no request");
    assert!(!row.security, "the key is no security key");
    for words in ["Shift-Enter", "Alt-Enter", "Ctrl-J", "false"] {
        assert!(row.help.contains(words), "{words}: {}", row.help);
    }
}

#[test]
fn i454_the_setting_is_on_unless_the_file_says_false() {
    assert!(keyboard_enhancement_on(&Config::default()));
    let off = set_key(&Config::default(), KEY, "false").unwrap();
    let on = set_key(&Config::default(), KEY, "true").unwrap();
    assert!(!keyboard_enhancement_on(&off));
    assert!(keyboard_enhancement_on(&on));
    assert!(!keyboard_enhancement_on(
        &parse_config("configVersion = 1\n[ui]\nkeyboard_enhancement = false\n").unwrap()
    ));
    assert!(keyboard_enhancement_on(
        &parse_config("configVersion = 1\n[ui]\nkeyboard_enhancement = true\n").unwrap()
    ));
}

#[test]
fn i454_the_key_is_written_read_and_removed_like_the_other_interface_keys() {
    let cfg = set_key(&Config::default(), KEY, "false").unwrap();
    assert_eq!(get_key(&cfg, KEY).unwrap().as_deref(), Some("false"));
    let text = render_config(&cfg);
    assert!(
        text.contains("[ui]") && text.contains("keyboard_enhancement = false"),
        "{text}"
    );
    assert_eq!(parse_config(&text).unwrap(), cfg);
    assert!(read_config(&text).findings.is_empty());
    assert!(set_key(&Config::default(), KEY, "maybe").is_err());
    assert_eq!(unset_key(&cfg, KEY).unwrap(), Config::default());
    assert_eq!(get_key(&Config::default(), KEY).unwrap(), None);
}

#[test]
fn i454_ham_config_set_writes_the_key_into_the_ui_table() {
    let plan = plan_set("", KEY, "false").unwrap();
    assert_eq!(plan.stored.as_deref(), Some("false"));
    let text = plan.text.unwrap();
    assert!(
        text.contains("[ui]") && text.contains("keyboard_enhancement = false"),
        "{text}"
    );
    assert!(!keyboard_enhancement_on(&parse_config(&text).unwrap()));
    // Over a file that already has a `[ui]` table, the key joins it and the other lines stay.
    let owner = "configVersion = 1\n# my settings\n[ui]\nbell = false\n";
    let text = plan_set(owner, KEY, "true").unwrap().text.unwrap();
    assert!(
        text.contains("# my settings") && text.contains("bell = false"),
        "{text}"
    );
    assert!(text.contains("keyboard_enhancement = true"), "{text}");
}
