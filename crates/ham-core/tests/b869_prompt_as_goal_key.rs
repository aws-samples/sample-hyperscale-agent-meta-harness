//! The client key `run.prompt_as_goal`. On (the default), the worker makes the engine's goal from the run's own first prompt, and
//! the request says nothing: it is the request an older client sends. Off, the request carries `promptAsGoal: false` in its `goal`
//! member and the engine gets the fixed goal text of the releases before. Only `false` reaches a request, and only while the goal loop
//! is on: with `run.goal = false` or `--goal off` nothing would read it.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{KEYS, parse_config};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, Order, ROWS};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::check_goal;
use serde_json::json;

fn resolved(config: &str, argv: &[&str]) -> ham_core::request::ResolvedRun {
    let args = match parse(argv).unwrap().command {
        Command::StartDirect(args) | Command::Continue(args, _) => args,
        other => panic!("not a start: {other:?}"),
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false).unwrap()
}

const START: [&str; 3] = ["Add a health check", "--s3-only", "--direct"];

fn request_of(config: &str, argv: &[&str]) -> StartDirectRunRequest {
    resolved(config, argv)
        .request(DirectInputs::default())
        .unwrap()
}

fn request(config: &str) -> StartDirectRunRequest {
    request_of(config, &START)
}

const OFF: &str = "configVersion = 1\n[run]\nprompt_as_goal = false\n";
const ON: &str = "configVersion = 1\n[run]\nprompt_as_goal = true\n";
const PLAIN: &str = "configVersion = 1\n";

#[test]
fn b869_only_false_reaches_the_request() {
    // Off: the member, as `false`, in the `goal` object, and the one check of that object takes it.
    let off = request(OFF);
    let goal = off.goal.expect("the switch rides in the goal member");
    assert_eq!(goal.prompt_as_goal, Some(false));
    assert_eq!(
        serde_json::to_value(&off).unwrap()["goal"],
        json!({"enabled": true, "promptAsGoal": false})
    );
    assert_eq!(check_goal(&goal), Ok(()));

    // Unset and on: the request an older client sends, byte for byte, with no goal member at all.
    let plain = serde_json::to_vec(&request(PLAIN)).unwrap();
    let on = serde_json::to_vec(&request(ON)).unwrap();
    assert_eq!(plain, on, "on is the default: the request is the same");
    assert!(
        !String::from_utf8(on).unwrap().contains("promptAsGoal"),
        "no member for the default"
    );
    assert_eq!(request(PLAIN).goal, None);
    assert_eq!(request(ON).goal, None);

    // On beside another member of the goal object: that member rides, the switch does not.
    let beside = request("configVersion = 1\n[run]\nprompt_as_goal = true\nstall_calls = 40\n");
    assert_eq!(
        serde_json::to_value(&beside).unwrap()["goal"],
        json!({"enabled": true, "roundCalls": 40})
    );
    // Off beside it: both ride.
    let both = request("configVersion = 1\n[run]\nprompt_as_goal = false\nstall_calls = 40\n");
    assert_eq!(
        serde_json::to_value(&both).unwrap()["goal"],
        json!({"enabled": true, "roundCalls": 40, "promptAsGoal": false})
    );
}

#[test]
fn b869_with_the_goal_loop_off_the_switch_is_not_sent() {
    // `run.goal = false` and `--goal off` switch the whole loop off: nothing would read the switch.
    let file = request("configVersion = 1\n[run]\ngoal = false\nprompt_as_goal = false\n");
    assert_eq!(
        serde_json::to_value(&file).unwrap()["goal"],
        json!({"enabled": false})
    );
    let flag = request_of(
        OFF,
        &[
            "Add a health check",
            "--s3-only",
            "--direct",
            "--goal",
            "off",
        ],
    );
    assert_eq!(
        serde_json::to_value(&flag).unwrap()["goal"],
        json!({"enabled": false})
    );
    // TRIGGER PRESENT: the same file with the loop on sends it.
    assert_eq!(
        request(OFF).goal.and_then(|g| g.prompt_as_goal),
        Some(false)
    );
}

#[test]
fn b869_a_follow_up_carries_the_switch_as_a_first_request_does() {
    let argv = [
        "continue",
        "01K5ZQ4T8M3N6P7R9S0V1W2X3Y",
        "Now make it upper case",
        "--s3-only",
    ];
    let off = request_of(OFF, &argv);
    assert!(off.continue_from.is_some(), "TRIGGER PRESENT: a follow-up");
    assert_eq!(off.goal.and_then(|g| g.prompt_as_goal), Some(false));
    assert_eq!(request_of(PLAIN, &argv).goal, None);
}

#[test]
fn b869_the_registry_has_the_key_as_a_switch_that_is_on_by_default() {
    let key = Key::lookup("run.prompt_as_goal").expect("the registry knows the key");
    assert_eq!(key, Key::RunPromptAsGoal);
    let row = key.row();
    assert_eq!(row.key, Key::RunPromptAsGoal);
    assert_eq!(row.file, ("run", "prompt_as_goal"));
    assert_eq!(row.name, "run.prompt_as_goal");
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, Some("goal"));
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.label, "Prompt as goal");
    assert_eq!(row.order, Order::FileOnly);
    assert_eq!(row.applies, Applies::NextRun);
    assert_eq!((row.flag, row.env), ("", ""));
    assert!(!row.security);
    assert_eq!(
        row.help,
        "On, the engine's goal for the run is your first prompt, followed by the harness's short rule on the goal card and on BLOCKED:; a prompt over about 1,450 bytes is named and not repeated. Your later messages join the goal, and one whose first word is Stop ends the goal loop, unless the next word makes Stop part of a noun such as 'stop words' or 'stop signs'. Off, the goal is 'Finish the task you were given.', it quotes no message, and a message that begins with Stop is an ordinary message."
    );
    // The row is the fifth from the end,
    // after the row of the earlier run's records.
    assert_eq!(Key::ALL.len(), 62);
    assert_eq!(ROWS.len(), 62);
    assert_eq!(KEYS.len(), 62);
    assert_eq!(Key::ALL[Key::ALL.len() - 10], Key::RunPromptAsGoal);
    assert_eq!(Key::ALL[Key::ALL.len() - 11], Key::RunRemoveEarlierRecords);
    assert_eq!(ROWS[ROWS.len() - 10].key, Key::RunPromptAsGoal);
    assert_eq!(
        KEYS[KEYS.len() - 10],
        ("run.prompt_as_goal", "run.prompt_as_goal")
    );
}

#[test]
fn b869_the_resolved_run_says_where_the_value_came_from() {
    assert_eq!(
        resolved(OFF, &START).origin(Key::RunPromptAsGoal),
        Some(Origin::File)
    );
    assert_eq!(
        resolved(ON, &START).origin(Key::RunPromptAsGoal),
        Some(Origin::File)
    );
    assert_eq!(
        resolved(PLAIN, &START).origin(Key::RunPromptAsGoal),
        Some(Origin::Default)
    );
}

#[test]
fn b869_the_file_takes_the_key_only_in_its_table_and_as_a_boolean() {
    assert!(parse_config(OFF).is_ok());
    assert!(parse_config(ON).is_ok());
    assert!(parse_config("configVersion = 1\n[run]\nprompt_as_goal = \"off\"\n").is_err());
    assert!(parse_config("configVersion = 1\nprompt_as_goal = false\n").is_err());
}
