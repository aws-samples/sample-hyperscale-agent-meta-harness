//!
//! - Issue 567: the person's tags at start, `StartDirectRunRequest.tags`, and the summary's `startTags`.
//! - A recurring scheduled run: `StartDirectRunRequest.schedule` (`firstAt`, `everyS`, `until`), the summary's `schedule` and `scheduledFrom`.
//! - Issue 757: the ticket key, `StartDirectRunRequest.externalRef` (`kind`, `key`, `url`), the summary's `externalRef` and the run list's filter.
//! - Issue 21: the cost totals of `GET /v1/costs` and `CostLine.tier`, `cacheWriteUsd`, `cacheReadUsd`.
//! - Issue 938: `DirectEvidence.refusedStorageWrites` and the reason word of the stop's notice.
//!
//! Every member is optional and left out when absent, so a request, a summary, a cost line and an evidence without them is byte for
//! byte one of 1.83.0.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::{CostLine, RunSummary, StartDirectRunRequest};
use harness_protocol::direct::DirectEvidence;
use serde_json::{Value, json};

/// A request of protocol 1.83.0 with no optional member, as `ham` writes it.
const AS_1_83_0: &str = "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}";

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01K6A0000000000000000000S7";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v: Value = serde_json::from_str(AS_1_83_0).unwrap();
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn summary_json() -> Value {
    json!({
        "runId": RUN, "status": "active", "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-10T09:00:00Z", "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/Admin/tester"
    })
}

fn evidence_json() -> Value {
    json!({
        "outcome": "reported_done", "label": "Cline reported done", "modelId": "us.anthropic.claude-sonnet-5-5",
        "rules": [], "headSource": "final"
    })
}

fn line_json() -> Value {
    json!({
        "modelId": "us.anthropic.claude-sonnet-5-5", "engine": "cline",
        "usage": {"inputTokens": 1000, "outputTokens": 10, "cacheReadInputTokens": 500, "cacheWriteInputTokens": 200},
        "usd": 0.0125
    })
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i567_the_protocol_is_1_84_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.84.0");
    let d = docs();
    assert_eq!(d["openapi-v1.json"]["info"]["version"], "1.84.0");
    assert_eq!(d["openapi-internal.json"]["info"]["version"], "1.84.0");
}

#[test]
fn i567_a_request_of_1_83_0_parses_and_serializes_byte_for_byte() {
    let r: StartDirectRunRequest = serde_json::from_str(AS_1_83_0).unwrap();
    assert_eq!(serde_json::to_string(&r).unwrap(), AS_1_83_0);
}

#[test]
fn i567_the_tags_at_start_round_trip_and_an_empty_list_is_left_out() {
    let r = start(json!({"tags": ["topic:billing", "project:shop"]})).unwrap();
    assert_eq!(
        serde_json::to_value(&r).unwrap()["tags"],
        json!(["topic:billing", "project:shop"])
    );
    let empty = start(json!({"tags": []})).unwrap();
    assert_eq!(serde_json::to_string(&empty).unwrap(), AS_1_83_0);
}

#[test]
fn i567_the_schedule_round_trips_with_and_without_its_end() {
    let s = json!({"firstAt": "2026-12-11T09:00:00Z", "everyS": 86400, "until": "2027-01-31T09:00:00Z"});
    let r = start(json!({"schedule": s})).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap()["schedule"], s);
    let open = json!({"firstAt": "2026-12-11T09:00:00Z", "everyS": 3600});
    let r = start(json!({"schedule": open})).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap()["schedule"], open);
    // The schedule refuses a member it does not know.
    let cron = json!({"firstAt": "2026-12-11T09:00:00Z", "everyS": 3600, "cron": "0 9 * * *"});
    assert!(start(json!({"schedule": cron})).is_err());
}

#[test]
fn i567_the_external_ref_round_trips_with_and_without_its_url() {
    let x = json!({"kind": "jira", "key": "SHOP-142", "url": "https://tracker.example.com/browse/SHOP-142"});
    let r = start(json!({"externalRef": x})).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap()["externalRef"], x);
    let bare = json!({"kind": "github", "key": "owner/repo#12"});
    let r = start(json!({"externalRef": bare})).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap()["externalRef"], bare);
    assert!(start(json!({"externalRef": {"kind": "jira", "key": "A-1", "tag": "x"}})).is_err());
}

