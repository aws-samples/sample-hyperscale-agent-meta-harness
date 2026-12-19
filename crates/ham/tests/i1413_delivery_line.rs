//! Issue 1413: `ham watch` and `ham runs` show the one line of a run whose repository delivery failed (`deliveryProblem`, protocol 1.90.0),
//! and their JSON views carry the member only when it is present: `ham watch --json` from the `delivery.ready` event, `ham runs` and
//! `ham runs --json` from the run's summary. A run without the member shows nothing new.

#![allow(clippy::unwrap_used)]

use ham::cli::{run_json, runs_line, runs_row_line};
use ham::watch::view_json;
use ham_core::run_index::{RunIndexItem, RunRow};
use ham_core::state::RunState;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000014Q3";

fn problem() -> Value {
    json!({"step": "pull-request", "reason": "unavailable: CodeCommit CreatePullRequest: MaximumOpenPullRequestsExceededException",
           "pushedBranch": format!("harness/{RUN}")})
}

fn the_line() -> String {
    format!(
        "Delivered as a zip; the pull request was not opened: unavailable: CodeCommit CreatePullRequest: MaximumOpenPullRequestsExceededException. The branch harness/{RUN} was pushed."
    )
}

fn summary(with: Option<Value>) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"},
        "createdAt": "2026-12-16T13:35:00Z", "ownerPrincipalArn": format!("arn:aws:sts::{}:assumed-role/Admin/me", harness_protocol::target::E2E_ACCOUNT),
    });
    if let Some(p) = with {
        v["deliveryProblem"] = p;
    }
    serde_json::from_value(v).unwrap()
}

fn row(with: Option<Value>) -> RunRow {
    let item = RunIndexItem {
        run_id: RUN.into(),
        created_at: "2026-12-16T13:35:00Z".into(),
        ..RunIndexItem::default()
    };
    RunRow::new(summary(with), Some(&item))
}

#[test]
fn i1413_the_runs_line_ends_with_the_line_of_the_problem() {
    let line = runs_line(&summary(Some(problem())));
    assert!(line.ends_with(&format!("  {}", the_line())), "{line}");
    let plain = runs_line(&summary(None));
    assert_eq!(
        line,
        format!("{plain}  {}", the_line()),
        "the only difference"
    );
    assert!(!plain.contains("not opened"), "{plain}");
    let row_line = runs_row_line(&row(Some(problem())));
    assert!(row_line.contains(&the_line()), "{row_line}");
}

#[test]
fn i1413_runs_json_carries_the_member_only_when_present() {
    let v = run_json(&row(Some(problem())));
    assert_eq!(v["deliveryProblem"], problem(), "{v}");
    let plain = run_json(&row(None));
    assert!(plain.get("deliveryProblem").is_none(), "{plain}");
}

fn ev(n: u8, t: EventType, v: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: u64::from(n),
        ts: "2026-12-16T13:35:00Z".into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
    }
}

fn watched(with: Option<Value>) -> RunState {
    let mut s = RunState::new(RUN);
    s.apply(ev(1, EventType::RunCreated, json!({})));
    s.apply(ev(
        2,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    ));
    let mut ready = json!({"artifactId": "ART1", "sha256": "ab".repeat(32), "sizeBytes": 2048});
    if let Some(p) = with {
        ready["deliveryProblem"] = p;
    }
    s.apply(ev(3, EventType::DeliveryReady, ready));
    s
}

#[test]
fn i1413_watch_json_carries_the_member_only_when_present() {
    let v = view_json(&watched(Some(problem())).view());
    assert_eq!(v["deliveryProblem"], problem(), "{v}");
    let plain = view_json(&watched(None).view());
    assert!(plain.get("deliveryProblem").is_none(), "{plain}");
}
