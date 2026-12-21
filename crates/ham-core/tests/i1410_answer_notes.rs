//! Issue 1410: at a run's end the worker's goal module writes one `goal-loop` note for each message of the user that the engine's last
//! message gives no line for (phase `unanswered`) or says it did not act on (phase `not-acted`). The client has no arm of its own for these
//! two phases: it shows a `goal-loop` note of a phase it does not know by the event's own `text` (`notice::goal_loop`, the `other` arm),
//! so every client at the base shows the two lines as the worker wrote them. This test pins that behaviour: it held at the base before
//! the worker wrote either phase, and it must keep holding, since the worker adds no member, no event type and no schema for them.
#![allow(clippy::unwrap_used)]

use ham_core::notice::{NoticeKind, notice_of, notice_of_for};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";

fn goal(n: u32, value: Value) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": "2026-12-20T08:15:00Z", "type": "turn.progress", "authority": "agent", "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

const UNANSWERED: &str = "Goal loop: Cline's last message has no line for your message 2; the run does not say whether it acted on it.";
const NOT_ACTED: &str =
    "Goal loop: OpenCode says it did not act on your message 1: superseded by message 2; nothing.";

#[test]
fn i1410_the_client_shows_an_unanswered_note_by_its_own_text() {
    let n = notice_of(&goal(
        1,
        json!({"turn": 1, "kind": "goal-loop", "phase": "unanswered", "message": 2, "text": UNANSWERED}),
    ))
    .unwrap();
    assert_eq!(n.kind, NoticeKind::GoalLoop);
    assert_eq!(n.text, UNANSWERED);
}

#[test]
fn i1410_the_client_shows_a_not_acted_note_by_its_own_text_on_either_engine() {
    let e = goal(
        2,
        json!({"turn": 1, "kind": "goal-loop", "phase": "not-acted", "message": 1, "text": NOT_ACTED}),
    );
    for engine in ["cline", "opencode"] {
        let n = notice_of_for(&e, ham_core::engines::find(engine).unwrap()).unwrap();
        assert_eq!(n.kind, NoticeKind::GoalLoop, "{engine}");
        assert_eq!(n.text, NOT_ACTED, "{engine}");
    }
}

#[test]
fn i1410_a_note_with_no_text_still_reads_as_a_goal_loop_line() {
    let n = notice_of(&goal(
        3,
        json!({"turn": 1, "kind": "goal-loop", "phase": "unanswered", "message": 1}),
    ))
    .unwrap();
    assert_eq!(n.kind, NoticeKind::GoalLoop);
    assert_eq!(n.text, "Goal loop: unanswered.");
}
