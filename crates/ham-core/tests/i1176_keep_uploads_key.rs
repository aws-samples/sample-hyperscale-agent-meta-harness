//! Issue 1176: the client key `run.keep_uploads`, the setting that keeps the files `--attach` uploaded for every run. Off by default: the stage
//! deletes them when the run ends. On, every start request (a follow-up too) carries `keepUploads: true`, as `--keep-uploads` does for one
//! run; the switch still keeps them for one run while the key is off or unset.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{KEYS, parse_config};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind, Order, reference_markdown};
use harness_protocol::api::v1::StartDirectRunRequest;

const RUN: &str = "01K6A0000000000000000000S7";

/// The key, found by its name in the file.
fn key() -> Key {
    Key::lookup("run.keep_uploads").expect("the registry knows the key run.keep_uploads")
}

fn resolved_with(words: &[&str], config: &str) -> ham_core::request::ResolvedRun {
    let args = match parse(words).unwrap().command {
        Command::StartDirect(args) | Command::Continue(args, _) => args,
        _ => panic!("not a direct start: {words:?}"),
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false).unwrap()
}

const START: &[&str] = &[
    "Read the data",
    "--s3-only",
    "--direct",
    "--attach",
    "data.bin",
];
const START_KEEP: &[&str] = &[
    "Read the data",
    "--s3-only",
    "--direct",
    "--attach",
    "data.bin",
    "--keep-uploads",
];

fn request_with(words: &[&str], config: &str) -> StartDirectRunRequest {
    resolved_with(words, config)
        .request(DirectInputs::default())
        .unwrap()
}

#[test]
fn i1176_the_registry_has_the_key_off_by_default_with_the_switch_as_its_flag() {
    let key = key();
    let row = key.row();
    assert_eq!(row.file, ("run", "keep_uploads"));
    assert_eq!(row.name, "run.keep_uploads");
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(false));
    assert_eq!(row.default_text, "off");
    assert_eq!(row.wire, Some("keepUploads"));
    assert_eq!(row.flag, "--keep-uploads");
    assert_eq!(row.order, Order::FlagFile);
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.since, 1);
    assert!(!row.security);
    assert_eq!(row.label, "Keep uploads");
    for words in [
        "--attach",
        "deleted when the run ends",
        "--keep-uploads",
        "one run",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
    assert!(KEYS.contains(&("run.keep_uploads", "run.keep_uploads")));
    // The row of the repair attempt follows it, then the row of the signed links (issue 1236), the row of the runway ask (issue 1264)
    // the row of the same ticket, the row of the watch session (issue 1304), the row of the approved model list (issue 1281) and the row of the
    // workflow files (issue 1319).
    assert_eq!(
        Key::ALL[Key::ALL.len() - 11],
        key,
        "the seventh row before the newest"
    );
}

#[test]
fn i1176_on_in_the_file_puts_keep_uploads_in_every_start_request() {
    let config = "configVersion = 1\n[run]\nkeep_uploads = true\n";
    let r = request_with(START, config);
    assert_eq!(r.keep_uploads, Some(true));
    assert_eq!(
        serde_json::to_value(&r).unwrap()["keepUploads"],
        serde_json::json!(true)
    );
    assert_eq!(
        resolved_with(START, config).origin(key()),
        Some(Origin::File)
    );
    // A follow-up reads the file afresh, so it keeps its uploads too.
    let follow = request_with(
        &[
            "continue",
            RUN,
            "Go on with the data",
            "--attach",
            "data.bin",
        ],
        config,
    );
    assert_eq!(follow.keep_uploads, Some(true));
}

#[test]
fn i1176_off_or_unset_sends_the_request_an_older_client_sends() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\nkeep_uploads = false\n",
    ] {
        let r = request_with(START, config);
        assert_eq!(r.keep_uploads, None, "{config:?}");
        assert!(
            !serde_json::to_string(&r).unwrap().contains("keepUploads"),
            "{config:?}"
        );
    }
    assert_eq!(
        resolved_with(START, "configVersion = 1\n").origin(key()),
        Some(Origin::Default)
    );
}

#[test]
fn i1176_the_switch_still_keeps_the_uploads_of_one_run() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\nkeep_uploads = false\n",
    ] {
        let r = request_with(START_KEEP, config);
        assert_eq!(r.keep_uploads, Some(true), "{config:?}");
        assert_eq!(
            resolved_with(START_KEEP, config).origin(key()),
            Some(Origin::Flag),
            "{config:?}"
        );
    }
    // The switch is for one run: the next start without it deletes the uploads again.
    assert_eq!(
        request_with(START, "configVersion = 1\n").keep_uploads,
        None
    );
}

#[test]
fn i1176_the_reference_table_lists_the_key_with_its_flag() {
    let md = reference_markdown();
    let line = md
        .lines()
        .find(|l| l.starts_with("| `run.keep_uploads` |"))
        .unwrap_or_else(|| panic!("no row for run.keep_uploads:\n{md}"));
    assert!(line.contains("`--keep-uploads`"), "{line}");
    assert!(line.contains("| off |"), "{line}");
}
