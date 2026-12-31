//! Issue 1332: the model table of `ham models` and `ham models --server` (`render_models_with`) offers no row of an engine this ham does not offer, such
//! as one of a newer stage: the row stays in the table, named by its engine, and its notes say only that the engine is not available, never `default`,
//! `next run` or the pending words of a row a person could choose once smoked. Issue 524: the Codex rows are rows to pick.
#![allow(clippy::unwrap_used)]

use ham_core::engines::{self, NOT_AVAILABLE};
use ham_core::models::{ModelSource, builtin_catalog, render_models_with};
use harness_protocol::common::Engine;

/// The table's row lines (after the header, up to the first blank line) zipped with the rows they print.
fn rows_of(text: &str) -> Vec<&str> {
    text.lines().skip(1).take_while(|l| !l.is_empty()).collect()
}

fn offered(e: Engine) -> bool {
    engines::available().iter().any(|a| a.id == e.as_str())
}

#[test]
fn i1332_the_model_table_offers_no_row_of_an_engine_that_is_not_available() {
    let mut list = builtin_catalog().list();
    assert!(
        list.models
            .iter()
            .all(|m| offered(Engine::or_default(m.engine))),
        "every row this build ships is a row to pick"
    );
    let mut newer = list.models.last().unwrap().clone();
    newer.engine = Some(Engine::new("pi").unwrap());
    list.models.push(newer);
    let away: Vec<usize> = list
        .models
        .iter()
        .enumerate()
        .filter(|(_, m)| !offered(Engine::or_default(m.engine)))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(away, [list.models.len() - 1]);
    for text in [
        render_models_with(&list, None, harness_protocol::common::Engine::DEFAULT),
        render_models_with(
            &list,
            Some((list.default.as_str(), ModelSource::BuiltIn)),
            harness_protocol::common::Engine::DEFAULT,
        ),
        render_models_with(
            &list,
            Some(("aws-mantle/openai.gpt-6.2-sol", ModelSource::Flag)),
            Engine::DEFAULT,
        ),
    ] {
        let lines = rows_of(&text);
        assert_eq!(lines.len(), list.models.len(), "{text}");
        for &i in &away {
            let line = lines[i];
            let notes = line.rsplit("  ").next().unwrap();
            assert_eq!(
                notes, NOT_AVAILABLE,
                "the notes of a row no run can pick: {line}"
            );
            assert!(line.starts_with("  "), "no `*` on such a row: {line}");
        }
        // The rows of the engines a person can choose read as before.
        for (i, line) in lines.iter().enumerate().filter(|(i, _)| !away.contains(i)) {
            assert!(!line.contains(NOT_AVAILABLE), "{i}: {line}");
        }
    }
}
