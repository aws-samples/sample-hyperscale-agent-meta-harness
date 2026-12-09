//! The stall limits of the goal loop as client settings: five keys of `[run]` in `config.toml` -- `stall_calls`,
//! `stall_window_minutes`, `stall_min_calls`, `command_grace_minutes` and `final_message` -- that ride in the request's `goal` member. A key that is
//! not set leaves its member out, so a request that keeps the defaults is byte for byte what it was; the defaults and the bounds are the
//! protocol's own constants, so the client, the control plane and agentd cannot drift apart. The window also has a flag for one run,
//! `--stall-window-minutes <minutes>`, which wins over the file and rides in the same member.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::{Config, get_key, parse_config, set_key};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind, Row};
use harness_protocol::direct::{
    GOAL_COMMAND_GRACE_S, GOAL_FINAL_MESSAGE, GOAL_ROUND_CALLS, GOAL_ROUND_WINDOW_S, check_goal,
};
use serde_json::{Value, json};

const PROMPT: &str = "Add a percent_change(a, b) function";

const KEYS: [Key; 5] = [
    Key::RunStallCalls,
    Key::RunStallWindowMinutes,
    Key::RunStallMinCalls,
    Key::RunCommandGraceMinutes,
    Key::RunFinalMessage,
];

fn args(extra: &[&str]) -> DirectArgs {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    let Command::StartDirect(a) = parse(&words).unwrap().command else {
        panic!("{words:?} is not a direct start");
    };
    a
}

fn cfg_of(text: &str) -> Config {
    parse_config(text).unwrap()
}

fn request(cfg: &Config, extra: &[&str]) -> Value {
    let run = resolve_run_settings(cfg, &|_| None, &args(extra), false).unwrap();
    serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
}

fn row(k: Key) -> &'static Row {
    k.row()
}

#[test]
fn the_five_rows_are_keys_of_the_run_table_that_ride_in_the_goal_member() {
    let names: Vec<_> = KEYS.iter().map(|k| row(*k).name).collect();
    assert_eq!(
        names,
        [
            "run.stall_calls",
            "run.stall_window_minutes",
            "run.stall_min_calls",
            "run.command_grace_minutes",
            "run.final_message"
        ]
    );
    for k in KEYS {
        let r = row(k);
        assert_eq!(
            (r.file.0, r.wire, r.group, r.since),
            ("run", Some("goal"), Group::Limits, 1),
            "{k:?}"
        );
        assert!(r.env.is_empty(), "{k:?}: no environment variable");
        if k == Key::RunStallWindowMinutes {
            assert_eq!(r.flag, "--stall-window-minutes <minutes>", "{k:?}");
        } else if k == Key::RunCommandGraceMinutes {
            // issue 1234: the grace of one run
            assert_eq!(r.flag, "--command-grace-minutes <minutes>", "{k:?}");
        } else {
            assert!(r.flag.is_empty(), "{k:?}: a setting of the file only");
        }
        assert_eq!(Key::lookup(r.name), Some(k));
        assert_eq!(Key::lookup(&format!("run.{}", r.file.1)), Some(k));
    }
}

#[test]
fn the_defaults_and_bounds_are_the_protocols_own_numbers() {
    let number = |k: Key| match (row(k).kind, row(k).default) {
        (Kind::Number { min, max, .. }, DefaultValue::Number(d)) => (min, max, d),
        other => panic!("{k:?}: {other:?}"),
    };
    assert_eq!(
        number(Key::RunStallCalls),
        (
            GOAL_ROUND_CALLS.min,
            GOAL_ROUND_CALLS.max,
            GOAL_ROUND_CALLS.default
        )
    );
    assert_eq!(number(Key::RunStallMinCalls), (1, 100, 10));
    assert_eq!(number(Key::RunStallWindowMinutes), (1, 240, 20));
    assert_eq!(GOAL_ROUND_WINDOW_S.default, 20 * 60);
    assert_eq!(number(Key::RunCommandGraceMinutes), (0, 1440, 120));
    assert_eq!(GOAL_COMMAND_GRACE_S.default, 120 * 60);
    assert_eq!(
        row(Key::RunFinalMessage).default,
        DefaultValue::Bool(GOAL_FINAL_MESSAGE)
    );
    assert_eq!(
        row(Key::RunStallCalls).kind.type_text(),
        "whole calls, 5 to 1000"
    );
    assert_eq!(
        row(Key::RunStallWindowMinutes).kind.type_text(),
        "whole minutes, 1 to 240"
    );
}

