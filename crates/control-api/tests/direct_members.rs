//! `POST /v1/direct/runs` with the start-request members of package REQ1: `goal`, `research` and `thirdParty`,
//! and `attachments`.
//!
//! A member of the wrong type or with an unknown key is a 400 `bad-request` before anything is written (the request type refuses unknown
//! members). The attachments pass the one validator (`harness_protocol::direct::check_attachments`) that `ham` and agentd also call, so a bad
//! attachment is a 400 `invalid-attachments` with the words of the validator and never its content. A good member is stored as sent, so the
//! worker (agentd) and run-session read exactly what the user asked for.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{Attachment, GoalOptions, check_attachments};
use harness_protocol::research::{ResearchOptions, ThirdPartyMode};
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

fn stored_text(w: &World, run_id: &str) -> String {
    let g = w.objects.lock().unwrap();
    String::from_utf8(g[&s3::request_key(run_id)].clone()).unwrap()
}

// ---- goal, research, thirdParty ----------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_goal_research_and_third_party_members_are_stored_as_sent() {
    let w = World::new();
    let mut b = body();
    b["goal"] = json!({"enabled": false});
    b["research"] = json!({"enabled": false});
    b["thirdParty"] = json!("allow");
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
    let s = stored(&w, v["runId"].as_str().unwrap());
    assert_eq!(s.goal, Some(GoalOptions::OFF));
    assert_eq!(s.research, Some(ResearchOptions { enabled: false }));
    assert_eq!(s.third_party, Some(ThirdPartyMode::Allow));
}

#[tokio::test]
async fn a_request_without_the_members_stores_the_bytes_it_always_did() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body()).await;
    assert_eq!(status, 201, "{v}");
    let text = stored_text(&w, v["runId"].as_str().unwrap());
    for member in ["goal", "research", "thirdParty", "attachments"] {
        assert!(!text.contains(member), "{member} in {text}");
    }
    // An explicit empty list is the same request: the same stored bytes, and a retry with either form is one run.
    let (status, again) = start(&w, "k-1", &with("attachments", json!([]))).await;
    assert_eq!(status, 201, "{again}");
    assert_eq!(again["runId"], v["runId"]);
}

#[tokio::test]
async fn a_member_of_the_wrong_type_or_with_an_unknown_key_is_a_400_and_nothing_is_written() {
    let cases = [
        ("goal", json!("off")),
        ("goal", json!({"enabled": "no"})),
        ("goal", json!({})),
        ("goal", json!({"enabled": false, "rounds": 3})),
        ("research", json!({"enabled": "false"})),
        ("research", json!({})),
        ("research", json!(false)),
        ("research", json!({"enabled": false, "provider": "tavily"})),
        ("thirdParty", json!("maybe")),
        ("thirdParty", json!(true)),
        ("thirdParty", json!("ALLOW")),
        ("attachments", json!("notes.md")),
        ("attachments", json!([{"name": "a.md"}])),
        (
            "attachments",
            json!([{"name": "a.md", "sha256": "x", "size": 1, "content": "x", "path": "/etc/hosts"}]),
        ),
    ];
    for (member, value) in cases {
        let w = World::new();
        let (status, v) = start(&w, "k-1", &with(member, value.clone())).await;
        assert_eq!(status, 400, "{member} {value}: {v}");
        assert_eq!(v["code"], "bad-request", "{member} {value}: {v}");
        untouched(&w);
    }
}

// ---- attachments --------------------------------------------------------------------------------------------------------------

fn items() -> Vec<Attachment> {
    vec![
        Attachment::new("api-notes.md", "The API takes a page token.\n"),
        Attachment::new("data.csv", "a,b\n1,2\n"),
    ]
}

#[tokio::test]
async fn good_attachments_are_stored_whole() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &with("attachments", json!(items()))).await;
    assert_eq!(status, 201, "{v}");
    let s = stored(&w, v["runId"].as_str().unwrap());
    assert_eq!(s.attachments, items());
    assert_eq!(check_attachments(&s.attachments), Ok(()));
}

