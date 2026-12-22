//! Issue 1319: the client key `run.delivery_workflow_files`. Off by default: a delivery to a repository refuses a run that changes a file
//! under `.github/workflows/`. On, the start request carries `deliveryWorkflowFiles: true` and the pull request takes such files. Only `true`
//! reaches a request, so a user who keeps the default sends the request an older client sends. The row's help names the stage setting
//! `HAMH_DELIVERY_WORKFLOW_FILES`, which turns the same thing on for every run of a backend, and the root `buildspec.yml`, which stays refused.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use harness_protocol::api::v1::StartDirectRunRequest;

const KEY: &str = "run.delivery_workflow_files";

fn request(config: &str) -> StartDirectRunRequest {
    let Command::StartDirect(args) = parse(&[
        "Add a pinned CodeQL workflow",
        "--repo",
        "cc:hamh-e2e-hamh",
        "--direct",
    ])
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

fn bytes(config: &str) -> String {
    serde_json::to_string(&request(config)).unwrap()
}

#[test]
fn i1319_the_registry_has_the_key_off_by_default() {
    let key = Key::lookup(KEY).expect("TRIGGER: the registry knows run.delivery_workflow_files");
    let row = key.row();
    assert_eq!(row.file, ("run", "delivery_workflow_files"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(false));
    assert_eq!(row.default_text, "off");
    assert_eq!(row.wire, Some("deliveryWorkflowFiles"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    for words in [
        ".github/workflows/",
        "pull request",
        "HAMH_DELIVERY_WORKFLOW_FILES",
        "buildspec.yml",
        "Off",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

// Either setting on takes the files: the client key or the stage's `HAMH_DELIVERY_WORKFLOW_FILES`. So the refusal the help describes
// holds only while both are off, and the help says so in its first words.
#[test]
fn i1319_the_help_says_the_refusal_needs_the_stage_setting_off_too() {
    let row = Key::lookup(KEY).unwrap().row();
    assert!(
        row.help
            .starts_with("Off (and the stage setting off), a delivery to a repository refuses"),
        "{}",
        row.help
    );
}

// The registry holds 86 client keys: issue 1472's `aws_env_credentials` is the 37th, so every key after it moved down one place. The test's
// name keeps the position the key had before issue 1472.
#[test]
fn i1319_the_key_is_the_72nd_after_the_approved_model_list() {
    assert_eq!(Key::ALL.len(), 86);
    assert_eq!(Key::ALL[71], Key::RunAllowedModels);
    assert_eq!(Key::ALL[72], Key::lookup(KEY).unwrap());
    assert_eq!(ham_core::config::KEYS[72], (KEY, KEY));
}

#[test]
fn i1319_on_reaches_the_request_as_delivery_workflow_files_true() {
    let body: serde_json::Value = serde_json::from_str(&bytes(
        "configVersion = 1\n[run]\ndelivery_workflow_files = true\n",
    ))
    .unwrap();
    assert_eq!(
        body["deliveryWorkflowFiles"],
        serde_json::json!(true),
        "{body}"
    );
}

/// Guard: without the key, and with it off, the request is byte for byte the request of the release before.
#[test]
fn i1319_the_default_and_off_send_the_request_an_older_client_sends() {
    let plain = bytes("configVersion = 1\n");
    let off = bytes("configVersion = 1\n[run]\ndelivery_workflow_files = false\n");
    assert_eq!(plain, off, "off is the default: the request is the same");
    assert!(!plain.contains("deliveryWorkflowFiles"), "{plain}");
}

#[test]
fn i1319_the_user_guide_table_names_the_key() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    assert!(guide.contains(KEY));
}
