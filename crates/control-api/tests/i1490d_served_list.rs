//! Issue 1490: the model list a stage serves (`GET /v1/direct/models`, `direct_models::stage_list_of`) marks the row a run uses when its user names
//! no model and agrees to AWS data review (`defaultWithReview`), and clears the mark of an engine whose default model the operator chose, also when
//! the choice is the list's own default. `default` is always a model that every run may start, so a `ham` of release 5.76 reads the list and starts
//! on Claude Opus 5.5.
#![allow(clippy::unwrap_used)]

use control_api::direct_models::{builtin_catalog, stage_list_of};
use harness_protocol::common::{Engine, Protocol};
use serde::Deserialize;
use serde_json::Value;

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_56: &str = "us.anthropic.claude-opus-5-6";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

/// The (engine, id) pairs whose row carries the mark, from the bytes the stage sends.
fn marked(
    cline: Option<&str>,
    engine: Option<Engine>,
    opencode: Option<&str>,
) -> Vec<(String, String)> {
    let list = serde_json::to_value(stage_list_of(cline, engine, opencode)).unwrap();
    list["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r.get("defaultWithReview") == Some(&Value::Bool(true)))
        .map(|r| {
            (
                r["engine"].as_str().unwrap_or("cline").to_string(),
                r["id"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn pair(engine: &str) -> (String, String) {
    (engine.to_string(), OPUS_56.to_string())
}

#[test]
fn i1490d_a_stage_without_an_operators_choice_marks_opus_5_6_on_both_engines() {
    assert_eq!(marked(None, None, None), [pair("cline"), pair("opencode")]);
    // The default engine of a stage is no choice of a model.
    assert_eq!(
        marked(None, Some(Engine::OPENCODE), None),
        [pair("cline"), pair("opencode")]
    );
}

#[test]
fn i1490d_an_operators_choice_clears_the_mark_of_its_engine_alone() {
    for choice in [SONNET, OPUS_56] {
        assert_eq!(
            marked(Some(choice), None, None),
            [pair("opencode")],
            "{choice}"
        );
        assert_eq!(
            marked(None, None, Some(choice)),
            [pair("cline")],
            "{choice}"
        );
        assert!(
            marked(Some(choice), None, Some(choice)).is_empty(),
            "{choice}"
        );
    }
}

#[test]
fn i1490d_a_choice_that_equals_the_lists_own_default_clears_the_mark_too() {
    let own = |e: Engine| {
        builtin_catalog()
            .for_engine(e)
            .unwrap()
            .default_model()
            .unwrap()
            .id
            .clone()
    };
    assert_eq!(
        marked(Some(&own(Engine::CLINE)), None, None),
        [pair("opencode")]
    );
    assert_eq!(
        marked(None, None, Some(&own(Engine::OPENCODE))),
        [pair("cline")]
    );
}

/// The row and the list as release 5.76 (protocol 1.91.0) read them.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct Row576 {
    id: String,
    name: String,
    vendor: String,
    #[serde(default)]
    alias: Option<String>,
    protocol: Protocol,
    region: String,
    context_tokens: u32,
    max_output_tokens: u32,
    selectable: bool,
    default: bool,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    engine: Option<Engine>,
    #[serde(default)]
    requires_provider_sharing: bool,
    #[serde(default)]
    tpm_quota: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct List576 {
    default: String,
    models: Vec<Row576>,
    #[serde(default)]
    default_engine: Option<Engine>,
}

#[test]
fn i1490d_a_ham_of_5_76_reads_the_list_and_gets_opus_5_5_without_the_agreement() {
    let sent = serde_json::to_string(&stage_list_of(None, None, None)).unwrap();
    assert!(sent.contains("\"defaultWithReview\":true"), "{sent}");
    let list: List576 = serde_json::from_str(&sent).unwrap();
    assert_eq!(list.default, OPUS);
    assert_eq!(list.default_engine, None);
    for engine in [None, Some(Engine::OPENCODE)] {
        let defaults: Vec<&Row576> = list
            .models
            .iter()
            .filter(|r| r.engine == engine && r.default)
            .collect();
        assert_eq!(defaults.len(), 1, "{engine:?}");
        assert_eq!(defaults[0].id, OPUS, "{engine:?}");
        assert!(
            defaults[0].selectable && !defaults[0].requires_provider_sharing,
            "every run may start on it"
        );
    }
}
