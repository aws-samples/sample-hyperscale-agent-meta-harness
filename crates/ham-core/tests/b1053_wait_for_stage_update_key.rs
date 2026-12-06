//! The client key `run.wait_for_stage_update`, the switch of the wait in the stage's queue for a start sent while the stage is
//! being updated. On by default; it adds no member to a start request (the start asks with a query word), so the request a user sends is
//! the request of before whatever the switch says.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{parse_config, wait_for_stage_update};
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use harness_protocol::api::v1::StartDirectRunRequest;

fn request(config: &str) -> StartDirectRunRequest {
    let Command::StartDirect(args) = parse(&["Repair the parser", "--s3-only", "--direct"])
        .unwrap()
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false)
        .unwrap()
        .request(DirectInputs::default())
        .unwrap()
}

#[test]
fn b1053_the_registry_has_the_wait_on_by_default() {
    let key = Key::lookup("run.wait_for_stage_update").expect("the registry knows the key");
    assert_eq!(key, Key::RunWaitForStageUpdate);
    let row = key.row();
    assert_eq!(row.file, ("run", "wait_for_stage_update"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(
        row.wire, None,
        "the start asks with a query word, not a member"
    );
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.flag, "", "the key is set in the file");
    assert!(!row.security);
    assert_eq!(row.label, "Wait for update");
    for words in [
        "while the stage is being updated waits in the stage's queue",
        "in the order it arrived",
        "Off, the stage refuses the start",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn b1053_the_default_and_on_wait_and_off_does_not() {
    for (config, on) in [
        ("configVersion = 1\n", true),
        // a [run] table that does not name the key: the default holds
        ("configVersion = 1\n[run]\nrules = false\n", true),
        (
            "configVersion = 1\n[run]\nwait_for_stage_update = true\n",
            true,
        ),
        (
            "configVersion = 1\n[run]\nwait_for_stage_update = false\n",
            false,
        ),
    ] {
        assert_eq!(
            wait_for_stage_update(&parse_config(config).unwrap()),
            on,
            "{config:?}"
        );
    }
}

#[test]
fn b1053_the_switch_adds_no_member_to_a_request() {
    let before = serde_json::to_value(request("configVersion = 1\n")).unwrap();
    let off = serde_json::to_value(request(
        "configVersion = 1\n[run]\nwait_for_stage_update = false\n",
    ))
    .unwrap();
    assert_eq!(before, off);
}
