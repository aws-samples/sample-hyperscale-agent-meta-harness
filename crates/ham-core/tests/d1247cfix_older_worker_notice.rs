//! Review of issue 1247 part B, finding 4: the service's `run.waiting` event of kind `older-worker` (a session of the run needed a member its
//! older worker image does not read, today only the repair of secret findings) is shown: one notice of the conversation with the service's
//! sentence, the model the run screen prints (`crates/ham/src/tui/app.rs`, `ChatModel::from_progress_feed`). A run without the event shows
//! nothing of it; an agent's event of the same kind is no word of the service.
#![allow(clippy::unwrap_used)]

use ham_core::chat::{ChatInputs, ChatModel, Origin};
use ham_core::state::RunState;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01M7HJNPAZVSDBPKFS6FB44ZY4";

const SENTENCE: &str = "This run's worker is older than the stage: it cannot take the repair of secret findings. The run goes on without it.";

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

fn older(authority: Authority) -> Envelope {
    ev(
        3,
        "2026-12-10T07:30:00Z",
        EventType::RunWaiting,
        authority,
        json!({"kind": "older-worker", "text": SENTENCE, "session": 2, "imageProtocol": "1.80.0",
            "members": ["slice.secretFindings"]}),
    )
}

fn state_of(extra: Option<Envelope>) -> RunState {
    let mut s = RunState::new(RUN);
    s.apply(ev(
        1,
        "2026-12-10T07:03:00Z",
        EventType::RunCreated,
        Authority::Harness,
        json!({"target": "s3-only"}),
    ));
    s.apply(ev(
        2,
        "2026-12-10T07:03:01Z",
        EventType::GoalStatus,
        Authority::Harness,
        json!({"status": "active", "phase": "green"}),
    ));
    if let Some(e) = extra {
        s.apply(e);
    }
    s
}

#[test]
fn d1247cfix_the_conversation_shows_the_older_worker_sentence_once() {
    let state = state_of(Some(older(Authority::Harness)));
    let chat = ChatModel::from_progress_feed(&state, &ChatInputs::default());
    let notices: Vec<_> = chat.blocks.iter().filter(|b| b.body == SENTENCE).collect();
    assert_eq!(notices.len(), 1, "{:?}", chat.blocks);
    assert_eq!(notices[0].origin, Origin::Harness);
    // TRIGGER PRESENT: without the event, or with an agent's event of the same kind, nothing is shown.
    for s in [state_of(None), state_of(Some(older(Authority::Agent)))] {
        let chat = ChatModel::from_progress_feed(&s, &ChatInputs::default());
        assert!(
            !chat
                .blocks
                .iter()
                .any(|b| b.body.contains("older than the stage"))
        );
    }
}

/// Issue 1247 part B (H9): when the service's word that the run's worker is older than the stage follows the event of the repair attempt for
/// the same session, no repair session ran: the Repair row of the run card says that it was not started and why, never that it was started.
#[test]
fn d1247cfix_the_repair_row_says_the_session_was_not_started_when_the_worker_is_older() {
    let repair = ev(
        3,
        "2026-12-10T07:29:00Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "secret-repair", "session": 2,
               "findings": [{"ruleId": "generic-api-key", "path": "src/app.py", "line": 3, "commit": "a".repeat(40)}], "leftOut": 0}),
    );
    let mut s = state_of(Some(repair.clone()));
    let started = s
        .view()
        .secret_repair
        .as_ref()
        .map(|r| r.card_row())
        .unwrap();
    assert!(
        started.contains("session 2 was started"),
        "TRIGGER PRESENT: alone, the attempt reads as started: {started}"
    );
    let mut later = older(Authority::Harness);
    later.seq = 4;
    later.event_id = "01J9ZZZZZZ0000000000000004".into();
    s.apply(later);
    let v = s.view();
    let row = v.secret_repair.as_ref().map(|r| r.card_row()).unwrap();
    assert_eq!(
        row,
        "Repair    session 2 was not started: the run's worker is older than the stage and cannot take the repair of secret findings"
    );
    let card = ham_core::render::final_card(&v, &Default::default());
    assert!(card.contains(&row), "{card}");
    assert!(!card.contains("was started to remove"), "{card}");
    // an older-worker word of another session leaves the row as it was
    let mut s = state_of(Some(repair));
    let mut other = older(Authority::Harness);
    other.seq = 4;
    other.event_id = "01J9ZZZZZZ0000000000000004".into();
    if let Payload::Inline { value } = &mut other.payload {
        value["session"] = json!(3);
    }
    s.apply(other);
    assert_eq!(
        s.view()
            .secret_repair
            .as_ref()
            .map(|r| r.card_row())
            .unwrap(),
        started
    );
}
