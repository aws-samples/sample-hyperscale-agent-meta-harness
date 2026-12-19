//! Issue 883: what the user guide says about a cancelled run, held to the client's own words. Each test reads a sentence or a member
//! name from the code and asks that the guide quotes it; none pins the guide's own wording.
//!
//! * The form of `ham cancel` for a run with no session that answers ends with the `--discard` sentence, which the guide quotes.
//! * The guide quotes the `Lost` row of a session that was asked to end, as the client renders it.
//! * The guide names the members that tell a delivery of the files read back from a delivery of a saved copy, as they are serialized.
#![allow(clippy::unwrap_used)]

use ham_core::cancel_note::CancelNote;
use ham_core::lost_session::{
    CAUSE_END_REQUESTED, FROM_RECOVERED, KIND, LostRecovery, SessionLost, THEN_RESTART,
};
use harness_protocol::direct::{MAX_LOST_SLICES, SESSION_LOST_AFTER_S};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::json;

fn guide() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/user-guide.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn i883_the_guide_says_how_each_form_of_ham_cancel_ends() {
    let e = Envelope {
        schema_version: 1,
        event_id: "01J9ZZZZZZ0000000000000001".into(),
        run_id: "01M7NR6YRER7CQGR5ZV0D6D49J".into(),
        task_id: None,
        agent_id: None,
        seq: 1,
        ts: "2026-11-17T07:05:22Z".into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({"kind": ham_core::cancel_note::KIND, "requestedAt": "2026-11-17T07:05:22Z", "session": 1,
                          "sessionLive": false}),
        },
    };
    let last = CancelNote::parse(&e)
        .unwrap()
        .answer_lines("<runId>")
        .pop()
        .unwrap();
    assert!(
        last.ends_with("ham cancel <runId> --discard ends the run now and delivers nothing."),
        "TRIGGER PRESENT: the form of a run with no session that answers ends with the discard sentence: {last}"
    );
    // The sentence after the option, as the client prints it, is in the guide.
    let (_, said) = last
        .split_once("--discard ")
        .unwrap_or_else(|| panic!("{last}"));
    assert!(
        guide().contains(&format!("`ham cancel <runId> --discard` {said}")),
        "the guide quotes how the form of a run with no session that answers ends: {said}"
    );
}

#[test]
fn i883_the_guide_shows_the_lost_row_of_a_session_asked_to_end() {
    let lost = SessionLost {
        cancelled_at: None,
        storage_full: None,
        end_reason: None,
        pause_s: None,
        start_failure: None,
        kind: KIND.to_string(),
        session: 1,
        decided_at: "2026-11-17T07:16:22Z".into(),
        last_heartbeat_at: Some("2026-11-17T07:14:40Z".into()),
        cause: CAUSE_END_REQUESTED.to_string(),
        silence_s: SESSION_LOST_AFTER_S,
        lost_in_a_row: 1,
        limit: Some(MAX_LOST_SLICES),
        then: THEN_RESTART.to_string(),
        next_session: Some(2),
        from: Some(FROM_RECOVERED.to_string()),
        saved_at: None,
        delivers: None,
        ended_at: Some("2026-11-17T07:15:07Z".into()),
        recovery: Some(LostRecovery {
            tried: true,
            used: true,
            kept: true,
            ..LostRecovery::default()
        }),
        read_back_session: Some(1),
        run_id: String::new(),
    };
    let row = lost.card_row().replace("2026-11-17 07:15 UTC", "<time>");
    assert_eq!(
        row,
        "Lost      session 1: asked to end <time>; session 2 started from the files read back from session 1's storage",
        "TRIGGER PRESENT: the row of a session asked to end"
    );
    assert!(
        guide().contains(&format!("`{row}`")),
        "the guide shows the row of a session that was asked to end"
    );
}

#[test]
fn i883_the_guide_names_the_members_that_tell_the_files_read_back_from_a_saved_copy() {
    // The member of the lost-session word that names the session read back, as the client serializes it.
    let lost = SessionLost {
        cancelled_at: None,
        storage_full: None,
        end_reason: None,
        pause_s: None,
        start_failure: None,
        kind: KIND.to_string(),
        session: 1,
        decided_at: "2026-11-17T07:16:22Z".into(),
        last_heartbeat_at: None,
        cause: CAUSE_END_REQUESTED.to_string(),
        silence_s: SESSION_LOST_AFTER_S,
        lost_in_a_row: 1,
        limit: Some(MAX_LOST_SLICES),
        then: "end".to_string(),
        next_session: None,
        from: None,
        saved_at: None,
        delivers: Some(ham_core::lost_session::DELIVERS_COPY.to_string()),
        ended_at: None,
        recovery: None,
        read_back_session: Some(1),
        run_id: String::new(),
    };
    let v = serde_json::to_value(&lost).unwrap();
    let member = "readBackSession";
    assert_eq!(
        v[member],
        json!(1),
        "the client serializes the member so: {v}"
    );
    let guide = guide();
    assert!(
        guide.contains(&format!("`{member}`")),
        "the guide names `{member}`"
    );
    assert!(
        guide.contains(&format!(
            "`\"delivers\": \"{}\"`",
            ham_core::lost_session::DELIVERS_COPY
        )),
        "the guide names the value of `delivers` that both deliveries carry"
    );
}
