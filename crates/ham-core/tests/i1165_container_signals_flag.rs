//! The container signals of one run (issue 1165): the start option `--container-signals <signals>` sets the list for this run alone. It takes
//! the text of the setting `run.container_signals` (entries separated by semicolons, the word `default`, or the word `none`), wins over that
//! setting for this run, rides in the request's existing `compute.containerSignals` member and never changes the setting itself, so the next
//! run from the same client, for any project, still sends the list of the file.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::{Config, get_key, set_key};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{Key, Order};
use serde_json::{Value, json};

const PROMPT: &str = "Add a percent_change(a, b) function";
const KEY: &str = "run.container_signals";
const FLAG: &str = "--container-signals";

fn parse_start(extra: &[&str]) -> Result<DirectArgs, String> {
    let mut argv = vec![PROMPT, "--s3-only", "--direct"];
    argv.extend_from_slice(extra);
    match parse(&argv).map_err(|e| e.to_string())?.command {
        Command::StartDirect(a) => Ok(a),
        other => panic!("not a direct start: {other:?}"),
    }
}

fn args(extra: &[&str]) -> DirectArgs {
    parse_start(extra).unwrap_or_else(|e| panic!("{extra:?}: {e}"))
}

fn env(_: &str) -> Option<String> {
    None
}

fn request(cfg: &Config, extra: &[&str]) -> Value {
    let resolved = resolve_run_settings(cfg, &env, &args(extra), false).unwrap();
    serde_json::to_value(resolved.request(DirectInputs::default()).unwrap()).unwrap()
}

/// A client whose shared setting holds a signal and asks for Instances, as the six runs of the issue did.
fn shared() -> Config {
    let cfg = set_key(&Config::default(), KEY, "default; compose.yml").unwrap();
    set_key(&cfg, "run.compute", "instances").unwrap()
}

#[test]
fn i1165_one_run_sets_its_signals_and_the_shared_setting_and_the_next_run_keep_the_file_list() {
    let cfg = shared();
    let before = cfg.clone();
    let mine = request(&cfg, &[FLAG, "none"]);
    assert_eq!(
        mine["compute"],
        json!({"mode": "instances", "containerSignals": []}),
        "{mine}"
    );
    assert_eq!(cfg, before, "the run changed the client's settings");
    assert_eq!(
        get_key(&cfg, KEY).unwrap().as_deref(),
        Some("default; compose.yml")
    );
    let next = request(&cfg, &[]);
    assert_eq!(
        next["compute"],
        json!({"mode": "instances", "containerSignals": ["default", "compose.yml"]}),
        "the next run, for any project, sends the list of the file: {next}"
    );
}

#[test]
fn i1165_the_option_takes_the_text_of_the_setting_in_its_normal_form() {
    assert_eq!(
        request(&Config::default(), &[FLAG, "none"])["compute"],
        json!({"mode": "auto", "containerSignals": []})
    );
    assert_eq!(
        request(
            &Config::default(),
            &[FLAG, "default;Gemfile contains testcontainers"]
        )["compute"],
        json!({"mode": "auto", "containerSignals": ["default", "Gemfile contains testcontainers"]})
    );
    assert_eq!(
        request(
            &Config::default(),
            &[
                "--compute",
                "instances",
                FLAG,
                "./pom.xml contains testcontainers"
            ]
        )["compute"],
        json!({"mode": "instances", "containerSignals": ["./pom.xml contains testcontainers"]})
    );
    let plain = request(&Config::default(), &[]);
    assert!(
        plain.get("compute").is_none(),
        "no option and no setting send the request of an older client: {plain}"
    );
}

#[test]
fn i1165_the_option_is_checked_at_the_start_given_once_and_only_on_a_direct_start() {
    for (bad, want) in [
        (vec![FLAG, ""], FLAG),
        (vec![FLAG, ";"], "semicolons"),
        (vec![FLAG, "pom.xml contains"], FLAG),
        (vec![FLAG], FLAG),
        (vec![FLAG, "none", FLAG, "default"], "twice"),
    ] {
        let e = parse_start(&bad).unwrap_err();
        assert!(e.contains(want), "{bad:?}: {e}");
    }
    let e = parse(&[PROMPT, "--s3-only", FLAG, "none"])
        .unwrap_err()
        .to_string();
    assert!(e.contains(FLAG) && e.contains("--direct"), "{e}");
}

