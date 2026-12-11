//! `POST /v1/direct/runs` with the `testCommand` member: the run's own test command file for the clean-checkout test report, in the form
//! of `.ham/test-command`. The one check (`check_test_command`) that `ham` and the worker also call refuses a file the report could not
//! run as written with a 400 `invalid-test-command` that names the line and the rule, before anything is written. A good member is stored
//! as sent, so the worker reads exactly the user's lines, and a request without the member is stored without it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body(test_command: Option<&str>) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    });
    if let Some(t) = test_command {
        b["testCommand"] = json!(t);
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

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

fn stored(w: &World, run_id: &str) -> StartDirectRunRequest {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
}

#[tokio::test]
async fn i1069_a_test_command_file_the_report_cannot_run_is_refused_and_nothing_is_written() {
    for (i, (text, words)) in [
        (
            "setup: uv sync --frozen\n",
            "the test command file names no test command",
        ),
        (
            "pytest -q\nsetup:\n",
            "line 2 of the test command file names no command",
        ),
        (
            "pytest\t-q\n",
            "line 1 of the test command file holds a control character",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let w = World::new();
        let (status, v) = start(&w, &format!("k-{i}"), &body(Some(text))).await;
        assert_eq!(status, 400, "{v}");
        assert_eq!(v["code"], "invalid-test-command", "{v}");
        let message = v["message"].as_str().unwrap();
        assert!(message.contains(words), "{message}");
        untouched(&w);
    }
}

#[tokio::test]
async fn i1278_a_file_of_18_test_commands_is_stored_as_sent_and_one_over_the_step_bound_is_refused()
{
    use harness_protocol::direct::MAX_REPORT_STEPS;
    let mut sent = String::from("setup: uv sync --frozen\n");
    for i in 0..18 {
        sent.push_str(&format!("uv run --frozen pytest -q tests/part{i}\n"));
    }
    let w = World::new();
    let (status, v) = start(&w, "k-18", &body(Some(&sent))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert_eq!(
        stored(&w, run_id).test_command.as_deref(),
        Some(sent.as_str())
    );

    let over = "pytest -q\n".repeat(MAX_REPORT_STEPS + 1);
    let w = World::new();
    let (status, v) = start(&w, "k-over", &body(Some(&over))).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "invalid-test-command", "{v}");
    assert_eq!(
        v["message"].as_str().unwrap(),
        format!(
            "the test command file names {} commands; the report runs at most {MAX_REPORT_STEPS}: that many outputs of the default length fill one report, which the worker and the service hold in memory, so no setting raises the bound",
            MAX_REPORT_STEPS + 1
        )
    );
    untouched(&w);
}

#[tokio::test]
async fn i1069_a_good_member_is_stored_as_sent_and_a_request_without_it_is_stored_without_it() {
    let sent = "# the acceptance tests\nsetup: uv sync --frozen\nuv run --frozen --no-sync python -m pytest -q tests/test_a.py\n";
    let w = World::new();
    let (status, v) = start(&w, "k-good", &body(Some(sent))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert_eq!(stored(&w, run_id).test_command.as_deref(), Some(sent));

    let w = World::new();
    let (status, v) = start(&w, "k-none", &body(None)).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert_eq!(stored(&w, run_id).test_command, None);
    let text = {
        let g = w.objects.lock().unwrap();
        String::from_utf8_lossy(&g[&s3::request_key(run_id)]).to_string()
    };
    assert!(!text.contains("testCommand"), "{text}");
}

#[tokio::test]
async fn i1069_a_retry_keeps_the_test_command_file_of_the_blocked_run() {
    let sent =
        "setup: uv sync --frozen\nuv run --frozen --no-sync python -m pytest -q tests/test_a.py\n";
    let w = World::new();
    let (status, v) = start(&w, "k-retry", &body(Some(sent))).await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&id).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    let mut r = request(ME, "POST", &format!("/v1/runs/{id}/retry"), &[], "{}");
    r.headers
        .insert("idempotency-key".into(), format!("retry-{id}"));
    let out = control_api::handler::handle(r, &deps(&w)).await;
    assert_eq!(out.status, 201, "{}", out.body);
    let v: Value = serde_json::from_str(&out.body).unwrap();
    let new = v["runId"].as_str().unwrap();
    assert_ne!(new, id);
    assert_eq!(stored(&w, new).test_command.as_deref(), Some(sent));
}
