//! Issue 885 in `ham watch`: what the run says about a message of the user (a `/now` message that could not interrupt and goes out
//! after this turn, a message the engine took behind its round and did not read) is printed in line mode once for each notice, in the
//! worker's own sentence, and the JSON view carries the same notices as `messageNotices`. The run screen showed them; line mode and the
//! JSON view did not.
#![allow(clippy::unwrap_used)]

use ham::watch::{LineMemo, view_json};
use ham_core::state::RunState;
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const NOT_INTERRUPTED: &str = "could not interrupt; delivered after this turn";
const NOT_READ: &str = "not read; the run ended before this message was reached";

fn notify(n: u32, reason: &str, detail: &str, message: &str) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": format!("2026-11-21T08:00:{:02}Z", n), "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": {"turn": 1, "kind": "notify", "reason": reason, "detail": detail, "messageId": message}}
    }))
    .unwrap()
}

fn two_messages() -> RunState {
    let mut s = RunState::new(RUN);
    s.apply(notify(4, "message-not-interrupted", NOT_INTERRUPTED, "m-1"));
    s.apply(notify(9, "message-not-read", NOT_READ, "m-2"));
    s
}

#[test]
fn line_mode_prints_each_notice_about_a_message_once_in_the_workers_sentence() {
    let mut s = two_messages();
    let mut memo = LineMemo::new();
    assert_eq!(
        memo.lines(&s.view(), 0),
        vec![NOT_INTERRUPTED.to_string(), NOT_READ.to_string()]
    );
    assert!(
        memo.lines(&s.view(), 1).is_empty(),
        "the same view again prints nothing"
    );
    // A later notice is a new event: it is printed, and nothing older.
    s.apply(notify(
        20,
        "message-not-interrupted",
        NOT_INTERRUPTED,
        "m-3",
    ));
    assert_eq!(memo.lines(&s.view(), 2), vec![NOT_INTERRUPTED.to_string()]);
    // A run that said nothing about a message prints nothing for it.
    assert!(
        LineMemo::new()
            .lines(&RunState::new(RUN).view(), 0)
            .is_empty()
    );
}

#[test]
fn the_json_view_carries_the_notices_about_messages_and_only_a_view_that_has_them() {
    let with = view_json(&two_messages().view());
    assert_eq!(
        with["messageNotices"],
        json!([
            {"at": "2026-11-21T08:00:04Z", "reason": "message-not-interrupted", "messageId": "m-1", "text": NOT_INTERRUPTED},
            {"at": "2026-11-21T08:00:09Z", "reason": "message-not-read", "messageId": "m-2", "text": NOT_READ},
        ])
    );
    assert!(
        view_json(&RunState::new(RUN).view())
            .get("messageNotices")
            .is_none()
    );
}

#[test]
fn the_run_screen_notice_is_the_workers_sentence_alone() {
    let view = two_messages().view();
    let texts: Vec<&str> = view.notices.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts, [NOT_INTERRUPTED, NOT_READ]);
}
