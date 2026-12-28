//! Point 10: the stage's own default model for OpenCode as a layer of the model choice. The stage serves it as the row of OpenCode that
//! `GET /v1/direct/models` marks `default` (control-api `direct_models::stage_list_of`), and `ham` takes it for a run on OpenCode after `--model`,
//! `HAMH_MODEL` and `default_model` and before OpenCode's own default, as it takes the stage's `default` for a run on the default engine. Each
//! engine's stage default decides only a run on that engine.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::Config;
use ham_core::models::{ModelError, ModelList, ModelSource, StageModels, builtin_catalog};
use ham_core::request::{
    DirectInputs, SettingsError, resolve_run_settings_with_stage_list, wants_stage_model,
};
use harness_protocol::common::Engine;

// GLM 5.3 is a selectable model of the default engine that OpenCode's list does not carry.
const CLINE_ONLY: &str = "us.zai.glm-5.3";
const OPUS: &str = "us.anthropic.claude-opus-5-5";

fn direct(args: &[&str]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

/// The list a stage serves, as control-api builds it: `cline` is `default` and the marked row of the default engine, `opencode` the marked row of
/// OpenCode, `engine` the stage's default engine.
fn served(cline: Option<&str>, engine: Option<Engine>, opencode: Option<&str>) -> ModelList {
    let mut list = builtin_catalog().list();
    list.default_engine = engine;
    for row in &mut list.models {
        let chosen = match row.engine {
            None => cline,
            Some(Engine::OPENCODE) => opencode,
            _ => None,
        };
        // The stage clears the mark of an engine whose default its operator chose (issue 1490).
        if let Some(id) = chosen {
            row.default = row.id == id;
            row.default_with_review = false;
        }
    }
    if let Some(id) = cline {
        list.default = id.to_string();
    }
    list
}

/// A selectable model of OpenCode that is neither OpenCode's own default nor the default engine's.
fn other_opencode() -> String {
    let list = builtin_catalog().for_engine(Engine::OPENCODE).unwrap();
    let own = list.default_model().unwrap().id.clone();
    list.models()
        .iter()
        .find(|m| m.selectable() && m.id != own && m.id != OPUS)
        .unwrap()
        .id
        .clone()
}

fn opencode_cfg() -> Config {
    Config {
        default_engine: Some("opencode".into()),
        ..Config::default()
    }
}

fn plain() -> DirectArgs {
    direct(&["p", "--s3-only", "--direct"])
}

#[test]
fn b1062_the_stage_models_of_a_list_are_its_default_and_the_marked_row_of_each_other_engine() {
    let oc = other_opencode();
    let both = StageModels::of_list(&served(Some(CLINE_ONLY), None, Some(&oc)));
    assert_eq!(both.for_engine(Engine::DEFAULT), Some(CLINE_ONLY));
    assert_eq!(both.for_engine(Engine::OPENCODE), Some(oc.as_str()));
    // A list of a stage that set nothing names each engine's own default, which the resolver counts as the built-in default.
    let none = StageModels::of_list(&builtin_catalog().list());
    assert_eq!(none.for_engine(Engine::DEFAULT), Some(OPUS));
    assert_eq!(none.for_engine(Engine::OPENCODE), Some(OPUS));
    assert_eq!(StageModels::default().for_engine(Engine::DEFAULT), None);
    assert_eq!(StageModels::default().for_engine(Engine::OPENCODE), None);
    let old = StageModels::of_default_engine(Some(CLINE_ONLY));
    assert_eq!(old.for_engine(Engine::DEFAULT), Some(CLINE_ONLY));
    assert_eq!(old.for_engine(Engine::OPENCODE), None);
}

#[test]
fn b1062_a_start_on_opencode_with_nothing_set_asks_the_stage() {
    let env = |_: &str| None;
    let by_flag = direct(&["p", "--s3-only", "--direct", "--engine", "opencode"]);
    assert!(wants_stage_model(&opencode_cfg(), &env, &plain()));
    assert!(wants_stage_model(&Config::default(), &env, &by_flag));
    let set = direct(&[
        "p",
        "--s3-only",
        "--direct",
        "--engine",
        "opencode",
        "--model",
        "opus",
    ]);
    assert!(!wants_stage_model(&Config::default(), &env, &set));
}

#[test]
fn b1062_a_run_on_opencode_takes_the_stages_opencode_default() {
    let env = |_: &str| None;
    let oc = other_opencode();
    let list = served(Some(CLINE_ONLY), None, Some(&oc));
    let by_flag = direct(&["p", "--s3-only", "--direct", "--engine", "opencode"]);
    for (cfg, args) in [(opencode_cfg(), plain()), (Config::default(), by_flag)] {
        let r =
            resolve_run_settings_with_stage_list(&cfg, &env, &args, false, Some(&list)).unwrap();
        assert_eq!(r.engine.id, "opencode");
        assert_eq!(
            (r.model.id.as_str(), r.model.source),
            (oc.as_str(), ModelSource::Stage)
        );
        let req = r.request(DirectInputs::default()).unwrap();
        assert_eq!(req.model, oc);
        assert_eq!(req.engine, Some(Engine::OPENCODE));
        assert!(
            builtin_catalog()
                .check(Engine::OPENCODE, &req.model)
                .is_ok()
        );
    }
}

#[test]
fn b1062_every_selectable_opencode_model_can_be_the_stages_default_and_reaches_the_request() {
    // The request is built from the default engine's list (`direct_run_request_in`), so an OpenCode stage default must also be listed there; a row
    // added to OpenCode alone fails here and not at a user's start.
    let env = |_: &str| None;
    let rows = builtin_catalog()
        .for_engine(Engine::OPENCODE)
        .unwrap()
        .models();
    for m in rows.iter().filter(|m| m.selectable()) {
        let list = served(None, None, Some(&m.id));
        let mut cfg = opencode_cfg();
        if m.requires_provider_sharing {
            cfg.run = Some(ham_core::config::RunTable {
                provider_sharing: Some(true),
                ..Default::default()
            });
        }
        let r = resolve_run_settings_with_stage_list(&cfg, &env, &plain(), false, Some(&list))
            .unwrap_or_else(|e| panic!("{}: {e}", m.id));
        assert_eq!(r.model.id, m.id);
        let req = r
            .request(DirectInputs::default())
            .unwrap_or_else(|e| panic!("{}: {e}", m.id));
        assert_eq!(
            (req.model.as_str(), req.engine),
            (m.id.as_str(), Some(Engine::OPENCODE))
        );
    }
}

#[test]
fn b1062_the_stages_opencode_default_also_decides_a_run_the_stages_engine_puts_on_opencode() {
    let env = |_: &str| None;
    let oc = other_opencode();
    let list = served(Some(CLINE_ONLY), Some(Engine::OPENCODE), Some(&oc));
    let r = resolve_run_settings_with_stage_list(
        &Config::default(),
        &env,
        &plain(),
        false,
        Some(&list),
    )
    .unwrap();
    assert_eq!(r.engine.id, "opencode");
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (oc.as_str(), ModelSource::Stage)
    );
}

