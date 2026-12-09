//! Issue 1234: the command grace for one run. `run.command_grace_minutes` changed the grace of every later run and `--stall-window-minutes`
//! raised it only above 120 minutes, the stall window with it. `--command-grace-minutes <minutes>` sets the grace of one run, wins over the
//! key, rides in the existing `goal.commandGraceS` member and leaves `goal.roundWindowS` alone.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{Config, parse_config};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::Key;
use harness_protocol::direct::check_goal;
use serde_json::{Value, json};

const PROMPT: &str = "Run the full suite once more";

fn parse_start(extra: &[&str]) -> Result<Command, String> {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    parse(&words).map(|i| i.command).map_err(|e| e.to_string())
}

fn request(cfg: &Config, extra: &[&str]) -> Value {
    let Command::StartDirect(a) = parse_start(extra).unwrap() else {
        panic!("{extra:?} is not a direct start");
    };
    let run = resolve_run_settings(cfg, &|_| None, &a, false).unwrap();
    serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
}

#[test]
fn i1234_the_flag_sends_the_grace_in_seconds_and_leaves_the_window_alone() {
    assert_eq!(
        request(&Config::default(), &["--command-grace-minutes", "180"])["goal"],
        json!({"enabled": true, "commandGraceS": 10800})
    );
    let cfg = parse_config(
        "configVersion = 1\n[run]\ncommand_grace_minutes = 90\nstall_window_minutes = 30\n",
    )
    .unwrap();
    assert_eq!(
        request(&cfg, &["--command-grace-minutes", "240"])["goal"],
        json!({"enabled": true, "roundWindowS": 1800, "commandGraceS": 14400}),
        "the flag beats the key and the window keeps the file's value"
    );
    assert_eq!(request(&cfg, &[])["goal"]["commandGraceS"], 5400);
    assert_eq!(
        request(
            &Config::default(),
            &[
                "--command-grace-minutes",
                "0",
                "--stall-window-minutes",
                "45"
            ]
        )["goal"],
        json!({"enabled": true, "roundWindowS": 2700, "commandGraceS": 0}),
        "0 is the grace that looks for no command"
    );
}

#[test]
fn i1234_the_flag_takes_0_to_1440_once_and_only_with_the_goal_loop() {
    for n in ["0", "1", "120", "1440"] {
        assert!(parse_start(&["--command-grace-minutes", n]).is_ok(), "{n}");
    }
    for (bad, want) in [
        (vec!["--command-grace-minutes", "1441"], "0 to 1440"),
        (vec!["--command-grace-minutes", "-1"], "0 to 1440"),
        (vec!["--command-grace-minutes", "1.5"], "0 to 1440"),
        (vec!["--command-grace-minutes", "soon"], "0 to 1440"),
        (vec!["--command-grace-minutes"], "--command-grace-minutes"),
        (
            vec![
                "--command-grace-minutes",
                "30",
                "--command-grace-minutes",
                "40",
            ],
            "twice",
        ),
        (
            vec!["--goal", "off", "--command-grace-minutes", "60"],
            "--goal off",
        ),
    ] {
        let e = parse_start(&bad).unwrap_err();
        assert!(e.contains(want), "{bad:?}: {e}");
    }
    let e = parse(&[PROMPT, "--s3-only", "--command-grace-minutes", "60"])
        .unwrap_err()
        .to_string();
    assert!(e.contains("--direct"), "{e}");
    let cfg = parse_config("configVersion = 1\n[run]\ngoal = false\n").unwrap();
    let Command::StartDirect(a) = parse_start(&["--command-grace-minutes", "60"]).unwrap() else {
        panic!("a direct start");
    };
    let e = resolve_run_settings(&cfg, &|_| None, &a, false)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("--command-grace-minutes") && e.contains("run.goal = false"),
        "{e}"
    );
}

#[test]
fn i1234_every_grace_the_flag_accepts_passes_the_check_the_control_plane_and_agentd_run() {
    for n in [0u32, 1, 120, 1440] {
        let wire = request(
            &Config::default(),
            &["--command-grace-minutes", &n.to_string()],
        );
        let goal: harness_protocol::direct::GoalOptions =
            serde_json::from_value(wire["goal"].clone()).unwrap();
        check_goal(&goal).unwrap_or_else(|e| panic!("{n}: {e}"));
        assert_eq!(goal.command_grace_s, Some(n * 60));
        assert_eq!(goal.round_window_s, None, "{n}");
    }
}

#[test]
fn i1234_the_origin_is_the_flag_then_the_file_and_the_flag_is_written_back() {
    let cfg = parse_config("configVersion = 1\n[run]\ncommand_grace_minutes = 90\n").unwrap();
    let origin = |extra: &[&str]| {
        let Command::StartDirect(a) = parse_start(extra).unwrap() else {
            panic!("a direct start");
        };
        resolve_run_settings(&cfg, &|_| None, &a, false)
            .unwrap()
            .origin(Key::RunCommandGraceMinutes)
    };
    assert_eq!(
        origin(&["--command-grace-minutes", "200"]),
        Some(Origin::Flag)
    );
    assert_eq!(origin(&[]), Some(Origin::File));
    let inv = parse(&[
        PROMPT,
        "--s3-only",
        "--direct",
        "--command-grace-minutes",
        "200",
    ])
    .unwrap();
    let argv = inv.to_argv();
    assert!(
        argv.windows(2)
            .any(|w| w == ["--command-grace-minutes", "200"]),
        "{argv:?}"
    );
    assert_eq!(
        parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap(),
        inv
    );
    let follow = parse(&[
        "continue",
        "01K6A0000000000000000000S7",
        "Run the suite again",
        "--command-grace-minutes",
        "200",
    ])
    .unwrap();
    let Command::Continue(a, _) = &follow.command else {
        panic!("not a follow-up: {follow:?}");
    };
    let run = resolve_run_settings(&Config::default(), &|_| None, a, false).unwrap();
    let wire = serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap();
    assert_eq!(wire["goal"]["commandGraceS"], 12000, "{wire}");
}

#[test]
fn i1234_the_help_and_the_settings_row_name_the_flag() {
    let top = ham_core::help::top_text();
    assert!(top.contains("--command-grace-minutes <minutes>"), "{top}");
    let follow = ham_core::help::command_text("continue").unwrap();
    assert!(
        follow.contains("--command-grace-minutes <minutes>"),
        "{follow}"
    );
    assert_eq!(
        Key::RunCommandGraceMinutes.row().flag,
        "--command-grace-minutes <minutes>"
    );
    let line = [
        PROMPT,
        "--s3-only",
        "--direct",
        "--command-grace-minutes",
        "--help",
    ];
    assert_eq!(ham_core::help::request(&line), None);
    let e = parse(&["pul", "--command-grace-minutes", "60"])
        .unwrap_err()
        .to_string();
    assert!(e.contains("pull"), "{e}");
}
