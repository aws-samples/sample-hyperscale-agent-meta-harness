//! Issue 1281: control-api's side of the model a run may use. A start whose model is outside the request's approved list (`allowedModels`)
//! is 422 `model-not-allowed` in one sentence that names the model and the list, and nothing is written. A message that asks for a model
//! (`SendMessageRequest.model`) is checked against the run's stored request: a model outside its approved list is 422 `model-not-allowed`,
//! one that is not a route of the run is 422 `model-not-a-route`, each in one sentence and with nothing stored. A message without a model,
//! and a start without a list, are as before. The switch of an approved route, over the real ledger, is in `tests/messages.rs` (`i1281_`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, agent_item, deps, request, run_item};
use harness_protocol::model_choice::{MODEL_NOT_A_ROUTE, MODEL_NOT_ALLOWED, not_allowed_sentence};
use harness_protocol::store::s3;
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000012S7";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";

fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

async fn call(w: &World, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let mut r = request(ME, method, path, &[], &body.to_string());
    r.headers.insert("idempotency-key".into(), "k-1281".into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn start_body(model: &str, allowed: &[&str]) -> Value {
    let mut b = json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": model, "rules": []});
    if !allowed.is_empty() {
        b["allowedModels"] = json!(allowed);
    }
    b
}

fn stored_request(w: &World) -> Value {
    let o = w.objects.lock().unwrap();
    let (_, b) = o
        .iter()
        .find(|(k, _)| k.ends_with("input/request.json"))
        .unwrap();
    serde_json::from_slice(b).unwrap()
}

/// An active run of ME on Opus whose stored request holds `allowed`, with a live direct agent that takes messages.
fn working(w: &World, allowed: &[&str]) {
    w.add_run(run_item(
        RUN,
        ME,
        "active",
        "2026-12-10T08:00:00Z",
        json!({"mode": "s3-only"}),
    ));
    w.put_object(
        &s3::request_key(RUN),
        start_body(OPUS, allowed).to_string().into_bytes(),
    );
    let mut a = agent_item(RUN, OPUS, "running");
    a.harness_controls = vec!["message.next".into(), "message.now".into()];
    w.agents.lock().unwrap().push(a);
}

async fn say(w: &World, n: u32, model: Option<&str>) -> (u16, Value) {
    let mut b = json!({"messageId": mid(n), "text": "Go on with the parser."});
    if let Some(m) = model {
        b["model"] = json!(m);
    }
    call(w, "POST", &format!("/v1/runs/{RUN}/messages"), &b).await
}

fn one_sentence(s: &str) {
    assert!(
        s.ends_with('.') && !s.contains(". ") && !s.contains('\n'),
        "{s}"
    );
}

#[tokio::test]
async fn i1281_a_start_outside_its_approved_list_is_refused_in_one_sentence_and_writes_nothing() {
    let w = World::new();
    let (status, v) = call(
        &w,
        "POST",
        "/v1/direct/runs",
        &start_body(SOL, &[OPUS, SONNET]),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some(MODEL_NOT_ALLOWED)),
        "{v}"
    );
    let words = v["message"].as_str().unwrap();
    assert_eq!(
        words,
        not_allowed_sentence(SOL, &[OPUS.into(), SONNET.into()])
    );
    one_sentence(words);
    assert!(w.runs.lock().unwrap().is_empty());
    assert!(w.objects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1281_a_start_on_its_approved_list_is_stored_with_the_list_and_one_without_a_list_as_before()
 {
    let w = World::new();
    let (status, v) = call(
        &w,
        "POST",
        "/v1/direct/runs",
        &start_body(OPUS, &[OPUS, SONNET]),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(stored_request(&w)["allowedModels"], json!([OPUS, SONNET]));
    let w2 = World::new();
    let (status, _) = call(&w2, "POST", "/v1/direct/runs", &start_body(OPUS, &[])).await;
    assert_eq!(status, 201);
    let stored = stored_request(&w2);
    assert!(stored.get("allowedModels").is_none(), "{stored}");
}

#[tokio::test]
async fn i1281_a_message_for_a_model_outside_the_list_is_refused_in_one_sentence_and_stores_nothing()
 {
    let w = World::new();
    working(&w, &[OPUS]);
    let (status, v) = say(&w, 1, Some(SOL)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some(MODEL_NOT_ALLOWED)),
        "{v}"
    );
    let words = v["message"].as_str().unwrap();
    assert_eq!(words, not_allowed_sentence(SOL, &[OPUS.into()]));
    one_sentence(words);
    assert!(w.controls.lock().unwrap().is_empty(), "no control was put");
}

#[tokio::test]
async fn i1281_a_message_for_a_model_that_is_no_route_of_the_run_is_refused_in_one_sentence() {
    let w = World::new();
    working(&w, &[]);
    let (status, v) = say(&w, 1, Some("us.example.no-such-model")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some(MODEL_NOT_A_ROUTE)),
        "{v}"
    );
    one_sentence(v["message"].as_str().unwrap());
    assert!(w.controls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1281_a_message_without_a_model_puts_no_control() {
    let w = World::new();
    working(&w, &[OPUS]);
    let (status, v) = say(&w, 1, None).await;
    assert_eq!(status, 503, "the admission of this world: {v}");
    assert!(w.controls.lock().unwrap().is_empty());
}

// ---- review of issue 1281: the branches of the model checks no test reached ----------------------------------------------------

/// A start whose approved list breaks the one list check (a repeat, an id no model has) is 400 `invalid-allowed-models` and writes nothing.
#[tokio::test]
async fn dnew_r45bcov_a_start_with_a_list_that_breaks_the_check_is_400_and_writes_nothing() {
    for list in [vec![OPUS, OPUS], vec!["opus 5.5"]] {
        let w = World::new();
        let (status, v) = call(&w, "POST", "/v1/direct/runs", &start_body(OPUS, &list)).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("invalid-allowed-models")),
            "{list:?}: {v}"
        );
        assert!(w.runs.lock().unwrap().is_empty());
        assert!(w.objects.lock().unwrap().is_empty());
    }
}

/// The stored request of the run cannot be read: an object that is not a request, and no object, are 422 `stored-request-unreadable` in
/// one sentence; a store that does not answer is 503 with the words of a safe retry. Nothing is stored in either case.
#[tokio::test]
async fn dnew_r45bcov_a_message_whose_stored_request_cannot_be_read_stores_nothing() {
    let w = World::new();
    working(&w, &[]);
    w.put_object(&s3::request_key(RUN), b"not a request".to_vec());
    let (status, v) = say(&w, 1, Some(SONNET)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some("stored-request-unreadable")),
        "{v}"
    );
    one_sentence(v["message"].as_str().unwrap());
    w.objects.lock().unwrap().clear();
    let (status, v) = say(&w, 2, Some(SONNET)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some("stored-request-unreadable")),
        "{v}"
    );
    w.objects_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, v) = say(&w, 3, Some(SONNET)).await;
    assert_eq!(status, 503, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap_or_default()
            .contains("same message id"),
        "{v}"
    );
    assert!(w.controls.lock().unwrap().is_empty());
}

