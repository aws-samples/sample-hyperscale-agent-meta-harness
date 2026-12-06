//! Point 10: the stage's own default model for OpenCode. `HAMH_OPENCODE_DEFAULT_MODEL`, which the CDK app sets from the
//! `opencodeDefaultModel` of the account-file entry, is read once when control-api starts (`direct_models::stage_opencode_default_from_lookup`), and
//! `GET /v1/direct/models` marks that row of OpenCode `default` (`direct_models::stage_list_of`). `default` and the rows of the default engine do not
//! move with it, so the list keeps the schema it had: no new member, no new protocol version.
#![allow(clippy::unwrap_used)]

use control_api::direct_models::{
    OPENCODE_DEFAULT_MODEL_ENV, builtin, builtin_catalog, stage_list_of, stage_list_with,
    stage_opencode_default_from_lookup,
};
use harness_protocol::common::Engine;

// GLM 5.3 is a selectable model of the default engine that OpenCode's list does not carry.
const CLINE_ONLY: &str = "us.zai.glm-5.3";

fn lookup(value: Option<&str>) -> impl Fn(&str) -> Option<String> {
    let value = value.map(str::to_string);
    move |k| {
        (k == "HAMH_OPENCODE_DEFAULT_MODEL")
            .then(|| value.clone())
            .flatten()
    }
}

/// The ids of the selectable rows of OpenCode's list, in file order.
fn opencode_ids() -> Vec<String> {
    builtin_catalog()
        .for_engine(Engine::OPENCODE)
        .unwrap()
        .models()
        .iter()
        .filter(|m| m.selectable())
        .map(|m| m.id.clone())
        .collect()
}

/// A selectable model of OpenCode that is not OpenCode's own default.
fn other_opencode() -> String {
    let list = builtin_catalog().for_engine(Engine::OPENCODE).unwrap();
    let own = list.default_model().unwrap().id.clone();
    opencode_ids().into_iter().find(|id| *id != own).unwrap()
}

/// The ids of the rows of `engine` that `list` marks `default`.
fn marked(list: &harness_protocol::api::v1::ModelList, engine: Option<Engine>) -> Vec<String> {
    list.models
        .iter()
        .filter(|m| m.default && m.engine == engine)
        .map(|m| m.id.clone())
        .collect()
}

#[test]
fn b1062_the_setting_is_the_variable_hamh_opencode_default_model() {
    assert_eq!(OPENCODE_DEFAULT_MODEL_ENV, "HAMH_OPENCODE_DEFAULT_MODEL");
}

#[test]
fn b1062_without_the_variable_the_stage_serves_the_list_it_always_served() {
    for v in [None, Some(""), Some("  ")] {
        assert_eq!(stage_opencode_default_from_lookup(lookup(v)).unwrap(), None);
    }
    assert_eq!(stage_list_of(None, None, None), builtin_catalog().list());
    assert_eq!(
        stage_list_of(Some(CLINE_ONLY), Some(Engine::OPENCODE), None),
        stage_list_with(Some(CLINE_ONLY), Some(Engine::OPENCODE))
    );
}

#[test]
fn b1062_every_selectable_opencode_id_can_be_the_stages_opencode_default() {
    let ids = opencode_ids();
    assert!(ids.len() > 1, "{ids:?}");
    for id in ids {
        assert_eq!(
            stage_opencode_default_from_lookup(lookup(Some(&id))).unwrap(),
            Some(id.clone())
        );
    }
}

#[test]
fn b1062_a_value_that_is_no_selectable_opencode_id_stops_the_start_and_names_the_choices() {
    let alias = builtin_catalog()
        .for_engine(Engine::OPENCODE)
        .unwrap()
        .models()
        .iter()
        .find_map(|m| m.alias.clone())
        .unwrap();
    // A short name is the client's, and a model of the default engine alone is no model of OpenCode.
    for wrong in ["no-such-model", alias.as_str(), CLINE_ONLY] {
        let e = stage_opencode_default_from_lookup(lookup(Some(wrong))).unwrap_err();
        assert!(e.starts_with("HAMH_OPENCODE_DEFAULT_MODEL: "), "{e}");
        assert!(e.contains(wrong), "{e}");
        assert!(e.contains(&other_opencode()), "{e}");
        assert!(e.contains("OpenCode"), "{e}");
    }
}

#[test]
fn b1062_the_list_marks_only_that_row_of_opencode_and_keeps_the_default_and_the_cline_rows() {
    let other = other_opencode();
    let list = stage_list_of(None, None, Some(&other));
    let plain = builtin_catalog().list();
    assert_eq!(list.default, plain.default);
    assert_eq!(list.default_engine, None);
    assert_eq!(
        marked(&list, Some(Engine::OPENCODE)),
        std::slice::from_ref(&other)
    );
    assert_eq!(list.models.len(), plain.models.len());
    for (got, was) in list.models.iter().zip(&plain.models) {
        assert_eq!(got.id, was.id);
        if got.engine == Some(Engine::OPENCODE) {
            assert_eq!(got.default, got.id == other, "{}", got.id);
        } else {
            assert_eq!(got, was);
        }
    }
}

#[test]
fn b1062_the_two_default_models_and_the_default_engine_go_together() {
    let cline = builtin()
        .models()
        .iter()
        .find(|m| m.selectable() && !m.default)
        .unwrap()
        .id
        .clone();
    let other = other_opencode();
    let list = stage_list_of(Some(&cline), Some(Engine::OPENCODE), Some(&other));
    assert_eq!(list.default, cline);
    assert_eq!(list.default_engine, Some(Engine::OPENCODE));
    assert_eq!(marked(&list, None), [cline]);
    assert_eq!(marked(&list, Some(Engine::OPENCODE)), [other]);
    // The list is the wire type it always was: it reads back as itself.
    let back: harness_protocol::api::v1::ModelList =
        serde_json::from_str(&serde_json::to_string(&list).unwrap()).unwrap();
    assert_eq!(back, list);
}
