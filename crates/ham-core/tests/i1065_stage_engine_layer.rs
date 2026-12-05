//! The stage's own default engine as a layer of the engine choice (issue 1065): after `--engine` and `default_engine`, before the built-in
//! default. `ham` reads it from `GET /v1/direct/models` (`defaultEngine`) only when the user names no engine. The stage's default model keeps
//! deciding only a run on the default engine, so a stage engine of another engine leaves that engine's own default model.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::Config;
use ham_core::engines::{Layer, resolve_with_stage, wants_stage_engine};
use ham_core::models::ModelSource;
use ham_core::request::{
    DirectInputs, Origin, resolve_run_settings_with_stage_defaults, stage_default_applies_with,
    wants_stage_engine_of,
};
use ham_core::settings::Key;

// GLM 5.3 is a selectable model of the default engine that OpenCode's list does not carry (the premise of the 5.52 model tests).
const CLINE_ONLY: &str = "us.zai.glm-5.3";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

fn direct(args: &[&str]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

fn opencode_runs(model: &str) -> bool {
    ham_core::models::builtin_catalog()
        .check(harness_protocol::common::Engine::OPENCODE, model)
        .is_ok()
}

#[test]
fn i1065_the_stages_engine_decides_when_the_user_names_none() {
    let (e, layer) = resolve_with_stage(None, None, Some("opencode")).unwrap();
    assert_eq!((e.id, layer), ("opencode", Layer::Stage));
    assert!(wants_stage_engine(None, None));
}

#[test]
fn i1065_the_flag_and_the_file_beat_the_stages_engine() {
    let (e, layer) = resolve_with_stage(Some("cline"), None, Some("opencode")).unwrap();
    assert_eq!((e.id, layer), ("cline", Layer::Flag));
    let (e, layer) = resolve_with_stage(None, Some("cline"), Some("opencode")).unwrap();
    assert_eq!((e.id, layer), ("cline", Layer::File));
    assert!(!wants_stage_engine(Some("cline"), None));
    assert!(!wants_stage_engine(None, Some("cline")));
}

#[test]
fn i1065_no_stage_engine_or_the_built_in_one_is_the_built_in_default() {
    for stage in [None, Some(""), Some("  "), Some("cline")] {
        let (e, layer) = resolve_with_stage(None, None, stage).unwrap();
        assert_eq!((e.id, layer), ("cline", Layer::Default), "{stage:?}");
    }
}

#[test]
fn i1065_a_stage_engine_this_build_does_not_offer_is_an_error_that_names_the_stage_and_ham_update()
{
    let e = resolve_with_stage(None, None, Some("no-such-engine")).unwrap_err();
    let text = e.to_string();
    assert!(text.contains("stage"), "{text}");
    assert!(text.contains("ham update"), "{text}");
    assert!(text.contains("no-such-engine"), "{text}");
}

#[test]
fn i1065_the_run_settings_take_the_stages_engine_and_the_request_names_it() {
    let cfg = Config::default();
    let env = |_: &str| None;
    let args = direct(&["p", "--s3-only", "--direct"]);
    assert!(wants_stage_engine_of(&cfg, &args));
    let r =
        resolve_run_settings_with_stage_defaults(&cfg, &env, &args, false, None, Some("opencode"))
            .unwrap();
    assert_eq!(r.engine.id, "opencode");
    assert_eq!(r.engine_member(), Some("opencode"));
    assert_eq!(r.origin(Key::DefaultEngine), Some(Origin::Default));
    let req = r.request(DirectInputs::default()).unwrap();
    assert_eq!(
        req.engine.map(|e| e.as_str().to_string()).as_deref(),
        Some("opencode")
    );
    assert!(
        opencode_runs(&req.model),
        "the start sends {} on OpenCode",
        req.model
    );
}

#[test]
fn i1065_a_stage_engine_of_another_engine_leaves_the_stages_model_aside() {
    let cfg = Config::default();
    let env = |_: &str| None;
    let args = direct(&["p", "--s3-only", "--direct"]);
    let r = resolve_run_settings_with_stage_defaults(
        &cfg,
        &env,
        &args,
        false,
        Some(CLINE_ONLY),
        Some("opencode"),
    )
    .unwrap();
    assert_eq!(r.engine.id, "opencode");
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (SONNET, ModelSource::BuiltIn)
    );
    assert!(!stage_default_applies_with(None, None, Some("opencode")));
}

#[test]
fn i1065_a_user_who_names_cline_keeps_cline_and_the_stages_model() {
    let env = |_: &str| None;
    let by_flag = (
        Config::default(),
        direct(&["p", "--s3-only", "--direct", "--engine", "cline"]),
    );
    let by_file = (
        Config {
            default_engine: Some("cline".into()),
            ..Config::default()
        },
        direct(&["p", "--s3-only", "--direct"]),
    );
    for (cfg, args) in [by_flag, by_file] {
        assert!(!wants_stage_engine_of(&cfg, &args));
        let r = resolve_run_settings_with_stage_defaults(
            &cfg,
            &env,
            &args,
            false,
            Some(CLINE_ONLY),
            Some("opencode"),
        )
        .unwrap();
        assert_eq!(r.engine.id, "cline");
        assert_eq!(r.engine_member(), None);
        assert_eq!(
            (r.model.id.as_str(), r.model.source),
            (CLINE_ONLY, ModelSource::Stage)
        );
    }
    assert!(stage_default_applies_with(
        Some("cline"),
        None,
        Some("opencode")
    ));
    assert!(stage_default_applies_with(None, None, None));
}
