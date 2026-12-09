//! Issue 1245: one watch per session of a coordinator. A start that names a session (`watchSession`, protocol 1.82.0) registers the run on
//! the stage: the Run item keeps the name, and the run's summary carries it with the transitions a reader acknowledged (`watchAcks`).
//! `POST /v1/runs/{runId}/watch/ack` records one acknowledgment on the Run item, once, under the owner check of every run route. A retry
//! and a resume keep the session (the new run joins it) and start with no acknowledgment. The stand-in behind `Store`, `Blobs` and
//! `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, OTHER, SONNET, World, deps, get, post, request};
use harness_protocol::goal::ResumeMode;
use harness_protocol::store::{RunItem, s3};
use serde_json::{Value, json};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";
/// Two transition ids of the form the watch hands out (the ULID of the record a transition comes from).
const T1: &str = "01M5A2R7K3000000000000000A";
const T2: &str = "01M5A2R7K3000000000000000B";

fn body(session: Option<&str>) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"}, "model": SONNET, "rules": []
    });
    if let Some(s) = session {
        b["watchSession"] = json!(s);
    }
    b
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

async fn started(w: &World, key: &str, session: Option<&str>) -> String {
    let (status, v) = start(w, key, &body(session)).await;
    assert_eq!(status, 201, "{v}");
    v["runId"].as_str().unwrap().to_string()
}

/// The Run item as the table holds it, as JSON.
fn item(w: &World, run: &str) -> Value {
    serde_json::to_value(w.runs.lock().unwrap().get(run).unwrap()).unwrap()
}

fn stored(w: &World, run: &str) -> Value {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run)]).unwrap()
}

async fn ack_as(w: &World, caller: &str, run: &str, session: &str, id: &str) -> (u16, Value) {
    let b = json!({"session": session, "transitionId": id}).to_string();
    let (status, v, logs) = post(w, caller, &format!("/v1/runs/{run}/watch/ack"), &[], &b).await;
    let all = format!("{v} {}", logs.join(" "));
    // The answer and the log name no account, ARN or link: no part of the caller's ARN, the account the stand-in stage runs in included.
    let account = chat_support::ME.split(':').nth(4).unwrap();
    for word in ["arn:", account, "https://"] {
        assert!(!all.contains(word), "{word} in {all}");
    }
    (status, v)
}

async fn ack(w: &World, run: &str, session: &str, id: &str) -> (u16, Value) {
    ack_as(w, ME, run, session, id).await
}

/// Sets one attribute of the stored Run item, as another writer of the table would.
fn set_attribute(w: &World, run: &str, name: &str, value: Value) {
    let mut runs = w.runs.lock().unwrap();
    let mut v = serde_json::to_value(&runs[run]).unwrap();
    v[name] = value;
    runs.insert(
        run.to_string(),
        serde_json::from_value::<RunItem>(v).unwrap(),
    );
}

#[tokio::test]
async fn i1245_a_start_with_a_session_is_stored_and_named_by_its_summary() {
    let w = World::new();
    let run = started(&w, "k-s1", Some("s1")).await;
    assert_eq!(stored(&w, &run)["watchSession"], json!("s1"));
    assert_eq!(item(&w, &run)["watchSession"], json!("s1"));
    assert!(
        item(&w, &run).get("watchAcks").is_none(),
        "{}",
        item(&w, &run)
    );
    let (status, list) = get(&w, ME, "/v1/runs", &[]).await;
    assert_eq!(status, 200, "{list}");
    let row = list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == run.as_str())
        .unwrap()
        .clone();
    assert_eq!(row["watchSession"], json!("s1"), "{row}");
    let (status, detail) = get(&w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["summary"]["watchSession"], json!("s1"), "{detail}");

    // A start without the member: nothing of it is stored and the summary is the one every earlier client read.
    let plain = started(&w, "k-plain", None).await;
    let text = {
        let g = w.objects.lock().unwrap();
        String::from_utf8_lossy(&g[&s3::request_key(&plain)]).to_string()
    };
    assert!(!text.contains("watchSession"), "{text}");
    let (_, detail) = get(&w, ME, &format!("/v1/runs/{plain}"), &[]).await;
    assert!(detail["summary"].get("watchSession").is_none(), "{detail}");
    assert!(detail["summary"].get("watchAcks").is_none(), "{detail}");
}

