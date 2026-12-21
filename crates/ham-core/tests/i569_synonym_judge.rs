//! Issue 569: the synonym call's judge. The model's reply is untrusted text: the whole reply is checked first (stop reason, size, control,
//! invisible or credential-shaped text; refused as a whole, nothing kept), then each asked tag keeps up to four valid synonyms. A tag is
//! stored only with exactly four distinct valid synonyms (`Judged::complete`), so a short answer never seals it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::runname_common;

use ham_core::runtag::MAX_EFFECTIVE;
use ham_core::runtag::synonyms::{
    MAX_TOKENS, PER_TAG, PROMPT_VERSION, Reason, STOP, judge_reply, request, system_text, user_text,
};
use ham_core::tagexplore::MAX_TAG_LEN;
use ham_core::utility::{UtilityPurpose, bedrock_rejects};
use serde_json::{Value, json};

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn tags() -> Vec<String> {
    s(&["topic:log-parsing", "tech:rust"])
}

/// A reply as the model writes it: the element, which the stop sequence closes (the service leaves the stop sequence out).
fn reply(body: &Value) -> String {
    format!("<synonyms>\n{body}\n")
}

const LOG4: [&str; 4] = [
    "logfile reading",
    "error parsing",
    "log analysis",
    "parse errors",
];
const RUST4: [&str; 4] = [
    "systems language",
    "cargo crate",
    "borrow checker",
    "rustlang",
];

#[test]
fn i569_the_request_is_one_converse_body_with_the_tags_as_data() {
    let body = request(&json!({"thinking": {"type": "disabled"}}), &tags());
    assert_eq!(bedrock_rejects(&body), None);
    assert_eq!(body["system"][0]["text"], system_text());
    assert_eq!(body["inferenceConfig"]["maxTokens"], MAX_TOKENS);
    assert_eq!(body["inferenceConfig"]["stopSequences"], json!([STOP]));
    assert_eq!(STOP, "</synonyms>");
    assert_eq!(PROMPT_VERSION, "ts-1");
    for field in ["temperature", "topP", "top_k"] {
        assert!(body["inferenceConfig"].get(field).is_none(), "{field}");
    }
    assert_eq!(
        body["additionalModelRequestFields"],
        json!({"thinking": {"type": "disabled"}})
    );
    let user = body["messages"][0]["content"][0]["text"].as_str().unwrap();
    assert_eq!(user, user_text(&tags()));
    // The tags travel under request-local ids, as JSON data.
    assert!(user.contains("\"t1\":\"topic:log-parsing\""), "{user}");
    assert!(user.contains("\"t2\":\"tech:rust\""), "{user}");
    // MAX_TOKENS is derived from the most tags one call can carry.
    assert_eq!(PER_TAG, 4);
    assert!(MAX_TOKENS as usize >= PER_TAG * MAX_EFFECTIVE * 8);
    let p = UtilityPurpose::from_word("tag-synonyms").unwrap();
    assert_eq!(p.max_output_tokens(), MAX_TOKENS);
    // The worst user turn (the most tags, each as long as the explorer counts) fits the purpose's input cap.
    let worst: Vec<String> = (0..MAX_EFFECTIVE)
        .map(|i| format!("topic:{}{i:02}", "a".repeat(MAX_TAG_LEN - 8)))
        .collect();
    assert!(user_text(&worst).chars().count() <= p.max_input_chars());
}

#[test]
fn i569_four_valid_synonyms_per_tag_are_kept() {
    let text = reply(&json!({"t1": LOG4, "t2": RUST4}));
    let judged = judge_reply("stop_sequence", &text, &tags());
    assert_eq!(
        judged.complete(),
        vec![
            ("topic:log-parsing".to_string(), s(&LOG4)),
            ("tech:rust".to_string(), s(&RUST4)),
        ]
    );
    assert!(judged.rejects.is_empty(), "{:?}", judged.rejects);
}

#[test]
fn i569_a_short_answer_never_seals_a_tag() {
    // Three synonyms: the tag is not complete, so nothing is stored for it.
    let text =
        reply(&json!({"t1": ["logfile reading", "error parsing", "log analysis"], "t2": RUST4}));
    let judged = judge_reply("stop_sequence", &text, &tags());
    assert_eq!(
        judged.complete(),
        vec![("tech:rust".to_string(), s(&RUST4))]
    );
}

#[test]
fn i569_an_unknown_id_is_ignored() {
    let text = reply(&json!({"t1": LOG4, "t9": RUST4, "tech:rust": RUST4}));
    let judged = judge_reply("stop_sequence", &text, &tags());
    assert_eq!(
        judged.complete(),
        vec![("topic:log-parsing".to_string(), s(&LOG4))]
    );
    assert!(judged.rejects.contains(&Reason::UnknownId), "{judged:?}");
}

