//! Issue 603: the Cline engine key `harness_tools.enabled`, a switch that takes `false` only (`KeyKind::FalseOnly`) and leaves the harness's tool
//! server out of a run. Only the stage turns the layer on; a user's `true` is refused by the one shared check, so `ham`, control-api and agentd
//! refuse it alike. The key is the last row of `CLINE_KEYS`, so no other row moves, and it rides in the existing `engineConfig` member: a request
//! without it is byte for byte one of protocol 1.89.0.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    CLINE_KEYS, ENGINE_CONFIG_SCHEMA, EngineConfig, EngineConfigProblem, KeyRow,
    check_engine_config, keys_for, table_problems,
};
use serde_json::{Value, json};

const PATH: &str = "harness_tools.enabled";

fn cfg(engine: &str, settings: Value) -> EngineConfig {
    EngineConfig {
        engine: engine.into(),
        schema: ENGINE_CONFIG_SCHEMA,
        settings: settings.as_object().unwrap().clone(),
    }
}

fn check(value: Value) -> Result<(), EngineConfigProblem> {
    check_engine_config(&cfg("cline", json!({"harness_tools": {"enabled": value}})))
}

fn row() -> &'static KeyRow {
    CLINE_KEYS
        .iter()
        .find(|r| r.path == PATH)
        .unwrap_or_else(|| panic!("CLINE_KEYS has no row {PATH}"))
}

#[test]
fn i603_the_shared_check_takes_false_for_cline() {
    assert_eq!(check(json!(false)), Ok(()));
    // Beside the other keys too, and a member with it counts it as one key.
    let c = cfg(
        "cline",
        json!({"harness_tools": {"enabled": false}, "tools": {"disable": ["spawn_agent"]}}),
    );
    assert_eq!(check_engine_config(&c), Ok(()));
    assert_eq!(c.get(PATH), Some(&Value::Bool(false)));
    assert_eq!(c.key_count(), 2);
}

#[test]
fn i603_true_is_out_of_range_and_names_the_key_never_the_value() {
    let p = check(json!(true)).unwrap_err();
    assert_eq!(p.code(), "out_of_range");
    assert_eq!(p.key(), Some(PATH));
    let words = p.to_string();
    assert!(words.contains(PATH), "{words}");
    assert!(!words.contains("true or"), "{words}");
    assert!(
        p.rule().contains("false only"),
        "the rule says what the key takes: {}",
        p.rule()
    );
}

#[test]
fn i603_every_other_type_is_a_bad_type() {
    for value in [
        json!("false"),
        json!("off"),
        json!(0),
        json!(1),
        json!(0.0),
        json!(null),
        json!([false]),
        json!({"value": false}),
    ] {
        let p = check(value.clone()).unwrap_err();
        assert_eq!(p.code(), "bad_type", "{value}");
        assert_eq!(p.key(), Some(PATH), "{value}");
        assert!(p.rule().contains("true or false"), "{value}: {}", p.rule());
    }
}

#[test]
fn i603_the_key_is_unknown_for_opencode() {
    let c = cfg("opencode", json!({"harness_tools": {"enabled": false}}));
    assert_eq!(check_engine_config(&c).unwrap_err().code(), "unknown_key");
    assert!(keys_for("opencode").unwrap().iter().all(|r| r.path != PATH));
}

#[test]
fn i603_the_row_is_the_last_of_the_cline_table_and_the_table_is_sound() {
    assert_eq!(CLINE_KEYS.last().map(|r| r.path), Some(PATH));
    let r = row();
    assert_eq!(r.default, "stage");
    assert!(r.required_by.is_empty());
    assert_eq!(r.kind.type_name(), "true or false");
    assert_eq!(
        r.kind.describe(),
        "false only (leave the key out to keep the stage's setting)"
    );
    assert!(
        table_problems(CLINE_KEYS).is_empty(),
        "{:?}",
        table_problems(CLINE_KEYS)
    );
}

#[test]
fn i603_a_false_only_row_with_another_default_is_refused_by_the_table_check() {
    for default in ["false", "true", "", "off", "Stage"] {
        let mutated = KeyRow { default, ..*row() };
        let problems = table_problems(&[mutated]);
        assert!(
            problems
                .iter()
                .any(|p| p.contains(PATH) && p.contains("default")),
            "{default:?}: {problems:?}"
        );
    }
}

/// A request of 1.89.0 with no `engineConfig`, and one whose `engineConfig` lacks the key, are byte for byte what they were.
#[test]
fn i603_a_request_without_the_key_is_byte_for_byte_one_of_1_89_0() {
    let without = r#"{"prompt":"p","target":{"mode":"s3-only"},"model":"m","rules":[]}"#;
    let with_other = concat!(
        r#"{"prompt":"p","target":{"mode":"s3-only"},"model":"m","rules":[],"#,
        r#""engineConfig":{"engine":"cline","schema":1,"settings":{"reasoning":{"effort":"high"},"tools":{"disable":["fetch_web_content"]}}}}"#
    );
    for golden in [without, with_other] {
        let r: StartDirectRunRequest = serde_json::from_str(golden).unwrap();
        assert_eq!(serde_json::to_string(&r).unwrap(), golden);
    }
    let r: StartDirectRunRequest = serde_json::from_str(with_other).unwrap();
    let c = r.engine_config.unwrap();
    // The hash of the settings that 1.89.0 computed for this member (compact JSON with sorted keys): the key table grew, the hash of a member
    // without the key did not move.
    assert_eq!(
        c.canonical_sha256(),
        "aafedd401c0eb50a1eb4a976e16a5f9b9bd2af51d55492b9a529aa7358971ed0"
    );
    assert_eq!(c.get(PATH), None);
}
