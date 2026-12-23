//! Issue 1490: work that exists keeps its model across a change of the default. A resume and a retry start the request the service stored, so the
//! new run is on the engine and the model of the run it continues, whatever the default is today; a stored request holds a full id, never `latest`
//! or an alias; and a stored request on a model that needs AWS data review without the agreement is refused in the words of a fresh start.
//! These tests pin what the service does already.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, deps, request};
use harness_protocol::goal::ResumeMode;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_56: &str = "us.anthropic.claude-opus-5-6";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

fn body(model: &str, engine: Option<&str>) -> Value {
    let mut b = json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": model, "rules": []});
    if let Some(e) = engine {
        b["engine"] = json!(e);
    }
    if model == OPUS_56 {
        b["providerSharing"] = json!(true);
    }
    b
}

async fn post(w: &World, path: &str, key: &str, b: &str) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], b);
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (out.status, serde_json::from_str(&out.body).unwrap())
}

fn stored(w: &World, run: &str) -> Value {
    serde_json::from_slice(&w.objects.lock().unwrap()[&s3::request_key(run)]).unwrap()
}

/// A run of the real handler that ended `status`, with a delivered head.
async fn ended(w: &World, status: &str, b: &Value) -> String {
    let (code, v) = post(w, "/v1/direct/runs", "k-start", &b.to_string()).await;
    assert_eq!(code, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    let mut runs = w.runs.lock().unwrap();
    let run = runs.get_mut(&id).unwrap();
    run.status = serde_json::from_value(json!(status)).unwrap();
    run.resume_mode = Some(ResumeMode::FollowUp);
    drop(runs);
    let mut bundle =
        format!("# v2 git bundle\n{HEAD} refs/heads/harness/{id}\n\nPACK").into_bytes();
    bundle.extend(std::iter::repeat_n(7u8, 3000));
    w.put_object(&s3::verified_bundle_key(&id), bundle);
    id
}

#[tokio::test]
async fn i1490d_a_resume_and_a_retry_keep_the_engine_and_the_model_of_the_stored_request() {
    // Claude Sonnet 5.5 was the default until this release, Claude Opus 5.5 is it now, and Claude Opus 5.6 needs the agreement the request holds.
    for (status, route) in [
        ("paused", "resume"),
        ("stalled", "resume"),
        ("blocked", "retry"),
    ] {
        for engine in [None, Some("opencode")] {
            for model in [SONNET, OPUS, OPUS_56] {
                let w = World::new();
                let id = ended(&w, status, &body(model, engine)).await;
                let (code, v) = post(&w, &format!("/v1/runs/{id}/{route}"), "k-again", "").await;
                assert_eq!(code, 201, "{route} {model} {engine:?}: {v}");
                let s = stored(&w, v["runId"].as_str().unwrap());
                assert_eq!(s["model"], json!(model), "{route} {engine:?}");
                assert_eq!(
                    s.get("engine").and_then(Value::as_str),
                    engine,
                    "{route} {model}"
                );
            }
        }
    }
}

#[tokio::test]
async fn i1490d_a_stored_opus_5_6_without_the_agreement_is_refused_and_never_moved() {
    for (status, route) in [("paused", "resume"), ("blocked", "retry")] {
        let w = World::new();
        let id = ended(&w, status, &body(OPUS_56, None)).await;
        let mut s = stored(&w, &id);
        s.as_object_mut().unwrap().remove("providerSharing");
        w.put_object(&s3::request_key(&id), s.to_string().into_bytes());
        let before = w.runs.lock().unwrap().len();
        let (code, v) = post(&w, &format!("/v1/runs/{id}/{route}"), "k-again", "").await;
        assert_eq!(
            (code, v["code"].as_str()),
            (400, Some("provider-sharing-required")),
            "{v}"
        );
        assert_eq!(w.runs.lock().unwrap().len(), before, "no run was started");
    }
}

#[tokio::test]
async fn i1490d_latest_and_an_alias_are_never_stored() {
    for word in ["latest", "opus", "opus-5.6", "sonnet"] {
        let w = World::new();
        let (code, v) = post(&w, "/v1/direct/runs", "k-1", &body(word, None).to_string()).await;
        assert_eq!(
            (code, v["code"].as_str()),
            (422, Some("unknown-model")),
            "{word}: {v}"
        );
        assert!(w.runs.lock().unwrap().is_empty(), "{word}");
    }
}
