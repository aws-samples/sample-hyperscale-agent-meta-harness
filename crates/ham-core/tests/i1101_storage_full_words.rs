//! What the client says when the service starts no new session because the lost session's storage was nearly full.
//!
//! The event of the lost session carries `storageFull` (the use of the storage the service read back and the stop mark of the worker's
//! disk rule) and `then: end`. The sentences say why no new session starts and what keeps the workspace folder off that storage, in
//! both tenses and on the card. An event without the member keeps the words it had.
//!
//! Item: issue 1101.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::SessionLost;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000000S7";

fn event(payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: "01K6A0000000000000000000W1".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 1,
        ts: "2026-12-02T23:23:16Z".into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value: payload },
    }
}

fn payload(storage: Option<Value>) -> Value {
    let mut v = json!({
        "kind": "session-lost", "session": 1, "decidedAt": "2026-12-02T23:23:16Z",
        "lastHeartbeatAt": "2026-12-02T23:12:01Z", "cause": "no-heartbeat", "silenceS": 600,
        "lostInARow": 1, "limit": 3, "then": "end", "delivers": "copy"
    });
    if let Some(s) = storage {
        v["storageFull"] = s;
    }
    v
}

const HEAD: &str = "Session 1 was lost: the service received no heartbeat from it for 600 seconds (the last one came at 2026-12-02 \
                    23:12 UTC).";
const COMPUTE: &str = "A follow-up run on --compute instances, where the stage has such machines, keeps the workspace folder on \
                       the machine's own disk: ham continue <runId> --compute instances starts one, and ham resume keeps this run's \
                       compute.";

#[test]
fn i1101_the_run_says_why_no_new_session_starts_on_a_nearly_full_storage() {
    let lost = SessionLost::parse(&event(payload(Some(
        json!({"usedMib": 944, "stopMarkMib": 960}),
    ))))
    .unwrap();
    assert_eq!(
        lost.sentence(),
        format!(
            "{HEAD} Its storage was nearly full, 944 MiB used against a stop mark of 960 MiB, and a new session would start from the \
             same files, so no new session starts: the run ends and the service delivers the last saved copy. {COMPUTE}"
        )
    );
    assert_eq!(lost.sentence_started(), lost.sentence());
    assert_eq!(
        lost.card_row(),
        "Lost      session 1: last heartbeat 2026-12-02 23:12 UTC, called lost 23:23 UTC; its storage was nearly full \
         (944 MiB used against a stop mark of 960 MiB), so no new session started and the run ended"
    );
    assert_eq!(
        serde_json::to_value(&lost).unwrap(),
        payload(Some(json!({"usedMib": 944, "stopMarkMib": 960}))),
        "the member goes back out as it came"
    );
}

#[test]
fn i1101_a_walk_cut_short_says_at_least() {
    let lost = SessionLost::parse(&event(payload(Some(
        json!({"usedMib": 870, "stopMarkMib": 960, "partial": true}),
    ))))
    .unwrap();
    assert!(
        lost.sentence().contains(
            "Its storage was nearly full, at least 870 MiB used against a stop mark of 960 MiB,"
        ),
        "{}",
        lost.sentence()
    );
}

#[test]
fn i1101_an_event_without_the_member_keeps_its_words() {
    let lost = SessionLost::parse(&event(payload(None))).unwrap();
    assert_eq!(
        lost.sentence(),
        format!(
            "{HEAD} No new session starts, so the run ends and the service delivers the last saved copy."
        )
    );
    assert!(
        !lost.sentence().contains("--compute"),
        "{}",
        lost.sentence()
    );
}
