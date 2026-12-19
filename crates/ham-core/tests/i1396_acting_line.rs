//! Issue 1396: `ham watch` names the role that acted on a run when it is not the run's owner, in one plain line where each record is
//! shown: a message a controller sent (`message <id> sent by the role <arn>`), a cancel a controller made (`cancelled by the role <arn>`)
//! and a run a controller started from the owner's run (`started by the role <arn>`). The words come from `ham_core::acting::line`; a
//! record of the run owner's action has no `actingPrincipalArn` and shows nothing new.
#![allow(clippy::unwrap_used)]

use ham_core::acting::{self, Acted};
use ham_core::cancel_note::{CancelNote, KIND};
use ham_core::state::RunState;
use harness_protocol::api::v1::CancelRecorded;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};

const RUN: &str = "01M9ZQ0000000000000000R396";

fn controller() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/neutral-controller/runner")
}

fn cancel_event(acting: Option<&str>) -> Envelope {
    let mut value = json!({"kind": KIND, "requestedAt": "2026-12-16T09:05:00Z", "session": 1, "sessionLive": true});
    if let Some(a) = acting {
        value["actingPrincipalArn"] = json!(a);
    }
    Envelope {
        schema_version: 1,
        event_id: "01M9ZQ0000000000000000E396".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 1,
        ts: "2026-12-16T09:05:00Z".into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value },
    }
}

#[test]
fn i1396_the_one_line_names_the_role_for_each_record() {
    let who = controller();
    assert_eq!(
        acting::line(Acted::Cancel, &who),
        format!("cancelled by the role {who}")
    );
    assert_eq!(
        acting::line(Acted::Message("01M9ZQ0000000000000000M396"), &who),
        format!("message 01M9ZQ0000000000000000M396 sent by the role {who}")
    );
    assert_eq!(
        acting::line(Acted::Start, &who),
        format!("started by the role {who}")
    );
    // A value with a control character is shown as one plain line.
    let line = acting::line(Acted::Cancel, "arn:aws:sts::x:assumed-role/a\nb/c");
    assert!(!line.contains('\n'), "{line}");
}

#[test]
fn i1396_a_cancel_note_keeps_the_acting_role_and_its_watch_line_names_it() {
    let recorded: CancelRecorded = serde_json::from_value(json!({
        "requestedAt": "2026-12-16T09:05:00Z", "sessionLive": true, "actingPrincipalArn": controller()
    }))
    .unwrap();
    let note = CancelNote::of(&recorded).unwrap();
    assert_eq!(
        note.acting_line(),
        Some(format!("cancelled by the role {}", controller()))
    );
    // From the event `ham watch` reads, through the run's view.
    let mut state = RunState::new(RUN);
    state.apply(cancel_event(Some(&controller())));
    let view = state.view();
    let lines: Vec<String> = view
        .cancel
        .as_ref()
        .and_then(CancelNote::acting_line)
        .into_iter()
        .collect();
    assert_eq!(
        lines,
        vec![format!("cancelled by the role {}", controller())]
    );
}

#[test]
fn i1396_the_owners_own_cancel_shows_nothing_new() {
    let mut state = RunState::new(RUN);
    state.apply(cancel_event(None));
    let note = state.view().cancel.clone().unwrap();
    assert_eq!(note.acting_line(), None);
}

#[test]
fn i1396_a_message_and_a_started_run_name_the_role_only_when_the_record_carries_it() {
    let with: Value = json!({"messageId": "01M9ZQ0000000000000000M396", "seq": 1, "mode": "next", "state": "pending", "text": "t",
        "epochNo": 1, "acceptedAt": "2026-12-16T09:01:00Z", "updatedAt": "2026-12-16T09:01:00Z", "actingPrincipalArn": controller()});
    let m: harness_protocol::messages::MessageView = serde_json::from_value(with.clone()).unwrap();
    assert_eq!(
        acting::message_line(&m),
        Some(format!(
            "message 01M9ZQ0000000000000000M396 sent by the role {}",
            controller()
        ))
    );
    let mut own = with;
    own.as_object_mut().unwrap().remove("actingPrincipalArn");
    let m: harness_protocol::messages::MessageView = serde_json::from_value(own).unwrap();
    assert_eq!(acting::message_line(&m), None);
    let summary: harness_protocol::api::v1::RunSummary = serde_json::from_value(json!({
        "runId": RUN, "status": "active", "phase": "planning", "target": {"mode": "s3-only"}, "createdAt": "2026-12-16T09:00:00Z",
        "ownerPrincipalArn": format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Admin/owner"), "actingPrincipalArn": controller()
    }))
    .unwrap();
    assert_eq!(
        acting::started_line(&summary),
        Some(format!("started by the role {}", controller()))
    );
    let mut plain = summary;
    plain.acting_principal_arn = None;
    assert_eq!(acting::started_line(&plain), None);
}
