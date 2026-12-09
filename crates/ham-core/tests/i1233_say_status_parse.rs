//! Issue 1233 (review): `ham say <runId> --status` is the switch, and only the switch: `--status` as the value of `--text` is the text
//! of a message or an answer, as any other text that begins with a dash.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};

const RUN: &str = "01M9A46HSPQTYGGKG63RJ9RATW";

#[test]
fn i1233_the_text_status_is_a_text_and_not_the_switch() {
    let inv = parse(&["say", RUN, "--text", "--status", "--next"]).unwrap();
    match inv.command {
        Command::Say { text, next, .. } => {
            assert_eq!(text, "--status");
            assert!(next);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1233_say_status_is_the_status_form_and_takes_nothing_else() {
    assert_eq!(
        parse(&["say", RUN, "--status"]).unwrap().command,
        Command::MessageStatus { run_id: RUN.into() }
    );
    let inv = parse(&["say", RUN, "--status", "--json"]).unwrap();
    assert!(inv.json);
    assert!(parse(&["say", RUN, "hello", "--status"]).is_err());
    assert!(parse(&["say", "--status"]).is_err());
}
