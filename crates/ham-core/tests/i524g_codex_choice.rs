//! Issue 524 (Codex as an engine): Codex is on the roadmap of the client and is not yet a choice. Its row stays `NotAvailable` until the release
//! whose Codex gate passed moves it; until then a choice of it (`--engine`, `default_engine`, `/engine`, the stage's default engine) is refused in
//! one sentence that says Codex is not available yet and names the engines a person can choose. Cline stays the default; the panel row and the
//! words of the other roadmap engines are what they were.
#![allow(clippy::unwrap_used)]

use ham_core::command::parse;
use ham_core::engines::{self, Capabilities, EngineState, NOT_AVAILABLE, NOT_YET_SHORT};

/// The sentence of a choice of Codex while its row is not available.
const NOT_YET: &str = "Codex is not available yet; the engines you can choose are cline, opencode";

#[test]
fn i524g_a_choice_of_codex_says_it_is_not_available_yet_and_names_the_choices() {
    for word in ["codex", " Codex ", "CODEX"] {
        let e = engines::choose(word).unwrap_err().to_string();
        assert_eq!(e, NOT_YET, "{word:?}");
    }
    // The row keeps its state, Cline stays the default and the choices are the two engines that run.
    let row = engines::find("codex").unwrap();
    assert_eq!(row.state, EngineState::NotAvailable);
    assert_eq!(row.name, "Codex");
    assert_eq!(engines::default_engine().id, "cline");
    assert_eq!(engines::choices_text(), "cline, opencode");
    // The other roadmap engines keep their words.
    assert_eq!(
        engines::choose("pi").unwrap_err().to_string(),
        "pi is not available in this release; the engines are cline, opencode"
    );
}

#[test]
fn i524g_every_layer_that_chooses_an_engine_gives_the_sentence() {
    let e = engines::resolve(Some("codex"), None)
        .unwrap_err()
        .to_string();
    assert_eq!(e, format!("--engine: {NOT_YET}"));
    let e = engines::resolve(None, Some("codex"))
        .unwrap_err()
        .to_string();
    assert!(e.ends_with(NOT_YET), "{e}");
    // A stage that names Codex as its default engine still gets the sentence: the client decides from its own table, whatever the stage lists.
    let e = engines::resolve_with_stage(None, None, Some("codex"))
        .unwrap_err()
        .to_string();
    assert!(e.ends_with(NOT_YET), "{e}");
    let e = parse(&[
        "Add a function".to_string(),
        "--direct".to_string(),
        "--s3-only".to_string(),
        "--engine".to_string(),
        "codex".to_string(),
    ])
    .unwrap_err()
    .to_string();
    assert!(e.contains(NOT_YET), "{e}");
}

/// X21: the panel row of an engine on its way reads as its chooser does, "not available yet", and the rows of the other roadmap engines keep
/// "not available in this release".
#[test]
fn i524g_ham_engine_codex_says_not_available_yet_and_so_does_its_panel_row() {
    let row = engines::find("codex").unwrap();
    let say = engines::describe(row);
    assert_eq!(
        say,
        "Codex (codex) is not available yet; the engines you can choose are cline, opencode."
    );
    assert!(!say.contains(NOT_AVAILABLE), "{say}");
    let rows = engines::panel_rows_with(&Capabilities::unknown(), engines::default_engine(), &[]);
    let codex = rows.iter().find(|r| r.starts_with("codex")).unwrap();
    assert!(codex.ends_with("not available yet"), "{codex}");
    assert!(!codex.contains(NOT_AVAILABLE), "{codex}");
    for other in ["pi", "kiro"] {
        let row = rows.iter().find(|r| r.starts_with(other)).unwrap();
        assert!(row.ends_with(NOT_AVAILABLE), "{row}");
    }
}

/// The pages that tell a person what the `/engines` panel says name the words of an engine on its way, whatever [`NOT_YET_SHORT`] holds,
/// while the client's table holds such an engine; a page that says only "not available in this release" for every other engine is stale.
#[test]
fn i524g_the_panel_pages_name_the_words_of_an_engine_on_its_way() {
    if !engines::roadmap().iter().any(|e| e.coming) {
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for page in [
        "docs/user-guide.md",
        "crates/ham/src/tui/engine_ui.rs",
        "crates/ham-core/AGENTS.md",
    ] {
        let text = std::fs::read_to_string(root.join(page)).unwrap();
        // The panel's words stand quoted on their own (`"..."` or a code span), as the page quotes NOT_AVAILABLE; inside the longer sentence of
        // a choice ("Codex is not available yet; ...") they are not the panel row's words.
        let quoted = ['"', '`']
            .iter()
            .any(|q| text.contains(&format!("{q}{NOT_YET_SHORT}{q}")));
        assert!(
            text.contains(NOT_AVAILABLE) && quoted,
            "{page} names the panel words of the other engines but not \"{NOT_YET_SHORT}\""
        );
    }
}
