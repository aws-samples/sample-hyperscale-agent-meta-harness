//! Issue 524: the client setting `engine.preview` stays a key of config.toml and turns no engine on: a value a file already holds is read without
//! a word, whatever `default_engine` names, and it can be unset at any time.
#![allow(clippy::unwrap_used)]

use ham_core::config::{Config, get_key, parse_config, read_config_bytes, set_key, unset_key};
use ham_core::settings::{DefaultValue, Key, TABLES};

const OLD_FILE: &str =
    "defaultEngine = \"codex\"\nconfigVersion = 1\n[engine]\npreview = [\"codex\"]\n";

#[test]
fn i524h_engine_preview_stays_a_row_of_the_registry_that_names_no_engine() {
    let key = Key::lookup("engine.preview").unwrap();
    let row = key.row();
    assert_eq!(row.file, ("engine", "preview"));
    assert_eq!(row.kind.word(), "engines");
    assert_eq!(row.default, DefaultValue::Absent);
    assert!(row.wire.is_none(), "the key adds no member to a request");
    assert!(TABLES.contains(&"engine"), "{TABLES:?}");
    assert_eq!(Key::RunCheckWaitMinutes as usize + 1, key as usize);
    for word in ["cline", "opencode", "codex", "kiro"] {
        assert!(!row.help.to_lowercase().contains(word), "{}", row.help);
    }
    assert!(row.help.contains("turns no engine on"), "{}", row.help);
}

#[test]
fn i524h_a_file_that_lists_codex_is_read_without_a_word_and_the_key_can_be_unset() {
    let read = read_config_bytes(OLD_FILE.as_bytes(), OLD_FILE.len() as u64);
    assert!(!read.has_errors() && !read.run_blocked());
    assert!(read.findings.is_empty(), "{:?}", read.findings);
    let cfg = parse_config(OLD_FILE).unwrap();
    assert_eq!(
        get_key(&cfg, "engine.preview").unwrap().as_deref(),
        Some("codex")
    );
    // `default_engine` needs the key no longer, so it goes at any time.
    let cfg = unset_key(&cfg, "engine.preview").unwrap();
    assert_eq!(get_key(&cfg, "engine.preview").unwrap(), None);
    assert_eq!(cfg.default_engine.as_deref(), Some("codex"));
    let cfg = set_key(&Config::default(), "engine.preview", " Codex ").unwrap();
    assert_eq!(
        get_key(&cfg, "engine.preview").unwrap().as_deref(),
        Some("codex")
    );
    for word in ["pi", "nope", ""] {
        let e = set_key(&Config::default(), "engine.preview", word).unwrap_err();
        assert!(e.to_string().contains("engine.preview"), "{word:?}: {e}");
    }
    // The reader of the file holds the same rule.
    for bad in ["[\"pi\"]", "[\"codex\", \"nope\"]", "\"codex\""] {
        let text = format!("configVersion = 1\n[engine]\npreview = {bad}\n");
        let e = parse_config(&text).unwrap_err().to_string();
        assert!(e.contains("engine.preview"), "{bad}: {e}");
    }
}
