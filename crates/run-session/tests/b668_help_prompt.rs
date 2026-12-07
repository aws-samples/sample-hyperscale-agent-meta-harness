//! The `help-prompt` op: prompt help. The op gets a prompt and no run, asks the utility model once for a clearer wording, lets
//! `ham_core::prompthelp::judge` decide whether the reply may be shown, and answers `{"suggestion": <text or null>, "state": "ok" | "off" |
//! "failed"}`. It reads and writes no item and no object. The helper off, a purpose that is not served and a model without a smoke record
//! for prompt help answer `off` with no call; a prompt that is not asked about or that the helper cannot read whole answers `ok` and null
//! with no call; every failure of the model side answers `failed` after one attempt. Its one log line holds fixed words, times and
//! counts, and never a word of the prompt or of the reply.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::prompthelp;
use ham_core::utility::{UtilityModel, UtilityModels, UtilityPurpose, bedrock_rejects};
use run_session::help_prompt::{HelpBudget, help_prompt_with};
use run_session::lambda::{purposes_from_lookup, serve_event};
use run_session::name_run::NameBudget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::fakes::*;

const HAIKU: &str = "us.anthropic.claude-haiku-5-5";
const PROMPT: &str = "repair the wobbly zebra importer";
const CLEARER: &str = "Investigate why the zebra importer wobbles and correct the cause.";
const CATALOG: &str = include_str!("../../ham-core/assets/utility-models.json");

/// The shipped catalog's row with `edit` applied to its JSON.
fn row_with(edit: impl FnOnce(&mut Value)) -> UtilityModel {
    let mut v: Value = serde_json::from_str(CATALOG).unwrap();
    edit(&mut v["models"][0]);
    UtilityModels::parse(&v.to_string())
        .unwrap()
        .default_model()
        .clone()
}

/// The row with a smoke record for prompt help.
fn row_with_record() -> UtilityModel {
    let row = row_with(|row| {
        row["purposes"]["prompt-help"] = json!({
            "smokeRecordId": "s6:fixture/smoke-utility-prompt-help-fixture.json",
            "smokedAt": "2026-11-30T00:00:00Z"
        });
    });
    assert!(
        row.selectable_for(UtilityPurpose::PromptHelp),
        "TRIGGER PRESENT: the row holds a record for prompt help"
    );
    row
}

/// The row without one, as a stage has it until the purpose has its own smoke record.
fn row_without_record() -> UtilityModel {
    let row = row_with(|row| {
        row["purposes"]
            .as_object_mut()
            .unwrap()
            .remove("prompt-help");
    });
    assert!(
        !row.selectable_for(UtilityPurpose::PromptHelp),
        "TRIGGER PRESENT: the row holds no record for prompt help"
    );
    row
}

fn quick() -> NameBudget {
    NameBudget {
        op: Duration::from_secs(20),
        attempt: Duration::from_secs(10),
        backoff_min: Duration::from_millis(1),
        backoff_max: Duration::from_millis(3),
    }
}

/// A function that serves prompt help: the row with the record, the purpose in the list, a client that replays `answers`.
fn served(answers: Vec<Scripted>) -> (Mem, Arc<ScriptedUtilityClient>) {
    let mem = Mem::default();
    let client = mem.enable_naming_with(answers, quick());
    mem.set_utility_model(Some(row_with_record()));
    mem.set_purposes(&[UtilityPurpose::RunName, UtilityPurpose::PromptHelp]);
    (mem, client)
}

fn said(text: &str) -> Scripted {
    Scripted::Stop("end_turn".into(), text.into())
}

