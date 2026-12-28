//! Issue 1400: `--allow-attached-secrets`. Before the engine starts, agentd scans the files of `--attach` with the delivery's scanner and
//! rules, and a finding ends the run before any model call. The flag lets the run go on with the findings recorded as a notice: it is an
//! option of a direct run and of `ham continue` (which carries `--attach`), it becomes `allowAttachedSecrets: true` in the start request, and
//! without it the request holds no such member, so it is byte for byte the request it was. A line without `--direct` refuses it in the
//! words of every other request option, and the help names it.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::help;
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};

const RUN: &str = "01K6A0000000000000000000T4";
const FLAG: &str = "--allow-attached-secrets";

fn round_trip(args: &[&str]) -> Command {
    let inv = parse(args).unwrap_or_else(|e| panic!("TRIGGER: {args:?} is refused: {e}"));
    assert_eq!(
        parse(&inv.to_argv()).unwrap().command,
        inv.command,
        "{args:?}: {:?}",
        inv.to_argv()
    );
    inv.command
}

fn start(extra: &[&str]) -> DirectArgs {
    let mut args = vec!["Fix it", "--s3-only", "--direct", "--attach", "notes.md"];
    args.extend_from_slice(extra);
    match round_trip(&args) {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

fn follow_up(extra: &[&str]) -> DirectArgs {
    let mut args = vec!["continue", RUN, "go", "--attach", "notes.md"];
    args.extend_from_slice(extra);
    match round_trip(&args) {
        Command::Continue(d, _) => d,
        other => panic!("{other:?}"),
    }
}

fn wire(d: &DirectArgs) -> serde_json::Value {
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        d,
        DirectInputs::default(),
        &ModelPrefs::default(),
    )
    .unwrap();
    serde_json::to_value(&r).unwrap()
}

#[test]
fn i1400_ham_run_sends_the_member_only_with_the_flag() {
    let with = start(&[FLAG]);
    assert_eq!(
        wire(&with)["allowAttachedSecrets"],
        serde_json::json!(true),
        "TRIGGER: the flag sends the member"
    );
    let without = start(&[]);
    assert!(
        wire(&without).get("allowAttachedSecrets").is_none(),
        "{}",
        wire(&without)
    );
}

#[test]
fn i1400_ham_continue_takes_the_flag_and_sends_the_member_only_with_it() {
    let with = follow_up(&[FLAG]);
    assert_eq!(with.continue_from.as_deref(), Some(RUN));
    assert_eq!(
        wire(&with)["allowAttachedSecrets"],
        serde_json::json!(true),
        "TRIGGER: the flag sends the member"
    );
    let without = follow_up(&[]);
    assert!(wire(&without).get("allowAttachedSecrets").is_none());
}

#[test]
fn i1400_a_line_without_direct_refuses_the_flag_in_the_words_of_its_table() {
    let e = parse(&["Fix it", "--s3-only", "--attach", "notes.md", FLAG])
        .unwrap_err()
        .to_string();
    // `--attach` comes first in the table; without it the flag is the one named.
    assert!(
        e.contains("--attach is an option of a direct run; add --direct"),
        "{e}"
    );
    let e = parse(&["Fix it", "--s3-only", FLAG])
        .unwrap_err()
        .to_string();
    assert_eq!(
        e,
        format!("usage: {FLAG} is an option of a direct run; add --direct"),
        "{e}"
    );
}

#[test]
fn i1400_the_help_of_a_run_and_of_continue_names_the_flag() {
    let top = help::top_text();
    assert!(top.contains(FLAG), "{FLAG} is not in the top help");
    let row = top
        .lines()
        .skip_while(|l| !l.contains(FLAG))
        .take(4)
        .collect::<Vec<_>>()
        .join(" ");
    assert!(row.contains("secret"), "{row}");
    let cont = help::command_text("continue").unwrap();
    assert!(cont.contains(FLAG), "{FLAG} is not in the help of continue");
}
