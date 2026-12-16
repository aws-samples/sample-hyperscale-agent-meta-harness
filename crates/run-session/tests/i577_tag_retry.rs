//! Issue 577: the tag branch asks the utility model once more, with a short reminder, when the first reply leaves no accepted tag. The
//! retry (`ham_core::runtag::judge::retry_request`) is judged by the same `judge_reply`; its tags are stored with the retry's prompt
//! version. When the retry gives no accepted tag, fails or times out, the first reply's result is stored as before. The retry is one of
//! the purpose's two attempts, so two empty replies make exactly two calls. The model is the scripted client of `tests/support/fakes.rs`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::runtag::judge;
use ham_core::runtag::vocab::Vocabulary;
use ham_core::utility;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::name_run::NameBudget;
use run_session::ops::{Op, handle};
use run_session::tag_run::TagBudget;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::fakes::*;

const PROMPT: &str = "Add exponential backoff retry logic to the S3 uploader with unit tests";
const NAME: &str = "Exponential backoff retry for S3 uploader";

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

fn tagged(prompt: &str, tag_answers: Vec<Scripted>) -> (Mem, Arc<ScriptedUtilityClient>) {
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, prompt, MODEL);
    let client = mem.enable_tagging(vec![Scripted::title(NAME)], tag_answers);
    (mem, client)
}