#[tokio::test]
async fn i1245_a_session_name_the_rule_refuses_is_400_and_nothing_is_written() {
    let long = "a".repeat(65);
    for bad in [
        "",
        "S1",
        "-s1",
        ".s1",
        "s 1",
        "s1/x",
        "s\u{e9}",
        long.as_str(),
    ] {
        let w = World::new();
        let (status, v) = start(&w, "k-bad", &body(Some(bad))).await;
        assert_eq!(status, 400, "{bad:?}: {v}");
        assert_eq!(v["code"], "invalid-request", "{bad:?}: {v}");
        let message = v["message"].as_str().unwrap();
        assert!(
            message.contains("1 to 64 characters") && message.contains("watchSession"),
            "{message}"
        );
        assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
        assert!(w.started.lock().unwrap().is_empty(), "no execution started");
        assert_eq!(w.count("blob_put"), 0, "no blob was written");
    }
    // The longest name and every kind of character the rule allows.
    let w = World::new();
    for (i, good) in ["a".repeat(64), "0.coord_main-2".to_string()]
        .iter()
        .enumerate()
    {
        let run = started(&w, &format!("k-good-{i}"), Some(good)).await;
        assert_eq!(item(&w, &run)["watchSession"], json!(good));
    }
}

#[tokio::test]
async fn i1245_an_ack_is_recorded_once_and_a_repeat_answers_that_it_was_known() {
    let w = World::new();
    let run = started(&w, "k-ack", Some("s1")).await;
    let (status, v) = ack(&w, &run, "s1", T1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v,
        json!({"runId": run, "session": "s1", "transitionId": T1, "recorded": true, "acks": [T1]})
    );
    // The same id again: stored once.
    let (status, v) = ack(&w, &run, "s1", T1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["recorded"], json!(false), "{v}");
    assert_eq!(v["acks"], json!([T1]), "{v}");
    // Another id joins it; acknowledging one never removes another.
    let (status, v) = ack(&w, &run, "s1", T2).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["acks"], json!([T1, T2]), "{v}");
    assert_eq!(item(&w, &run)["watchAcks"], json!([T1, T2]));
    let (_, detail) = get(&w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(detail["summary"]["watchAcks"], json!([T1, T2]), "{detail}");
    assert_eq!(detail["summary"]["watchSession"], json!("s1"), "{detail}");
}

#[tokio::test]
async fn i1245_an_ack_is_refused_for_another_callers_run_a_run_without_the_session_and_a_bad_id() {
    let w = World::new();
    let watched = started(&w, "k-w", Some("s1")).await;
    let plain = started(&w, "k-p", None).await;
    // Another caller's run reads as absent, as on every run route.
    let (status, v) = ack_as(&w, OTHER, &watched, "s1", T1).await;
    assert_eq!(status, 404, "{v}");
    assert_eq!(v["code"], "not-found", "{v}");
    // A run that names no session, and a run of another session.
    for (run, session) in [(&plain, "s1"), (&watched, "s2")] {
        let (status, v) = ack(&w, run, session, T1).await;
        assert_eq!(status, 409, "{v}");
        assert_eq!(v["code"], "not-watched", "{v}");
    }
    // A transition id that is no ULID, and a body the route does not take.
    let (status, v) = ack(&w, &watched, "s1", "not-a-ulid").await;
    assert_eq!(status, 400, "{v}");
    let (status, v, _) = post(
        &w,
        ME,
        &format!("/v1/runs/{watched}/watch/ack"),
        &[],
        &json!({"session": "s1", "transitionId": T1, "extra": 1}).to_string(),
    )
    .await;
    assert_eq!(status, 400, "{v}");
    assert!(
        item(&w, &watched).get("watchAcks").is_none(),
        "nothing was recorded: {}",
        item(&w, &watched)
    );
    assert!(item(&w, &plain).get("watchAcks").is_none());
    // The route takes POST only.
    let (status, v) = get(&w, ME, &format!("/v1/runs/{watched}/watch/ack"), &[]).await;
    assert_eq!(status, 405, "{v}");
}

