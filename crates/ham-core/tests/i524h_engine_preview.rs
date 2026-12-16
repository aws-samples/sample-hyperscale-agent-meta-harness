//! Issue 524 (Codex as an engine), the preview switch: the client setting `engine.preview` in the `[engine]` table of config.toml lists the
//! engines on their way that a person may choose before they are generally available. Unset (the default) nothing changes: a choice of Codex is
//! refused with today's sentence and one added clause that names the setting. Set, `default_engine` may name the engine, a start on it carries
//! `engine: "codex"` and a model of the engine's own rows, and every start says the engine is a preview. The value takes only an engine on its way;
//! the library sentences of `ham_core::engines` keep their words.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::{Config, ConfigError, get_key, parse_config, set_key, unset_key};
use ham_core::engines;
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{DefaultValue, Key, TABLES};

const PROMPT: &str = "Add a percent_change function";
const NOT_YET: &str = "Codex is not available yet; the engines you can choose are cline, opencode";
const CLAUSE: &str = "to try it as a preview, run ham config set engine.preview codex";
const SOL: &str = "aws-mantle/openai.gpt-6.2-sol";
const PREVIEW_FILE: &str = "configVersion = 1\n[engine]\npreview = [\"codex\"]\n";

fn args(extra: &[&str]) -> DirectArgs {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    match parse(&words).unwrap().command {
        Command::StartDirect(a) => a,
        other => panic!("{other:?}"),
    }
}

fn preview_cfg(top: &str) -> Config {
    parse_config(&format!("{top}{PREVIEW_FILE}")).expect("a file with engine.preview is read")
}

/// The words `cline`, `opencode`, `pi`, `kiro` and `codex` in `text`, ignoring case, on word boundaries (the rule of `tests/engine_names.rs`).
fn engine_words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_ascii_lowercase)
        .filter(|w| ["cline", "opencode", "pi", "kiro", "codex"].contains(&w.as_str()))
        .collect()
}

#[test]
fn i524h_engine_preview_is_a_registry_row_of_the_engine_table_off_by_default_whose_help_names_no_engine()
 {
    let key = Key::lookup("engine.preview").expect("engine.preview is no key of the registry");
    let row = key.row();
    assert_eq!(row.file, ("engine", "preview"));
    assert_eq!(row.name, "engine.preview");
    assert_eq!(row.kind.word(), "engines");
    assert_eq!(
        row.default,
        DefaultValue::Absent,
        "off unless the file lists an engine"
    );
    assert!(row.wire.is_none(), "the key adds no member to a request");
    assert!(TABLES.contains(&"engine"), "{TABLES:?}");
    // The row of the keyboard flags follows it as the last row of the registry.
    assert_eq!(
        Key::ALL[Key::ALL.len() - 2],
        key,
        "the row is appended after the rows before it, with the keyboard flags row after it"
    );
    assert!(
        engine_words(row.help).is_empty(),
        "the registry names no engine: {}",
        row.help
    );
    assert!(row.help.contains("/engines"), "{}", row.help);
    assert!(engine_words(row.label).is_empty(), "{}", row.label);
    assert_eq!(get_key(&Config::default(), "engine.preview").unwrap(), None);
}

#[test]
fn i524h_engine_preview_takes_an_engine_on_its_way_and_refuses_every_other_word_in_one_sentence() {
    let cfg = set_key(&Config::default(), "engine.preview", " Codex ").unwrap();
    assert_eq!(
        get_key(&cfg, "engine.preview").unwrap().as_deref(),
        Some("codex")
    );
    let back = unset_key(&cfg, "engine.preview").unwrap();
    assert_eq!(get_key(&back, "engine.preview").unwrap(), None);
    for word in ["pi", "kiro", "cline", "opencode", "nope", "", "codex, pi"] {
        match set_key(&Config::default(), "engine.preview", word) {
            Err(ConfigError::Invalid { key, reason }) => {
                assert_eq!(key, "engine.preview", "{word:?}");
                assert!(
                    reason.contains("codex"),
                    "{word:?}: the choices are named: {reason}"
                );
                assert_eq!(
                    reason.lines().count(),
                    1,
                    "{word:?}: one sentence: {reason}"
                );
            }
            other => panic!("{word:?}: {other:?}"),
        }
    }
    // The file's own reader holds the same rule.
    for bad in [
        "configVersion = 1\n[engine]\npreview = [\"pi\"]\n",
        "configVersion = 1\n[engine]\npreview = \"codex\"\n",
    ] {
        let e = parse_config(bad).unwrap_err().to_string();
        assert!(e.contains("engine.preview"), "{bad}: {e}");
    }
}

