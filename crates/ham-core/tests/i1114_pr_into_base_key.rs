//! Issue 1114: the client key `run.pr_into_base`, the switch of where the pull request of a run that started from another branch than `main`
//! points. On by default: the pull request targets the branch the run started from. Only `false` reaches the start request, as
//! `prIntoBase: false`, so a user who keeps the default sends the request an older client sends, which a stage of an older release starts.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use harness_protocol::api::v1::StartDirectRunRequest;

fn resolved(config: &str) -> ham_core::request::ResolvedRun {
    let Command::StartDirect(args) = parse(&[
        "Raise the version",
        "--repo",
        "cc:hamh-e2e-sample",
        "--base",
        "release/2.0",
        "--direct",
    ])
    .unwrap()
    .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false).unwrap()
}

fn request(config: &str) -> StartDirectRunRequest {
    resolved(config).request(DirectInputs::default()).unwrap()
}

#[test]
fn i1114_the_registry_has_the_switch_on_by_default() {
    let key = Key::lookup("run.pr_into_base").expect("the registry knows the key");
    assert_eq!(key, Key::RunPrIntoBase);
    let row = key.row();
    assert_eq!(row.file, ("run", "pr_into_base"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, Some("prIntoBase"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    assert!(!row.security);
    assert_eq!(row.label, "PR into base");
    for words in [
        "--base",
        "targets that branch",
        "Off, the pull request targets main",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn i1114_the_default_and_on_send_the_request_an_older_client_sends() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\npr_into_base = true\n",
    ] {
        let r = request(config);
        assert_eq!(r.pr_into_base, None, "{config:?}");
        assert!(
            !serde_json::to_string(&r).unwrap().contains("prIntoBase"),
            "{config:?}"
        );
    }
}

#[test]
fn i1114_off_reaches_the_request_as_false_and_its_origin_is_the_file() {
    let config = "configVersion = 1\n[run]\npr_into_base = false\n";
    assert_eq!(request(config).pr_into_base, Some(false));
    assert_eq!(
        resolved(config).origin(Key::RunPrIntoBase),
        Some(Origin::File)
    );
    assert_eq!(
        resolved("configVersion = 1\n").origin(Key::RunPrIntoBase),
        Some(Origin::Default)
    );
}

#[test]
fn i1114_the_request_step_sends_only_false() {
    use ham_core::request::with_pr_into_base_setting;
    for (on, want) in [(None, None), (Some(true), None), (Some(false), Some(false))] {
        let r = with_pr_into_base_setting(request("configVersion = 1\n"), on);
        assert_eq!(r.pr_into_base, want, "{on:?}");
    }
}
