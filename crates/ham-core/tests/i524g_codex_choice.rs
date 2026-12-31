//! Issue 524: Codex is an engine a person can choose, in every layer that reads the client's table of engines. A model for it comes from its own
//! rows: GPT models on Bedrock with a passing smoke record.
#![allow(clippy::unwrap_used)]

use ham_core::command::parse;
use ham_core::engines::{self, EngineState, Layer};
use ham_core::models::{
    ModelPrefs, StageModels, builtin, builtin_catalog, choose_for_run, resolve_given,
};
use ham_core::render;
use harness_protocol::common::Engine;

#[test]
fn i524g_codex_is_available_and_every_layer_takes_it() {
    let row = engines::find("codex").unwrap();
    assert_eq!((row.state, row.name), (EngineState::Available, "Codex"));
    assert_eq!(engines::default_engine().id, "cline");
    assert_eq!(engines::choices_text(), "cline, opencode, codex");
    assert_eq!(engines::choose(" Codex ").unwrap().id, "codex");
    for (flag, file, stage, layer) in [
        (Some("codex"), None, None, Layer::Flag),
        (None, Some("codex"), None, Layer::File),
        (None, None, Some("codex"), Layer::Stage),
    ] {
        let (e, from) = engines::resolve_with_stage(flag, file, stage).unwrap();
        assert_eq!((e.id, from), ("codex", layer));
    }
    let words = ["Add a function", "--direct", "--s3-only", "--engine"];
    assert!(parse(&[&words[..], &["codex"]].concat()).is_ok());
    // The engines the table does not offer keep their refusal.
    assert_eq!(
        engines::choose("pi").unwrap_err().to_string(),
        "pi is not available in this release; the engines are cline, opencode, codex"
    );
}

/// The Mantle route and the Converse route of one model are one model: a list finds its own row by either id, and no other route is taken for it.
#[test]
fn i524g_the_two_routes_of_a_model_find_the_row_of_either_list() {
    let codex = builtin_catalog()
        .for_engine(Engine::new("codex").unwrap())
        .unwrap();
    for name in ["sol", "astra"] {
        let mantle = format!("aws-mantle/openai.gpt-6.2-{name}");
        let converse = format!("us.openai.gpt-6.2-{name}");
        assert_eq!(resolve_given(codex, &converse).unwrap().model.id, mantle);
        assert_eq!(
            resolve_given(builtin(), &mantle).unwrap().model.id,
            converse
        );
    }
    for other in ["us.openai.gpt-6.1-sol", "us.anthropic.claude-opus-5-5"] {
        assert!(resolve_given(codex, other).is_err(), "{other}");
    }
    assert!(resolve_given(builtin(), "global.openai.gpt-6.2-sol").is_err());
}

/// The card and the lines of a Codex run name its model as the other engines' runs do, and `model_text` keeps the route the run used.
#[test]
fn i524g_a_codex_runs_model_has_its_name() {
    let id = "aws-mantle/openai.gpt-6.2-sol";
    assert_eq!(render::model_name(id), "GPT-6.2 Sol");
    assert_eq!(render::model_text(id), format!("GPT-6.2 Sol ({id})"));
    assert_eq!(render::model_name("aws-mantle/a.b"), "aws-mantle/a.b");
}

/// A model of the settings that another engine serves gives way to the default of Codex, with the word it named. A word that no engine lists is a
/// mistake and refused, as on every engine.
#[test]
fn i524g_only_a_known_model_of_the_settings_gives_way() {
    let codex = Engine::new("codex").unwrap();
    let choose = |env: Option<&str>, config: Option<&str>| {
        let prefs = ModelPrefs {
            env: env.map(String::from),
            config: config.map(String::from),
        };
        let stage = StageModels::default();
        choose_for_run(builtin(), codex, None, &prefs, &stage, false)
            .map(|(r, note)| (r.model.id.clone(), note.map(|(_, word)| word)))
    };
    let sol = "aws-mantle/openai.gpt-6.2-sol".to_string();
    for known in ["opus", "us.anthropic.claude-opus-5-5"] {
        let gave_way = Some(known.to_string());
        assert_eq!(
            choose(Some(known), None).unwrap(),
            (sol.clone(), gave_way.clone())
        );
        assert_eq!(choose(None, Some(known)).unwrap(), (sol.clone(), gave_way));
    }
    for (env, config) in [(Some("opuss"), None), (None, Some("opuss"))] {
        let e = choose(env, config).unwrap_err().to_string();
        assert!(e.contains("opuss"), "{e}");
    }
}

/// The pages that tell a person what the `/engines` panel says quote the words of its rows: of an engine to pick, and of one that is not there.
#[test]
fn i524g_the_pages_quote_the_words_of_the_engines_panel() {
    let rows = engines::panel_rows_with(&Default::default(), engines::default_engine());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for word in ["available", engines::NOT_AVAILABLE] {
        assert!(
            rows.iter().any(|r| {
                let said = r.split_whitespace().skip(1).collect::<Vec<_>>().join(" ");
                said == word || said.starts_with(&format!("{word} \u{b7}"))
            }),
            "no row of the panel says {word:?}: {rows:?}"
        );
        for page in ["docs/user-guide.md", "crates/ham/src/tui/engine_ui.rs"] {
            let text = std::fs::read_to_string(root.join(page)).unwrap();
            assert!(
                text.contains(&format!("\"{word}\"")),
                "{page} does not quote {word:?}"
            );
        }
    }
}