#[test]
fn ham_config_sets_and_prints_the_keys_and_refuses_what_is_out_of_range() {
    let cfg = set_key(&Config::default(), "run.stall_calls", "45").unwrap();
    assert_eq!(
        get_key(&cfg, "run.stall_calls").unwrap().as_deref(),
        Some("45")
    );
    assert_eq!(
        cfg.config_version,
        Some(1),
        "a key of a table opens the one-way door"
    );
    let cfg = set_key(&cfg, "run.command_grace_minutes", "0").unwrap();
    assert_eq!(
        get_key(&cfg, "run.command_grace_minutes")
            .unwrap()
            .as_deref(),
        Some("0")
    );
    let cfg = set_key(&cfg, "run.final_message", "off").unwrap();
    assert_eq!(
        get_key(&cfg, "run.final_message").unwrap().as_deref(),
        Some("false")
    );
    for (key, bad) in [
        ("run.stall_calls", "4"),
        ("run.stall_calls", "1001"),
        ("run.stall_calls", "many"),
        ("run.stall_window_minutes", "0"),
        ("run.stall_window_minutes", "241"),
        ("run.stall_min_calls", "0"),
        ("run.command_grace_minutes", "1441"),
        ("run.command_grace_minutes", "-1"),
    ] {
        let e = set_key(&Config::default(), key, bad)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(key) && e.contains("takes a whole number"),
            "{key}={bad}: {e}"
        );
    }
    let e = set_key(&Config::default(), "run.stall_calls", "4")
        .unwrap_err()
        .to_string();
    assert!(e.contains("calls from 5 to 1000"), "{e}");
}

#[test]
fn the_file_reader_takes_the_keys_and_names_the_key_and_the_range_of_a_wrong_one() {
    let cfg = cfg_of(
        "configVersion = 1\n[run]\nstall_calls = 45\nstall_window_minutes = 30\nstall_min_calls = 12\ncommand_grace_minutes = 90\nfinal_message = false\n",
    );
    let run = cfg.run.unwrap();
    assert_eq!(
        (
            run.stall_calls,
            run.stall_window_minutes,
            run.stall_min_calls,
            run.command_grace_minutes,
            run.final_message
        ),
        (Some(45), Some(30), Some(12), Some(90), Some(false))
    );
    for (text, key) in [
        ("[run]\nstall_calls = 3\n", "stall_calls"),
        (
            "[run]\nstall_window_minutes = 500\n",
            "stall_window_minutes",
        ),
        ("[run]\nstall_calls = \"45\"\n", "stall_calls"),
        ("[run]\nfinal_message = 3\n", "final_message"),
    ] {
        let e = parse_config(text).unwrap_err().to_string();
        assert!(e.contains(key), "{text}: {e}");
    }
}

#[test]
fn a_run_with_none_of_the_keys_sends_no_goal_member_as_it_always_did() {
    let wire = request(&Config::default(), &[]);
    assert!(wire.get("goal").is_none(), "{wire}");
    let wire = request(&cfg_of("[run]\nrules = true\n"), &[]);
    assert!(wire.get("goal").is_none(), "{wire}");
}

#[test]
fn the_keys_that_are_set_become_seconds_in_the_goal_member_and_the_others_stay_out() {
    let cfg = cfg_of(
        "configVersion = 1\n[run]\nstall_window_minutes = 30\ncommand_grace_minutes = 90\nfinal_message = false\n",
    );
    let wire = request(&cfg, &[]);
    assert_eq!(
        wire["goal"],
        json!({"enabled": true, "roundWindowS": 1800, "commandGraceS": 5400, "finalMessage": false})
    );
    let cfg = cfg_of(
        "configVersion = 1\n[run]\nstall_calls = 45\nstall_min_calls = 12\ncommand_grace_minutes = 0\n",
    );
    assert_eq!(
        request(&cfg, &[])["goal"],
        json!({"enabled": true, "roundCalls": 45, "roundMinCalls": 12, "commandGraceS": 0})
    );
}

#[test]
fn a_loop_that_is_switched_off_carries_no_limit() {
    let cfg = cfg_of("configVersion = 1\n[run]\ngoal = false\nstall_calls = 45\n");
    assert_eq!(request(&cfg, &[])["goal"], json!({"enabled": false}));
    let cfg = cfg_of("configVersion = 1\n[run]\nstall_calls = 45\n");
    assert_eq!(
        request(&cfg, &["--goal", "off"])["goal"],
        json!({"enabled": false})
    );
    assert_eq!(
        request(&cfg, &["--goal", "on"])["goal"],
        json!({"enabled": true, "roundCalls": 45})
    );
}

