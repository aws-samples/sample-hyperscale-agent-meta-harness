//! Issue 1123: `ham say <runId> <text> --next` and `--now` parse into `Command::Say` with `next` or `now`, and the line it rebuilds parses
//! the same. Only `say` takes them; they send a message, so they go neither together nor with `--request`, which names a question to answer.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::help::command_text;
use ham_core::input::{close_ends_the_run, outcome_phrase};
use ham_core::router::{RouteContext, RouteOutcome, route};

const RUN: &str = "01K6A0000000000000000000S7";

#[test]
fn i1123_say_takes_now_and_rebuilds_it() {
    for (args, now) in [
        (vec!["say", RUN, "read the README first", "--now"], true),
        (vec!["say", RUN, "--now", "--text", "-x first"], true),
        (vec!["say", RUN, "read the README first"], false),
    ] {
        let inv = parse(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        match &inv.command {
            Command::Say { now: got, .. } => assert_eq!(*got, now, "{args:?}"),
            other => panic!("{args:?}: {other:?}"),
        }
        assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{args:?}");
    }
}

#[test]
fn i1123_say_takes_next_and_rebuilds_it() {
    for (args, next) in [
        (vec!["say", RUN, "use pytest fixtures", "--next"], true),
        (
            vec!["say", RUN, "--next", "--text", "-x first", "--no-wait"],
            true,
        ),
        (vec!["say", RUN, "use pytest fixtures"], false),
    ] {
        let inv = parse(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        match &inv.command {
            Command::Say { next: got, now, .. } => {
                assert_eq!(*got, next, "{args:?}");
                assert!(!now, "{args:?}");
            }
            other => panic!("{args:?}: {other:?}"),
        }
        assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{args:?}");
    }
}

#[test]
fn i1123_next_and_now_go_neither_together_nor_with_request() {
    let m = parse(&["say", RUN, "stop", "--next", "--now"])
        .expect_err("must fail")
        .to_string();
    assert_eq!(
        m,
        "usage: ham say takes --next or --now, not both: --next sends the message after the current turn, --now interrupts it"
    );
    for flag in ["--next", "--now"] {
        let m = parse(&["say", RUN, "stop", flag, "--request", "Q1"])
            .expect_err("must fail")
            .to_string();
        assert_eq!(
            m,
            "usage: --request names a question to answer, and --next and --now send a message instead: use one or the other",
            "{flag}"
        );
    }
}

#[test]
fn i1123_only_say_takes_now_and_next() {
    for args in [
        vec!["new-session", RUN, "--now"],
        vec!["finish", RUN, "--now"],
        vec!["new-session", RUN, "--next"],
        vec!["try-model", RUN, "opus", "--next"],
        vec!["finish", RUN, "--next"],
    ] {
        let flag = args[args.len() - 1];
        let m = parse(&args).expect_err("must fail").to_string();
        assert!(
            m.contains(&format!("unknown option \"{flag}\"")),
            "{args:?}: {m}"
        );
    }
}

#[test]
fn i1123_the_help_of_say_names_the_message_and_now() {
    let help = command_text("say")
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(help.contains("--now"), "{help}");
    assert!(help.contains("no question is open"), "{help}");
    // The option rows themselves, not only the forms line: each switch with its sentence.
    assert!(
        help.contains(
            "--next With no open question on an active run, send the text to the coding agent as a message after its current turn."
        ),
        "{help}"
    );
    assert!(
        help.contains(
            "--now With no open question on an active run, send the text as a message that interrupts the coding agent's current turn."
        ),
        "{help}"
    );
}

/// The app's preview of a typed `ham say` says when the message goes: `--now` interrupts the turn, as the app's own `/now` preview asks.
#[test]
fn i1123_the_preview_of_a_typed_message_says_when_it_goes() {
    for (line, words) in [
        (
            format!("ham say {RUN} 'read the README first' --now"),
            format!(
                "Interrupt the current turn of run {RUN} with your message: \"read the README first\""
            ),
        ),
        (
            format!("ham say {RUN} 'read the README first' --next"),
            format!(
                "Send your message to run {RUN} for after its current turn: \"read the README first\""
            ),
        ),
        (
            format!("ham say {RUN} 'read the README first'"),
            format!("Send your message to run {RUN}: \"read the README first\""),
        ),
    ] {
        match route(&line, &RouteContext::default()) {
            RouteOutcome::Command {
                preview: Some(p), ..
            } => assert_eq!(p.text, words, "{line}"),
            other => panic!("{line}: {other:?}"),
        }
    }
}

#[test]
fn i1123_the_closes_that_end_a_run() {
    for how in [
        "finish",
        "answered:finish",
        "deadline",
        "cancelled",
        "ended",
    ] {
        assert!(close_ends_the_run(how), "{how}");
    }
    for how in [
        "answered:continue_with_prompt",
        "answered:new_session_with_prompt",
        "answered:try_model",
        "expired",
        "superseded",
        "recovered",
        "",
    ] {
        assert!(!close_ends_the_run(how), "{how}");
    }
    assert_eq!(outcome_phrase("deadline"), "closed at the run's time limit");
}
