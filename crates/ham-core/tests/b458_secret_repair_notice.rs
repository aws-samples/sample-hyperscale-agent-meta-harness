//! Issue 470 review, finding 10: the service's `run.waiting` event of kind `secret-repair` (the run's one repair attempt after the
//! delivery gate refused it for secret findings alone) is shown: a notice in the conversation and a row on the run card. Both name the
//! session of the attempt and each place by rule, path and line, and the count the event leaves out; neither holds a matched value.
#![allow(clippy::unwrap_used)]

use ham_core::chat::{ChatInputs, ChatModel};
use ham_core::state::RunState;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01M7HJNPAZVSDBPKFS6FB44ZY4";

fn ev(n: u64, ts: &str, t: EventType, authority: Authority, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: n,
        ts: ts.into(),
        event_type: t,
        authority,
        payload: Payload::Inline { value: payload },
    }
}

fn repair() -> Value {
    json!({
        "kind": "secret-repair", "session": 2,
        "findings": [{"ruleId": "generic-api-key", "path": "docs/lifecycle/GOAL.md", "line": 3, "commit": "a".repeat(40)}],
        "leftOut": 4,
    })
}

fn events(with_repair: bool) -> Vec<Envelope> {
    let mut v = vec![
        ev(
            1,
            "2026-11-16T07:03:00Z",
            EventType::RunCreated,
            Authority::Harness,
            json!({"target": "s3-only"}),
        ),
        ev(
            2,
            "2026-11-16T07:03:01Z",
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "active", "phase": "green"}),
        ),
    ];
    if with_repair {
        v.push(ev(
            3,
            "2026-11-16T07:30:00Z",
            EventType::RunWaiting,
            Authority::Harness,
            repair(),
        ));
    }
    v
}

fn state_of(events: Vec<Envelope>) -> RunState {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s
}

const SENTENCE: &str = "The delivery check refused the work for what its secret scan flagged, so the harness started session 2 to remove it: rule generic-api-key at docs/lifecycle/GOAL.md line 3, and 4 more places. Its outcome is the repair session's. The harness then delivers the run's commits with each flagged string replaced, or the final tree as one new commit, scanned again.";

#[test]
fn b458_client_the_conversation_shows_the_secret_repair_notice() {
    let chat = ChatModel::from_progress_feed(&state_of(events(true)), &ChatInputs::default());
    let notice = chat
        .blocks
        .iter()
        .find(|b| b.body.starts_with("The delivery check refused the work"))
        .expect("a notice for the repair attempt");
    assert_eq!(notice.body, SENTENCE);
    assert_eq!(notice.origin, ham_core::chat::Origin::Harness);
    // TRIGGER PRESENT: a run without the event has no such notice.
    let chat = ChatModel::from_progress_feed(&state_of(events(false)), &ChatInputs::default());
    assert!(
        !chat
            .blocks
            .iter()
            .any(|b| b.body.contains("secret scan flagged"))
    );
}

#[test]
fn b458_client_the_run_card_shows_the_secret_repair_row() {
    let v = state_of(events(true)).view();
    let row = v.secret_repair.as_ref().map(|r| r.card_row());
    assert_eq!(
        row.as_deref(),
        Some(
            "Repair    session 2 was started to remove what the secret scan flagged at 5 places; the outcome is the repair session's"
        ),
    );
    let card = ham_core::render::final_card(&v, &Default::default());
    assert!(card.contains("Repair    session 2"), "{card}");
    assert!(state_of(events(false)).view().secret_repair.is_none());
}

/// Issue 470, second review, N6: the row stays on the card of a run that ended blocked after the attempt, so it says the session was
/// started to remove what the scan flagged, never that it removed it.
#[test]
fn b458_client_the_card_row_says_the_repair_session_was_started_to_remove_the_findings() {
    let mut all = events(true);
    all.push(ev(
        4,
        "2026-11-16T08:00:00Z",
        EventType::GoalBlocked,
        Authority::Harness,
        json!({"reason": "bundle validation failed: secret docs/lifecycle/GOAL.md"}),
    ));
    let v = state_of(all).view();
    let row = v.secret_repair.as_ref().map(|r| r.card_row()).unwrap();
    assert_eq!(
        row,
        "Repair    session 2 was started to remove what the secret scan flagged at 5 places; the outcome is the repair session's"
    );
    assert!(!row.contains("removes what"), "{row}");
    let card = ham_core::render::final_card(&v, &Default::default());
    assert!(card.contains(&row), "{card}");
}
