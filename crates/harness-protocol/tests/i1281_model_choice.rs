//! Issue 1281 (protocol 1.86.0): a user switches a working run's model with a message, and a run may carry a user-approved model list.
//!
//! - `SendMessageRequest.model`: the catalog id the next turn runs on. A retry of the same id must repeat it, so it is part of the payload
//!   digest; a message without it digests as before.
//! - `StartDirectRunRequest.allowedModels`: the models the run may use; empty is left out, so a request without a list is byte for byte as
//!   before.
//! - `PendingControl::SwitchModel`: what control-api hands to agentd for a requested model (the message id, the model id).
//! - `model_choice`: the one check of the list (`allows`), the one sentence of a refusal, and its code.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::PendingControl;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::messages::{MessageMode, SendMessageRequest};
use harness_protocol::model_choice::{
    MAX_ALLOWED_MODELS, MODEL_NOT_ALLOWED, allows, check_allowed_models, not_allowed_sentence,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v =
        json!({"prompt": "Repair the parser.", "target": {"mode": "s3-only"}, "model": OPUS});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn message(model: Option<&str>) -> SendMessageRequest {
    let mut v =
        json!({"messageId": "01M5A2R7K3C9XJ4D8E6F000001", "text": "Go on with the parser."});
    if let Some(m) = model {
        v["model"] = json!(m);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1281_a_start_takes_the_approved_list_and_a_request_without_one_is_as_before() {
    let with = start(json!({"allowedModels": [OPUS, SONNET]})).unwrap();
    assert_eq!(with.allowed_models, [OPUS, SONNET]);
    let without = start(json!({})).unwrap();
    assert!(without.allowed_models.is_empty());
    assert!(
        serde_json::to_value(&without)
            .unwrap()
            .get("allowedModels")
            .is_none(),
        "an empty list is left out"
    );
}

#[test]
fn i1281_a_message_takes_a_model_and_it_is_part_of_the_retry_digest() {
    let plain = message(None);
    assert_eq!(plain.model, None);
    assert!(serde_json::to_value(&plain).unwrap().get("model").is_none());
    let asking = message(Some(SONNET));
    assert_eq!(asking.model.as_deref(), Some(SONNET));
    assert_eq!(asking.mode, MessageMode::Next);
    assert_ne!(
        plain.payload_sha256(),
        asking.payload_sha256(),
        "a retry with another model is another payload"
    );
    // A message without the member digests as it did before the member existed: the four length-prefixed fields of protocol 1.38.0.
    let text = "Go on with the parser.";
    let canonical = format!("4:next\n0:\n0:\n{text}");
    let want: String = Sha256::digest(canonical.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(plain.payload_sha256(), want);
}

#[test]
fn i1281_the_switch_control_names_the_message_and_the_model() {
    let c = PendingControl::SwitchModel {
        message_id: "01M5A2R7K3C9XJ4D8E6F000001".into(),
        model: SONNET.into(),
    };
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(
        v,
        json!({"kind": "switchModel", "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "model": SONNET})
    );
    let back: PendingControl = serde_json::from_value(v).unwrap();
    assert_eq!(back, c);
}

#[test]
fn i1281_the_list_allows_a_model_and_its_other_routes_and_nothing_else() {
    let list = vec![OPUS.to_string(), SONNET.to_string()];
    assert!(allows(&list, OPUS));
    assert!(
        allows(&list, OPUS_GLOBAL),
        "another route of a listed model"
    );
    assert!(allows(&list, SONNET));
    assert!(!allows(&list, SOL));
    assert!(allows(&[], SOL), "no list allows every model");
}

#[test]
fn i1281_the_refusal_is_one_sentence_that_names_the_model_and_the_list() {
    let list = vec![OPUS.to_string(), SONNET.to_string()];
    let s = not_allowed_sentence(SOL, &list);
    assert!(s.contains(SOL), "{s}");
    assert!(s.contains(OPUS) && s.contains(SONNET), "{s}");
    assert!(s.ends_with('.'), "{s}");
    assert_eq!(s.matches(". ").count(), 0, "one sentence: {s}");
    assert!(!s.contains('\n'), "{s}");
    assert_eq!(MODEL_NOT_ALLOWED, "model-not-allowed");
}

#[test]
fn i1281_the_list_check_refuses_an_empty_id_a_repeat_and_a_list_past_its_bound() {
    assert!(check_allowed_models(&[]).is_ok());
    assert!(check_allowed_models(&[OPUS.into(), SONNET.into()]).is_ok());
    assert!(check_allowed_models(&[String::new()]).is_err());
    assert!(check_allowed_models(&[OPUS.into(), OPUS.into()]).is_err());
    let many: Vec<String> = (0..=MAX_ALLOWED_MODELS).map(|i| format!("m{i}")).collect();
    assert!(check_allowed_models(&many).is_err());
}

/// Review of issue 1281, finding 5: a worker image built before protocol 1.86.0 sets the `switchModel` control aside, so a message that
/// names a model would be taken and the model never changed. The image protocol that run-session records for the run (`imageProtocol` on
/// the Run item) says which image the run is on: one before 1.86.0 cannot switch, 1.85.0 included, an unrecorded one is this build's (as the services read
/// it, `image_rows::row_for`), and a value that is no version cannot be trusted to switch. The refusal is one sentence that names the engine
/// and `--model`.
#[test]
fn dnew_r45bfix_an_image_before_1_86_0_cannot_switch_models_and_the_refusal_is_one_sentence() {
    use harness_protocol::model_choice::{
        MODEL_SWITCH_SINCE, NO_MODEL_SWITCH, older_worker_switch_sentence, takes_model_switch,
    };
    assert_eq!(MODEL_SWITCH_SINCE, "1.86.0");
    assert_eq!(NO_MODEL_SWITCH, "no-model-switch");
    assert!(
        takes_model_switch(None),
        "an unrecorded image is this build's"
    );
    assert!(takes_model_switch(Some("1.86.0")));
    assert!(takes_model_switch(Some("1.87.0")));
    assert!(takes_model_switch(Some("2.0.0")));
    assert!(!takes_model_switch(Some("1.85.0")));
    assert!(!takes_model_switch(Some("1.84.0")));
    assert!(!takes_model_switch(Some("1.76.0")));
    assert!(!takes_model_switch(Some("1.86")));
    assert!(!takes_model_switch(Some("next")));
    let s = older_worker_switch_sentence("Cline");
    assert!(s.contains("Cline") && s.contains("--model"), "{s}");
    assert!(
        s.ends_with('.') && !s.contains(". ") && !s.contains('\n'),
        "{s}"
    );
}

/// The review of issue 1281: the checks of the model a message names, and of the ids of a list, that no test reached.
#[test]
fn dnew_r45bcov_a_message_with_a_model_that_is_no_id_is_refused_before_anything_is_read() {
    use harness_protocol::messages::{MessageInputError, validate_send};
    assert_eq!(validate_send(&message(Some(SONNET))), Ok(()));
    for bad in [
        "",
        "opus 5.5",
        "x".repeat(129).as_str(),
        "us.anthropic.claude;opus",
    ] {
        assert_eq!(
            validate_send(&message(Some(bad))),
            Err(MessageInputError::BadModel),
            "{bad:?}"
        );
    }
    assert!(
        MessageInputError::BadModel.to_string().contains("model id"),
        "{}",
        MessageInputError::BadModel
    );
}

#[test]
fn dnew_r45bcov_the_model_of_an_id_drops_its_profile_and_mantle_prefix() {
    use harness_protocol::model_choice::{base_model, is_model_id, same_model};
    assert_eq!(base_model(OPUS), "anthropic.claude-opus-5-5");
    assert_eq!(base_model(OPUS_GLOBAL), "anthropic.claude-opus-5-5");
    assert_eq!(
        base_model("aws-mantle/openai.gpt-6.2-sol"),
        "openai.gpt-6.2-sol"
    );
    assert_eq!(
        base_model("eu.anthropic.claude-opus-5-5"),
        "anthropic.claude-opus-5-5"
    );
    assert_eq!(
        base_model("anthropic.claude-opus-5-5"),
        "anthropic.claude-opus-5-5"
    );
    assert!(same_model(
        "aws-mantle/openai.gpt-6.2-sol",
        "us.openai.gpt-6.2-sol"
    ));
    assert!(!same_model(OPUS, SONNET));
    assert!(is_model_id("aws-mantle/openai.gpt-6.2-sol:0"));
    assert!(!is_model_id(""));
}

#[test]
fn dnew_r45bcov_the_list_check_names_each_problem() {
    use harness_protocol::model_choice::AllowedModelsProblem;
    let many: Vec<String> = (0..=MAX_ALLOWED_MODELS).map(|i| format!("m{i}")).collect();
    assert_eq!(
        check_allowed_models(&many),
        Err(AllowedModelsProblem::TooMany {
            count: MAX_ALLOWED_MODELS + 1
        })
    );
    assert_eq!(
        check_allowed_models(&["opus 5.5".into()]),
        Err(AllowedModelsProblem::BadId)
    );
    assert_eq!(
        check_allowed_models(&[String::new()]),
        Err(AllowedModelsProblem::Empty)
    );
    assert_eq!(
        check_allowed_models(&[OPUS.into(), OPUS.into()]),
        Err(AllowedModelsProblem::Repeated { model: OPUS.into() })
    );
    for (p, words) in [
        (
            AllowedModelsProblem::TooMany { count: 33 },
            "33 models; the limit is 32",
        ),
        (AllowedModelsProblem::Empty, "empty model id"),
        (AllowedModelsProblem::BadId, "no model id has"),
        (
            AllowedModelsProblem::Repeated { model: OPUS.into() },
            "names us.anthropic.claude-opus-5-5 twice",
        ),
    ] {
        assert!(p.to_string().contains(words), "{p}");
    }
}
