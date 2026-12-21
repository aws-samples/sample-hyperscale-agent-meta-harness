//! Issue 470: the client key `run.secret_repair`. On (the default), when the delivery check refuses a run only because its secret scan
//! flagged places in the commits, the harness starts one more session of the same run that names each place, then delivers the final tree
//! as one new commit, scanned again. Off, the start request carries `secretRepair: false` and such a run ends blocked at once. Only `false`
//! reaches a request: a user who keeps the default, or sets the key to on, sends the request an older client sends.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use harness_protocol::api::v1::StartDirectRunRequest;

fn resolved(config: &str) -> ham_core::request::ResolvedRun {
    let Command::StartDirect(args) = parse(&["Add a health check", "--s3-only", "--direct"])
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
fn b458_the_registry_has_the_key_as_a_switch_that_is_on_by_default() {
    let key = Key::lookup("run.secret_repair").expect("the registry knows the key");
    assert_eq!(key, Key::RunSecretRepair);
    let row = key.row();
    assert_eq!(row.file, ("run", "secret_repair"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, Some("secretRepair"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    // The row of the signed links (issue 1236) follows it, then the row of the runway ask (issue 1264), the row of the same ticket, the row of the watch session (issue 1304),
    // the row of the approved model list (issue 1281) and the row of the workflow files (issue 1319).
    assert_eq!(
        Key::ALL[Key::ALL.len() - 20],
        Key::RunSecretRepair,
        "the sixth row before the newest"
    );
    for words in [
        "never what the scan matched",
        "a credential still in the tree keeps the delivery refused",
        "Off, such a run ends blocked at once.",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn b458_off_reaches_the_request_as_secret_repair_false() {
    let r = request("configVersion = 1\n[run]\nsecret_repair = false\n");
    assert_eq!(r.secret_repair, Some(false));
    assert_eq!(serde_json::to_value(&r).unwrap()["secretRepair"], false);
    assert_eq!(
        resolved("configVersion = 1\n[run]\nsecret_repair = false\n").origin(Key::RunSecretRepair),
        Some(Origin::File)
    );
}

#[test]
fn b458_the_default_and_on_send_the_request_an_older_client_sends() {
    let plain = serde_json::to_vec(&request("configVersion = 1\n")).unwrap();
    let on =
        serde_json::to_vec(&request("configVersion = 1\n[run]\nsecret_repair = true\n")).unwrap();
    assert_eq!(plain, on, "on is the default: the request is the same");
    assert!(!String::from_utf8(on).unwrap().contains("secretRepair"));
    assert_eq!(
        resolved("configVersion = 1\n").origin(Key::RunSecretRepair),
        Some(Origin::Default)
    );
}
