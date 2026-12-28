//! `--keep-uploads`: the files of `--attach` that `ham` uploads stay in the stage's bucket after the run ends; without it the stage
//! deletes them at the run's end. The request carries `keepUploads: true` only when the switch is given.
// Issue 1157, point 6: the new default (deleted at the end) ships with its way to change it, a switch beside --attach.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000000S7";

fn request(words: &[&str]) -> Value {
    let parsed = parse(words).unwrap_or_else(|e| panic!("{words:?}: {e}"));
    // `ham continue` parses to its own command, with the same direct arguments.
    let args = match parsed.command {
        Command::StartDirect(args) | Command::Continue(args, _) => args,
        _ => panic!("not a direct start: {words:?}"),
    };
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &args,
        DirectInputs::default(),
        &ModelPrefs::default(),
    )
    .unwrap();
    serde_json::to_value(r).unwrap()
}

#[test]
fn i1157_the_switch_puts_keep_uploads_in_the_request() {
    let v = request(&[
        "Read the data",
        "--s3-only",
        "--direct",
        "--attach",
        "data.bin",
        "--keep-uploads",
    ]);
    assert_eq!(v["keepUploads"], json!(true), "{v}");
}

#[test]
fn i1157_without_the_switch_the_request_has_no_such_member() {
    let v = request(&[
        "Read the data",
        "--s3-only",
        "--direct",
        "--attach",
        "data.bin",
    ]);
    assert!(v.get("keepUploads").is_none(), "{v}");
}

#[test]
fn i1157_ham_continue_takes_the_switch_too() {
    let v = request(&[
        "continue",
        RUN,
        "Go on with the data",
        "--attach",
        "data.bin",
        "--keep-uploads",
    ]);
    assert_eq!(v["keepUploads"], json!(true), "{v}");
}

#[test]
fn i1157_the_switch_is_a_switch_of_a_direct_run() {
    let e = parse(&["Read the data", "--s3-only", "--keep-uploads"])
        .unwrap_err()
        .to_string();
    assert!(e.contains("--keep-uploads"), "{e}");
}

#[test]
fn i1157_the_help_names_the_switch_and_what_it_keeps() {
    let text = ham_core::help::top_text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(text.contains("--keep-uploads"), "the help lists the switch");
    assert!(
        text.contains("deleted when the run ends"),
        "the help says what happens without it"
    );
}

#[test]
fn i1157_the_command_written_back_keeps_the_switch() {
    let parsed = parse(&[
        "Read the data",
        "--s3-only",
        "--direct",
        "--attach",
        "data.bin",
        "--keep-uploads",
    ])
    .unwrap();
    let argv = parsed.to_argv();
    assert!(argv.iter().any(|w| w == "--keep-uploads"), "{argv:?}");
    assert_eq!(parse(&argv).unwrap(), parsed, "the round trip");
    let parsed = parse(&[
        "continue",
        RUN,
        "Go on",
        "--attach",
        "data.bin",
        "--keep-uploads",
    ])
    .unwrap();
    let argv = parsed.to_argv();
    assert!(argv.iter().any(|w| w == "--keep-uploads"), "{argv:?}");
    assert_eq!(parse(&argv).unwrap(), parsed, "the round trip");
}
