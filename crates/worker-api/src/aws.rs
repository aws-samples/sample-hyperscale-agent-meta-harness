//! DynamoDB and STS implementations of the handler traits. Items are the harness-protocol serde
//! types plus `PK`/`SK` from their key builders.

use crate::creds::MintPlan;
use crate::handler::{
    CallbackError, Callbacks, MintError, Minter, Store, StoreError, TokenContext,
};
use aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError;
use aws_sdk_dynamodb::operation::update_item::builders::UpdateItemFluentBuilder;
use aws_sdk_dynamodb::types::{AttributeValue, Put, TransactWriteItem, Update};
use harness_protocol::api::internal::{PendingControl, ProcessCredentials};
use harness_protocol::common::{ModelUsage, Usage};
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::GoalStatus;
use harness_protocol::messages::{
    ClaimRequest, ClaimResponse, HistoryResponse, MessageNotice, OutcomeRequest, OutcomeResponse,
    SealRequest, SealResponse, SessionAck, SessionReport,
};
use harness_protocol::output_pins::OutputPin;
use harness_protocol::store::append::{
    Cancelled, Chunk, Offer, Reserve, ShardHead, event_item_bytes, plan_append,
};
use harness_protocol::store::{AgentItem, ControlItem, EventItem, Keyed, TurnItem, keys};
use harness_protocol::transcript::TranscriptSummary;
use message_ledger::dynamo::DynamoTable;
use message_ledger::{Ledger, LedgerError};
use std::collections::BTreeMap;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct DynamoStore {
    pub client: aws_sdk_dynamodb::Client,
    pub table: String,
}

fn unavailable<E: std::error::Error>(e: E) -> StoreError {
    StoreError::Unavailable(context_error(e))
}

fn s(v: impl Into<String>) -> AttributeValue {
    AttributeValue::S(v.into())
}

/// The attributes of an item as stored: its serde form plus `PK` and `SK` from its key builder.
fn put_attrs<T: serde::Serialize + Keyed>(
    item: &T,
) -> Result<HashMap<String, AttributeValue>, StoreError> {
    let key = item.key();
    let mut attrs: HashMap<String, AttributeValue> =
        serde_dynamo::to_item(item).map_err(unavailable)?;
    attrs.insert("PK".into(), s(key.pk));
    attrs.insert("SK".into(), s(key.sk));
    Ok(attrs)
}

/// Query pages read per `take_controls` call; an agent has at most a few controls per turn.
const MAX_CONTROL_PAGES: usize = 10;

/// Issue 309: the most times one batch reads the shard head again after another writer appended first (or found an offered event
/// stored) before the append gives up as unavailable. Each pass commits at least one transaction or learns something new of the shard.
const APPEND_PASSES_MAX: usize = 16;
/// The most pages of one Query of the append point (the stored ids among an offered range, a page of at most 1 MB of sort keys).
const APPEND_QUERY_PAGES_MAX: usize = 50;

/// Issue 309: the newest worker image protocol whose agentd does not handle the refusal `event-behind-shard`: the protocol of the newest
/// release without that handling (release 5.75's images are 1.90.0). The images that handle the refusal are 1.91.0, above it, so a run whose
/// recorded image is newer than this gets the refusal. A later release that raises the protocol leaves this as it is.
const REFUSAL_AFTER_PROTOCOL: &str = "1.90.0";

/// Whether the protocol version `v` is newer than `than`; a text that is no protocol version is not.
fn protocol_newer(v: &str, than: &str) -> bool {
    let parts = |x: &str| -> Option<(u64, u64, u64)> {
        if !harness_protocol::image_rows::is_protocol(x) {
            return None;
        }
        let mut it = x.split('.').map(|p| p.parse::<u64>().ok());
        Some((it.next()??, it.next()??, it.next()??))
    };
    matches!((parts(v), parts(than)), (Some(a), Some(b)) if a > b)
}

/// Issue 309: the head an item `#HEAD` holds.
fn head_of(item: &HashMap<String, AttributeValue>) -> ShardHead {
    let text = |k: &str| match item.get(k) {
        Some(AttributeValue::S(v)) => Some(v.clone()),
        _ => None,
    };
    ShardHead {
        seq: match item.get("SEQ") {
            Some(AttributeValue::N(n)) => n.parse().unwrap_or(0),
            _ => 0,
        },
        last: text("LAST"),
        base: text("BASE"),
        exists: true,
    }
}

/// Issue 309: the update of the shard head for one chunk: `SET SEQ, LAST` (and `BASE` once), conditioned on the head's SEQ as read.
fn head_update(table: &str, pk: &str, chunk: &Chunk) -> Result<TransactWriteItem, StoreError> {
    let mut expr = "SET #seq = :seq, #last = :last".to_string();
    let mut u = Update::builder()
        .table_name(table)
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
    let update = u.update_expression(expr).build().map_err(unavailable)?;
    Ok(TransactWriteItem::builder().update(update).build())
}

