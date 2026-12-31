//! Issue 637 on the client: the switch `run.rust_on_instances` (on by default) of the rule that sends Rust work to an Instances machine, and the
//! sentence about the machine as the run card and the row of the run list show it.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::parse_config;
use ham_core::continue_inputs::carry;
use ham_core::render::final_card;
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::run_index::{RunIndexItem, RunRow};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use ham_core::state::RunState;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::start_inputs::StartInputs;
use serde_json::{Value, json};

const RUN: &str = "01M9ZA0000000000000000Q637";
const SAID: &str = "The session runs on an Instances machine: the repository holds a Cargo.toml.";
const OFF: &str = "[run]\nrust_on_instances = false\n";

fn start(words: &[&str]) -> DirectArgs {
    let line = [&["Repair the parser", "--s3-only", "--direct"], words].concat();
    match parse(&line).unwrap().command {
        Command::StartDirect(args) => args,
        other => panic!("not a start: {other:?}"),
    }
}

fn compute_sent(config: &str, words: &[&str]) -> Value {
    let args = start(words);
    let cfg = parse_config(&format!("configVersion = 1\n{config}")).unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    let request = run.request(DirectInputs::default()).unwrap();
    serde_json::to_value(request).unwrap()["compute"].clone()
}

#[test]
fn i637_the_switch_is_on_and_off_sends_one_entry_behind_the_users_signals() {
    let row = Key::lookup("run.rust_on_instances")
        .expect("the registry has the switch")
        .row();
    assert_eq!(
        (row.default, row.default_text),
        (DefaultValue::Bool(true), "on")
    );
    assert_eq!(
        (row.kind, row.group, row.wire),
        (Kind::Bool, Group::Limits, Some("compute"))
    );
    // On sends nothing, so the request is the one of an older client.
    assert_eq!(compute_sent("", &[]), Value::Null);
    assert_eq!(
        compute_sent("[run]\nrust_on_instances = true\n", &[]),
        Value::Null
    );
    for (words, signals) in [
        (vec![], json!(["default", "no-rust-on-instances"])),
        (
            vec!["--container-signals", "none"],
            json!(["no-rust-on-instances"]),
        ),
    ] {
        let want = json!({"mode": "auto", "containerSignals": signals});
        assert_eq!(compute_sent(OFF, &words), want);
    }
    // The run says where the switch came from, as it does for every other key of a run.
    for (config, want) in [("", Origin::Default), (OFF, Origin::File)] {
        let args = start(&[]);
        let cfg = parse_config(&format!("configVersion = 1\n{config}")).unwrap();
        let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
        let key = Key::lookup("run.rust_on_instances").unwrap();
        assert_eq!(run.origin(key), Some(want));
    }
    // An explicit word needs no switch.
    let word = compute_sent(OFF, &["--compute", "microvm"]);
    assert_eq!(word, json!({"mode": "microvm"}));
}

/// Point 4 of the issue: a follow-up follows the user's switch of now, as a start does, not the one of the run it continues.
#[test]
fn i637_a_follow_up_does_not_carry_the_switch() {
    let carried = |signals: Value| -> (DirectArgs, Vec<String>) {
        let Command::Continue(mut args, _) = parse(&["continue", RUN, "Go on"]).unwrap().command
        else {
            panic!("not a follow-up");
        };
        let compute = json!({"mode": "auto", "containerSignals": signals});
        let source: StartInputs = serde_json::from_value(json!({"compute": compute})).unwrap();
        let said = carry(&mut args, RUN, Some(&source));
        (args, said)
    };
    let (args, said) = carried(json!(["default", "no-rust-on-instances"]));
    assert_eq!((args.container_signals, said), (None, vec![]));
    let (args, _) = carried(json!(["compose.yml", "no-rust-on-instances"]));
    assert_eq!(
        args.container_signals,
        Some(vec!["compose.yml".to_string()])
    );
    let (args, _) = carried(json!(["no-rust-on-instances"]));
    assert_eq!(args.container_signals, Some(vec![]));
}

fn event(authority: Authority, event_type: EventType, seq: u64, value: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{seq:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq,
        ts: "2026-12-30T07:30:00Z".into(),
        event_type,
        authority,
        payload: Payload::Inline { value },
    }
}

#[test]
fn i637_the_run_card_says_the_machine_once_and_only_in_the_services_words() {
    let card = |authority| {
        let mut state = RunState::new(RUN);
        let word = json!({"kind": "machine", "text": SAID});
        state.apply(event(authority, EventType::RunWaiting, 1, word));
        final_card(&state.view(), &Default::default())
    };
    let shown = card(Authority::Harness);
    assert_eq!(shown.matches(SAID).count(), 1, "{shown}");
    assert!(shown.contains(&format!("\nMachine   {SAID}\n")), "{shown}");
    assert!(!card(Authority::Agent).contains("Machine"));
}

#[test]
fn i637_the_row_of_the_run_list_carries_the_sentence() {
    let summary: RunSummary = serde_json::from_value(json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-30T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test"
    }))
    .unwrap();
    let row = |extra: Value| {
        let mut item = json!({"runId": RUN, "createdAt": "2026-12-30T07:20:00Z"});
        item["machineReason"] = extra;
        let item: RunIndexItem = serde_json::from_value(item).unwrap();
        serde_json::to_value(RunRow::new(summary.clone(), Some(&item))).unwrap()
    };
    assert_eq!(row(json!(SAID))["machineReason"], SAID);
    // Read leniently, as every derived attribute of the item.
    assert!(row(json!(7)).get("machineReason").is_none());
}
