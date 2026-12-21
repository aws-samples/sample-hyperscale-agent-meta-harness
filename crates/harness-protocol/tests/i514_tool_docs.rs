//! Issue 514: the texts of this crate that describe the tool table say what the table holds. No sentence of this crate's tool-layer bullet or
//! of the module text of `src/tools.rs` that says a tool "joins" later names a tool that is already in the table. When the bullet states the
//! size of the tool block (`<n> bytes today`), n is the size `tools_list_result()` gives. They read facts (the names of the table, one number),
//! never the wording.
#![allow(clippy::unwrap_used)]

use harness_protocol::tools::{TOOLS, tools_list_result};
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The bullet of `AGENTS.md` that describes the module `tools`.
fn tool_layer_bullet() -> String {
    read("AGENTS.md")
        .lines()
        .find(|l| l.starts_with("- Direct run tool layer, wire B"))
        .expect("AGENTS.md has the tool-layer bullet")
        .to_string()
}

/// The names in backticks of `text`.
fn ticked(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// The sentences of `text` that say something joins later (`join with`, `joins with`).
fn join_sentences(text: &str) -> Vec<String> {
    text.split(". ")
        .filter(|s| s.contains("join with") || s.contains("joins with"))
        .map(str::to_string)
        .collect()
}

#[test]
fn i514_a_size_the_tool_layer_bullet_states_is_the_size_of_the_tool_block() {
    let bullet = tool_layer_bullet();
    let real = serde_json::to_string(&tools_list_result()).unwrap().len();
    for (at, _) in bullet.match_indices(" bytes today") {
        let digits: String = bullet[..at]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || *c == ',')
            .filter(char::is_ascii_digit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let stated: usize = digits
            .parse()
            .unwrap_or_else(|_| panic!("no number before `bytes today`: {bullet}"));
        assert_eq!(
            stated, real,
            "AGENTS.md states {stated} bytes; the tool block is {real}"
        );
    }
}

#[test]
fn i514_no_sentence_says_that_a_tool_of_the_table_joins_later() {
    let module_text: String = read("src/tools.rs")
        .lines()
        .filter_map(|l| l.strip_prefix("//!"))
        .collect::<Vec<_>>()
        .join(" ");
    for (place, text) in [
        ("AGENTS.md", tool_layer_bullet()),
        ("src/tools.rs", module_text),
    ] {
        for sentence in join_sentences(&text) {
            for name in ticked(&sentence) {
                assert!(
                    TOOLS.iter().all(|t| t.name.as_str() != name),
                    "{place}: `{name}` is in the table, yet a sentence says it joins later: {sentence}"
                );
            }
        }
    }
}
