//! Issue 763 (protocol 1.90.0): a person's decision on a run's advisory risk report. `POST /v1/runs/{runId}/decision` records one beside the
//! report the bundle validator wrote (`runs/<run>/deliverable/risk.json`) under the owner check of every run route; the run detail lists the
//! decisions newest first by the service's clock; `GET /v1/risk/calibration` counts the caller's runs with a decision and how many of their
//! newest decisions accept the report. A decision moves no run and changes no check. The stand-in behind `Store`, `Blobs` and `Execution` is the
//! one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{World, get, post, run_item};
use serde_json::{Value, json};

const RUN: &str = "01M5A2R7K3000000000000000R";
const LATER: &str = "01M5A2R7K3000000000000000S";
const EARLIER: &str = "01M5A2R7K3000000000000000Q";
const THEIRS: &str = "01M5A2R7K3000000000000000T";
const MISSING: &str = "01M5A2R7K3000000000000000M";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn me() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Reviewer/alice",
        harness_protocol::target::E2E_ACCOUNT
    )
}

fn other() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Reviewer/bob",
        harness_protocol::target::E2E_ACCOUNT
    )
}

fn risk_key(run: &str) -> String {
    format!("runs/{run}/deliverable/risk.json")
}

fn report(run: &str, disposition: &str) -> Vec<u8> {
    json!({"schemaVersion": 1, "runId": run, "headSha": HEAD, "disposition": disposition, "total": 12, "advisory": true})
        .to_string()
        .into_bytes()
}

/// The caller's run `RUN` with its report, the caller's earlier and later runs, and another caller's run.
fn world() -> World {
    let w = World::new();
    let s3 = json!({"mode": "s3-only"});
    w.add_run(run_item(
        EARLIER,
        &me(),
        "complete",
        "2026-12-16T09:00:00Z",
        s3.clone(),
    ));
    w.add_run(run_item(
        RUN,
        &me(),
        "complete",
        "2026-12-16T10:00:00Z",
        s3.clone(),
    ));
    w.add_run(run_item(
        LATER,
        &me(),
        "complete",
        "2026-12-16T11:00:00Z",
        s3.clone(),
    ));
    w.add_run(run_item(
        THEIRS,
        &other(),
        "complete",
        "2026-12-16T12:00:00Z",
        s3,
    ));
    w.put_object(&risk_key(RUN), report(RUN, "human-led"));
    w
}

async fn decide_as(w: &World, caller: &str, run: &str, body: Value) -> (u16, Value, Vec<String>) {
    post(
        w,
        caller,
        &format!("/v1/runs/{run}/decision"),
        &[],
        &body.to_string(),
    )
    .await
}

async fn decide(w: &World, body: Value) -> (u16, Value, Vec<String>) {
    decide_as(w, &me(), RUN, body).await
}

fn id(n: u32) -> String {
    format!("01M5A2R7K30000000000000{n:03}")
}

async fn detail(w: &World, run: &str) -> Value {
    let (status, v) = get(w, &me(), &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{v}");
    v
}

#[tokio::test]
async fn i763_an_accept_is_stored_with_the_caller_the_server_time_and_the_report_and_the_detail_lists_it()
 {
    let w = world();
    let (status, v, logs) = decide(&w, json!({"decisionId": id(1), "decision": "accept"})).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["runId"], RUN);
    assert_eq!(v["recorded"], true);
    let d = &v["decision"];
    assert_eq!(d["decisionId"], id(1).as_str());
    assert_eq!(d["decision"], "accept");
    assert_eq!(d["principalArn"], me().as_str());
    assert_eq!(d["reportDisposition"], "human-led");
    assert_eq!(d["reportHeadSha"], HEAD);
    let at = d["decidedAt"].as_str().unwrap();
    assert_eq!(at.len(), 24, "{at}");
    assert!(at.ends_with('Z') && at.as_bytes()[19] == b'.', "{at}");
    assert!(d.get("reason").is_none(), "{d}");
    let line = format!(
        "risk decision: run {RUN} decision accept recorded=true by {}",
        me()
    );
    assert!(logs.iter().any(|l| l == &line), "{logs:?}");
    let detail = detail(&w, RUN).await;
    assert_eq!(detail["riskDecisions"]["decisions"][0], *d, "{detail}");
    assert!(detail["riskDecisions"].get("more").is_none(), "{detail}");
    // The decision moved nothing: the run is as it was.
    assert_eq!(detail["summary"]["status"], "complete");
}

