//! Issues 567, 21 and 757 (protocol 1.84.0): the stage declares the wire members of four features before it serves them. A start that sets
//! a member the stage did not serve yet, the check of such a start and a run list filtered by `externalRef` (and, until issue 21 built the
//! cost totals, a call of `GET /v1/costs`) are answered 422 with a code of their own and one sentence that names the member; nothing is
//! written for them. A start that sets none of them is answered as before, and its stored request is byte for byte one of protocol 1.83.0.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body() -> Value {
    json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    })
}

fn with(member: &str, value: Value) -> Value {
    let mut b = body();
    b[member] = value;
    b
}

async fn send(
    w: &World,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    b: &str,
) -> (u16, Value) {
    let mut r = request(ME, method, path, query, b);
    r.headers.insert("idempotency-key".into(), "k-567".into());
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

/// A UTC time a day from now in the Wait state's form: a first start the schedule's check takes (at most 364 days ahead).
fn tomorrow() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    harness_protocol::common::rfc3339_of_unix(i64::try_from(now / 60 * 60 + 86_400).unwrap())
}

/// The start members the stage declared before it served them, each with a value its check takes and the 422 code it had while it was not
/// served. All three are served now; the codes and the sentences
/// stay in `planned::not_served`.
fn members() -> [(&'static str, Value, &'static str); 3] {
    [
        ("tags", json!(["topic:billing"]), "tags-not-served"),
        (
            "schedule",
            json!({"firstAt": tomorrow(), "everyS": 86400}),
            "schedule-not-served",
        ),
        (
            "externalRef",
            json!({"kind": "jira", "key": "SHOP-142"}),
            "external-ref-not-served",
        ),
    ]
}

#[tokio::test]
async fn i567_a_start_that_sets_the_served_ticket_key_is_no_422() {
    let ticket = json!({"kind": "jira", "key": "SHOP-142"});
    let w = World::new();
    let (status, v) = send(
        &w,
        "POST",
        "/v1/direct/runs/check",
        &[],
        &with("externalRef", ticket.clone()).to_string(),
    )
    .await;
    assert_ne!(status, 422, "{v}");
    assert_ne!(v["code"], "external-ref-not-served", "{v}");
    untouched(&w);
    let (status, v) = send(
        &w,
        "POST",
        "/v1/direct/runs",
        &[],
        &with("externalRef", ticket).to_string(),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(w.runs.lock().unwrap().len(), 1, "the run was created");
}

#[tokio::test]
async fn i567_a_start_that_sets_a_declared_member_is_served_and_never_its_not_served_422() {
    for (member, value, code) in members() {
        let w = World::new();
        let (status, v) = send(
            &w,
            "POST",
            "/v1/direct/runs",
            &[],
            &with(member, value).to_string(),
        )
        .await;
        assert_ne!(status, 422, "{member}: {v}");
        assert_ne!(v["code"], code, "{member}: {v}");
        assert!(
            (200..300).contains(&status),
            "{member} is served: {status} {v}"
        );
    }
}

#[tokio::test]
async fn i567_the_check_of_such_a_start_is_served_and_writes_nothing() {
    for (member, value, code) in members() {
        let w = World::new();
        let (status, v) = send(
            &w,
            "POST",
            "/v1/direct/runs/check",
            &[],
            &with(member, value).to_string(),
        )
        .await;
        assert_ne!(status, 422, "{member}: {v}");
        assert_ne!(v["code"], code, "{member}: {v}");
        untouched(&w);
    }
}

/// Issue 21: the cost totals run serves `GET /v1/costs` (`tests/i21_costs_route.rs`), so the 422 `costs-not-served` of the raise is gone:
/// the route answers a `CostsResponse` and is never the not-served code. Its other method is still refused.
#[tokio::test]
async fn i567_the_costs_route_is_served_and_never_costs_not_served() {
    let w = World::new();
    let (status, v) = send(&w, "GET", "/v1/costs", &[], "").await;
    assert_eq!(status, 200, "{v}");
    assert_ne!(v["code"], "costs-not-served", "{v}");
    serde_json::from_value::<harness_protocol::api::v1::CostsResponse>(v.clone()).unwrap();
    let (status, v) = send(&w, "POST", "/v1/costs", &[], "").await;
    assert_eq!(status, 405, "{v}");
}

#[tokio::test]
async fn i567_the_run_list_filtered_by_external_ref_is_422_and_the_plain_list_is_not() {
    let w = World::new();
    let (status, v) = send(
        &w,
        "GET",
        "/v1/runs",
        &[("externalRef", "jira:SHOP-142")],
        "",
    )
    .await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "external-ref-not-served", "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("externalRef"),
        "{v}"
    );
    let (status, v) = send(&w, "GET", "/v1/runs", &[], "").await;
    assert_eq!(status, 200, "{v}");
}