/// Issue 309: the rule of agentd's own re-mint (`EventRecorder::remint`) for an event the append point re-mints to `new_id`: an
/// inline payload whose `requestId` equals the offered id names the new id. A question's event id IS its request id, and control-api admits
/// an answer only while they are equal, so the stored question stays answerable. Any other payload stays as it was.
fn remint_request_id(e: &mut Envelope, new_id: &str) {
    if let harness_protocol::envelope::Payload::Inline { value } = &mut e.payload
        && value.get("requestId").and_then(serde_json::Value::as_str) == Some(e.event_id.as_str())
    {
        value["requestId"] = serde_json::Value::String(new_id.to_string());
    }
}

/// Issue 309: what the append point found of one offered event: stored already, and when it was found by its `#MINT#` pointer, the id the
/// pointer names (the id it was re-minted to).
#[derive(Clone, Debug, Default)]
struct Found {
    stored: bool,
    minted_to: Option<String>,
}

/// A put that holds only while no item has its key.
fn create_only(
    table: &str,
    item: HashMap<String, AttributeValue>,
) -> Result<TransactWriteItem, StoreError> {
    let put = Put::builder()
        .table_name(table)
        .set_item(Some(item))
        .condition_expression("attribute_not_exists(PK)")
        .build()
        .map_err(unavailable)?;
    Ok(TransactWriteItem::builder().put(put).build())
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    harness_protocol::common::rfc3339_of_unix(i64::try_from(secs).unwrap_or(i64::MAX))
}

impl DynamoStore {
    /// The message ledger of the run's messages over this table.
    fn ledger(&self) -> Ledger<DynamoTable> {
        Ledger::new(DynamoTable::new(self.client.clone(), self.table.clone()))
    }

