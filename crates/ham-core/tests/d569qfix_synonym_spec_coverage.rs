//! Issue 569, review of the coverage: the refusals of a synonym item's `PutSpec` by `expr_rejects`, each with its own cause (the
//! key attributes, the size of the condition, a token DynamoDB cannot parse, a literal, a bare reserved word, an undefined alias, an empty
//! set, the 400 KB limit of an item), and the code of every reason of the synonym judge as the fill's log line counts it.
#![allow(clippy::unwrap_used)]

use ham_core::run_index::owner_pk;
use ham_core::runtag::dynamo::{
    Av, EXPRESSION_MAX_BYTES, ITEM_MAX_BYTES, PutSpec, expr_rejects, synonyms_put,
};
use ham_core::runtag::synonyms::Reason;
use harness_protocol::target::E2E_ACCOUNT;

fn good() -> PutSpec {
    let pk = owner_pk(&format!(
        "arn:aws:sts::{E2E_ACCOUNT}:assumed-role/fixture/person"
    ));
    let phrases: Vec<String> = [
        "logfile reading",
        "error parsing",
        "log analysis",
        "parse errors",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    synonyms_put(
        &pk,
        "topic:log-parsing",
        &phrases,
        "2026-12-18T00:00:00Z",
        "us.anthropic.claude-haiku-5-5",
        "ts-1",
    )
}

fn refused(spec: &PutSpec) -> String {
    expr_rejects(spec).unwrap_or_else(|| panic!("the put passed: {spec:?}"))
}

#[test]
fn d569qfix_a_synonym_put_without_its_key_attributes_is_refused() {
    assert_eq!(expr_rejects(&good()), None);
    for key in ["PK", "SK"] {
        let mut no_key = good();
        no_key.item.remove(key);
        assert_eq!(
            refused(&no_key),
            format!("the key attribute {key} must be a non-empty string")
        );
        let mut empty = good();
        empty.item.insert(key.into(), Av::S(String::new()));
        assert!(refused(&empty).contains(key));
        let mut list = good();
        list.item.insert(key.into(), Av::L(vec!["x".into()]));
        assert!(refused(&list).contains(key));
    }
}

#[test]
fn d569qfix_a_synonym_put_whose_condition_dynamodb_refuses_is_refused() {
    let mut long = good();
    long.condition = format!(
        "attribute_not_exists(#sk){}",
        " ".repeat(EXPRESSION_MAX_BYTES)
    );
    assert!(
        refused(&long).contains("condition expression"),
        "{}",
        refused(&long)
    );

    let mut lone = good();
    lone.condition = "attribute_not_exists(#)".into();
    assert!(refused(&lone).contains("a lone #"), "{}", refused(&lone));

    let mut odd = good();
    odd.condition = "attribute_not_exists(#sk) ?".into();
    assert!(
        refused(&odd).contains("unexpected character"),
        "{}",
        refused(&odd)
    );

    let mut literal = good();
    literal.condition = "size(#sk) > 3".into();
    assert!(
        refused(&literal).contains("a literal (3)"),
        "{}",
        refused(&literal)
    );

    let mut reserved = good();
    reserved.condition = "attribute_not_exists(name)".into();
    assert!(
        refused(&reserved).contains("reserved keyword"),
        "{}",
        refused(&reserved)
    );

    let mut undefined = good();
    undefined.condition = "attribute_not_exists(#pk)".into();
    assert!(expr_rejects(&undefined).is_some());
}

#[test]
fn d569qfix_a_synonym_put_with_a_bad_value_or_over_the_item_limit_is_refused() {
    let mut empty_set = good();
    empty_set.item.insert("tags".into(), Av::Ss(vec![]));
    assert!(
        refused(&empty_set).contains("empty set"),
        "{}",
        refused(&empty_set)
    );

    let mut twice = good();
    twice
        .values
        .insert(":v".into(), Av::Ss(vec!["a".into(), "a".into()]));
    assert!(expr_rejects(&twice).is_some());

    let mut big = good();
    big.item
        .insert("syn".into(), Av::L(vec!["x".repeat(ITEM_MAX_BYTES)]));
    assert!(refused(&big).contains("400 KB"), "{}", refused(&big));
    // A number counts too: the item stays small and passes.
    let mut number = good();
    number.item.insert("n".into(), Av::N(1));
    assert_eq!(expr_rejects(&number), None);
}

#[test]
fn d569qfix_every_reason_of_the_synonym_judge_has_its_own_code() {
    let all = [
        (Reason::StopMaxTokens, "stop_max_tokens"),
        (Reason::StopRefusal, "stop_refusal"),
        (Reason::StopContentFiltered, "stop_content_filtered"),
        (Reason::StopEndTurn, "stop_end_turn"),
        (Reason::StopOther, "stop_other"),
        (Reason::RawShape, "raw_shape"),
        (Reason::ControlChars, "control_chars"),
        (Reason::InvisibleChars, "invisible_chars"),
        (Reason::CredentialShape, "credential_shape"),
        (Reason::NoText, "no_text"),
        (Reason::BadJson, "bad_json"),
        (Reason::TooMany, "too_many"),
        (Reason::UnknownId, "unknown_id"),
        (Reason::Empty, "empty"),
        (Reason::TooLong, "too_long"),
        (Reason::BadChar, "bad_char"),
        (Reason::BadSpace, "bad_space"),
        (Reason::SameAsTag, "same_as_tag"),
        (Reason::Repeat, "repeat"),
    ];
    for (reason, code) in all {
        assert_eq!(reason.as_str(), code);
        assert!(code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
    }
    let codes: std::collections::HashSet<&str> = all.iter().map(|(r, _)| r.as_str()).collect();
    assert_eq!(codes.len(), all.len(), "each code once");
}
