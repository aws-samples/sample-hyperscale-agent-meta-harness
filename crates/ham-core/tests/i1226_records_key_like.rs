//! The lifecycle contract (`lifecycle/pack/AGENTS.md`, which the client copies as `assets/lifecycle-rules.md`) and the default rules
//! (`assets/default-rules.md`) each hold one sentence that the engine never pastes such a value into its `.ham/` records and describes it
//! instead.
#![allow(clippy::unwrap_used)]

use ham_core::rules::DEFAULT_RULES;
use std::path::PathBuf;

/// The sentence of each text that names `.ham`, a key-like value, the ban on pasting it and the description in its place.
fn key_like_sentences(text: &str) -> Vec<String> {
    // Sentences end at a period followed by a space or the end; `.ham` holds a period that ends nothing.
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.split_inclusive(". ")
        .filter(|s| {
            let lower = s.to_lowercase();
            lower.contains(".ham")
                && lower.contains("key-like value")
                && lower.contains("never paste")
                && lower.contains("describe")
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn i1226_the_contract_and_the_default_rules_say_never_to_paste_a_key_like_value_into_ham_records() {
    let contract = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lifecycle/pack/AGENTS.md"),
    )
    .unwrap();
    for (name, text) in [
        ("lifecycle/pack/AGENTS.md", contract.as_str()),
        ("assets/default-rules.md", DEFAULT_RULES),
    ] {
        let found = key_like_sentences(text);
        assert_eq!(
            found.len(),
            1,
            "{name} holds one sentence that says never to paste a key-like value into .ham records and to describe it: {found:?}"
        );
        assert!(
            found[0].contains("hash") && found[0].contains("model id"),
            "{name} names the two kinds of value that refused a delivery: {}",
            found[0]
        );
    }
}
