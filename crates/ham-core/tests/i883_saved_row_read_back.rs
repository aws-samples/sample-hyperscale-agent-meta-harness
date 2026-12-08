//! Issue 883: the `Saved` row of the card of a run whose newest copy is the files the service read back. `ham pull <runId>
//! --snapshot` downloads the copy the run goes on from or ended with: the files read back, while no later session saved a copy of its
//! own (control-api `snapshot.rs`). The row said that the command downloads the saved copy; it now says that it downloads the newer
//! files read back. A run whose files read back were not used keeps the row it had.
#![allow(clippy::unwrap_used)]

use ham_core::render::{FinalCard, final_card};
use ham_core::state::RunState;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01M7NR6YRER7CQGR5ZV0D6D49J";
const HEAD: &str = "29a235e2ea242b5e494b8dca989a4ea841132055";

fn at(secs: i64) -> String {
    format!("2026-11-17T07:{:02}:{:02}Z", secs / 60, secs % 60)
}

fn ev(n: u64, secs: i64, t: EventType, authority: Authority, value: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: n,
        ts: at(secs),
        event_type: t,
        authority,
        payload: Payload::Inline { value },
    }
}

/// A run that saved one copy in session 1, whose session the service called lost after the cancel, with `lost` merged into that
/// word, and that then ended.
fn card_of(lost: Value) -> String {
    let mut word = json!({
        "kind": ham_core::lost_session::KIND, "session": 1, "decidedAt": at(900), "lastHeartbeatAt": at(300),
        "cause": "no-heartbeat", "silenceS": 600, "lostInARow": 1, "limit": 3, "then": "end", "delivers": "copy",
        "cancelledAt": at(322)
    });
    for (k, x) in lost.as_object().unwrap() {
        word[k] = x.clone();
    }
    let events = vec![
        ev(
            1,
            188,
            EventType::RunCreated,
            Authority::Harness,
            json!({"target": "s3-only"}),
        ),
        ev(
            2,
            189,
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "active", "phase": "green"}),
        ),
        ev(
            3,
            250,
            EventType::TurnProgress,
            Authority::Agent,
            json!({"turn": 1, "savedCopy": {"at": at(250), "count": 3, "headSha": HEAD, "session": 1}}),
        ),
        ev(4, 900, EventType::RunWaiting, Authority::Harness, word),
        ev(
            5,
            960,
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "complete", "phase": "delivering"}),
        ),
    ];
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    final_card(&s.view(), &FinalCard::default())
}

fn saved_row(card: &str) -> String {
    card.lines()
        .find(|l| l.starts_with("Saved     "))
        .unwrap_or_else(|| panic!("{card}"))
        .to_string()
}

#[test]
fn i883_the_saved_row_names_the_files_read_back_that_the_command_downloads() {
    let card = card_of(
        json!({"recovery": {"tried": true, "used": true, "kept": true}, "readBackSession": 1}),
    );
    assert_eq!(
        saved_row(&card),
        format!(
            "Saved     2026-11-17 07:04 UTC, while the run worked; ham pull {RUN} --snapshot downloads the newer files the service \
             read back from session 1's storage"
        ),
        "{card}"
    );
}

#[test]
fn i883_a_run_whose_files_read_back_were_not_used_keeps_the_saved_row() {
    let card = card_of(
        json!({"recovery": {"tried": true, "used": false, "reason": "storage-older", "kept": true}}),
    );
    assert_eq!(
        saved_row(&card),
        format!(
            "Saved     2026-11-17 07:04 UTC, while the run worked; ham pull {RUN} --snapshot downloads it"
        ),
        "{card}"
    );
}

/// A later session that started from the files read back and saved a copy of its own: that copy is the newest, `--snapshot`
/// downloads it, and the row keeps its words.
#[test]
fn i883_a_later_sessions_own_copy_keeps_the_saved_row() {
    let restart = json!({
        "kind": ham_core::lost_session::KIND, "session": 1, "decidedAt": at(300), "lastHeartbeatAt": at(200),
        "cause": "end-requested", "silenceS": 600, "lostInARow": 1, "limit": 3, "then": "restart", "nextSession": 2,
        "from": "recovered", "recovery": {"tried": true, "used": true, "kept": true}, "readBackSession": 1
    });
    let events = vec![
        ev(
            1,
            188,
            EventType::RunCreated,
            Authority::Harness,
            json!({"target": "s3-only"}),
        ),
        ev(
            2,
            189,
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "active", "phase": "green"}),
        ),
        ev(3, 300, EventType::RunWaiting, Authority::Harness, restart),
        ev(
            4,
            400,
            EventType::TurnProgress,
            Authority::Agent,
            json!({"turn": 1, "savedCopy": {"at": at(400), "count": 4, "headSha": HEAD, "session": 2}}),
        ),
        ev(
            5,
            960,
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "complete", "phase": "delivering"}),
        ),
    ];
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    let card = final_card(&s.view(), &FinalCard::default());
    assert!(
        saved_row(&card).ends_with(&format!("; ham pull {RUN} --snapshot downloads it")),
        "{card}"
    );
}

/// A run that went on from the files read back and whose next session has saved no copy yet: `--snapshot` downloads those files,
/// and the row says so.
#[test]
fn i883_a_run_that_goes_on_from_the_files_read_back_names_them() {
    let restart = json!({
        "kind": ham_core::lost_session::KIND, "session": 1, "decidedAt": at(300), "lastHeartbeatAt": at(260),
        "cause": "end-requested", "silenceS": 600, "lostInARow": 1, "limit": 3, "then": "restart", "nextSession": 2,
        "from": "recovered", "recovery": {"tried": true, "used": true, "kept": true}, "readBackSession": 1
    });
    let events = vec![
        ev(
            1,
            188,
            EventType::RunCreated,
            Authority::Harness,
            json!({"target": "s3-only"}),
        ),
        ev(
            2,
            189,
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "active", "phase": "green"}),
        ),
        ev(
            3,
            250,
            EventType::TurnProgress,
            Authority::Agent,
            json!({"turn": 1, "savedCopy": {"at": at(250), "count": 3, "headSha": HEAD, "session": 1}}),
        ),
        ev(4, 300, EventType::RunWaiting, Authority::Harness, restart),
        ev(
            5,
            960,
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "complete", "phase": "delivering"}),
        ),
    ];
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    let card = final_card(&s.view(), &FinalCard::default());
    assert!(
        saved_row(&card).ends_with(
            "--snapshot downloads the newer files the service read back from session 1's storage"
        ),
        "{card}"
    );
}
