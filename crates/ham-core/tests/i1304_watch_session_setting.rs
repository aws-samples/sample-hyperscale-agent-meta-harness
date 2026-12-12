//! Issue 1304: a coordinator names its watch session once, in the client setting `run.watch_session`, and every run the client starts joins
//! that session at acceptance: the setting reaches the start request as `watchSession` (protocol 1.82.0) for a direct start and for
//! `ham continue` when no `--session` names another, `--session` on the command line wins over it, and a name the rule of
//! `harness_protocol::session_watch::check_watch_session` refuses is refused in the file and by `ham config set`, with the rule. A start
//! with neither sends the request it sent before the setting existed.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::{Config, KEYS, get_key, parse_config, set_key};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Order, reference_markdown};
use harness_protocol::session_watch::WATCH_SESSION_RULE;
use serde_json::json;

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const KEY: &str = "run.watch_session";

fn inputs() -> DirectInputs {
    DirectInputs {
        rules: vec![],
        nudge: None,
        skills: vec![],
        attachments: vec![],
        uploads: Vec::new(),
        review: None,
        engine_config: None,
        test_command: None,
    }
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn start(args: &[&str]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) | Command::Continue(d, _) => d,
        other => panic!("{other:?}"),
    }
}

fn with_setting() -> Config {
    parse_config("configVersion = 1\n[run]\nwatch_session = \"fleet-a\"\n")
        .expect("run.watch_session is a key of the file")
}

/// The request of `args` under `cfg`, as JSON.
fn request_of(cfg: &Config, args: &DirectArgs) -> serde_json::Value {
    let resolved = resolve_run_settings(cfg, &no_env, args, false).unwrap();
    serde_json::to_value(resolved.request(inputs()).unwrap()).unwrap()
}

fn key() -> Key {
    Key::lookup(KEY).expect("the registry has a row run.watch_session")
}

#[test]
fn i1304_the_setting_names_the_session_a_start_and_a_follow_up_join() {
    let cfg = with_setting();
    let plain = start(&["Write one file", "--s3-only", "--direct"]);
    assert_eq!(
        plain.watch_session, None,
        "the parse leaves it to the setting"
    );
    let v = request_of(&cfg, &plain);
    assert_eq!(v["watchSession"], json!("fleet-a"), "{v}");
    let resolved = resolve_run_settings(&cfg, &no_env, &plain, false).unwrap();
    assert_eq!(resolved.args.watch_session.as_deref(), Some("fleet-a"));
    assert_eq!(resolved.origin(key()), Some(Origin::File));
    // `ham continue` resolves through the same function.
    let follow_up = start(&["continue", RUN, "more"]);
    assert_eq!(
        request_of(&cfg, &follow_up)["watchSession"],
        json!("fleet-a")
    );
    // The value `ham config set` writes is the one the file read gives.
    let set = set_key(&Config::default(), KEY, "fleet-a").unwrap();
    assert_eq!(get_key(&set, KEY).unwrap().as_deref(), Some("fleet-a"));
    assert_eq!(request_of(&set, &plain)["watchSession"], json!("fleet-a"));
}

#[test]
fn i1304_session_on_the_command_line_wins_over_the_setting() {
    let cfg = with_setting();
    let flagged = start(&["Write one file", "--s3-only", "--direct", "--session", "s2"]);
    assert_eq!(request_of(&cfg, &flagged)["watchSession"], json!("s2"));
    let resolved = resolve_run_settings(&cfg, &no_env, &flagged, false).unwrap();
    assert_eq!(resolved.origin(key()), Some(Origin::Flag));
    let follow_up = start(&["continue", RUN, "more", "--session", "s2"]);
    assert_eq!(request_of(&cfg, &follow_up)["watchSession"], json!("s2"));
}

#[test]
fn i1304_a_name_the_rule_refuses_is_refused_in_the_file_and_by_config_set() {
    for bad in ["Fleet", "-x", "a/b", "s 1", ""] {
        let e = set_key(&Config::default(), KEY, bad)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(KEY) && e.contains(WATCH_SESSION_RULE),
            "{bad:?}: {e}"
        );
    }
    let long = "a".repeat(65);
    let e = set_key(&Config::default(), KEY, &long)
        .unwrap_err()
        .to_string();
    assert!(e.contains(WATCH_SESSION_RULE), "{e}");
    let e = parse_config("configVersion = 1\n[run]\nwatch_session = \"Bad/Name\"\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains(KEY) && e.contains(WATCH_SESSION_RULE), "{e}");
    assert!(parse_config("configVersion = 1\n[run]\nwatch_session = 7\n").is_err());
}

#[test]
fn i1304_the_row_says_where_the_value_goes_and_that_it_is_unset_by_default() {
    let row = key().row();
    assert_eq!(row.name, KEY);
    assert_eq!(row.file, ("run", "watch_session"));
    assert_eq!(row.flag, "--session");
    assert_eq!(row.order, Order::FlagFile);
    assert_eq!(row.wire, Some("watchSession"));
    assert_eq!(row.default, DefaultValue::Absent);
    assert_eq!(row.applies, Applies::NextRun);
    assert_eq!(row.group, Group::Run);
    assert!(!row.security);
    assert!(row.help.contains("ham watch --session"), "{}", row.help);
    assert!(KEYS.contains(&(KEY, KEY)));
    let md = reference_markdown();
    assert!(
        md.lines()
            .any(|l| l.starts_with(&format!("| `{KEY}` |")) && l.contains("--session")),
        "{md}"
    );
}

/// Guard, green on the base too: a start without the setting and without `--session` sends no member, the request of protocol 1.81.0.
#[test]
fn i1304_guard_without_the_setting_and_the_flag_the_request_carries_no_session() {
    let plain = start(&["Write one file", "--s3-only", "--direct"]);
    let v = request_of(&Config::default(), &plain);
    assert!(v.get("watchSession").is_none(), "{v}");
    let follow_up = start(&["continue", RUN, "more"]);
    let v = request_of(&Config::default(), &follow_up);
    assert!(v.get("watchSession").is_none(), "{v}");
}

/// Review of issue 1304: the help of `--session` names the setting that takes its place on a start without it.
#[test]
fn i1304_the_help_of_session_names_the_setting() {
    let text = ham_core::help::top_text();
    let row = text
        .lines()
        .skip_while(|l| !l.contains("--session <name>"))
        .enumerate()
        .take_while(|(i, l)| *i == 0 || !l.trim_start().starts_with("--"))
        .map(|(_, l)| l.trim())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(row.contains(KEY), "{row}");
}
