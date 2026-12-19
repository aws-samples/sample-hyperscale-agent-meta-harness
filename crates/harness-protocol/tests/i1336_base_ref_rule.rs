//! Issue 1336 (protocol 1.90.0): `--check` calls a missing base branch admissible. The start check gains the rule `base-ref`: the `cc:`
//! target's `baseRef` does not exist and no `--after` run creates it. `StartCheckRule` has no catch-all value, so an older `ham` cannot read
//! the new one: a client that knows it sends the query word `CHECK_BASE_QUERY` (`baseRef=1`) on `POST /v1/direct/runs/check`, and a check
//! without it that would get a `base-ref` reason is answered 409 `CHECK_BASE_NEEDS_UPDATE_CODE` with one sentence that names `ham update`.
//! The answer of a 1.89.0 check reads and writes back unchanged.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{
    CHECK_BASE_NEEDS_UPDATE, CHECK_BASE_NEEDS_UPDATE_CODE, CHECK_BASE_QUERY,
    CHECK_BASE_QUERY_VALUE, StartCheckResponse, StartCheckRule,
};
use serde_json::{Value, json};

#[test]
fn i1336_the_rule_base_ref_has_the_wire_form_base_ref() {
    assert_eq!(
        serde_json::to_value(StartCheckRule::BaseRef).unwrap(),
        json!("base-ref")
    );
    let back: StartCheckRule = serde_json::from_value(json!("base-ref")).unwrap();
    assert_eq!(back, StartCheckRule::BaseRef);
}

#[test]
fn i1336_the_query_word_and_the_409_of_an_older_client() {
    assert_eq!(CHECK_BASE_QUERY, "baseRef");
    assert_eq!(CHECK_BASE_QUERY_VALUE, "1");
    assert_eq!(CHECK_BASE_NEEDS_UPDATE_CODE, "base-ref-needs-update");
    assert!(
        CHECK_BASE_NEEDS_UPDATE.contains("ham update"),
        "{CHECK_BASE_NEEDS_UPDATE}"
    );
    assert!(
        !CHECK_BASE_NEEDS_UPDATE.contains(". "),
        "one sentence: {CHECK_BASE_NEEDS_UPDATE}"
    );
}

#[test]
fn i1336_a_check_answer_of_1_89_0_reads_and_writes_back_byte_for_byte() {
    // A literal answer of the 1.89.0 check: an allowlist reason and a rule reason, no member of 1.90.0.
    let body = r#"{"target":{"mode":"repo","repo":"cc:my-app"},"admissible":false,"reasons":[{"rule":"repo-names","message":"refused: cc:my-app is outside the hamh-e2e- prefix"},{"rule":"allowlist","message":"refused: cc:my-app is not on the allowlist of this stage"}]}"#;
    let answer: StartCheckResponse = serde_json::from_str(body).unwrap();
    assert_eq!(serde_json::to_string(&answer).unwrap(), body);
}

#[test]
fn i1336_the_contract_files_name_the_rule_and_the_query_word() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let v1 = &docs["openapi-v1.json"];
    let rule = v1["components"]["schemas"]["StartCheckRule"].to_string();
    assert!(rule.contains("\"base-ref\""), "{rule}");
    let params = v1["paths"]["/v1/direct/runs/check"]["post"]["parameters"].to_string();
    assert!(params.contains("\"baseRef\""), "{params}");
}
