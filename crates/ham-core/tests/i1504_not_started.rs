//! Issue 1504: a run did not start when the service stored it `blocked` in the phase `planning`, and nothing else says so: the status line,
//! the card and the session watch read the stored status and phase, never the label or the words of a reason.
#![allow(clippy::unwrap_used)]

use ham_core::render::{FinalCard, final_card, final_card_shown, status_line};
use ham_core::session_watch::{Kind, transitions};
use ham_core::state::{RunState, RunView};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const WHY: &str = "the scan of the attached files found 1 line(s)";

/// The harness's events of a run stored as `status` in `phase`, with the label of a session that failed before its prompt or hung after it.
fn events(status: &str, phase: &str, name: &str) -> Vec<Envelope> {
    let events: [(EventType, Value); 3] = [
        (
            EventType::GoalStatus,
            json!({"status": "active", "phase": "green"}),
        ),
        (
            EventType::GoalStatus,
            json!({"status": status, "phase": phase}),
        ),
        (
            EventType::RunCompleted,
            json!({"status": status, "label": format!("{name} did not start"), "detail": WHY}),
        ),
    ];
    events
        .into_iter()
        .enumerate()
        .map(|(n, (event_type, value))| Envelope {
            schema_version: 1,
            event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
            run_id: "R1".into(),
            task_id: None,
            agent_id: None,
            seq: 1,
            ts: "2026-12-29T02:00:00Z".into(),
            event_type,
            authority: Authority::Harness,
            payload: Payload::Inline { value },
        })
        .collect()
}

fn view(status: &str, phase: &str, name: &str) -> RunView {
    let mut s = RunState::new("R1");
    for e in events(status, phase, name) {
        s.apply(e);
    }
    s.view()
}

fn texts(v: &RunView) -> [String; 3] {
    let card = FinalCard::default();
    [
        status_line(v),
        final_card(v, &card),
        final_card_shown(v, &card),
    ]
}

#[test]
fn i1504_the_line_and_the_card_of_a_run_that_did_not_start_say_so_for_every_engine() {
    for name in ["Cline", "OpenCode", "Codex"] {
        let v = view("blocked", "planning", name);
        for text in texts(&v) {
            assert!(text.contains("R1 blocked (did not start)"), "{text}");
            assert!(text.contains(&format!("{name} did not start")), "{text}");
            assert!(
                !text.contains("complete") && !text.contains("deliver"),
                "{text}"
            );
        }
        assert!(texts(&v)[1].contains(WHY));
    }
}

/// The label is agentd's, also for a session that hung after its prompt: what the service stored stands.
#[test]
fn i1504_the_label_alone_never_says_that_a_run_did_not_start() {
    for (status, phase, want) in [
        ("complete", "delivering", "R1 complete (delivered)"),
        ("stalled", "delivering", "R1 stalled (delivered)"),
        ("blocked", "delivering", "R1 blocked (delivering)"),
        ("cleared", "planning", "R1 cleared (planning)"),
    ] {
        let v = view(status, phase, "Cline");
        for text in &texts(&v)[..2] {
            assert!(text.contains(want), "TRIGGER PRESENT: {want}: {text}");
        }
    }
}

/// A session watch reports the status the service stored.
#[test]
fn i1504_a_session_watch_reports_the_stored_status() {
    for (status, phase, kind) in [
        ("complete", "delivering", Kind::Complete),
        ("blocked", "planning", Kind::Blocked),
    ] {
        let summary: RunSummary = serde_json::from_value(json!({"runId": "R1", "status": status, "phase": phase,
            "target": {"mode": "s3-only"}, "createdAt": "2026-12-29T02:00:00Z",
            "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "statusReason": "blocked: why"}))
        .unwrap();
        let events = events(status, phase, "Cline");
        let all = transitions(&summary, &events, true);
        let kinds: Vec<Kind> = all.iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [kind], "TRIGGER PRESENT");
        assert_eq!(all[0].transition_id, events[1].event_id);
    }
}
