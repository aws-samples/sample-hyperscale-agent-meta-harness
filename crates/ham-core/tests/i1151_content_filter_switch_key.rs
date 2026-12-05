//! Issue 1151: the client key `run.content_filter_switch`, the switch of the move to another model of the same vendor when the model
//! provider's content filter blocks a response. On by default; only `false` reaches the start request, as `contentFilterSwitch: false`, so
//! a user who keeps the default sends the request an older client sends, which a stage of an older release starts.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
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
fn i1151_the_registry_has_the_switch_on_by_default() {
    let key = Key::lookup("run.content_filter_switch").expect("the registry knows the key");
    assert_eq!(key, Key::RunContentFilterSwitch);
    let row = key.row();
    assert_eq!(row.file, ("run", "content_filter_switch"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, Some("contentFilterSwitch"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    assert!(!row.security);
    assert_eq!(row.label, "Filter switch");
    for words in [
        "content filter blocks a response",
        "next model of the same vendor",
        "Off, the run ends on the model provider",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn i1151_the_default_and_on_send_the_request_an_older_client_sends() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\ncontent_filter_switch = true\n",
    ] {
        let r = request(config);
        assert_eq!(r.content_filter_switch, None, "{config:?}");
        assert!(
            !serde_json::to_string(&r)
                .unwrap()
                .contains("contentFilterSwitch"),
            "{config:?}"
        );
    }
}

#[test]
fn i1151_off_reaches_the_request_as_false() {
    let r = request("configVersion = 1\n[run]\ncontent_filter_switch = false\n");
    assert_eq!(r.content_filter_switch, Some(false));
}

// The check of issue 1151 (minor m4): the reader of the file drops `true` already, and the request step keeps the same rule for any caller.
#[test]
fn i1151_the_request_step_sends_only_false() {
    use ham_core::request::with_content_filter_switch_setting;
    for (on, want) in [(None, None), (Some(true), None), (Some(false), Some(false))] {
        let r = with_content_filter_switch_setting(request("configVersion = 1\n"), on);
        assert_eq!(r.content_filter_switch, want, "{on:?}");
    }
}
