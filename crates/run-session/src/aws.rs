//! DynamoDB, KMS, S3, AgentCore and CodeArtifact implementations of [`crate::ports`].
//!
//! The adapters are `DynamoStore`, `KmsTokens`, `S3Blobs`, `AgentCoreSessions` and `CodeArtifactTokens`, trimmed to what
//! the six ops call. Items are the harness-protocol serde types plus `PK` and `SK` from their key builders.

use crate::error::RunSessionError;
use crate::ports::{
    Blobs, ObjectInfo, ObjectPage, PackageTokens, Res, SearchWrite, Sessions, Store, TagMarks,
    Tokens, VocabRead,
};
use aws_sdk_dynamodb::types::{
    AttributeValue, KeysAndAttributes, Put, Select, TransactWriteItem, Update,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use control_api::aws::head_of;
use dispatcher::endpoints::{EndpointState, Pin};
use ham_core::run_index::{owner_pk, search_sk};
use ham_core::runtag::dynamo::{self, Answered, Av, PutSpec, UpdateSpec};
use ham_core::runtag::edit::TagState;
use ham_core::runtag::vocab::VocabItem;
use harness_protocol::direct::DIRECT_AGENT_ID;
use harness_protocol::envelope::{Envelope, EventType, Payload};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::orchestration::RunCompletedPayload;
use harness_protocol::store::append::{
    Cancelled, Chunk, Offer, Reserve, ShardHead, event_item_bytes, plan_append,
};
use harness_protocol::store::{AgentItem, EventItem, GoalItem, Keyed, RunItem, TurnItem, keys};
use message_ledger::dynamo::DynamoTable;
use message_ledger::{CloseReason, Ledger, NextSession};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
pub use worker_api::aws::{context_error as context, sdk_context_error as sdk_context};
use worker_api::handler::TokenContext;

type Item = HashMap<String, AttributeValue>;

fn s(v: impl Into<String>) -> AttributeValue {
    AttributeValue::S(v.into())
}

fn unavailable(m: impl Into<String>) -> RunSessionError {
    RunSessionError::Unavailable(m.into())
}

fn item_of<T: Serialize + Keyed>(t: &T) -> Res<Item> {
    let key = t.key();
    let mut item: Item = serde_dynamo::to_item(t).map_err(|e| unavailable(e.to_string()))?;
    item.insert("PK".into(), s(key.pk));
    item.insert("SK".into(), s(key.sk));
    Ok(item)
}

fn status_word(x: GoalStatus) -> AttributeValue {
    s(serde_json::to_value(x)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default())
}

fn phase_word(x: GoalPhase) -> AttributeValue {
    s(serde_json::to_value(x)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default())
}

fn conditional_failed(
    e: &aws_sdk_dynamodb::error::SdkError<
        aws_sdk_dynamodb::operation::update_item::UpdateItemError,
    >,
) -> bool {
    e.as_service_error()
        .is_some_and(|se| se.is_conditional_check_failed_exception())
}

fn put_conditional_failed(
    e: &aws_sdk_dynamodb::error::SdkError<aws_sdk_dynamodb::operation::put_item::PutItemError>,
) -> bool {
    e.as_service_error()
        .is_some_and(|se| se.is_conditional_check_failed_exception())
}

/// Issue 309: whether one of the first `own` actions of a cancelled transaction (the writer's own: a status update, the Run and
/// Goal puts) carries the ConditionalCheckFailed. Only that is a lost race; a ConditionalCheckFailed of the shard head or of an event put
/// beside another code is no answer of the writer's own condition and is retried.
fn own_condition_failed(
    e: &aws_sdk_dynamodb::error::SdkError<
        aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError,
    >,
    own: usize,
) -> bool {
    e.as_service_error().is_some_and(|se| match se {
        aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError::TransactionCanceledException(t) => t
            .cancellation_reasons()
            .iter()
            .take(own)
            .any(|r| r.code() == Some("ConditionalCheckFailed")),
        _ => false,
    })
}

/// A value of a tag writer's spec as DynamoDB takes it: text, a number, a list of text, or a set of text.
fn av(v: &Av) -> AttributeValue {
    match v {
        Av::S(text) => AttributeValue::S(text.clone()),
        Av::N(n) => AttributeValue::N(n.to_string()),
        Av::L(items) => {
            AttributeValue::L(items.iter().map(|t| AttributeValue::S(t.clone())).collect())
        }
        Av::Ss(items) => AttributeValue::Ss(items.clone()),
    }
}

/// A list of tags as the item holds it: a list of text, all of it or nothing (one entry of another type makes the list unreadable, and
/// the tag lists that are not removals only hide a tag when they are lost), or a set of text. Any other type is no list.
fn tag_list(v: Option<&AttributeValue>) -> Vec<String> {
    match v {
        Some(AttributeValue::L(items)) => items
            .iter()
            .map(|i| i.as_s().ok().cloned())
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default(),
        Some(AttributeValue::Ss(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// The tags the person removed, read for what can be read: the person's removal wins on every read, so a list that is only partly readable
/// keeps the entries it can read, and a lone text is a list of one. Only a value that is no text at all is no removal.
fn removed_list(v: Option<&AttributeValue>) -> Vec<String> {
    match v {
        Some(AttributeValue::L(items)) => items
            .iter()
            .filter_map(|i| i.as_s().ok().cloned())
            .collect(),
        Some(AttributeValue::Ss(items)) => items.clone(),
        Some(AttributeValue::S(text)) => vec![text.clone()],
        _ => Vec::new(),
    }
}

/// What the vocabulary read decodes an item of the window into: the three projected attributes and nothing else. It is deliberately not
/// the run-index item, which needs a run id and a creation time that the projection does not return.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct VocabRow {
    run_tags: Vec<String>,
    run_tags_user: Vec<String>,
    run_tags_off: Vec<String>,
}

/// The key of the item that counts the stage's active Instances sessions: a string set `runs` of run ids.
const INSTANCES_SLOTS_PK: &str = "STAGE#instances";
const INSTANCES_SLOTS_SK: &str = "ACTIVE";

#[derive(Clone, Debug)]
pub struct DynamoStore {
    pub client: aws_sdk_dynamodb::Client,
    pub table: String,
    /// The research route's table; `None` writes no policy row.
    pub research_table: Option<String>,
}

impl DynamoStore {
    /// Writes a task token of the Turn item `n`: `name` is the member that holds it.
    async fn set_token(
        &self,
        run_id: &str,
        agent_id: &str,
        n: u32,
        name: &str,
        ciphertext: &str,
    ) -> Res<()> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::turn_sk(agent_id, n)))
            .update_expression(format!("SET {name} = :c"))
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(":c", s(ciphertext))
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn get_item<T: DeserializeOwned>(&self, pk: String, sk: String) -> Res<Option<T>> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(pk))
            .key("SK", s(sk))
            .consistent_read(true)
            .send()
            .await
            .map_err(|e| unavailable(sdk_context(&e)))?;
        match out.item {
            Some(item) => serde_dynamo::from_item(item)
                .map(Some)
                .map_err(|e| unavailable(e.to_string())),
            None => Ok(None),
        }
    }

    async fn put(&self, item: Item, condition: Option<&str>) -> Res<bool> {
        let res = self
            .client
            .put_item()
            .table_name(&self.table)
            .set_item(Some(item))
            .set_condition_expression(condition.map(str::to_string))
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Ok(false)
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    fn versioned_update(
        &self,
        sk: &str,
        run_id: &str,
        status: GoalStatus,
        version: u64,
        aborted: Option<AttributeValue>,
    ) -> Res<TransactWriteItem> {
        let mut expr = "SET #status = :status, #v = :next".to_string();
        let mut update = Update::builder()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(sk))
            .condition_expression("#v = :v")
            .expression_attribute_names("#v", "version")
            .expression_attribute_names("#status", "status")
            .expression_attribute_values(":status", status_word(status))
            .expression_attribute_values(":next", AttributeValue::N(version.to_string()))
            .expression_attribute_values(
                ":v",
                AttributeValue::N(version.saturating_sub(1).to_string()),
            );
        if let Some(a) = aborted {
            expr.push_str(", #aborted = :aborted");
            update = update
                .expression_attribute_names("#aborted", "aborted")
                .expression_attribute_values(":aborted", a);
        }
        let update = update
            .update_expression(expr)
            .build()
            .map_err(|e| unavailable(context(e)))?;
        Ok(TransactWriteItem::builder().update(update).build())
    }

    /// One `UpdateItem` of a tag writer on the run's search item, exactly as the spec of `ham_core::runtag::dynamo` says. `false` when the
    /// condition failed.
    async fn send_tag_update(&self, run: &RunItem, spec: &UpdateSpec) -> Res<bool> {
        let mut update = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(&run.owner_principal_arn)))
            .key("SK", s(search_sk(&run.created_at, &run.run_id)))
            .update_expression(&spec.expression);
        if let Some(condition) = &spec.condition {
            update = update.condition_expression(condition);
        }
        for (alias, name) in &spec.names {
            update = update.expression_attribute_names(alias, name);
        }
        for (alias, value) in &spec.values {
            update = update.expression_attribute_values(alias, av(value));
        }
        match update.send().await {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    /// A consistent read of some tag attributes of the search item at `sk` in `owner`'s partition (aliased names, so no attribute is ever
    /// read as a reserved word).
    async fn tag_attributes(&self, owner: &str, sk: String, names: &[&str]) -> Res<Option<Item>> {
        let mut get = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(owner)))
            .key("SK", s(sk))
            .consistent_read(true);
        let mut projection = Vec::new();
        for name in names {
            let alias = format!("#{name}");
            get = get.expression_attribute_names(&alias, *name);
            projection.push(alias);
        }
        let out = get
            .projection_expression(projection.join(", "))
            .send()
            .await
            .map_err(|e| unavailable(sdk_context(&e)))?;
        Ok(out.item)
    }

    /// Row R43: a put of `item` that holds only while no item has its key.
    fn create_only<T: Serialize + Keyed>(&self, item: &T) -> Res<TransactWriteItem> {
        let put = Put::builder()
            .table_name(&self.table)
            .set_item(Some(item_of(item)?))
            .condition_expression("attribute_not_exists(PK)")
            .build()
            .map_err(|e| unavailable(context(e)))?;
        Ok(TransactWriteItem::builder().put(put).build())
    }
}

