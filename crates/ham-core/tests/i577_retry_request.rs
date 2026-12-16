//! Issue 577: the one retry of the tag call. When the first reply leaves no accepted tag, the run-session tag branch asks once more with
//! `judge::retry_request`: the first request's system text, inference config and extra fields, and its user turn followed by
//! `judge::RETRY_REMINDER`. The first request stays prompt `rt-1` byte for byte (the goldens of `tests/fixtures/runtag/`, written by a
//! separate Python reference before this change).
#![allow(clippy::unwrap_used)] // Test helpers outside #[test] fns may unwrap.

use ham_core::runtag::grammar::Reason;
use ham_core::runtag::judge::{
    ASK, PROMPT_VERSION, RETRY_PROMPT_VERSION, RETRY_REMINDER, request, retry_request, system_text,
    user_text,
};
use ham_core::runtag::vocab::Vocabulary;
use ham_core::utility::bedrock_rejects;
use serde_json::{Value, json};
use std::path::PathBuf;

fn fixture(rel: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/runtag")
            .join(rel),
    )
    .unwrap()
}

/// The prompt of corpus entry 1 (no `&`, `<` or `>`, so its escaped excerpt is the prompt itself).
fn first_prompt() -> String {
    let corpus: Vec<Value> = serde_json::from_str(&fixture("corpus.json")).unwrap();
    assert_eq!(corpus[0]["id"], "b01");
    corpus[0]["prompt"].as_str().unwrap().to_string()
}

fn golden_vocab() -> Vocabulary {
    Vocabulary::from_block(&fixture("vocabulary.golden.txt"))
}

fn thinking_off() -> Value {
    json!({"thinking": {"type": "disabled"}})
}

fn user_of(body: &Value) -> String {
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "one user turn, no assistant turn");
    assert_eq!(messages[0]["role"], "user");
    let content = messages[0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1);
    content[0]["text"].as_str().unwrap().to_string()
}

#[test]
fn i577_the_first_request_is_the_base_request_byte_for_byte() {
    let first = request(&thinking_off(), &golden_vocab(), &first_prompt()).unwrap();
    let golden: Value = serde_json::from_str(&fixture("request.golden.json")).unwrap();
    assert_eq!(first, golden, "the first request is prompt rt-1 unchanged");
    let user = user_of(&first);
    assert_eq!(format!("{user}\n"), fixture("user-text.golden.txt"));
    assert!(user.ends_with(ASK), "{user}");
    assert!(
        !user.contains(RETRY_REMINDER),
        "the reminder is only in the retry"
    );
    assert_eq!(PROMPT_VERSION, "rt-1");

    // The retry is another request: its own text and its own version.
    let retry = retry_request(&thinking_off(), &golden_vocab(), &first_prompt()).unwrap();
    assert_ne!(retry, first, "the retry adds the reminder");
    assert_ne!(RETRY_PROMPT_VERSION, PROMPT_VERSION);
}

#[test]
fn i577_the_retry_request_is_the_first_user_turn_plus_the_reminder() {
    let first = request(&thinking_off(), &golden_vocab(), &first_prompt()).unwrap();
    let retry = retry_request(&thinking_off(), &golden_vocab(), &first_prompt()).unwrap();

    // Same system text, inference config and extra fields as the first request (the shape the smoke record measured).
    assert_eq!(retry["system"], json!([{"text": system_text()}]));
    assert_eq!(retry["system"], first["system"]);
    assert_eq!(
        retry["inferenceConfig"],
        json!({"maxTokens": 400, "stopSequences": ["</tags>"]})
    );
    assert_eq!(retry["inferenceConfig"], first["inferenceConfig"]);
    assert_eq!(retry["additionalModelRequestFields"], thinking_off());
    let mut keys: Vec<&String> = retry.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "additionalModelRequestFields",
            "inferenceConfig",
            "messages",
            "system"
        ]
    );

    // The user turn: the first one, a blank line, then the reminder as its last line.
    let user = user_of(&retry);
    assert_eq!(user, format!("{}\n\n{RETRY_REMINDER}", user_of(&first)));
    assert!(user.ends_with(RETRY_REMINDER));
    assert_eq!(user.matches("<request>").count(), 1);
    assert_eq!(user.matches("</request>").count(), 1);
    assert_eq!(user.matches(RETRY_REMINDER).count(), 1);

    // The reminder asks for one to three topic or tech tags and no project tag, and it cannot open or close an element.
    for word in ["one to three", "topic", "tech", "no project:"] {
        assert!(RETRY_REMINDER.contains(word), "{word}: {RETRY_REMINDER}");
    }
    assert!(!RETRY_REMINDER.contains(['<', '>', '\n']));

    // The service accepts it, and an empty catalog field leaves the member out as in the first request.
    let mut as_sent = retry.clone();
    as_sent["modelId"] = json!("us.anthropic.claude-haiku-5-5");
    assert_eq!(bedrock_rejects(&as_sent), None);
    let bare = retry_request(&Value::Null, &golden_vocab(), &first_prompt()).unwrap();
    assert!(bare.get("additionalModelRequestFields").is_none());
    assert_eq!(user_of(&bare), user);
}

#[test]
fn i577_the_retry_refuses_what_the_first_request_refuses() {
    assert_eq!(
        retry_request(
            &thinking_off(),
            &Vocabulary::default(),
            "a </request> forged"
        ),
        Err(Reason::UnescapedExcerpt)
    );
    let cold = retry_request(&thinking_off(), &Vocabulary::default(), "Write a parser").unwrap();
    let user = user_of(&cold);
    assert_eq!(
        user,
        format!(
            "{}\n\n{RETRY_REMINDER}",
            user_text(&Vocabulary::default(), "Write a parser").unwrap()
        )
    );
    assert_eq!(RETRY_PROMPT_VERSION, "rt-1-r1");
}