#[tokio::test]
async fn i763_decisions_list_newest_first_by_server_time_whatever_order_their_ids_sort_in() {
    let w = world();
    for (n, kind) in [(9, "accept"), (5, "override"), (1, "revert")] {
        let body = json!({"decisionId": id(n), "decision": kind, "reason": format!("reason {n}")});
        let (status, v, _) = decide(&w, body).await;
        assert_eq!(status, 200, "{v}");
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    }
    let detail = detail(&w, RUN).await;
    let ids: Vec<&str> = detail["riskDecisions"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["decisionId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [id(1), id(5), id(9)], "{detail}");
}

#[tokio::test]
async fn i763_an_override_and_a_revert_without_a_reason_are_400_and_write_nothing() {
    let w = world();
    for kind in ["override", "revert"] {
        for reason in [None, Some(""), Some("  \n ")] {
            let mut body = json!({"decisionId": id(2), "decision": kind});
            if let Some(r) = reason {
                body["reason"] = json!(r);
            }
            let (status, v, _) = decide(&w, body).await;
            assert_eq!(status, 400, "{kind} {reason:?}: {v}");
            assert_eq!(
                v["message"],
                "a reason is required for an override or a revert"
            );
        }
    }
    let long = "r".repeat(harness_protocol::messages::MAX_MESSAGE_TEXT_BYTES + 1);
    let body = json!({"decisionId": id(3), "decision": "override", "reason": long});
    let (status, v, _) = decide(&w, body).await;
    assert_eq!(status, 400, "{v}");
    assert!(!v.to_string().contains("rrrr"), "{v}");
    for bad in [
        json!({"decisionId": "x", "decision": "accept"}),
        json!({"decisionId": id(4), "decision": "approve"}),
        json!({"decisionId": id(4), "decision": "accept", "principalArn": other()}),
    ] {
        let (status, v, _) = decide(&w, bad.clone()).await;
        assert_eq!(status, 400, "{bad}: {v}");
    }
    assert!(detail(&w, RUN).await.get("riskDecisions").is_none());
}

#[tokio::test]
async fn i763_a_run_without_a_report_is_409_no_risk_report_and_a_bad_report_409_unreadable() {
    let w = world();
    let accept = json!({"decisionId": id(1), "decision": "accept"});
    let (status, v, logs) = decide_as(&w, &me(), LATER, accept.clone()).await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(v["code"], "no-risk-report");
    let message = v["message"].as_str().unwrap();
    assert!(message.contains("has no risk report"), "{v}");
    assert!(logs.iter().any(|l| l.contains("NoSuchKey")), "{logs:?}");
    for bad in [
        b"not json".to_vec(),
        report(EARLIER, "human-led"),
        report(LATER, "unknown-word"),
    ] {
        w.put_object(&risk_key(LATER), bad);
        let (status, v, _) = decide_as(&w, &me(), LATER, accept.clone()).await;
        assert_eq!(status, 409, "{v}");
        assert_eq!(v["code"], "risk-report-unreadable", "{v}");
    }
    assert!(detail(&w, LATER).await.get("riskDecisions").is_none());
}

#[tokio::test]
async fn i763_the_same_decision_id_again_records_once_and_another_request_with_it_is_409() {
    let w = world();
    let body = json!({"decisionId": id(7), "decision": "override", "reason": "a protected flow"});
    let (s1, first, _) = decide(&w, body.clone()).await;
    assert_eq!(s1, 200, "{first}");
    let (s2, again, logs) = decide(&w, body).await;
    assert_eq!(s2, 200, "{again}");
    assert_eq!(again["recorded"], false);
    assert_eq!(again["decision"], first["decision"]);
    assert!(
        logs.iter().any(|l| l.contains("recorded=false")),
        "{logs:?}"
    );
    let other_request =
        json!({"decisionId": id(7), "decision": "override", "reason": "another reason"});
    let (s3, taken, _) = decide(&w, other_request).await;
    assert_eq!(s3, 409, "{taken}");
    assert_eq!(taken["code"], "decision-id-taken");
    let detail = detail(&w, RUN).await;
    let listed = detail["riskDecisions"]["decisions"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(listed, 1, "{detail}");
}

#[tokio::test]
async fn i763_another_callers_run_a_missing_run_and_a_non_ulid_are_404_alike() {
    let w = world();
    w.put_object(&risk_key(THEIRS), report(THEIRS, "agent-ready"));
    let body = json!({"decisionId": id(1), "decision": "accept"});
    let mut answers = Vec::new();
    for run in [THEIRS, MISSING, "not-a-run"] {
        let (status, v, _) = decide_as(&w, &me(), run, body.clone()).await;
        assert_eq!(status, 404, "{run}: {v}");
        assert_eq!(v["code"], "not-found");
        answers.push(v["message"].as_str().unwrap().replace(run, "<ID>"));
    }
    assert!(answers.iter().all(|a| a == &answers[0]), "{answers:?}");
    assert_eq!(answers[0], "no run <ID> for this caller");
}

#[tokio::test]
async fn i763_a_hotfix_run_must_be_a_later_run_of_the_caller() {
    let w = world();
    let revert = |h: &str| json!({"decisionId": id(1), "decision": "revert", "reason": "hotfixed", "hotfixRunId": h});
    let mut refusals = Vec::new();
    for hotfix in [THEIRS, MISSING, EARLIER] {
        let (status, v, _) = decide(&w, revert(hotfix)).await;
        assert_eq!(status, 422, "{hotfix}: {v}");
        refusals.push(v["message"].as_str().unwrap().replace(hotfix, "<ID>"));
    }
    assert!(refusals.iter().all(|a| a == &refusals[0]), "{refusals:?}");
    assert_eq!(refusals[0], "hotfixRunId <ID> names no later run of yours");
    let (status, v, _) = decide(&w, revert(RUN)).await;
    assert_eq!(status, 400, "the run itself: {v}");
    let (status, v, _) = decide(&w, revert(LATER)).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["decision"]["hotfixRunId"], LATER);
}

#[tokio::test]
async fn i763_the_log_line_holds_no_reason_text() {
    let w = world();
    let body =
        json!({"decisionId": id(1), "decision": "override", "reason": "PRIVATE-REASON-TEXT"});
    let (status, v, logs) = decide(&w, body).await;
    assert_eq!(status, 200, "{v}");
    assert!(!logs.join("\n").contains("PRIVATE-REASON-TEXT"), "{logs:?}");
    let head = format!("risk decision: run {RUN} decision override recorded=true by ");
    assert!(logs.iter().any(|l| l.starts_with(&head)), "{logs:?}");
}

#[tokio::test]
async fn i763_calibration_counts_cases_agreement_and_the_newest_word_of_each_run() {
    let w = world();
    // RUN: override then accept (newest accept); LATER: accept then revert (newest revert); EARLIER: none.
    w.put_object(&risk_key(LATER), report(LATER, "agent-ready"));
    for (run, n, kind) in [
        (RUN, 1, "override"),
        (LATER, 2, "accept"),
        (RUN, 3, "accept"),
        (LATER, 4, "revert"),
    ] {
        let body = json!({"decisionId": id(n), "decision": kind, "reason": "r"});
        let (status, v, _) = decide_as(&w, &me(), run, body).await;
        assert_eq!(status, 200, "{v}");
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    }
    let (status, v) = get(&w, &me(), "/v1/risk/calibration", &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v,
        json!({"cases": 2, "agreed": 1, "overridden": 0, "reverted": 1, "agreementRate": 0.5, "runsRead": 3, "partial": false})
    );
    // Another caller has no case: no rate, and none of this caller's runs is counted.
    let (status, v) = get(&w, &other(), "/v1/risk/calibration", &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v,
        json!({"cases": 0, "agreed": 0, "overridden": 0, "reverted": 0, "runsRead": 1, "partial": false})
    );
}

#[tokio::test]
async fn i763_a_run_without_decisions_leaves_the_member_out_of_its_detail() {
    let w = world();
    let v = detail(&w, RUN).await;
    assert!(v.get("riskDecisions").is_none(), "{v}");
    assert_eq!(v["summary"]["runId"], RUN);
}

// ---- the store's defaults, the detail's bounds, the calibration's partial answer ----

use std::sync::atomic::Ordering;

#[tokio::test]
async fn i763_a_store_without_the_methods_answers_501_and_logs_why() {
    let w = world();
    w.risk_not_set_up.store(true, Ordering::SeqCst);
    let (status, v, logs) = decide(&w, json!({"decisionId": id(1), "decision": "accept"})).await;
    assert_eq!(status, 501, "{v}");
    assert_eq!(v["code"], "not-implemented");
    assert!(
        logs.iter().any(|l| l.contains("AccessDeniedException")),
        "{logs:?}"
    );
    // The trait's own default answers NotSetUp too: the handler-test store implements none of the three methods.
    use control_api::handler::Store;
    let i = harness_protocol::risk_decision::RiskDecisionItem {
        run_id: RUN.into(),
        decision_id: id(1),
        decision: harness_protocol::risk_decision::RiskDecisionKind::Accept,
        reason: None,
        hotfix_run_id: None,
        principal_arn: me(),
        decided_at: "2026-12-16T17:00:00.000Z".into(),
        report_disposition: "agent-ready".into(),
        report_head_sha: HEAD.into(),
    };
    struct Bare;
    impl Store for Bare {
        async fn decisions_of(
            &self,
            _: &str,
        ) -> Result<
            Option<harness_protocol::decisions::DecisionsItem>,
            control_api::handler::StoreError,
        > {
            Ok(None)
        }
        async fn claim_idempotency(
            &self,
            _: &harness_protocol::store::IdempotencyItem,
        ) -> Result<harness_protocol::store::IdempotencyItem, control_api::handler::StoreError>
        {
            unreachable!()
        }
        async fn create_run(
            &self,
            _: &harness_protocol::store::RunItem,
            _: &harness_protocol::store::GoalItem,
            _: &harness_protocol::envelope::Envelope,
        ) -> Result<(), control_api::handler::StoreError> {
            unreachable!()
        }
        async fn get_run(
            &self,
            _: &str,
        ) -> Result<Option<harness_protocol::store::RunItem>, control_api::handler::StoreError>
        {
            unreachable!()
        }
        async fn get_root_goal(
            &self,
            _: &str,
        ) -> Result<Option<harness_protocol::store::GoalItem>, control_api::handler::StoreError>
        {
            unreachable!()
        }
        async fn list_runs(
            &self,
            _: &str,
            _: Option<&str>,
        ) -> Result<
            (Vec<harness_protocol::store::RunItem>, Option<String>),
            control_api::handler::StoreError,
        > {
            unreachable!()
        }
        async fn events(
            &self,
            _: &str,
            _: u8,
            _: Option<&str>,
            _: usize,
        ) -> Result<Vec<harness_protocol::envelope::Envelope>, control_api::handler::StoreError>
        {
            unreachable!()
        }
        async fn list_artifacts(
            &self,
            _: &str,
        ) -> Result<Vec<harness_protocol::store::ArtifactItem>, control_api::handler::StoreError>
        {
            unreachable!()
        }
        async fn get_artifact(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Option<harness_protocol::store::ArtifactItem>, control_api::handler::StoreError>
        {
            unreachable!()
        }
        async fn put_control(
            &self,
            _: &harness_protocol::store::ControlItem,
        ) -> Result<(), control_api::handler::StoreError> {
            unreachable!()
        }
    }
    assert!(matches!(
        Bare.put_risk_decision(RUN, &i).await,
        Err(control_api::handler::StoreError::NotSetUp(_))
    ));
    assert_eq!(Bare.risk_decision_by_id(RUN, &id(1)).await, Ok(None));
    assert_eq!(
        Bare.risk_decisions(RUN, None).await,
        Ok((Vec::new(), false))
    );
}

#[tokio::test]
async fn i763_the_detail_says_more_when_the_page_is_cut_and_unread_when_the_read_fails() {
    let w = world();
    for n in 1..=3 {
        let (status, v, _) = decide(&w, json!({"decisionId": id(n), "decision": "accept"})).await;
        assert_eq!(status, 200, "{v}");
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    }
    w.risk_page.store(2, Ordering::SeqCst);
    let d = detail(&w, RUN).await;
    assert_eq!(d["riskDecisions"]["more"], true, "{d}");
    let ids: Vec<&str> = d["riskDecisions"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["decisionId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [id(3), id(2)]);
    *w.risk_down_for.lock().unwrap() = Some(RUN.into());
    let (status, d, logs) =
        chat_support::get_logged(&w, &me(), &format!("/v1/runs/{RUN}"), &[]).await;
    assert_eq!(status, 200, "{d}");
    assert_eq!(d["riskDecisions"], json!({"decisions": [], "unread": true}));
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("risk decisions of run {RUN}: "))),
        "{logs:?}"
    );
}

#[tokio::test]
async fn i763_a_detail_with_more_decisions_than_a_reply_holds_drops_the_oldest_and_says_more() {
    let w = world();
    // Twenty-six decisions with a reason of 256 KiB each: about 6.6 MiB, more than one reply carries.
    let reason = "r".repeat(harness_protocol::messages::MAX_MESSAGE_TEXT_BYTES);
    for n in 1..=26 {
        let body = json!({"decisionId": id(n), "decision": "override", "reason": reason});
        let (status, v, _) = decide(&w, body).await;
        assert_eq!(status, 200, "{}", v["code"]);
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let d = detail(&w, RUN).await;
    let listed = d["riskDecisions"]["decisions"].as_array().unwrap();
    assert!(listed.len() < 26 && !listed.is_empty(), "{}", listed.len());
    assert_eq!(listed[0]["decisionId"], id(26).as_str(), "the newest stays");
    assert_eq!(d["riskDecisions"]["more"], true);
    let detail: harness_protocol::api::v1::RunDetail = serde_json::from_value(d).unwrap();
    assert!(control_api::handler::detail_fits_a_reply(&detail));
}

#[tokio::test]
async fn i763_a_failed_read_of_one_run_makes_the_calibration_partial() {
    let w = world();
    let (status, v, _) = decide(&w, json!({"decisionId": id(1), "decision": "accept"})).await;
    assert_eq!(status, 200, "{v}");
    *w.risk_down_for.lock().unwrap() = Some(LATER.into());
    let (status, v, logs) = chat_support::get_logged(&w, &me(), "/v1/risk/calibration", &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v,
        json!({"cases": 1, "agreed": 1, "overridden": 0, "reverted": 0, "agreementRate": 1.0, "runsRead": 2, "partial": true})
    );
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("risk decisions of run {LATER}: "))),
        "{logs:?}"
    );
}

