//! Issue 763 (protocol 1.90.0): a person's decision on a run's advisory risk report. `POST /v1/runs/{runId}/decision` records one
//! (`RiskDecisionRequest`: `accept`, `override` or `revert`, a reason, an optional hotfix run), the run detail lists them newest first
//! (`RunDetail.riskDecisions`, left out when the run has none, so such a detail is byte for byte one of 1.89.0), and
//! `GET /v1/risk/calibration` counts the caller's runs with a decision and how many of their newest decisions accept the report. The
//! store keeps each decision as two rows of the run's partition, the history row `RISKDEC#<decidedAt>#<decisionId>` and the pointer
//! `RISKID#<decisionId>` (`RiskDecisionItem`). A decision moves no run and changes no check.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::V1_ROUTES;
use harness_protocol::api::v1::RunDetail;
use harness_protocol::export::all_schemas;
use harness_protocol::risk_decision::{
    DISPOSITIONS, MAX_CALIBRATION_RUNS, REASON_REQUIRED, RiskCalibrationResponse,
    RiskDecisionHistory, RiskDecisionItem, RiskDecisionKind, RiskDecisionRequest,
    RiskDecisionResponse, RiskDecisionView, check_request,
};
use harness_protocol::store::{Keyed, StoreItem, keys};
use serde_json::{Value, json};

const RUN: &str = "01M5A2R7K3000000000000000R";
const DECISION: &str = "01M5A2R7K3000000000000000D";

/// A run detail as a 1.89.0 stage answers it, in the order serde writes the members: it must parse and write back byte for byte.
const DETAIL_1_89: &str = r#"{"summary":{"runId":"01M5A2R7K3000000000000000R","status":"complete","phase":"delivering","target":{"mode":"s3-only"},"createdAt":"2026-12-16T17:00:00Z","ownerPrincipalArn":"arn:aws:sts::1:assumed-role/Reviewer/alice"},"objective":"Add percent_change(a, b) with tests","tokensUsed":1200,"costUsd":0.25,"links":{}}"#;

fn principal() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Reviewer/alice",
        harness_protocol::target::E2E_ACCOUNT
    )
}

fn view(id: &str, decision: &str, reason: Option<&str>) -> Value {
    let mut v = json!({
        "decisionId": id, "decision": decision, "principalArn": principal(),
        "decidedAt": "2026-12-16T17:00:00.000Z", "reportDisposition": "human-led",
        "reportHeadSha": "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b"
    });
    if let Some(r) = reason {
        v["reason"] = json!(r);
    }
    v
}

fn components() -> Value {
    let all = all_schemas();
    let (_, v1) = all.iter().find(|(n, _)| *n == "openapi-v1.json").unwrap();
    v1["components"]["schemas"].clone()
}

#[test]
fn i763_a_1_89_0_run_detail_parses_and_writes_back_byte_for_byte() {
    let d: RunDetail = serde_json::from_str(DETAIL_1_89).unwrap();
    assert_eq!(serde_json::to_string(&d).unwrap(), DETAIL_1_89);
    assert!(!serde_json::to_string(&d).unwrap().contains("riskDecisions"));
}

#[test]
fn i763_a_detail_with_risk_decisions_round_trips_and_leaves_more_and_unread_out_when_false() {
    let mut v: Value = serde_json::from_str(DETAIL_1_89).unwrap();
    v["riskDecisions"] = json!({"decisions": [
        view("01M5A2R7K3000000000000000E", "override", Some("the change is a protected flow")),
        view(DECISION, "accept", None)
    ]});
    let d: RunDetail = serde_json::from_value(v.clone()).unwrap();
    let back = serde_json::to_value(&d).unwrap();
    assert_eq!(back, v, "the decisions round-trip as they were sent");
    assert!(back["riskDecisions"].get("more").is_none(), "{back}");
    assert!(back["riskDecisions"].get("unread").is_none(), "{back}");
    assert!(
        back["riskDecisions"]["decisions"][1]
            .get("reason")
            .is_none(),
        "{back}"
    );
    assert!(
        back["riskDecisions"]["decisions"][1]
            .get("hotfixRunId")
            .is_none(),
        "{back}"
    );
    // `more` and `unread` are written when true.
    v["riskDecisions"] = json!({"decisions": [], "more": true, "unread": true});
    let d: RunDetail = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&d).unwrap(), v);
}

#[test]
fn i763_the_two_routes_are_in_the_public_table_with_their_operation_ids() {
    let find = |method: &str, path: &str| {
        V1_ROUTES
            .iter()
            .find(|r| r.method == method && r.path == path)
            .map(|r| r.operation_id)
    };
    assert_eq!(
        find("POST", "/v1/runs/{runId}/decision"),
        Some("recordRiskDecision")
    );
    assert_eq!(
        find("GET", "/v1/risk/calibration"),
        Some("getRiskCalibration")
    );
    let r = V1_ROUTES
        .iter()
        .find(|r| r.operation_id == "recordRiskDecision")
        .unwrap();
    assert!(r.summary.contains("risk report"), "{}", r.summary);
    assert!(r.summary.contains("moves no run"), "{}", r.summary);
}