    /// True when this call set `deliveredAt`; false when another call already had.
    async fn mark_delivered(&self, c: &ControlItem) -> Result<bool, StoreError> {
        let key = c.key();
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(key.pk))
            .key("SK", s(key.sk))
            .update_expression("SET deliveredAt = :at")
            .condition_expression("attribute_exists(PK) AND attribute_not_exists(deliveredAt)")
            .expression_attribute_values(":at", s(now_rfc3339()))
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
            Err(e) => Err(unavailable(e)),
        }
    }

    /// Issue 309: the newest stored sort key of an event partition (consistent, newest first, one item, the key alone), bounded at
    /// `SK >= "0"` so that the head and the pointers are not counted. `None` for a partition without events.
    async fn newest_key(&self, pk: &str) -> Result<Option<String>, StoreError> {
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
            .map_err(unavailable)?;
        Ok(out
            .items
            .unwrap_or_default()
            .into_iter()
            .next()
            .and_then(|mut item| match item.remove("SK") {
                Some(AttributeValue::S(id)) => Some(id),
                _ => None,
            }))
    }

    /// Issue 309: the shard's head (a consistent GetItem of `#HEAD`); for a shard without one, `LAST` and `BASE` from its newest stored key.
    async fn read_head(&self, pk: &str) -> Result<ShardHead, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(pk))
            .key("SK", s(keys::EVENT_HEAD_SK))
            .consistent_read(true)
            .send()
            .await
            .map_err(unavailable)?;
        match out.item {
            Some(item) if item.contains_key("SEQ") => Ok(head_of(&item)),
            _ => Ok(ShardHead::from_tail(self.newest_key(pk).await?)),
        }
    }

    /// Issue 309: the sort keys stored in `pk` between `lo` and `hi` (both included), consistent, each with its attribute `ID` when it has
    /// one (a re-mint pointer names the id stored there), the key and `ID` alone.
    async fn keys_between(
        &self,
        pk: &str,
        lo: &str,
        hi: &str,
    ) -> Result<BTreeMap<String, Option<String>>, StoreError> {
        let mut found = BTreeMap::new();
        let mut start: Option<HashMap<String, AttributeValue>> = None;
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
                .expression_attribute_names("#id", "ID")
                .projection_expression("SK, #id")
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(unavailable)?;
            for item in out.items.unwrap_or_default() {
                if let Some(AttributeValue::S(sk)) = item.get("SK") {
                    let id = match item.get("ID") {
                        Some(AttributeValue::S(id)) => Some(id.clone()),
                        _ => None,
                    };
                    found.insert(sk.clone(), id);
                }
            }
            match out.last_evaluated_key {
                Some(k) if !k.is_empty() => start = Some(k),
                _ => return Ok(found),
            }
        }
        Err(StoreError::Unavailable(
            "the stored event ids need too many pages".into(),
        ))
    }

    /// Issue 309: which offered events are stored already, and for each one found by its `#MINT#` pointer the id it is stored under. Only
    /// an id at or below `LAST` can be stored, and only such an id can have a pointer (LAST only grows), so the shard is read only for those,
    /// with two range queries.
    async fn find_stored(
        &self,
        pk: &str,
        head: &ShardHead,
        items: &[EventItem],
    ) -> Result<Vec<Found>, StoreError> {
        let none = || vec![Found::default(); items.len()];
        let Some(last) = head.last.as_deref() else {
            return Ok(none());
        };
        let low: Vec<&str> = items
            .iter()
            .map(|i| i.envelope.event_id.as_str())
            .filter(|id| *id <= last)
            .collect();
        let (Some(lo), Some(hi)) = (low.iter().min(), low.iter().max()) else {
            return Ok(none());
        };
        let ids = self.keys_between(pk, lo, hi).await?;
        let minted = self
            .keys_between(pk, &keys::event_mint_sk(lo), &keys::event_mint_sk(hi))
            .await?;
        Ok(items
            .iter()
            .map(|i| {
                let id = i.envelope.event_id.as_str();
                if id > last {
                    return Found::default();
                }
                let pointer = minted.get(&keys::event_mint_sk(id));
                let own = ids.contains_key(id);
                Found {
                    stored: own || pointer.is_some(),
                    // An event stored under its own id was not re-minted, whatever else the shard holds.
                    minted_to: pointer.cloned().flatten().filter(|_| !own),
                }
            })
            .collect())
    }

    /// Issue 309: one chunk of the plan as one TransactWriteItems: the head update (conditioned on the SEQ the plan read), then each
    /// event's put with its SEQ and, for a re-minted event, its pointer. Every put is create-only, so the first stored copy wins.
    async fn write_chunk(
        &self,
        pk: &str,
        chunk: &Chunk,
        items: &[EventItem],
    ) -> Result<Option<Cancelled>, StoreError> {
        let mut tx = self
            .client
            .transact_write_items()
            .transact_items(head_update(&self.table, pk, chunk)?);
        for p in &chunk.events {
            let mut item = items[p.index].clone();
            if p.minted_from.is_some() {
                remint_request_id(&mut item.envelope, &p.id);
            }
            item.envelope.event_id.clone_from(&p.id);
            let mut attrs = put_attrs(&item)?;
            attrs.insert("SEQ".into(), AttributeValue::N(p.seq.to_string()));
            tx = tx.transact_items(create_only(&self.table, attrs)?);
            if let Some(offered) = &p.minted_from {
                let pointer = HashMap::from([
                    ("PK".to_string(), s(pk)),
                    ("SK".to_string(), s(keys::event_mint_sk(offered))),
                    ("ID".to_string(), s(&p.id)),
                ]);
                tx = tx.transact_items(create_only(&self.table, pointer)?);
            }
        }
        match tx.send().await {
            Ok(_) => Ok(None),
            Err(e) => match e.as_service_error() {
                Some(TransactWriteItemsError::TransactionCanceledException(t)) => {
                    let reasons: Vec<Option<&str>> =
                        t.cancellation_reasons().iter().map(|r| r.code()).collect();
                    match chunk.cancelled(0, &reasons) {
                        Cancelled::Other => Err(StoreError::Unavailable(sdk_context_error(&e))),
                        c => Ok(Some(c)),
                    }
                }
                _ => Err(StoreError::Unavailable(sdk_context_error(&e))),
            },
        }
    }

    /// Issue 309: the append of one shard's events. The whole batch is classified before the first chunk is written: a batch that holds a
    /// behind event and no stored event is refused ([`StoreError::Behind`]) with nothing written. Once a chunk of this request committed
    /// (or an event of the batch was stored before), a behind event is re-minted with a `#MINT#` pointer, so a 409 always means nothing of
    /// the batch is stored. A head that moved under a chunk is read again and the rest planned again. Returns the id each re-minted event
    /// of the batch is stored under, by the id the writer gave: those this request re-minted and those an earlier request did (found by
    /// their pointer), so agentd learns them also from the retry of a post whose answer was lost.
    ///
    /// Issue 309: a run whose worker image predates the refusal ([`Self::run_takes_refusal`]) gets none. Its behind events are stored
    /// without `SEQ`, one create-only PutItem each, as a writer of the earlier release stored them (the reader passes an item without
    /// `SEQ`), and the rest of the batch is appended. Its agentd would requeue a refused batch at the front of every later post.
    async fn append(
        &self,
        run: &str,
        pk: &str,
        items: &[EventItem],
    ) -> Result<BTreeMap<String, String>, StoreError> {
        let mut reminted = BTreeMap::new();
        if items.is_empty() {
            return Ok(reminted);
        }
        let mut committed = false;
        let mut known_stored = vec![false; items.len()];
        let mut takes_refusal: Option<bool> = None;
        for _ in 0..APPEND_PASSES_MAX {
            let head = self.read_head(pk).await?;
            let found = self.find_stored(pk, &head, items).await?;
            for (i, f) in items.iter().zip(&found) {
                if let Some(to) = &f.minted_to {
                    reminted.insert(i.envelope.event_id.clone(), to.clone());
                }
            }
            let offers: Vec<Offer> = items
                .iter()
                .zip(found.iter().zip(&known_stored))
                .map(|(i, (f, k))| Offer {
                    id: i.envelope.event_id.clone(),
                    bytes: event_item_bytes(i),
                    stored: f.stored || *k,
                })
                .collect();
            let plan = plan_append(&head, &offers, now_millis(), Reserve::default());
            if !plan.behind.is_empty() {
                let takes = match takes_refusal {
                    Some(t) => t,
                    None => *takes_refusal.insert(self.run_takes_refusal(run).await?),
                };
                if !takes {
                    for &i in &plan.behind {
                        self.put_unsequenced(&items[i]).await?;
                        known_stored[i] = true;
                    }
                    continue;
                }
            }
            if !committed && plan.refuses() {
                return Err(StoreError::Behind);
            }
            let mut again = false;
            for chunk in &plan.chunks {
                match self.write_chunk(pk, chunk, items).await? {
                    None => {
                        committed = true;
                        for p in &chunk.events {
                            known_stored[p.index] = true;
                            if let Some(offered) = &p.minted_from {
                                reminted.insert(offered.clone(), p.id.clone());
                            }
                        }
                    }
                    Some(Cancelled::Stored(found)) => {
                        for i in found {
                            known_stored[i] = true;
                        }
                        again = true;
                        break;
                    }
                    Some(_) => {
                        again = true;
                        break;
                    }
                }
            }
            if !again {
                return Ok(reminted);
            }
        }
        Err(StoreError::Unavailable(
            "the shard head kept moving under the append".into(),
        ))
    }

    /// Issue 309: whether the run's worker image handles the refusal `event-behind-shard` (its agentd seeds, re-mints
    /// and posts again). The image is the one the Run item records (`imageProtocol`, issue 1247, one consistent GetItem of that attribute):
    /// only an image of a protocol newer than [`REFUSAL_AFTER_PROTOCOL`] does. Release 5.75's images are 1.90.0 and the images that handle
    /// the refusal are 1.91.0, so every image the record names up to 1.90.0 (or a Run item that records none) is served as the earlier
    /// release served it. A run without a Run item keeps this build's rule, as `image_rows::row_for(None)` reads an unrecorded image as this
    /// build.
    async fn run_takes_refusal(&self, run: &str) -> Result<bool, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::META))
            .consistent_read(true)
            .projection_expression("#image")
            .expression_attribute_names("#image", "imageProtocol")
            .send()
            .await
            .map_err(unavailable)?;
        let Some(item) = out.item else {
            return Ok(true);
        };
        Ok(match item.get("imageProtocol") {
            Some(AttributeValue::S(p)) => protocol_newer(p, REFUSAL_AFTER_PROTOCOL),
            _ => false,
        })
    }

    /// Issue 309: one event stored without `SEQ`, create-only, as a writer of the earlier release stored it; an item
    /// stored under its id meanwhile stays (the first stored copy wins).
    async fn put_unsequenced(&self, item: &EventItem) -> Result<(), StoreError> {
        let res = self
            .client
            .put_item()
            .table_name(&self.table)
            .set_item(Some(put_attrs(item)?))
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
            Err(e) => Err(unavailable(e)),
        }
    }

    fn agent_key(run: &str, agent: &str) -> HashMap<String, AttributeValue> {
        HashMap::from([
            ("PK".into(), s(keys::run_pk(run))),
            ("SK".into(), s(keys::agent_sk(agent))),
        ])
    }
}

