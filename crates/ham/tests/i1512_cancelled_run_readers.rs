//! Issue 1512: what a person and a script read of a run the user cancelled: the run's card, `ham runs`, `ham runs --json` and the last
//! object of `ham watch --json`. Each repeats the label and the detail the harness wrote, so none names the provider once the label is the
//! user's stop. These tests pin the readers; the label is chosen in agentd (`crates/agentd/tests/i1512_cancel_before_the_error.rs`).
#![allow(clippy::unwrap_used)]

use ham::cli::{run_json, runs_row_line};
use ham::watch::insert_result;
use ham_core::render::{FinalCard, final_card};
use ham_core::run_index::{RunIndexItem, RunRow};
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Map, Value, json};

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01K6A0000000000000000000S7";
const LABEL: &str = "Cline stopped: you stopped the run";
const DETAIL: &str = "the user's cancel came first; the run then ended: engine error -32603: Internal error: Service unavailable";

fn event(n: u8, event_type: EventType, value: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: u64::from(n),
        ts: "2026-12-24T09:30:00Z".into(),
        event_type,
        authority: Authority::Harness,
        payload: Payload::Inline { value },
    }
}

fn cancelled() -> RunView {
    let mut s = RunState::new(RUN);
    s.apply(event(1, EventType::RunCreated, json!({})));
    s.apply(event(
        2,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    ));
    s.apply(event(
        3,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "stopped_by_user", "label": LABEL, "detail": DETAIL}),
    ));
    s.view()
}

#[test]
fn i1512_the_card_of_a_cancelled_run_names_the_cancel() {
    let card = final_card(
        &cancelled(),
        &FinalCard {
            local_path: "/downloads/run.zip".into(),
            presigned_url: None,
            expires_at: None,
            usage: None,
            tests: None,
            flow: None,
            check: None,
            label_missing_after: None,
            session: None,
            outside_prompts: None,
            failed_output: Vec::new(),
        },
    );
    assert!(card.contains(&format!("Outcome   {LABEL}\n")), "{card}");
    assert!(card.contains(&format!("Detail    {DETAIL}")), "{card}");
    assert!(card.contains(" complete (delivered)"), "{card}");
    assert!(!card.contains("provider"), "{card}");
}

#[test]
fn i1512_the_last_object_of_the_watch_names_the_cancel() {
    let mut o = Map::new();
    insert_result(&mut o, &cancelled());
    assert_eq!(
        Value::Object(o),
        json!({"outcome": "stopped_by_user", "label": LABEL, "detail": DETAIL})
    );
}

#[test]
fn i1512_the_run_list_of_a_cancelled_run_names_no_provider() {
    let summary = serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-24T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
        "cancelRequestedAt": "2026-12-24T09:29:58Z",
    }))
    .unwrap();
    let row = RunRow::new(
        summary,
        Some(&RunIndexItem {
            run_id: RUN.into(),
            created_at: "2026-12-24T07:20:00Z".into(),
            outcome: Some(LABEL.into()),
            ..RunIndexItem::default()
        }),
    );
    let line = runs_row_line(&row);
    assert!(line.contains("  complete (delivered)  "), "{line}");
    assert!(!line.contains("provider"), "{line}");
    let v = run_json(&row);
    assert_eq!(v["outcome"], LABEL);
    assert_eq!(v.get("providerDetail"), None);
}
