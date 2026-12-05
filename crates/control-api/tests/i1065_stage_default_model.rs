//! The stage's default model (issue 1065): `HAMH_DEFAULT_MODEL`, which the CDK app sets from the `defaultModel` of the account-file entry, is read
//! once when control-api starts (`direct_models::stage_default_from_lookup`), and `GET /v1/direct/models` serves it (`direct_models::stage_list`).
#![allow(clippy::unwrap_used)]

use control_api::direct_models::{
    DEFAULT_MODEL_ENV, builtin, builtin_catalog, stage_default_from_lookup, stage_list,
};

fn lookup(value: Option<&str>) -> impl Fn(&str) -> Option<String> {
    let value = value.map(str::to_string);
    move |k| (k == "HAMH_DEFAULT_MODEL").then(|| value.clone()).flatten()
}

/// A selectable model of the default engine that is not the list's own default.
fn other_model() -> String {
    let own = builtin().default_model().unwrap().id.clone();
    builtin()
        .models()
        .iter()
        .find(|m| m.selectable() && m.id != own)
        .unwrap()
        .id
        .clone()
}

#[test]
fn i1065_the_setting_is_the_variable_hamh_default_model() {
    assert_eq!(DEFAULT_MODEL_ENV, "HAMH_DEFAULT_MODEL");
}

#[test]
fn i1065_without_the_variable_the_stage_serves_the_list_it_always_served() {
    assert_eq!(stage_default_from_lookup(lookup(None)).unwrap(), None);
    assert_eq!(stage_default_from_lookup(lookup(Some(""))).unwrap(), None);
    assert_eq!(stage_default_from_lookup(lookup(Some("  "))).unwrap(), None);
    assert_eq!(stage_list(None), builtin_catalog().list());
}

#[test]
fn i1065_every_selectable_id_can_be_the_stages_default() {
    for m in builtin().models().iter().filter(|m| m.selectable()) {
        assert_eq!(
            stage_default_from_lookup(lookup(Some(&m.id))).unwrap(),
            Some(m.id.clone())
        );
    }
}

#[test]
fn i1065_a_value_that_is_no_selectable_id_stops_the_start_and_names_the_choices() {
    let e = stage_default_from_lookup(lookup(Some("no-such-model"))).unwrap_err();
    assert!(e.starts_with("HAMH_DEFAULT_MODEL: "), "{e}");
    assert!(e.contains("no-such-model"), "{e}");
    assert!(e.contains(&builtin().default_model().unwrap().id), "{e}");
    // A short name is the client's; the stage takes the id that setup writes.
    let alias = builtin()
        .models()
        .iter()
        .find_map(|m| m.alias.clone())
        .unwrap();
    assert!(stage_default_from_lookup(lookup(Some(&alias))).is_err());
}

#[test]
fn i1065_the_list_names_the_stages_default_and_marks_only_its_row_of_the_default_engine() {
    let other = other_model();
    let list = stage_list(Some(&other));
    assert_eq!(list.default, other);
    let marked: Vec<&str> = list
        .models
        .iter()
        .filter(|m| m.default && m.engine.is_none())
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(marked, [other.as_str()]);
    // The rows themselves and the rows of another engine are the ones the list always had.
    let plain = builtin_catalog().list();
    assert_eq!(list.models.len(), plain.models.len());
    for (got, was) in list.models.iter().zip(&plain.models) {
        assert_eq!(got.id, was.id);
        if got.engine.is_some() {
            assert_eq!(got, was);
        } else {
            assert_eq!(got.default, got.id == other, "{}", got.id);
        }
    }
}