/// A write a heartbeat makes on the open turn, which sets `#l` to `:l`, the live figure `usage`: it holds only while no end is stored and no
/// live figure is above `usage` in any count.
fn while_live(
    update: UpdateItemFluentBuilder,
    usage: &Usage,
) -> Result<UpdateItemFluentBuilder, StoreError> {
    let l = serde_dynamo::to_attribute_value(usage)
        .map_err(|e| StoreError::Unavailable(e.to_string()))?;
    let n = |v: u64| AttributeValue::N(v.to_string());
    Ok(update
        .condition_expression(
            "attribute_exists(PK) AND attribute_not_exists(#u) AND attribute_not_exists(endedAt) AND attribute_not_exists(lostAt) AND (attribute_not_exists(#l) OR (#l.inputTokens <= :i AND #l.outputTokens <= :o AND #l.cacheReadInputTokens <= :r AND #l.cacheWriteInputTokens <= :w))",
        )
        .expression_attribute_names("#l", "liveUsage")
        .expression_attribute_names("#u", "usage")
        .expression_attribute_values(":l", l)
        .expression_attribute_values(":i", n(usage.input_tokens))
        .expression_attribute_values(":o", n(usage.output_tokens))
        .expression_attribute_values(":r", n(usage.cache_read_input_tokens))
        .expression_attribute_values(":w", n(usage.cache_write_input_tokens)))
}