impl DynamoStore {
    /// The payload of the newest event of `kind` that the harness wrote for the run; one that cannot be read is passed over.
    async fn newest_payload<T: DeserializeOwned>(
        &self,
        run_id: &str,
        kind: EventType,
    ) -> Res<Option<T>> {
        // Issue 1213: harness events are on shard 0 and sort by their ULID; the events of a run's end are among the last, so the newest come first.
        let mut start: Option<HashMap<String, AttributeValue>> = None;
        loop {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND SK >= :floor")
                .expression_attribute_values(":pk", s(keys::event_pk(run_id, 0)))
                .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR))
                .consistent_read(true)
                .scan_index_forward(false)
                .limit(50)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| unavailable(sdk_context(&e)))?;
            for item in page.items.unwrap_or_default() {
                let Ok(e) = serde_dynamo::from_item::<_, EventItem>(item) else {
                    continue;
                };
                if e.envelope.event_type != kind {
                    continue;
                }
                if let Payload::Inline { value } = e.envelope.payload
                    && let Ok(payload) = serde_json::from_value::<T>(value)
                {
                    return Ok(Some(payload));
                }
            }
            match page.last_evaluated_key {
                Some(key) => start = Some(key),
                None => return Ok(None),
            }
        }
    }

    /// The one update behind `touch_run_index`, `touch_run_index_end` and `touch_run_index_ended_on` (issue 1362): `ended_on` is `None`
    /// for a caller that names neither `endedOnModelId` nor `modelSwitches`, `Some(None)` to take them off, `Some(Some(..))` to set them.
    #[allow(clippy::too_many_arguments)]
    async fn index_end_update(
        &self,
        run: &RunItem,
        outcome: Option<&str>,
        last_activity: &str,
        provider_detail: Option<&str>,
        code: Option<&str>,
        goal_stop: Option<&harness_protocol::direct::DirectGoalStop>,
        ended_on: Option<Option<(&str, u32)>>,
    ) -> Res<()> {
        // The key fields only where the item is new, the end fields always; the start's fields (prompt head, model, repository) are not
        // here, so the start and the backfill cannot be undone by this and cannot undo it. A time that is not later than the one stored is
        // a delayed repeat of an earlier attempt: its condition fails and nothing is lost.
        let mut sets = vec![
            "runId = if_not_exists(runId, :r)",
            "createdAt = if_not_exists(createdAt, :c)",
            "lastActivity = :t",
        ];
        let mut update = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(&run.owner_principal_arn)))
            .key("SK", s(search_sk(&run.created_at, &run.run_id)))
            .expression_attribute_values(":r", s(&run.run_id))
            .expression_attribute_values(":c", s(&run.created_at))
            .expression_attribute_values(":t", s(last_activity));
        // On equal times the write goes through only when it cannot replace another outcome: the start and the end of a run may share a
        // second, and two attempts of the same end carry the same word.
        let mut removes: Vec<&str> = Vec::new();
        let condition = if let Some(o) = outcome {
            sets.push("outcome = :o");
            update = update.expression_attribute_values(":o", s(o));
            // Issue 1151: the provider's text of a run the model provider stopped goes with the outcome; an outcome without it takes the
            // text of an earlier end off.
            match provider_detail {
                Some(d) => {
                    sets.push("providerDetail = :p");
                    update = update.expression_attribute_values(":p", s(d));
                }
                None => removes.push("providerDetail"),
            }
            // Issue 1235: the outcome word and the goal loop's stop go with the outcome too; an end that names its word without a stop
            // takes an earlier stop off. An end that names no word (an older caller) names neither attribute.
            if let Some(c) = code {
                sets.push("outcomeCode = :oc");
                update = update.expression_attribute_values(":oc", s(c));
                match goal_stop {
                    Some(g) => {
                        let mut stop = HashMap::from([("rule".to_string(), s(&g.rule))]);
                        if let Some(n) = g.work_files {
                            stop.insert("workFiles".to_string(), AttributeValue::N(n.to_string()));
                        }
                        sets.push("goalStop = :gs");
                        update = update.expression_attribute_values(":gs", AttributeValue::M(stop));
                    }
                    None => removes.push("goalStop"),
                }
                // Issue 1362: the model a run that switched ended on and its switch count go with the word; an end of
                // `touch_run_index_ended_on` without them takes earlier ones off; `touch_run_index_end` names neither.
                match ended_on {
                    Some(Some((model, switches))) => {
                        sets.push("endedOnModelId = :em");
                        sets.push("modelSwitches = :ms");
                        update = update
                            .expression_attribute_values(":em", s(model))
                            .expression_attribute_values(
                                ":ms",
                                AttributeValue::N(switches.to_string()),
                            );
                    }
                    Some(None) => {
                        removes.push("endedOnModelId");
                        removes.push("modelSwitches");
                    }
                    None => {}
                }
            }
            "attribute_not_exists(lastActivity) OR lastActivity < :t OR (lastActivity = :t AND (attribute_not_exists(outcome) OR outcome = :o))"
        } else {
            "attribute_not_exists(lastActivity) OR lastActivity < :t OR (lastActivity = :t AND attribute_not_exists(outcome))"
        };
        update = update.condition_expression(condition);
        let expression = if removes.is_empty() {
            format!("SET {}", sets.join(", "))
        } else {
            format!("SET {} REMOVE {}", sets.join(", "), removes.join(", "))
        };
        match update.update_expression(expression).send().await {
            Ok(_) => Ok(()),
            Err(e) if conditional_failed(&e) => Ok(()),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }
}

#[deny(clippy::missing_trait_methods)] // a default of the trait would hide a call this store does not make
impl Store for DynamoStore {
    async fn get_run(&self, run_id: &str) -> Res<Option<RunItem>> {
        self.get_item(keys::run_pk(run_id), keys::META.into()).await
    }

    async fn get_root_goal(&self, run_id: &str) -> Res<Option<GoalItem>> {
        self.get_item(keys::run_pk(run_id), keys::goal_sk(None))
            .await
    }