#[tokio::test]
async fn i1245_a_run_holds_at_most_256_acks() {
    let w = World::new();
    let run = started(&w, "k-full", Some("s1")).await;
    let ids: Vec<String> = (0..256).map(chat_support::ulid).collect();
    set_attribute(&w, &run, "watchAcks", json!(ids));
    let (status, v) = ack(&w, &run, "s1", &chat_support::ulid(999)).await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(v["code"], "watch-acks-full", "{v}");
    // An id already among them is still known.
    let (status, v) = ack(&w, &run, "s1", &ids[7]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["recorded"], json!(false), "{v}");
    assert_eq!(item(&w, &run)["watchAcks"].as_array().unwrap().len(), 256);
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

async fn new_run_of(w: &World, route: &str, run: &str) -> String {
    let mut r = request(ME, "POST", &format!("/v1/runs/{run}/{route}"), &[], "{}");
    r.headers
        .insert("idempotency-key".into(), format!("{route}-{run}"));
    let out = control_api::handler::handle(r, &deps(w)).await;
    assert_eq!(out.status, 201, "{}", out.body);
    serde_json::from_str::<Value>(&out.body).unwrap()["runId"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn i1245_a_retry_and_a_resume_keep_the_session_and_start_with_no_acks() {
    let w = World::new();
    // A blocked run of the session, acknowledged once, is retried.
    let blocked = started(&w, "k-b", Some("s1")).await;
    let (status, v) = ack(&w, &blocked, "s1", T1).await;
    assert_eq!(status, 200, "{v}");
    w.runs.lock().unwrap().get_mut(&blocked).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    let retried = new_run_of(&w, "retry", &blocked).await;
    assert_eq!(item(&w, &retried)["watchSession"], json!("s1"));
    assert!(item(&w, &retried).get("watchAcks").is_none());
    assert_eq!(stored(&w, &retried)["watchSession"], json!("s1"));

    // A paused run of the session, acknowledged once, is resumed.
    let paused = started(&w, "k-p", Some("s1")).await;
    let (status, v) = ack(&w, &paused, "s1", T2).await;
    assert_eq!(status, 200, "{v}");
    {
        let mut runs = w.runs.lock().unwrap();
        let run = runs.get_mut(&paused).unwrap();
        run.status = serde_json::from_value(json!("paused")).unwrap();
        run.status_reason = Some("total_time: the run used the total time it was given".into());
        run.resume_mode = Some(ResumeMode::FollowUp);
    }
    w.put_object(&s3::verified_bundle_key(&paused), bundle(HEAD, &paused));
    let resumed = new_run_of(&w, "resume", &paused).await;
    assert_eq!(item(&w, &resumed)["watchSession"], json!("s1"));
    assert!(item(&w, &resumed).get("watchAcks").is_none());
    // The earlier runs keep their acknowledgments.
    assert_eq!(item(&w, &blocked)["watchAcks"], json!([T1]));
    assert_eq!(item(&w, &paused)["watchAcks"], json!([T2]));
}

/// Review of issue 1245, LOW (a): the session of the ack body is checked first, with the rule of every name: a bad name is 400 before the
/// run's own session is compared, and no answer repeats it.
#[tokio::test]
async fn i1245_a_bad_session_name_in_the_ack_body_is_400_and_never_echoed() {
    let w = World::new();
    let watched = started(&w, "k-w", Some("s1")).await;
    let plain = started(&w, "k-p", None).await;
    for run in [&watched, &plain] {
        for bad in ["", "S1", "s x", "<b>x</b>", "s1\nlog: forged"] {
            let (status, v) = ack(&w, run, bad, T1).await;
            assert_eq!(status, 400, "{bad:?}: {v}");
            assert_eq!(v["code"], "bad-request", "{bad:?}: {v}");
            let message = v["message"].as_str().unwrap();
            assert_eq!(
                message,
                format!(
                    "session: {}",
                    harness_protocol::session_watch::WATCH_SESSION_RULE
                ),
                "{bad:?}"
            );
            if !bad.is_empty() {
                assert!(!message.contains(bad), "the name is not echoed: {message}");
            }
        }
    }
    // The name is checked before the transition id: a body with both wrong names the session.
    let (status, v) = ack(&w, &watched, "S1", "not-a-ulid").await;
    assert_eq!(status, 400, "{v}");
    assert!(v["message"].as_str().unwrap().contains("session"), "{v}");
    assert!(item(&w, &watched).get("watchAcks").is_none());
}
