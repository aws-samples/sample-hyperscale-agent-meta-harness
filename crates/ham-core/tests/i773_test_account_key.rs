//! Issue 773 part A: the client key `run.test_account` (Bool, off by default) and the start switches `--test-account` and
//! `--no-test-account` of a direct run and of `ham continue`. A run asks for the stage's test-account access with `testAccount: true`
//! (protocol 1.90.0): the switch for one run, the key for every run. `--no-test-account` sends no member even when the key is on, both
//! switches together are refused, and either one without `--direct` is refused as the other direct-only options are. A run that asks
//! nothing sends the request an older client sends. `ham continue` builds its request from its own switches and the key, so it never
//! copies the source run's member.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::{Config, parse_config};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use serde_json::{Value, json};

const PROMPT: &str = "Start a builder and run the integration tests";
const KEY: &str = "run.test_account";
const RUN: &str = "01K6A0000000000000000000T2";

fn on() -> Config {
    parse_config("configVersion = 1\n[run]\ntest_account = true\n").unwrap()
}

fn args_of(words: &[&str]) -> DirectArgs {
    match parse(words).unwrap().command {
        Command::StartDirect(a) => a,
        Command::Continue(a, _) => a,
        other => panic!("{words:?} is not a start: {other:?}"),
    }
}

fn request_of(cfg: &Config, a: &DirectArgs) -> Value {
    let run = resolve_run_settings(cfg, &|_| None, a, false).unwrap();
    serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
}

fn start(cfg: &Config, extra: &[&str]) -> Value {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    request_of(cfg, &args_of(&words))
}

/// The words of a parse refusal as the client prints them.
fn refusal(words: &[&str]) -> String {
    parse(words).unwrap_err().to_string()
}

#[test]
fn i773_the_registry_has_the_key_off_by_default() {
    let key = Key::lookup(KEY).expect("TRIGGER: the registry knows run.test_account");
    let row = key.row();
    assert_eq!(row.file, ("run", "test_account"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(false));
    assert_eq!(row.default_text, "off");
    assert_eq!(row.wire, Some("testAccount"));
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.flag, "--test-account, --no-test-account");
    for words in [
        "operator",
        "--test-account",
        "--no-test-account",
        "ham continue",
        "ham update",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn i773_the_key_is_the_last_row_of_the_registry() {
    assert_eq!(Key::ALL.len(), 81);
    assert_eq!(Key::ALL[76], Key::UiKeyboardEnhancement);
    assert_eq!(Key::ALL.get(78).copied(), Key::lookup(KEY));
    assert_eq!(ham_core::config::KEYS.get(78).copied(), Some((KEY, KEY)));
}

#[test]
fn i773_a_start_sends_no_member_by_default() {
    let plain = start(&Config::default(), &[]);
    assert!(plain.get("testAccount").is_none(), "{plain}");
    let off = parse_config("configVersion = 1\n[run]\ntest_account = false\n");
    let off = off.expect("TRIGGER: the file takes run.test_account");
    assert_eq!(
        start(&off, &[]),
        plain,
        "off is the default: the request is the same"
    );
}

#[test]
fn i773_the_key_alone_sends_the_member() {
    assert_eq!(start(&on(), &[])["testAccount"], json!(true));
}

#[test]
fn i773_the_switch_sends_the_member() {
    assert_eq!(
        start(&Config::default(), &["--test-account"])["testAccount"],
        json!(true)
    );
}

#[test]
fn i773_no_test_account_beats_the_key() {
    let v = start(&on(), &["--no-test-account"]);
    assert!(v.get("testAccount").is_none(), "{v}");
    assert_eq!(v, start(&Config::default(), &[]));
}

#[test]
fn i773_both_switches_together_are_refused() {
    let e = refusal(&[
        PROMPT,
        "--s3-only",
        "--direct",
        "--test-account",
        "--no-test-account",
    ]);
    assert_eq!(
        e,
        "usage: --test-account and --no-test-account say opposite things; give one"
    );
    let e = refusal(&[
        "continue",
        RUN,
        "go on",
        "--no-test-account",
        "--test-account",
    ]);
    assert_eq!(
        e,
        "usage: --test-account and --no-test-account say opposite things; give one"
    );
}

#[test]
fn i773_either_switch_without_direct_is_refused_as_the_other_direct_options_are() {
    for flag in ["--test-account", "--no-test-account"] {
        let e = refusal(&[PROMPT, "--s3-only", flag]);
        assert_eq!(
            e,
            format!("usage: {flag} is an option of a direct run; add --direct")
        );
    }
}

#[test]
fn i773_ham_continue_with_the_switch_sends_the_member() {
    let a = args_of(&[
        "continue",
        RUN,
        "Run the builder tests again",
        "--test-account",
    ]);
    assert_eq!(a.continue_from.as_deref(), Some(RUN));
    assert_eq!(
        request_of(&Config::default(), &a)["testAccount"],
        json!(true)
    );
}

/// The follow-up's request is built from its own switches and the key; nothing of the source run's request reaches it.
#[test]
fn i773_ham_continue_without_the_switch_and_with_the_key_off_sends_none() {
    let a = args_of(&["continue", RUN, "Add the next test"]);
    let v = request_of(&Config::default(), &a);
    assert!(v.get("testAccount").is_none(), "{v}");
    assert_eq!(v["continueFrom"]["runId"], RUN);
    let off = parse_config("configVersion = 1\n[run]\ntest_account = false\n").unwrap();
    assert!(request_of(&off, &a).get("testAccount").is_none());
}

#[test]
fn i773_the_origin_is_the_switch_then_the_file() {
    let key = Key::lookup(KEY).expect("TRIGGER: the registry knows run.test_account");
    let origin = |cfg: &Config, extra: &[&str]| {
        let mut words = vec![PROMPT, "--s3-only", "--direct"];
        words.extend_from_slice(extra);
        resolve_run_settings(cfg, &|_| None, &args_of(&words), false)
            .unwrap()
            .origin(key)
    };
    assert_eq!(origin(&on(), &["--no-test-account"]), Some(Origin::Flag));
    assert_eq!(
        origin(&Config::default(), &["--test-account"]),
        Some(Origin::Flag)
    );
    assert_eq!(origin(&on(), &[]), Some(Origin::File));
    assert_eq!(origin(&Config::default(), &[]), Some(Origin::Default));
}

#[test]
fn i773_the_switches_are_written_back_into_the_command_line() {
    for words in [
        vec![PROMPT, "--s3-only", "--direct", "--test-account"],
        vec![PROMPT, "--s3-only", "--direct", "--no-test-account"],
        vec!["continue", RUN, "go on", "--test-account"],
    ] {
        let inv = parse(&words).unwrap();
        let argv = inv.to_argv();
        assert!(argv.iter().any(|w| w == words.last().unwrap()), "{argv:?}");
        assert_eq!(
            parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap(),
            inv
        );
    }
}

#[test]
fn i773_the_help_names_both_switches() {
    let top = ham_core::help::top_text();
    let continued = ham_core::help::command_text("continue").unwrap();
    for help in [&top, &continued] {
        assert!(help.contains("--test-account"), "{help}");
        assert!(help.contains("--no-test-account"), "{help}");
    }
}

#[test]
fn i773_the_user_guide_table_names_the_key() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    assert!(guide.contains(KEY));
    assert!(guide.contains("--test-account"));
}