#[tokio::test]
async fn i763_the_calibration_reads_at_most_its_pages_and_says_partial_past_them() {
    let w = World::new();
    let total = harness_protocol::risk_decision::MAX_CALIBRATION_RUNS as usize + 1;
    for n in 0..total {
        let run = chat_support::ulid(n as u64);
        w.add_run(run_item(
            &run,
            &me(),
            "complete",
            &chat_support::at(n as u64),
            json!({"mode": "s3-only"}),
        ));
    }
    let (status, v) = get(&w, &me(), "/v1/risk/calibration", &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v["runsRead"],
        harness_protocol::risk_decision::MAX_CALIBRATION_RUNS
    );
    assert_eq!(v["partial"], true);
    assert_eq!(v["cases"], 0);
    assert!(v.get("agreementRate").is_none(), "{v}");
}

#[test]
fn i763_the_most_runs_of_the_calibration_are_its_pages_of_runs() {
    assert_eq!(
        harness_protocol::risk_decision::MAX_CALIBRATION_RUNS as usize,
        harness_protocol::decisions::MAX_RUN_PAGES * control_api::aws::RUNS_PAGE as usize
    );
}

#[test]
fn i763_the_server_time_is_fixed_width_to_the_millisecond() {
    assert_eq!(
        control_api::ids::rfc3339_millis(1_791_982_800_007),
        "2026-10-14T13:00:00.007Z"
    );
    assert_eq!(
        control_api::ids::rfc3339_millis(0),
        "1970-01-01T00:00:00.000Z"
    );
    let now = control_api::ids::now_rfc3339_millis();
    assert_eq!(now.len(), 24, "{now}");
    assert!(harness_protocol::common::is_utc_timestamp(&now), "{now}");
}