#[test]
fn i569_a_repeat_counts_once() {
    let text = reply(
        &json!({"t1": ["logfile reading", "logfile reading", "log analysis", "parse errors"]}),
    );
    let judged = judge_reply("stop_sequence", &text, &tags());
    assert!(judged.complete().is_empty(), "{judged:?}");
    assert!(judged.rejects.contains(&Reason::Repeat), "{judged:?}");
}

#[test]
fn i569_a_synonym_equal_to_the_tag_or_its_value_is_refused() {
    for same in ["topic:log-parsing", "log-parsing", "log parsing"] {
        let text = reply(&json!({"t1": [same, "error parsing", "log analysis", "parse errors"]}));
        let judged = judge_reply("stop_sequence", &text, &tags());
        assert!(judged.complete().is_empty(), "{same}: {judged:?}");
        assert!(
            judged.rejects.contains(&Reason::SameAsTag),
            "{same}: {judged:?}"
        );
    }
}

#[test]
fn i569_more_than_four_keeps_the_first_four_valid() {
    let text = reply(
        &json!({"t1": ["Bad One", "logfile reading", "error parsing", "log analysis", "parse errors", "log reading"]}),
    );
    let judged = judge_reply("stop_sequence", &text, &tags());
    assert_eq!(
        judged.complete(),
        vec![("topic:log-parsing".to_string(), s(&LOG4))]
    );
}

#[test]
fn i569_a_reply_refused_as_a_whole_keeps_nothing() {
    let good = json!({"t1": LOG4, "t2": RUST4});
    let key_id = runname_common::aws_key_id();
    let cases: Vec<(&str, String, Reason)> = vec![
        ("max_tokens", reply(&good), Reason::StopMaxTokens),
        ("end_turn", reply(&good), Reason::StopEndTurn),
        ("refusal", reply(&good), Reason::StopRefusal),
        (
            "stop_sequence",
            format!("{}\u{1b}[2J", reply(&good)),
            Reason::ControlChars,
        ),
        (
            "stop_sequence",
            format!("{}\u{200b}", reply(&good)),
            Reason::InvisibleChars,
        ),
        (
            "stop_sequence",
            format!("{} {key_id}", reply(&good)),
            Reason::CredentialShape,
        ),
        (
            "stop_sequence",
            format!("{}{}", reply(&good), " ".repeat(64 * 1024)),
            Reason::RawShape,
        ),
        (
            "stop_sequence",
            "no element here".to_string(),
            Reason::BadJson,
        ),
        (
            "stop_sequence",
            "<synonyms>[1, 2]".to_string(),
            Reason::BadJson,
        ),
        (
            "stop_sequence",
            reply(&json!({"t1": ["a", 3, "b", "c"]})),
            Reason::BadJson,
        ),
        ("stop_sequence", "   ".to_string(), Reason::NoText),
    ];
    for (stop, text, want) in cases {
        let judged = judge_reply(stop, &text, &tags());
        assert!(judged.complete().is_empty(), "{want:?}: {judged:?}");
        assert!(judged.synonyms.is_empty(), "{want:?}: {judged:?}");
        assert_eq!(judged.rejects, vec![want], "{stop}");
    }
}

#[test]
fn i569_a_synonym_out_of_shape_is_refused() {
    let long = "a".repeat(MAX_TAG_LEN + 1);
    for (bad, want) in [
        ("Log Analysis", Reason::BadChar),
        ("log  analysis", Reason::BadSpace),
        (" log analysis", Reason::BadSpace),
        ("log analysis ", Reason::BadSpace),
        ("log_analysis", Reason::BadChar),
        ("log:analysis", Reason::BadChar),
        ("", Reason::Empty),
        (long.as_str(), Reason::TooLong),
    ] {
        let text = reply(&json!({"t1": [bad, "error parsing", "log analysis", "parse errors"]}));
        let judged = judge_reply("stop_sequence", &text, &tags());
        assert!(judged.complete().is_empty(), "{bad:?}: {judged:?}");
        assert!(judged.rejects.contains(&want), "{bad:?}: {judged:?}");
    }
    // A credential shape inside one synonym refuses the whole reply: the raw text is checked first.
    let token = runname_common::github_token();
    let text = reply(
        &json!({"t1": [token, "error parsing", "log analysis", "parse errors"], "t2": RUST4}),
    );
    let judged = judge_reply("stop_sequence", &text, &tags());
    assert!(judged.complete().is_empty(), "{judged:?}");
    assert_eq!(judged.rejects, vec![Reason::CredentialShape]);
}
