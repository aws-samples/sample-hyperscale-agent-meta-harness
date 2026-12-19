//! Review of issue 1354's first run (finding 3): the module's production store, `HttpMessageStore`, carries a claim's check result. A
//! claim by id and a claim without an id (what the agent holds) bring `check`; `check_of` gives it back for that message and for no other;
//! `check-taken` goes to the outcome route with the epoch and the attempt of the claim, with no detail. The transport is a fake that
//! records every request and answers from a script, so no network is used.
#![allow(clippy::unwrap_used)]

use agentd::BoxFuture;
use agentd::direct::messages::MessageStore;
use agentd::direct::messages::http::{HttpMessageStore, Transport};
use harness_protocol::messages::{CheckOutcome, MessageOutcome, OutcomeRequest};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const RUN: &str = "01M9C0RB7X2Q5T8V1W4Y6Z3K0A";
const GEN: &str = "01M9C0RB7X2Q5T8V1W4Y6Z3GEN";
const CHECKED: &str = "01M9C0SD2F4H6J8K0M2N4P6R8T";
const PLAIN: &str = "01M9C0SD2F4H6J8K0M2N4P6R9V";
const HEAD: &str = "fedcba9876543210fedcba9876543210fedcba98";

#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<(u16, Value)>>,
    seen: Mutex<Vec<(String, Value)>>,
}

impl Script {
    fn reply(&self, status: u16, body: Value) {
        self.replies.lock().unwrap().push_back((status, body));
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.seen.lock().unwrap().clone()
    }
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
            let (s, b) = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| panic!("no reply scripted for {path}"));
            Ok((s, b.to_string().into_bytes()))
        })
    }
}

fn check() -> Value {
    json!({"roundId": "R-31", "headSha": HEAD, "outcome": "passed", "failingTests": [], "logRefs": ["private-log-31"]})
}

/// A claim answer with the checked message (attempt `attempt`, session number 3) and a plain one.
fn claimed(attempt: u32) -> Value {
    json!({"outcome": "claimed", "messages": [
        {"messageId": CHECKED, "seq": 1, "mode": "next", "epochNo": 3, "attempt": attempt, "text": "Round R-31 passed.",
         "acceptedAt": "2026-12-17T08:00:00Z", "check": check()},
        {"messageId": PLAIN, "seq": 2, "mode": "next", "epochNo": 3, "attempt": 1, "text": "An ordinary message.",
         "acceptedAt": "2026-12-17T08:00:01Z"}
    ]})
}

fn outcome_ok() -> Value {
    json!({"messageId": CHECKED, "state": "delivered"})
}

fn store() -> (Arc<Script>, HttpMessageStore) {
    let t = Arc::new(Script::default());
    let s = HttpMessageStore::new(t.clone(), RUN, "direct", GEN);
    (t, s)
}

#[tokio::test]
async fn d1354pfix_a_claim_by_id_carries_the_check_and_check_taken_posts_the_claims_epoch_and_attempt()
 {
    let (t, s) = store();
    assert!(s.check_of(CHECKED).is_none(), "nothing claimed yet");
    t.reply(200, claimed(2));
    s.claim(CHECKED, "sess-3").await.unwrap();
    let c = s
        .check_of(CHECKED)
        .expect("TRIGGER: the claim's check is kept for the message");
    assert_eq!(
        (c.round_id.as_str(), c.head_sha.as_str(), c.outcome),
        ("R-31", HEAD, CheckOutcome::Passed)
    );
    assert_eq!(c.log_refs, ["private-log-31"]);
    assert!(
        s.check_of(PLAIN).is_none(),
        "a message without check has none"
    );
    // The session moves on after the claim; the outcome still names the session the message was claimed in.
    t.reply(
        200,
        json!({"epochNo": 4, "held": 0, "deliveryUnknown": 0, "admission": "open"}),
    );
    s.report_epoch("sess-4", 4).await.unwrap();
    t.reply(200, outcome_ok());
    s.check_taken(CHECKED).await.unwrap();
    let (path, body) = t.requests().pop().unwrap();
    assert_eq!(path, "/internal/message-outcome");
    assert_eq!(body["outcome"], json!({"kind": "check-taken"}), "{body}");
    let typed: OutcomeRequest = serde_json::from_value(body).unwrap();
    assert_eq!(
        (
            typed.epoch.as_str(),
            typed.attempt,
            typed.message_id.as_str()
        ),
        ("sess-3", 2, CHECKED)
    );
    assert_eq!(typed.outcome, MessageOutcome::CheckTaken);
    assert_eq!(
        (typed.run_id.as_str(), typed.generation.as_str()),
        (RUN, GEN)
    );
}

#[tokio::test]
async fn d1354pfix_what_the_agent_holds_carries_the_check_too() {
    let (t, s) = store();
    t.reply(
        200,
        json!({"epochNo": 3, "held": 0, "deliveryUnknown": 0, "admission": "open"}),
    );
    s.report_epoch("sess-3", 3).await.unwrap();
    let mut reply = claimed(1);
    reply["redelivered"] = json!(true);
    t.reply(200, reply);
    let held = s.held("sess-3").await.unwrap();
    assert_eq!(held.len(), 2);
    assert_eq!(
        s.check_of(CHECKED).map(|c| c.round_id),
        Some("R-31".to_string()),
        "TRIGGER: the held answer's check is kept"
    );
    assert!(s.check_of(PLAIN).is_none());
    t.reply(200, outcome_ok());
    s.check_taken(CHECKED).await.unwrap();
    let body = t.requests().pop().unwrap().1;
    assert_eq!(
        (body["epoch"].as_str(), body["attempt"].as_u64()),
        (Some("sess-3"), Some(1))
    );
    assert_eq!(body["outcome"]["kind"], "check-taken");
    assert!(body["outcome"].get("detail").is_none(), "{body}");
}
