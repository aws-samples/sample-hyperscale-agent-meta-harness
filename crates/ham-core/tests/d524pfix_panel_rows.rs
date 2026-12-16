//! The review of the preview switch, finding 3: the rows of the `/engines` panel name an engine that `engine.preview` lists as a
//! preview, `selected` when the run is on it; with an empty list the rows are those of `panel_rows`, byte for byte.
#![allow(clippy::unwrap_used)]

use ham_core::engines::{self, Capabilities, NOT_YET_SHORT, PREVIEW_NOTE};

#[test]
fn d524pfix_panel_rows_with_names_a_listed_engine_a_preview_and_keeps_the_rows_without_a_list() {
    let caps = Capabilities::unknown();
    let cline = engines::default_engine();
    let codex = engines::find("codex").unwrap();
    let preview = vec!["codex".to_string()];
    // No list: the rows of panel_rows.
    assert_eq!(
        engines::panel_rows_with(&caps, cline, &[]),
        engines::panel_rows(&caps, cline)
    );
    let off = engines::panel_rows(&caps, cline);
    assert!(
        off.contains(&format!("codex      {NOT_YET_SHORT}")),
        "{off:?}"
    );
    // The list on, the run on another engine: Codex reads preview; every other row is as before.
    let on = engines::panel_rows_with(&caps, cline, &preview);
    assert!(on.contains(&format!("codex      {PREVIEW_NOTE}")), "{on:?}");
    let others = |rows: &[String]| -> Vec<String> {
        rows.iter()
            .filter(|r| !r.starts_with("codex "))
            .cloned()
            .collect()
    };
    assert_eq!(others(&on), others(&off));
    // The run on Codex: its row is preview and selected, and Cline says how to choose it.
    let on_codex = engines::panel_rows_with(&caps, codex, &preview);
    assert!(
        on_codex.contains(&format!("codex      {PREVIEW_NOTE} \u{b7} selected")),
        "{on_codex:?}"
    );
    assert!(
        on_codex.contains(&"cline      available \u{b7} choose it with --engine cline".to_string()),
        "{on_codex:?}"
    );
}
