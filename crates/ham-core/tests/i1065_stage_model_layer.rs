//! The stage's own default model as a layer of the model choice (issue 1065): after `--model`, `HAMH_MODEL` and `default_model`, before the
//! built-in default. `ham` reads it from `GET /v1/direct/models` only when nothing the user set chooses the model.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::Config;
use ham_core::models::{
    ModelError, ModelPrefs, ModelSource, builtin, resolve, resolve_with_stage, wants_stage_default,
};
use ham_core::request::{DirectInputs, resolve_run_settings_with_stage_models, wants_stage_model};

/// The stage's choice: a model that is not the built-in default.
const GLM: &str = "us.zai.glm-5.3";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

fn prefs(env: Option<&str>, config: Option<&str>) -> ModelPrefs {
    ModelPrefs {
        env: env.map(Into::into),
        config: config.map(Into::into),
    }
}

fn direct(args: &[&str]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1065_the_stages_default_decides_when_nothing_is_set() {
    let r = resolve_with_stage(builtin(), None, &prefs(None, None), Some(GLM)).unwrap();
    assert_eq!((r.model.id.as_str(), r.source), (GLM, ModelSource::Stage));
    assert_eq!(ModelSource::Stage.label(), "stage default");
    // A blank variable or file value is unset, as for every other layer.
    let r = resolve_with_stage(builtin(), None, &prefs(Some(" "), Some("")), Some(GLM)).unwrap();
    assert_eq!((r.model.id.as_str(), r.source), (GLM, ModelSource::Stage));
}

#[test]
fn i1065_every_layer_the_user_sets_beats_the_stages_default() {
    let r = resolve_with_stage(builtin(), Some("sonnet"), &prefs(None, None), Some(GLM)).unwrap();
    assert_eq!((r.model.id.as_str(), r.source), (SONNET, ModelSource::Flag));
    let r = resolve_with_stage(builtin(), None, &prefs(Some("sonnet"), None), Some(GLM)).unwrap();
    assert_eq!((r.model.id.as_str(), r.source), (SONNET, ModelSource::Env));
    let r = resolve_with_stage(builtin(), None, &prefs(None, Some("sonnet")), Some(GLM)).unwrap();
    assert_eq!(
        (r.model.id.as_str(), r.source),
        (SONNET, ModelSource::Config)
    );
}

#[test]
fn i1065_a_stage_without_its_own_default_leaves_the_built_in_default() {
    let own = builtin().default_model().unwrap().id.clone();
    let plain = resolve(builtin(), None, &prefs(None, None)).unwrap();
    for stage in [None, Some(""), Some(own.as_str())] {
        let r = resolve_with_stage(builtin(), None, &prefs(None, None), stage).unwrap();
        assert_eq!(r, plain, "{stage:?}");
        assert_eq!(r.source, ModelSource::BuiltIn);
    }
}

#[test]
fn i1065_a_stage_default_this_build_does_not_list_is_an_error_that_names_the_stage_and_ham_update()
{
    let e = resolve_with_stage(
        builtin(),
        None,
        &prefs(None, None),
        Some("us.example.not-listed-1"),
    )
    .unwrap_err();
    assert!(
        matches!(
            &e,
            ModelError::Unknown {
                from: ModelSource::Stage,
                ..
            }
        ),
        "{e:?}"
    );
    let text = e.to_string();
    assert!(text.contains("(from stage default)"), "{text}");
    assert!(text.contains("run ham update"), "{text}");
}

#[test]
fn i1065_only_a_start_with_nothing_set_asks_the_stage() {
    assert!(wants_stage_default(None, &prefs(None, None)));
    assert!(wants_stage_default(None, &prefs(Some(""), Some("  "))));
    assert!(!wants_stage_default(Some("opus"), &prefs(None, None)));
    assert!(!wants_stage_default(Some(""), &prefs(None, None)));
    assert!(!wants_stage_default(None, &prefs(Some("opus"), None)));
    assert!(!wants_stage_default(None, &prefs(None, Some("opus"))));
}

#[test]
fn i1065_the_run_settings_take_the_stages_default() {
    let cfg = Config::default();
    let env = |_: &str| None;
    let args = direct(&["p", "--s3-only", "--direct"]);
    assert!(wants_stage_model(&cfg, &env, &args));
    let r = resolve_run_settings_with_stage_models(
        &cfg,
        &env,
        &args,
        false,
        &ham_core::models::StageModels::of_default_engine(Some(GLM)),
        None,
    )
    .unwrap();
    assert_eq!(r.model.id, GLM);
    assert_eq!(r.model.source, ModelSource::Stage);
    // The request that is sent names it.
    assert_eq!(r.request(DirectInputs::default()).unwrap().model, GLM);
    let flagged = direct(&["p", "--s3-only", "--direct", "--model", "sonnet"]);
    assert!(!wants_stage_model(&cfg, &env, &flagged));
    let r = resolve_run_settings_with_stage_models(
        &cfg,
        &env,
        &flagged,
        false,
        &ham_core::models::StageModels::of_default_engine(Some(GLM)),
        None,
    )
    .unwrap();
    assert_eq!(r.model.id, SONNET);
}

// M2 of the check of issue 1065: the stage's `default` is the default engine's, so it decides only a run on that engine.
// GLM 5.3 is a selectable model of the default engine that OpenCode's list does not carry.
const CLINE_ONLY: &str = "us.zai.glm-5.3";

fn opencode_runs(model: &str) -> bool {
    ham_core::models::builtin_catalog()
        .check(harness_protocol::common::Engine::OPENCODE, model)
        .is_ok()
}

#[test]
fn i1065_m2_a_start_on_another_engine_keeps_its_own_default_against_the_stages_cline_default() {
    assert!(
        !opencode_runs(CLINE_ONLY),
        "the premise: OpenCode's list has no row of {CLINE_ONLY}"
    );
    let env = |_: &str| None;
    let by_flag = (
        Config::default(),
        direct(&["p", "--s3-only", "--direct", "--engine", "opencode"]),
    );
    let by_file = (
        Config {
            default_engine: Some("opencode".into()),
            ..Config::default()
        },
        direct(&["p", "--s3-only", "--direct"]),
    );
    for (cfg, args) in [by_flag, by_file] {
        // Point 10: the stage may set a default model for OpenCode too, so an OpenCode start with nothing set reads the stage's list
        // (`tests/b1062_opencode_stage_model.rs`); the stage's default of the default engine still does not decide it.
        assert!(
            wants_stage_model(&cfg, &env, &args),
            "an OpenCode start with nothing set asks the stage"
        );
        let r = resolve_run_settings_with_stage_models(
            &cfg,
            &env,
            &args,
            false,
            &ham_core::models::StageModels::of_default_engine(Some(CLINE_ONLY)),
            None,
        )
        .unwrap();
        assert_eq!(
            (r.model.id.as_str(), r.model.source),
            (OPUS, ModelSource::BuiltIn)
        );
        let req = r.request(DirectInputs::default()).unwrap();
        assert!(
            opencode_runs(&req.model),
            "the start sends {} on OpenCode",
            req.model
        );
    }
}

#[test]
fn i1065_m2_a_start_that_names_the_default_engine_takes_the_stages_default() {
    let env = |_: &str| None;
    let cfg = Config::default();
    let args = direct(&["p", "--s3-only", "--direct", "--engine", "cline"]);
    assert!(wants_stage_model(&cfg, &env, &args));
    let r = resolve_run_settings_with_stage_models(
        &cfg,
        &env,
        &args,
        false,
        &ham_core::models::StageModels::of_default_engine(Some(CLINE_ONLY)),
        None,
    )
    .unwrap();
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (CLINE_ONLY, ModelSource::Stage)
    );
}
