//! Issue 1365: `POST /v1/direct/runs` with the commit a run must start from (protocol 1.89.0): `requiredBaseSha`, 40 lowercase hex
//! characters beside `baseRef`, from `ham ... --base <branch>@<commit>`. The member is refused with a 400 `invalid-base` that names it,
//! before anything is written, when it is no full lowercase commit, comes without `baseRef`, beside a target other than an existing
//! repository, beside `continueFrom` (a follow-up starts from the head an earlier run delivered) or beside `schedule` (each later run of a
//! series starts from the branch as it is then). A good member is stored in the request as sent and on the Run item, and the run's summary
//! names it. A resume continues from the delivered head, so it drops the member with `baseRef`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, get, request};
use harness_protocol::goal::ResumeMode;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const REPO: &str = "cc:hamh-e2e-app";
const SHA: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const HEAD: &str = "4c1e0b9a8d7f6e5d4c3b2a1908f7e6d5c4b3a291";
const BASE: &str = "1111111111111111111111111111111111111111";

fn body(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "repo", "repo": REPO},
        "baseRef": "main",
        "model": SONNET,
        "rules": []
    });
    for (k, v) in extra.as_object().unwrap() {
        if v.is_null() {
            b.as_object_mut().unwrap().remove(k);
        } else {
            b[k] = v.clone();
        }
    }
    b
}

async fn post(w: &World, path: &str, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

fn stored(w: &World, run_id: &str) -> Value {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
}

fn in_days(days: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    harness_protocol::common::rfc3339_of_unix(i64::try_from(now / 60 * 60).unwrap() + days * 86_400)
}

#[tokio::test]
async fn i1365_a_member_the_start_cannot_take_is_refused_with_invalid_base_and_nothing_is_written()
{
    for (i, (extra, words)) in [
        (json!({"requiredBaseSha": SHA.to_uppercase()}), "40 lowercase hex"),
        (json!({"requiredBaseSha": &SHA[..12]}), "40 lowercase hex"),
        (json!({"requiredBaseSha": SHA, "baseRef": null}), "needs baseRef"),
        (
            json!({"requiredBaseSha": SHA, "target": {"mode": "s3-only"}, "baseRef": null}),
            "existing repository",
        ),
        (
            json!({"requiredBaseSha": SHA, "target": {"mode": "new-repo", "repo": "cc:hamh-e2e-new-20261214"}}),
            "existing repository",
        ),
        (
            json!({"requiredBaseSha": SHA, "baseRef": null, "continueFrom": {"runId": "01K6A0000000000000000000S7"}}),
            "continueFrom",
        ),
        (
            json!({"requiredBaseSha": SHA, "schedule": {"firstAt": in_days(1), "everyS": 86_400}}),
            "schedule",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let w = World::new();
        w.allow(REPO);
        let (status, v) = post(&w, "/v1/direct/runs", &format!("k-{i}"), &body(extra)).await;
        assert_eq!((status, v["code"].as_str()), (400, Some("invalid-base")), "{i}: {v}");
        let message = v["message"].as_str().unwrap();
        assert!(message.contains("requiredBaseSha"), "{i}: {message}");
        assert!(message.contains(words), "{i}: {words:?} not in {message}");
        untouched(&w);
    }
}

#[tokio::test]
async fn i1365_a_good_member_is_stored_on_the_request_and_the_run_and_the_summary_names_it() {
    let w = World::new();
    w.allow(REPO);
    let (status, v) = post(
        &w,
        "/v1/direct/runs",
        "k-good",
        &body(json!({"requiredBaseSha": SHA})),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap().to_string();
    let kept = stored(&w, &run_id);
    assert_eq!(kept["requiredBaseSha"], SHA, "{kept}");
    assert_eq!(kept["baseRef"], "main", "{kept}");
    assert_eq!(
        w.runs.lock().unwrap()[&run_id].required_base_sha.as_deref(),
        Some(SHA)
    );
    let (status, one) = get(&w, ME, &format!("/v1/runs/{run_id}"), &[]).await;
    assert_eq!(status, 200, "{one}");
    assert_eq!(one["summary"]["requiredBaseSha"], SHA, "{one}");
    assert_eq!(one["summary"]["baseRef"], "main", "{one}");
}

#[tokio::test]
async fn i1365_a_request_without_the_member_stores_none_and_the_summary_names_none() {
    let w = World::new();
    w.allow(REPO);
    let (status, v) = post(&w, "/v1/direct/runs", "k-none", &body(json!({}))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap().to_string();
    assert!(stored(&w, &run_id).get("requiredBaseSha").is_none());
    assert_eq!(w.runs.lock().unwrap()[&run_id].required_base_sha, None);
    let (_, one) = get(&w, ME, &format!("/v1/runs/{run_id}"), &[]).await;
    assert!(one["summary"].get("requiredBaseSha").is_none(), "{one}");
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

#[tokio::test]
async fn i1365_a_resume_continues_from_the_delivered_head_and_drops_the_member() {
    let w = World::new();
    w.allow(REPO);
    let (status, v) = post(
        &w,
        "/v1/direct/runs",
        "k-first",
        &body(json!({"requiredBaseSha": SHA})),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    {
        let mut runs = w.runs.lock().unwrap();
        let run = runs.get_mut(&id).unwrap();
        run.status = serde_json::from_value(json!("paused")).unwrap();
        run.status_reason = Some("total_time: the run used the total time it was given".into());
        run.resume_mode = Some(ResumeMode::FollowUp);
        run.slice = Some(2);
    }
    w.put_object(&s3::verified_bundle_key(&id), bundle(HEAD, &id));
    let (status, v) = post(
        &w,
        &format!("/v1/runs/{id}/resume"),
        &format!("resume-{id}"),
        &json!({}),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    let s = stored(&w, &new);
    assert!(s.get("requiredBaseSha").is_none(), "{s}");
    assert!(s.get("baseRef").is_none(), "{s}");
    assert_eq!(s["continueFrom"]["headSha"], HEAD, "{s}");
    assert_eq!(w.runs.lock().unwrap()[&new].required_base_sha, None);
}

/// A retry of a blocked run starts again from the request it was started with, so the pin goes with it and is checked again: a branch
/// that moved blocks the retry at its stage too.
#[tokio::test]
async fn i1365_a_retry_keeps_the_required_commit_on_the_request_and_the_run() {
    let w = World::new();
    w.allow(REPO);
    let (status, v) = post(
        &w,
        "/v1/direct/runs",
        "k-blocked",
        &body(json!({"requiredBaseSha": SHA})),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&id).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    let (status, v) = post(
        &w,
        &format!("/v1/runs/{id}/retry"),
        &format!("retry-{id}"),
        &json!({}),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    assert_ne!(new, id);
    let s = stored(&w, &new);
    assert_eq!(s["requiredBaseSha"], SHA, "{s}");
    assert_eq!(s["baseRef"], "main", "{s}");
    assert_eq!(
        w.runs.lock().unwrap()[&new].required_base_sha.as_deref(),
        Some(SHA)
    );
}