/// A model that is a route of the run passes both checks: the run's own model, its other profile and a model of the stage's list for it.
/// The admission of this world is the ledger's 503 (the world keeps no ledger), which is past the checks: no 422.
#[tokio::test]
async fn dnew_r45bcov_a_message_for_a_route_of_the_run_passes_the_model_checks() {
    for model in [OPUS, "global.anthropic.claude-opus-5-5", SONNET] {
        let w = World::new();
        working(&w, &[]);
        let (status, v) = say(&w, 1, Some(model)).await;
        assert_eq!(
            status, 503,
            "{model}: the checks passed and the ledger was asked: {v}"
        );
        assert!(w.controls.lock().unwrap().is_empty(), "{model}");
    }
}

/// A message whose model is no model id is 400 `bad-input` before the run is read, and stores nothing.
#[tokio::test]
async fn dnew_r45bcov_a_message_whose_model_is_no_id_is_400() {
    let w = World::new();
    working(&w, &[]);
    let (status, v) = say(&w, 1, Some("opus 5.5")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("bad-input")),
        "{v}"
    );
    assert!(w.controls.lock().unwrap().is_empty());
}

// ---- issue 1502: the Region of a run is chosen at its start and stays ------------------------------------------------------------

/// The run of [`working`], started in eu-west-1, which is no inference Region, so no row of the shipped list can have it.
fn working_elsewhere(w: &World, allowed: &[&str]) {
    working(w, allowed);
    let mut request = start_body(OPUS, allowed);
    request["modelRegion"] = json!("eu-west-1");
    w.put_object(&s3::request_key(RUN), request.to_string().into_bytes());
    let inputs = json!({"modelRegion": "eu-west-1"});
    let mut runs = w.runs.lock().unwrap();
    runs.get_mut(RUN).unwrap().start_inputs = Some(serde_json::from_value(inputs).unwrap());
}

