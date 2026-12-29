//! Issue 1527: a run is delivered before its clean-checkout test report runs. The members that carry it between the parts: the start's query word
//! `reportAfter`, `RunItem.reportAfter`, the invocation's `reportAfter`, `reportFollows` of turn-complete, the route `report-complete`, the
//! report's token, record and end on the Turn item, and `AgentItem.reportOpen`. Each is left out when absent, so a body of 1.93.0 is written
//! back as it was.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::{DirectInvocationRequest, TestReport, TestReportStatus};
use harness_protocol::export::all_schemas;
use harness_protocol::image_rows::{row_of, this_build, unread_invocation};
use harness_protocol::store::{AgentItem, RunItem, TurnItem};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

const RUN: &str = "01M9ZT3B7K2QW5XE8RJ4NC6V0A";

/// `body` as `T` writes it back, with `members` added.
fn back<T: Serialize + DeserializeOwned>(body: &Value, members: Value) -> Value {
    let mut v = body.clone();
    for (k, x) in members.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::to_value(serde_json::from_value::<T>(v).unwrap()).unwrap()
}

/// `T` keeps `members`, and names none of them for a body that has none.
fn carries<T: Serialize + DeserializeOwned>(body: Value, members: Value) {
    let plain = back::<T>(&body, json!({}));
    let with = back::<T>(&body, members.clone());
    for (k, x) in members.as_object().unwrap() {
        assert_eq!(&with[k], x, "{k} is kept");
        assert!(plain.get(k).is_none(), "{k} is left out when absent");
    }
}

fn invocation() -> Value {
    let key_id = ["AS", "IA", "EXAMPLEEXAMPLE"].concat();
    json!({
        "kind": "direct", "runId": RUN, "agentId": "direct", "turn": 1, "runtimeSessionId": format!("{RUN}-direct-g00000001"),
        "credentials": {"Version": 1, "AccessKeyId": key_id, "SecretAccessKey": "s", "SessionToken": "t", "Expiration": "2026-12-16T18:10:00Z"},
        "nonce": "n", "region": "us-east-1", "internalApiUrl": "https://abc.execute-api.us-east-1.amazonaws.com/direct", "engine": "cline",
        "model": {"id": "m", "region": "us-east-1", "contextTokens": 200000, "maxOutputTokens": 64000, "protocol": "converse"},
        "request": {"uri": "s3://b/runs/r/input/request.json", "sha256": "ab".repeat(32)},
        "repo": {"kind": "s3Bundle", "uri": "s3://b/runs/r/input/repo.bundle"}, "timeoutS": 600, "snapshotEveryS": 600
    })
}

#[test]
fn i1527_the_invocation_says_report_after_only_to_an_image_that_reads_it() {
    let mut asked = invocation();
    asked["reportAfter"] = json!(true);
    let read = serde_json::from_value::<DirectInvocationRequest>(asked.clone());
    assert!(read.is_ok(), "the invocation takes reportAfter: {read:?}");
    carries::<DirectInvocationRequest>(invocation(), json!({"reportAfter": true}));
    assert_eq!(
        unread_invocation(&asked, this_build()),
        Vec::<String>::new()
    );
    assert_eq!(
        unread_invocation(&asked, row_of("1.93.0").unwrap()),
        ["reportAfter"]
    );
}

#[test]
fn i1527_the_end_of_a_turn_and_the_items_carry_the_report_that_follows() {
    let pin = json!({"sha256": "ab".repeat(32), "versionId": "v1"});
    carries::<TurnCompleteRequest>(
        json!({"runId": RUN, "agentId": "direct", "turn": 1, "finishReason": "end_turn"}),
        json!({"reportFollows": true}),
    );
    carries::<TurnItem>(
        json!({"runId": RUN, "agentId": "direct", "n": 1, "taskTokenCiphertext": "c", "startedAt": "2026-12-28T00:00:00Z",
               "rulesDigest": "", "version": 1}),
        json!({"reportTokenCiphertext": "c2", "reportPin": pin, "reportEndedAt": "2026-12-28T00:05:00Z"}),
    );
    carries::<AgentItem>(
        json!({"runId": RUN, "agentId": "direct", "taskId": "direct", "attempt": 1, "runtimeArn": "a", "runtimeSessionId": "s", "generation": 1,
               "engine": "cline", "engineVersion": "1", "transport": "acp", "modelId": "m", "pool": "direct", "status": "running", "version": 1}),
        json!({"reportOpen": true}),
    );
    carries::<RunItem>(
        json!({"runId": RUN, "ownerPrincipalArn": "o", "promptSha256": "p", "target": {"mode": "s3-only"}, "status": "active",
               "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-12-28T00:00:00Z", "version": 1}),
        json!({"reportAfter": true}),
    );
}

#[test]
fn i1527_the_contract_names_the_route_and_the_query_word() {
    let all: std::collections::BTreeMap<&str, Value> = all_schemas().into_iter().collect();
    let route = &all["openapi-internal.json"]["paths"]["/internal/report-complete"]["post"];
    assert_eq!(route["operationId"], "completeReport");
    let start = &all["openapi-v1.json"]["paths"]["/v1/direct/runs"]["post"]["parameters"];
    let names: Vec<&Value> = start
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["name"])
        .collect();
    assert!(names.contains(&&json!("reportAfter")), "{names:?}");
}

/// The report's status is `not_run`, the word an older client reads, and its reason names the command that shows the result. No text gives a result.
#[test]
fn i1527_a_zip_made_before_the_report_says_so_and_names_the_command() {
    let why = format!(
        "this zip was made before the report was ready; `ham pull {RUN}` downloads the zip with the report once it is stored"
    );
    let report = TestReport::without_steps(
        RUN,
        &"b".repeat(40),
        TestReportStatus::NotRun,
        Some(why.clone()),
    );
    let summary = report.summary();
    assert_eq!(
        summary.sentence(),
        format!("The clean-checkout test report is not in this zip: {why}.")
    );
    assert_eq!(summary.claim(), None);
}