#[deny(clippy::missing_trait_methods)] // a default of the trait would hide a call this store does not make
impl Store for DynamoStore {
    async fn get_turn(
        &self,
        run: &str,
        agent: &str,
        n: u32,
    ) -> Result<Option<TurnItem>, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::turn_sk(agent, n)))
            .consistent_read(true)
            .send()
            .await
            .map_err(unavailable)?;
        match out.item {
            Some(item) => serde_dynamo::from_item(item).map(Some).map_err(unavailable),
            None => Ok(None),
        }
    }

    async fn mark_turn_ended(&self, run: &str, agent: &str, n: u32) -> Result<(), StoreError> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::turn_sk(agent, n)))
            .update_expression("SET endedAt = :now")
            .condition_expression("attribute_exists(PK) AND attribute_not_exists(endedAt)")
            .expression_attribute_values(":now", s(now_rfc3339()))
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
            Err(e) => Err(unavailable(e)),
        }
    }

    async fn fence_agent(
        &self,
        run: &str,
        agent: &str,
        generation: u32,
    ) -> Result<bool, StoreError> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .set_key(Some(Self::agent_key(run, agent)))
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
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Ok(false)
            }
            Err(e) => Err(unavailable(e)),
        }
    }

    async fn get_agent(&self, run: &str, agent: &str) -> Result<Option<AgentItem>, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .set_key(Some(Self::agent_key(run, agent)))
            .consistent_read(true)
            .send()
            .await
            .map_err(unavailable)?;
        match out.item {
            Some(item) => serde_dynamo::from_item(item).map(Some).map_err(unavailable),
            None => Ok(None),
        }
    }

    async fn get_goal_status(&self, run: &str) -> Result<Option<GoalStatus>, StoreError> {
        #[derive(serde::Deserialize)]
        struct Status {
            status: GoalStatus,
        }
        let key = HashMap::from([
            ("PK".into(), s(keys::run_pk(run))),
            ("SK".into(), s(keys::goal_sk(None))),
        ]);
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .set_key(Some(key))
            .consistent_read(true)
            .projection_expression("#s")
            .expression_attribute_names("#s", "status")
            .send()
            .await
            .map_err(unavailable)?;
        match out.item {
            Some(item) => serde_dynamo::from_item::<_, Status>(item)
                .map(|x| Some(x.status))
                .map_err(unavailable),
            None => Ok(None),
        }
    }

    async fn rotate_nonce(
        &self,
        run: &str,
        agent: &str,
        old_sha256: &str,
        new_sha256: &str,
    ) -> Result<(), StoreError> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .set_key(Some(Self::agent_key(run, agent)))
            .update_expression("SET #c.#n = :new, #v = #v + :one")
            .condition_expression("#c.#n = :old AND #c.#r = :false")
            .expression_attribute_names("#c", "creds")
            .expression_attribute_names("#n", "nonceSha256")
            .expression_attribute_names("#r", "revoked")
            .expression_attribute_names("#v", "version")
            .expression_attribute_values(":new", s(new_sha256))
            .expression_attribute_values(":old", s(old_sha256))
            .expression_attribute_values(":false", AttributeValue::Bool(false))
            .expression_attribute_values(":one", AttributeValue::N("1".into()))
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Err(StoreError::Conflict)
            }
            Err(e) => Err(unavailable(e)),
        }
    }

    async fn put_events(
        &self,
        run: &str,
        agent: &str,
        events: &[Envelope],
    ) -> Result<(), StoreError> {
        self.put_events_reminted(run, agent, events)
            .await
            .map(|_| ())
    }

    async fn put_events_reminted(
        &self,
        run: &str,
        _agent: &str,
        events: &[Envelope],
    ) -> Result<BTreeMap<String, String>, StoreError> {
        // Issue 309: every batch goes through the one append point of its shard (one shard per agent; the handler checked that every event
        // is the caller's), in transactions that give each event its SEQ. What a reader can see is always a prefix in SEQ order. Why (EVT1):
        // a reader keeps the largest id it has read and never asks for a smaller one again, and the order of the ids was the writers' own.
        // On a test stage, 371 of 2,875 agent events (12.9 percent) were committed after a larger id, when a BatchWriteItem of several
        // events stored them out of order.
        // puts performed them in parallel; the store now assigns and enforces the order.
        let mut shards: BTreeMap<String, Vec<EventItem>> = BTreeMap::new();
        for e in events {
            let item = EventItem {
                envelope: e.clone(),
            };
            shards.entry(item.key().pk).or_default().push(item);
        }
        let mut reminted = BTreeMap::new();
        for (pk, items) in shards {
            reminted.append(&mut self.append(run, &pk, &items).await?);
        }
        Ok(reminted)
    }

    /// Issue 308: one consistent `Query` of the shard's partition, newest sort key first, one item, projecting the sort key alone: the
    /// event id is the sort key, so the first item is the shard's newest stored id. Issue 309: the key is bounded at `SK >= "0"`, so the
    /// head and the re-mint pointers (`#...`) are never the tail. The role holds `dynamodb:Query` on the table.
    async fn shard_tail(&self, run: &str, shard: u8) -> Result<Option<String>, StoreError> {
        self.newest_key(&keys::event_pk(run, shard)).await
    }

    async fn put_decisions(
        &self,
        item: &harness_protocol::decisions::DecisionsItem,
    ) -> Result<(), StoreError> {
        // One UpdateItem (the role holds UpdateItem, not PutItem) that sets the item's members unless the stored item came from a later event.
        let key = item.key();
        let records = serde_dynamo::to_attribute_value(&item.records).map_err(unavailable)?;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(key.pk))
            .key("SK", s(key.sk))
            .update_expression(
                "SET #run = :run, #agent = :agent, #event = :event, #records = :records",
            )
            .condition_expression("attribute_not_exists(#event) OR #event < :event")
            .expression_attribute_names("#run", "runId")
            .expression_attribute_names("#agent", "agentId")
            .expression_attribute_names("#event", "eventId")
            .expression_attribute_names("#records", "records")
            .expression_attribute_values(":run", s(&item.run_id))
            .expression_attribute_values(":agent", s(&item.agent_id))
            .expression_attribute_values(":event", s(&item.event_id))
            .expression_attribute_values(":records", records)
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // A newer set is stored already: this one is older and is not kept.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Ok(())
            }
            Err(e) => Err(unavailable(e)),
        }
    }

    async fn record_heartbeat(&self, run: &str, agent: &str, _turn: u32) -> Result<(), StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .set_key(Some(Self::agent_key(run, agent)))
            .update_expression("SET heartbeatAt = :now")
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(":now", s(now_rfc3339()))
            .send()
            .await
            .map(|_| ())
            .map_err(unavailable)
    }

    async fn record_turn_complete(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
    ) -> Result<(), StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .set_key(Some(Self::agent_key(run, agent)))
            .update_expression("SET lastCompletedTurn = :t, heartbeatAt = :now")
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(":t", AttributeValue::N(turn.to_string()))
            .expression_attribute_values(":now", s(now_rfc3339()))
            .send()
            .await
            .map(|_| ())
            .map_err(unavailable)
    }

    async fn open_report(&self, run: &str, agent: &str, turn: u32) -> Result<(), StoreError> {
        self.client
            .update_item()
            .table_name(&self.table)
            .set_key(Some(Self::agent_key(run, agent)))
            .update_expression("SET reportOpen = :true")
            .condition_expression("sessionGeneration = :n")
            .expression_attribute_values(":true", AttributeValue::Bool(true))
            .expression_attribute_values(":n", AttributeValue::N(turn.to_string()))
            .send()
            .await
            .map(|_| ())
            .map_err(unavailable)
    }

    async fn end_report(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        report: Option<&OutputPin>,
    ) -> Result<(), StoreError> {
        let mut update = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::turn_sk(agent, turn)))
            .update_expression("SET reportEndedAt = :now")
            .condition_expression("attribute_exists(PK) AND attribute_not_exists(reportEndedAt)")
            .expression_attribute_values(":now", s(now_rfc3339()));
        if let Some(pin) = report {
            let pin = serde_dynamo::to_attribute_value(pin).map_err(unavailable)?;
            update = update
                .update_expression("SET reportEndedAt = :now, reportPin = :pin")
                .expression_attribute_values(":pin", pin);
        }
        match update.send().await {
            Err(e)
                if !e
                    .as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Err(unavailable(e))
            }
            _ => Ok(()),
        }
    }

    async fn record_turn_usage(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        usage: &Usage,
    ) -> Result<(), StoreError> {
        let u = serde_dynamo::to_attribute_value(usage)
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::turn_sk(agent, turn)))
            .update_expression("SET #u = :u")
            .expression_attribute_names("#u", "usage")
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(":u", u)
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|x| x.is_conditional_check_failed_exception()) =>
            {
                Ok(())
            }
            Err(e) => Err(unavailable(e)),
        }
    }

    /// Issue 1335: one conditional UpdateItem. All four counts must be no lower than the stored figure's: a per-count maximum would store a
    /// figure nobody reported. A failed condition (a lower figure, a turn with `usage`, an ended or lost turn, no item) is `Ok(())`.
    async fn record_live_usage(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        usage: &Usage,
    ) -> Result<(), StoreError> {
        let update = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::turn_sk(agent, turn)))
            .update_expression("SET #l = :l");
        let res = while_live(update, usage)?.send().await;
        match res {
            Ok(_) => Ok(()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|x| x.is_conditional_check_failed_exception()) =>
            {
                Ok(())
            }
            Err(e) => Err(unavailable(e)),
        }
    }

    async fn record_usage_by_model(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        sums: &[ModelUsage],
        live: Option<&Usage>,
    ) -> Result<(), StoreError> {
        let sums = serde_dynamo::to_attribute_value(sums)
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        let mut update = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::turn_sk(agent, turn)))
            .expression_attribute_values(":s", sums);
        update = match live {
            // One write with the figure the sums belong to, so a heartbeat that lands late lowers neither.
            Some(usage) => {
                while_live(update, usage)?.update_expression("SET usageByModel = :s, #l = :l")
            }
            None => update
                .update_expression("SET usageByModel = :s")
                .condition_expression("attribute_exists(PK)"),
        };
        match update.send().await {
            Err(e)
                if !e
                    .as_service_error()
                    .is_some_and(|x| x.is_conditional_check_failed_exception()) =>
            {
                Err(unavailable(e))
            }
            _ => Ok(()),
        }
    }

    async fn record_turn_transcript(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        summary: &TranscriptSummary,
    ) -> Result<(), StoreError> {
        let t = serde_dynamo::to_attribute_value(summary)
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::turn_sk(agent, turn)))
            .update_expression("SET #t = :t")
            .expression_attribute_names("#t", "transcript")
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(":t", t)
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|x| x.is_conditional_check_failed_exception()) =>
            {
                Ok(())
            }
            Err(e) => Err(unavailable(e)),
        }
    }

    async fn take_controls(
        &self,
        run: &str,
        agent: &str,
    ) -> Result<Vec<PendingControl>, StoreError> {
        let mut out = Vec::new();
        let mut start = None;
        for _ in 0..MAX_CONTROL_PAGES {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .consistent_read(true)
                .key_condition_expression("PK = :pk AND begins_with(SK, :sk)")
                .filter_expression("attribute_not_exists(deliveredAt)")
                .expression_attribute_values(":pk", s(keys::run_pk(run)))
                .expression_attribute_values(":sk", s(keys::control_prefix(agent)))
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(unavailable)?;
            for item in page.items.unwrap_or_default() {
                // A malformed item is skipped so it cannot block the agent's later controls.
                let Ok(c) = serde_dynamo::from_item::<_, ControlItem>(item) else {
                    continue;
                };
                if self.mark_delivered(&c).await? {
                    out.push(c.control);
                }
            }
            match page.last_evaluated_key {
                Some(k) if !k.is_empty() => start = Some(k),
                _ => break,
            }
        }
        Ok(out)
    }

    async fn message_notices(&self, run: &str) -> Result<Vec<MessageNotice>, LedgerError> {
        self.ledger().notices(run).await
    }

    /// A consistent `GetItem` of the Run item that projects the one attribute `cancelRequestedAt`, which control-api writes.
    async fn cancel_requested(&self, run: &str) -> Result<bool, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run)))
            .key("SK", s(keys::META))
            .consistent_read(true)
            .projection_expression("#cancel")
            .expression_attribute_names("#cancel", "cancelRequestedAt")
            .send()
            .await
            .map_err(unavailable)?;
        Ok(out
            .item
            .is_some_and(|item| item.contains_key("cancelRequestedAt")))
    }

    async fn cancel_queued(&self, run: &str, agent: &str) -> Result<bool, StoreError> {
        let mut start = None;
        for _ in 0..MAX_CONTROL_PAGES {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .consistent_read(true)
                .key_condition_expression("PK = :pk AND begins_with(SK, :sk)")
                .filter_expression("attribute_not_exists(deliveredAt)")
                .expression_attribute_values(":pk", s(keys::run_pk(run)))
                .expression_attribute_values(":sk", s(keys::control_prefix(agent)))
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(unavailable)?;
            for item in page.items.unwrap_or_default() {
                if let Ok(c) = serde_dynamo::from_item::<_, ControlItem>(item)
                    && c.control == PendingControl::Cancel
                {
                    return Ok(true);
                }
            }
            match page.last_evaluated_key {
                Some(k) if !k.is_empty() => start = Some(k),
                _ => break,
            }
        }
        Ok(false)
    }

    async fn message_session(
        &self,
        run: &str,
        report: &SessionReport,
    ) -> Result<SessionAck, LedgerError> {
        self.ledger()
            .report_session(run, &report.generation, &report.epoch, report.number)
            .await
    }

    async fn message_claim(
        &self,
        req: &ClaimRequest,
        cancel_queued: bool,
    ) -> Result<ClaimResponse, LedgerError> {
        self.ledger()
            .claim(
                &req.run_id,
                &req.generation,
                &req.epoch,
                req.message_id.as_deref(),
                req.limit.unwrap_or(1),
                cancel_queued,
            )
            .await
    }

    async fn message_seal(&self, req: &SealRequest) -> Result<SealResponse, LedgerError> {
        self.ledger()
            .seal(&req.run_id, &req.generation, &req.epoch, req.mode)
            .await
    }

    async fn message_outcome(&self, req: &OutcomeRequest) -> Result<OutcomeResponse, LedgerError> {
        self.ledger()
            .outcome(
                &req.run_id,
                &req.generation,
                &req.epoch,
                &req.message_id,
                req.attempt,
                &req.outcome,
            )
            .await
    }

    /// One consistent Query of the run's message items (`Ledger::delivered`); the role's `HarnessTable` statement already allows it.
    async fn message_history(&self, run: &str) -> Result<HistoryResponse, LedgerError> {
        self.ledger().delivered(run).await
    }
}

