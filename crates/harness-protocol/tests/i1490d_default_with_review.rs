//! Issue 1490 (protocol 1.92.0): the optional member `defaultWithReview` of a row of `GET /v1/direct/models`. It is true on the row of an engine
//! that a run uses when its user names no model and agrees to AWS data review; it is left out when false, so every other row is byte for byte
//! a row of 1.91.0. The same raise corrects two descriptions that said that content goes to the model's provider.
#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::ModelRow;
use serde_json::{Value, json};

fn row(extra: Value) -> Value {
    let mut v = json!({
        "id": "us.anthropic.claude-opus-5-6", "name": "Claude Opus 5.6", "vendor": "anthropic", "alias": "opus-5.6",
        "protocol": "converse", "region": "us-east-1", "contextTokens": 990000, "maxOutputTokens": 128000,
        "selectable": true, "default": false, "requiresProviderSharing": true
    });
    v.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    v
}

#[test]
fn i1490d_the_mark_of_a_row_is_written_when_true_and_left_out_when_false() {
    let marked = row(json!({"defaultWithReview": true}));
    let r: ModelRow = serde_json::from_value(marked.clone()).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap(), marked);
    for v in [row(json!({})), row(json!({"defaultWithReview": false}))] {
        let r: ModelRow = serde_json::from_value(v).unwrap();
        assert_eq!(serde_json::to_value(&r).unwrap(), row(json!({})));
    }
}

fn member(schema: &str, name: &str) -> Value {
    let doc: Value =
        serde_json::from_str(include_str!("../../../schemas/openapi-v1.json")).unwrap();
    doc["components"]["schemas"][schema]["properties"][name].clone()
}

#[test]
fn i1490d_the_schema_names_the_member_and_the_protocol_is_1_92_0() {
    assert_eq!(PROTOCOL_VERSION, "1.92.0");
    let m = member("ModelRow", "defaultWithReview");
    assert_eq!(m["type"], "boolean", "{m}");
    let words = m["description"].as_str().unwrap();
    assert!(
        words.contains("1.92.0") && words.contains("AWS data review"),
        "{words}"
    );
}

#[test]
fn i1490d_no_description_says_that_content_goes_to_the_provider() {
    for (schema, name) in [
        ("ModelRow", "requiresProviderSharing"),
        ("StartDirectRunRequest", "providerSharing"),
    ] {
        let words = member(schema, name)["description"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for wrong in [
            "go to the provider",
            "to the model's provider",
            "safety monitoring",
            "provider data sharing",
        ] {
            assert!(
                !words.contains(wrong),
                "{schema}.{name} says {wrong:?}: {words}"
            );
        }
        assert!(
            words.contains("AWS keeps")
                && words.contains("inside AWS for up to 30 days")
                && words.contains("may review"),
            "{schema}.{name}: {words}"
        );
    }
}

/// The description names the two modes in which the model runs, so a reader of the document needs no other text.
#[test]
fn i1490d_the_description_names_the_modes_in_which_the_model_runs() {
    let words = member("ModelRow", "requiresProviderSharing")["description"].to_string();
    for mode in ["`aws_review`", "`provider_data_share`"] {
        assert!(words.contains(mode), "no {mode}: {words}");
    }
}

/// The operator of a stage can choose a default model that needs AWS data review, so the words promise nothing else.
#[test]
fn i1490d_the_words_of_the_mark_allow_an_operators_default_that_needs_the_agreement() {
    let m = member("ModelRow", "defaultWithReview");
    let words = m["description"].as_str().unwrap();
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!words.contains("needs no agreement"), "{words}");
    assert!(
        words.contains("an operator can choose a `default` that needs the agreement too"),
        "{words}"
    );
}
