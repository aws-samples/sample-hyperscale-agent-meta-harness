//! Review of issue 1325's second run (finding 2, the wire): agentd's production store posts the outcome `not-read` (protocol 1.87.0) for a
//! message the run names not read, with the run's sentence, for the session and the attempt of the message's claim.
#![allow(clippy::unwrap_used)]

use agentd::BoxFuture;
use agentd::direct::messages::MessageStore;
use agentd::direct::messages::http::{HttpMessageStore, Transport};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const NOT_READ: &str = "not read; the run ended before this message was reached";

/// A transport that answers from a script and keeps what it was asked.
#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<(u16, String)>>,
    seen: Mutex<Vec<(String, Value)>>,
}

impl Transport for Script {
    fn post<'a>(
        &'a self,
        path: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        Box::pin(async move {
            self.seen
                .lock()
                .unwrap()
                .push((path.to_string(), serde_json::from_slice(&body).unwrap()));
            let (s, b) = self.replies.lock().unwrap().pop_front().unwrap();
            Ok((s, b.into_bytes()))
        })
    }
}

/// Finding 2, the wire: the production store posts the outcome `not-read` with the run's sentence, for the claim's session and attempt.
#[tokio::test]
async fn d1325bfix_the_store_posts_not_read_with_the_runs_sentence_for_the_claims_attempt() {
    const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
    const MSG: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
    const GEN: &str = "01M5A0000000000000000000GE";
    let t = Arc::new(Script::default());
    let s = HttpMessageStore::new(t.clone(), RUN, "direct", GEN);
    t.replies.lock().unwrap().push_back((
        200,
        json!({"outcome": "claimed", "messages": [{"messageId": MSG, "seq": 1, "mode": "next", "epochNo": 3, "attempt": 2,
               "text": "also update the README", "acceptedAt": "2026-12-12T10:00:00Z"}]})
        .to_string(),
    ));
    t.replies.lock().unwrap().push_back((
        200,
        json!({"messageId": MSG, "state": "delivered"}).to_string(),
    ));
    s.claim(MSG, "sess-3").await.unwrap();
    s.not_read(MSG).await.unwrap();
    let seen = t.seen.lock().unwrap().clone();
    assert_eq!(seen[1].0, "/internal/message-outcome");
    assert_eq!(
        seen[1].1,
        json!({"runId": RUN, "agentId": "direct", "generation": GEN, "epoch": "sess-3", "messageId": MSG, "attempt": 2,
               "outcome": {"kind": "not-read", "detail": NOT_READ}})
    );
}
