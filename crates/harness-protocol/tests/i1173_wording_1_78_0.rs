//! Issue 1173 (protocol 1.78.0, wording only): the description of `StartDirectRunRequest.prIntoBase` said that a request without the
//! member is byte for byte a request from before 1.75.0. That held in 1.75.0 alone: from 1.76.0 on such a request can still hold
//! `keepUploads`. The description now names the version its claim is about, in the generated `schemas/openapi-v1.json` and in its
//! snapshot. No member, type or rule of the wire changed; both OpenAPI documents change their `info.version`.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use serde_json::Value;
use std::path::PathBuf;

/// The sentence the description said before: a claim about every later version too.
const OLD: &str = "so a request without it is byte for byte a request from before 1.75.0. A stage";
/// The two halves of the claim as it reads now: the version it holds for, and why it does not hold after it.
const IN_1_75_0: &str = "In protocol 1.75.0 a request without it is therefore byte for byte a request from before 1.75.0;";
const FROM_1_76_0: &str = "from 1.76.0 on such a request can still hold `keepUploads`.";

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

/// A text with its line breaks (also the escaped ones of a JSON file) and runs of blanks folded to one blank, as a person reads it.
fn folded(text: &str) -> String {
    text.replace("\\n", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn repo_file(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn i1173_the_protocol_is_1_83_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.83.0");
    let d = docs();
    assert_eq!(d["openapi-v1.json"]["info"]["version"], "1.83.0");
    assert_eq!(d["openapi-internal.json"]["info"]["version"], "1.83.0");
}

#[test]
fn i1173_the_pr_into_base_note_names_the_version_of_its_byte_for_byte_claim() {
    let d = docs();
    let text = folded(
        d["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"]["properties"]["prIntoBase"]["description"]
            .as_str()
            .unwrap(),
    );
    assert!(!text.contains(OLD), "{text}");
    assert!(text.contains(IN_1_75_0), "{text}");
    assert!(text.contains(FROM_1_76_0), "{text}");
}

#[test]
fn i1173_both_generated_copies_of_the_note_carry_the_same_wording() {
    for rel in [
        "../../schemas/openapi-v1.json",
        "tests/snapshots/all__schemas__openapi-v1.snap",
    ] {
        let text = folded(&repo_file(rel));
        assert!(!text.contains(OLD), "{rel}");
        assert!(text.contains(IN_1_75_0), "{rel}");
        assert!(text.contains(FROM_1_76_0), "{rel}");
    }
}
