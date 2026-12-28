//! Issue 567: `--tag <kind:value>` on a start. The option is repeatable, takes a tag the person types (the rules of a tag edit: the same
//! `runtag::edit::apply_edit` a `/tag` line goes through), and is checked at the parse, before anything is read or sent: a tag that breaks
//! a rule is a usage error with the rule's text. The tags go into the request's `tags` member in the order given, each in its normal form
//! and each once; a start without the option leaves the member out, so its body is the one of before byte for byte. `ham continue`, a held
//! start (`--after`) and `--check` take the option too.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse, value_positions};
use ham_core::models::{DEFAULT_MODEL_ID, ModelPrefs};
use ham_core::request::{DirectInputs, direct_run_request_in};
use ham_core::runtag::grammar::Reason;

const RUN: &str = "01K6A0000000000000000000S7";

const START: [&str; 3] = ["Add a CSV export", "--s3-only", "--direct"];

fn with(extra: &[&str]) -> Vec<String> {
    START.iter().chain(extra).map(|s| s.to_string()).collect()
}

fn direct<S: AsRef<str>>(args: &[S]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

fn usage<S: AsRef<str>>(args: &[S]) -> String {
    let e = parse(args).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn request_of(d: &DirectArgs) -> serde_json::Value {
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        d,
        DirectInputs::default(),
        &ModelPrefs::default(),
    )
    .unwrap();
    serde_json::to_value(r).unwrap()
}

/// The tags the start sends: the request's `tags` member (none when it is left out).
fn tags_of(d: &DirectArgs) -> Vec<String> {
    request_of(d)["tags"]
        .as_array()
        .map(|a| a.iter().map(|t| t.as_str().unwrap().to_string()).collect())
        .unwrap_or_default()
}

#[test]
fn i567b_a_start_takes_tags_in_the_order_given_in_their_normal_form() {
    let d = direct(&with(&[
        "--tag",
        "topic:csv-export",
        "--tag",
        "Tech:AWS Lambda",
        "--tag",
        "billing",
    ]));
    assert_eq!(
        tags_of(&d),
        names(&["topic:csv-export", "tech:aws-lambda", "topic:billing"])
    );
    assert!(tags_of(&direct(&START)).is_empty());
    // The canonical argv parses back to the same command.
    let inv = parse(&with(&["--tag", "topic:csv-export", "--tag", "tech:rust"])).unwrap();
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{:?}", inv.to_argv());
    // The value of --tag is a value, never a flag.
    let argv = with(&["--tag", "--json"]);
    let at = argv.iter().position(|a| a == "--json").unwrap();
    assert!(value_positions(&argv)[at], "{argv:?}");
}

#[test]
fn i567b_a_tag_given_twice_counts_once() {
    let d = direct(&with(&["--tag", "topic:billing", "--tag", "Topic:Billing"]));
    assert_eq!(tags_of(&d), names(&["topic:billing"]));
}

#[test]
fn i567b_a_tag_that_breaks_a_rule_is_a_usage_error_with_the_rule_s_text() {
    for (tag, reason) in [
        ("label:billing", Reason::UnknownKind),
        ("topic:", Reason::EmptyValue),
        ("topic:caf\u{e9}", Reason::NonAscii),
        ("topic:tested", Reason::OutcomeToken),
        ("topic:done", Reason::StatusWord),
        ("topic:https://example.com", Reason::UrlShape),
    ] {
        let e = usage(&with(&["--tag", tag]));
        assert!(
            e.contains(reason.message()),
            "{tag:?}: the rule's text is missing: {e}"
        );
        assert!(e.contains("--tag"), "{tag:?}: the option is named: {e}");
    }
    // A tag shaped like a credential is refused and never printed back.
    let key_like = format!("topic:{}{}", "AKIA", "Z".repeat(16));
    let e = usage(&with(&["--tag", &key_like]));
    assert!(e.contains(Reason::CredentialShape.message()), "{e}");
    assert!(!e.contains(&key_like), "the value is not printed: {e}");
}

#[test]
fn i567b_more_tags_than_a_run_holds_is_refused_with_the_cap_s_text() {
    let mut extra: Vec<String> = Vec::new();
    for i in 0..13 {
        extra.push("--tag".into());
        extra.push(format!("topic:area-{i}"));
    }
    let refs: Vec<&str> = extra.iter().map(String::as_str).collect();
    let e = usage(&with(&refs));
    assert!(e.contains("at most 12"), "{e}");
    let ok: Vec<&str> = refs[..24].to_vec();
    assert_eq!(tags_of(&direct(&with(&ok))).len(), 12);
}

#[test]
fn i567b_tag_needs_the_direct_form_and_a_value() {
    let e = usage(&["Add a CSV export", "--s3-only", "--tag", "topic:csv"]);
    assert!(e.contains("--tag is an option of a direct run"), "{e}");
    let e = usage(&with(&["--tag"]));
    assert!(e.contains("--tag"), "{e}");
}

#[test]
fn i567b_the_request_carries_the_tags_and_leaves_the_member_out_without_them() {
    let v = request_of(&direct(&with(&[
        "--tag",
        "topic:csv-export",
        "--tag",
        "tech:rust",
    ])));
    assert_eq!(
        v["tags"],
        serde_json::json!(["topic:csv-export", "tech:rust"])
    );
    let plain = request_of(&direct(&START));
    assert!(plain.get("tags").is_none(), "{plain}");
}

/// Guard (green on the base too): a start without `--tag` builds the request of before, byte for byte.
#[test]
fn i567b_a_start_without_tag_builds_the_body_of_before_byte_for_byte() {
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &direct(&START),
        DirectInputs::default(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&r).unwrap(),
        format!(
            "{{\"prompt\":\"Add a CSV export\",\"target\":{{\"mode\":\"s3-only\"}},\"model\":\"{DEFAULT_MODEL_ID}\",\"rules\":[]}}"
        )
    );
}

