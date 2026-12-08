//! Issue 1198: the client key `run.content_filter_lower_effort`, the switch of the one more try on the same model at the reasoning effort
//! `high` after the model provider's content filter blocked a response at `xhigh` or `max`. On by default; only `false` reaches the start
//! request, as `contentFilterLowerEffort: false`, so a user who keeps the default sends the request an older client sends.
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
        .get("contentFilterLowerEffort")
        .cloned()
}

#[test]
fn i1198_the_registry_has_the_step_on_by_default() {
    let key = Key::lookup("run.content_filter_lower_effort").expect("the registry knows the key");
    let row = key.row();
    assert_eq!(row.file, ("run", "content_filter_lower_effort"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, Some("contentFilterLowerEffort"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    assert!(!row.security);
    for words in ["content filter blocks a response", "xhigh", "high", "Off"] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn i1198_the_default_and_on_send_the_request_an_older_client_sends() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\ncontent_filter_lower_effort = true\n",
    ] {
        assert_eq!(member(&request(config)), None, "{config:?}");
    }
}

#[test]
fn i1198_off_reaches_the_request_as_false() {
    let r = request("configVersion = 1\n[run]\ncontent_filter_lower_effort = false\n");
    assert_eq!(member(&r), Some(Value::Bool(false)));
}
