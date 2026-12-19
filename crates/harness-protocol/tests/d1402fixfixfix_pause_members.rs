//! Issue 1420 (protocol 1.90.0, the review of run D1402fixfix): the pause a run waits in before a new session. The Run item carries
//! `pauseWait` (the session the pause comes before, when it ends and the task token of the run machine's wait) while the run waits; the
//! summary carries `pause` without the token. Both are optional: an item and a summary without them are byte for byte those of the base,
//! and a reader of the base's types reads the new ones.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{RunPause, RunSummary};
use harness_protocol::store::{PauseWait, RunItem};
use serde_json::json;

const RUN: &str = "01MA1420PAUSE0000000000001";

fn item_text(extra: &str) -> String {
    format!(
        r#"{{"runId":"{RUN}","ownerPrincipalArn":"arn:aws:sts::111122223333:assumed-role/Admin/tester","promptSha256":"{}","target":{{"mode":"s3-only"}},"status":"active","phase":"green","enginePolicyVersion":1,"createdAt":"2026-12-17T08:00:00Z"{extra},"version":3}}"#,
        "cd".repeat(32)
    )
}

#[test]
fn d1402fixfixfix_a_run_item_without_a_pause_is_byte_for_byte_the_item_before() {
    let text = item_text("");
    let item: RunItem = serde_json::from_str(&text).unwrap();
    assert!(item.pause_wait.is_none());
    assert_eq!(serde_json::to_string(&item).unwrap(), text);
}

#[test]
fn d1402fixfixfix_the_pause_of_a_run_item_is_written_back_as_it_was_read() {
    let text = item_text(
        r#","pauseWait":{"session":2,"endsAt":"2026-12-17T08:35:00Z","taskToken":"token-a"}"#,
    );
    let item: RunItem = serde_json::from_str(&text).unwrap();
    assert_eq!(
        item.pause_wait.as_deref(),
        Some(&PauseWait {
            session: 2,
            ends_at: "2026-12-17T08:35:00Z".into(),
            task_token: "token-a".into(),
        })
    );
    assert_eq!(serde_json::to_string(&item).unwrap(), text);
}

#[test]
fn d1402fixfixfix_a_summary_carries_the_pause_without_a_token_and_reads_as_before_without_it() {
    let plain = json!({"runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-17T08:00:00Z", "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/Admin/tester"});
    let s: RunSummary = serde_json::from_value(plain.clone()).unwrap();
    assert!(s.pause.is_none());
    assert_eq!(serde_json::to_value(&s).unwrap(), plain);
    let mut paused = plain;
    paused["pause"] = json!({"session": 2, "endsAt": "2026-12-17T08:35:00Z"});
    let s: RunSummary = serde_json::from_value(paused.clone()).unwrap();
    assert_eq!(
        s.pause,
        Some(RunPause {
            session: 2,
            ends_at: "2026-12-17T08:35:00Z".into()
        })
    );
    assert_eq!(serde_json::to_value(&s).unwrap(), paused);
    // The summary's pause has no member for a token: a token sent to it is not read.
    let mut with_token = paused;
    with_token["pause"]["taskToken"] = json!("token-a");
    let s: RunSummary = serde_json::from_value(with_token).unwrap();
    assert!(!serde_json::to_string(&s).unwrap().contains("token-a"));
}