#[test]
fn i567b_continue_a_held_start_and_check_take_tags() {
    let Command::Continue(d, _) = parse(&["continue", RUN, "go on", "--tag", "topic:billing"])
        .unwrap()
        .command
    else {
        panic!("not a follow-up");
    };
    assert_eq!(tags_of(&d), names(&["topic:billing"]));
    let e = parse(&["continue", RUN, "go on", "--tag", "kind:x"])
        .unwrap_err()
        .to_string();
    assert!(e.contains(Reason::UnknownKind.message()), "{e}");
    let d = direct(&with(&["--after", RUN, "--tag", "topic:billing"]));
    assert_eq!(tags_of(&d), names(&["topic:billing"]));
    assert!(d.start_when.is_some());
    let Command::CheckStart(d) = parse(&with(&["--check", "--tag", "topic:billing"]))
        .unwrap()
        .command
    else {
        panic!("not a check");
    };
    assert_eq!(tags_of(&d), names(&["topic:billing"]));
    let e = usage(&with(&["--check", "--tag", "topic:bill!ing"]));
    assert!(e.contains("--tag"), "{e}");
}

#[test]
fn i567b_the_help_of_a_start_and_of_continue_names_tag() {
    let top = ham_core::help::top_text();
    assert!(top.contains("--tag <kind:value>"), "{top}");
    let squashed = top.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(squashed.contains("as tags you added"), "{squashed}");
    let cont = ham_core::help::command_text("continue").unwrap();
    assert!(cont.contains("--tag <kind:value>"), "{cont}");
}

/// The New run form does not take `--tag` yet: a start line with `--tag` typed in the chat box is
/// refused with a sentence that names the shell and `/tag`, never opened in a form that would drop the tags.
#[test]
fn i567b_a_start_line_with_tag_in_the_chat_box_is_refused_not_dropped() {
    use ham_core::router::{RouteContext, RouteOutcome, route};
    let line = "ham \"Add a CSV export\" --s3-only --direct --tag topic:csv-export";
    match route(line, &RouteContext::default()) {
        RouteOutcome::Refused { reason, .. } => {
            assert!(reason.contains("--tag"), "{reason}");
            assert!(reason.contains("/tag"), "{reason}");
        }
        other => panic!("the tags would be dropped by the form: {other:?}"),
    }
    // Without --tag the line still opens the form.
    let plain = "ham \"Add a CSV export\" --s3-only --direct";
    assert!(
        matches!(
            route(plain, &RouteContext::default()),
            RouteOutcome::StartForm { .. }
        ),
        "{plain}"
    );
}