    async fn run_created_request_sha256(&self, run_id: &str) -> Res<Option<String>> {
        // Harness events are on shard 0 and sort by their ULID; `run.created` is the run's first.
        let page = self
            .client
            .query()
            .table_name(&self.table)
            .key_condition_expression("PK = :pk AND SK >= :floor")
            .expression_attribute_values(":pk", s(keys::event_pk(run_id, 0)))
            .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR))
            .consistent_read(true)
            .limit(25)
            .send()
            .await
            .map_err(|e| unavailable(sdk_context(&e)))?;
        for item in page.items.unwrap_or_default() {
            let Ok(e) = serde_dynamo::from_item::<_, EventItem>(item) else {
                continue;
            };
            if e.envelope.event_type != EventType::RunCreated {
                continue;
            }
            if let Payload::Inline { value } = &e.envelope.payload {
                return Ok(value
                    .get("requestSha256")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string));
            }
        }
        Ok(None)
    }

    async fn delivery_pr_url(&self, run_id: &str) -> Res<Option<String>> {
        // Harness events are on shard 0 and sort by their ULID; `delivery.pr` is written near the end of the run, so the newest come first.
        let mut start: Option<HashMap<String, AttributeValue>> = None;
        loop {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND SK >= :floor")
                .expression_attribute_values(":pk", s(keys::event_pk(run_id, 0)))
                .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR))
                .consistent_read(true)
                .scan_index_forward(false)
                .limit(50)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| unavailable(sdk_context(&e)))?;
            for item in page.items.unwrap_or_default() {
                let Ok(e) = serde_dynamo::from_item::<_, EventItem>(item) else {
                    continue;
                };
                if e.envelope.event_type != EventType::DeliveryPr {
                    continue;
                }
                if let Payload::Inline { value } = &e.envelope.payload
                    && let Some(url) = value.get("url").and_then(serde_json::Value::as_str)
                {
                    return Ok(Some(url.to_string()));
                }
            }
            match page.last_evaluated_key {
                Some(key) => start = Some(key),
                None => return Ok(None),
            }
        }
    }

    async fn run_completed(&self, run_id: &str) -> Res<Option<RunCompletedPayload>> {
        self.newest_payload(run_id, EventType::RunCompleted).await
    }

    async fn blocked_reason(&self, run_id: &str) -> Res<Option<String>> {
        let told: Option<harness_protocol::orchestration::GoalBlockedPayload> =
            self.newest_payload(run_id, EventType::GoalBlocked).await?;
        Ok(told.map(|p| p.reason))
    }

    async fn get_agent(&self, run_id: &str, agent_id: &str) -> Res<Option<AgentItem>> {
        self.get_item(keys::run_pk(run_id), keys::agent_sk(agent_id))
            .await
    }

    async fn put_research_policy(&self, item: &harness_protocol::research::PolicyItem) -> Res<()> {
        let Some(table) = &self.research_table else {
            return Ok(());
        };
        let attrs: HashMap<String, AttributeValue> = serde_dynamo::to_item(item)
            .map_err(|e| RunSessionError::Invalid(format!("policy row: {e}")))?;
        // One row per run: a retried prepare keeps the first.
        let res = self
            .client
            .put_item()
            .table_name(table)
            .set_item(Some(attrs))
            .condition_expression("attribute_not_exists(PK)")
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Ok(())
            }
            Err(e) => Err(RunSessionError::Unavailable(format!(
                "research policy row: {}",
                e.into_service_error()
            ))),
        }
    }

    async fn put_agent(&self, agent: &AgentItem) -> Res<()> {
        // Written once per run: the item that exists holds the running agentd's nonce hash and what worker-api recorded
        // since (status, heartbeat, a revoked binding); a retry of `start-session` leaves it as it is.
        self.put(item_of(agent)?, Some("attribute_not_exists(PK)"))
            .await
            .map(|_| ())
    }

    async fn rotate_agent(
        &self,
        next: &AgentItem,
        from_generation: u32,
        from_version: u64,
    ) -> Res<bool> {
        // One conditional replace: the item is still the one the caller read (same slice, same version), so a worker-api write since the read, or
        // another attempt's rotation, leaves it as it is and the caller reads again.
        let res = self
            .client
            .put_item()
            .table_name(&self.table)
            .set_item(Some(item_of(next)?))
            .condition_expression("attribute_exists(PK) AND #sg = :g AND #v = :v")
            .expression_attribute_names("#sg", "sessionGeneration")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":g", AttributeValue::N(from_generation.to_string()))
            .expression_attribute_values(":v", AttributeValue::N(from_version.to_string()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if put_conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn fence_agent(&self, run_id: &str, agent_id: &str, generation: u32) -> Res<bool> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::agent_sk(agent_id)))
            .update_expression("SET #f = :n, #c.#r = :true, #v = #v + :one")
            .condition_expression("#sg = :n AND attribute_exists(#c)")
            .expression_attribute_names("#f", "fencedGeneration")
            .expression_attribute_names("#sg", "sessionGeneration")
            .expression_attribute_names("#c", "creds")
            .expression_attribute_names("#r", "revoked")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":n", AttributeValue::N(generation.to_string()))
            .expression_attribute_values(":true", AttributeValue::Bool(true))
            .expression_attribute_values(":one", AttributeValue::N("1".into()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            // The item is at another generation, has no credential binding or does not exist: nothing to fence.
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn set_recovered_copy(
        &self,
        run_id: &str,
        copy: &harness_protocol::store::RecoveredCopyRef,
    ) -> Res<()> {
        let value =
            serde_dynamo::to_attribute_value(copy).map_err(|e| unavailable(e.to_string()))?;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #rc = :copy")
            .condition_expression(
                "attribute_exists(PK) AND (attribute_not_exists(#rc) OR #rc.#s < :n)",
            )
            .expression_attribute_names("#rc", "recoveredCopy")
            .expression_attribute_names("#s", "session")
            .expression_attribute_values(":copy", value)
            .expression_attribute_values(":n", AttributeValue::N(copy.session.to_string()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // The item names the copy of this session or of a later one already: nothing to move.
            Err(e) if conditional_failed(&e) => Ok(()),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    /// Issue 1420: one conditional `UpdateItem` of the Run item's `pauseWait`: the run is `active` and no cancel is recorded. The
    /// write replaces a pause stored before (a retry of the task). A failed condition writes nothing.
    async fn set_pause_wait(
        &self,
        run_id: &str,
        pause: &harness_protocol::store::PauseWait,
    ) -> Res<bool> {
        let value =
            serde_dynamo::to_attribute_value(pause).map_err(|e| unavailable(e.to_string()))?;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #pw = :pause")
            .condition_expression(
                "attribute_exists(PK) AND #status = :active AND attribute_not_exists(#cancel)",
            )
            .expression_attribute_names("#pw", "pauseWait")
            .expression_attribute_names("#status", "status")
            .expression_attribute_names("#cancel", "cancelRequestedAt")
            .expression_attribute_values(":pause", value)
            .expression_attribute_values(":active", s("active"))
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    /// Issue 1420: removes `pauseWait` only when it names the pause before session `session` (the pause id), so the start after an
    /// expired pause never erases the pause that follows it.
    async fn clear_pause_wait(&self, run_id: &str, session: u32) -> Res<()> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("REMOVE #pw")
            .condition_expression("#pw.#s = :n")
            .expression_attribute_names("#pw", "pauseWait")
            .expression_attribute_names("#s", "session")
            .expression_attribute_values(":n", AttributeValue::N(session.to_string()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // No pause, or the pause of another session: nothing to remove.
            Err(e) if conditional_failed(&e) => Ok(()),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn set_run_slice(&self, run_id: &str, slice: u32) -> Res<()> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #sl = :n")
            .condition_expression(
                "attribute_exists(PK) AND (attribute_not_exists(#sl) OR #sl < :n)",
            )
            .expression_attribute_names("#sl", "slice")
            .expression_attribute_values(":n", AttributeValue::N(slice.to_string()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // The number is already this or higher: nothing to raise.
            Err(e) if conditional_failed(&e) => Ok(()),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn close_messages(&self, run_id: &str) -> Res<()> {
        Ledger::new(DynamoTable::new(self.client.clone(), self.table.clone()))
            .close(run_id, CloseReason::Finalize)
            .await
            .map(|_| ())
            .map_err(|e| unavailable(e.to_string()))
    }

    async fn message_worker(&self, run_id: &str) -> Res<Option<String>> {
        Ledger::new(DynamoTable::new(self.client.clone(), self.table.clone()))
            .worker(run_id)
            .await
            .map_err(|e| unavailable(e.to_string()))
    }

    async fn next_session_messages(&self, run_id: &str, seen: Option<&str>) -> Res<NextSession> {
        Ledger::new(DynamoTable::new(self.client.clone(), self.table.clone()))
            .next_session(run_id, seen)
            .await
            .map_err(|e| unavailable(e.to_string()))
    }

    /// The switch is the control item under the message's id (control-api puts it before the message is admitted); a message without one,
    /// or one whose switch no worker took, fails the condition and nothing is written.
    async fn rearm_switch(&self, run_id: &str, message_id: &str) -> Res<()> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::control_sk(DIRECT_AGENT_ID, message_id)))
            .update_expression("REMOVE deliveredAt")
            .condition_expression("attribute_exists(deliveredAt)")
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(e) if conditional_failed(&e) => Ok(()),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn sealed_messages(
        &self,
        run_id: &str,
    ) -> Res<Vec<harness_protocol::direct::DirectObservation>> {
        Ledger::new(DynamoTable::new(self.client.clone(), self.table.clone()))
            .list(run_id)
            .await
            .map(|page| crate::messages::undelivered(&page))
            .map_err(|e| unavailable(e.to_string()))
    }

    async fn end_agent(&self, run_id: &str, agent_id: &str) -> Res<()> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::agent_sk(agent_id)))
            .update_expression("SET #s = :stopped, #c.#r = :true, #v = #v + :one")
            .condition_expression("attribute_exists(#c)")
            .expression_attribute_names("#s", "status")
            .expression_attribute_names("#c", "creds")
            .expression_attribute_names("#r", "revoked")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":stopped", s("stopped"))
            .expression_attribute_values(":true", AttributeValue::Bool(true))
            .expression_attribute_values(":one", AttributeValue::N("1".into()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // No Agent item, or one with no credential binding: nothing to revoke.
            Err(e) if conditional_failed(&e) => Ok(()),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn get_turn(&self, run_id: &str, agent_id: &str, n: u32) -> Res<Option<TurnItem>> {
        self.get_item(keys::run_pk(run_id), keys::turn_sk(agent_id, n))
            .await
    }

    async fn create_turn(&self, turn: &TurnItem) -> Res<bool> {
        self.put(item_of(turn)?, Some("attribute_not_exists(PK)"))
            .await
    }

    async fn replace_turn_token(
        &self,
        run_id: &str,
        agent_id: &str,
        n: u32,
        ciphertext: &str,
    ) -> Res<()> {
        self.set_token(run_id, agent_id, n, "taskTokenCiphertext", ciphertext)
            .await
    }

    async fn set_report_token(
        &self,
        run_id: &str,
        agent_id: &str,
        n: u32,
        ciphertext: &str,
    ) -> Res<()> {
        self.set_token(run_id, agent_id, n, "reportTokenCiphertext", ciphertext)
            .await
    }

    async fn mark_turn_invoked(&self, run_id: &str, agent_id: &str, n: u32) -> Res<()> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::turn_sk(agent_id, n)))
            .update_expression("SET invokedAt = :now")
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(
                ":now",
                s(dispatcher::items::rfc3339(
                    crate::ops::system_clock_ms() / 1000,
                )),
            )
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn pin_runtime(&self, run_id: &str, pin: &Pin, protocol: Option<&str>) -> Res<Pin> {
        // Issue 1247: the image protocol of the pinned version, in the same conditional write as the pin; none when the deploy recorded none.
        let mut req = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression(match protocol {
                Some(_) => "SET runtimeVersion = :v, runtimeEndpoint = :e, imageProtocol = :p",
                None => "SET runtimeVersion = :v, runtimeEndpoint = :e",
            })
            .condition_expression("attribute_exists(PK) AND attribute_not_exists(runtimeEndpoint)")
            .expression_attribute_values(":v", s(&pin.version))
            .expression_attribute_values(":e", s(&pin.endpoint));
        if let Some(p) = protocol {
            req = req.expression_attribute_values(":p", s(p));
        }
        let res = req.send().await;
        match res {
            Ok(_) => Ok(pin.clone()),
            Err(e) if conditional_failed(&e) => {
                // Another attempt of the run pinned it first (or the run is gone).
                let run = self.get_run(run_id).await?;
                run.and_then(|r| {
                    Some(Pin {
                        endpoint: r.runtime_endpoint?,
                        version: r.runtime_version.unwrap_or_default(),
                    })
                })
                .ok_or_else(|| {
                    RunSessionError::Invalid(format!("run {run_id} has no Run item to pin"))
                })
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn set_image_protocol(&self, run_id: &str, endpoint: &str, protocol: &str) -> Res<()> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET imageProtocol = :p")
            .condition_expression("runtimeEndpoint = :e")
            .expression_attribute_values(":p", s(protocol))
            .expression_attribute_values(":e", s(endpoint))
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // The pin moved (a repin) or the run is gone: the protocol of this session's image is not the run's to record.
            Err(e) if conditional_failed(&e) => Ok(()),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn image_protocol_of_run(&self, run_id: &str) -> Res<Option<String>> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .consistent_read(true)
            .projection_expression("imageProtocol")
            .send()
            .await
            .map_err(|e| unavailable(sdk_context(&e)))?;
        Ok(out
            .item
            .and_then(|i| i.get("imageProtocol").and_then(|v| v.as_s().ok()).cloned()))
    }

    async fn repin_runtime(&self, run_id: &str, from: &str, pin: &Pin) -> Res<Pin> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            // Issue 637: the image protocol recorded beside the old pin is another image's.
            .update_expression("SET runtimeVersion = :v, runtimeEndpoint = :e REMOVE imageProtocol")
            .condition_expression("runtimeEndpoint = :from")
            .expression_attribute_values(":v", s(&pin.version))
            .expression_attribute_values(":e", s(&pin.endpoint))
            .expression_attribute_values(":from", s(from))
            .send()
            .await;
        match res {
            Ok(_) => Ok(pin.clone()),
            Err(e) if conditional_failed(&e) => {
                // Another attempt of the run replaced the pin first (or the run is gone).
                let run = self.get_run(run_id).await?;
                run.and_then(|r| {
                    Some(Pin {
                        endpoint: r.runtime_endpoint?,
                        version: r.runtime_version.unwrap_or_default(),
                    })
                })
                .ok_or_else(|| {
                    RunSessionError::Invalid(format!("run {run_id} has no Run item to pin"))
                })
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn claim_instances_slot(&self, run_id: &str, max: u32) -> Res<bool> {
        // One item holds the run ids of the active Instances sessions as a string set. The condition admits a run that is already in the set (a
        // repeat counts once) and any run while the set is smaller than `max`; two runs racing for the last slot cannot both pass it.
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(INSTANCES_SLOTS_PK))
            .key("SK", s(INSTANCES_SLOTS_SK))
            .update_expression("ADD runs :r")
            .condition_expression(
                "attribute_not_exists(runs) OR contains(runs, :id) OR size(runs) < :max",
            )
            .expression_attribute_values(":r", AttributeValue::Ss(vec![run_id.to_string()]))
            .expression_attribute_values(":id", s(run_id))
            .expression_attribute_values(":max", AttributeValue::N(max.to_string()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn release_instances_slot(&self, run_id: &str) -> Res<()> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(INSTANCES_SLOTS_PK))
            .key("SK", s(INSTANCES_SLOTS_SK))
            .update_expression("DELETE runs :r")
            .expression_attribute_values(":r", AttributeValue::Ss(vec![run_id.to_string()]))
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn set_run_phase(&self, run_id: &str, phase: GoalPhase) -> Res<()> {
        self.client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #phase = :p")
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_names("#phase", "phase")
            .expression_attribute_values(":p", phase_word(phase))
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn set_active_run_phase(&self, run_id: &str, phase: GoalPhase) -> Res<bool> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #phase = :p")
            .condition_expression("#status = :active")
            .expression_attribute_names("#phase", "phase")
            .expression_attribute_names("#status", "status")
            .expression_attribute_values(":p", phase_word(phase))
            .expression_attribute_values(":active", status_word(GoalStatus::Active))
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn set_planning_wait(&self, run_id: &str, reason: Option<&str>) -> Res<bool> {
        // Issue 1395: the reason beside the status, only while the run is `active`. No version moves, so a write of control-api from an
        // earlier read (a cancel) does not lose to it.
        let mut req = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .condition_expression("#status = :active")
            .expression_attribute_names("#status", "status")
            .expression_attribute_values(":active", status_word(GoalStatus::Active));
        req = match reason {
            Some(r) => req
                .update_expression("SET statusReason = :reason")
                .expression_attribute_values(":reason", s(r)),
            None => req.update_expression("REMOVE statusReason"),
        };
        match req.send().await {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn drop_wait_reason(&self, run_id: &str) -> Res<bool> {
        // Issue 1395 part two: whatever the status; only a reason that is a wait's, so a later writer's reason stays. No version moves.
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("REMOVE statusReason")
            .condition_expression("begins_with(statusReason, :wait)")
            .expression_attribute_values(
                ":wait",
                s(format!("{}: ", crate::planning_wait::WAIT_CODE)),
            )
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn set_run_status(
        &self,
        run: &RunItem,
        to: GoalStatus,
        events: &[Envelope],
    ) -> Res<bool> {
        self.move_run_status(run, to, events, None).await
    }

    async fn mark_update_wait(&self, run: &RunItem, since: &str) -> Res<bool> {
        // Written once, only while the run is `active` and waits; the version moves, so a control-api write from an older read
        // (a cancel) conflicts.
        let wait = serde_dynamo::to_attribute_value::<_, AttributeValue>(
            harness_protocol::store::UpdateWait {
                since: since.to_string(),
                behind: None,
            },
        )
        .map_err(|e| unavailable(e.to_string()))?;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(&run.run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET updateWait = :w, #v = #v + :one")
            .condition_expression(
                "#status = :active AND attribute_exists(startWhen) AND attribute_not_exists(updateWait)",
            )
            .expression_attribute_names("#status", "status")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":active", status_word(GoalStatus::Active))
            .expression_attribute_values(":one", AttributeValue::N("1".into()))
            .expression_attribute_values(":w", wait)
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn set_delivery_problem(
        &self,
        run: &RunItem,
        problem: &harness_protocol::delivery_problem::DeliveryProblem,
    ) -> Res<bool> {
        // Issue 1413: written only while the run is in the status it was read in, before finalize moves it; the version moves, so a
        // control-api write from an older read conflicts. A failed condition is a retry whose first attempt wrote the same value.
        let value = serde_dynamo::to_attribute_value::<_, AttributeValue>(problem)
            .map_err(|e| unavailable(e.to_string()))?;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(&run.run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET deliveryProblem = :p, #v = #v + :one")
            .condition_expression("#status = :from")
            .expression_attribute_names("#status", "status")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":from", status_word(run.status))
            .expression_attribute_values(":one", AttributeValue::N("1".into()))
            .expression_attribute_values(":p", value)
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn launch_held(&self, run: &RunItem) -> Res<bool> {
        // Issue 1145: the condition comes off only while the run is `active` and holds it; the version moves, so a control-api write
        // from an older read (a cancel) conflicts.
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(&run.run_id)))
            .key("SK", s(keys::META))
            .update_expression("REMOVE startWhen SET #v = #v + :one")
            .condition_expression("#status = :active AND attribute_exists(startWhen)")
            .expression_attribute_names("#status", "status")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":active", status_word(GoalStatus::Active))
            .expression_attribute_values(":one", AttributeValue::N("1".into()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn create_series_run(
        &self,
        run: &RunItem,
        goal: &GoalItem,
        created: &Envelope,
    ) -> Res<bool> {
        // Row R43: the Run item, the root Goal and `run.created` of the next run of a series, as control-api's start writes a run, in one
        // transaction of three create-only puts: a second look finds the run there and writes nothing.
        // Issue 309: `run.created` goes through the shard's append point, the head update in the same transaction.
        let own = vec![self.create_only(run)?, self.create_only(goal)?];
        Ok(self
            .append_harness(own, std::slice::from_ref(created))
            .await?
            == Appended::Committed)
    }

    async fn waiting_for(&self, named: &RunItem) -> Res<Vec<String>> {
        // Issue 1205: control-api accepts `afterRun` only for a run of the same caller, created before the run that names it, so every
        // waiter is in the delivered run's owner partition of GSI1 from its `createdAt` on. The index is eventually consistent; the
        // caller reads each run again before it acts.
        let mut ids = Vec::new();
        let mut start: Option<HashMap<String, AttributeValue>> = None;
        for _ in 0..crate::hold::WAKE_PAGES_MAX {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .index_name("GSI1")
                .key_condition_expression("ownerPrincipalArn = :o AND createdAt >= :c")
                .filter_expression("#status = :active AND startWhen.afterRun = :a")
                .projection_expression("runId")
                .expression_attribute_names("#status", "status")
                .expression_attribute_values(":o", s(&named.owner_principal_arn))
                .expression_attribute_values(":c", s(&named.created_at))
                .expression_attribute_values(":active", status_word(GoalStatus::Active))
                .expression_attribute_values(":a", s(&named.run_id))
                .limit(crate::hold::WAKE_PAGE_LIMIT)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| unavailable(sdk_context(&e)))?;
            ids.extend(
                page.items
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| item.get("runId").and_then(|v| v.as_s().ok()).cloned()),
            );
            match page.last_evaluated_key {
                Some(key) if !key.is_empty() => start = Some(key),
                _ => break,
            }
        }
        Ok(ids)
    }

    async fn set_run_stop(
        &self,
        run: &RunItem,
        to: GoalStatus,
        events: &[Envelope],
        reason: &str,
        mode: harness_protocol::goal::ResumeMode,
    ) -> Res<bool> {
        self.move_run_status(run, to, events, Some((reason, mode)))
            .await
    }

    async fn block_run(
        &self,
        run: &RunItem,
        events: &[Envelope],
        reason: Option<&str>,
    ) -> Res<bool> {
        let stop = reason.map(|r| (r, harness_protocol::goal::ResumeMode::None));
        self.move_run_status(run, GoalStatus::Blocked, events, stop)
            .await
    }

    async fn put_last_event(&self, run: &RunItem, event: &Envelope) -> Res<bool> {
        let still = Update::builder()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(&run.run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #v = #v + :one")
            .condition_expression("#status = :status AND #v = :v")
            .expression_attribute_names("#status", "status")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":status", status_word(run.status))
            .expression_attribute_values(":v", AttributeValue::N(run.version.to_string()))
            .expression_attribute_values(":one", AttributeValue::N("1".into()))
            .build()
            .map_err(|e| unavailable(context(e)))?;
        self.append_with(still, std::slice::from_ref(event)).await
    }

    async fn set_delivering(&self, run_id: &str, events: &[Envelope]) -> Res<bool> {
        let phase = Update::builder()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #phase = :p")
            .condition_expression("#status = :active")
            .expression_attribute_names("#phase", "phase")
            .expression_attribute_names("#status", "status")
            .expression_attribute_values(":p", phase_word(GoalPhase::Delivering))
            .expression_attribute_values(":active", status_word(GoalStatus::Active))
            .build()
            .map_err(|e| unavailable(context(e)))?;
        self.append_with(phase, events).await
    }

    async fn put_event(&self, event: &Envelope) -> Res<()> {
        // Issue 309: through the shard's append point; the same event id again is a duplicate (stored, or its `#MINT#` pointer exists).
        self.append_harness(Vec::new(), std::slice::from_ref(event))
            .await
            .map(|_| ())
    }

    async fn touch_run_index(
        &self,
        run: &RunItem,
        outcome: Option<&str>,
        last_activity: &str,
        provider_detail: Option<&str>,
    ) -> Res<()> {
        self.touch_run_index_end(run, outcome, last_activity, provider_detail, None, None)
            .await
    }

    async fn touch_run_index_end(
        &self,
        run: &RunItem,
        outcome: Option<&str>,
        last_activity: &str,
        provider_detail: Option<&str>,
        code: Option<&str>,
        goal_stop: Option<&harness_protocol::direct::DirectGoalStop>,
    ) -> Res<()> {
        self.index_end_update(
            run,
            outcome,
            last_activity,
            provider_detail,
            code,
            goal_stop,
            None,
        )
        .await
    }

    async fn touch_run_index_ended_on(
        &self,
        run: &RunItem,
        outcome: Option<&str>,
        last_activity: &str,
        provider_detail: Option<&str>,
        code: Option<&str>,
        goal_stop: Option<&harness_protocol::direct::DirectGoalStop>,
        ended_on: Option<(&str, u32)>,
    ) -> Res<()> {
        self.index_end_update(
            run,
            outcome,
            last_activity,
            provider_detail,
            code,
            goal_stop,
            Some(ended_on),
        )
        .await
    }

    async fn put_run_fact(&self, run: &RunItem, attribute: &str, value: &str) -> Res<()> {
        // Issues 1161 and 637: set once; the key fields only where the item is new, as the other writers of the item.
        self.client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(&run.owner_principal_arn)))
            .key("SK", s(search_sk(&run.created_at, &run.run_id)))
            .update_expression(format!(
                "SET runId = if_not_exists(runId, :r), createdAt = if_not_exists(createdAt, :c), {attribute} = if_not_exists({attribute}, :b)"
            ))
            .expression_attribute_values(":r", s(&run.run_id))
            .expression_attribute_values(":c", s(&run.created_at))
            .expression_attribute_values(":b", s(value))
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn put_run_index_start(
        &self,
        owner: &str,
        item: &ham_core::run_index::RunIndexItem,
    ) -> Res<()> {
        // Row R43 (review): the start fields of the search item of the next run of a series, as control-api's `put_run_index` sets them:
        // each only where it is not set, so a repeat and the backfill change nothing. The key carries no `ownerPrincipalArn` (GSI1 is sparse
        // on it). The role holds UpdateItem on the table (HarnessTable).
        let mut sets = vec![
            "runId = if_not_exists(runId, :r)",
            "createdAt = if_not_exists(createdAt, :c)",
            "promptHead = if_not_exists(promptHead, :p)",
            "promptTruncated = if_not_exists(promptTruncated, :pt)",
            "repository = if_not_exists(repository, :repo)",
            "lastActivity = if_not_exists(lastActivity, :la)",
        ];
        let mut update = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(owner)))
            .key("SK", s(search_sk(&item.created_at, &item.run_id)))
            .expression_attribute_values(":r", s(&item.run_id))
            .expression_attribute_values(":c", s(&item.created_at))
            .expression_attribute_values(":p", s(&item.prompt_head))
            .expression_attribute_values(":pt", AttributeValue::Bool(item.prompt_truncated))
            .expression_attribute_values(":repo", s(&item.repository))
            .expression_attribute_values(":la", s(&item.last_activity));
        if let Some(m) = &item.model {
            sets.push("model = if_not_exists(model, :m)");
            update = update.expression_attribute_values(":m", s(m));
        }
        update
            .update_expression(format!("SET {}", sets.join(", ")))
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn run_name(&self, run: &RunItem) -> Res<Option<String>> {
        // One consistent read of the one attribute: a retry of the naming op must see the name its first invocation wrote.
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(&run.owner_principal_arn)))
            .key("SK", s(search_sk(&run.created_at, &run.run_id)))
            .consistent_read(true)
            .projection_expression("runName")
            .send()
            .await
            .map_err(|e| unavailable(sdk_context(&e)))?;
        Ok(out
            .item
            .and_then(|item| item.get("runName").and_then(|v| v.as_s().ok()).cloned()))
    }

    async fn put_run_name(
        &self,
        run: &RunItem,
        name: &str,
        source: &str,
        model: &str,
    ) -> Res<bool> {
        // The one writer of the three name attributes (the end of a run sets `lastActivity` and `outcome`, the start sets the head).
        // The key fields only where the item is new: the name may land before the start's write. The attribute is `runName`, not
        // `name`: NAME is a DynamoDB reserved word. The condition makes the name write-once; a failed condition means the item
        // holds a name, which stands.
        match self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(&run.owner_principal_arn)))
            .key("SK", s(search_sk(&run.created_at, &run.run_id)))
            .update_expression(
                "SET runId = if_not_exists(runId, :r), createdAt = if_not_exists(createdAt, :c), \
                 runName = :n, runNameSource = :s, runNameModel = :m",
            )
            .condition_expression("attribute_not_exists(runName)")
            .expression_attribute_values(":r", s(&run.run_id))
            .expression_attribute_values(":c", s(&run.created_at))
            .expression_attribute_values(":n", s(name))
            .expression_attribute_values(":s", s(source))
            .expression_attribute_values(":m", s(model))
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn tag_state(&self, run: &RunItem) -> Res<Option<TagMarks>> {
        let item = self
            .tag_attributes(
                &run.owner_principal_arn,
                search_sk(&run.created_at, &run.run_id),
                &[dynamo::RUN_TAGS_AT, dynamo::RUN_TAGS_OFF],
            )
            .await?;
        Ok(item.map(|item| TagMarks {
            at: item
                .get(dynamo::RUN_TAGS_AT)
                .and_then(|v| v.as_s().ok())
                .cloned(),
            off: removed_list(item.get(dynamo::RUN_TAGS_OFF)),
        }))
    }

    async fn tag_vocabulary(&self, run: &RunItem, limit: u32) -> Res<VocabRead> {
        // The owner's partition comes from the stored run; nothing a caller sent can steer it. The spec is the one the IAM statement
        // `TagVocabulary` was proved against: the three tag lists projected, `Select` set, no filter expression.
        let mut spec = dynamo::vocabulary_query(&owner_pk(&run.owner_principal_arn));
        spec.limit = limit.clamp(1, spec.limit);
        let mut query = self
            .client
            .query()
            .table_name(&self.table)
            .key_condition_expression(&spec.key_condition)
            .consistent_read(spec.consistent_read)
            .scan_index_forward(spec.scan_index_forward)
            .limit(i32::try_from(spec.limit).unwrap_or(i32::MAX));
        for (alias, name) in &spec.names {
            query = query.expression_attribute_names(alias, name);
        }
        for (alias, value) in &spec.values {
            query = query.expression_attribute_values(alias, av(value));
        }
        if let Some(projection) = &spec.projection {
            query = query.projection_expression(projection);
        }
        if let Some(select) = &spec.select {
            query = query.select(Select::from(select.as_str()));
        }
        if let Some(filter) = &spec.filter {
            query = query.filter_expression(filter);
        }
        let page = query
            .send()
            .await
            .map_err(|e| unavailable(sdk_context(&e)))?;
        let mut read = VocabRead::default();
        for item in page.items.unwrap_or_default() {
            match serde_dynamo::from_item::<_, VocabRow>(item) {
                Ok(row) => read.items.push(VocabItem {
                    auto: row.run_tags,
                    user: row.run_tags_user,
                    off: row.run_tags_off,
                }),
                Err(_) => read.skipped += 1,
            }
        }
        Ok(read)
    }

    async fn parent_tags(&self, run: &RunItem) -> Res<Option<TagState>> {
        let Some(parent_id) = run.continue_from.as_deref() else {
            return Ok(None);
        };
        let Some(parent) = self.get_run(parent_id).await? else {
            return Ok(None);
        };
        // A follow-up and the run it continues belong to one principal (control-api checked it when it made the run). The item is read in
        // the follow-up's own partition, so a parent of another principal would simply not be there; the check says so without a read.
        if parent.owner_principal_arn != run.owner_principal_arn {
            return Ok(None);
        }
        let item = self
            .tag_attributes(
                &run.owner_principal_arn,
                search_sk(&parent.created_at, &parent.run_id),
                &[
                    dynamo::RUN_TAGS,
                    dynamo::RUN_TAGS_USER,
                    dynamo::RUN_TAGS_OFF,
                ],
            )
            .await?;
        Ok(item.map(|item| TagState {
            auto: tag_list(item.get(dynamo::RUN_TAGS)),
            user: tag_list(item.get(dynamo::RUN_TAGS_USER)),
            off: removed_list(item.get(dynamo::RUN_TAGS_OFF)),
        }))
    }

    async fn run_tag_lists(&self, run: &RunItem) -> Res<Option<crate::ports::RunTagLists>> {
        // The run's own item in the partition of the stored run's owner: the three tag lists and the repository text, nothing else.
        let item = self
            .tag_attributes(
                &run.owner_principal_arn,
                search_sk(&run.created_at, &run.run_id),
                &[
                    dynamo::RUN_TAGS,
                    dynamo::RUN_TAGS_USER,
                    dynamo::RUN_TAGS_OFF,
                    "repository",
                ],
            )
            .await?;
        Ok(item.map(|item| crate::ports::RunTagLists {
            auto: tag_list(item.get(dynamo::RUN_TAGS)),
            user: tag_list(item.get(dynamo::RUN_TAGS_USER)),
            off: removed_list(item.get(dynamo::RUN_TAGS_OFF)),
            repository: item
                .get("repository")
                .and_then(|v| v.as_s().ok())
                .cloned()
                .unwrap_or_default(),
        }))
    }

    async fn synonym_lookup(
        &self,
        owner_pk: &str,
        tags: &[String],
    ) -> Res<crate::ports::SynonymLookup> {
        // One BatchGetItem of the tags' keys (at most `MAX_EFFECTIVE`, under the 100 keys of one request), the key and the tag projected; the keys left
        // unprocessed are read once more, and a key still left after that is unknown: not held, not missing, not sent to the model.
        let by_sk: HashMap<String, &String> =
            tags.iter().map(|t| (dynamo::synonyms_sk(t), t)).collect();
        let mut keys: Vec<HashMap<String, AttributeValue>> = by_sk
            .keys()
            .map(|sk| HashMap::from([("PK".to_string(), s(owner_pk)), ("SK".to_string(), s(sk))]))
            .collect();
        let (projection, names) = dynamo::synonyms_lookup_projection();
        let mut held: Vec<String> = Vec::new();
        for _ in 0..2 {
            if keys.is_empty() {
                break;
            }
            let mut ka = KeysAndAttributes::builder()
                .set_keys(Some(std::mem::take(&mut keys)))
                .projection_expression(&projection);
            for (alias, name) in &names {
                ka = ka.expression_attribute_names(alias, name);
            }
            let ka = ka.build().map_err(|e| unavailable(context(e)))?;
            let page = self
                .client
                .batch_get_item()
                .request_items(&self.table, ka)
                .send()
                .await
                .map_err(|e| unavailable(context(e)))?;
            for item in page
                .responses
                .unwrap_or_default()
                .remove(&self.table)
                .unwrap_or_default()
            {
                if let Some(sk) = item.get("SK").and_then(|v| v.as_s().ok())
                    && let Some(tag) = by_sk.get(sk)
                {
                    held.push((*tag).clone());
                }
            }
            keys = page
                .unprocessed_keys
                .unwrap_or_default()
                .remove(&self.table)
                .map(|k| k.keys)
                .unwrap_or_default();
        }
        let unknown = keys
            .iter()
            .filter_map(|k| k.get("SK").and_then(|v| v.as_s().ok()))
            .filter_map(|sk| by_sk.get(sk).map(|t| (*t).clone()))
            .collect();
        Ok(crate::ports::SynonymLookup { held, unknown })
    }

    async fn put_synonyms(&self, spec: &PutSpec) -> Res<bool> {
        // Written once: the condition `attribute_not_exists(SK)` fails when another fill stored the tag first, which then stands.
        let mut put = self
            .client
            .put_item()
            .table_name(&self.table)
            .condition_expression(&spec.condition);
        for (name, value) in &spec.item {
            put = put.item(name, av(value));
        }
        for (alias, name) in &spec.names {
            put = put.expression_attribute_names(alias, name);
        }
        for (alias, value) in &spec.values {
            put = put.expression_attribute_values(alias, av(value));
        }
        match put.send().await {
            Ok(_) => Ok(true),
            Err(e) if put_conditional_failed(&e) => Ok(false),
            Err(e) => Err(unavailable(context(e))),
        }
    }

    async fn put_run_tags_inherit(
        &self,
        run: &RunItem,
        parent_run_id: &str,
        user: &[String],
        off: &[String],
    ) -> Res<bool> {
        let Some(spec) =
            dynamo::inherit_update(&run.run_id, &run.created_at, parent_run_id, user, off)
        else {
            return Ok(false);
        };
        self.send_tag_update(run, &spec).await
    }

    async fn put_run_tags_auto(
        &self,
        run: &RunItem,
        tags: &[String],
        carried: &[String],
        at: &str,
        answered: Option<Answered<'_>>,
    ) -> Res<bool> {
        let spec = dynamo::auto_update(&run.run_id, &run.created_at, tags, carried, at, answered);
        self.send_tag_update(run, &spec).await
    }

    async fn abort_run(
        &self,
        run: &RunItem,
        goal: Option<&GoalItem>,
        events: &[Envelope],
    ) -> Res<bool> {
        let aborted = match &run.aborted {
            Some(a) => {
                Some(serde_dynamo::to_attribute_value(a).map_err(|e| unavailable(e.to_string()))?)
            }
            None => None,
        };
        let mut tx = self
            .client
            .transact_write_items()
            .transact_items(self.versioned_update(
                keys::META,
                &run.run_id,
                run.status,
                run.version,
                aborted,
            )?);
        if let Some(g) = goal {
            tx = tx.transact_items(self.versioned_update(
                &keys::goal_sk(g.task_id.as_deref()),
                &g.run_id,
                g.status,
                g.version,
                None,
            )?);
        }
        // Issue 309: the events go through the shard's append point, the head update in the same transaction.
        let own = tx.get_transact_items().clone().unwrap_or_default();
        Ok(self.append_harness(own, events).await? == Appended::Committed)
    }

    /// The Agent item's raw `features` attribute holds `transcript.v1`; an image that predates it reads as no.
    async fn transcript_supported(&self, run_id: &str) -> Res<bool> {
        let agent: Option<serde_json::Value> = self
            .get_item(keys::run_pk(run_id), keys::agent_sk(DIRECT_AGENT_ID))
            .await?;
        Ok(agent
            .as_ref()
            .and_then(|a| a.get("features"))
            .and_then(serde_json::Value::as_array)
            .is_some_and(|f| {
                f.iter()
                    .any(|w| w.as_str() == Some(ham_core::transcript::TRANSCRIPT_FEATURE))
            }))
    }

    /// The run's `Instruct` controls from the user that carry text, oldest first (the control ids are ULIDs). The reads go page by page (50 items
    /// each) until the answers hold all the text the search body keeps (`ANSWERS_MAX_BYTES`, each answer counted up to `ANSWER_MAX_BYTES`), the
    /// items end, or `ANSWER_PAGES` pages are read.
    async fn user_answers(&self, run_id: &str) -> Res<Vec<String>> {
        use ham_core::runsearch::{ANSWER_MAX_BYTES, ANSWERS_MAX_BYTES};
        use harness_protocol::api::internal::PendingControl;
        use harness_protocol::direct_input::InstructOrigin;
        use harness_protocol::store::ControlItem;
        /// The most pages one read goes through: 1,000 control items.
        const ANSWER_PAGES: usize = 20;
        let mut answers: Vec<String> = Vec::new();
        let mut kept = 0usize;
        let mut start: Option<std::collections::HashMap<String, AttributeValue>> = None;
        for _ in 0..ANSWER_PAGES {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND begins_with(SK, :sk)")
                .expression_attribute_values(":pk", s(keys::run_pk(run_id)))
                .expression_attribute_values(":sk", s(keys::control_prefix(DIRECT_AGENT_ID)))
                .consistent_read(true)
                .limit(50)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| unavailable(sdk_context(&e)))?;
            for control in out
                .items()
                .iter()
                .filter_map(|i| serde_dynamo::from_item::<_, ControlItem>(i.clone()).ok())
            {
                if let PendingControl::Instruct {
                    text: Some(text),
                    origin: InstructOrigin::User,
                    ..
                } = control.control
                {
                    kept += text.len().min(ANSWER_MAX_BYTES);
                    answers.push(text);
                }
            }
            match out.last_evaluated_key() {
                Some(key) if kept < ANSWERS_MAX_BYTES && !key.is_empty() => {
                    start = Some(key.clone());
                }
                _ => break,
            }
        }
        Ok(answers)
    }

    /// One UpdateItem that sets the body's attributes of the run's chat item and nothing else: a repeat of the call writes the same
    /// values. `ownerPrincipalArn` is never set, so the run-list index (sparse on it) never sees it, and the key is the chat item's,
    /// not the run index's, so the run list's range never holds a body.
    async fn put_search_body(&self, w: &SearchWrite<'_>) -> Res<()> {
        let body = w.body;
        let mut names = vec![
            ("#r", "runId"),
            ("#c", "createdAt"),
            ("#b", "body"),
            ("#s", "segs"),
            ("#v", "coverage"),
            ("#i", "indexedAt"),
        ];
        let mut sets = vec![
            "#r = :r", "#c = :c", "#b = :b", "#s = :s", "#v = :v", "#i = :i",
        ];
        let mut removes: Vec<&str> = Vec::new();
        let coverage = serde_json::to_value(body.coverage)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let mut req = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(w.pk))
            .key("SK", s(w.sk))
            .expression_attribute_values(":r", s(w.run_id))
            .expression_attribute_values(":c", s(w.created_at))
            .expression_attribute_values(":b", s(body.body.clone()))
            .expression_attribute_values(":s", s(ham_core::runsearch::segs_to_string(&body.segs)))
            .expression_attribute_values(":v", s(coverage))
            .expression_attribute_values(":i", s(w.indexed_at));
        match body.through {
            Some(t) => {
                names.push(("#t", "bodyThrough"));
                sets.push("#t = :t");
                req = req.expression_attribute_values(":t", AttributeValue::N(t.to_string()));
            }
            None => {
                names.push(("#t", "bodyThrough"));
                removes.push("#t");
            }
        }
        for (k, v) in names {
            req = req.expression_attribute_names(k, v);
        }
        let mut expr = format!("SET {}", sets.join(", "));
        if !removes.is_empty() {
            expr.push_str(&format!(" REMOVE {}", removes.join(", ")));
        }
        // A partial body never replaces a full one (a run indexed again, such as after being blocked and resumed, may read less than
        // it did): the write is conditional, and a failed condition is not an error.
        if body.coverage == ham_core::runsearch::Coverage::Partial {
            req = req
                .condition_expression("attribute_not_exists(#v) OR #v = :p")
                .expression_attribute_values(":p", s("partial"));
        }
        match req.update_expression(expr).send().await {
            Ok(_) => Ok(()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Ok(())
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }
}

/// The data key; the ciphertext is bound to the turn by its encryption context.
#[derive(Clone, Debug)]
pub struct KmsTokens {
    pub client: aws_sdk_kms::Client,
    pub key_id: String,
}
impl DynamoStore {
    /// The one write of `set_run_status`, `set_run_stop` and `block_run`: the Run item and the root Goal move to `to` and the events are written,
    /// together. A stop also stores the plain reason and the resume mode on the Run item. The callers give at most three events, and an
    /// item is at most 400 KB, so two updates, the head, three events and their pointers fit one transaction (100 actions, 4 MB).
    async fn move_run_status(
        &self,
        run: &RunItem,
        to: GoalStatus,
        events: &[Envelope],
        stop: Option<(&str, harness_protocol::goal::ResumeMode)>,
    ) -> Res<bool> {
        // Each item's version moves too, so a control-api write from an older read conflicts.
        let update = |sk: String, condition: &str, with_from: bool, meta: bool| {
            let mut expression = "SET #status = :to, #v = #v + :one".to_string();
            if meta && stop.is_some() {
                expression.push_str(", statusReason = :reason, resumeMode = :mode");
            }
            // Issue 1504: the phase a run is blocked in says whether its engine started.
            let phase = meta && to == GoalStatus::Blocked;
            if phase {
                expression.push_str(", #phase = :phase");
            }
            let mut u = Update::builder()
                .table_name(&self.table)
                .key("PK", s(keys::run_pk(&run.run_id)))
                .key("SK", s(sk))
                .update_expression(expression)
                .condition_expression(condition)
                .expression_attribute_names("#status", "status")
                .expression_attribute_names("#v", "version")
                .expression_attribute_values(":to", status_word(to))
                .expression_attribute_values(":one", AttributeValue::N("1".into()));
            if phase {
                u = u
                    .expression_attribute_names("#phase", "phase")
                    .expression_attribute_values(":phase", phase_word(run.phase));
            }
            if with_from {
                u = u.expression_attribute_values(":from", status_word(run.status));
            }
            if let (true, Some((reason, mode))) = (meta, stop) {
                u = u
                    .expression_attribute_values(":reason", s(reason))
                    .expression_attribute_values(
                        ":mode",
                        s(serde_json::to_value(mode)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_string))
                            .unwrap_or_default()),
                    );
            }
            u.build().map_err(|e| unavailable(context(e)))
        };
        let meta = update(keys::META.into(), "#status = :from", true, true)?;
        let goal = update(keys::goal_sk(None), "attribute_exists(PK)", false, false)?;
        // Issue 309: the events go through the shard's append point, the head update in the same transaction; a failed status
        // condition commits neither the head nor an event.
        let own = vec![
            TransactWriteItem::builder().update(meta).build(),
            TransactWriteItem::builder().update(goal).build(),
        ];
        Ok(self.append_harness(own, events).await? == Appended::Committed)
    }

    /// `events` through the shard's append point with one update of the caller's in the same transaction (issue 1515): `false` when the
    /// condition of that update failed, and then nothing is written.
    async fn append_with(&self, own: Update, events: &[Envelope]) -> Res<bool> {
        let own = vec![TransactWriteItem::builder().update(own).build()];
        Ok(self.append_harness(own, events).await? == Appended::Committed)
    }
}

impl Tokens for KmsTokens {
    async fn encrypt(&self, token: &str, ctx: &TokenContext) -> Res<String> {
        let out = self
            .client
            .encrypt()
            .key_id(&self.key_id)
            .plaintext(aws_sdk_kms::primitives::Blob::new(token.as_bytes()))
            .encryption_context("run", &ctx.run_id)
            .encryption_context("agent", &ctx.agent_id)
            .encryption_context("turn", ctx.turn.to_string())
            .send()
            .await
            .map_err(|e| unavailable(sdk_context(&e)))?;
        let blob = out
            .ciphertext_blob
            .ok_or_else(|| unavailable("KMS returned no ciphertext"))?;
        Ok(STANDARD.encode(blob.into_inner()))
    }

    async fn decrypt(&self, ciphertext: &str, ctx: &TokenContext) -> Res<String> {
        let blob = STANDARD
            .decode(ciphertext.trim())
            .map_err(|e| RunSessionError::Invalid(format!("the stored ciphertext: {e}")))?;
        let res = self
            .client
            .decrypt()
            .key_id(&self.key_id)
            .ciphertext_blob(aws_sdk_kms::primitives::Blob::new(blob))
            .encryption_context("run", &ctx.run_id)
            .encryption_context("agent", &ctx.agent_id)
            .encryption_context("turn", ctx.turn.to_string())
            .send()
            .await;
        let out = match res {
            Ok(o) => o,
            // The ciphertext is not this context's (or not a ciphertext at all): no retry can read it.
            Err(e)
                if e.as_service_error().is_some_and(|se| {
                    se.is_invalid_ciphertext_exception() || se.is_incorrect_key_exception()
                }) =>
            {
                return Err(RunSessionError::Invalid(sdk_context(&e)));
            }
            Err(e) => return Err(unavailable(sdk_context(&e))),
        };
        let plain = out
            .plaintext
            .ok_or_else(|| unavailable("KMS returned no plaintext"))?;
        String::from_utf8(plain.into_inner())
            .map_err(|_| RunSessionError::Invalid("the decrypted value is not text".into()))
    }
}

/// The CodeArtifact token: `GetAuthorizationToken` signed with the Lambda's own credentials, outside the worker
/// VM, so the worker session's credentials (the engine's) carry no CodeArtifact grant. `index` is `None` on a stage
/// without a package index (no `PACKAGES_DOMAIN`), which mints nothing.
#[derive(Clone, Debug)]
pub struct CodeArtifactTokens {
    pub index: Option<agentd::packages::PackagesIndex>,
    pub region: String,
    pub credentials: aws_credential_types::provider::SharedCredentialsProvider,
}

impl CodeArtifactTokens {
    /// `PACKAGES_DOMAIN`, `PACKAGES_OWNER`, `PACKAGES_REPOSITORY` (default `packages`) and `PACKAGES_ENDPOINT` (tests
    /// only), with `config`'s credentials and Region.
    pub fn from_env(config: &aws_config::SdkConfig) -> Option<Self> {
        Self::from_lookup(config, &|k: &str| std::env::var(k).ok())
    }

    /// [`CodeArtifactTokens::from_env`] over any variable lookup.
    pub fn from_lookup(
        config: &aws_config::SdkConfig,
        get: &impl Fn(&str) -> Option<String>,
    ) -> Option<Self> {
        let credentials = config.credentials_provider()?;
        let index = agentd::packages::PackagesIndex::from_vars(&|k: &str| {
            get(&k.replace("AGENTD_PACKAGES_", "PACKAGES_"))
        });
        Some(Self {
            index,
            region: config
                .region()
                .map(|r| r.to_string())
                .unwrap_or_else(|| dispatcher::stage::REGION.to_string()),
            credentials,
        })
    }
}

impl PackageTokens for CodeArtifactTokens {
    async fn token(&self, duration_s: u32) -> Result<Option<String>, String> {
        use aws_credential_types::provider::ProvideCredentials;
        let Some(ix) = &self.index else {
            return Ok(None);
        };
        let c = self
            .credentials
            .provide_credentials()
            .await
            .map_err(|e| format!("run-session credentials: {e}"))?;
        let creds = harness_protocol::api::internal::ProcessCredentials {
            version: 1,
            access_key_id: c.access_key_id().to_string(),
            secret_access_key: c.secret_access_key().to_string(),
            session_token: c.session_token().unwrap_or_default().to_string(),
            expiration: String::new(),
        };
        agentd::packages::mint_token(
            &agentd::http::SignedHttp::new(),
            &creds,
            ix,
            &self.region,
            duration_s,
        )
        .await
        .map(Some)
    }
}

#[derive(Clone, Debug)]
pub struct S3Blobs {
    pub client: aws_sdk_s3::Client,
    pub bucket: String,
}

#[deny(clippy::missing_trait_methods)] // a default of the trait would hide a call this store does not make
impl Blobs for S3Blobs {
    /// Issue 1157: one DeleteObject of `key` (a delete marker in the versioned bucket; S3 answers a key that is not there with success).
    async fn delete(&self, key: &str) -> Res<()> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn get(&self, key: &str) -> Res<Option<Vec<u8>>> {
        match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(o) => {
                let body = o
                    .body
                    .collect()
                    .await
                    .map_err(|e| unavailable(e.to_string()))?;
                Ok(Some(body.into_bytes().to_vec()))
            }
            Err(e) if e.as_service_error().is_some_and(|se| se.is_no_such_key()) => Ok(None),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn exists(&self, key: &str) -> Res<bool> {
        match self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if e.as_service_error().is_some_and(|se| se.is_not_found()) => Ok(false),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    /// A ranged GET of the first `max_bytes` bytes. An object of no bytes has no such range and reads as empty.
    async fn get_prefix(&self, key: &str, max_bytes: u64) -> Res<Option<Vec<u8>>> {
        use aws_sdk_s3::error::ProvideErrorMetadata as _;
        match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .range(format!("bytes=0-{}", max_bytes.saturating_sub(1)))
            .send()
            .await
        {
            Ok(o) => {
                let body = o
                    .body
                    .collect()
                    .await
                    .map_err(|e| unavailable(e.to_string()))?;
                Ok(Some(body.into_bytes().to_vec()))
            }
            Err(e) if e.as_service_error().is_some_and(|se| se.is_no_such_key()) => Ok(None),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.code() == Some("InvalidRange")) =>
            {
                Ok(Some(Vec::new()))
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn put(&self, key: &str, body: &[u8]) -> Res<()> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type("application/json")
            .body(aws_sdk_s3::primitives::ByteStream::from(body.to_vec()))
            .send()
            .await
            .map(|_| ())
            .map_err(|e| unavailable(sdk_context(&e)))
    }

    async fn put_if_absent(&self, key: &str, body: &[u8]) -> Res<bool> {
        use aws_sdk_s3::error::ProvideErrorMetadata as _;
        match self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type("application/json")
            .if_none_match("*")
            .body(aws_sdk_s3::primitives::ByteStream::from(body.to_vec()))
            .send()
            .await
        {
            Ok(_) => Ok(true),
            // 412 PreconditionFailed: the object exists.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.code() == Some("PreconditionFailed")) =>
            {
                Ok(false)
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    /// ListObjectsV2 with `StartAfter`: keys and sizes of one page, in key order.
    async fn list(
        &self,
        prefix: &str,
        start_after: Option<&str>,
        max_keys: usize,
    ) -> Res<ObjectPage> {
        let mut req = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .max_keys(i32::try_from(max_keys.clamp(1, 1000)).unwrap_or(1000));
        if let Some(after) = start_after {
            req = req.start_after(after);
        }
        let out = req.send().await.map_err(|e| unavailable(sdk_context(&e)))?;
        Ok(ObjectPage {
            objects: out
                .contents()
                .iter()
                .filter_map(|o| {
                    Some(ObjectInfo {
                        key: o.key()?.to_string(),
                        size: u64::try_from(o.size().unwrap_or(0)).unwrap_or(0),
                    })
                })
                .collect(),
            truncated: out.is_truncated().unwrap_or(false),
        })
    }

    /// GetObject refused above `max_bytes` by its length and again while streaming; an object that is missing or too large is `None`.
    async fn get_bounded(&self, key: &str, max_bytes: usize) -> Res<Option<Vec<u8>>> {
        self.get_version_bounded(key, None, max_bytes).await
    }

    /// GetObject of one version (`versionId`), or of the current one, with the bound of [`get_bounded`](Self::get_bounded). A version that does
    /// not exist (`NoSuchVersion`) is `None`, as a key that does not exist is.
    async fn get_version_bounded(
        &self,
        key: &str,
        version_id: Option<&str>,
        max_bytes: usize,
    ) -> Res<Option<Vec<u8>>> {
        use aws_sdk_s3::error::ProvideErrorMetadata as _;
        match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .set_version_id(version_id.map(str::to_string))
            .send()
            .await
        {
            Ok(out) => {
                if out
                    .content_length()
                    .is_some_and(|l| l > i64::try_from(max_bytes).unwrap_or(i64::MAX))
                {
                    return Ok(None);
                }
                let mut body = out.body;
                let mut buf: Vec<u8> = Vec::new();
                while let Some(part) = body
                    .try_next()
                    .await
                    .map_err(|e| unavailable(e.to_string()))?
                {
                    if buf.len() + part.len() > max_bytes {
                        return Ok(None);
                    }
                    buf.extend_from_slice(&part);
                }
                Ok(Some(buf))
            }
            Err(e)
                if e.as_service_error().is_some_and(|se| {
                    se.is_no_such_key() || se.code() == Some("NoSuchVersion")
                }) =>
            {
                Ok(None)
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    /// HeadObject of one version, or of the current one, with `ChecksumMode=ENABLED`: the SHA-256 S3 stored with the object. It reads no body,
    /// so a bundle of any size is checked without being downloaded. A key or version that does not exist is `None`.
    async fn head_version(
        &self,
        key: &str,
        version_id: Option<&str>,
    ) -> Res<Option<crate::ports::ObjectFacts>> {
        match self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .set_version_id(version_id.map(str::to_string))
            .checksum_mode(aws_sdk_s3::types::ChecksumMode::Enabled)
            .send()
            .await
        {
            Ok(out) => Ok(Some(crate::ports::ObjectFacts {
                sha256_base64: out.checksum_sha256().map(str::to_string),
                version_id: out.version_id().map(str::to_string),
            })),
            Err(e) if e.as_service_error().is_some_and(|se| se.is_not_found()) => Ok(None),
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }
}

/// Where the worker runtime's ARN is published: the SSM parameter the runtimes stack writes.
#[derive(Clone, Debug)]
pub struct RuntimeParameter {
    pub client: aws_sdk_ssm::Client,
    pub name: String,
}

/// The worker runtime at a qualifier, plus the control-plane read of its endpoints.
#[derive(Clone, Debug)]
pub struct AgentCoreSessions {
    pub client: aws_sdk_bedrockagentcore::Client,
    pub control: aws_sdk_bedrockagentcorecontrol::Client,
    /// The first back-off after a `RetryableConflictException` (0 in tests).
    pub conflict_base_ms: u64,
    /// Where `Sessions::runtime_arn` reads the runtime ARN; `None` has no lookup.
    pub runtime_parameter: Option<RuntimeParameter>,
    /// Where `Sessions::instances_runtime_arn` reads the Instances runtime's ARN; `None` has no lookup.
    pub instances_parameter: Option<RuntimeParameter>,
    /// Where `Sessions::capacity_provider_id` reads the id of the capacity provider the Instances runtime runs on; `None` has no lookup.
    pub capacity_provider_parameter: Option<RuntimeParameter>,
    /// Where `Sessions::deploy_lock` reads the stage's deploy lock (`DEPLOY_LOCK_PARAMETER`); `None` reads no lock.
    pub deploy_lock_parameter: Option<RuntimeParameter>,
    /// Issue 1205: the Step Functions client `Sessions::start_run` starts the run machine with; `None` starts nothing (the hold's look
    /// starts the run).
    pub run_machine: Option<aws_sdk_sfn::Client>,
}

impl AgentCoreSessions {
    /// Issue 1247: where the protocol of the image of `version` is read: the parameter beside the runtime ARN parameter of the runtime the
    /// run is on (the microVM or the Instances one), and its name. `None` without that parameter or for a version that is no number.
    pub(crate) fn protocol_source(
        &self,
        instances: bool,
        version: &str,
    ) -> Option<(&RuntimeParameter, String)> {
        let p = if instances {
            self.instances_parameter.as_ref()
        } else {
            self.runtime_parameter.as_ref()
        }?;
        protocol_parameter(&p.name, version).map(|name| (p, name))
    }
}

/// The runtime ID of a runtime ARN (`...:runtime/<id>`).
pub fn runtime_id(runtime_arn: &str) -> Option<&str> {
    runtime_arn
        .rsplit_once(":runtime/")
        .map(|(_, id)| id)
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

/// A runtime that answered 4xx refused the request itself (AgentCore reports "Received error (<status>) from
/// runtime"), so a retry cannot help; anything else may pass on a retry, as may a 429. agentd's 409 ("a turn is already
/// running in this session") is a [`RunSessionError::Conflict`]: for the session of this run it means an earlier
/// attempt's invocation was accepted (`start-session` takes it so).
pub fn runtime_error(m: String) -> RunSessionError {
    let status = m
        .split("Received error (")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .and_then(|code| code.parse::<u16>().ok());
    match status {
        Some(409) => RunSessionError::Conflict(m),
        Some(429) => RunSessionError::Unavailable(m),
        Some(400..=499) => RunSessionError::Invalid(m),
        _ => RunSessionError::Unavailable(m),
    }
}

/// Issue 1463: the one log line that keeps the whole text of an AgentCore error (the SDK's chain and its debug view of the reply, which
/// the words a person reads leave out), in the shape of the crate's other warning lines. Printed one line before the op's own line.
pub fn agentcore_error_line(detail: &str) -> String {
    serde_json::json!({ "warning": "agentcore-error", "detail": detail }).to_string()
}

fn session_error(
    other: impl Fn(String) -> RunSessionError,
) -> impl Fn(dispatcher::aws::AwsError) -> RunSessionError {
    move |e| match e {
        dispatcher::aws::AwsError::Qualifier { .. } => RunSessionError::Invalid(e.to_string()),
        e => {
            println!("{}", agentcore_error_line(&e.detail()));
            other(e.to_string())
        }
    }
}

#[deny(clippy::missing_trait_methods)] // a default of the trait would hide a call this store does not make
impl Sessions for AgentCoreSessions {
    async fn start_run(&self, machine_arn: &str, name: &str, input: &serde_json::Value) -> Res<()> {
        let Some(client) = &self.run_machine else {
            return Err(unavailable("this function has no Step Functions client"));
        };
        let res = client
            .start_execution()
            .state_machine_arn(machine_arn)
            .name(name)
            .input(input.to_string())
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // Issue 1205: the input is the same on every start of this name (the hold's `Launch` sends the same), so an execution of that
            // name, running or closed, is this run's start.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_execution_already_exists()) =>
            {
                Ok(())
            }
            Err(e) => Err(unavailable(sdk_context(&e))),
        }
    }

    async fn start_hold(
        &self,
        machine_arn: &str,
        name: &str,
        input: &serde_json::Value,
    ) -> Res<()> {
        // Row R43: the hold of the next run of a series, as control-api starts the hold of a held run; the same name and input on every
        // try, so an execution of that name, running or closed, is this run's hold.
        self.start_run(machine_arn, name, input).await
    }

    async fn deploy_lock(&self) -> Res<crate::ports::StageLock> {
        let Some(p) = &self.deploy_lock_parameter else {
            return Ok(crate::ports::StageLock::Absent);
        };
        lock_of(get_parameter(&p.client, &p.name).await)
    }

    async fn runtime_arn(&self) -> Res<Option<String>> {
        match &self.runtime_parameter {
            None => Ok(None),
            Some(p) => resolve_runtime_arn(&p.client, &p.name).await.map(Some),
        }
    }

    async fn instances_runtime_arn(&self) -> Res<Option<String>> {
        match &self.instances_parameter {
            None => Ok(None),
            Some(p) => resolve_instances_runtime_arn(&p.client, &p.name)
                .await
                .map(Some),
        }
    }

    async fn image_protocol(&self, instances: bool, version: &str) -> Res<Option<String>> {
        let Some((p, name)) = self.protocol_source(instances, version) else {
            return Ok(None);
        };
        protocol_of(get_parameter(&p.client, &name).await)
    }

    async fn capacity_provider_id(&self) -> Res<Option<String>> {
        match &self.capacity_provider_parameter {
            None => Ok(None),
            Some(p) => resolve_capacity_provider_id(&p.client, &p.name)
                .await
                .map(Some),
        }
    }

    async fn delete_provider_session(
        &self,
        capacity_provider_id: &str,
        session_id: &str,
    ) -> Res<bool> {
        dispatcher::aws::delete_capacity_provider_session(
            &self.client,
            capacity_provider_id,
            session_id,
        )
        .await
        .map_err(session_error(RunSessionError::Unavailable))
    }

    async fn endpoint(&self, runtime_arn: &str, name: &str) -> Res<Option<EndpointState>> {
        let id = runtime_id(runtime_arn).ok_or_else(|| {
            RunSessionError::Invalid(format!("{runtime_arn} is not a runtime ARN"))
        })?;
        if !dispatcher::endpoints::is_endpoint_name(name) {
            return Err(RunSessionError::Invalid(format!(
                "{name:?} is not an endpoint name"
            )));
        }
        match self
            .control
            .get_agent_runtime_endpoint()
            .agent_runtime_id(id)
            .endpoint_name(name)
            .send()
            .await
        {
            Ok(out) => Ok(Some(EndpointState {
                name: name.to_string(),
                status: out.status.as_str().to_string(),
                live_version: out.live_version.filter(|v| !v.is_empty()),
            })),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_resource_not_found_exception()) =>
            {
                Ok(None)
            }
            Err(e) => {
                // Issue 1463: the whole text for the log, the chain's words for the reason.
                println!(
                    "{}",
                    agentcore_error_line(&format!(
                        "GetAgentRuntimeEndpoint: {}",
                        aws_error_text::whole_text(&e)
                    ))
                );
                Err(unavailable(dispatcher::aws::sdk_error_text(&e)))
            }
        }
    }

    async fn invoke(
        &self,
        runtime_arn: &str,
        qualifier: &str,
        session_id: &str,
        body: &[u8],
    ) -> Res<Vec<u8>> {
        dispatcher::aws::invoke_at(
            &self.client,
            runtime_arn,
            qualifier,
            session_id,
            body.to_vec(),
            self.conflict_base_ms,
        )
        .await
        .map_err(session_error(runtime_error))
    }

    async fn stop(&self, runtime_arn: &str, qualifier: &str, session_id: &str) -> Res<bool> {
        dispatcher::aws::stop_session_at(
            &self.client,
            runtime_arn,
            qualifier,
            session_id,
            self.conflict_base_ms,
        )
        .await
        .map_err(session_error(RunSessionError::Unavailable))
    }
}

/// Issue 1247: the SSM parameter that names the protocol version of the image of runtime version `version`, beside the runtime ARN
/// parameter `arn_parameter` (`/hamh/<stage>/<runtime>-runtime-arn` gives `/hamh/<stage>/<runtime>-protocol/v<version>`). The deploy writes
/// it once, before `live` moves to the version. `None` for a parameter name of another form or a version that is no number.
pub fn protocol_parameter(arn_parameter: &str, version: &str) -> Option<String> {
    let endpoint = dispatcher::endpoints::version_endpoint(version)?;
    arn_parameter
        .strip_suffix("-runtime-arn")
        .map(|base| format!("{base}-protocol/{endpoint}"))
}

/// The runtime ARN the runtimes stack published as an SSM parameter. A parameter that does not exist, or holds no runtime ARN, is
/// `Invalid`: the stage has no worker runtime, so this run can never start and the machine does not retry it. Any other failure
/// (throttling, a service fault, a missing grant) is `Unavailable` and is retried.
pub async fn resolve_runtime_arn(client: &aws_sdk_ssm::Client, parameter: &str) -> Res<String> {
    resolve_runtime_arn_of(client, parameter, RUNTIME_NOT_DEPLOYED).await
}

/// [`resolve_runtime_arn`] for the Instances worker runtime: the same reading, the words name the Instances runtime.
pub async fn resolve_instances_runtime_arn(
    client: &aws_sdk_ssm::Client,
    parameter: &str,
) -> Res<String> {
    resolve_runtime_arn_of(client, parameter, INSTANCES_NOT_DEPLOYED).await
}

/// The capacity provider's id the stack published as an SSM parameter. Read when an Instances session starts, never cached, so a warm
/// function sees a parameter that was written after it started. A parameter that does not exist, or holds no capacity provider id, is `Invalid`: the
/// stage's Instances part is not set up, so this run can never start on it and the machine does not retry it. Any other failure (throttling, a
/// service fault, a missing grant) is `Unavailable` and is retried.
pub async fn resolve_capacity_provider_id(
    client: &aws_sdk_ssm::Client,
    parameter: &str,
) -> Res<String> {
    capacity_provider_of(get_parameter(client, parameter).await, parameter)
}

/// Issue 1429: one GetParameter of `name`, its answer or its error as the SDK gave it, so a caller can decide on a try again before the
/// answer is judged ([`crate::stage_reads`]).
pub(crate) type SsmRead =
    Result<aws_sdk_ssm::operation::get_parameter::GetParameterOutput, Box<SsmError>>;

/// The error of one GetParameter, as the SDK gives it (boxed in [`SsmRead`]: it is several hundred bytes).
pub(crate) type SsmError = aws_sdk_ssm::error::SdkError<
    aws_sdk_ssm::operation::get_parameter::GetParameterError,
    aws_sdk_ssm::config::http::HttpResponse,
>;

pub(crate) async fn get_parameter(client: &aws_sdk_ssm::Client, name: &str) -> SsmRead {
    client
        .get_parameter()
        .name(name)
        .send()
        .await
        .map_err(Box::new)
}

fn is_not_found(e: &SsmError) -> bool {
    e.as_service_error()
        .is_some_and(|s| s.is_parameter_not_found())
}

/// What a read of the deploy lock found: not found is [`crate::ports::StageLock::Absent`], AccessDeniedException is
/// [`crate::ports::StageLock::Unreadable`] (the stage's own setup, which leaves the stage open, as for control-api), anything else `Unavailable`.
pub(crate) fn lock_of(read: SsmRead) -> Res<crate::ports::StageLock> {
    use aws_sdk_ssm::error::ProvideErrorMetadata as _;
    match read {
        Ok(out) => Ok(out
            .parameter()
            .map_or(crate::ports::StageLock::Absent, |q| {
                crate::ports::StageLock::Held(control_api::handler::DeployLock {
                    value: q.value().unwrap_or_default().to_string(),
                    written_epoch_s: q.last_modified_date().map(|at| at.secs()),
                })
            })),
        Err(e) if is_not_found(&e) => Ok(crate::ports::StageLock::Absent),
        Err(e) if e.code() == Some("AccessDeniedException") => Ok(
            crate::ports::StageLock::Unreadable(aws_error_text::sdk_error_text(&e)),
        ),
        Err(e) => Err(unavailable(sdk_context(&e))),
    }
}

/// What a read of an image protocol parameter found (issue 1247): a protocol version, or `None` for no parameter or a value that is none.
pub(crate) fn protocol_of(read: SsmRead) -> Res<Option<String>> {
    match read {
        Ok(out) => Ok(protocol_in(out.parameter.and_then(|x| x.value))),
        Err(e) if is_not_found(&e) => Ok(None),
        Err(e) => Err(unavailable(sdk_context(&e))),
    }
}

/// The protocol a protocol parameter's value names: `None` for no value or a value that is no protocol version. Issue 1436: the judgement of a
/// protocol the deploy copied into the function's variable too.
pub(crate) fn protocol_in(value: Option<String>) -> Option<String> {
    value.filter(|v| harness_protocol::image_rows::is_protocol(v))
}

/// Issue 1436: the words of a parameter the deploy wrote null for into the function's variable: the parameter did not exist when it wrote it.
fn null_in_variable(parameter: &str) -> String {
    format!(
        "SSM parameter {parameter} does not exist (the deploy wrote null for it into {})",
        crate::stage_values::STAGE_DEPLOYED_VARIABLE
    )
}

/// The words of the runtime ARN reads when the runtime is not deployed.
pub(crate) const RUNTIME_NOT_DEPLOYED: &str = "the worker runtime is not deployed";
pub(crate) const INSTANCES_NOT_DEPLOYED: &str = "the Instances worker runtime is not deployed";

/// What a read of the capacity provider's parameter found: its id, `Invalid` when the parameter is absent or holds none, else `Unavailable`.
pub(crate) fn capacity_provider_of(read: SsmRead, parameter: &str) -> Res<String> {
    let out = match read {
        Ok(out) => out,
        Err(e) => {
            let missing = is_not_found(&e);
            let text = sdk_context(&e);
            return Err(if missing {
                provider_not_set_up(format!("SSM parameter {parameter} does not exist ({text})"))
            } else {
                unavailable(text)
            });
        }
    };
    capacity_provider_in(out.parameter.and_then(|p| p.value), parameter)
}

fn provider_not_set_up(why: String) -> RunSessionError {
    RunSessionError::Invalid(format!(
        "the Instances capacity provider is not set up: {why}"
    ))
}

/// The id a capacity provider parameter's value names, `Invalid` for no value or a value that is no provider id.
fn capacity_provider_in(value: Option<String>, parameter: &str) -> Res<String> {
    value
        .filter(|v| dispatcher::ids::is_capacity_provider_id(v))
        .ok_or_else(|| provider_not_set_up(format!("{parameter} holds no capacity provider id")))
}

/// Issue 1436: the capacity provider's id the deploy copied into the function's variable from `parameter`, judged as [`capacity_provider_of`]
/// judges the parameter: null (the parameter did not exist) answers what a parameter that is not found answers.
pub(crate) fn capacity_provider_from(value: Option<&str>, parameter: &str) -> Res<String> {
    match value {
        None => Err(provider_not_set_up(null_in_variable(parameter))),
        Some(v) => capacity_provider_in(Some(v.to_string()), parameter),
    }
}

async fn resolve_runtime_arn_of(
    client: &aws_sdk_ssm::Client,
    parameter: &str,
    what: &str,
) -> Res<String> {
    runtime_arn_of(get_parameter(client, parameter).await, parameter, what)
}

/// What a read of a runtime ARN parameter found: the ARN, `Invalid` (`what`: ...) when the parameter is absent or holds no runtime ARN, else
/// `Unavailable`.
pub(crate) fn runtime_arn_of(read: SsmRead, parameter: &str, what: &str) -> Res<String> {
    let out = match read {
        Ok(out) => out,
        Err(e) => {
            let missing = is_not_found(&e);
            let text = sdk_context(&e);
            return Err(if missing {
                not_deployed(
                    what,
                    format!("SSM parameter {parameter} does not exist ({text})"),
                )
            } else {
                unavailable(text)
            });
        }
    };
    runtime_arn_in(out.parameter.and_then(|p| p.value), parameter, what)
}

fn not_deployed(what: &str, why: String) -> RunSessionError {
    RunSessionError::Invalid(format!("{what}: {why}"))
}

/// The ARN a runtime ARN parameter's value names, `Invalid` (`what`: ...) for no value or a value that is no runtime ARN.
fn runtime_arn_in(value: Option<String>, parameter: &str, what: &str) -> Res<String> {
    value
        .filter(|v| v.starts_with("arn:aws:bedrock-agentcore:") && runtime_id(v).is_some())
        .ok_or_else(|| not_deployed(what, format!("{parameter} holds no runtime ARN")))
}

/// Issue 1436: the runtime ARN the deploy copied into the function's variable from `parameter`, judged as [`runtime_arn_of`] judges the
/// parameter: null (the parameter did not exist) answers what a parameter that is not found answers.
pub(crate) fn runtime_arn_from(value: Option<&str>, parameter: &str, what: &str) -> Res<String> {
    match value {
        None => Err(not_deployed(what, null_in_variable(parameter))),
        Some(v) => runtime_arn_in(Some(v.to_string()), parameter, what),
    }
}

/// [`resolve_runtime_arn`] with its error as text.
pub async fn runtime_arn(client: &aws_sdk_ssm::Client, parameter: &str) -> Result<String, String> {
    resolve_runtime_arn(client, parameter)
        .await
        .map_err(|e| e.to_string())
}

/// Issue 309: the most times one write reads the shard head again after another writer appended first (or found an offered event stored).
const APPEND_PASSES_MAX: usize = 16;
/// The most pages of one Query of the append point (the stored ids among an offered range).
const APPEND_QUERY_PAGES_MAX: usize = 50;
/// The bytes one of the writer's own actions is counted at in a transaction: the item limit, an upper bound.
const OWN_ACTION_BYTES_MAX: usize = 400 * 1024;

/// What an append wrote: the writer's own actions and every event committed, or a failed condition of its own (a lost race).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Appended {
    Committed,
    Lost,
}

impl DynamoStore {
    /// Issue 309: the newest stored sort key of an event partition, bounded at `SK >= "0"` (the head and the pointers sort below it).
    async fn newest_event_key(&self, pk: &str) -> Res<Option<String>> {
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .consistent_read(true)
            .key_condition_expression("PK = :pk AND SK >= :floor")
            .expression_attribute_values(":pk", s(pk))
            .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR))
            .scan_index_forward(false)
            .limit(1)
            .projection_expression("SK")
            .send()
            .await
            .map_err(|e| unavailable(context(e)))?;
        Ok(out
            .items
            .unwrap_or_default()
            .into_iter()
            .next()
            .and_then(|i| i.get("SK").and_then(|v| v.as_s().ok()).cloned()))
    }

    /// Issue 309: the shard's head (a consistent GetItem of `#HEAD`); without one, `LAST` and `BASE` from the newest stored key.
    async fn shard_head(&self, pk: &str) -> Res<ShardHead> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(pk))
            .key("SK", s(keys::EVENT_HEAD_SK))
            .consistent_read(true)
            .send()
            .await
            .map_err(|e| unavailable(context(e)))?;
        match out.item {
            Some(item) if item.contains_key("SEQ") => Ok(head_of(&item)),
            _ => Ok(ShardHead::from_tail(self.newest_event_key(pk).await?)),
        }
    }

    /// Issue 309: the sort keys stored in `pk` between `lo` and `hi`, both included.
    async fn event_keys_between(&self, pk: &str, lo: &str, hi: &str) -> Res<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        let mut start: Option<Item> = None;
        for _ in 0..APPEND_QUERY_PAGES_MAX {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .consistent_read(true)
                .key_condition_expression("PK = :pk AND SK BETWEEN :lo AND :hi")
                .expression_attribute_values(":pk", s(pk))
                .expression_attribute_values(":lo", s(lo))
                .expression_attribute_values(":hi", s(hi))
                .projection_expression("SK")
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| unavailable(context(e)))?;
            for item in out.items.unwrap_or_default() {
                if let Some(sk) = item.get("SK").and_then(|v| v.as_s().ok()) {
                    found.insert(sk.clone());
                }
            }
            match out.last_evaluated_key {
                Some(k) if !k.is_empty() => start = Some(k),
                _ => return Ok(found),
            }
        }
        Err(unavailable("the stored event ids need too many pages"))
    }

    /// Issue 309: which offered events are stored: an id at or below `LAST` that is stored, or whose `#MINT#` pointer exists.
    async fn stored_events(
        &self,
        pk: &str,
        head: &ShardHead,
        items: &[EventItem],
    ) -> Res<Vec<bool>> {
        let Some(last) = head.last.as_deref() else {
            return Ok(vec![false; items.len()]);
        };
        let low: Vec<&str> = items
            .iter()
            .map(|i| i.envelope.event_id.as_str())
            .filter(|id| *id <= last)
            .collect();
        let (Some(lo), Some(hi)) = (low.iter().min(), low.iter().max()) else {
            return Ok(vec![false; items.len()]);
        };
        let ids = self.event_keys_between(pk, lo, hi).await?;
        let minted = self
            .event_keys_between(pk, &keys::event_mint_sk(lo), &keys::event_mint_sk(hi))
            .await?;
        Ok(items
            .iter()
            .map(|i| {
                let id = i.envelope.event_id.as_str();
                id <= last && (ids.contains(id) || minted.contains(&keys::event_mint_sk(id)))
            })
            .collect())
    }

    /// Issue 309: the head update and the event puts of one chunk, after the writer's `own` actions.
    fn chunk_actions(
        &self,
        pk: &str,
        chunk: &Chunk,
        items: &[EventItem],
    ) -> Res<Vec<TransactWriteItem>> {
        let mut expr = "SET #seq = :seq, #last = :last".to_string();
        let mut u = Update::builder()
            .table_name(&self.table)
            .key("PK", s(pk))
            .key("SK", s(keys::EVENT_HEAD_SK))
            .expression_attribute_names("#seq", "SEQ")
            .expression_attribute_names("#last", "LAST")
            .expression_attribute_values(":seq", AttributeValue::N(chunk.seq.to_string()))
            .expression_attribute_values(":last", s(&chunk.last));
        if let Some(base) = &chunk.base {
            expr.push_str(", #base = :base");
            u = u
                .expression_attribute_names("#base", "BASE")
                .expression_attribute_values(":base", s(base));
        }
        u = match chunk.expect_seq {
            Some(old) => u
                .condition_expression("#seq = :old")
                .expression_attribute_values(":old", AttributeValue::N(old.to_string())),
            None => u.condition_expression("attribute_not_exists(#seq)"),
        };
        let head = u
            .update_expression(expr)
            .build()
            .map_err(|e| unavailable(context(e)))?;
        let mut out = vec![TransactWriteItem::builder().update(head).build()];
        let create = |item: Item| -> Res<TransactWriteItem> {
            let put = Put::builder()
                .table_name(&self.table)
                .set_item(Some(item))
                .condition_expression("attribute_not_exists(PK)")
                .build()
                .map_err(|e| unavailable(context(e)))?;
            Ok(TransactWriteItem::builder().put(put).build())
        };
        for p in &chunk.events {
            let mut event = items[p.index].clone();
            event.envelope.event_id.clone_from(&p.id);
            let mut item = item_of(&event)?;
            item.insert("SEQ".into(), AttributeValue::N(p.seq.to_string()));
            out.push(create(item)?);
            if let Some(offered) = &p.minted_from {
                out.push(create(HashMap::from([
                    ("PK".to_string(), s(pk)),
                    ("SK".to_string(), s(keys::event_mint_sk(offered))),
                    ("ID".to_string(), s(&p.id)),
                ]))?);
            }
        }
        Ok(out)
    }

    /// Issue 309: the one append point of shard 0 for run-session's harness events. `own` are the writer's actions (status updates, the
    /// Run and Goal puts) that commit with the first chunk or not at all. A behind event is re-minted above `LAST` with a `#MINT#`
    /// pointer; a stored one is a duplicate and dropped. A head that moved is read again and planned again; a failed condition of the
    /// writer's own is `Lost`, as today's transactions answer a lost race. Any other cancellation (the head's ConditionalCheckFailed beside
    /// another code, a conflict, a reason list that does not fit) is an error, so the caller retries and no event is dropped.
    async fn append_harness(
        &self,
        own: Vec<TransactWriteItem>,
        events: &[Envelope],
    ) -> Res<Appended> {
        let items: Vec<EventItem> = events
            .iter()
            .map(|e| EventItem {
                envelope: e.clone(),
            })
            .collect();
        let pk = items.first().map(|i| i.key().pk);
        let mut known = vec![false; items.len()];
        let mut own = Some(own);
        for _ in 0..APPEND_PASSES_MAX {
            let head = match &pk {
                Some(pk) => self.shard_head(pk).await?,
                None => ShardHead::default(),
            };
            let found = match &pk {
                Some(pk) => self.stored_events(pk, &head, &items).await?,
                None => Vec::new(),
            };
            let offers: Vec<Offer> = items
                .iter()
                .enumerate()
                .map(|(i, e)| Offer {
                    id: e.envelope.event_id.clone(),
                    bytes: event_item_bytes(e),
                    stored: found[i] || known[i],
                })
                .collect();
            let own_now = own.clone().unwrap_or_default();
            let reserve = Reserve {
                actions: own_now.len(),
                bytes: own_now.len() * OWN_ACTION_BYTES_MAX,
            };
            let plan = plan_append(&head, &offers, crate::ops::system_clock_ms(), reserve);
            if plan.chunks.is_empty() {
                // Every event is stored: the writer's own actions alone, as before.
                if own_now.is_empty() {
                    return Ok(Appended::Committed);
                }
                let n = own_now.len();
                return match self
                    .client
                    .transact_write_items()
                    .set_transact_items(Some(own_now))
                    .send()
                    .await
                {
                    Ok(_) => Ok(Appended::Committed),
                    Err(e) if own_condition_failed(&e, n) => Ok(Appended::Lost),
                    Err(e) => Err(unavailable(sdk_context(&e))),
                };
            }
            let mut again = false;
            for chunk in &plan.chunks {
                let first = own.as_ref().map(Vec::len).unwrap_or(0);
                let mut actions = own.clone().unwrap_or_default();
                actions.extend(self.chunk_actions(
                    pk.as_deref().unwrap_or_default(),
                    chunk,
                    &items,
                )?);
                match self
                    .client
                    .transact_write_items()
                    .set_transact_items(Some(actions))
                    .send()
                    .await
                {
                    Ok(_) => {
                        own = None;
                        for p in &chunk.events {
                            known[p.index] = true;
                        }
                    }
                    Err(e) => {
                        let reasons: Vec<Option<&str>> = match e.as_service_error() {
                            Some(aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError::TransactionCanceledException(t)) => {
                                t.cancellation_reasons().iter().map(|r| r.code()).collect()
                            }
                            _ => return Err(unavailable(sdk_context(&e))),
                        };
                        match chunk.cancelled(first, &reasons) {
                            Cancelled::HeadMoved => {}
                            Cancelled::Stored(found) => {
                                for i in found {
                                    known[i] = true;
                                }
                            }
                            // Lost only when the writer's own condition failed; any other cancellation is an error the caller retries.
                            Cancelled::Other if first > 0 && own_condition_failed(&e, first) => {
                                return Ok(Appended::Lost);
                            }
                            Cancelled::Other => return Err(unavailable(sdk_context(&e))),
                        }
                        again = true;
                        break;
                    }
                }
            }
            if !again {
                return Ok(Appended::Committed);
            }
        }
        Err(unavailable("the shard head kept moving under the append"))
    }
}