#[tokio::test]
async fn every_bad_attachment_is_400_with_the_validators_words_and_nothing_is_written() {
    type Edit = Box<dyn Fn(&mut Vec<Attachment>)>;
    let cases: Vec<(&str, Edit)> = vec![
        ("bad_name", Box::new(|a| a[0].name = "../escape.md".into())),
        ("bad_name", Box::new(|a| a[0].name = "my notes.md".into())),
        (
            "duplicate_name",
            Box::new(|a| a[1].name = "API-NOTES.md".into()),
        ),
        // Issue 1432 (protocol 1.91.0): an empty file is valid, so it is no case of this list.
        ("sha_mismatch", Box::new(|a| a[0].sha256 = "00".repeat(32))),
        ("size_mismatch", Box::new(|a| a[0].size += 1)),
        ("nul", Box::new(|a| a[0] = Attachment::new("n.md", "a\0b"))),
    ];
    for (want, edit) in cases {
        let w = World::new();
        let mut a = items();
        edit(&mut a);
        let expected = check_attachments(&a).unwrap_err();
        assert_eq!(
            expected.problem.code(),
            want,
            "the case is the problem it names"
        );
        let (status, v) = start(&w, "k-1", &with("attachments", json!(a))).await;
        assert_eq!(status, 400, "{want}: {v}");
        assert_eq!(v["code"], "invalid-attachments", "{want}: {v}");
        assert_eq!(v["message"], expected.to_string(), "{want}");
        untouched(&w);
    }
}

// Issue 1074: a file that is not text travels as base64 (protocol 1.69.0). The service stores the item as sent, and an item whose content
// does not decode is a 400 with the validator's words and never the content.
#[tokio::test]
async fn i1074_a_base64_attachment_is_stored_whole_and_one_that_does_not_decode_is_400() {
    let w = World::new();
    let good = vec![Attachment::binary("data.parquet", b"PAR1\x00\xff")];
    let (status, v) = start(&w, "k-1", &with("attachments", json!(good))).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap();
    assert_eq!(stored(&w, run).attachments, good);
    let text: Value = serde_json::from_str(&stored_text(&w, run)).unwrap();
    assert_eq!(text["attachments"][0]["encoding"], "base64");

    let w = World::new();
    let mut bad = good.clone();
    bad[0].content = "not base64!".into();
    let expected = check_attachments(&bad).unwrap_err();
    assert_eq!(expected.problem.code(), "bad_base64");
    let (status, v) = start(&w, "k-1", &with("attachments", json!(bad))).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "invalid-attachments", "{v}");
    assert_eq!(v["message"], expected.to_string());
    assert!(!v.to_string().contains("not base64!"), "{v}");
    untouched(&w);
}

#[tokio::test]
async fn b776_attachments_over_the_old_caps_are_stored_whole() {
    // The old limits were 32 files, 256 KiB a file and 2 MiB in all; the request as a whole is held to the platform's bound instead.
    let w = World::new();
    let many: Vec<Attachment> = (0..40)
        .map(|i| Attachment::new(&format!("f{i}.txt"), &"x".repeat(100 * 1024)))
        .collect();
    let big = Attachment::new("big.txt", &"y".repeat(1024 * 1024));
    let all: Vec<Attachment> = many.into_iter().chain([big]).collect();
    let (status, v) = start(&w, "k-1", &with("attachments", json!(all))).await;
    assert_eq!(status, 201, "{v}");
    let s = stored(&w, v["runId"].as_str().unwrap());
    assert_eq!(s.attachments, all);
}

#[tokio::test]
async fn the_refusal_never_repeats_the_content_of_the_file() {
    let w = World::new();
    let mut a = items();
    a[0].size += 7;
    let (status, v) = start(&w, "k-1", &with("attachments", json!(a))).await;
    assert_eq!(status, 400, "{v}");
    let text = v.to_string();
    assert!(text.contains("api-notes.md"), "{text}");
    assert!(!text.contains("page token"), "{text}");
    untouched(&w);
}

// Issues 1130 and 1138: the resumes on the chosen route after the engine's own idle timeout (`idleTimeoutRetries`). A count from 0 to the
// most is stored as sent; a count above the most is a 400 that names the member, the count and the bounds, and nothing is written.
#[tokio::test]
async fn i1130_the_idle_timeout_retries_are_stored_as_sent_and_a_count_above_the_most_is_400() {
    use harness_protocol::direct::{DEFAULT_IDLE_TIMEOUT_RETRIES, MAX_IDLE_TIMEOUT_RETRIES};
    for n in [0, DEFAULT_IDLE_TIMEOUT_RETRIES, MAX_IDLE_TIMEOUT_RETRIES] {
        let w = World::new();
        let (status, v) = start(&w, "k-1", &with("idleTimeoutRetries", json!(n))).await;
        assert_eq!(status, 201, "{n}: {v}");
        let run = v["runId"].as_str().unwrap();
        assert_eq!(stored(&w, run).idle_timeout_retries, Some(n));
        let text: Value = serde_json::from_str(&stored_text(&w, run)).unwrap();
        assert_eq!(text["idleTimeoutRetries"], json!(n));
    }
    let w = World::new();
    let too_many = MAX_IDLE_TIMEOUT_RETRIES + 1;
    let (status, v) = start(&w, "k-1", &with("idleTimeoutRetries", json!(too_many))).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "bad-request", "{v}");
    let m = v["message"].as_str().unwrap();
    assert!(
        m.starts_with(&format!("idleTimeoutRetries is {too_many};")),
        "{m}"
    );
    assert!(
        m.contains(&format!("it must be 0 to {MAX_IDLE_TIMEOUT_RETRIES}")),
        "{m}"
    );
    assert!(
        m.contains(&format!(
            "leaving it out means {DEFAULT_IDLE_TIMEOUT_RETRIES}"
        )),
        "{m}"
    );
    untouched(&w);
}