#[derive(Clone, Debug)]
pub struct StsMinter {
    pub client: aws_sdk_sts::Client,
    /// ARN of `harness-worker-session`.
    pub role_arn: String,
}

impl Minter for StsMinter {
    async fn mint(&self, plan: &MintPlan) -> Result<ProcessCredentials, MintError> {
        let mut req = self
            .client
            .assume_role()
            .role_arn(&self.role_arn)
            .role_session_name(&plan.role_session_name)
            .policy(&plan.session_policy)
            .duration_seconds(plan.duration_seconds);
        // Empty: the caller's session already carries a source identity, which STS keeps fixed
        // across role chaining (the operator path; the dispatcher and worker-api roles have none).
        if !plan.source_identity.is_empty() {
            req = req.source_identity(&plan.source_identity);
        }
        for (k, v) in &plan.tags {
            let tag = aws_sdk_sts::types::Tag::builder()
                .key(k)
                .value(v)
                .build()
                .map_err(|e| MintError(e.to_string()))?;
            req = req.tags(tag);
        }
        // The chain's messages name the STS code and message ("service error" alone does not); issue 1465: in the short form, the whole
        // text to the log.
        let out = req.send().await.map_err(|e| {
            println!(
                "{}",
                aws_error_text::error_line(&aws_error_text::whole_text(&e))
            );
            MintError(aws_error_text::sdk_error_text(&e))
        })?;
        let c = out
            .credentials
            .ok_or_else(|| MintError("AssumeRole returned no credentials".into()))?;
        Ok(ProcessCredentials {
            version: 1,
            access_key_id: c.access_key_id,
            secret_access_key: c.secret_access_key,
            session_token: c.session_token,
            expiration: c
                .expiration
                .fmt(aws_sdk_sts::primitives::DateTimeFormat::DateTime)
                .map_err(|e| MintError(e.to_string()))?,
        })
    }
}

