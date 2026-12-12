//! Issue 277: the client key `run.content_filter_other_vendor`, the switch of the step to the next vendor's model after the model provider's
//! content filter blocked every model of the vendor the run was on. On by default; only `false` reaches the start request, as
//! `contentFilterOtherVendor: false`, so a user who keeps the default sends the request an older client sends. `run.content_filter_switch =
//! false` ends the run at the first block and so turns both moves off: both rows say so.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use harness_protocol::api::v1::StartDirectRunRequest;
use serde_json::Value;

fn request(config: &str) -> StartDirectRunRequest {
    let Command::StartDirect(args) = parse(&["Count to ten", "--s3-only", "--direct"])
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

fn member(r: &StartDirectRunRequest) -> Option<Value> {
    serde_json::to_value(r)
        .unwrap()
        .get("contentFilterOtherVendor")
        .cloned()
}

#[test]
fn i277v_the_registry_has_the_step_on_by_default() {
    let key = Key::lookup("run.content_filter_other_vendor").expect("the registry knows the key");
    let row = key.row();
    assert_eq!(row.file, ("run", "content_filter_other_vendor"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, Some("contentFilterOtherVendor"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    assert!(!row.security);
    for words in [
        "content filter blocks a response",
        "another vendor",
        "run.content_filter_switch",
        "Off",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

/// `run.content_filter_switch = false` ends the run at the first block, so it turns both moves off; the help of both rows says so.
#[test]
fn i277v_the_help_of_both_rows_says_the_filter_switch_turns_both_moves_off() {
    let own = Key::lookup("run.content_filter_other_vendor")
        .unwrap()
        .row();
    assert!(
        own.help.contains("run.content_filter_switch") && own.help.contains("both"),
        "{}",
        own.help
    );
    let filter = Key::lookup("run.content_filter_switch").unwrap().row();
    assert!(
        filter.help.contains("run.content_filter_other_vendor") && filter.help.contains("both"),
        "{}",
        filter.help
    );
}

#[test]
fn i277v_the_default_and_on_send_the_request_an_older_client_sends() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\ncontent_filter_other_vendor = true\n",
    ] {
        assert_eq!(member(&request(config)), None, "{config:?}");
    }
}

#[test]
fn i277v_off_reaches_the_request_as_false() {
    let r = request("configVersion = 1\n[run]\ncontent_filter_other_vendor = false\n");
    assert_eq!(member(&r), Some(Value::Bool(false)));
}

#[test]
fn i277v_the_key_is_in_the_file_and_the_set_command_takes_it() {
    let cfg =
        parse_config("configVersion = 1\n[run]\ncontent_filter_other_vendor = false\n").unwrap();
    assert_eq!(cfg.run.unwrap().content_filter_other_vendor, Some(false));
}

/// The generated table of the user guide holds the key's row, so a key added to the registry without its documentation is refused.
#[test]
fn i277v_the_user_guide_table_names_the_key() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    assert!(guide.contains("run.content_filter_other_vendor"));
}