#[test]
fn i524h_default_engine_codex_is_refused_with_the_clause_without_the_setting_and_kept_with_it() {
    let e = set_key(&Config::default(), "default_engine", "codex")
        .unwrap_err()
        .to_string();
    assert!(e.contains(&format!("{NOT_YET}; {CLAUSE}")), "{e}");
    // The other refusals keep their words: the clause is only for an engine on its way.
    let e = set_key(&Config::default(), "default_engine", "pi")
        .unwrap_err()
        .to_string();
    assert!(!e.contains("engine.preview"), "{e}");
    let cfg = set_key(&preview_cfg(""), "default_engine", "codex").unwrap();
    assert_eq!(
        get_key(&cfg, "default_engine").unwrap().as_deref(),
        Some("codex")
    );
    // The library keeps its words byte for byte.
    assert_eq!(engines::choose("codex").unwrap_err().to_string(), NOT_YET);
    assert!(!engines::is_available("codex"));
}

#[test]
fn i524h_a_start_on_the_preview_engine_carries_the_engine_and_a_model_of_its_own_rows() {
    // The two keys in any order of the file: the tables may come in any order.
    for text in [
        "defaultEngine = \"codex\"\nconfigVersion = 1\n[engine]\npreview = [\"codex\"]\n[run]\ngoal = true\n",
        "defaultEngine = \"codex\"\nconfigVersion = 1\n[run]\ngoal = true\n[engine]\npreview = [\"codex\"]\n",
    ] {
        let cfg = parse_config(text).unwrap();
        let run = resolve_run_settings(&cfg, &|_| None, &args(&["--model", "sol"]), false).unwrap();
        assert_eq!(run.engine.id, "codex", "{text}");
        assert_eq!(run.model.id, SOL, "{text}");
        let request = run.request(DirectInputs::default()).unwrap();
        assert_eq!(
            request.engine.map(|e| e.as_str().to_string()).as_deref(),
            Some("codex")
        );
        assert_eq!(request.model, SOL);
    }
    // The setting chooses no engine by itself.
    let run = resolve_run_settings(&preview_cfg(""), &|_| None, &args(&[]), false).unwrap();
    assert_eq!(run.engine.id, "cline");
    // With no model named, the engine's own default row is the model.
    let cfg = preview_cfg("defaultEngine = \"codex\"\n");
    let run = resolve_run_settings(&cfg, &|_| None, &args(&[]), false).unwrap();
    assert_eq!((run.engine.id, run.model.id.as_str()), ("codex", SOL));
}

#[test]
fn i524h_without_the_setting_a_file_that_names_codex_is_refused_with_the_clause() {
    let cfg = Config {
        default_engine: Some("codex".into()),
        ..Config::default()
    };
    let e = resolve_run_settings(&cfg, &|_| None, &args(&[]), false)
        .unwrap_err()
        .to_string();
    assert!(e.contains("default_engine in config.toml"), "{e}");
    assert!(e.contains(&format!("{NOT_YET}; {CLAUSE}")), "{e}");
    // The file reader refuses the same file with the clause, until engine.preview lists the engine.
    let e = parse_config("defaultEngine = \"codex\"\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains(CLAUSE), "{e}");
    assert!(
        parse_config(
            "defaultEngine = \"codex\"\nconfigVersion = 1\n[engine]\npreview = [\"codex\"]\n"
        )
        .is_ok()
    );
}

/// Review of the preview switch: unsetting `engine.preview` while `default_engine` names the preview engine would leave a file that the
/// reader refuses, so every later command would stop on it. The unset is refused in one sentence that says what to change first.
#[test]
fn i524h_unset_of_engine_preview_is_refused_while_default_engine_names_the_preview_engine() {
    let cfg = set_key(&preview_cfg(""), "default_engine", "codex").unwrap();
    match unset_key(&cfg, "engine.preview") {
        Err(ConfigError::Invalid { key, reason }) => {
            assert_eq!(key, "engine.preview");
            assert!(reason.contains("default_engine"), "{reason}");
            assert_eq!(reason.lines().count(), 1, "{reason}");
        }
        other => panic!("the unset left a file the reader refuses: {other:?}"),
    }
    // With default_engine on an available engine, or unset first, the unset goes through.
    let cfg = unset_key(&cfg, "default_engine").unwrap();
    let cfg = unset_key(&cfg, "engine.preview").unwrap();
    assert_eq!(get_key(&cfg, "engine.preview").unwrap(), None);
}
