//! Issue 892: the table of a list with rows of more than one engine (the list a stage serves, `ham models --server`) says which engine each
//! row belongs to, and the `*` of the next run stands on the row of the run's engine only. A list of one engine (`ham models`) prints as before.
#![allow(clippy::unwrap_used)]

use ham_core::models::{ModelSource, builtin, builtin_catalog, render_models_with};
use harness_protocol::common::Engine;

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

/// The rows of the table: the lines between the header and the first blank line.
fn rows(text: &str) -> Vec<&str> {
    text.lines().skip(1).take_while(|l| !l.is_empty()).collect()
}

#[test]
fn i892_each_row_of_a_list_of_two_engines_names_its_engine() {
    let list = builtin_catalog().list();
    let text = render_models_with(&list, None, harness_protocol::common::Engine::DEFAULT, &[]);
    let header = text.lines().next().unwrap();
    assert!(
        header.contains("engine"),
        "the header names the column: {header}"
    );
    let rows = rows(&text);
    assert_eq!(rows.len(), list.models.len(), "{text}");
    for (line, row) in rows.iter().zip(&list.models) {
        let engine = Engine::or_default(row.engine);
        assert!(
            line[2..].starts_with(engine.display_name()),
            "the row of {} on {} names its engine first: {line}",
            row.id,
            engine.as_str()
        );
    }
}

/// The next run of `render_models_with` is on the default engine: of the two rows of the model, only the default engine's carries the mark. The
/// mark on the row of another engine is pinned through the command (`crates/ham/tests/i892_server_engines.rs`).
#[test]
fn i892_the_next_run_mark_stands_on_the_row_of_the_runs_engine_only() {
    let list = builtin_catalog().list();
    let text = render_models_with(
        &list,
        Some((SONNET, ModelSource::BuiltIn)),
        harness_protocol::common::Engine::DEFAULT,
        &[],
    );
    let marked: Vec<&str> = rows(&text)
        .into_iter()
        .filter(|l| l.starts_with('*'))
        .collect();
    assert_eq!(marked.len(), 1, "one row is marked:\n{text}");
    assert!(
        marked[0][2..].starts_with(Engine::DEFAULT.display_name()) && marked[0].contains(SONNET),
        "the mark is on the default engine's row: {}",
        marked[0]
    );
    assert_eq!(text.matches("next run (").count(), 1, "{text}");
}

#[test]
fn i892_the_notes_of_a_list_of_two_engines_name_the_engine() {
    let list = builtin_catalog().list();
    let text = render_models_with(&list, None, harness_protocol::common::Engine::DEFAULT, &[]);
    let notes: Vec<&str> = text
        .split("\nNotes:\n")
        .nth(1)
        .unwrap()
        .lines()
        .take_while(|l| !l.is_empty())
        .collect();
    let noted: Vec<_> = list.models.iter().filter(|m| m.note.is_some()).collect();
    assert_eq!(notes.len(), noted.len(), "{text}");
    for (line, row) in notes.iter().zip(noted) {
        let engine = Engine::or_default(row.engine);
        assert!(
            line[2..].starts_with(engine.display_name()),
            "the note of {} names {}: {line}",
            row.id,
            engine.display_name()
        );
    }
}

#[test]
fn i892_a_list_of_one_engine_prints_as_before() {
    let text = render_models_with(
        &builtin().list(),
        Some((SONNET, ModelSource::BuiltIn)),
        harness_protocol::common::Engine::DEFAULT,
        &[],
    );
    assert_eq!(
        text.lines().next().unwrap(),
        "  alias    model id                            name                context  notes"
    );
    assert!(!text.contains("engine"), "{text}");
    assert_eq!(text.matches("next run (").count(), 1, "{text}");
}