#[test]
fn every_value_the_client_accepts_passes_the_check_the_control_plane_and_agentd_run() {
    // the lowest and the highest value of each number, set through `ham config`, as a request
    for key in [
        "run.stall_calls",
        "run.stall_window_minutes",
        "run.stall_min_calls",
        "run.command_grace_minutes",
    ] {
        let Kind::Number { min, max, .. } = Key::lookup(key).unwrap().row().kind else {
            panic!("{key} is a number");
        };
        for n in [min, max] {
            let cfg = set_key(&Config::default(), key, &n.to_string()).unwrap();
            let wire = request(&cfg, &[]);
            let goal: harness_protocol::direct::GoalOptions =
                serde_json::from_value(wire["goal"].clone()).unwrap();
            check_goal(&goal).unwrap_or_else(|e| panic!("{key}={n}: {e}"));
        }
    }
}

#[test]
fn where_a_value_came_from_is_the_file_when_it_is_set_and_the_default_when_it_is_not() {
    let run = resolve_run_settings(&Config::default(), &|_| None, &args(&[]), false).unwrap();
    for k in KEYS {
        assert_eq!(run.origin(k), Some(Origin::Default), "{k:?}");
    }
    let cfg = cfg_of("configVersion = 1\n[run]\nstall_calls = 45\nfinal_message = true\n");
    let run = resolve_run_settings(&cfg, &|_| None, &args(&[]), false).unwrap();
    assert_eq!(run.origin(Key::RunStallCalls), Some(Origin::File));
    assert_eq!(run.origin(Key::RunFinalMessage), Some(Origin::File));
    assert_eq!(run.origin(Key::RunStallMinCalls), Some(Origin::Default));
}

// ---- The window of the stall rule for one run: `--stall-window-minutes <minutes>` ----------------------------------------------------
// issue 1072: a diagnosis whose probes live outside the checkout changes no file; a user who needs a longer window for one run had to
// point XDG_CONFIG_HOME at another config folder.

fn parse_start(extra: &[&str]) -> Result<Command, String> {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    parse(&words).map(|i| i.command).map_err(|e| e.to_string())
}

#[test]
fn i1072_the_flag_sets_the_window_of_one_run_and_wins_over_the_file() {
    assert_eq!(
        request(&Config::default(), &["--stall-window-minutes", "60"])["goal"],
        json!({"enabled": true, "roundWindowS": 3600})
    );
    let cfg = cfg_of("configVersion = 1\n[run]\nstall_window_minutes = 30\nstall_calls = 45\n");
    assert_eq!(
        request(&cfg, &["--stall-window-minutes", "90"])["goal"],
        json!({"enabled": true, "roundCalls": 45, "roundWindowS": 5400})
    );
    assert_eq!(request(&cfg, &[])["goal"]["roundWindowS"], 1800);
    assert_eq!(
        request(
            &Config::default(),
            &["--goal", "on", "--stall-window-minutes", "45"]
        )["goal"],
        json!({"enabled": true, "roundWindowS": 2700})
    );
    let wire = request(&Config::default(), &[]);
    assert!(
        wire.get("goal").is_none(),
        "no flag and no key send no member: {wire}"
    );
}

#[test]
fn i1072_the_flag_takes_the_keys_range_once_and_only_on_a_direct_start() {
    for n in ["1", "240"] {
        assert!(parse_start(&["--stall-window-minutes", n]).is_ok(), "{n}");
    }
    for (bad, want) in [
        (vec!["--stall-window-minutes", "0"], "1 to 240"),
        (vec!["--stall-window-minutes", "241"], "1 to 240"),
        (vec!["--stall-window-minutes", "1.5"], "1 to 240"),
        (vec!["--stall-window-minutes", "soon"], "1 to 240"),
        (vec!["--stall-window-minutes"], "--stall-window-minutes"),
        (
            vec![
                "--stall-window-minutes",
                "30",
                "--stall-window-minutes",
                "40",
            ],
            "twice",
        ),
    ] {
        let e = parse_start(&bad).unwrap_err();
        assert!(e.contains(want), "{bad:?}: {e}");
    }
    let e = parse(&[PROMPT, "--s3-only", "--stall-window-minutes", "60"])
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("--stall-window-minutes") && e.contains("--direct"),
        "{e}"
    );
}

