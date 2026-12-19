//! Issue 1283 (protocol 1.85.0): the measured use beside a model's tokens-per-minute quota (`ModelQuota.use`) and the route of the account's
//! limits (`GET /v1/limits`, `listLimits`, [`LimitsResponse`]). Each member is optional and left out when absent, so a row of 1.84.0 reads and
//! writes byte for byte; the frozen line of 1.85.0 follows the line of 1.84.0, which stays as it was.
#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::V1_ROUTES;
use harness_protocol::api::v1::ModelRow;
use harness_protocol::limits::{
    AGENTCORE_SERVICE_CODE, LimitsResponse, SESSION_RATE_QUOTA_CODE, SESSIONS_QUOTA_CODE,
    TPM_USE_METRIC, TPM_USE_NAMESPACE, UseState,
};
use serde_json::{Value, json};

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

/// A row with the quota of 1.84.0.
fn row_1_84() -> Value {
    json!({
        "id": "us.zai.glm-5.3", "name": "GLM 5.3", "vendor": "zai", "alias": "glm", "protocol": "converse", "region": "us-east-1",
        "contextTokens": 1_048_576, "maxOutputTokens": 128_000, "selectable": true, "default": false,
        "tpmQuota": {"code": "L-4A544964", "account": "123456789012", "region": "us-east-1", "state": "available", "value": 2_000_000u64}
    })
}

#[test]
fn i1283_the_protocol_is_1_90_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.90.0");
    let docs = docs();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.90.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.90.0");
}

#[test]
fn i1283_a_quota_without_the_measured_use_reads_and_writes_as_in_1_84_0() {
    let row: ModelRow = serde_json::from_value(row_1_84()).unwrap();
    assert_eq!(serde_json::to_value(&row).unwrap(), row_1_84());
}

#[test]
fn i1283_the_measured_use_rides_on_the_quota_with_its_source_both_ways() {
    let source = format!(
        "CloudWatch {TPM_USE_NAMESPACE} {TPM_USE_METRIC} (ModelId us.zai.glm-5.3), us-east-1, account 123456789012"
    );
    for used in [
        json!({"state": "read", "tokensPerMinute": 1_250_000u64, "windowMinutes": 15, "source": source}),
        json!({"state": "unread", "windowMinutes": 15, "source": source, "reason": "CloudWatch refused the read (AccessDenied)"}),
    ] {
        let mut v = row_1_84();
        v["tpmQuota"]["use"] = used.clone();
        let row: ModelRow = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&row).unwrap(), v, "{used}");
    }
    let mut bad = row_1_84();
    bad["tpmQuota"]["use"] = json!({"state": "maybe", "windowMinutes": 15, "source": "x"});
    assert!(serde_json::from_value::<ModelRow>(bad).is_err());
}

#[test]
fn i1283_the_limits_answer_names_each_limit_its_use_and_the_throttled_runs() {
    let wire = json!({
        "limits": [
            {"kind": "sessions", "service": AGENTCORE_SERVICE_CODE, "code": SESSIONS_QUOTA_CODE, "account": "123456789012",
             "region": "us-west-2", "state": "read", "value": 5000,
             "inUse": {"state": "read", "count": 3, "source": "CloudWatch AWS/Bedrock-AgentCore ActiveSessionCount (Service AgentCore.Runtime)"}},
            {"kind": "session-starts", "service": AGENTCORE_SERVICE_CODE, "code": SESSION_RATE_QUOTA_CODE,
             "account": "123456789012", "region": "us-west-2", "state": "unread", "reason": "the read was throttled (TooManyRequestsException)"}
        ],
        "throttled": [{"runId": "01M9HJ4MXA2C2HD88HD7G2MC0K", "model": "us.anthropic.claude-opus-5-5", "retries": 2, "session": 1,
                       "lastAt": "2026-12-11T05:03:00Z"}],
        "partial": true
    });
    let a: LimitsResponse = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&a).unwrap(), wire);
    assert_eq!(a.limits[1].state, UseState::Unread);
    let empty: LimitsResponse =
        serde_json::from_value(json!({"limits": [], "throttled": []})).unwrap();
    assert_eq!(
        serde_json::to_value(&empty).unwrap(),
        json!({"limits": [], "throttled": []})
    );
}