#[test]
fn i763_the_openapi_document_holds_the_request_answers_and_the_strict_request() {
    let c = components();
    for name in [
        "RiskDecisionKind",
        "RiskDecisionRequest",
        "RiskDecisionView",
        "RiskDecisionHistory",
        "RiskDecisionResponse",
        "RiskCalibrationResponse",
    ] {
        assert!(c.get(name).is_some(), "{name} is in openapi-v1.json");
    }
    let words: Vec<Value> = c["RiskDecisionKind"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["const"].clone())
        .collect();
    assert_eq!(
        words,
        vec![json!("accept"), json!("override"), json!("revert")]
    );
    assert_eq!(
        c["RiskDecisionRequest"]["additionalProperties"],
        json!(false)
    );
    assert!(
        c["RunDetail"]["properties"].get("riskDecisions").is_some(),
        "{}",
        c["RunDetail"]
    );
    let required = c["RiskCalibrationResponse"]["required"].clone();
    for m in [
        "cases",
        "agreed",
        "overridden",
        "reverted",
        "runsRead",
        "partial",
    ] {
        assert!(
            required.as_array().unwrap().contains(&json!(m)),
            "{m} is always written: {required}"
        );
    }
    let all = all_schemas();
    let (_, items) = all.iter().find(|(n, _)| *n == "items.schema.json").unwrap();
    assert!(
        items.to_string().contains("riskDecision"),
        "items.schema.json names the risk decision item"
    );
}

// ---- the types themselves ----

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
    v: &T,
) {
    let text = serde_json::to_string(v).unwrap();
    let back: T = serde_json::from_str(&text).unwrap();
    assert_eq!(&back, v, "{text}");
}

fn item(decided_at: &str, id: &str) -> RiskDecisionItem {
    RiskDecisionItem {
        run_id: RUN.into(),
        decision_id: id.into(),
        decision: RiskDecisionKind::Override,
        reason: Some("a protected flow".into()),
        hotfix_run_id: None,
        principal_arn: principal(),
        decided_at: decided_at.into(),
        report_disposition: "agent-ready".into(),
        report_head_sha: "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b".into(),
    }
}

fn request(decision: RiskDecisionKind, reason: Option<&str>) -> RiskDecisionRequest {
    RiskDecisionRequest {
        decision_id: DECISION.into(),
        decision,
        reason: reason.map(str::to_string),
        hotfix_run_id: None,
    }
}

#[test]
fn i763_the_kind_writes_accept_override_and_revert_and_reads_them_back() {
    for (k, w) in [
        (RiskDecisionKind::Accept, "accept"),
        (RiskDecisionKind::Override, "override"),
        (RiskDecisionKind::Revert, "revert"),
    ] {
        assert_eq!(serde_json::to_value(k).unwrap(), json!(w));
        assert_eq!(k.word(), w);
        assert_eq!(RiskDecisionKind::parse(w), Some(k));
        assert_eq!(k.needs_reason(), w != "accept");
    }
    assert_eq!(RiskDecisionKind::parse("Accept"), None);
    assert!(serde_json::from_value::<RiskDecisionKind>(json!("approve")).is_err());
    assert_eq!(DISPOSITIONS, ["agent-ready", "agent-draft", "human-led"]);
    assert_eq!(MAX_CALIBRATION_RUNS, 1_000);
}

#[test]
fn i763_every_new_type_round_trips_and_the_request_refuses_an_unknown_member() {
    let mut req = request(RiskDecisionKind::Revert, Some("hotfixed"));
    req.hotfix_run_id = Some("01M5A2R7K3000000000000000S".into());
    round_trip(&req);
    let v = serde_json::to_value(&req).unwrap();
    assert_eq!(
        v,
        json!({"decisionId": DECISION, "decision": "revert", "reason": "hotfixed", "hotfixRunId": "01M5A2R7K3000000000000000S"})
    );
    let plain = request(RiskDecisionKind::Accept, None);
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        json!({"decisionId": DECISION, "decision": "accept"})
    );
    let mut extra = serde_json::to_value(&plain).unwrap();
    extra["principalArn"] = json!(principal());
    assert!(serde_json::from_value::<RiskDecisionRequest>(extra).is_err());

    let view: RiskDecisionView =
        serde_json::from_value(view(DECISION, "override", Some("why"))).unwrap();
    round_trip(&view);
    round_trip(&RiskDecisionHistory {
        decisions: vec![view.clone()],
        more: true,
        unread: false,
    });
    round_trip(&RiskDecisionResponse {
        run_id: RUN.into(),
        recorded: false,
        decision: view.clone(),
    });
    let i = item("2026-12-16T17:00:00.000Z", DECISION);
    round_trip(&i);
    assert_eq!(i.view().decision_id, DECISION);
    assert_eq!(i.view().reason.as_deref(), Some("a protected flow"));
    assert!(view.same_request(&RiskDecisionRequest {
        decision_id: "01M5A2R7K3000000000000000X".into(),
        decision: RiskDecisionKind::Override,
        reason: Some("why".into()),
        hotfix_run_id: None
    }));
    assert!(!view.same_request(&request(RiskDecisionKind::Override, Some("why "))));
    assert!(!view.same_request(&request(RiskDecisionKind::Revert, Some("why"))));
}