async fn op(mem: &Mem) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(json!({"op": "name-run", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await
}

fn tag_line(mem: &Mem) -> Value {
    let lines: Vec<Value> = mem
        .name_logs()
        .iter()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["purpose"] == "run-tags")
        .collect();
    assert_eq!(lines.len(), 1, "one tag line per op: {lines:?}");
    lines[0].clone()
}

fn raw_tag_line(mem: &Mem) -> String {
    mem.name_logs()
        .into_iter()
        .find(|l| l.contains("\"run-tags\""))
        .unwrap()
}

fn user_turn(body: &Value) -> String {
    body["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

fn thinking_off() -> Value {
    json!({"thinking": {"type": "disabled"}})
}

/// Whether `s` holds a run of at least `n` hex digits (a digest, whatever its length).
fn has_hex_run(s: &str, n: usize) -> bool {
    let mut run = 0;
    for c in s.chars() {
        if c.is_ascii_hexdigit() {
            run += 1;
            if run >= n {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

#[tokio::test]
async fn i577_a_project_only_reply_then_a_valid_one_stores_the_second_replys_tags() {
    // The model's only proposal is a project tag, which only the service may derive; the reminder's reply is valid.
    let (mem, client) = tagged(
        PROMPT,
        vec![
            Scripted::tags(&["project:admin"]),
            Scripted::tags(&["topic:retry-logic", "tech:aws-s3"]),
        ],
    );
    let r = op(&mem).await.unwrap();
    assert_eq!(r["tagged"], "written");
    assert_eq!(r["tagReason"], "-");
    let sent = client.tag_requests();
    assert_eq!(sent.len(), 2, "the model call count is 2");
    assert!(client.rejections().is_empty(), "{:?}", client.rejections());

    // The first request is the base's request; the second is the retry over the same excerpt and vocabulary.
    let ex = utility::excerpt(PROMPT);
    let first = judge::request(&thinking_off(), &Vocabulary::default(), &ex.escaped).unwrap();
    let retry = judge::retry_request(&thinking_off(), &Vocabulary::default(), &ex.escaped).unwrap();
    assert_eq!(sent[0].body, first);
    assert_eq!(sent[1].body, retry);
    assert_eq!(
        user_turn(&sent[1].body),
        format!("{}\n\n{}", user_turn(&first), judge::RETRY_REMINDER)
    );
    assert_eq!(sent[1].route, sent[0].route);

    let item = mem.tag_item().unwrap();
    assert_eq!(item.auto, strings(&["topic:retry-logic", "tech:aws-s3"]));
    assert!(item.at.is_some());
    assert_eq!(item.ver.as_deref(), Some(judge::RETRY_PROMPT_VERSION));
    assert_eq!(mem.tag_writes().iter().filter(|w| w.stored).count(), 1);

    let line = tag_line(&mem);
    assert_eq!(line["outcome"], "written");
    assert_eq!(line["reason"], "-");
    assert_eq!(line["attempts"], 2, "the retry is the second attempt");
    assert_eq!(line["promptVersion"], judge::PROMPT_VERSION);
    // The base members are the first reply's; the retry member is the second's.
    assert_eq!(line["proposed"], 1);
    assert_eq!(line["keptN"], 0);
    assert_eq!(line["rejected"], json!({"model_project": 1}));
    assert_eq!(line["retry"]["result"], "tags");
    assert_eq!(line["retry"]["proposed"], 2);
    assert_eq!(line["retry"]["keptN"], 2);
    assert_eq!(line["retry"]["rejected"], json!({}));
    assert!(line["retry"]["callMs"].is_u64(), "{line}");
    // The retry's own spend and stop reason, so the line shows the cost of both calls.
    assert_eq!(line["retry"]["stopReason"], "stop_sequence");
    assert_eq!(line["retry"]["inputTokens"], 454);
    assert_eq!(line["retry"]["outputTokens"], 22);
}

#[tokio::test]
async fn i577_two_empty_replies_make_exactly_two_calls_and_store_no_tags() {
    // A third answer is scripted so that a third call would be served and seen, not only end the test with a panic.
    for (first, second) in [
        (
            Scripted::Text("<tags>[]".into()),
            Scripted::Text("<tags>[]".into()),
        ),
        (
            Scripted::tags(&["project:admin"]),
            Scripted::tags(&["project:admin", "topic:testing"]),
        ),
    ] {
        let (mem, client) = tagged(
            PROMPT,
            vec![
                first.clone(),
                second.clone(),
                Scripted::tags(&["topic:retry-logic"]),
            ],
        );
        let r = op(&mem).await.unwrap();
        assert_eq!(r["tagged"], "written", "{first:?}");
        assert_eq!(r["tagReason"], "no_tags", "{first:?}");
        assert_eq!(
            client.tag_requests().len(),
            2,
            "{first:?}: exactly two model calls"
        );
        assert_eq!(client.tag_answers_left(), 1, "{first:?}: no third call");
        let item = mem.tag_item().unwrap();
        assert!(item.at.is_some(), "{first:?}: the marker is written");
        assert!(item.auto.is_empty(), "{first:?}");
        assert_eq!(
            item.ver.as_deref(),
            Some(judge::PROMPT_VERSION),
            "{first:?}: the first reply's result is stored"
        );
        let line = tag_line(&mem);
        assert_eq!(line["outcome"], "written");
        assert_eq!(line["reason"], "no_tags");
        assert_eq!(line["attempts"], 2);
        assert_eq!(line["retry"]["result"], "no_tags", "{line}");
        assert_eq!(line["retry"]["keptN"], 0);

        // A duplicate event finds the marker: no further call.
        let again = op(&mem).await.unwrap();
        assert_eq!(again["tagged"], "kept");
        assert_eq!(client.tag_requests().len(), 2);
    }
}

#[tokio::test]
async fn i577_a_valid_first_reply_makes_exactly_one_call() {
    let (mem, client) = tagged(
        PROMPT,
        vec![
            Scripted::tags(&["topic:retry-logic", "project:admin"]),
            Scripted::tags(&["topic:other-thing"]),
        ],
    );
    let r = op(&mem).await.unwrap();
    assert_eq!(r["tagged"], "written");
    assert_eq!(client.tag_requests().len(), 1, "exactly one model call");
    assert_eq!(client.tag_answers_left(), 1);
    let item = mem.tag_item().unwrap();
    assert_eq!(item.auto, strings(&["topic:retry-logic"]));
    assert_eq!(item.ver.as_deref(), Some(judge::PROMPT_VERSION));
    let line = tag_line(&mem);
    assert_eq!(line["attempts"], 1);
    assert!(line.get("retry").is_none(), "no retry member: {line}");
}

#[tokio::test]
async fn i577_a_reply_refused_as_a_whole_then_a_valid_one_stores_the_second() {
    let (mem, client) = tagged(
        PROMPT,
        vec![
            Scripted::Text("I cannot do that.".into()),
            Scripted::tags(&["topic:retry-logic"]),
        ],
    );
    let r = op(&mem).await.unwrap();
    assert_eq!(r["tagged"], "written");
    assert_eq!(r["tagReason"], "-");
    assert_eq!(client.tag_requests().len(), 2);
    let item = mem.tag_item().unwrap();
    assert_eq!(item.auto, strings(&["topic:retry-logic"]));
    assert_eq!(item.ver.as_deref(), Some(judge::RETRY_PROMPT_VERSION));
    let line = tag_line(&mem);
    assert_eq!(line["retry"]["result"], "tags");
    assert!(
        line.get("proposed").is_none(),
        "the first reply never parsed: {line}"
    );

    // Refused twice: nothing is stored, as for one refused reply before the change, and the first reply's reason stands.
    let (mem, client) = tagged(
        PROMPT,
        vec![
            Scripted::Text("I cannot do that.".into()),
            Scripted::Text("Still no.".into()),
        ],
    );
    let r = op(&mem).await.unwrap();
    assert_eq!(r["tagged"], "none");
    assert_eq!(r["tagReason"], "bad_json");
    assert_eq!(client.tag_requests().len(), 2);
    assert!(mem.tag_writes().is_empty());
    let line = tag_line(&mem);
    assert_eq!(line["retry"]["result"], "bad_json");
    assert_eq!(line["retry"]["stopReason"], "stop_sequence");
    assert!(line["retry"].get("proposed").is_none(), "{line}");
}

#[tokio::test]
async fn i577_a_retry_that_times_out_stores_the_first_result() {
    // Each attempt may take 60 ms. The retry hangs: it is the second of the two attempts, so it is not tried again, and the first
    // reply's empty result is stored inside the branch's limit.
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, PROMPT, MODEL);
    let name_budget = NameBudget {
        op: Duration::from_millis(3000),
        attempt: Duration::from_millis(2000),
        backoff_min: Duration::from_millis(1),
        backoff_max: Duration::from_millis(3),
    };
    let tag_budget = TagBudget {
        vocab: Duration::from_millis(150),
        attempt: Duration::from_millis(60),
        attempts: 2,
        backoff_min: Duration::from_millis(1),
        backoff_max: Duration::from_millis(3),
        total: Duration::from_millis(2000),
    };
    let client = mem.enable_tagging_with(
        vec![Scripted::title(NAME)],
        vec![
            Scripted::tags(&["project:admin"]),
            Scripted::Hang,
            Scripted::tags(&["topic:retry-logic"]),
        ],
        name_budget,
        tag_budget,
    );
    let r = op(&mem).await.unwrap();
    assert_eq!(r["named"], "ai", "the name is not touched");
    assert_eq!(r["tagged"], "written");
    assert_eq!(r["tagReason"], "no_tags");
    assert_eq!(
        client.tag_requests().len(),
        2,
        "no third call after the retry's timeout"
    );
    assert_eq!(client.tag_answers_left(), 1);
    let item = mem.tag_item().unwrap();
    assert!(item.at.is_some() && item.auto.is_empty());
    assert_eq!(item.ver.as_deref(), Some(judge::PROMPT_VERSION));
    let line = tag_line(&mem);
    assert_eq!(line["attempts"], 2);
    assert_eq!(line["retry"]["result"], "timeout");
    assert!(
        line["retry"].get("inputTokens").is_none() && line["retry"].get("stopReason").is_none(),
        "no reply, no reply facts: {line}"
    );
}

#[tokio::test]
async fn i577_a_transient_fault_uses_the_second_attempt_and_leaves_no_retry() {
    // The retry counts toward the purpose's two attempts: after a throttle and an empty reply, no third call is made.
    let (mem, client) = tagged(
        PROMPT,
        vec![
            Scripted::throttle(),
            Scripted::tags(&["project:admin"]),
            Scripted::tags(&["topic:retry-logic"]),
        ],
    );
    let r = op(&mem).await.unwrap();
    assert_eq!(r["tagged"], "written");
    assert_eq!(r["tagReason"], "no_tags");
    assert_eq!(client.tag_requests().len(), 2);
    assert_eq!(client.tag_answers_left(), 1);
    let line = tag_line(&mem);
    assert_eq!(line["attempts"], 2);
    assert!(line.get("retry").is_none(), "{line}");
}

#[tokio::test]
async fn i577_no_log_line_holds_a_prompt_word_or_a_tag() {
    let prompt = "Build zebracanary parser module in zebra lang with unit tests and docs";
    let forbidden = [
        "zebracanary",
        "quokkacanary",
        "zebra-lang",
        "zebra lang",
        "unit tests",
        "parser module",
        "project:",
        "topic:",
        "tech:",
        "previous reply",
        "one to three",
        "Tag the run",
        judge::RETRY_REMINDER,
    ];
    let cases: Vec<(&str, Vec<Scripted>, usize)> = vec![
        (
            "retry with tags",
            vec![
                Scripted::tags(&["project:quokkacanary"]),
                Scripted::tags(&["topic:quokkacanary", "tech:zebra-lang"]),
            ],
            2,
        ),
        (
            "retry without tags",
            vec![
                Scripted::tags(&["project:quokkacanary"]),
                Scripted::tags(&["project:zebracanary"]),
            ],
            2,
        ),
        (
            "retry after a refused reply",
            vec![
                Scripted::Text("zebracanary quokkacanary".into()),
                Scripted::tags(&["topic:quokkacanary"]),
            ],
            2,
        ),
        (
            "no retry",
            vec![Scripted::tags(&["topic:quokkacanary", "tech:zebra-lang"])],
            1,
        ),
    ];
    for (label, answers, calls) in cases {
        let (mem, client) = tagged(prompt, answers);
        op(&mem).await.unwrap();
        assert_eq!(client.tag_requests().len(), calls, "{label}");
        let raw = raw_tag_line(&mem);
        for word in forbidden {
            assert!(!raw.contains(word), "{label}: {word} is in the log: {raw}");
        }
        assert!(!has_hex_run(&raw, 16), "{label}: no hash in the log: {raw}");
        // Every log line of the op, the name branch's included.
        for l in mem.name_logs() {
            for word in [
                "zebracanary",
                "quokkacanary",
                "zebra-lang",
                "project:",
                "topic:",
                "tech:",
            ] {
                assert!(!l.contains(word), "{label}: {word} in {l}");
            }
        }
        let line = tag_line(&mem);
        if calls == 2 {
            let retry = line["retry"].as_object().unwrap();
            let mut keys: Vec<&str> = retry.keys().map(String::as_str).collect();
            keys.sort_unstable();
            let words = ["tags", "no_tags", "bad_json"];
            assert!(
                words.contains(&retry["result"].as_str().unwrap()),
                "{label}: {line}"
            );
            assert_eq!(
                keys,
                [
                    "callMs",
                    "inputTokens",
                    "keptN",
                    "outputTokens",
                    "proposed",
                    "rejected",
                    "result",
                    "stopReason"
                ],
                "{label}"
            );
        } else {
            assert!(line.get("retry").is_none(), "{label}: {line}");
        }
    }
}

#[tokio::test]
async fn i577_a_retry_starts_only_with_time_left_for_it_and_the_write() {
    // The retry needs one attempt's time and one second for the write inside the branch's limit; with less, the first reply's result
    // is stored at once and the limit never cuts the write. Each attempt may take 1.5 s here; the reply is immediate.
    for (total, calls, kept) in [(2000, 1, "no_tags"), (4000, 2, "-")] {
        let mem = Mem::default();
        mem.seed(RunTarget::S3Only, PROMPT, MODEL);
        let name_budget = NameBudget {
            op: Duration::from_millis(5000),
            attempt: Duration::from_millis(2000),
            backoff_min: Duration::from_millis(1),
            backoff_max: Duration::from_millis(3),
        };
        let tag_budget = TagBudget {
            vocab: Duration::from_millis(150),
            attempt: Duration::from_millis(1500),
            attempts: 2,
            backoff_min: Duration::from_millis(1),
            backoff_max: Duration::from_millis(3),
            total: Duration::from_millis(total),
        };
        let client = mem.enable_tagging_with(
            vec![Scripted::title(NAME)],
            vec![
                Scripted::tags(&["project:admin"]),
                Scripted::tags(&["topic:retry-logic"]),
            ],
            name_budget,
            tag_budget,
        );
        let r = op(&mem).await.unwrap();
        assert_eq!(r["tagged"], "written", "total {total}");
        assert_eq!(r["tagReason"], kept, "total {total}");
        assert_eq!(client.tag_requests().len(), calls, "total {total}");
        assert!(mem.tag_item().unwrap().at.is_some(), "total {total}");
    }
}

#[tokio::test]
async fn i577_which_ends_of_the_first_call_get_the_retry() {
    // (first answer, calls, reason). A fault of the call (an answer with no message is `UtilityFault::NoText`) gets no retry; a reply
    // that the judge refuses as a whole (another stop reason, an empty text) gets the one retry with the reminder.
    for (first, calls, reason) in [
        (Scripted::recorded("no-output"), 1, "no_text"),
        (Scripted::denied(), 1, "config_error"),
        (Scripted::Text(String::new()), 2, "no_text"),
        (Scripted::stop("refusal", ""), 2, "stop_refusal"),
        (
            Scripted::stop("max_tokens", "<tags>[\"topic:retry-logic\""),
            2,
            "stop_max_tokens",
        ),
    ] {
        let (mem, client) = tagged(PROMPT, vec![first.clone(), Scripted::stop("refusal", "")]);
        let r = op(&mem).await.unwrap();
        assert_eq!(r["tagged"], "none", "{first:?}");
        assert_eq!(r["tagReason"], reason, "{first:?}");
        assert_eq!(client.tag_requests().len(), calls, "{first:?}");
        assert_eq!(
            tag_line(&mem).get("retry").is_some(),
            calls == 2,
            "{first:?}"
        );
    }
}
