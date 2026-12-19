//! Issue 938, ruling 7, in the client: the stop of a run on its disk tells of itself with a `notify` event whose reason is
//! `disk_stop` (`harness_protocol::planned::DISK_STOP_NOTICE_REASON`). `ham` prints it as it prints the `disk_full` notice of a
//! worker of before: the worker's own sentence, or one plain sentence without one, and never the reason word. A `disk_full`
//! notice reads as before.
#![allow(clippy::unwrap_used)]

use ham_core::notice::{NOTICE_MAX_CHARS, notice_of};
use harness_protocol::envelope::Envelope;
use harness_protocol::planned::{DISK_FULL_REASON, DISK_STOP_NOTICE_REASON};
use serde_json::{Value, json};

const RUN: &str = "01M7Q3XK2D8RTV4B9N6C5HJWAE";

/// ULIDs that sort by `n`.
fn id(n: u32) -> String {
    format!("01M7Q3XK2D8RTV4B9N6C{n:06}")
}

fn notify(n: u32, value: Value) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": id(n), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": format!("2026-12-17T08:{:02}:07Z", n % 60), "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

const REFUSED: &str = "The session's storage refused a write while its files add up to 158 MiB of 1024 MiB, root 5343 MiB free. Prompts can fail while the storage refuses writes. Send a message with `ham say` to go on once the storage takes writes again (Cline may not be able to answer while it refuses them), or end the run with `ham finish` and keep what exists.";

const FULL: &str = "The session disk is full, workspace 975 MiB against a stop mark of 960 MiB, root 2400 MiB free. Prompts fail until space is freed.";

#[test]
fn i938_a_disk_stop_notice_prints_the_workers_sentence_without_its_word() {
    for (n, detail, head) in [
        (
            1,
            REFUSED,
            "The session's storage refused a write while its files add up to 158 MiB",
        ),
        (2, FULL, "The session disk is full, workspace 975 MiB"),
    ] {
        let e = notify(
            n,
            json!({"turn": 1, "kind": "notify", "reason": DISK_STOP_NOTICE_REASON, "outageMinutes": null, "detail": detail}),
        );
        let text = notice_of(&e).unwrap().text;
        assert!(
            !text.contains(DISK_STOP_NOTICE_REASON)
                && !text.contains(DISK_FULL_REASON)
                && !text.contains("Notice from the run"),
            "{text}"
        );
        assert!(text.starts_with(head), "{text}");
        assert!(text.chars().count() <= NOTICE_MAX_CHARS, "{text}");
    }
}

#[test]
fn i938_a_disk_stop_notice_without_a_sentence_says_the_run_stopped_on_a_disk_error() {
    for (n, value) in [
        (
            3,
            json!({"turn": 1, "kind": "notify", "reason": DISK_STOP_NOTICE_REASON}),
        ),
        (
            4,
            json!({"turn": 1, "kind": "notify", "reason": DISK_STOP_NOTICE_REASON, "detail": "  "}),
        ),
    ] {
        assert_eq!(
            notice_of(&notify(n, value)).unwrap().text,
            "The run stopped on a disk error."
        );
    }
}

#[test]
fn i938_a_disk_full_notice_of_an_older_worker_reads_as_the_disk_stop_notice() {
    for detail in [Some(FULL), None] {
        let mut old = json!({"turn": 1, "kind": "notify", "reason": DISK_FULL_REASON});
        let mut new = json!({"turn": 1, "kind": "notify", "reason": DISK_STOP_NOTICE_REASON});
        if let Some(d) = detail {
            old["detail"] = json!(d);
            new["detail"] = json!(d);
        }
        let old_text = notice_of(&notify(5, old)).unwrap().text;
        let new_text = notice_of(&notify(6, new)).unwrap().text;
        assert_eq!(old_text, new_text);
        assert!(!old_text.contains(DISK_FULL_REASON), "{old_text}");
    }
}