#[tokio::test]
async fn i567_a_plain_start_is_answered_as_before_and_stores_the_request_of_1_83_0() {
    let w = World::new();
    let (status, v) = send(&w, "POST", "/v1/direct/runs", &[], &body().to_string()).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap();
    let stored =
        String::from_utf8(w.objects.lock().unwrap()[&s3::request_key(run)].clone()).unwrap();
    assert_eq!(
        stored,
        format!(
            "{{\"prompt\":\"Add percent_change(a, b) with tests\",\"target\":{{\"mode\":\"s3-only\"}},\"model\":\"{SONNET}\",\"rules\":[]}}"
        )
    );
    // An empty list of tags is no member: the same stored bytes, and the same run for the same key.
    let (status, again) = send(
        &w,
        "POST",
        "/v1/direct/runs",
        &[],
        &with("tags", json!([])).to_string(),
    )
    .await;
    assert_eq!(status, 201, "{again}");
    assert_eq!(again["runId"], v["runId"]);
}

#[tokio::test]
async fn i567_a_member_that_breaks_its_check_is_the_check_s_400_and_writes_nothing() {
    for (member, value, want) in [
        ("tags", json!(["label:billing"]), "tags:"),
        (
            "schedule",
            json!({"firstAt": "2030-01-01 09:00:00Z", "everyS": 86400}),
            "schedule.firstAt",
        ),
        (
            "externalRef",
            json!({"kind": "Jira", "key": "SHOP-142"}),
            "externalRef.kind",
        ),
    ] {
        let w = World::new();
        let (status, v) = send(
            &w,
            "POST",
            "/v1/direct/runs",
            &[],
            &with(member, value).to_string(),
        )
        .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("invalid-request")),
            "{member}: {v}"
        );
        assert!(
            v["message"].as_str().unwrap().contains(want),
            "{member}: {v}"
        );
        untouched(&w);
    }
    let w = World::new();
    let (status, v) = send(&w, "GET", "/v1/runs", &[("externalRef", "SHOP-142")], "").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("bad-request")),
        "{v}"
    );
}

/// The protocol crate cannot depend on ham-core, so `planned::check_start_tags` holds a copy of the rules of a typed tag: the copy keeps
/// ham-core's constants and agrees with `ham_core::runtag::grammar::check_stored` (origin `User`) on every sample.
#[test]
fn i567_the_tag_check_of_the_protocol_is_the_rule_of_ham_core() {
    use ham_core::runtag::grammar::{KINDS, Origin, RAW_MAX, STATUS_WORDS, WORD_MAX, check_stored};
    use harness_protocol::planned::{
        MAX_START_TAGS, TAG_KINDS, TAG_RAW_MAX, TAG_STATUS_WORDS, TAG_WORD_MAX, check_start_tags,
    };
    assert_eq!(MAX_START_TAGS, ham_core::runtag::MAX_USER);
    assert_eq!(TAG_KINDS, KINDS);
    assert_eq!(TAG_RAW_MAX, RAW_MAX);
    assert_eq!(TAG_WORD_MAX, WORD_MAX);
    assert_eq!(TAG_STATUS_WORDS, STATUS_WORDS);
    let long_value = format!("topic:{}", ["abcdefg"; 6].join("-"));
    let samples = [
        "topic:billing",
        "project:shop-front",
        "tech:rust",
        "tech:aws-s3",
        "topic:a-b-c-d-e-f",
        "topic:a-b-c-d-e-f-g",
        "billing",
        "label:billing",
        "topic:",
        "topic:Billing",
        "topic:bill_ing",
        "topic:-billing",
        "topic:bill--ing",
        "topic:abcdefghijklmnop",
        "topic:abcdefghijklmnopq",
        "topic:verified",
        "topic:not-tested",
        "topic:done",
        "topic:in-progress",
        "topic:caf\u{e9}",
        "topic:https://x",
        "topic:bill\u{7}",
        long_value.as_str(),
    ];
    for tag in samples {
        let protocol = check_start_tags(&[tag.to_string()]).is_ok();
        let core = check_stored(tag, Origin::User).is_ok();
        assert_eq!(
            protocol, core,
            "{tag:?}: protocol {protocol}, ham-core {core}"
        );
    }
}