#[test]
fn i1283_the_route_is_in_the_table_and_the_openapi_document() {
    assert!(
        V1_ROUTES
            .iter()
            .any(|r| (r.method, r.path, r.operation_id) == ("GET", "/v1/limits", "listLimits")),
        "the route table holds GET /v1/limits"
    );
    let v1 = &docs()["openapi-v1.json"];
    let get = &v1["paths"]["/v1/limits"]["get"];
    assert_eq!(get["operationId"], "listLimits", "{get}");
    let response = get["responses"]["200"]["content"]["application/json"]["schema"]["$ref"]
        .as_str()
        .unwrap_or_default();
    assert!(response.ends_with("/LimitsResponse"), "{response}");
    let quota = &v1["components"]["schemas"]["ModelQuota"];
    assert!(quota["properties"]["use"].is_object(), "{quota}");
    let required: Vec<&str> = quota["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        !required.contains(&"use"),
        "the member is optional: {required:?}"
    );
}

/// Issue 1283: the quota of new AgentCore runtime sessions is `L-8EE2AEA2` ("Rate of new Runtime session creation",
/// read with ListServiceQuotas in the stage's service by the review); `L-0B3AF7ED` names no quota. The kind of that limit says no period: the
/// limit carries the unit and the period Service Quotas answered for it, both optional.
#[test]
fn dnew_r48fix_the_session_creation_quota_is_l_8ee2aea2_with_its_own_unit_and_period() {
    use harness_protocol::limits::LimitKind;
    assert_eq!(SESSION_RATE_QUOTA_CODE, "L-8EE2AEA2");
    assert_eq!(
        SESSIONS_QUOTA_CODE, "L-3E5722B2",
        "the active-session quota is right"
    );
    assert_eq!(
        serde_json::to_value(LimitKind::SessionStarts).unwrap(),
        json!("session-starts")
    );
    let wire = json!({"limits": [
        {"kind": "session-starts", "service": AGENTCORE_SERVICE_CODE, "code": SESSION_RATE_QUOTA_CODE, "account": "123456789012",
         "region": "us-west-2", "state": "read", "value": 25, "unit": "None", "period": {"value": 1, "unit": "second"}}
    ], "throttled": []});
    let a: LimitsResponse = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&a).unwrap(), wire);
    let p = a.limits[0].period.as_ref().unwrap();
    assert_eq!((p.value, p.unit.as_str()), (1, "second"));
    // A limit without them reads and writes as before.
    let bare = json!({"limits": [{"kind": "sessions", "service": AGENTCORE_SERVICE_CODE, "code": SESSIONS_QUOTA_CODE,
        "account": "123456789012", "region": "us-west-2", "state": "read", "value": 5000}], "throttled": []});
    let b: LimitsResponse = serde_json::from_value(bare.clone()).unwrap();
    assert_eq!(serde_json::to_value(&b).unwrap(), bare);
    assert!(serde_json::from_value::<LimitsResponse>(json!({"limits": [{"kind": "session-starts-per-minute",
        "service": AGENTCORE_SERVICE_CODE, "code": SESSION_RATE_QUOTA_CODE, "account": "1", "region": "r", "state": "read"}]})).is_err());
}

/// Issue 1283: `GET /v1/limits?only=throttled` is the read of the terminal app, which shows only the throttled runs: the
/// OpenAPI document declares the query word.
#[test]
fn dnew_r48fix_the_limits_route_declares_the_query_word_of_the_throttled_runs_alone() {
    use harness_protocol::limits::{LIMITS_ONLY_QUERY, ONLY_THROTTLED};
    assert_eq!((LIMITS_ONLY_QUERY, ONLY_THROTTLED), ("only", "throttled"));
    let v1 = &docs()["openapi-v1.json"];
    let params = v1["paths"]["/v1/limits"]["get"]["parameters"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let only = params
        .iter()
        .find(|p| p["name"] == "only")
        .expect("the query word");
    assert_eq!(
        (&only["in"], &only["required"]),
        (&json!("query"), &json!(false)),
        "{only}"
    );
    assert_eq!(only["schema"]["enum"], json!(["throttled"]), "{only}");
}
