//! Review of issue 1325 (finding 1): `GET /v1/runs?messages=1` carries each row's messages without their text and their history. A run may
//! hold 4 MiB of message text (`MAX_RUN_MESSAGE_BYTES`); the whole page of two such runs would pass the answer limit of the Lambda proxy
//! (about 6 MB, counted after the second escaping), and `ham runs --json` reads only the state of each message. The cut-down row keeps what
//! the client's words read: the id, the order, the mode, the state, the session number, the reason, the detail and the turn, and the
//! run's current session number.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, at, get_logged, run_item};
use harness_protocol::messages::{MAX_MESSAGE_TEXT_BYTES, MessagesPage};
use serde_json::{Value, json};

/// The bytes `v` takes inside the Lambda proxy answer: the JSON of the page is a string there, so it is escaped a second time.
fn proxied_len(v: &Value) -> usize {
    serde_json::to_string(&serde_json::to_string(v).unwrap())
        .unwrap()
        .len()
}

fn rid(i: u64) -> String {
    format!("01K5{i:022}")
}

fn mid(run: u64, n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E{run:02}{n:06}")
}

/// A page of 16 messages of the largest size, made of quotation marks (each is two bytes in JSON and four after the second escaping):
/// the first delivered in turn 3, the second rejected at the run's end, the rest failed with a detail.
fn large_page(run: &str, i: u64) -> MessagesPage {
    let text = "\"".repeat(MAX_MESSAGE_TEXT_BYTES / 2);
    let messages: Vec<Value> = (1..=16u32)
        .map(|n| {
            let mut m = json!({
                "messageId": mid(i, n), "seq": n, "mode": "next", "state": "failed", "text": text, "epochNo": 1,
                "detail": "not-sent: the run ended before the prompt was written",
                "acceptedAt": "2026-12-12T10:00:00Z", "updatedAt": "2026-12-12T10:05:00Z",
                "history": [{"state": "pending", "at": "2026-12-12T10:00:00Z"}, {"state": "failed", "at": "2026-12-12T10:05:00Z"}],
            });
            if n == 1 {
                m["state"] = json!("delivered");
                m["deliveredTurn"] = json!(3);
                m.as_object_mut().unwrap().remove("detail");
            }
            if n == 2 {
                m["state"] = json!("rejected");
                m["reason"] = json!("run-sealed");
                m.as_object_mut().unwrap().remove("detail");
            }
            m
        })
        .collect();
    serde_json::from_value(json!({
        "runId": run, "messages": messages, "admission": "closed", "epoch": "sess-2", "epochNo": 2, "watermark": 16
    }))
    .unwrap()
}

#[tokio::test]
async fn d1325bfix_the_run_list_carries_each_message_without_its_text_and_stays_small() {
    let w = World::new();
    for i in 1..=2u64 {
        let id = rid(i);
        w.add_run(run_item(
            &id,
            ME,
            "complete",
            &at(i),
            json!({"mode": "s3-only"}),
        ));
        w.message_pages
            .lock()
            .unwrap()
            .insert(id.clone(), large_page(&id, i));
    }
    // TRIGGER PRESENT: the two whole pages alone pass the 6 MB answer limit of the Lambda proxy.
    let whole: usize = w
        .message_pages
        .lock()
        .unwrap()
        .values()
        .map(|p| proxied_len(&serde_json::to_value(p).unwrap()))
        .sum();
    assert!(whole > 6 * 1000 * 1000, "{whole}");
    let (status, body, logs) = get_logged(&w, ME, "/v1/runs", &[("messages", "1")]).await;
    assert_eq!(status, 200, "{logs:?}");
    let size = proxied_len(&body);
    assert!(
        size < 64 * 1024,
        "the list answer is {size} bytes after the second escaping"
    );
    for i in 1..=2u64 {
        let row = body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["runId"] == rid(i))
            .cloned()
            .unwrap_or_else(|| panic!("no row of run {i}: {body}"));
        let page = &row["messages"];
        assert_eq!(page["epochNo"], 2, "{page}");
        let list = page["messages"].as_array().unwrap();
        assert_eq!(list.len(), 16, "{page}");
        for m in list {
            assert!(m.get("text").is_none(), "{m}");
            assert!(m.get("history").is_none(), "{m}");
        }
        assert_eq!(
            list[0],
            json!({"messageId": mid(i, 1), "seq": 1, "mode": "next", "state": "delivered", "epochNo": 1, "deliveredTurn": 3})
        );
        assert_eq!(
            list[1],
            json!({"messageId": mid(i, 2), "seq": 2, "mode": "next", "state": "rejected", "epochNo": 1, "reason": "run-sealed"})
        );
        assert_eq!(
            list[2],
            json!({"messageId": mid(i, 3), "seq": 3, "mode": "next", "state": "failed", "epochNo": 1,
                   "detail": "not-sent: the run ended before the prompt was written"})
        );
    }
}
