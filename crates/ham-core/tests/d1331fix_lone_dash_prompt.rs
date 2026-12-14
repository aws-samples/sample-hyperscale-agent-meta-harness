//! Review of issue 1331: `--prompt -` reads the prompt from standard input, so a new run's or a `--check` start's prompt given as the text of
//! a lone dash has no form that parses back to it. Such a prompt is refused wherever it can be given, the prompt word and the message box, as a
//! usage error with one sentence that names both ways of reading a prompt. The canonical argv of a start that holds it parses back to that
//! refusal, never to a read of standard input, so `parse(&inv.to_argv())` is never another invocation. A follow-up's `--text -` stays the text.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, Invocation, parse};
use ham_core::router::{RouteContext, RouteOutcome, route};

/// The sentence of the refusal, word for word.
const LONE_DASH: &str = "a prompt of a lone - is not sent as text: --prompt - reads the prompt from standard input and --prompt-file <path> reads it from a file";

const RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn refusal(words: &[&str]) -> String {
    match parse(words) {
        Ok(inv) => panic!("{words:?} parsed: {inv:?}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn d1331fix_a_new_run_or_check_prompt_of_a_lone_dash_is_refused_naming_both_forms() {
    for words in [
        vec!["-", "--s3-only", "--direct"],
        vec!["--s3-only", "--direct", "-"],
        vec!["--repo", "cc:hamh-e2e-calc", "-", "--direct"],
        vec!["-", "--s3-only", "--direct", "--check"],
        vec!["--s3-only", "--direct", "--check", "-", "--json"],
    ] {
        assert_eq!(refusal(&words), format!("usage: {LONE_DASH}"), "{words:?}");
    }
}

#[test]
fn d1331fix_the_argv_of_a_start_with_a_lone_dash_prompt_parses_to_the_refusal_not_to_standard_input()
 {
    for line in [
        ["fix it", "--s3-only", "--direct"].as_slice(),
        ["fix it", "--s3-only", "--direct", "--check"].as_slice(),
    ] {
        let mut inv: Invocation = parse(line).unwrap();
        match &mut inv.command {
            Command::StartDirect(d) | Command::CheckStart(d) => d.prompt = "-".to_string(),
            other => panic!("not a start: {other:?}"),
        }
        let argv = inv.to_argv();
        match parse(&argv) {
            Ok(back) => panic!("{argv:?} parsed as {back:?}"),
            Err(e) => assert_eq!(e.to_string(), format!("usage: {LONE_DASH}"), "{argv:?}"),
        }
    }
}

#[test]
fn d1331fix_the_message_box_refuses_a_start_with_a_lone_dash_prompt_with_the_sentence() {
    let ctx = RouteContext {
        focused_run: Some(RUN.to_string()),
        tainted: false,
    };
    for line in [
        "ham - --s3-only --direct",
        "ham \"-\" --s3-only --direct",
        "ham - --s3-only --direct --check",
    ] {
        match route(line, &ctx) {
            RouteOutcome::Refused { reason, .. } => {
                assert!(reason.contains(LONE_DASH), "{line}: {reason}");
            }
            other => panic!("{line}: {other:?}"),
        }
    }
}

#[test]
fn d1331fix_a_follow_up_keeps_its_text_of_a_lone_dash() {
    let inv = parse(&["continue", RUN, "--text", "-"]).unwrap();
    let Command::Continue(d, _) = &inv.command else {
        panic!("not a follow-up: {inv:?}");
    };
    assert_eq!(d.prompt, "-");
    assert_eq!(d.prompt_from, None);
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
}
