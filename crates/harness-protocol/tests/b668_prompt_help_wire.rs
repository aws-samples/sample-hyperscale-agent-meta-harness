//! Prompt help on the wire. `POST /v1/prompt-help` takes the prompt as it stands in the New run form and answers
//! a clearer wording of it or none, with a state word. The route stores nothing. Nothing else of the contract changed: a start request and
//! every other answer are byte for byte those of protocol 1.66.0.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::V1_ROUTES;
use harness_protocol::api::v1::{PromptHelpRequest, PromptHelpResponse};
use harness_protocol::export::all_schemas;
use serde_json::{Value, json};

fn doc(name: &str) -> Value {
    all_schemas()
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap()
        .1
}

#[test]
fn b668_the_protocol_is_1_77_0() {
    assert_eq!(PROTOCOL_VERSION, "1.77.0");
    assert_eq!(doc("openapi-v1.json")["info"]["version"], "1.77.0");
    assert_eq!(doc("openapi-internal.json")["info"]["version"], "1.77.0");
}

#[test]
fn b668_the_request_is_the_prompt_alone() {
    let r: PromptHelpRequest =
        serde_json::from_value(json!({"prompt": "fix the flaky login test"})).unwrap();
    assert_eq!(r.prompt, "fix the flaky login test");
    assert_eq!(
        serde_json::to_value(&r).unwrap(),
        json!({"prompt": "fix the flaky login test"})
    );
    // A member the service does not know is refused, and so is a body without the prompt or with another type for it.
    for bad in [
        json!({"prompt": "x", "model": "y"}),
        json!({}),
        json!({"prompt": 3}),
        json!({"prompt": null}),
        json!("x"),
    ] {
        assert!(
            serde_json::from_value::<PromptHelpRequest>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn b668_the_response_is_a_suggestion_or_null_with_a_state_word() {
    assert_eq!(
        (
            PromptHelpResponse::OK,
            PromptHelpResponse::OFF,
            PromptHelpResponse::FAILED
        ),
        ("ok", "off", "failed")
    );
    let given = PromptHelpResponse {
        suggestion: Some("Find the cause.".into()),
        state: PromptHelpResponse::OK.into(),
    };
    assert_eq!(
        serde_json::to_value(&given).unwrap(),
        json!({"suggestion": "Find the cause.", "state": "ok"})
    );
    let none = PromptHelpResponse {
        suggestion: None,
        state: PromptHelpResponse::OFF.into(),
    };
    assert_eq!(
        serde_json::to_value(&none).unwrap(),
        json!({"suggestion": null, "state": "off"}),
        "null is written: a reader always finds the member"
    );
    // A reader takes an answer without the member, and one with a member it does not know (a later service).
    let r: PromptHelpResponse = serde_json::from_value(json!({"state": "failed"})).unwrap();
    assert_eq!(
        r,
        PromptHelpResponse {
            suggestion: None,
            state: "failed".into()
        }
    );
    let r: PromptHelpResponse =
        serde_json::from_value(json!({"suggestion": null, "state": "ok", "later": 1})).unwrap();
    assert_eq!((r.suggestion, r.state.as_str()), (None, "ok"));
    assert!(serde_json::from_value::<PromptHelpResponse>(json!({"suggestion": "x"})).is_err());
}

#[test]
fn b668_the_route_is_in_the_public_api_document_and_not_in_the_internal_one() {
    assert!(
        V1_ROUTES.iter().any(
            |r| (r.method, r.path, r.operation_id) == ("POST", "/v1/prompt-help", "helpPrompt")
        ),
        "route table"
    );
    let v1 = doc("openapi-v1.json");
    let op = &v1["paths"]["/v1/prompt-help"]["post"];
    assert_eq!(op["operationId"], "helpPrompt");
    let text = op.to_string();
    assert!(
        text.contains("#/components/schemas/PromptHelpRequest"),
        "{text}"
    );
    assert!(
        text.contains("#/components/schemas/PromptHelpResponse"),
        "{text}"
    );
    let req = &v1["components"]["schemas"]["PromptHelpRequest"];
    assert_eq!(req["required"], json!(["prompt"]));
    assert_eq!(req["additionalProperties"], json!(false));
    assert_eq!(
        req["properties"].as_object().unwrap().len(),
        1,
        "the prompt and nothing else"
    );
    let res = &v1["components"]["schemas"]["PromptHelpResponse"];
    assert_eq!(res["required"], json!(["state"]));
    assert!(res["properties"].get("suggestion").is_some());
    assert!(res["properties"].get("state").is_some());

    let internal = doc("openapi-internal.json");
    assert!(internal["paths"].get("/v1/prompt-help").is_none());
    assert!(
        internal["components"]["schemas"]
            .get("PromptHelpRequest")
            .is_none()
    );
}
