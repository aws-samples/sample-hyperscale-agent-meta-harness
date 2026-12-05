//! The stage's default engine (issue 1065): `HAMH_DEFAULT_ENGINE`, which the CDK app sets from the `defaultEngine` of the account-file entry, is
//! read once when control-api starts (`direct_models::stage_default_engine_from_lookup`), and `GET /v1/direct/models` serves it as `defaultEngine`
//! (`direct_models::stage_list_with`). The model rows and the default model do not move with it.
#![allow(clippy::unwrap_used)]

use control_api::direct_models::{
    DEFAULT_ENGINE_ENV, builtin_catalog, stage_default_engine_from_lookup, stage_list,
    stage_list_with,
};
use harness_protocol::common::Engine;

fn lookup(value: Option<&str>) -> impl Fn(&str) -> Option<String> {
    let value = value.map(str::to_string);
    move |k| {
        (k == "HAMH_DEFAULT_ENGINE")
            .then(|| value.clone())
            .flatten()
    }
}

#[test]
fn i1065_the_engine_setting_is_the_variable_hamh_default_engine() {
    assert_eq!(DEFAULT_ENGINE_ENV, "HAMH_DEFAULT_ENGINE");
}

#[test]
fn i1065_without_the_engine_variable_the_stage_names_no_engine() {
    for v in [None, Some(""), Some("  ")] {
        assert_eq!(stage_default_engine_from_lookup(lookup(v)).unwrap(), None);
    }
    assert_eq!(stage_list_with(None, None), builtin_catalog().list());
    assert_eq!(stage_list_with(None, None).default_engine, None);
}

#[test]
fn i1065_every_engine_a_person_can_choose_can_be_the_stages_default() {
    let ids: Vec<&str> = ham_core::engines::available()
        .iter()
        .map(|e| e.id)
        .collect();
    assert!(
        ids.contains(&"cline") && ids.contains(&"opencode"),
        "{ids:?}"
    );
    for id in ids {
        assert_eq!(
            stage_default_engine_from_lookup(lookup(Some(id))).unwrap(),
            Some(Engine::new(id).unwrap()),
            "{id}"
        );
    }
}

#[test]
fn i1065_a_value_that_is_no_engine_id_stops_the_start_and_names_the_choices() {
    for wrong in ["no-such-engine", "Cline", "open code"] {
        let e = stage_default_engine_from_lookup(lookup(Some(wrong))).unwrap_err();
        assert!(e.starts_with("HAMH_DEFAULT_ENGINE: "), "{e}");
        assert!(e.contains(wrong), "{e}");
        assert!(e.contains("cline") && e.contains("opencode"), "{e}");
    }
}

#[test]
fn i1065_the_list_names_the_stages_engine_and_keeps_its_models_and_default() {
    let list = stage_list_with(None, Some(Engine::OPENCODE));
    assert_eq!(list.default_engine, Some(Engine::OPENCODE));
    let plain = builtin_catalog().list();
    assert_eq!(list.default, plain.default);
    assert_eq!(list.models, plain.models);
    // With a default model as well, both ride: the model as `default`, the engine as `defaultEngine`.
    let model = stage_list(None).default;
    let both = stage_list_with(Some(&model), Some(Engine::OPENCODE));
    assert_eq!(both.default, model);
    assert_eq!(both.default_engine, Some(Engine::OPENCODE));
    let v = serde_json::to_value(&both).unwrap();
    assert_eq!(v["defaultEngine"], "opencode");
}