#[tokio::test]
async fn i1130_a_request_without_the_member_is_stored_without_it() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body()).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap();
    assert_eq!(stored(&w, run).idle_timeout_retries, None);
    assert!(!stored_text(&w, run).contains("idleTimeoutRetries"));
}

// Issue 1145: a run the stage holds and starts itself. A request with `startWhen` writes the run as every start does, with the condition
// on the Run item, and starts the hold execution named after the run in place of the run machine's; the stored request object holds no
// `startWhen`, so the worker reads the bytes of the same run started at once.
fn held(w: &World) -> Vec<(String, Value)> {
    w.held.lock().unwrap().clone()
}

#[tokio::test]
async fn i1145_a_run_with_a_time_is_held_and_the_run_machine_is_not_started() {
    let w = World::new();
    let (status, v) = start(
        &w,
        "k-1",
        &with("startWhen", json!({"at": "2026-12-04T09:00:00Z"})),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(v["status"], "active", "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert!(
        w.started.lock().unwrap().is_empty(),
        "the run machine waits"
    );
    assert_eq!(
        held(&w),
        vec![(run.clone(), json!({"runId": run, "hold": {"checks": 0}}))]
    );
    let item = w.runs.lock().unwrap()[&run].clone();
    assert_eq!(
        item.start_when.as_ref().and_then(|c| c.at.as_deref()),
        Some("2026-12-04T09:00:00Z")
    );
    assert!(
        !stored_text(&w, &run).contains("startWhen"),
        "the worker's request holds no condition"
    );
    assert_eq!(stored(&w, &run).start_when, None);
    assert_eq!(
        control_api::handler::run_summary(item.clone()).start_when,
        item.start_when
    );
}

#[tokio::test]
async fn i1145_a_run_after_another_is_held_and_the_named_run_must_be_the_callers() {
    let w = World::new();
    let (_, a) = start(&w, "k-a", &body()).await;
    let a = a["runId"].as_str().unwrap().to_string();
    let (status, v) = start(&w, "k-b", &with("startWhen", json!({"afterRun": a}))).await;
    assert_eq!(status, 201, "{v}");
    let b = v["runId"].as_str().unwrap().to_string();
    assert_eq!(
        *w.started.lock().unwrap(),
        vec![a.clone()],
        "only the first run started"
    );
    assert_eq!(held(&w).len(), 1);
    assert_eq!(held(&w)[0].0, b);
    // A run nobody has (a made-up id) reads as absent, as on every run route: 404, and nothing is written.
    let w = World::new();
    let (status, v) = start(
        &w,
        "k-c",
        &with(
            "startWhen",
            json!({"afterRun": "01K6A0000000000000000000S7"}),
        ),
    )
    .await;
    assert_eq!(status, 404, "{v}");
    untouched(&w);
    assert!(held(&w).is_empty());
}

#[tokio::test]
async fn i1145_the_same_key_starts_the_same_hold_and_another_condition_is_another_request() {
    let w = World::new();
    let b = with("startWhen", json!({"at": "2026-12-04T09:00:00Z"}));
    let (s1, v1) = start(&w, "k-1", &b).await;
    let (s2, v2) = start(&w, "k-1", &b).await;
    assert_eq!((s1, s2), (201, 201), "{v1} {v2}");
    assert_eq!(v1["runId"], v2["runId"]);
    let h = held(&w);
    assert_eq!(
        h.len(),
        2,
        "the repeat starts the hold of the same name with the same input again"
    );
    assert_eq!(h[0], h[1]);
    assert!(w.started.lock().unwrap().is_empty());
    let (s3, v3) = start(
        &w,
        "k-1",
        &with("startWhen", json!({"at": "2026-12-05T09:00:00Z"})),
    )
    .await;
    assert_eq!(s3, 422, "{v3}");
    assert_eq!(v3["code"], "idempotency-key-reused", "{v3}");
}

#[tokio::test]
async fn i1145_a_condition_of_the_wrong_shape_is_400_and_nothing_is_written() {
    for (cond, words) in [
        (
            json!({"at": "2026-12-04T09:00:00Z", "afterRun": "01K6A0000000000000000000S7"}),
            "exactly one of at and afterRun",
        ),
        (json!({}), "exactly one of at and afterRun"),
        (
            json!({"at": "2026-12-04T09:00:00+00:00"}),
            "2026-12-04T09:00:00Z",
        ),
        (json!({"at": "2999-01-01T00:00:00Z"}), "364 days"),
        (json!({"afterRun": "run-1"}), "afterRun"),
    ] {
        let w = World::new();
        let (status, v) = start(&w, "k-1", &with("startWhen", cond.clone())).await;
        assert_eq!(status, 400, "{cond}: {v}");
        assert_eq!(v["code"], "bad-request", "{cond}: {v}");
        assert!(
            v["message"].as_str().unwrap().contains(words),
            "{cond}: {v}"
        );
        untouched(&w);
        assert!(held(&w).is_empty());
    }
}

#[tokio::test]
async fn i1145_a_time_that_has_passed_is_no_refusal_and_a_run_without_a_condition_starts_as_before()
{
    let w = World::new();
    let (status, v) = start(
        &w,
        "k-1",
        &with("startWhen", json!({"at": "2020-01-01T00:00:00Z"})),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(held(&w).len(), 1);
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body()).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert_eq!(*w.started.lock().unwrap(), vec![run.clone()]);
    assert!(held(&w).is_empty());
    assert_eq!(w.runs.lock().unwrap()[&run].start_when, None);
}

#[test]
fn i1145_the_summary_keeps_the_condition_while_the_run_waits_and_after_it_never_started() {
    let item = |status: &str| -> harness_protocol::store::RunItem {
        serde_json::from_value(json!({
            "runId": "01K6A0000000000000000000S7", "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
            "target": {"mode": "s3-only"}, "status": status, "phase": "planning", "enginePolicyVersion": 0,
            "createdAt": "2026-12-04T00:00:00Z", "version": 1, "startWhen": {"afterRun": "01K6A0000000000000000000S8"}
        }))
        .unwrap()
    };
    let shown = control_api::handler::run_summary(item("active")).start_when;
    assert_eq!(
        shown.and_then(|c| c.after_run).as_deref(),
        Some("01K6A0000000000000000000S8")
    );
    // Only the write that launches a held run takes its condition off, so on a run that has ended the condition says it never started.
    for status in ["cleared", "blocked"] {
        assert_eq!(
            control_api::handler::run_summary(item(status))
                .start_when
                .and_then(|c| c.after_run)
                .as_deref(),
            Some("01K6A0000000000000000000S8"),
            "{status}"
        );
    }
    let mut started = item("blocked");
    started.start_when = None;
    assert_eq!(control_api::handler::run_summary(started).start_when, None);
}

// Issue 1145: the hold machine is the run machine's neighbour by name, as the CDK app names both from the stage's prefix.
#[test]
fn i1145_the_hold_machine_is_named_beside_the_run_machine() {
    let run = "arn:aws:states:us-east-1:123456789012:stateMachine:hamh-direct-run";
    assert_eq!(
        control_api::aws::hold_machine_arn(run).as_deref(),
        Some("arn:aws:states:us-east-1:123456789012:stateMachine:hamh-direct-hold")
    );
    assert_eq!(
        control_api::aws::hold_machine_arn(
            "arn:aws:states:us-east-1:123456789012:stateMachine:other"
        ),
        None
    );
}

// Issue 1145: the hold's pause before its next look is the pause this service's refusal of a start under a deploy asks for.
#[test]
fn i1145_the_holds_pause_is_the_refusals_retry_after() {
    assert_eq!(
        i64::from(control_api::admission::RETRY_AFTER_S),
        harness_protocol::direct::HOLD_LOOK_AGAIN_S
    );
}

// Issue 1145: the defaults of an execution client without the hold machine: it holds no run, and it has no hold to stop.
#[tokio::test]
async fn i1145_a_client_without_the_hold_machine_holds_no_run_and_stops_no_hold() {
    use control_api::handler::Execution;
    struct Plain;
    impl Execution for Plain {
        async fn start(&self, _: &str, _: &Value) -> Result<(), control_api::handler::StoreError> {
            Ok(())
        }
    }
    let e = Plain
        .start_hold("01K6A0000000000000000000S7", &json!({}))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("cannot hold a run"), "{e}");
    Plain
        .stop_hold("01K6A0000000000000000000S7", "cancelled")
        .await
        .unwrap();
}