#[test]
fn i763_the_calibration_answer_writes_every_member_and_the_rate_only_with_cases() {
    let zero = RiskCalibrationResponse::default();
    assert_eq!(
        serde_json::to_value(&zero).unwrap(),
        json!({"cases": 0, "agreed": 0, "overridden": 0, "reverted": 0, "runsRead": 0, "partial": false})
    );
    let mut c = RiskCalibrationResponse::default();
    c.count(Some(RiskDecisionKind::Accept));
    c.count(Some(RiskDecisionKind::Override));
    c.count(Some(RiskDecisionKind::Revert));
    c.count(Some(RiskDecisionKind::Accept));
    c.count(None);
    assert_eq!(
        (c.cases, c.agreed, c.overridden, c.reverted, c.runs_read),
        (4, 2, 1, 1, 5)
    );
    assert_eq!(c.agreement_rate, Some(0.5));
    round_trip(&c);
}

#[test]
fn i763_the_request_checks_need_no_store_and_repeat_no_text() {
    assert_eq!(
        check_request(&request(RiskDecisionKind::Accept, None), RUN),
        Ok(())
    );
    for kind in [RiskDecisionKind::Override, RiskDecisionKind::Revert] {
        for reason in [None, Some(""), Some(" \n\t ")] {
            assert_eq!(
                check_request(&request(kind, reason), RUN),
                Err(REASON_REQUIRED.to_string()),
                "{kind:?} {reason:?}"
            );
        }
        assert_eq!(check_request(&request(kind, Some("why")), RUN), Ok(()));
    }
    let long = "x".repeat(harness_protocol::messages::MAX_MESSAGE_TEXT_BYTES + 1);
    let e = check_request(&request(RiskDecisionKind::Override, Some(&long)), RUN).unwrap_err();
    assert!(e.contains("at most") && !e.contains("xxx"), "{e}");
    let fits = "x".repeat(harness_protocol::messages::MAX_MESSAGE_TEXT_BYTES);
    assert_eq!(
        check_request(&request(RiskDecisionKind::Override, Some(&fits)), RUN),
        Ok(())
    );
    let mut bad_id = request(RiskDecisionKind::Accept, None);
    bad_id.decision_id = "not-a-ulid".into();
    assert!(
        check_request(&bad_id, RUN)
            .unwrap_err()
            .contains("decisionId")
    );
    for h in [RUN, "run-1"] {
        let mut r = request(RiskDecisionKind::Accept, None);
        r.hotfix_run_id = Some(h.into());
        assert!(
            check_request(&r, RUN).unwrap_err().contains("hotfixRunId"),
            "{h}"
        );
    }
}

#[test]
fn i763_the_two_rows_have_their_keys_and_the_history_prefix_matches_no_other_row() {
    let i = item("2026-12-16T17:00:00.000Z", DECISION);
    let k = i.key();
    assert_eq!(k.pk, format!("RUN#{RUN}"));
    assert_eq!(k.sk, format!("RISKDEC#2026-12-16T17:00:00.000Z#{DECISION}"));
    assert_eq!(StoreItem::RiskDecision(Box::new(i.clone())).key(), k);
    let p = i.pointer_key();
    assert_eq!(p.pk, format!("RUN#{RUN}"));
    assert_eq!(p.sk, format!("RISKID#{DECISION}"));
    assert_eq!(keys::risk_decision_id_sk(DECISION), p.sk);
    for other in [
        keys::META.to_string(),
        keys::goal_sk(None),
        keys::agent_sk("direct"),
        keys::turn_sk("direct", 1),
        keys::control_prefix("direct"),
        keys::message_sk(DECISION),
        keys::MESSAGE_CTL.to_string(),
        harness_protocol::decisions::decisions_sk("direct"),
        keys::artifact_sk(DECISION),
        p.sk.clone(),
    ] {
        assert!(!other.starts_with(keys::RISK_DECISION_PREFIX), "{other}");
    }
    // The fixed width of the server time sorts the history by time, whatever order the ids sort in.
    let older = item("2026-12-16T17:00:00.999Z", "01M5A2R7K3000000000000000Z")
        .key()
        .sk;
    let newer = item("2026-12-16T17:00:01.000Z", "01M5A2R7K30000000000000000")
        .key()
        .sk;
    assert!(older < newer);
    assert_eq!(
        serde_json::to_value(StoreItem::RiskDecision(Box::new(i))).unwrap()["entity"],
        json!("riskDecision")
    );
}