/// KMS and Step Functions for dispatched turns. The dispatcher encrypts each task token with the
/// data key under the context `{run, agent, turn}`; a ciphertext bound to another turn does not
/// decrypt, so a worker session can only complete its own turn.
#[derive(Clone, Debug)]
pub struct SfnCallbacks {
    pub kms: aws_sdk_kms::Client,
    pub sfn: aws_sdk_sfn::Client,
}

/// Issue 1465: the words of an error a caller gets back, issue 1463's short form with no HTTP status (`aws_error_text::error_text`); the
/// whole text goes to the function's log as one `aws-error` line. An SDK error takes [`sdk_context_error`].
pub fn context_error<E: std::error::Error>(e: E) -> String {
    println!(
        "{}",
        aws_error_text::error_line(&aws_error_text::whole_text(&e))
    );
    aws_error_text::error_text(&e)
}

/// Issue 1465: [`context_error`] of an SDK error, with the HTTP status of a reply that names no modeled code
/// (`aws_error_text::sdk_error_text`).
pub fn sdk_context_error<E>(
    e: &aws_sdk_kms::error::SdkError<E, aws_sdk_kms::config::http::HttpResponse>,
) -> String
where
    E: std::error::Error + aws_sdk_kms::error::ProvideErrorMetadata + 'static,
{
    println!(
        "{}",
        aws_error_text::error_line(&aws_error_text::whole_text(e))
    );
    aws_error_text::sdk_error_text(e)
}