#[test]
fn i567_the_summary_members_round_trip_and_a_summary_without_them_keeps_its_bytes() {
    let bare = summary_json();
    let s: RunSummary = serde_json::from_value(bare.clone()).unwrap();
    assert_eq!(serde_json::to_value(&s).unwrap(), bare);
    let mut full = summary_json();
    full["startTags"] = json!(["topic:billing"]);
    full["schedule"] = json!({"firstAt": "2026-12-11T09:00:00Z", "everyS": 86400});
    full["scheduledFrom"] = json!("01K6A0000000000000000000S6");
    full["externalRef"] = json!({"kind": "jira", "key": "SHOP-142"});
    let s: RunSummary = serde_json::from_value(full.clone()).unwrap();
    assert_eq!(serde_json::to_value(&s).unwrap(), full);
}

#[test]
fn i567_the_evidence_counts_refused_storage_writes_and_leaves_zero_out() {
    let bare = evidence_json();
    let e: DirectEvidence = serde_json::from_value(bare.clone()).unwrap();
    assert_eq!(serde_json::to_value(&e).unwrap(), bare);
    let mut counted = evidence_json();
    counted["refusedStorageWrites"] = json!(3);
    let e: DirectEvidence = serde_json::from_value(counted.clone()).unwrap();
    assert_eq!(serde_json::to_value(&e).unwrap(), counted);
    let mut zero = evidence_json();
    zero["refusedStorageWrites"] = json!(0);
    let e: DirectEvidence = serde_json::from_value(zero).unwrap();
    assert_eq!(serde_json::to_value(&e).unwrap(), bare);
}

#[test]
fn i567_the_cost_line_carries_its_tier_and_the_cache_dollars() {
    let bare = line_json();
    let l: CostLine = serde_json::from_value(bare.clone()).unwrap();
    assert_eq!(serde_json::to_value(&l).unwrap(), bare);
    let mut full = line_json();
    full["tier"] = json!({"kind": "long-context", "thresholdTokens": 200000});
    full["cacheWriteUsd"] = json!(0.00075);
    full["cacheReadUsd"] = json!(0.00015);
    let l: CostLine = serde_json::from_value(full.clone()).unwrap();
    assert_eq!(serde_json::to_value(&l).unwrap(), full);
}

