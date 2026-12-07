//! Issue 1168 review, finding 1: a stage name is never the first word of a name that is no stage's.
//! The cases are one table, `scripts/tests/fixtures/stage-name-cases.json`, which every copy of the rule is tested with.
#![allow(clippy::unwrap_used)]

use harness_protocol::accounts::{
    RESERVED_STAGE_WORDS, is_deployable_stage_name, stage_name_refusal,
};

fn cases() -> serde_json::Value {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/tests/fixtures/stage-name-cases.json");
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap()
}

fn words(v: &serde_json::Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_list_of_the_crate_is_the_case_table() {
    assert_eq!(RESERVED_STAGE_WORDS.to_vec(), words(&cases(), "reserved"));
}

#[test]
fn each_reserved_word_is_refused_with_the_message_that_names_it_and_qa2_is_accepted() {
    let c = cases();
    let template = c["message"].as_str().unwrap();
    for w in words(&c, "reserved") {
        assert!(!is_deployable_stage_name(&w), "{w}");
        assert_eq!(
            stage_name_refusal(&w),
            Some(template.replace("{word}", &w)),
            "{w}"
        );
    }
    for w in words(&c, "accept") {
        assert!(is_deployable_stage_name(&w), "{w}");
        assert_eq!(stage_name_refusal(&w), None, "{w}");
    }
    for w in words(&c, "malformed")
        .into_iter()
        .chain(words(&c, "earlier"))
    {
        assert!(!is_deployable_stage_name(&w), "{w}");
    }
}