async fn help(mem: &Mem, prompt: &str) -> Value {
    let op: Op = serde_json::from_value(json!({"op": "help-prompt", "prompt": prompt})).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn answer(suggestion: Option<&str>, state: &str) -> Value {
    json!({"suggestion": suggestion, "state": state})
}

/// The op's one log line as JSON.
fn line(mem: &Mem) -> Value {
    let logs = mem.name_logs();
    assert_eq!(logs.len(), 1, "one line per op: {logs:?}");
    serde_json::from_str(&logs[0]).unwrap()
}

#[tokio::test]
async fn b668_the_op_is_help_prompt_and_needs_no_run_id() {
    let op: Op = serde_json::from_value(json!({"op": "help-prompt", "prompt": PROMPT})).unwrap();
    assert_eq!(op.name(), "help-prompt");
    assert_eq!(op.run_id(), "", "the op has no run");
    let (mem, client) = served(vec![said(&format!("<prompt>{CLEARER}</prompt>"))]);
    assert_eq!(help(&mem, PROMPT).await, answer(Some(CLEARER), "ok"));
    assert_eq!(client.requests().len(), 1);

    // The invocation's own line names the op and no run, and holds no word of the prompt.
    let (mem, _client) = served(vec![said("<prompt>NONE</prompt>")]);
    let (result, logged) =
        serve_event(&mem.deps(), json!({"op": "help-prompt", "prompt": PROMPT})).await;
    assert_eq!(result.unwrap(), answer(None, "ok"));
    assert_eq!(logged.op, "help-prompt");
    assert_eq!(logged.run_id, None);
    assert!(!logged.line().contains("zebra"), "{}", logged.line());

    // Only the op without a run drops the id: every other op logs the id it was given, an empty one too.
    let (_result, logged) = serve_event(&mem.deps(), json!({"op": "prepare", "runId": ""})).await;
    assert_eq!(logged.op, "prepare");
    assert_eq!(logged.run_id.as_deref(), Some(""));
}

#[tokio::test]
async fn b668_helper_off_purpose_off_and_no_record_answer_off_with_no_call() {
    // The helper is off: the function has no utility model.
    let mem = Mem::default();
    assert_eq!(help(&mem, PROMPT).await, answer(None, "off"));
    assert!(mem.name_calls().is_empty());
    assert_eq!(line(&mem)["reason"], "helper_off");

    // The purpose is not in the function's list.
    let mem = Mem::default();
    let client = mem.enable_naming_with(vec![], quick());
    mem.set_utility_model(Some(row_with_record()));
    assert_eq!(help(&mem, PROMPT).await, answer(None, "off"));
    assert!(client.requests().is_empty() && mem.name_calls().is_empty());
    assert_eq!(line(&mem)["reason"], "purpose_off");

    // The purpose is in the list, and the model has no smoke record for it: a stage before the record exists.
    let mem = Mem::default();
    let client = mem.enable_naming_with(vec![], quick());
    mem.set_utility_model(Some(row_without_record()));
    mem.set_purposes(&[UtilityPurpose::RunName, UtilityPurpose::PromptHelp]);
    assert_eq!(help(&mem, PROMPT).await, answer(None, "off"));
    assert!(client.requests().is_empty() && mem.name_calls().is_empty());
    let l = line(&mem);
    assert_eq!(l["reason"], "no_smoke_record");
    assert_eq!(l["state"], "off");

    // Everything is set and the function has no client.
    let mem = Mem::default();
    mem.set_utility_model(Some(row_with_record()));
    mem.set_purposes(&[UtilityPurpose::PromptHelp]);
    assert_eq!(help(&mem, PROMPT).await, answer(None, "off"));
    assert!(mem.name_calls().is_empty());
    assert_eq!(line(&mem)["reason"], "no_client");
}

#[tokio::test]
async fn b668_a_prompt_not_asked_about_or_too_long_to_read_answers_ok_and_null_with_no_call() {
    let key = ["AK", "IA", "ABCDEFGHIJKLMNOP"].concat();
    let cases = [
        (
            format!("deploy the zebra importer with the key {key}"),
            "not_asked",
        ),
        ("  \n ".to_string(), "not_asked"),
        ("z".repeat(2_001), "too_long_to_read"),
    ];
    for (prompt, reason) in cases {
        let (mem, client) = served(vec![]);
        assert_eq!(help(&mem, &prompt).await, answer(None, "ok"), "{reason}");
        assert!(client.requests().is_empty(), "no call: {reason}");
        assert!(mem.name_calls().is_empty(), "no read: {reason}");
        let l = line(&mem);
        assert_eq!(l["state"], "ok");
        assert_eq!(l["reason"], reason);
    }
    // 2,000 characters are read whole.
    let (mem, client) = served(vec![said("<prompt>NONE</prompt>")]);
    assert_eq!(help(&mem, &"z ".repeat(1_000)).await, answer(None, "ok"));
    assert_eq!(client.requests().len(), 1);
}

#[tokio::test]
async fn b668_a_suggestion_nothing_to_add_and_an_echo_answer_ok_after_one_call() {
    let (mem, client) = served(vec![said(&format!("<prompt>{CLEARER}</prompt>"))]);
    assert_eq!(help(&mem, PROMPT).await, answer(Some(CLEARER), "ok"));
    let sent = client.requests();
    assert_eq!(sent.len(), 1, "one model call");
    assert_eq!(sent[0].route, HAIKU);
    assert_eq!(sent[0].region, "us-east-1");
    assert_eq!(
        sent[0].timeout,
        Duration::from_secs(6),
        "the purpose's time for one attempt"
    );
    let body = &sent[0].body;
    assert_eq!(bedrock_rejects(body), None);
    assert_eq!(body["system"][0]["text"], json!(prompthelp::system_text()));
    assert_eq!(
        body["messages"][0]["content"][0]["text"],
        json!(prompthelp::user_turn(PROMPT))
    );
    assert_eq!(body["inferenceConfig"]["maxTokens"], json!(1_200));
    assert!(body["inferenceConfig"].get("stopSequences").is_none());
    let l = line(&mem);
    assert_eq!(l["state"], "ok");
    assert_eq!(l["reason"], "-");

    for (reply, reason) in [
        ("<prompt>NONE</prompt>".to_string(), "nothing_to_add"),
        (format!("<prompt>{PROMPT}</prompt>"), "nothing_to_add"),
    ] {
        let (mem, client) = served(vec![said(&reply)]);
        assert_eq!(help(&mem, PROMPT).await, answer(None, "ok"));
        assert_eq!(client.requests().len(), 1);
        assert_eq!(line(&mem)["reason"], reason);
    }
}

#[tokio::test]
async fn b668_every_failure_of_the_model_side_answers_failed_after_one_attempt() {
    let cases = [
        (Scripted::Http(429, Some("ThrottlingException")), "throttle"),
        (Scripted::Http(500, None), "service_error"),
        (
            said("Here is a clearer version of the request."),
            "untagged",
        ),
        (
            Scripted::Stop(
                "max_tokens".into(),
                "<prompt>Investigate why the zebra".into(),
            ),
            "untagged",
        ),
        (said("<prompt></prompt>"), "empty"),
        (
            said("<prompt>zebra \u{1b}[31mimporter</prompt>"),
            "control_chars",
        ),
    ];
    for (scripted, reason) in cases {
        // One answer is queued: a second attempt would find none and fail the test.
        let (mem, client) = served(vec![scripted]);
        assert_eq!(help(&mem, PROMPT).await, answer(None, "failed"), "{reason}");
        assert_eq!(client.requests().len(), 1, "one attempt: {reason}");
        let l = line(&mem);
        assert_eq!(l["state"], "failed");
        assert_eq!(l["reason"], reason);
        assert_eq!(l["attempts"], 1);
    }
}

#[tokio::test]
async fn b668_a_call_that_never_answers_ends_at_the_attempts_time_and_is_not_tried_again() {
    let (mem, client) = served(vec![Scripted::Hang]);
    let budget = HelpBudget {
        op: Duration::from_secs(5),
        attempt: Duration::from_millis(60),
    };
    let r = help_prompt_with(&mem.deps(), PROMPT, budget).await.unwrap();
    assert_eq!(r, answer(None, "failed"));
    assert_eq!(client.requests().len(), 1, "one attempt");
    assert_eq!(client.requests()[0].timeout, Duration::from_millis(60));
    assert_eq!(line(&mem)["reason"], "timeout");

    // The operation's own limit cuts an attempt that would take longer.
    let (mem, client) = served(vec![Scripted::Hang]);
    let budget = HelpBudget {
        op: Duration::from_millis(60),
        attempt: Duration::from_secs(5),
    };
    let r = help_prompt_with(&mem.deps(), PROMPT, budget).await.unwrap();
    assert_eq!(r, answer(None, "failed"));
    assert_eq!(client.requests().len(), 1);
    let l = line(&mem);
    assert_eq!(l["reason"], "timeout");
    let call_ms = l["callMs"].as_u64().unwrap();
    assert!(
        call_ms < 2_000,
        "the operation's 60 ms cut the attempt, not the attempt's own 5 s: {call_ms} ms"
    );

    let p = UtilityPurpose::PromptHelp;
    assert_eq!(
        HelpBudget::production(),
        HelpBudget {
            op: p.op_deadline(),
            attempt: p.attempt_timeout()
        }
    );
    assert_eq!(p.attempts(), 1);
}

#[tokio::test]
async fn b668_the_op_touches_no_store_and_its_log_line_holds_no_word_of_the_prompt_or_the_reply() {
    let (mem, client) = served(vec![said(&format!("<prompt>{CLEARER}</prompt>"))]);
    mem.seed(
        harness_protocol::target::RunTarget::S3Only,
        "another run's prompt",
        MODEL,
    );
    assert_eq!(help(&mem, PROMPT).await, answer(Some(CLEARER), "ok"));
    assert_eq!(client.requests().len(), 1);
    assert_eq!(
        mem.name_calls(),
        ["converse"],
        "the model call and no store call"
    );
    assert!(mem.name_writes().is_empty());

    let logs = mem.name_logs();
    assert_eq!(logs.len(), 1);
    let text = logs[0].to_lowercase();
    for word in PROMPT.split_whitespace().chain(CLEARER.split_whitespace()) {
        let word = word.trim_matches('.').to_lowercase();
        if word.len() > 3 {
            assert!(!text.contains(&word), "the log line holds {word:?}: {text}");
        }
    }
    let l: Value = serde_json::from_str(&logs[0]).unwrap();
    let known = [
        "function",
        "op",
        "purpose",
        "state",
        "reason",
        "route",
        "attempts",
        "callMs",
        "inputTokens",
        "outputTokens",
        "promptChars",
        "suggestionChars",
    ];
    for key in l.as_object().unwrap().keys() {
        assert!(known.contains(&key.as_str()), "an unexpected member {key}");
    }
    assert_eq!(l["function"], "run-session");
    assert_eq!(l["op"], "help-prompt");
    assert_eq!(l["purpose"], "prompt-help");
    assert_eq!(l["route"], HAIKU);
    assert_eq!(l["promptChars"], PROMPT.chars().count());
    assert_eq!(l["suggestionChars"], CLEARER.chars().count());
    assert_eq!(l["inputTokens"], 454);
    assert_eq!(l["outputTokens"], 22);
    for member in l.as_object().unwrap().values() {
        assert!(
            member.is_number() || member.as_str().is_some_and(|s| s.len() <= 40),
            "a member that is no count and no short word: {member}"
        );
    }
}

#[test]
fn b668_the_functions_purposes_setting_takes_prompt_help_and_never_serves_it_unasked() {
    use UtilityPurpose::{PromptHelp, RunName, RunTags};
    let read = |value: &'static str| {
        purposes_from_lookup(&move |name: &str| {
            (name == "UTILITY_PURPOSES").then(|| value.to_string())
        })
    };
    // Absent, blank and `off` serve the run name alone: prompt help is served only where the list names it.
    for value in ["", "  ", "off"] {
        assert_eq!(read(value).purposes, [RunName], "{value:?}");
    }
    assert_eq!(read("run-name,run-tags").purposes, [RunName, RunTags]);
    // The word in any case, in the build's order whatever the order given, once.
    let set = read("Prompt-Help, run-name");
    assert_eq!(set.purposes, [RunName, PromptHelp]);
    assert!(set.warning.is_none());
    assert_eq!(
        read("prompt-help,run-tags,run-name,PROMPT-HELP").purposes,
        [RunName, RunTags, PromptHelp]
    );
    assert_eq!(read("prompt-help").purposes, [PromptHelp]);
    // A word the build does not know still makes the whole value invalid, and the line names the three words.
    let bad = read("run-name,prompt-helper");
    assert_eq!(bad.purposes, [RunName]);
    let warning = bad.warning.unwrap();
    assert!(
        warning.contains("run-name, run-tags, prompt-help"),
        "{warning}"
    );
}