#[test]
fn i567_the_openapi_document_has_the_costs_route_and_the_run_list_filter() {
    let v1 = &docs()["openapi-v1.json"];
    let costs = &v1["paths"]["/v1/costs"]["get"];
    assert_eq!(costs["operationId"], "listCosts", "{costs}");
    let response = costs["responses"]["200"]["content"]["application/json"]["schema"]["$ref"]
        .as_str()
        .unwrap_or_default();
    assert!(response.ends_with("/CostsResponse"), "{response}");
    let names: Vec<&str> = v1["paths"]["/v1/runs"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert!(names.contains(&"externalRef"), "{names:?}");
    let schemas = &v1["components"]["schemas"];
    for (ty, member) in [
        ("StartDirectRunRequest", "tags"),
        ("StartDirectRunRequest", "schedule"),
        ("StartDirectRunRequest", "externalRef"),
        ("RunSummary", "startTags"),
        ("RunSummary", "scheduledFrom"),
        ("CostLine", "tier"),
    ] {
        assert!(
            schemas[ty]["properties"].get(member).is_some(),
            "{ty}.{member}"
        );
    }
    let runtime = &docs()["runtime.schema.json"];
    assert!(
        runtime.to_string().contains("refusedStorageWrites"),
        "DirectEvidence.refusedStorageWrites is in runtime.schema.json"
    );
}

// ---- the checks of the members ----------------------------------------------------------------------------------------------------------

use harness_protocol::api::v1::{ExternalRef, Schedule};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::planned::{
    DISK_FULL_REASON, DISK_STOP_NOTICE_REASON, MAX_SCHEDULE_EVERY_S, MAX_START_TAGS,
    MIN_SCHEDULE_EVERY_S, SCHEDULE_NEEDS_UPDATE, SCHEDULE_NEEDS_UPDATE_CODE, check_start_tags,
    external_ref_filter_refusal, external_ref_refusal, schedule_refusal,
};

fn now() -> i64 {
    parse_utc_unix("2026-12-10T00:00:00Z").unwrap()
}

fn schedule(first: &str, every: u32, until: Option<&str>) -> Schedule {
    Schedule {
        first_at: first.into(),
        every_s: every,
        until: until.map(str::to_string),
    }
}

fn tags(list: &[&str]) -> Vec<String> {
    list.iter().map(|t| (*t).to_string()).collect()
}

#[test]
fn i567_the_tag_check_takes_a_typed_tag_and_refuses_a_bad_one() {
    assert_eq!(
        check_start_tags(&tags(&["topic:billing", "project:shop-front", "tech:rust"])),
        Ok(())
    );
    for (bad, rule) in [
        ("billing", "kind:value"),
        (
            "label:billing",
            "the kind of a tag is project, topic or tech",
        ),
        ("topic:", "needs a value"),
        ("topic:Billing", "lowercase"),
        (
            "topic:bill_ing",
            "lowercase letters, digits and single hyphens",
        ),
        ("topic:-billing", "hyphens join words"),
        ("topic:a-b-c-d-e-f-g", "too many words"),
        ("topic:abcdefghijklmnopq", "at most 16 characters"),
        (
            "topic:verified-change",
            "verified, tested, gated or evaluated",
        ),
        ("topic:done", "status word"),
        ("topic:caf\u{e9}", "English"),
        ("topic:https://x", "web address"),
    ] {
        let why = check_start_tags(&tags(&[bad])).unwrap_err();
        assert!(why.contains(rule), "{bad:?}: {why}");
        assert!(
            why.starts_with("tags"),
            "the sentence names the member: {why}"
        );
    }
    let why = check_start_tags(&tags(&["topic:billing", "topic:billing"])).unwrap_err();
    assert!(why.contains("twice"), "{why}");
    let many: Vec<String> = (0..=MAX_START_TAGS)
        .map(|i| format!("topic:t{i}"))
        .collect();
    let why = check_start_tags(&many).unwrap_err();
    assert!(why.contains("at most 12 tags"), "{why}");
    assert_eq!(check_start_tags(&many[..MAX_START_TAGS]), Ok(()));
}

#[test]
fn i567_the_schedule_check_takes_the_wait_state_form_and_the_bounds_of_the_hold() {
    assert_eq!(
        schedule_refusal(
            &schedule("2026-12-11T09:00:00Z", 86_400, None),
            false,
            now()
        ),
        None
    );
    assert_eq!(
        schedule_refusal(
            &schedule("2026-12-11T09:00:00Z", 3_600, Some("2027-01-31T09:00:00Z")),
            false,
            now()
        ),
        None
    );
    // The bounds are the hold's: its pause between two looks and the longest it holds a run.
    assert_eq!(MIN_SCHEDULE_EVERY_S, 120);
    assert_eq!(MAX_SCHEDULE_EVERY_S, 364 * 86_400);
    for every in [MIN_SCHEDULE_EVERY_S, MAX_SCHEDULE_EVERY_S] {
        assert_eq!(
            schedule_refusal(&schedule("2026-12-11T09:00:00Z", every, None), false, now()),
            None
        );
    }
    let cases = [
        (
            schedule("2026-12-11 09:00:00Z", 3_600, None),
            false,
            "schedule.firstAt must be",
        ),
        (
            schedule("2026-12-11T09:00:00.5Z", 3_600, None),
            false,
            "schedule.firstAt must be",
        ),
        (
            schedule("2028-12-11T09:00:00Z", 3_600, None),
            false,
            "more than 364 days ahead",
        ),
        (
            schedule("2026-12-11T09:00:00Z", MIN_SCHEDULE_EVERY_S - 1, None),
            false,
            "schedule.everyS is 119",
        ),
        (
            schedule("2026-12-11T09:00:00Z", MAX_SCHEDULE_EVERY_S + 1, None),
            false,
            "schedule.everyS",
        ),
        (
            schedule("2026-12-11T09:00:00Z", 3_600, Some("2027-01-31")),
            false,
            "schedule.until must be",
        ),
        (
            schedule("2026-12-11T09:00:00Z", 3_600, Some("2026-12-11T09:00:00Z")),
            false,
            "must be after",
        ),
        (
            schedule("2026-12-11T09:00:00Z", 3_600, None),
            true,
            "leave startWhen out",
        ),
    ];
    for (s, held, want) in cases {
        let why = schedule_refusal(&s, held, now()).unwrap_or_default();
        assert!(why.contains(want), "{s:?}: {why:?}");
    }
}

#[test]
fn i567_the_external_ref_check_takes_a_ticket_and_refuses_a_bad_one() {
    let x = |kind: &str, key: &str, url: Option<&str>| ExternalRef {
        kind: kind.into(),
        key: key.into(),
        url: url.map(str::to_string),
    };
    for good in [
        x(
            "jira",
            "SHOP-142",
            Some("https://tracker.example.com/browse/SHOP-142"),
        ),
        x("github", "owner/repo#12", None),
        x("linear", "ENG-7", None),
    ] {
        assert_eq!(external_ref_refusal(&good), None, "{good:?}");
    }
    for (bad, want) in [
        (x("Jira", "SHOP-142", None), "externalRef.kind"),
        (x("1jira", "SHOP-142", None), "externalRef.kind"),
        (x("", "SHOP-142", None), "externalRef.kind"),
        (x("jira", "", None), "externalRef.key"),
        (x("jira", "-142", None), "externalRef.key"),
        (x("jira", "SHOP 142", None), "externalRef.key"),
        (x("jira", &"K".repeat(65), None), "externalRef.key"),
        (
            x(
                "jira",
                "SHOP-142",
                Some("http://tracker.example.com/SHOP-142"),
            ),
            "externalRef.url",
        ),
        (
            x(
                "jira",
                "SHOP-142",
                Some("https://user@tracker.example.com/x"),
            ),
            "externalRef.url",
        ),
        (
            x(
                "jira",
                "SHOP-142",
                Some("https://tracker.example.com/x?token=abc"),
            ),
            "externalRef.url",
        ),
        (
            x(
                "jira",
                "SHOP-142",
                Some("https://tracker.example.com/x#frag"),
            ),
            "externalRef.url",
        ),
        (x("jira", "SHOP-142", Some("https://")), "externalRef.url"),
    ] {
        let why = external_ref_refusal(&bad).unwrap_or_default();
        assert!(why.contains(want), "{bad:?}: {why:?}");
    }
    assert_eq!(external_ref_filter_refusal("jira:SHOP-142"), None);
    for bad in ["SHOP-142", "jira:", ":SHOP-142", "Jira:SHOP-142"] {
        let why = external_ref_filter_refusal(bad).unwrap_or_default();
        assert!(why.contains("<kind>:<key>"), "{bad:?}: {why:?}");
    }
}

#[test]
fn i567_the_needs_update_code_ends_in_the_suffix_and_the_notice_word_is_its_own() {
    assert!(SCHEDULE_NEEDS_UPDATE_CODE.ends_with("-needs-update"));
    assert!(SCHEDULE_NEEDS_UPDATE_CODE.len() > "-needs-update".len());
    assert!(SCHEDULE_NEEDS_UPDATE.contains("run ham update"));
    assert!(!SCHEDULE_NEEDS_UPDATE.contains('\n') && SCHEDULE_NEEDS_UPDATE.len() <= 240);
    // Issue 938: the stop's notice has a word of its own; the question keeps `disk_full`.
    assert_eq!(DISK_FULL_REASON, "disk_full");
    assert_ne!(DISK_STOP_NOTICE_REASON, DISK_FULL_REASON);
    assert!(
        DISK_STOP_NOTICE_REASON
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_')
    );
}
