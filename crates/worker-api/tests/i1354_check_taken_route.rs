//! Issue 1354 (protocol 1.90.0): the outcome `check-taken` through `POST /internal/message-outcome`, the real handler over the real ledger on
//! the in-memory table. The incarnation that holds the claim takes a check result with the claim's attempt and the message is `delivered`
//! with no turn; another incarnation is refused (409) and the message is not delivered; a body of 1.89.0 (`released`) is read as before.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::{PendingControl, ProcessCredentials};
use harness_protocol::common::Usage;
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::GoalStatus;
use harness_protocol::messages::{MessageNotice, MessageState, SendMessageRequest};
use harness_protocol::store::{AgentItem, TurnItem};
use message_ledger::mem::MemTable;
use message_ledger::{Ledger, LedgerError, ManualClock};
use serde_json::{Value, json};
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, Store, StoreError,
    TokenContext, handle,
};

const ROLE: &str = "hamh-direct-harness-worker-session";
const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const GEN: &str = "01M5G000000000000000000001";
const GEN2: &str = "01M5G000000000000000000002";
const MID: &str = "01M5A2R7K3C9XJ4D8E6F000001";
const HEAD: &str = "3b1f0c9d2e4a6b8c0d1e2f3a4b5c6d7e8f901234";
/// 2026-10-16T14:02:11Z
const T0: i64 = 1_792_159_331;

struct Fake {
    table: MemTable,
    clock: ManualClock,
}

impl Fake {
    fn ledger(&self) -> Ledger<MemTable, ManualClock> {
        Ledger::with_clock(self.table.clone(), self.clock.clone())
    }
}

impl Store for Fake {
    async fn get_turn(&self, _: &str, _: &str, _: u32) -> Result<Option<TurnItem>, StoreError> {
        Ok(None)
    }
    async fn mark_turn_ended(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
        Ok(())
    }
    async fn get_agent(&self, _: &str, _: &str) -> Result<Option<AgentItem>, StoreError> {
        Ok(None)
    }
    async fn get_goal_status(&self, _: &str) -> Result<Option<GoalStatus>, StoreError> {
        Ok(Some(GoalStatus::Active))
    }
    async fn rotate_nonce(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
    async fn put_events(&self, _: &str, _: &str, _: &[Envelope]) -> Result<(), StoreError> {
        Ok(())
    }
    async fn record_heartbeat(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
        Ok(())
    }
    async fn record_turn_complete(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
        Ok(())
    }
    async fn record_turn_usage(
        &self,
        _: &str,
        _: &str,
        _: u32,
        _: &Usage,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    async fn record_turn_transcript(
        &self,
        _: &str,
        _: &str,
        _: u32,
        _: &harness_protocol::transcript::TranscriptSummary,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    async fn take_controls(&self, _: &str, _: &str) -> Result<Vec<PendingControl>, StoreError> {
        Ok(vec![])
    }
    async fn message_notices(&self, run: &str) -> Result<Vec<MessageNotice>, LedgerError> {
        self.ledger().notices(run).await
    }
    async fn message_outcome(
        &self,
        r: &harness_protocol::messages::OutcomeRequest,
    ) -> Result<harness_protocol::messages::OutcomeResponse, LedgerError> {
        self.ledger()
            .outcome(
                &r.run_id,
                &r.generation,
                &r.epoch,
                &r.message_id,
                r.attempt,
                &r.outcome,
            )
            .await
    }
}

struct NoMint;
impl Minter for NoMint {
    async fn mint(&self, _: &MintPlan) -> Result<ProcessCredentials, MintError> {
        Err(MintError("unused".into()))
    }
}

struct NoCallbacks;
impl Callbacks for NoCallbacks {
    async fn turn_done(&self, _: &str, _: &TokenContext, _: &str) -> Result<(), CallbackError> {
        Ok(())
    }
    async fn turn_alive(&self, _: &str, _: &TokenContext) -> Result<(), CallbackError> {
        Ok(())
    }
}

/// Message `MID`, a passed check result, claimed by incarnation `GEN` in session s1: the deps and the claim's attempt.
async fn claimed() -> (Deps<Fake, NoMint, NoCallbacks>, u32) {
    let f = Fake {
        table: MemTable::new(),
        clock: ManualClock::at(T0),
    };
    let l = f.ledger();
    l.report_session(RUN, GEN, "s1", 1).await.unwrap();
    let owner = format!(
        "arn:aws:sts::{}:assumed-role/Admin/me",
        harness_protocol::target::E2E_ACCOUNT
    );
    let req: SendMessageRequest = serde_json::from_value(
        json!({"messageId": MID, "text": "Round R-17 passed.", "mode": "next",
        "check": {"roundId": "R-17", "headSha": HEAD, "outcome": "passed"}}),
    )
    .unwrap();
    l.admit(RUN, &owner, &req).await.unwrap();
    let got = l.claim(RUN, GEN, "s1", Some(MID), 1, false).await.unwrap();
    let harness_protocol::messages::ClaimResponse::Claimed { messages, .. } = got else {
        panic!("{got:?}");
    };
    let d = Deps {
        store: f,
        minter: NoMint,
        callbacks: NoCallbacks,
        role_name: ROLE.into(),
        bucket: "b".into(),
    };
    (d, messages[0].attempt)
}

async fn post(
    d: &Deps<Fake, NoMint, NoCallbacks>,
    generation: &str,
    attempt: u32,
    outcome: Value,
) -> (u16, Value) {
    let body = json!({"runId": RUN, "agentId": "direct", "generation": generation, "epoch": "s1", "messageId": MID,
        "attempt": attempt, "outcome": outcome});
    let req = InternalRequest {
        method: "POST".into(),
        path: "/direct/internal/message-outcome".into(),
        caller_arn: Some(format!(
            "arn:aws:sts::{}:assumed-role/{ROLE}/{RUN}.direct",
            harness_protocol::target::E2E_ACCOUNT
        )),
        completion_key: None,
        body: body.to_string(),
    };
    let out = handle(req, d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn i1354_the_route_takes_check_taken_from_the_claims_holder() {
    let (d, attempt) = claimed().await;
    let (status, v) = post(&d, GEN, attempt, json!({"kind": "check-taken"})).await;
    assert_eq!(status, 200, "TRIGGER: the route takes check-taken: {v}");
    assert_eq!(v["state"], "delivered");
    let m = d
        .store
        .ledger()
        .get_message(RUN, MID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (m.state, m.delivered_turn, m.detail),
        (MessageState::Delivered, None, None)
    );
}

#[tokio::test]
async fn i1354_the_route_refuses_check_taken_from_another_incarnation_and_changes_nothing() {
    let (d, attempt) = claimed().await;
    d.store
        .ledger()
        .report_session(RUN, GEN2, "s2", 1)
        .await
        .unwrap();
    let (status, v) = post(&d, GEN2, attempt, json!({"kind": "check-taken"})).await;
    assert_eq!(status, 409, "{v}");
    let m = d
        .store
        .ledger()
        .get_message(RUN, MID)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(m.state, MessageState::Delivered, "{m:?}");
}

/// Guard: an outcome of 1.89.0 is read as before.
#[tokio::test]
async fn i1354_an_outcome_of_1_89_0_is_read_as_before() {
    let (d, attempt) = claimed().await;
    let (status, v) = post(&d, GEN, attempt, json!({"kind": "released"})).await;
    assert_eq!((status, v["state"].as_str()), (200, Some("pending")), "{v}");
}