#[test]
fn b1062_a_run_on_cline_keeps_the_stages_cline_default() {
    let env = |_: &str| None;
    let oc = other_opencode();
    let list = served(Some(CLINE_ONLY), None, Some(&oc));
    let r = resolve_run_settings_with_stage_list(
        &Config::default(),
        &env,
        &plain(),
        false,
        Some(&list),
    )
    .unwrap();
    assert_eq!(r.engine.id, "cline");
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (CLINE_ONLY, ModelSource::Stage)
    );
}

#[test]
fn b1062_without_an_opencode_default_a_run_on_opencode_keeps_opencodes_own_default() {
    let env = |_: &str| None;
    for list in [
        Some(served(Some(CLINE_ONLY), None, None)),
        Some(builtin_catalog().list()),
        None,
    ] {
        let r = resolve_run_settings_with_stage_list(
            &opencode_cfg(),
            &env,
            &plain(),
            false,
            list.as_ref(),
        )
        .unwrap();
        assert_eq!(
            (r.model.id.as_str(), r.model.source),
            (OPUS, ModelSource::BuiltIn)
        );
    }
}

#[test]
fn b1062_the_flag_the_variable_and_the_file_beat_the_stages_opencode_default() {
    let oc = other_opencode();
    let list = served(None, None, Some(&oc));
    let none = |_: &str| None;
    let flagged = direct(&["p", "--s3-only", "--direct", "--model", "opus"]);
    let r =
        resolve_run_settings_with_stage_list(&opencode_cfg(), &none, &flagged, false, Some(&list))
            .unwrap();
    assert_eq!(r.model.source, ModelSource::Flag);
    let variable = |k: &str| (k == "HAMH_MODEL").then(|| "opus".to_string());
    let r = resolve_run_settings_with_stage_list(
        &opencode_cfg(),
        &variable,
        &plain(),
        false,
        Some(&list),
    )
    .unwrap();
    assert_eq!(r.model.source, ModelSource::Env);
    let file = Config {
        default_model: Some("opus".into()),
        ..opencode_cfg()
    };
    let r =
        resolve_run_settings_with_stage_list(&file, &none, &plain(), false, Some(&list)).unwrap();
    assert_eq!(r.model.source, ModelSource::Config);
}

#[test]
fn b1062_an_opencode_default_this_ham_does_not_list_for_opencode_stops_the_start_and_names_ham_update()
 {
    let env = |_: &str| None;
    let mut list = served(None, None, Some("none-yet"));
    let mut stray = list
        .models
        .iter()
        .find(|r| r.engine == Some(Engine::OPENCODE))
        .unwrap()
        .clone();
    stray.id = CLINE_ONLY.into();
    stray.default = true;
    list.models.push(stray);
    let e =
        resolve_run_settings_with_stage_list(&opencode_cfg(), &env, &plain(), false, Some(&list))
            .unwrap_err();
    let text = e.to_string();
    assert!(
        matches!(
            e,
            SettingsError::Model(ModelError::Unknown {
                from: ModelSource::Stage,
                ..
            })
        ),
        "{text}"
    );
    assert!(
        text.contains("stage default") && text.contains("run ham update"),
        "{text}"
    );
    assert!(text.contains(CLINE_ONLY), "{text}");
}