/// Review of issue 1165: a missing value never takes the next option. `--container-signals --no-follow` is a usage error that names the
/// missing value, as the Options box of the terminal app refuses the same pattern, so no run starts with `--no-follow` as its only signal.
#[test]
fn i1165_a_missing_value_never_takes_the_next_option() {
    for next in ["--no-follow", "--goal", "-x"] {
        let line = ["check the workspace", "--s3-only", "--direct", FLAG, next];
        let e = parse(&line).unwrap_err().to_string();
        assert!(
            e.contains("--container-signals needs a value") && e.contains(next),
            "{line:?}: {e}"
        );
    }
    let e = parse(&[
        "continue",
        "01K6A0000000000000000000S7",
        "Run the slow tests",
        FLAG,
        "--no-follow",
    ])
    .unwrap_err()
    .to_string();
    assert!(e.contains("--container-signals needs a value"), "{e}");
}

#[test]
fn i1165_the_origin_says_flag_then_file_then_default() {
    let flag = resolve_run_settings(&shared(), &env, &args(&[FLAG, "none"]), false).unwrap();
    assert_eq!(flag.origin(Key::RunContainerSignals), Some(Origin::Flag));
    let file = resolve_run_settings(&shared(), &env, &args(&[]), false).unwrap();
    assert_eq!(file.origin(Key::RunContainerSignals), Some(Origin::File));
    let none = resolve_run_settings(&Config::default(), &env, &args(&[]), false).unwrap();
    assert_eq!(none.origin(Key::RunContainerSignals), Some(Origin::Default));
}

#[test]
fn i1165_the_registry_row_names_the_option_and_the_order_flag_then_file() {
    let row = Key::RunContainerSignals.row();
    assert_eq!(row.flag, "--container-signals <signals>");
    assert_eq!(row.order, Order::FlagFile);
    assert!(row.help.contains(FLAG), "{}", row.help);
    let table = ham_core::settings::reference_markdown();
    let line = table
        .lines()
        .find(|l| l.starts_with("| `run.container_signals` |"))
        .unwrap();
    assert!(line.contains("`--container-signals <signals>`"), "{line}");
}

#[test]
fn i1165_the_option_is_written_back_into_the_command_line_and_a_follow_up_takes_it() {
    let inv = parse(&[
        PROMPT,
        "--s3-only",
        "--direct",
        FLAG,
        "default;Gemfile contains testcontainers",
    ])
    .unwrap();
    let argv = inv.to_argv();
    let at = argv.iter().position(|w| w == FLAG).unwrap();
    assert_eq!(
        argv[at + 1],
        "default; Gemfile contains testcontainers",
        "{argv:?}"
    );
    let again = parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
    assert_eq!(again, inv);
    let follow = parse(&[
        "continue",
        "01K6A0000000000000000000S7",
        "Run the slow tests",
        FLAG,
        "none",
    ])
    .unwrap();
    let Command::Continue(a, _) = &follow.command else {
        panic!("not a follow-up: {follow:?}");
    };
    let run = resolve_run_settings(&shared(), &env, a, false).unwrap();
    let wire = serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap();
    assert_eq!(wire["compute"]["containerSignals"], json!([]), "{wire}");
    assert!(
        follow.to_argv().windows(2).any(|w| w == [FLAG, "none"]),
        "{:?}",
        follow.to_argv()
    );
}

#[test]
fn i1165_the_help_lists_the_option_and_its_value_is_never_a_help_request() {
    let top = ham_core::help::top_text();
    assert!(top.contains("--container-signals <signals>"), "{top}");
    let follow = ham_core::help::command_text("continue").unwrap();
    assert!(follow.contains("--container-signals <signals>"), "{follow}");
    let line = [PROMPT, "--s3-only", "--direct", FLAG, "--help"];
    assert_eq!(ham_core::help::request(&line), None);
    let e = parse(&["pul", FLAG, "none"]).unwrap_err().to_string();
    assert!(e.contains("pull"), "{e}");
}

#[test]
fn i1165_the_refusal_of_an_instances_run_names_the_option_for_this_run() {
    let found = ham_core::container_signals::Found {
        signal: "pom.xml contains testcontainers".into(),
        path: "fixtures/containers/tcprobe/pom.xml".into(),
        line: Some("<artifactId>testcontainers</artifactId>".into()),
    };
    let msg = ham_core::container_signals::instances_refusal(&found);
    assert!(msg.contains("--container-signals none"), "{msg}");
    assert!(msg.contains("run.container_signals"), "{msg}");
    assert!(!msg.contains('\n'), "one line");
}