fn names_the_region_and_the_models(status: u16, v: &Value) {
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some(MODEL_NOT_A_ROUTE)),
        "{v}"
    );
    let words = v["message"].as_str().unwrap();
    one_sentence(words);
    assert!(
        words.contains(SONNET)
            && words.contains("eu-west-1")
            && words.contains(&format!("({OPUS})")),
        "{words}"
    );
}

#[tokio::test]
async fn i1502_a_message_for_a_model_with_no_route_in_the_region_of_the_run_is_refused() {
    let w = World::new();
    working_elsewhere(&w, &[]);
    let (status, v) = say(&w, 1, Some(SONNET)).await;
    names_the_region_and_the_models(status, &v);
    assert!(w.controls.lock().unwrap().is_empty(), "no control was put");
}

#[tokio::test]
async fn i1502_an_answer_with_a_model_with_no_route_in_the_region_of_the_run_is_refused() {
    let ask = mid(9);
    let body = json!({"requestId": ask, "action": "try_model", "model": SONNET});
    for elsewhere in [true, false] {
        let w = World::new();
        if elsewhere {
            working_elsewhere(&w, &[]);
        } else {
            working(&w, &[]);
        }
        let mut q = chat_support::question(RUN, &ask, "2026-12-10T08:01:00Z");
        if let harness_protocol::envelope::Payload::Inline { value } = &mut q.payload {
            value["expiresAt"] = json!("2099-12-10T08:31:00Z");
        }
        w.add_events([q]);
        let (status, v) = call(&w, "POST", &format!("/v1/runs/{RUN}/input"), &body).await;
        if elsewhere {
            names_the_region_and_the_models(status, &v);
        } else {
            assert_eq!(status, 202, "a model of the Region is taken: {v}");
        }
        assert_eq!(w.controls.lock().unwrap().is_empty(), elsewhere);
    }
}

/// The routes of a session are those of its start: a model that its open question offers is taken, whatever the list of a later deploy says.
#[tokio::test]
async fn i1502_an_answer_with_a_model_the_question_offers_is_taken() {
    let ask = mid(9);
    let w = World::new();
    working_elsewhere(&w, &[]);
    let mut q = chat_support::question(RUN, &ask, "2026-12-10T08:01:00Z");
    if let harness_protocol::envelope::Payload::Inline { value } = &mut q.payload {
        value["expiresAt"] = json!("2099-12-10T08:31:00Z");
        value["models"] = json!([{"id": SONNET}]);
    }
    w.add_events([q]);
    let body = json!({"requestId": ask, "action": "try_model", "model": SONNET});
    let (status, v) = call(&w, "POST", &format!("/v1/runs/{RUN}/input"), &body).await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(w.controls.lock().unwrap().len(), 1);
}

/// A failed read of the stored request stores nothing: a stored answer would take the place of the one the user sends next.
#[tokio::test]
async fn i1502_an_answer_whose_model_cannot_be_checked_is_not_stored() {
    let ask = mid(9);
    let w = World::new();
    working_elsewhere(&w, &[]);
    let mut q = chat_support::question(RUN, &ask, "2026-12-10T08:01:00Z");
    if let harness_protocol::envelope::Payload::Inline { value } = &mut q.payload {
        value["expiresAt"] = json!("2099-12-10T08:31:00Z");
    }
    w.add_events([q]);
    *w.key_down.lock().unwrap() = Some(s3::request_key(RUN));
    let body = json!({"requestId": ask, "action": "try_model", "model": SONNET});
    let (status, v) = call(&w, "POST", &format!("/v1/runs/{RUN}/input"), &body).await;
    assert_eq!(status, 503, "{v}");
    assert!(w.controls.lock().unwrap().is_empty());
}

/// A run that names no Region is in the first of its model's row, and the sentence names only models that its approved list holds.
#[tokio::test]
async fn i1502_the_refusal_names_the_first_region_and_the_approved_models_alone() {
    let (w, asked) = (World::new(), "us.example.no-such-model");
    working(&w, &[OPUS, asked]);
    let (status, v) = say(&w, 1, Some(asked)).await;
    assert_eq!((status, v["code"].as_str()), (422, Some(MODEL_NOT_A_ROUTE)));
    let words = v["message"].as_str().unwrap();
    one_sentence(words);
    assert!(
        words.contains("in us-east-1 (") && words.contains(OPUS),
        "{words}"
    );
    assert!(!words.contains(SONNET) && !words.contains(SOL), "{words}");
}