#[test]
fn i1072_every_window_the_flag_accepts_passes_the_check_the_control_plane_and_agentd_run() {
    let Kind::Number { min, max, .. } = row(Key::RunStallWindowMinutes).kind else {
        panic!("the window is a number");
    };
    for n in [min, 20, max] {
        let wire = request(
            &Config::default(),
            &["--stall-window-minutes", &n.to_string()],
        );
        let goal: harness_protocol::direct::GoalOptions =
            serde_json::from_value(wire["goal"].clone()).unwrap();
        check_goal(&goal).unwrap_or_else(|e| panic!("{n}: {e}"));
        assert_eq!(goal.round_window_s, Some(n * 60));
    }
}

#[test]
fn i1072_the_flag_is_refused_when_the_goal_loop_is_off_for_the_run() {
    let e = parse_start(&["--goal", "off", "--stall-window-minutes", "60"]).unwrap_err();
    assert!(
        e.contains("--stall-window-minutes") && e.contains("--goal off"),
        "{e}"
    );
    let cfg = cfg_of("configVersion = 1\n[run]\ngoal = false\n");
    let e = resolve_run_settings(
        &cfg,
        &|_| None,
        &args(&["--stall-window-minutes", "60"]),
        false,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("--stall-window-minutes") && e.contains("run.goal = false"),
        "{e}"
    );
    assert_eq!(
        request(&cfg, &["--goal", "on", "--stall-window-minutes", "60"])["goal"],
        json!({"enabled": true, "roundWindowS": 3600})
    );
}

#[test]
fn i1072_the_window_comes_from_the_flag_then_the_file_then_the_default() {
    let cfg = cfg_of("configVersion = 1\n[run]\nstall_window_minutes = 30\n");
    let run = resolve_run_settings(
        &cfg,
        &|_| None,
        &args(&["--stall-window-minutes", "60"]),
        false,
    )
    .unwrap();
    assert_eq!(run.origin(Key::RunStallWindowMinutes), Some(Origin::Flag));
    let run = resolve_run_settings(&cfg, &|_| None, &args(&[]), false).unwrap();
    assert_eq!(run.origin(Key::RunStallWindowMinutes), Some(Origin::File));
    let run = resolve_run_settings(
        &Config::default(),
        &|_| None,
        &args(&["--stall-window-minutes", "60"]),
        false,
    )
    .unwrap();
    assert_eq!(run.origin(Key::RunStallWindowMinutes), Some(Origin::Flag));
}

#[test]
fn i1072_the_flag_is_written_back_into_the_command_line_and_a_follow_up_takes_it() {
    let inv = parse(&[
        PROMPT,
        "--s3-only",
        "--direct",
        "--stall-window-minutes",
        "60",
    ])
    .unwrap();
    let argv = inv.to_argv();
    let at = argv
        .iter()
        .position(|w| w == "--stall-window-minutes")
        .unwrap();
    assert_eq!(argv[at + 1], "60", "{argv:?}");
    let again = parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
    assert_eq!(again, inv);
    let follow = parse(&[
        "continue",
        "01K6A0000000000000000000S7",
        "Check the two leads",
        "--stall-window-minutes",
        "60",
    ])
    .unwrap();
    let Command::Continue(a, _) = &follow.command else {
        panic!("not a follow-up: {follow:?}");
    };
    let run = resolve_run_settings(&Config::default(), &|_| None, a, false).unwrap();
    let wire = serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap();
    assert_eq!(wire["goal"]["roundWindowS"], 3600, "{wire}");
    let argv = follow.to_argv();
    assert!(
        argv.windows(2)
            .any(|w| w == ["--stall-window-minutes", "60"]),
        "{argv:?}"
    );
}

// The places that read the flag's name besides the parser: the help texts, the list of options that take a value, and the
// message for a mistyped command word. Each was found by breaking it alone: no earlier test went red.

#[test]
fn i1072_the_help_of_a_run_and_of_a_follow_up_lists_the_flag() {
    let top = ham_core::help::top_text();
    assert!(top.contains("--stall-window-minutes <minutes>"), "{top}");
    let follow = ham_core::help::command_text("continue").unwrap();
    assert!(
        follow.contains("--stall-window-minutes <minutes>"),
        "{follow}"
    );
}

#[test]
fn i1072_a_help_flag_right_after_the_flag_is_its_value_and_no_help_request() {
    let line = [
        PROMPT,
        "--s3-only",
        "--direct",
        "--stall-window-minutes",
        "--help",
    ];
    assert_eq!(ham_core::help::request(&line), None);
}

#[test]
fn i1072_a_mistyped_command_with_the_flag_and_its_value_still_names_the_command() {
    let e = parse(&["pul", "--stall-window-minutes", "60"])
        .unwrap_err()
        .to_string();
    assert!(e.contains("pull"), "{e}");
}
