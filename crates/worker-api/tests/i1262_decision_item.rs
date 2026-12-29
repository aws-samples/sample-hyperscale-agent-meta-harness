//! Issue 1262: a batch of `/internal/events` that holds a `decision.records` event keeps the newest set of the run's decision records in one
//! item (`RUN#<run>` / `DECISIONS#<agent>`), beside the events, which are stored as before; the event moves no run. A batch without one
//! writes no item, and an event of a known type with a payload that is no record set is stored as an event only.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::{EventsBatchRequest, PendingControl};
use harness_protocol::common::{Engine, Transport};
use harness_protocol::decisions::DecisionsItem;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{AgentItem, AgentStatus, CredsBinding, TurnItem};
use std::sync::Mutex;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, Store, StoreError,
    TokenContext, handle,
};

const ROLE: &str = "hamh-live-harness-worker-session";

#[derive(Default)]
struct World {
    events: Mutex<Vec<Envelope>>,
    decisions: Mutex<Vec<DecisionsItem>>,
}

impl Store for World {
    async fn get_turn(&self, _: &str, _: &str, _: u32) -> Result<Option<TurnItem>, StoreError> {
        Ok(None)
    }
    async fn mark_turn_ended(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
        Ok(())
    }
    async fn get_agent(&self, run: &str, agent: &str) -> Result<Option<AgentItem>, StoreError> {
        Ok(Some(AgentItem {
            run_id: run.into(),
            agent_id: agent.into(),
            task_id: "t1".into(),
            attempt: 1,
            runtime_arn: "arn".into(),
            runtime_session_id: "R1-direct-session-000000000000000000001".into(),
            generation: 1,
            engine: Engine::OPENCODE,
            engine_version: "1.18.32".into(),
            transport: Transport::Acp,
            model_id: "m".into(),
            pool: "p".into(),
            status: AgentStatus::Running,
            heartbeat_at: None,
            creds: Some(CredsBinding {
                nonce_sha256: CredsBinding::hash_nonce("n0"),
                revoked: false,
                tenant: "t".into(),
                mode: "repo".into(),
                session_policy: "{}".into(),
                completion_key_sha256: None,
                output_pins_required: None,
            }),
            version: 1,
            session_generation: None,
            generation_started_at: None,
            runtime_version: None,
            runtime_endpoint: None,
            engine_policy_version: None,
            harness_controls: vec![],
            features: vec![],
            capacity_provider_id: None,
            nonce_ciphertext: None,
            compute: None,
            fenced_generation: None,
            recover_after_stop: None,
            report_open: false,
        }))
    }
    async fn get_goal_status(&self, _: &str) -> Result<Option<GoalStatus>, StoreError> {
        Ok(Some(GoalStatus::Active))
    }
    async fn rotate_nonce(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
    async fn put_events(&self, _: &str, _: &str, events: &[Envelope]) -> Result<(), StoreError> {
        self.events.lock().unwrap().extend_from_slice(events);
        Ok(())
    }
    async fn put_decisions(&self, item: &DecisionsItem) -> Result<(), StoreError> {
        self.decisions.lock().unwrap().push(item.clone());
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
        _: &harness_protocol::common::Usage,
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
}

struct NoMint;
impl Minter for NoMint {
    async fn mint(
        &self,
        _: &MintPlan,
    ) -> Result<harness_protocol::api::internal::ProcessCredentials, MintError> {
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

fn deps() -> Deps<World, NoMint, NoCallbacks> {
    Deps {
        store: World::default(),
        minter: NoMint,
        callbacks: NoCallbacks,
        role_name: ROLE.into(),
        bucket: "b".into(),
    }
}

fn event(id: &str, t: EventType, value: serde_json::Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: id.into(),
        run_id: "R1".into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: 1,
        ts: "2026-12-09T20:00:00Z".into(),
        event_type: t,
        authority: Authority::Agent,
        payload: Payload::Inline { value },
    }
}

async fn post(d: &Deps<World, NoMint, NoCallbacks>, events: Vec<Envelope>) -> u16 {
    let batch = EventsBatchRequest {
        run_id: "R1".into(),
        agent_id: "direct".into(),
        events,
        take_controls: None,
    };
    let req = InternalRequest {
        method: "POST".into(),
        path: "/internal/events".into(),
        caller_arn: Some(format!(
            "arn:aws:sts::111122223333:assumed-role/{ROLE}/R1.direct"
        )),
        completion_key: None,
        body: serde_json::to_string(&batch).unwrap(),
    };
    handle(req, d).await.status
}

const SET: &str =
    r#"{"records": [{"path": ".ham/decisions/a.md", "text": "Question: Which way?\nPick: a\n"}]}"#;

#[tokio::test]
async fn i1262_a_batch_with_decision_records_keeps_the_newest_set_in_one_item_and_stores_the_events()
 {
    let d = deps();
    let set: serde_json::Value = serde_json::from_str(SET).unwrap();
    let status = post(
        &d,
        vec![
            event(
                "01M3B8X7YK000000000000001A",
                EventType::DecisionRecords,
                set.clone(),
            ),
            event(
                "01M3B8X7YK000000000000001B",
                EventType::TurnProgress,
                serde_json::json!({"kind": "x"}),
            ),
            event(
                "01M3B8X7YK000000000000001C",
                EventType::DecisionRecords,
                serde_json::json!({"records": []}),
            ),
        ],
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        d.store.events.lock().unwrap().len(),
        3,
        "every event is stored as before"
    );
    let items = d.store.decisions.lock().unwrap().clone();
    assert_eq!(items.len(), 1, "one write per batch: the newest set");
    assert_eq!(items[0].event_id, "01M3B8X7YK000000000000001C");
    assert_eq!(
        (items[0].run_id.as_str(), items[0].agent_id.as_str()),
        ("R1", "direct")
    );
    assert!(items[0].records.records.is_empty());
}

#[tokio::test]
async fn i1262_a_batch_without_decision_records_or_with_no_record_set_writes_no_item() {
    let d = deps();
    let status = post(
        &d,
        vec![
            event(
                "01M3B8X7YK000000000000002A",
                EventType::TurnProgress,
                serde_json::json!({"kind": "x"}),
            ),
            event(
                "01M3B8X7YK000000000000002B",
                EventType::DecisionRecords,
                serde_json::json!({"not": "a set"}),
            ),
        ],
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(d.store.events.lock().unwrap().len(), 2);
    assert!(d.store.decisions.lock().unwrap().is_empty());
}
