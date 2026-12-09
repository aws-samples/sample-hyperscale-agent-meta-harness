//! Issue 1201: `--check` on the start line asks the stage what a start with the same arguments would be told about its repository, and starts
//! nothing. The parser gives `Command::CheckStart` with the start's own arguments, the argv round-trips, the command has no effects, it needs
//! `--direct` like the other options of a direct run, `ham continue` does not take it, and the help lists it among the start options only.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, Invocation, parse};
use ham_core::help::{command_text, top_text};
use ham_core::registry::{Effects, effects_of};
use ham_core::router::{RouteContext, RouteOutcome, route};

const RUN: &str = "01K6A0000000000000000000S7";
/// The sentence the chat box answers a check line with: it starts nothing there.
const IN_A_SHELL: &str = "--check runs from a shell: ham \"<prompt>\" <target> --direct --check asks the stage about the start and starts nothing";

/// The arguments of a `CheckStart`, read through its debug form so that this test builds before the variant exists.
fn checked_args(c: &Command) -> Option<String> {
    let text = format!("{c:?}");
    text.strip_prefix("CheckStart(")
        .and_then(|t| t.strip_suffix(')'))
        .map(str::to_string)
}

fn start_args(c: &Command) -> DirectArgs {
    match c {
        Command::StartDirect(d) => d.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1201_check_on_the_start_line_gives_check_start_with_the_starts_arguments() {
    let start = parse(&[
        "Build it",
        "--repo",
        "cc:my-app",
        "--direct",
        "--model",
        "m",
    ])
    .unwrap();
    let check = parse(&[
        "Build it",
        "--repo",
        "cc:my-app",
        "--direct",
        "--model",
        "m",
        "--check",
    ])
    .unwrap();
    let started = start_args(&start.command);
    assert_eq!(
        checked_args(&check.command),
        Some(format!("{started:?}")),
        "the start's own arguments: {check:?}"
    );
    // Before the prompt and with --json too.
    let inv = parse(&[
        "--check",
        "--json",
        "Build it",
        "--new-repo",
        "cc:x",
        "--direct",
    ])
    .unwrap();
    assert!(inv.json);
    assert!(checked_args(&inv.command).is_some(), "{inv:?}");
}

#[test]
fn i1201_the_check_round_trips_through_its_argv() {
    for args in [
        vec!["Build it", "--repo", "cc:my-app", "--direct", "--check"],
        vec![
            "Build it",
            "--new-repo",
            "cc:hamh-e2e-cline-fork",
            "--direct",
            "--check",
            "--json",
        ],
        vec![
            "Build it",
            "--s3-only",
            "--direct",
            "--check",
            "--no-rules",
            "--base",
            "dev",
        ],
    ] {
        let inv: Invocation = parse(&args).unwrap();
        assert!(checked_args(&inv.command).is_some(), "{args:?}: {inv:?}");
        let argv = inv.to_argv();
        assert!(argv.iter().any(|a| a == "--check"), "{argv:?}");
        assert_eq!(parse(&argv).unwrap(), inv, "{args:?} -> {argv:?}");
    }
}

#[test]
fn i1201_the_check_has_no_effects() {
    let inv = parse(&["Build it", "--repo", "cc:my-app", "--direct", "--check"]).unwrap();
    assert_eq!(effects_of(&inv.command), Effects::NONE);
    let start = parse(&["Build it", "--repo", "cc:my-app", "--direct"]).unwrap();
    assert_eq!(effects_of(&start.command), Effects::BILLABLE);
}

#[test]
fn i1201_the_check_needs_direct_and_is_no_option_of_continue() {
    let e = parse(&["Build it", "--repo", "cc:my-app", "--check"]).unwrap_err();
    assert_eq!(
        e.to_string(),
        "usage: --check is an option of a direct run; add --direct",
        "{e}"
    );
    let e = parse(&["continue", RUN, "go on", "--check"]).unwrap_err();
    assert!(e.to_string().contains("--check"), "{e}");
    assert!(e.to_string().contains("not an option of continue"), "{e}");
}

#[test]
fn i1201_the_help_lists_check_among_the_start_options_and_not_under_continue() {
    let top = top_text();
    let line = top
        .lines()
        .find(|l| l.trim_start().starts_with("--check"))
        .unwrap_or_else(|| panic!("no --check row in\n{top}"));
    assert!(line.contains("start"), "{line}");
    let cont = command_text("continue").unwrap();
    assert!(
        !cont.lines().any(|l| l.trim_start().starts_with("--check")),
        "{cont}"
    );
}

#[test]
fn i1201_the_chat_box_starts_nothing_for_a_check_line() {
    let ctx = RouteContext::default();
    let o = route("ham \"Build it\" --repo cc:my-app --direct --check", &ctx);
    let RouteOutcome::Refused { reason, .. } = &o else {
        panic!("{o:?}");
    };
    assert_eq!(reason, IN_A_SHELL, "{o:?}");
}