impl SfnCallbacks {
    async fn token(&self, ciphertext: &str, ctx: &TokenContext) -> Result<String, CallbackError> {
        use base64::Engine as _;
        let blob = base64::engine::general_purpose::STANDARD
            .decode(ciphertext)
            .map_err(|_| CallbackError::Closed("the task token ciphertext is not base64".into()))?;
        let out = self
            .kms
            .decrypt()
            .ciphertext_blob(aws_sdk_kms::primitives::Blob::new(blob))
            .encryption_context("run", &ctx.run_id)
            .encryption_context("agent", &ctx.agent_id)
            .encryption_context("turn", ctx.turn.to_string())
            .send()
            .await;
        match out {
            Ok(o) => {
                let plain = o.plaintext.map(|b| b.into_inner()).unwrap_or_default();
                String::from_utf8(plain)
                    .map_err(|_| CallbackError::Closed("the task token is not UTF-8".into()))
            }
            Err(e)
                if e.as_service_error().is_some_and(|se| {
                    se.is_invalid_ciphertext_exception() || se.is_incorrect_key_exception()
                }) =>
            {
                Err(CallbackError::Closed(sdk_context_error(&e)))
            }
            Err(e) => Err(CallbackError::Unavailable(sdk_context_error(&e))),
        }
    }
}

/// TaskTimedOut, TaskDoesNotExist and InvalidToken mean the state is gone.
fn closed_or_unavailable(code: Option<&str>, text: String) -> CallbackError {
    match code {
        Some("TaskTimedOut" | "TaskDoesNotExist" | "InvalidToken") => CallbackError::Closed(text),
        _ => CallbackError::Unavailable(text),
    }
}

impl Callbacks for SfnCallbacks {
    async fn turn_done(
        &self,
        ciphertext: &str,
        ctx: &TokenContext,
        output: &str,
    ) -> Result<(), CallbackError> {
        use aws_sdk_sfn::error::ProvideErrorMetadata as _;
        let token = self.token(ciphertext, ctx).await?;
        self.sfn
            .send_task_success()
            .task_token(token)
            .output(output)
            .send()
            .await
            .map(|_| ())
            .map_err(|e| {
                let code = e.code().map(str::to_string);
                closed_or_unavailable(code.as_deref(), sdk_context_error(&e))
            })
    }

    async fn turn_alive(&self, ciphertext: &str, ctx: &TokenContext) -> Result<(), CallbackError> {
        use aws_sdk_sfn::error::ProvideErrorMetadata as _;
        let token = self.token(ciphertext, ctx).await?;
        self.sfn
            .send_task_heartbeat()
            .task_token(token)
            .send()
            .await
            .map(|_| ())
            .map_err(|e| {
                let code = e.code().map(str::to_string);
                closed_or_unavailable(code.as_deref(), sdk_context_error(&e))
            })
    }
}
