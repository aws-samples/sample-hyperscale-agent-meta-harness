//! DynamoDB, S3 and Step Functions implementations of the handler traits. Items are the
//! harness-protocol serde types plus `PK`/`SK` from their key builders.

use crate::handler::{
    Blobs, CancelWrite, DeployLock, DeployedAs, Execution, ObjectError, ObjectInfo, ObjectPage,
    ObjectPrefix, PauseEnd, PresignedPut, ReadOrRefused, RunUsage, Store, StoreError, TagRead,
};
use crate::ids::rfc3339;
use aws_error_text::{Tries, asked_to_slow_down, client, is_throttle_code, is_throttled};
use aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError;
use aws_sdk_dynamodb::types::{
    AttributeValue, Delete, Get, KeysAndAttributes, Put, ReturnValue, TransactGetItem,
    TransactWriteItem, Update,
};
use aws_sdk_s3::config::{ProvideCredentials as _, SharedCredentialsProvider};
use aws_sdk_s3::presigning::PresigningConfig;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ham_core::run_index::{RunIndexItem, owner_pk, search_sk};
use ham_core::runsearch::{SK_CEILING, SearchItem, chat_ceiling, chat_floor};
use ham_core::runtag::dynamo::{Av, UpdateSpec};
use ham_core::transcript::TRANSCRIPT_FEATURE;
use harness_protocol::api::v1::{DownloadUrlResponse, PromptHelpResponse};
use harness_protocol::direct::DIRECT_AGENT_ID;
use harness_protocol::envelope::Envelope;
use harness_protocol::messages::{MessageView, MessagesPage, SendMessageRequest};
use harness_protocol::store::append::{
    Cancelled, Chunk, Offer, Reserve, ShardHead, event_item_bytes, plan_append,
};
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, EventItem, GoalItem, IdempotencyItem, Keyed,
    RepoAllowItem, RunItem, keys,
};
use harness_protocol::target::RepoTarget;
use message_ledger::dynamo::DynamoTable;
use message_ledger::{Admitted, CloseReason, Closed, Ledger, LedgerError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Runs per `GET /v1/runs` page.
pub const RUNS_PAGE: i32 = 100;
/// The most pages of one Query a read follows. A Query page is up to 1 MB, so this bounds the bytes and the time of a read whose items
/// do not decode or whose window is huge; a read that needs more fails (`Unavailable`) rather than answer a short list as if it were whole.
const MAX_QUERY_PAGES: usize = 20;
/// The most items of one TransactGetItems.
const TRANSACT_GETS: usize = 100;

fn out_of_pages(what: &str) -> StoreError {
    StoreError::Unavailable(format!(
        "the {what} read needs more than {MAX_QUERY_PAGES} pages"
    ))
}

type Item = HashMap<String, AttributeValue>;

/// Issue 1465: the `Unavailable` of an error a caller gets back: issue 1463's short form with no HTTP status (`aws_error_text::error_text`);
/// the whole text goes to the function's log as one `aws-error` line on standard output. An SDK error takes [`sdk_unavailable`].
pub fn unavailable<E: std::error::Error>(e: E) -> StoreError {
    log_whole(&e);
    StoreError::Unavailable(aws_error_text::error_text(&e))
}

/// Issue 1465: [`unavailable`] of an SDK error, with the HTTP status of a reply that names no modeled code
/// (`aws_error_text::sdk_error_text`).
pub fn sdk_unavailable<E>(
    e: &aws_sdk_dynamodb::error::SdkError<E, aws_sdk_dynamodb::config::http::HttpResponse>,
) -> StoreError
where
    E: std::error::Error + aws_sdk_dynamodb::error::ProvideErrorMetadata + 'static,
{
    log_whole(e);
    StoreError::Unavailable(aws_error_text::sdk_error_text(e))
}

/// Issue 1465: the short text of an SDK error a caller gets back in another variant (`NotSetUp`, `Refused`, an unread limit), with its one
/// `aws-error` line of the whole text on standard output.
pub(crate) fn sdk_words<E>(
    e: &aws_sdk_dynamodb::error::SdkError<E, aws_sdk_dynamodb::config::http::HttpResponse>,
) -> String
where
    E: std::error::Error + aws_sdk_dynamodb::error::ProvideErrorMetadata + 'static,
{
    log_whole(e);
    aws_error_text::sdk_error_text(e)
}

/// Issue 1465: the one log line of an AWS error, its whole text (`aws_error_text::whole_text`), on the function's log.
fn log_whole<E: std::error::Error>(e: E) {
    println!(
        "{}",
        aws_error_text::error_line(&aws_error_text::whole_text(e))
    );
}

/// What one ranged GET gave ([`S3Blobs::fetch_prefix`]).
enum Fetched {
    Object(ObjectPrefix),
    /// The store says that the key does not exist (`NoSuchKey`).
    Absent,
    /// The store refused the read in a way no retry changes; `why` is its reason (issue 1465: the short form), `whole` the whole text, which
    /// a caller that returns the refusal writes to the log ([`log_refusal`]).
    Refused {
        why: String,
        whole: String,
    },
}

/// Issue 1465: the one `aws-error` line of a refusal a caller gets back; a caller that drops the refusal writes none.
fn log_refusal(whole: &str) {
    println!("{}", aws_error_text::error_line(whole));
}

fn s(v: impl Into<String>) -> AttributeValue {
    AttributeValue::S(v.into())
}

/// What one page of the run index window left out. Counts only, so the log line holds no key, text or tag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageSkips {
    /// Items that did not decode at all (a wrong type in an attribute that is not a tag attribute). The row keeps its bare summary.
    pub items: usize,
    /// Tag attributes of a wrong type that the item was read without (or, for the removal list, read in part).
    pub tag_attributes: usize,
    /// The part of `tag_attributes` that was the removal list. A removal list that is lost shows its tags again, so it is counted apart.
    pub off_attributes: usize,
}

/// The one log line of a page that dropped anything: `{"event":"run-index-skip","count":<items>,"tagAttributes":<n>,"offAttributes":<n>}`.
/// `None` for a page that dropped nothing.
pub fn skip_line(skips: &PageSkips) -> Option<String> {
    if *skips == PageSkips::default() {
        return None;
    }
    Some(
        serde_json::json!({
            "event": "run-index-skip",
            "count": skips.items,
            "tagAttributes": skips.tag_attributes,
            "offAttributes": skips.off_attributes,
        })
        .to_string(),
    )
}

/// The tag attributes of a raw item that carry a value (not DynamoDB NULL), read before the item is decoded, and whether the removal list
/// is a list of text.
struct TagPresence {
    lists: [bool; 3],
    scalars: [bool; 5],
    off: Option<bool>,
}

fn tag_presence(raw: &Item) -> TagPresence {
    let has = |name: &str| {
        raw.get(name)
            .is_some_and(|v| !matches!(v, AttributeValue::Null(_)))
    };
    let off = raw
        .get("runTagsOff")
        .filter(|v| !matches!(v, AttributeValue::Null(_)))
        .map(|v| match v {
            AttributeValue::L(items) => items.iter().all(|i| matches!(i, AttributeValue::S(_))),
            AttributeValue::Ss(_) => true,
            _ => false,
        });
    TagPresence {
        lists: [has("runTags"), has("runTagsUser"), has("runTagsParent")],
        scalars: [
            has("runTagsAt"),
            has("runTagsModel"),
            has("runTagsVer"),
            has("runTagsInh"),
            has("runTagsRev"),
        ],
        off,
    }
}

/// The tag attributes that were present and yet are not in the decoded item as written: (all of them, the removal list among them).
fn tag_attribute_skips(presence: &TagPresence, item: &RunIndexItem) -> (usize, usize) {
    let lost = [
        (presence.lists[0], item.run_tags.is_none()),
        (presence.lists[1], item.run_tags_user.is_none()),
        (presence.lists[2], item.run_tags_parent.is_none()),
        (presence.scalars[0], item.run_tags_at.is_none()),
        (presence.scalars[1], item.run_tags_model.is_none()),
        (presence.scalars[2], item.run_tags_ver.is_none()),
        (presence.scalars[3], item.run_tags_inh.is_none()),
        (presence.scalars[4], item.run_tags_rev.is_none()),
    ];
    let mut attributes = lost.iter().filter(|(there, none)| *there && *none).count();
    // The removal list is counted when it is not a list of text: a list with a stray entry is read in part, a value that is not a list at all
    // is lost. Both are damage the operator should see, since a lost removal shows its tag again.
    let off = usize::from(
        presence
            .off
            .is_some_and(|text_list| !text_list || item.run_tags_off.is_none()),
    );
    attributes += off;
    (attributes, off)
}

/// Decodes one page of search items. An item that cannot be read as a whole is left out and counted; an item whose tag attributes were
/// of a wrong type is kept (the reader of `RunIndexItem` leaves those attributes out) and counted.
fn decode_run_index_page(raw: Vec<Item>) -> (Vec<RunIndexItem>, PageSkips) {
    let mut skips = PageSkips::default();
    let mut items = Vec::with_capacity(raw.len());
    for entry in raw {
        let presence = tag_presence(&entry);
        match serde_dynamo::from_item::<_, RunIndexItem>(entry) {
            Ok(item) => {
                let (attributes, off) = tag_attribute_skips(&presence, &item);
                skips.tag_attributes += attributes;
                skips.off_attributes += off;
                items.push(item);
            }
            Err(_) => skips.items += 1,
        }
    }
    (items, skips)
}

/// The attributes one tag edit reads of the search item: the ids that make its key and its creation, the repository that names the
/// derived project, the three lists, and the revision it compares against. Nothing else of the item is asked for.
const TAG_STATE_ATTRIBUTES: [&str; 7] = [
    "runId",
    "createdAt",
    "repository",
    "runTags",
    "runTagsUser",
    "runTagsOff",
    "runTagsRev",
];

/// A raw item of the tag-state read, decoded by the same reader as the run list's window ([`decode_run_index_page`]), plus which of the
/// attributes an edit replaces or compares against (`runTagsUser`, `runTagsOff`, `runTagsRev`) were there and could not be read as
/// written. The automatic list is not among them: an edit never replaces it. An item that cannot be read at all is reported as `item`.
fn decode_tag_read(raw: Item, run: &RunItem) -> TagRead {
    let presence = tag_presence(&raw);
    match serde_dynamo::from_item::<_, RunIndexItem>(raw) {
        Ok(item) => {
            let mut unreadable = Vec::new();
            if presence.lists[1] && item.run_tags_user.is_none() {
                unreadable.push("runTagsUser".to_string());
            }
            if presence
                .off
                .is_some_and(|text_list| !text_list || item.run_tags_off.is_none())
            {
                unreadable.push("runTagsOff".to_string());
            }
            if presence.scalars[4] && item.run_tags_rev.is_none() {
                unreadable.push("runTagsRev".to_string());
            }
            TagRead { item, unreadable }
        }
        Err(_) => TagRead {
            item: RunIndexItem {
                run_id: run.run_id.clone(),
                created_at: run.created_at.clone(),
                ..RunIndexItem::default()
            },
            unreadable: vec!["item".to_string()],
        },
    }
}

/// An attribute value of an `UpdateSpec` as the SDK sends it.
fn attribute_value(v: &Av) -> AttributeValue {
    match v {
        Av::S(text) => s(text),
        Av::N(n) => AttributeValue::N(n.to_string()),
        Av::L(items) => AttributeValue::L(items.iter().map(s).collect()),
        Av::Ss(items) => AttributeValue::Ss(items.clone()),
    }
}

fn item_of<T: Serialize + Keyed>(t: &T) -> Result<Item, StoreError> {
    let key = t.key();
    let mut item: Item =
        serde_dynamo::to_item(t).map_err(|e| StoreError::Unavailable(e.to_string()))?;
    item.insert("PK".into(), s(key.pk));
    item.insert("SK".into(), s(key.sk));
    Ok(item)
}

/// A transaction's answer: a failed condition (a concurrent writer, an existing event id) is
/// `Conflict`.
fn transaction_result<T>(
    res: Result<
        T,
        aws_sdk_dynamodb::error::SdkError<
            TransactWriteItemsError,
            aws_sdk_dynamodb::config::http::HttpResponse,
        >,
    >,
) -> Result<(), StoreError> {
    match res {
        Ok(_) => Ok(()),
        Err(e) => {
            let conditional = matches!(
                e.as_service_error(),
                Some(TransactWriteItemsError::TransactionCanceledException(t))
                    if t.cancellation_reasons().iter()
                        .any(|r| r.code() == Some("ConditionalCheckFailed"))
            );
            if conditional {
                Err(StoreError::Conflict)
            } else {
                Err(sdk_unavailable(&e))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct DynamoStore {
    pub client: aws_sdk_dynamodb::Client,
    pub table: String,
}

/// The opaque `nextToken`: the caller it was issued to and the GSI1 `LastEvaluatedKey`, whose
/// attributes are all strings.
#[derive(Serialize, Deserialize)]
struct PageToken {
    o: String,
    k: BTreeMap<String, String>,
}

fn encode_token(owner: &str, lek: &Item) -> Result<String, StoreError> {
    let mut k = BTreeMap::new();
    for (name, v) in lek {
        let AttributeValue::S(text) = v else {
            return Err(StoreError::Unavailable(format!(
                "LastEvaluatedKey attribute {name} is not a string"
            )));
        };
        k.insert(name.clone(), text.clone());
    }
    let json = serde_json::to_vec(&PageToken {
        o: owner.to_string(),
        k,
    })
    .map_err(|e| StoreError::Unavailable(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(json))
}

fn decode_token(owner: &str, token: &str) -> Result<Item, StoreError> {
    decode_page_token(owner, token, true)
}

/// The `LastEvaluatedKey` of a token issued to `caller`. `key_is_callers`: the key must name the caller as its owner too, as every key of
/// the caller's own list does; a key of the operator's scan of every owner (issue 1361) names the owner of the page's last row instead, so
/// only the caller it was issued to is checked there.
fn decode_page_token(caller: &str, token: &str, key_is_callers: bool) -> Result<Item, StoreError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| StoreError::BadCursor)?;
    let t: PageToken = serde_json::from_slice(&bytes).map_err(|_| StoreError::BadCursor)?;
    let key_owner = t.k.get("ownerPrincipalArn").map(String::as_str);
    if t.o != caller || key_owner.is_none() || (key_is_callers && key_owner != Some(caller)) {
        return Err(StoreError::BadCursor);
    }
    for required in ["PK", "SK", "createdAt"] {
        if !t.k.contains_key(required) {
            return Err(StoreError::BadCursor);
        }
    }
    Ok(t.k.into_iter().map(|(n, v)| (n, s(v))).collect())
}

impl DynamoStore {
    /// The message ledger of the run's messages over this table.
    fn ledger(&self) -> Ledger<DynamoTable> {
        Ledger::new(DynamoTable::new(self.client.clone(), self.table.clone()))
    }

    /// The window read of [`Store::run_index_between`]: the owner's search items from `oldest` to `newest`, following the pages. A page
    /// that dropped anything (see [`PageSkips`]) hands one [`skip_line`] to `log`; the trait method logs to stdout, a test passes its own
    /// sink. The items of the page that did decode always join, so one bad item never costs a row its title, model or name.
    pub async fn run_index_window(
        &self,
        owner: &str,
        oldest: &str,
        newest: &str,
        log: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Vec<RunIndexItem>, StoreError> {
        // A window is about a page of runs, so one page of the Query almost always holds it; a window that needs more is a failure.
        let mut items: Vec<RunIndexItem> = Vec::new();
        let mut start: Option<Item> = None;
        for page in 1..=MAX_QUERY_PAGES {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND SK BETWEEN :lo AND :hi")
                .expression_attribute_values(":pk", s(owner_pk(owner)))
                // `~` sorts above every character of a run id, so the upper bound takes every run created in the newest second.
                .expression_attribute_values(":lo", s(format!("SRCH#{oldest}")))
                .expression_attribute_values(":hi", s(format!("SRCH#{newest}#~")))
                // Issue 1548: eventually consistent, half the read units of the user's one partition; the page of runs beside it is too.
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| sdk_unavailable(&e))?;
            let (page_items, skips) = decode_run_index_page(out.items.unwrap_or_default());
            items.extend(page_items);
            if let Some(line) = skip_line(&skips) {
                log(&line);
            }
            match out.last_evaluated_key {
                Some(lek) if !lek.is_empty() => {
                    if page >= MAX_QUERY_PAGES {
                        return Err(out_of_pages("run index"));
                    }
                    start = Some(lek);
                }
                _ => break,
            }
        }
        Ok(items)
    }

    /// The read of [`Store::events_before`], [`Store::latest_events`] and, not `consistent`, [`Store::recent_events`].
    async fn newest_events(
        &self,
        run_id: &str,
        shard: u8,
        before: Option<&str>,
        limit: usize,
        consistent: bool,
    ) -> Result<Vec<Envelope>, StoreError> {
        // DynamoDB refuses a Limit of 0.
        if limit == 0 {
            return Ok(Vec::new());
        }
        // Newest first from DynamoDB. A Query stops at 1 MB with a LastEvaluatedKey however few items that is, so the read goes on for
        // what is still missing; a malformed item is skipped and counts as missing.
        let mut events: Vec<Envelope> = Vec::new();
        let mut start: Option<Item> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            // One more than wanted on the first page below a cursor: its own item comes first and is dropped; a later page starts below it.
            let want = limit - events.len() + usize::from(before.is_some() && pages == 1);
            let mut q = self
                .client
                .query()
                .table_name(&self.table)
                .expression_attribute_values(":pk", s(keys::event_pk(run_id, shard)))
                .scan_index_forward(false)
                .consistent_read(consistent)
                .limit(i32::try_from(want).unwrap_or(i32::MAX))
                .set_exclusive_start_key(start.take());
            // Issue 309: bounded at `SK >= "0"`, so the head and the pointers never count. A key condition holds one sort-key bound, so a
            // read before a cursor is `SK BETWEEN "0" AND :before` and drops the cursor's own item. No gap check on a tail read.
            q = match before {
                Some(b) => q
                    .key_condition_expression("PK = :pk AND SK BETWEEN :floor AND :before")
                    .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR))
                    .expression_attribute_values(":before", s(b)),
                None => q
                    .key_condition_expression("PK = :pk AND SK >= :floor")
                    .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR)),
            };
            let out = q.send().await.map_err(|e| sdk_unavailable(&e))?;
            events.extend(
                out.items
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|item| before.is_none() || sk_of(item).as_deref() != before)
                    .filter_map(|item| serde_dynamo::from_item::<_, EventItem>(item).ok())
                    .map(|e| e.envelope),
            );
            // Newest first: the cursor's own item was not on the page (a cursor with no item), so the page may hold one too many.
            events.truncate(limit);
            match out.last_evaluated_key {
                Some(lek) if !lek.is_empty() && events.len() < limit => {
                    if pages >= MAX_QUERY_PAGES {
                        return Err(out_of_pages("event"));
                    }
                    start = Some(lek);
                }
                _ => break,
            }
        }
        events.reverse();
        Ok(events)
    }

    async fn get<T: for<'de> Deserialize<'de>>(
        &self,
        pk: String,
        sk: String,
    ) -> Result<Option<T>, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(pk))
            .key("SK", s(sk))
            .consistent_read(true)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        match out.item {
            Some(item) => serde_dynamo::from_item(item)
                .map(Some)
                .map_err(|e| StoreError::Unavailable(e.to_string())),
            None => Ok(None),
        }
    }

    /// `ADD` or `DELETE` of one target in the allowlist listing's string set.
    fn index_update(&self, op: &str, target: &RepoTarget) -> Result<TransactWriteItem, StoreError> {
        Ok(TransactWriteItem::builder()
            .update(
                Update::builder()
                    .table_name(&self.table)
                    .key("PK", s(keys::REPO_ALLOW_INDEX_PK))
                    .key("SK", s(keys::META))
                    .update_expression(format!("{op} targets :t"))
                    .expression_attribute_values(":t", AttributeValue::Ss(vec![target.to_string()]))
                    .build()
                    .map_err(unavailable)?,
            )
            .build())
    }

    /// Every item of the run whose sort key starts with `prefix` (consistent, every page).
    async fn run_items<T: for<'de> Deserialize<'de>>(
        &self,
        run_id: &str,
        prefix: &str,
    ) -> Result<Vec<T>, StoreError> {
        let mut out = Vec::new();
        let mut start: Option<Item> = None;
        loop {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND begins_with(SK, :sk)")
                .expression_attribute_values(":pk", s(keys::run_pk(run_id)))
                .expression_attribute_values(":sk", s(prefix))
                .consistent_read(true)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| sdk_unavailable(&e))?;
            for item in page.items.unwrap_or_default() {
                out.push(
                    serde_dynamo::from_item::<_, T>(item)
                        .map_err(|e| StoreError::Unavailable(e.to_string()))?,
                );
            }
            match page.last_evaluated_key {
                Some(lek) if !lek.is_empty() => start = Some(lek),
                _ => break,
            }
        }
        Ok(out)
    }

    /// An update of the fields run control owns on the item at `key` (its `status` and `version`,
    /// plus `extra` as `(attribute, value)`) while the stored `version` is `version - 1`. Never a
    /// whole-item Put: run-session pins the runtime endpoint on the Run item, which a Put would
    /// erase.
    fn versioned_update(
        &self,
        pk: String,
        sk: &str,
        status: harness_protocol::goal::GoalStatus,
        version: u64,
        extra: Option<(&str, AttributeValue)>,
    ) -> Result<TransactWriteItem, StoreError> {
        self.versioned_update_with(pk, sk, status, version, extra, None)
    }

    /// [`Self::versioned_update`] that also sets `named` through an expression attribute name
    /// (`#<attribute> = :<attribute>`): the reaper's `aborted`.
    fn versioned_update_with(
        &self,
        pk: String,
        sk: &str,
        status: harness_protocol::goal::GoalStatus,
        version: u64,
        extra: Option<(&str, AttributeValue)>,
        named: Option<(&str, AttributeValue)>,
    ) -> Result<TransactWriteItem, StoreError> {
        let word = serde_json::to_value(status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let mut expr = "SET #status = :status, #v = :next".to_string();
        let mut update = Update::builder()
            .table_name(&self.table)
            .key("PK", s(pk))
            .key("SK", s(sk))
            .condition_expression("#v = :v")
            .expression_attribute_names("#v", "version")
            .expression_attribute_names("#status", "status")
            .expression_attribute_values(":status", s(word))
            .expression_attribute_values(":next", AttributeValue::N(version.to_string()))
            .expression_attribute_values(
                ":v",
                AttributeValue::N(version.saturating_sub(1).to_string()),
            );
        if let Some((name, value)) = extra {
            expr.push_str(&format!(", {name} = :{name}"));
            update = update.expression_attribute_values(format!(":{name}"), value);
        }
        if let Some((name, value)) = named {
            expr.push_str(&format!(", #{name} = :{name}"));
            update = update
                .expression_attribute_names(format!("#{name}"), name)
                .expression_attribute_values(format!(":{name}"), value);
        }
        let update = update
            .update_expression(expr)
            .build()
            .map_err(unavailable)?;
        Ok(TransactWriteItem::builder().update(update).build())
    }

    fn conditional_put(&self, item: Item) -> Result<TransactWriteItem, StoreError> {
        let put = Put::builder()
            .table_name(&self.table)
            .set_item(Some(item))
            .condition_expression("attribute_not_exists(PK)")
            .build()
            .map_err(unavailable)?;
        Ok(TransactWriteItem::builder().put(put).build())
    }
}

#[deny(clippy::missing_trait_methods)] // a default of the trait would hide a call this store does not make
impl Store for DynamoStore {
    async fn claim_idempotency(
        &self,
        claim: &IdempotencyItem,
    ) -> Result<IdempotencyItem, StoreError> {
        let res = self
            .client
            .put_item()
            .table_name(&self.table)
            .set_item(Some(item_of(claim)?))
            .condition_expression("attribute_not_exists(PK)")
            .send()
            .await;
        match res {
            Ok(_) => Ok(claim.clone()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                let key = claim.key();
                self.get(key.pk, key.sk).await?.ok_or_else(|| {
                    StoreError::Unavailable(
                        "the idempotency claim exists but reads as absent".into(),
                    )
                })
            }
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    async fn create_run(
        &self,
        run: &RunItem,
        goal: &GoalItem,
        created: &Envelope,
    ) -> Result<(), StoreError> {
        // Issue 309: `run.created` goes through shard 0's append point, the head update in the same transaction.
        let own = vec![
            self.conditional_put(item_of(run)?)?,
            self.conditional_put(item_of(goal)?)?,
        ];
        match self.append_harness(own, created).await? {
            Appended::Committed => Ok(()),
            Appended::Refused(reasons) => refused_result(&reasons),
        }
    }

    async fn get_run(&self, run_id: &str) -> Result<Option<RunItem>, StoreError> {
        self.get(keys::run_pk(run_id), keys::META.into()).await
    }

    async fn decisions_of(
        &self,
        run_id: &str,
    ) -> Result<Option<harness_protocol::decisions::DecisionsItem>, StoreError> {
        let sk = harness_protocol::decisions::decisions_sk(DIRECT_AGENT_ID);
        self.get(keys::run_pk(run_id), sk).await
    }

    async fn queue_for_update(&self, run_id: &str) -> Result<Option<String>, StoreError> {
        use aws_sdk_dynamodb::error::ProvideErrorMetadata as _;
        // One UpdateItem that sets the end of the queue and answers with what it was; DynamoDB applies two of them one after the
        // other, so two starts at the same moment get two different answers. A role without the grant is the stage's own setup.
        let out = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::UPDATE_QUEUE_PK))
            .key("SK", s(keys::META))
            .update_expression("SET tail = :me")
            .expression_attribute_values(":me", s(run_id))
            .return_values(ReturnValue::UpdatedOld)
            .send()
            .await;
        match out {
            Ok(out) => Ok(out
                .attributes()
                .and_then(|a| a.get("tail"))
                .and_then(|v| v.as_s().ok())
                .cloned()),
            Err(e) if e.code() == Some("AccessDeniedException") => {
                Err(StoreError::NotSetUp(sdk_words(&e)))
            }
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    async fn get_root_goal(&self, run_id: &str) -> Result<Option<GoalItem>, StoreError> {
        self.get(keys::run_pk(run_id), keys::goal_sk(None)).await
    }

    /// Issue 1245: one conditional `UpdateItem` of the Run item's `watchAcks`: `list_append` onto `if_not_exists(..., [])`, while the item's
    /// `watchSession` is the session, the list does not contain the id and holds fewer than [`MAX_WATCH_ACKS`] ids. It names one attribute,
    /// so it erases nothing another writer set and leaves `version` alone. A failed condition leads to a consistent read of the item, which
    /// says which part failed.
    async fn record_watch_ack(
        &self,
        run_id: &str,
        session: &str,
        transition_id: &str,
    ) -> Result<crate::watch_ack::AckWrite, StoreError> {
        use crate::watch_ack::AckWrite;
        use harness_protocol::session_watch::MAX_WATCH_ACKS;
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #acks = list_append(if_not_exists(#acks, :empty), :one)")
            .condition_expression(
                "#session = :session AND (attribute_not_exists(#acks) OR (NOT contains(#acks, :id) AND size(#acks) < :most))",
            )
            .expression_attribute_names("#acks", "watchAcks")
            .expression_attribute_names("#session", "watchSession")
            .expression_attribute_values(":empty", AttributeValue::L(vec![]))
            .expression_attribute_values(":one", AttributeValue::L(vec![s(transition_id)]))
            .expression_attribute_values(":session", s(session))
            .expression_attribute_values(":id", s(transition_id))
            .expression_attribute_values(":most", AttributeValue::N(MAX_WATCH_ACKS.to_string()))
            .return_values(ReturnValue::UpdatedNew)
            .send()
            .await;
        match res {
            Ok(out) => {
                let acks = out
                    .attributes()
                    .and_then(|a| a.get("watchAcks"))
                    .and_then(|v| v.as_l().ok())
                    .map(|l| l.iter().filter_map(|v| v.as_s().ok().cloned()).collect())
                    .unwrap_or_else(|| vec![transition_id.to_string()]);
                Ok(AckWrite::Recorded(acks))
            }
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Ok(match self.get_run(run_id).await? {
                    Some(run) if run.watch_session.as_deref() != Some(session) => {
                        AckWrite::NotWatched
                    }
                    Some(run) if run.watch_acks.iter().any(|a| a == transition_id) => {
                        AckWrite::Known(run.watch_acks)
                    }
                    Some(run) if run.watch_acks.len() >= MAX_WATCH_ACKS => AckWrite::Full,
                    // The condition failed and the item reads as if it should have passed: another writer raced it.
                    Some(_) => {
                        return Err(StoreError::Unavailable(format!(
                            "the acknowledgment of run {run_id} raced another write"
                        )));
                    }
                    None => AckWrite::NotWatched,
                })
            }
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    /// Issue 763: one transaction of two `Put`s: the history row `RISKDEC#<decidedAt>#<decisionId>` and the pointer `RISKID#<decisionId>`
    /// under `attribute_not_exists(PK)`. When the transaction is cancelled by a failed condition, the pointer is read again: it holds the
    /// decision that took the id first.
    async fn put_risk_decision(
        &self,
        run_id: &str,
        item: &harness_protocol::risk_decision::RiskDecisionItem,
    ) -> Result<crate::handler::RiskDecisionWrite, StoreError> {
        use crate::handler::RiskDecisionWrite;
        let history = item_of(item)?;
        let mut pointer = history.clone();
        let key = item.pointer_key();
        pointer.insert("PK".into(), s(key.pk));
        pointer.insert("SK".into(), s(key.sk));
        let row = Put::builder()
            .table_name(&self.table)
            .set_item(Some(history))
            .build()
            .map_err(unavailable)?;
        let sent = self
            .client
            .transact_write_items()
            .transact_items(TransactWriteItem::builder().put(row).build())
            .transact_items(self.conditional_put(pointer)?)
            .send()
            .await;
        match transaction_result(sent) {
            Ok(()) => return Ok(RiskDecisionWrite::Recorded),
            Err(StoreError::Conflict) => {}
            Err(e) => return Err(e),
        }
        match self.risk_decision_by_id(run_id, &item.decision_id).await? {
            Some(stored) => Ok(RiskDecisionWrite::Exists(Box::new(stored))),
            None => Err(StoreError::Unavailable(format!(
                "the risk decision {} of run {run_id} exists but reads as absent",
                item.decision_id
            ))),
        }
    }

    /// Issue 763: one consistent `GetItem` of the pointer `RISKID#<decisionId>`.
    async fn risk_decision_by_id(
        &self,
        run_id: &str,
        decision_id: &str,
    ) -> Result<Option<harness_protocol::risk_decision::RiskDecisionItem>, StoreError> {
        self.get(keys::run_pk(run_id), keys::risk_decision_id_sk(decision_id))
            .await
    }

    /// Issue 763: one Query page of `begins_with(SK, "RISKDEC#")` in the run's partition, newest first, a consistent read; a row that does not
    /// decode is left out.
    async fn risk_decisions(
        &self,
        run_id: &str,
        limit: Option<i32>,
    ) -> Result<(Vec<harness_protocol::risk_decision::RiskDecisionItem>, bool), StoreError> {
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .key_condition_expression("PK = :pk AND begins_with(SK, :sk)")
            .expression_attribute_values(":pk", s(keys::run_pk(run_id)))
            .expression_attribute_values(":sk", s(keys::RISK_DECISION_PREFIX))
            .scan_index_forward(false)
            .consistent_read(true)
            .set_limit(limit)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        let items = out
            .items
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| serde_dynamo::from_item(item).ok())
            .collect();
        let more = out.last_evaluated_key.is_some_and(|k| !k.is_empty());
        Ok((items, more))
    }

    async fn list_runs(
        &self,
        owner: &str,
        next: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        let start = next.map(|t| decode_token(owner, t)).transpose()?;
        let out = self
            .client
            .query()
            .table_name(&self.table)
            .index_name("GSI1")
            .key_condition_expression("ownerPrincipalArn = :o")
            .expression_attribute_values(":o", s(owner))
            .scan_index_forward(false)
            .limit(RUNS_PAGE)
            .set_exclusive_start_key(start)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        // A Run item that does not parse (an older shape) is skipped so it cannot hide the rest.
        let runs = out
            .items
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| serde_dynamo::from_item::<_, RunItem>(item).ok())
            .collect();
        let next = match out.last_evaluated_key {
            Some(lek) if !lek.is_empty() => Some(encode_token(owner, &lek)?),
            _ => None,
        };
        Ok((runs, next))
    }

    fn runs_after(&self, run: &RunItem) -> Option<String> {
        let owner = &run.owner_principal_arn;
        let key = [
            ("PK", keys::run_pk(&run.run_id)),
            ("SK", keys::META.into()),
            ("ownerPrincipalArn", owner.clone()),
            ("createdAt", run.created_at.clone()),
        ];
        encode_token(owner, &key.map(|(k, v)| (k.to_string(), s(v))).into()).ok()
    }

    /// Issue 1361: one Scan of index GSI1, at most [`RUNS_PAGE`] items. GSI1 is sparse on `ownerPrincipalArn`, which only Run items carry,
    /// so the page holds Run items of every owner and nothing else; the role may Scan that index and not the table.
    async fn scan_runs(
        &self,
        caller: &str,
        next: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        let start = next
            .map(|t| decode_page_token(caller, t, false))
            .transpose()?;
        let out = self
            .client
            .scan()
            .table_name(&self.table)
            .index_name("GSI1")
            .limit(RUNS_PAGE)
            .set_exclusive_start_key(start)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        // As in the owner's list: a Run item that does not parse (an older shape) is skipped so it cannot hide the rest.
        let runs = out
            .items
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| serde_dynamo::from_item::<_, RunItem>(item).ok())
            .collect();
        let next = match out.last_evaluated_key {
            Some(lek) if !lek.is_empty() => Some(encode_token(caller, &lek)?),
            _ => None,
        };
        Ok((runs, next))
    }

    async fn events(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        Ok(self.events_page(run_id, shard, after, limit).await?.events)
    }

    async fn events_page(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
        limit: usize,
    ) -> Result<crate::handler::EventsPage, StoreError> {
        // Issue 309: the reader moves forward only along consecutive store-assigned SEQ. `SK >= :after` (one more than the page, the
        // cursor's own item gives its SEQ and is dropped), or `SK >= "0"` from the start, so the head and the pointers never count.
        let pk = keys::event_pk(run_id, shard);
        let mut q = self
            .client
            .query()
            .table_name(&self.table)
            .expression_attribute_values(":pk", s(&pk))
            .consistent_read(true)
            .limit(i32::try_from(limit.saturating_add(1)).unwrap_or(i32::MAX));
        q = match after {
            Some(a) => q
                .key_condition_expression("PK = :pk AND SK >= :after")
                .expression_attribute_values(":after", s(a)),
            None => q
                .key_condition_expression("PK = :pk AND SK >= :floor")
                .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR)),
        };
        let out = q.send().await.map_err(|e| sdk_unavailable(&e))?;
        let mut items = out.items.unwrap_or_default();
        // Where the page starts: the next expected SEQ. The cursor's own item gives it; a cursor whose item holds no SEQ is looked up,
        // and only when the page holds an item with a SEQ to check.
        let own = match (after, items.first()) {
            (Some(a), Some(first)) if sk_of(first).as_deref() == Some(a) => Some(items.remove(0)),
            _ => None,
        };
        items.truncate(limit);
        let cursor_seq = own.as_ref().and_then(seq_of);
        let mut expected: Option<u64> = match (after, cursor_seq) {
            (None, _) => Some(1),
            (Some(_), Some(n)) => Some(n + 1),
            (Some(a), None) if items.iter().any(|i| seq_of(i).is_some()) => {
                self.next_seq_after_unsequenced(&pk, a).await?
            }
            (Some(_), None) => None,
        };
        let mut events = Vec::new();
        let mut next_after = after.map(str::to_string);
        let mut logs = Vec::new();
        // Issue 309: from a cursor whose item holds no SEQ, the first sequenced item of the page may re-base the run.
        let mut may_rebase = after.is_some() && cursor_seq.is_none();
        for item in items {
            if let Some(seq) = seq_of(&item) {
                match expected {
                    Some(want) if seq != want => {
                        let rebase = match (may_rebase, after, sk_of(&item)) {
                            (true, Some(a), Some(found)) => {
                                self.seq_gap_persists(&pk, a, &found, want, seq).await?
                            }
                            _ => false,
                        };
                        if !rebase {
                            logs.push(format!(r#"{{"event":"event-seq-gap","shard":{shard},"expected":{want},"found":{seq}}}"#));
                            break;
                        }
                        logs.push(format!(r#"{{"event":"event-seq-rebase","shard":{shard},"expected":{want},"found":{seq}}}"#));
                        expected = Some(seq + 1);
                    }
                    _ => expected = Some(seq + 1),
                }
                may_rebase = false;
            }
            next_after = sk_of(&item).or(next_after);
            // A malformed item is skipped so it cannot stall the cursor; with a SEQ it still counts in the run.
            if let Ok(e) = serde_dynamo::from_item::<_, EventItem>(item) {
                events.push(e.envelope);
            }
        }
        Ok(crate::handler::EventsPage {
            events,
            next_after,
            logs,
        })
    }

    async fn list_artifacts(&self, run_id: &str) -> Result<Vec<ArtifactItem>, StoreError> {
        let mut out = Vec::new();
        let mut start: Option<Item> = None;
        loop {
            let page = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND begins_with(SK, :art)")
                .expression_attribute_values(":pk", s(keys::run_pk(run_id)))
                .expression_attribute_values(":art", s(keys::artifact_sk("")))
                .consistent_read(true)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| sdk_unavailable(&e))?;
            for item in page.items.unwrap_or_default() {
                out.push(
                    serde_dynamo::from_item::<_, ArtifactItem>(item)
                        .map_err(|e| StoreError::Unavailable(e.to_string()))?,
                );
            }
            match page.last_evaluated_key {
                Some(lek) if !lek.is_empty() => start = Some(lek),
                _ => break,
            }
        }
        out.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
        Ok(out)
    }

    async fn run_usage(&self, run_id: &str) -> Result<RunUsage, StoreError> {
        // The Turn items are read once, as raw attributes: the items themselves and what the stored conversation summary
        // of each declares as the tokens of the prompts that answered, which `TurnItem` does not carry.
        let agents = self.run_items(run_id, &keys::agent_sk("")).await?;
        let raw: Vec<Value> = self.run_items(run_id, "TURN#").await?;
        let answered = crate::cost::answered_of_turns(&raw);
        let turns = raw
            .into_iter()
            .map(|turn| {
                serde_json::from_value::<harness_protocol::store::TurnItem>(turn)
                    .map_err(|e| StoreError::Unavailable(e.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RunUsage {
            agents,
            turns,
            answered,
        })
    }

    async fn list_agents(&self, run_id: &str) -> Result<Vec<AgentItem>, StoreError> {
        self.run_items(run_id, &keys::agent_sk("")).await
    }

    /// Issue 1548: the Turn items by their keys, 100 a call, and a turn that has not started is no item. TransactGetItems, because the role
    /// may `GetItem` on the whole table, which allows it, and `BatchGetItem` on two other partitions only.
    async fn turns_of(
        &self,
        runs: &[(String, u32)],
    ) -> Result<(Vec<harness_protocol::store::TurnItem>, Vec<String>), StoreError> {
        let mut gets = Vec::new();
        for (run_id, sessions) in runs {
            for n in 1..=*sessions {
                let get = Get::builder()
                    .table_name(&self.table)
                    .key("PK", s(keys::run_pk(run_id)))
                    .key("SK", s(keys::turn_sk(DIRECT_AGENT_ID, n)))
                    .build()
                    .map_err(unavailable)?;
                gets.push(TransactGetItem::builder().get(get).build());
            }
        }
        let (mut turns, mut unread) = (Vec::new(), Vec::new());
        for chunk in gets.chunks(TRANSACT_GETS) {
            let read = || {
                let call = self.client.transact_get_items();
                call.set_transact_items(Some(chunk.to_vec())).send()
            };
            let out = match read().await {
                // A heartbeat wrote one of the items at this moment, which ends the read of all of them: once more.
                Err(e)
                    if !is_throttled(&e)
                        && e.as_service_error()
                            .is_some_and(|se| se.is_transaction_canceled_exception()) =>
                {
                    read().await
                }
                out => out,
            };
            let items = out.map_err(|e| sdk_unavailable(&e))?.responses;
            // An item that does not parse is left out, as a page of runs leaves one out, with a line that names its run.
            for item in items.into_iter().flatten().filter_map(|r| r.item) {
                let pk = item.get("PK").and_then(|v| v.as_s().ok()).cloned();
                match serde_dynamo::from_item(item) {
                    Ok(turn) => turns.push(turn),
                    Err(_) => unread.push(format!(
                        "usage of {}: a Turn item does not parse and is left out",
                        pk.unwrap_or_default()
                    )),
                }
            }
        }
        Ok((turns, unread))
    }

    /// One transaction of an `Update` of the Run item (`SET cancelRequestedAt`, only while the status is `active` and the
    /// attribute is absent) and a `Put` of the event. The update names one attribute, so it erases nothing another writer set and
    /// leaves `version` alone. A cancelled transaction is read by its reasons: a conflict with another writer of the item is `Busy`;
    /// a failed condition leads to a consistent read of the item, which says whether a cancel is recorded already, whether the run is
    /// no longer active, or (active without the record: the read raced a writer) `Busy`.
    async fn record_cancel(
        &self,
        run_id: &str,
        at: &str,
        event: &Envelope,
    ) -> Result<CancelWrite, StoreError> {
        let update = Update::builder()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .update_expression("SET #cancel = :at")
            .condition_expression("#status = :active AND attribute_not_exists(#cancel)")
            .expression_attribute_names("#cancel", "cancelRequestedAt")
            .expression_attribute_names("#status", "status")
            .expression_attribute_values(":at", s(at))
            .expression_attribute_values(":active", s("active"))
            .build()
            .map_err(unavailable)?;
        // Issue 309: the event goes through shard 0's append point, the head update in the same transaction.
        let own = vec![TransactWriteItem::builder().update(update).build()];
        let reasons: Vec<String> = match self.append_harness(own, event).await? {
            Appended::Committed => return Ok(CancelWrite::Recorded),
            Appended::Refused(reasons) => reasons.into_iter().filter(|r| !r.is_empty()).collect(),
        };
        if reasons.iter().any(|c| c == "TransactionConflict") {
            return Ok(CancelWrite::Busy);
        }
        if !reasons.iter().any(|c| c == "ConditionalCheckFailed") {
            return Err(StoreError::Unavailable(format!(
                "the cancel of run {run_id} was not recorded: {}",
                cancelled_words(&reasons)
            )));
        }
        Ok(match self.get_run(run_id).await? {
            Some(run) if run.status != harness_protocol::goal::GoalStatus::Active => {
                CancelWrite::NotActive
            }
            Some(run) => match run.cancel_requested_at {
                Some(at) => CancelWrite::Already(at),
                None => CancelWrite::Busy,
            },
            None => CancelWrite::NotActive,
        })
    }

    async fn update_run(
        &self,
        run: &RunItem,
        goal: Option<&GoalItem>,
        event: Option<&Envelope>,
    ) -> Result<(), StoreError> {
        let budget = match &run.budget {
            Some(b) => Some((
                "budget",
                serde_dynamo::to_attribute_value(b)
                    .map_err(|e| StoreError::Unavailable(e.to_string()))?,
            )),
            None => None,
        };
        let mut tx = self
            .client
            .transact_write_items()
            .transact_items(self.versioned_update(
                keys::run_pk(&run.run_id),
                keys::META,
                run.status,
                run.version,
                budget,
            )?);
        if let Some(g) = goal {
            let tokens = g
                .token_budget
                .map(|t| ("tokenBudget", AttributeValue::N(t.to_string())));
            tx = tx.transact_items(self.versioned_update(
                keys::run_pk(&g.run_id),
                &keys::goal_sk(g.task_id.as_deref()),
                g.status,
                g.version,
                tokens,
            )?);
        }
        // Issue 309: the event goes through shard 0's append point, the head update in the same transaction; a failed version
        // condition commits neither the head nor the event.
        if let Some(e) = event {
            let own = tx.get_transact_items().clone().unwrap_or_default();
            return match self.append_harness(own, e).await? {
                Appended::Committed => Ok(()),
                Appended::Refused(reasons) => refused_result(&reasons),
            };
        }
        transaction_result(tx.send().await)
    }

    async fn get_artifact(
        &self,
        run_id: &str,
        artifact_id: &str,
    ) -> Result<Option<ArtifactItem>, StoreError> {
        self.get(keys::run_pk(run_id), keys::artifact_sk(artifact_id))
            .await
    }

    async fn repo_allow_list(&self) -> Result<Vec<RepoAllowItem>, StoreError> {
        let index = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(keys::REPO_ALLOW_INDEX_PK))
            .key("SK", s(keys::META))
            .consistent_read(true)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        let targets: Vec<RepoTarget> = match index.item.as_ref().and_then(|i| i.get("targets")) {
            Some(AttributeValue::Ss(v)) => v.iter().filter_map(|t| t.parse().ok()).collect(),
            _ => Vec::new(),
        };
        let mut out = Vec::new();
        for chunk in targets.chunks(100) {
            let mut keys_left: Vec<Item> = chunk
                .iter()
                .map(|t| {
                    HashMap::from([
                        ("PK".to_string(), s(keys::repo_allow_pk(t))),
                        ("SK".to_string(), s(keys::META)),
                    ])
                })
                .collect();
            // A throttled BatchGetItem leaves keys unprocessed; they are asked for again by the policy (issue 1525).
            let (began, mut tries) = (std::time::Instant::now(), 0);
            while !keys_left.is_empty() {
                if tries > 0 {
                    let pause = Tries::STANDARD.pause(tries, began.elapsed());
                    tokio::time::sleep(pause.ok_or_else(|| {
                        StoreError::Unavailable(format!(
                            "the allowlist was not read whole; {}",
                            asked_to_slow_down("DynamoDB")
                        ))
                    })?)
                    .await;
                }
                tries += 1;
                let ka = KeysAndAttributes::builder()
                    .set_keys(Some(std::mem::take(&mut keys_left)))
                    .consistent_read(true)
                    .build()
                    .map_err(unavailable)?;
                let page = self
                    .client
                    .batch_get_item()
                    .request_items(&self.table, ka)
                    .send()
                    .await
                    .map_err(|e| sdk_unavailable(&e))?;
                for item in page
                    .responses
                    .unwrap_or_default()
                    .remove(&self.table)
                    .unwrap_or_default()
                {
                    if let Ok(i) = serde_dynamo::from_item::<_, RepoAllowItem>(item) {
                        out.push(i);
                    }
                }
                keys_left = page
                    .unprocessed_keys
                    .unwrap_or_default()
                    .remove(&self.table)
                    .map(|k| k.keys)
                    .unwrap_or_default();
            }
        }
        out.sort_by_key(|a| a.target.to_string());
        Ok(out)
    }

    async fn repo_allow_get(
        &self,
        target: &RepoTarget,
    ) -> Result<Option<RepoAllowItem>, StoreError> {
        self.get(keys::repo_allow_pk(target), keys::META.into())
            .await
    }

    async fn repo_allow_put(&self, item: &RepoAllowItem) -> Result<(), StoreError> {
        self.client
            .transact_write_items()
            .transact_items(
                TransactWriteItem::builder()
                    .put(
                        Put::builder()
                            .table_name(&self.table)
                            .set_item(Some(item_of(item)?))
                            .build()
                            .map_err(unavailable)?,
                    )
                    .build(),
            )
            .transact_items(self.index_update("ADD", &item.target)?)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(())
    }

    async fn repo_allow_delete(&self, target: &RepoTarget) -> Result<(), StoreError> {
        self.client
            .transact_write_items()
            .transact_items(
                TransactWriteItem::builder()
                    .delete(
                        Delete::builder()
                            .table_name(&self.table)
                            .key("PK", s(keys::repo_allow_pk(target)))
                            .key("SK", s(keys::META))
                            .build()
                            .map_err(unavailable)?,
                    )
                    .build(),
            )
            .transact_items(self.index_update("DELETE", target)?)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(())
    }

    async fn put_control(&self, control: &ControlItem) -> Result<(), StoreError> {
        let res = self
            .client
            .put_item()
            .table_name(&self.table)
            .set_item(Some(item_of(control)?))
            .condition_expression("attribute_not_exists(PK)")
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
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    /// Issue 1375: the conditional put of the control joins the append of the event at shard 0's one append point.
    async fn put_answer(&self, control: &ControlItem, event: &Envelope) -> Result<(), StoreError> {
        let put = Put::builder()
            .table_name(&self.table)
            .set_item(Some(item_of(control)?))
            .condition_expression("attribute_not_exists(PK)")
            .build()
            .map_err(unavailable)?;
        let own = vec![TransactWriteItem::builder().put(put).build()];
        let mut wrote = self.append_harness(own.clone(), event).await?;
        // Another writer held one of the items at that moment: nothing was written, so it is tried once more, as a cancel is.
        if matches!(&wrote, Appended::Refused(r) if r.iter().any(|c| c == "TransactionConflict")) {
            wrote = self.append_harness(own, event).await?;
        }
        match wrote {
            Appended::Committed => Ok(()),
            Appended::Refused(reasons) => refused_result(&reasons),
        }
    }

    async fn replace_control(&self, control: &ControlItem) -> Result<(), StoreError> {
        self.client
            .put_item()
            .table_name(&self.table)
            .set_item(Some(item_of(control)?))
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(())
    }

    async fn retire_control(
        &self,
        run_id: &str,
        agent_id: &str,
        control_id: &str,
    ) -> Result<bool, StoreError> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::control_sk(agent_id, control_id)))
            .update_expression("SET deliveredAt = :at")
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(":at", s(crate::ids::now_rfc3339()))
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
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    async fn get_event(
        &self,
        run_id: &str,
        shard: u8,
        event_id: &str,
    ) -> Result<Option<Envelope>, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(keys::event_pk(run_id, shard)))
            .key("SK", s(event_id))
            .consistent_read(true)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        // An item that does not parse reads as absent, as the event cursor skips it.
        Ok(out
            .item
            .and_then(|i| serde_dynamo::from_item::<_, EventItem>(i).ok())
            .map(|e| e.envelope))
    }

    async fn get_control(
        &self,
        run_id: &str,
        agent_id: &str,
        control_id: &str,
    ) -> Result<Option<ControlItem>, StoreError> {
        self.get(keys::run_pk(run_id), keys::control_sk(agent_id, control_id))
            .await
    }

    async fn image_protocol_of(&self, run_id: &str) -> Result<Option<String>, StoreError> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::META))
            .consistent_read(true)
            .projection_expression("#image")
            .expression_attribute_names("#image", "imageProtocol")
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(out.item.and_then(|item| {
            item.get("imageProtocol")
                .and_then(|v| v.as_s().ok())
                .cloned()
        }))
    }

    async fn rearm_control(
        &self,
        run_id: &str,
        agent_id: &str,
        control_id: &str,
    ) -> Result<bool, StoreError> {
        let res = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(keys::run_pk(run_id)))
            .key("SK", s(keys::control_sk(agent_id, control_id)))
            .update_expression("REMOVE deliveredAt")
            .condition_expression("attribute_exists(deliveredAt)")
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
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    async fn latest_events(
        &self,
        run_id: &str,
        shard: u8,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        self.events_before(run_id, shard, None, limit).await
    }

    async fn recent_events(
        &self,
        run_id: &str,
        shard: u8,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        self.newest_events(run_id, shard, None, limit, false).await
    }

    async fn events_before(
        &self,
        run_id: &str,
        shard: u8,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        self.newest_events(run_id, shard, before, limit, true).await
    }

    async fn list_controls(
        &self,
        run_id: &str,
        agent_id: &str,
        oldest: &str,
        newest: &str,
        limit: usize,
    ) -> Result<(Vec<ControlItem>, bool), StoreError> {
        // One more than asked, to know whether there is more.
        let wanted = limit + 1;
        let mut controls: Vec<ControlItem> = Vec::new();
        let mut start: Option<Item> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND SK BETWEEN :lo AND :hi")
                .expression_attribute_values(":pk", s(keys::run_pk(run_id)))
                .expression_attribute_values(":lo", s(keys::control_sk(agent_id, oldest)))
                .expression_attribute_values(":hi", s(keys::control_sk(agent_id, newest)))
                .consistent_read(true)
                .limit(i32::try_from(wanted - controls.len()).unwrap_or(i32::MAX))
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| sdk_unavailable(&e))?;
            // A control of a kind this build cannot read is skipped, as a malformed event is.
            controls.extend(
                out.items
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| serde_dynamo::from_item::<_, ControlItem>(item).ok()),
            );
            match out.last_evaluated_key {
                Some(lek) if !lek.is_empty() && controls.len() < wanted => {
                    if pages >= MAX_QUERY_PAGES {
                        return Err(out_of_pages("control"));
                    }
                    start = Some(lek);
                }
                _ => break,
            }
        }
        let more = controls.len() > limit;
        controls.truncate(limit);
        Ok((controls, more))
    }

    async fn run_index_between(
        &self,
        owner: &str,
        oldest: &str,
        newest: &str,
    ) -> Result<Vec<RunIndexItem>, StoreError> {
        // The Lambda's log is stdout, as `main` writes its access lines.
        self.run_index_window(owner, oldest, newest, &mut |line: &str| println!("{line}"))
            .await
    }

    async fn run_index_item(
        &self,
        owner: &str,
        created_at: &str,
        run_id: &str,
    ) -> Result<Option<RunIndexItem>, StoreError> {
        self.get(owner_pk(owner), search_sk(created_at, run_id))
            .await
    }

    async fn put_run_index(&self, owner: &str, item: &RunIndexItem) -> Result<bool, StoreError> {
        // Every start field is set only where it is not set yet. The outcome and the end time are not here at all: they are the end of the
        // run's, and a retry of the start or the backfill must not undo them. The key carries no `ownerPrincipalArn` (GSI1 is sparse on it).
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
            .expression_attribute_values(":la", s(&item.last_activity))
            .return_values(ReturnValue::AllOld);
        if let Some(m) = &item.model {
            sets.push("model = if_not_exists(model, :m)");
            update = update.expression_attribute_values(":m", s(m));
        }
        // Issue 757: the run's ticket, a map of text set once like every start field; a start without one names no attribute.
        if let Some(x) = &item.external_ref {
            sets.push("externalRef = if_not_exists(externalRef, :x)");
            let ticket = serde_dynamo::to_attribute_value(x)
                .map_err(|e| StoreError::Unavailable(e.to_string()))?;
            update = update.expression_attribute_values(":x", ticket);
        }
        let out = update
            .update_expression(format!("SET {}", sets.join(", ")))
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(out
            .attributes
            .is_none_or(|old| !old.contains_key("promptHead")))
    }

    async fn get_run_tag_state(
        &self,
        owner: &str,
        run: &RunItem,
    ) -> Result<Option<TagRead>, StoreError> {
        // One consistent GetItem: the revision it returns is the base of the compare-and-set that follows.
        let mut get = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(owner)))
            .key("SK", s(search_sk(&run.created_at, &run.run_id)))
            .consistent_read(true)
            .projection_expression(
                TAG_STATE_ATTRIBUTES
                    .iter()
                    .map(|a| format!("#{a}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        for a in TAG_STATE_ATTRIBUTES {
            get = get.expression_attribute_names(format!("#{a}"), a);
        }
        let out = get.send().await.map_err(|e| sdk_unavailable(&e))?;
        Ok(out.item.map(|raw| decode_tag_read(raw, run)))
    }

    async fn put_run_tags(
        &self,
        owner: &str,
        run: &RunItem,
        spec: &UpdateSpec,
    ) -> Result<(), StoreError> {
        // The spec is sent as the library built it. The key is the caller's partition and the run's own creation time, the same sort key the
        // start writes, so an edit before the start's write makes the item the start then completes.
        let mut update = self
            .client
            .update_item()
            .table_name(&self.table)
            .key("PK", s(owner_pk(owner)))
            .key("SK", s(search_sk(&run.created_at, &run.run_id)))
            .update_expression(&spec.expression);
        if let Some(condition) = &spec.condition {
            update = update.condition_expression(condition);
        }
        for (alias, name) in &spec.names {
            update = update.expression_attribute_names(alias, name);
        }
        for (alias, value) in &spec.values {
            update = update.expression_attribute_values(alias, attribute_value(value));
        }
        match update.send().await {
            Ok(_) => Ok(()),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_conditional_check_failed_exception()) =>
            {
                Err(StoreError::Conflict)
            }
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    async fn list_tag_synonyms(
        &self,
        owner: &str,
        next: Option<&str>,
    ) -> Result<crate::tag_synonyms::SynonymPage, StoreError> {
        // Issue 569: the spec of the route as the library built it. The partition is the caller's, and a token moves the start only inside
        // it: it must have been issued to this caller and name a `TSYN#` key (`decode_token`). No `Limit`: DynamoDB's own 1 MB page.
        let pk = owner_pk(owner);
        let spec = ham_core::runtag::dynamo::synonyms_query(&pk);
        let mut query = self
            .client
            .query()
            .table_name(&self.table)
            .key_condition_expression(&spec.key_condition)
            .consistent_read(spec.consistent_read)
            .scan_index_forward(spec.scan_index_forward);
        for (alias, name) in &spec.names {
            query = query.expression_attribute_names(alias, name);
        }
        for (alias, value) in &spec.values {
            query = query.expression_attribute_values(alias, attribute_value(value));
        }
        if let Some(projection) = &spec.projection {
            query = query.projection_expression(projection);
        }
        if let Some(select) = &spec.select {
            query = query.select(aws_sdk_dynamodb::types::Select::from(select.as_str()));
        }
        if let Some(token) = next {
            let (_, sk) = crate::tag_synonyms::decode_token(owner, token)?;
            query = query
                .exclusive_start_key("PK", s(&pk))
                .exclusive_start_key("SK", s(sk));
        }
        let page = query.send().await.map_err(unavailable)?;
        let mut entries = Vec::new();
        for item in page.items.unwrap_or_default() {
            let tag = item
                .get(ham_core::runtag::dynamo::SYN_TAG)
                .and_then(|v| v.as_s().ok());
            let list = match item.get(ham_core::runtag::dynamo::SYN_LIST) {
                Some(AttributeValue::L(items)) => items
                    .iter()
                    .map(|i| i.as_s().ok().cloned())
                    .collect::<Option<Vec<String>>>(),
                _ => None,
            };
            // An item that cannot be read as a tag and a list of text is left out of the page.
            if let (Some(tag), Some(list)) = (tag, list) {
                entries.push((tag.clone(), list));
            }
        }
        let next_token = page
            .last_evaluated_key
            .filter(|k| !k.is_empty())
            .and_then(|k| k.get("SK").and_then(|v| v.as_s().ok()).cloned())
            .map(|sk| crate::tag_synonyms::encode_token(owner, &sk));
        Ok(crate::tag_synonyms::SynonymPage {
            entries,
            next_token,
        })
    }

    async fn message_admit(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
    ) -> Result<Admitted, LedgerError> {
        self.ledger().admit(run_id, principal, req).await
    }

    async fn message_admit_staged(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
        staged: Option<harness_protocol::messages::StagedMessageBranch>,
    ) -> Result<Admitted, LedgerError> {
        self.ledger()
            .admit_staged(run_id, principal, req, staged)
            .await
    }

    async fn message_staged_branch(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<harness_protocol::messages::StagedMessageBranch>, LedgerError> {
        Ok(self
            .ledger()
            .message_item(run_id, message_id)
            .await?
            .and_then(|m| m.fetch_branch))
    }

    async fn message_admit_with_stage(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
        stage: harness_protocol::messages::MessageFetchStage,
    ) -> Result<Admitted, LedgerError> {
        self.ledger()
            .admit_with_stage(run_id, principal, req, None, Some(stage))
            .await
    }

    async fn message_stage(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<harness_protocol::messages::MessageFetchStage>, LedgerError> {
        Ok(self
            .ledger()
            .message_item(run_id, message_id)
            .await?
            .and_then(|m| m.fetch_stage))
    }

    async fn message_fail_stage(
        &self,
        run_id: &str,
        message_id: &str,
        reason: &str,
    ) -> Result<bool, LedgerError> {
        self.ledger().fail_stage(run_id, message_id, reason).await
    }

    async fn message_get(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<MessageView>, LedgerError> {
        self.ledger().get_message(run_id, message_id).await
    }

    async fn message_list(&self, run_id: &str) -> Result<MessagesPage, LedgerError> {
        self.ledger().list(run_id).await
    }

    async fn message_withdraw(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<MessageView, LedgerError> {
        self.ledger().withdraw(run_id, message_id).await
    }

    async fn message_close(
        &self,
        run_id: &str,
        reason: CloseReason,
    ) -> Result<Closed, LedgerError> {
        self.ledger().close(run_id, reason).await
    }

    async fn message_closed_at(&self, run_id: &str) -> Result<Option<String>, LedgerError> {
        self.ledger().closed_at(run_id).await
    }

    /// Reads the Agent item's `features` and the `transcript` summaries of the direct agent's Turn items as raw attributes, so an image
    /// that predates them reads as one that writes no transcript. Both reads are consistent. Every Turn item of the agent
    /// is read with one Query (a later session stores its summary on its own Turn item), and
    /// [`crate::transcript::facts_of_turns`] makes the facts from them.
    async fn transcript_facts(
        &self,
        run_id: &str,
    ) -> Result<crate::transcript::TranscriptFacts, StoreError> {
        use crate::transcript::TranscriptFacts;
        let agent: Option<Value> = self
            .get(keys::run_pk(run_id), keys::agent_sk(DIRECT_AGENT_ID))
            .await?;
        let supported = agent
            .as_ref()
            .and_then(|a| a.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|f| f.iter().any(|w| w.as_str() == Some(TRANSCRIPT_FEATURE)));
        if !supported {
            return Ok(TranscriptFacts::default());
        }
        let turns: Vec<Value> = self
            .run_items(run_id, &format!("TURN#{DIRECT_AGENT_ID}#"))
            .await?;
        Ok(crate::transcript::facts_of_turns(&turns))
    }

    /// The run index's items of one page of the owner's runs (one Query, newest first, eventually consistent; small items), each joined
    /// to its chat body (the Queries of the chat items over the window the page spans, a page of them about every 30 runs). Items the
    /// search cannot read are left out and still counted as examined.
    ///
    /// The bodies are items of their own because the run list reads the run index's items whole: a 32 KiB body in each would make a page
    /// of 100 runs read up to 3.2 MB.
    async fn search_items(
        &self,
        owner_pk: &str,
        sk_floor: &str,
        sk_after: Option<&str>,
        limit: usize,
    ) -> Result<crate::search::SearchPage, StoreError> {
        let mut q = self
            .client
            .query()
            .table_name(&self.table)
            .key_condition_expression("PK = :pk AND SK BETWEEN :lo AND :hi")
            .expression_attribute_values(":pk", s(owner_pk))
            .expression_attribute_values(":lo", s(sk_floor))
            .expression_attribute_values(":hi", s(SK_CEILING))
            .scan_index_forward(false)
            .limit(i32::try_from(limit.clamp(1, 1000)).unwrap_or(100));
        if let Some(after) = sk_after {
            q = q.set_exclusive_start_key(Some(HashMap::from([
                ("PK".to_string(), s(owner_pk)),
                ("SK".to_string(), s(after)),
            ])));
        }
        let out = q.send().await.map_err(|e| sdk_unavailable(&e))?;
        let raw = out.items();
        // An item that cannot be decoded still counts as examined, and its sort key is where a search that goes on goes on after.
        let mut items: Vec<SearchItem> = raw
            .iter()
            .filter_map(|i| serde_dynamo::from_item::<_, SearchItem>(i.clone()).ok())
            .collect();
        let last_sk = raw.last().and_then(|i| match i.get("SK") {
            Some(AttributeValue::S(sk)) => Some(sk.clone()),
            _ => None,
        });
        let next_sk = out.last_evaluated_key().and_then(|k| match k.get("SK") {
            Some(AttributeValue::S(sk)) => Some(sk.clone()),
            _ => None,
        });
        let examined = u32::try_from(raw.len()).unwrap_or(u32::MAX);
        // The bodies of the window the readable items span.
        let oldest = items.iter().map(|i| i.created_at.as_str()).min();
        let newest = items.iter().map(|i| i.created_at.as_str()).max();
        if let (Some(oldest), Some(newest)) = (oldest, newest) {
            let bodies = self
                .chat_bodies(owner_pk, &chat_floor(oldest), &chat_ceiling(newest))
                .await?;
            for item in &mut items {
                if let Some(chat) = bodies.get(&item.run_id) {
                    item.body.clone_from(&chat.body);
                    item.segs.clone_from(&chat.segs);
                    item.coverage = chat.coverage;
                    item.body_through = chat.body_through;
                    item.indexed_at.clone_from(&chat.indexed_at);
                }
            }
        }
        Ok(crate::search::SearchPage {
            items,
            examined,
            last_sk,
            next_sk,
        })
    }
}

/// The most pages of chat bodies one search read follows. A page holds about 30 bodies of 32 KiB, so a read of the 100 runs it asks the
/// run index for ends in four; a read that needs more than this is a fault.
pub const SEARCH_BODY_MAX_PAGES: usize = 12;

impl DynamoStore {
    /// The chat items of the owner's runs created between the two keys, by run id (eventually consistent, no filter, no index).
    async fn chat_bodies(
        &self,
        owner_pk: &str,
        lo: &str,
        hi: &str,
    ) -> Result<HashMap<String, SearchItem>, StoreError> {
        let mut bodies: HashMap<String, SearchItem> = HashMap::new();
        let mut start: Option<Item> = None;
        for page in 1..=SEARCH_BODY_MAX_PAGES {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .key_condition_expression("PK = :pk AND SK BETWEEN :lo AND :hi")
                .expression_attribute_values(":pk", s(owner_pk))
                .expression_attribute_values(":lo", s(lo))
                .expression_attribute_values(":hi", s(hi))
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(|e| sdk_unavailable(&e))?;
            for item in out.items() {
                if let Ok(chat) = serde_dynamo::from_item::<_, SearchItem>(item.clone())
                    && !chat.run_id.is_empty()
                {
                    bodies.insert(chat.run_id.clone(), chat);
                }
            }
            match out.last_evaluated_key() {
                Some(lek) if !lek.is_empty() => {
                    if page >= SEARCH_BODY_MAX_PAGES {
                        return Err(StoreError::Unavailable(format!(
                            "the chat bodies read needs more than {SEARCH_BODY_MAX_PAGES} pages"
                        )));
                    }
                    start = Some(lek.clone());
                }
                _ => break,
            }
        }
        Ok(bodies)
    }
}

#[derive(Clone, Debug)]
pub struct S3Blobs {
    pub client: aws_sdk_s3::Client,
    pub bucket: String,
    /// The client's credentials provider, read for the expiry of the credentials a URL is signed
    /// with (the S3 client does not expose it).
    pub credentials: Option<SharedCredentialsProvider>,
    /// Issue 54: the provider that signs a key [`crate::signer::signer_covers`] (the deliverables and the evidence of a run), the role
    /// `DownloadSigner` of `DOWNLOAD_SIGNER_ROLE_ARN`. `None` signs every key with [`Self::credentials`], as before.
    pub signer: Option<SharedCredentialsProvider>,
}

impl S3Blobs {
    /// One ranged GET of the first `max_bytes` of `key`, with the failure classified where the answer of the store is still at hand:
    /// `Err` only for a failure that may pass on a retry ([`aws_error_text::may_pass`]). With `version_id` the read is of that one version
    /// of the object, for a copy that a newer copy replaced at its key.
    async fn fetch_prefix(
        &self,
        key: &str,
        version_id: Option<&str>,
        max_bytes: u64,
    ) -> Result<Fetched, StoreError> {
        let res = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .set_version_id(version_id.map(str::to_string))
            .range(format!("bytes=0-{}", max_bytes.saturating_sub(1)))
            .send()
            .await;
        let out = match res {
            Ok(o) => o,
            Err(e) => {
                // A missing key is no object; a ranged GET of an empty object is S3's 416 `InvalidRange`: an object of 0 bytes.
                let code = e
                    .as_service_error()
                    .and_then(aws_sdk_s3::error::ProvideErrorMetadata::code);
                return match code {
                    Some("NoSuchKey") => Ok(Fetched::Absent),
                    Some("InvalidRange") => Ok(Fetched::Object(ObjectPrefix {
                        bytes: Vec::new(),
                        size: 0,
                        etag: None,
                        version_id: None,
                        last_modified: None,
                    })),
                    _ if aws_error_text::may_pass(&e) => Err(sdk_unavailable(&e)),
                    _ => Ok(Fetched::Refused {
                        why: aws_error_text::sdk_error_text(&e),
                        whole: aws_error_text::whole_text(&e),
                    }),
                };
            }
        };
        let etag = out.e_tag().map(str::to_string);
        let version_id = out.version_id().map(str::to_string);
        let last_modified = out
            .last_modified()
            .map(|t| rfc3339(u64::try_from(t.secs()).unwrap_or(0)));
        // `Content-Range: bytes 0-15/123456` carries the whole size; a store that ignored the range sends the whole object.
        let total = out
            .content_range()
            .and_then(|r| r.rsplit('/').next())
            .and_then(|n| n.parse::<u64>().ok());
        let content_length = out.content_length();
        // A store that ignored the range would send the whole object: only the first `max_bytes` are read, and the rest is dropped unread.
        let cap = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        let mut body = out.body;
        let mut bytes: Vec<u8> = Vec::new();
        while bytes.len() < cap {
            match body.try_next().await.map_err(unavailable)? {
                Some(chunk) => bytes.extend_from_slice(&chunk),
                None => break,
            }
        }
        bytes.truncate(cap);
        let size = total
            .or_else(|| content_length.and_then(|n| u64::try_from(n).ok()))
            .unwrap_or(bytes.len() as u64);
        Ok(Fetched::Object(ObjectPrefix {
            bytes,
            size,
            etag,
            version_id,
            last_modified,
        }))
    }
}

#[deny(clippy::missing_trait_methods)] // a default of the trait would hide a call this store does not make
impl Blobs for S3Blobs {
    async fn put(&self, key: &str, body: &[u8]) -> Result<String, StoreError> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type("application/json")
            .body(body.to_vec().into())
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(format!("s3://{}/{key}", self.bucket))
    }

    async fn put_absent(
        &self,
        key: &str,
        body: &[u8],
        content_type: &str,
    ) -> Result<bool, StoreError> {
        use aws_sdk_s3::error::ProvideErrorMetadata as _;
        match self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .if_none_match("*")
            .body(body.to_vec().into())
            .send()
            .await
        {
            Ok(_) => Ok(true),
            // An object is at the key: S3 refuses the write and keeps it. A conflict with another write in flight is unavailable (a retry
            // settles it).
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.code() == Some("PreconditionFailed")) =>
            {
                Ok(false)
            }
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    fn bucket(&self) -> &str {
        &self.bucket
    }

    async fn exists(&self, key: &str) -> Result<bool, StoreError> {
        // One listing whose prefix is the key and which asks for one entry: keys sort after their own prefix, so the key itself, when it
        // exists, is the first entry; a longer key that merely starts with it is not the key.
        let out = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(key)
            .max_keys(1)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(out.contents().iter().any(|o| o.key() == Some(key)))
    }

    async fn read_prefix(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<Option<ObjectPrefix>, StoreError> {
        // Every caller of this read treats a refusal as an outage, as: the store's reason is the error.
        match self.fetch_prefix(key, None, max_bytes).await? {
            Fetched::Object(object) => Ok(Some(object)),
            Fetched::Absent => Ok(None),
            Fetched::Refused { why, whole } => {
                log_refusal(&whole);
                Err(StoreError::Unavailable(why))
            }
        }
    }

    /// A named version the store does not give is no object: it is gone (`NoSuchVersion`; the bucket removes a replaced
    /// version after its rule), its id is none of this bucket's, it is a delete marker, or its read is refused. Each is an answer no
    /// retry changes, and the caller has one sentence for all of them. A failure that may pass on a retry is the error.
    async fn read_prefix_version(
        &self,
        key: &str,
        version_id: &str,
        max_bytes: u64,
    ) -> Result<Option<ObjectPrefix>, StoreError> {
        match self.fetch_prefix(key, Some(version_id), max_bytes).await? {
            Fetched::Object(object) => Ok(Some(object)),
            Fetched::Absent | Fetched::Refused { .. } => Ok(None),
        }
    }

    async fn read_or_refused(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<ReadOrRefused, StoreError> {
        Ok(match self.fetch_prefix(key, None, max_bytes).await? {
            Fetched::Object(object) => ReadOrRefused::Object(object),
            Fetched::Absent => {
                ReadOrRefused::Refused("the store has no such key (NoSuchKey)".to_string())
            }
            Fetched::Refused { why, whole } => {
                log_refusal(&whole);
                ReadOrRefused::Refused(why)
            }
        })
    }

    /// Signed now for `ttl`. A URL signed with session credentials stops working when they
    /// expire, so the reported expiry is the sooner of the two; a provider that reports no expiry
    /// (the Lambda environment variables) leaves `ttl`.
    async fn presign_get(
        &self,
        key: &str,
        ttl: Duration,
    ) -> Result<DownloadUrlResponse, StoreError> {
        self.presign_get_version(key, None, ttl).await
    }

    async fn presign_get_version(
        &self,
        key: &str,
        version_id: Option<&str>,
        ttl: Duration,
    ) -> Result<DownloadUrlResponse, StoreError> {
        let now = SystemTime::now();
        let config = PresigningConfig::builder()
            .start_time(now)
            .expires_in(ttl)
            .build()
            .map_err(unavailable)?;
        // Issue 54: a deliverable or the evidence is signed with the signer role's credentials, read once here and given to the
        // request as they are, so the URL and the expiry this answer names come from the same credentials. Protocol 1.90.0 (issue 1393):
        // a role that gives none (IAM propagation just after the first deploy made it, an STS throttle or outage) leaves the link to the
        // function's own credentials, which still hold `PresignArtifacts`, as before the role existed: the answer names no credential
        // expiry, and the failure is one log line.
        let signer = self
            .signer
            .as_ref()
            .filter(|_| crate::signer::signer_covers(key));
        let signing = match signer {
            Some(p) => match p.provide_credentials().await {
                Ok(creds) => Some(creds),
                Err(e) => {
                    println!("{}", signer_failure_line(key, &e.to_string()));
                    None
                }
            },
            None => None,
        };
        let mut request = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .set_version_id(version_id.map(str::to_string))
            .customize();
        if let Some(creds) = &signing {
            request = request.config_override(
                aws_sdk_s3::config::Builder::default().credentials_provider(creds.clone()),
            );
        }
        let signed = request
            .presigned(config)
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        let lapse = match &signing {
            Some(creds) => creds.expiry(),
            None => match &self.credentials {
                Some(provider) => provider
                    .provide_credentials()
                    .await
                    .ok()
                    .and_then(|c| c.expiry()),
                None => None,
            },
        };
        // A link the signer role should have signed and the function's own credentials signed instead names no credential expiry; the
        // expiry of those credentials still cuts the link's own.
        let fell_back = signer.is_some() && signing.is_none();
        let expires = lapse.map_or(now + ttl, |l| (now + ttl).min(l));
        // Whole seconds, rounded down, so the reported expiry is never late.
        let secs = |t: SystemTime| {
            t.duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        };
        Ok(DownloadUrlResponse {
            url: signed.uri().to_string(),
            expires_at: rfc3339(secs(expires)),
            credential_expires_at: lapse.filter(|_| !fell_back).map(|l| rfc3339(secs(l))),
        })
    }

    /// Issue 1146: a PUT of one key, presigned as [`Blobs::presign_put`] says. The expiry is computed as for a presigned GET.
    async fn presign_put(
        &self,
        key: &str,
        size: u64,
        sha256_b64: &str,
        tagging: Option<&str>,
        ttl: Duration,
    ) -> Result<PresignedPut, StoreError> {
        let length = i64::try_from(size)
            .map_err(|_| StoreError::Unavailable(format!("a PUT of {size} bytes")))?;
        let now = SystemTime::now();
        let config = PresigningConfig::builder()
            .start_time(now)
            .expires_in(ttl)
            .build()
            .map_err(unavailable)?;
        let signed = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_length(length)
            .checksum_sha256(sha256_b64)
            .if_none_match("*")
            .set_tagging(tagging.map(str::to_string))
            .presigned(config)
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        let mut expires = now + ttl;
        if let Some(provider) = &self.credentials
            && let Ok(creds) = provider.provide_credentials().await
            && let Some(lapse) = creds.expiry()
        {
            expires = expires.min(lapse);
        }
        let secs = expires
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Ok(PresignedPut {
            url: signed.uri().to_string(),
            headers: signed
                .headers()
                .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
                .collect(),
            expires_at: rfc3339(secs),
        })
    }

    /// Issue 1176: PutObjectTagging of the current version of `key`, one tag set as `k=v` (the form of `x-amz-tagging`).
    async fn put_tagging(&self, key: &str, tagging: &str) -> Result<(), StoreError> {
        let mut set = aws_sdk_s3::types::Tagging::builder();
        for pair in tagging.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            set = set.tag_set(
                aws_sdk_s3::types::Tag::builder()
                    .key(k)
                    .value(v)
                    .build()
                    .map_err(unavailable)?,
            );
        }
        self.client
            .put_object_tagging()
            .bucket(&self.bucket)
            .key(key)
            .tagging(set.build().map_err(unavailable)?)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(())
    }

    /// Review of issue 1176: GetObjectTagging of the current version of `key`; the pairs of its tag set.
    async fn get_tagging(&self, key: &str) -> Result<Vec<(String, String)>, StoreError> {
        let out = self
            .client
            .get_object_tagging()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| sdk_unavailable(&e))?;
        Ok(out
            .tag_set()
            .iter()
            .map(|t| (t.key().to_string(), t.value().to_string()))
            .collect())
    }

    /// ListObjectsV2 with `StartAfter`; the keys, sizes and ETags of one page, in key order.
    async fn list_objects(
        &self,
        prefix: &str,
        start_after: Option<&str>,
        max_keys: usize,
    ) -> Result<ObjectPage, StoreError> {
        let mut req = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .max_keys(i32::try_from(max_keys.clamp(1, 1000)).unwrap_or(1000));
        if let Some(after) = start_after {
            req = req.start_after(after);
        }
        let out = req.send().await.map_err(|e| sdk_unavailable(&e))?;
        let objects = out
            .contents()
            .iter()
            .filter_map(|o| {
                Some(ObjectInfo {
                    key: o.key()?.to_string(),
                    size: u64::try_from(o.size().unwrap_or(0)).unwrap_or(0),
                    etag: o.e_tag().map(str::to_string),
                })
            })
            .collect();
        Ok(ObjectPage {
            objects,
            truncated: out.is_truncated().unwrap_or(false),
        })
    }

    /// GetObject, refused above `max_bytes` by its length and again while streaming, and only while its ETag is `if_match`.
    async fn get_object(
        &self,
        key: &str,
        max_bytes: usize,
        if_match: Option<&str>,
    ) -> Result<Option<Vec<u8>>, ObjectError> {
        use aws_sdk_s3::error::ProvideErrorMetadata as _;
        let mut req = self.client.get_object().bucket(&self.bucket).key(key);
        if let Some(etag) = if_match {
            req = req.if_match(etag);
        }
        match req.send().await {
            Ok(out) => {
                if out
                    .content_length()
                    .is_some_and(|l| l > i64::try_from(max_bytes).unwrap_or(i64::MAX))
                {
                    return Err(ObjectError::TooLarge);
                }
                let mut body = out.body;
                let mut buf: Vec<u8> = Vec::new();
                while let Some(part) = body
                    .try_next()
                    .await
                    .map_err(|e| ObjectError::Store(unavailable(e)))?
                {
                    if buf.len() + part.len() > max_bytes {
                        return Err(ObjectError::TooLarge);
                    }
                    buf.extend_from_slice(&part);
                }
                Ok(Some(buf))
            }
            Err(e) if e.as_service_error().is_some_and(|se| se.is_no_such_key()) => Ok(None),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.code() == Some("PreconditionFailed")) =>
            {
                Err(ObjectError::Changed)
            }
            Err(e) => Err(ObjectError::Store(sdk_unavailable(&e))),
        }
    }
}

/// The longest this service waits for the op `help-prompt`: the op's own 8 s and one more for the way there and back. `ham` waits 10 s.
pub const HELP_PROMPT_TIMEOUT: Duration = Duration::from_secs(9);

/// Issue 569 (review finding 6): the longest a tag edit waits for the asynchronous invoke of the op `tag-synonyms`. Lambda takes
/// an event in milliseconds, so a stalled or throttled Invoke API holds the edit's answer for this long at the most; the miss is logged
/// with the fixed words and the answer does not change.
pub const TAG_SYNONYMS_EVENT_TIMEOUT: Duration = Duration::from_secs(2);

/// The whole payload of the invocation: the fixed op and the prompt. This service sends the function nothing else, so it can ask it for
/// no other op.
pub fn help_prompt_payload(prompt: &str) -> Value {
    serde_json::json!({"op": "help-prompt", "prompt": prompt})
}

/// The name of the helper function from the environment (`RUN_SESSION_FUNCTION`), or none: a stage whose function has no such variable
/// serves no prompt help.
pub fn run_session_function(lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    lookup("RUN_SESSION_FUNCTION")
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

type InvokeError = aws_sdk_lambda::error::SdkError<aws_sdk_lambda::operation::invoke::InvokeError>;

/// The words of a failed invoke of `function`: fixed ones and, at the most, the service's error code.
fn not_invoked(function: &str, e: &InvokeError) -> String {
    use aws_sdk_lambda::error::ProvideErrorMetadata as _;
    let why = match e.code() {
        _ if is_throttled(e) => format!("; {}", asked_to_slow_down("Lambda")),
        Some(code) => format!(" ({code})"),
        None => " (no answer)".into(),
    };
    format!("the {function} could not be invoked{why}")
}

fn helper_refused(e: &InvokeError) -> StoreError {
    use aws_sdk_lambda::error::ProvideErrorMetadata as _;
    let words = not_invoked("helper function", e);
    match e.code() {
        // No grant, or no such function: the stage's own setup, and a retry cannot help.
        Some("AccessDeniedException" | "ResourceNotFoundException") => StoreError::NotSetUp(words),
        _ => StoreError::Unavailable(words),
    }
}

/// The run-session function as the helper of prompt help. The helper model is called there, in that function's role; this
/// service holds no grant on a model.
#[derive(Clone, Debug)]
pub struct RunSessionHelper {
    /// A client that repeats a throttled invoke only (it ran nothing): a person waits for the answer.
    pub client: aws_sdk_lambda::Client,
    /// The function's name.
    pub function: String,
}

impl RunSessionHelper {
    /// The helper the environment names.
    pub fn from_lookup(
        config: &aws_config::SdkConfig,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Option<Self> {
        let function = run_session_function(lookup)?;
        Some(RunSessionHelper {
            client: client!(aws_sdk_lambda, config, true),
            function,
        })
    }

    /// Asks the function for a clearer wording of `prompt` and waits [`HELP_PROMPT_TIMEOUT`] at the most.
    pub async fn help_prompt(&self, prompt: &str) -> Result<PromptHelpResponse, StoreError> {
        self.help_prompt_within(prompt, HELP_PROMPT_TIMEOUT).await
    }

    /// [`Self::help_prompt`] with another limit (tests). One synchronous invocation with [`help_prompt_payload`]. Every error has fixed
    /// words and, at the most, the service's error code: never the service's message, the function's error text or a word of the prompt.
    pub async fn help_prompt_within(
        &self,
        prompt: &str,
        limit: Duration,
    ) -> Result<PromptHelpResponse, StoreError> {
        let call = self
            .client
            .invoke()
            .function_name(&self.function)
            .invocation_type(aws_sdk_lambda::types::InvocationType::RequestResponse)
            .payload(aws_sdk_lambda::primitives::Blob::new(
                help_prompt_payload(prompt).to_string(),
            ))
            .send();
        let out = match tokio::time::timeout(limit, call).await {
            Err(_) => {
                return Err(StoreError::Unavailable(
                    "the helper function did not answer in time".into(),
                ));
            }
            Ok(Err(e)) => return Err(helper_refused(&e)),
            Ok(Ok(out)) => out,
        };
        if out.function_error().is_some() {
            return Err(StoreError::Unavailable(
                "the helper function ended with an error".into(),
            ));
        }
        let bytes = out.payload().map(|b| b.as_ref()).unwrap_or_default();
        serde_json::from_slice::<PromptHelpResponse>(bytes).map_err(|_| {
            StoreError::Unavailable("the helper function's answer is no prompt-help answer".into())
        })
    }
}

/// Issue 1336: the longest the start check waits for the repo-gateway's `base-exists`: a fetch of one ref's advertisement and the checks of the
/// target. `ham` waits for the check as for a read.
pub const BASE_EXISTS_TIMEOUT: Duration = Duration::from_secs(20);

/// Issue 1336: the payload of `base-exists`: the fixed operation, the `cc:` target and the branch. The other operations this
/// service sends are `stage-message-branch` ([`stage_message_branch_payload`]) and `pr-check` ([`commit_exists_payload`]).
pub fn base_exists_payload(repo: &RepoTarget, base_ref: &str) -> Value {
    serde_json::json!({"operation": "base-exists", "target": repo.to_string(), "baseRef": base_ref})
}

/// Issue 1503: the longest a refused review of a later commit waits for the repo-gateway to say whether the commit exists.
pub const COMMIT_EXISTS_TIMEOUT: Duration = Duration::from_secs(6);

/// Issue 1503: the payload that asks the repo-gateway whether a repository holds `commit`: its operation `pr-check`, which lists the root of
/// the source commit and writes nothing (no pull request is read or made: the two ids are fixed words the answer repeats at the most).
pub fn commit_exists_payload(name: &str, commit: &str, delivered: &str) -> Value {
    serde_json::json!({
        "operation": "pr-check",
        "pr": {"repository": name, "pullRequestId": "none", "revisionId": "none",
               "sourceCommit": commit, "destinationCommit": delivered},
        "tries": 0, "pausedS": 0, "budgetS": 0, "failure": null
    })
}

/// Protocol 1.90.0 (issue 54): the log line of a download link the signer role should have signed when the role gave no
/// credentials: the warning, the key and the reason, one JSON object on one line. The link is signed with the function's own credentials.
pub fn signer_failure_line(key: &str, reason: &str) -> String {
    serde_json::json!({
        "warning": "download-signer",
        "key": key,
        "reason": reason.split_whitespace().collect::<Vec<_>>().join(" "),
        "then": "signed with the function's own credentials; the answer names no credential expiry",
    })
    .to_string()
}

/// Protocol 1.90.0 (issue 1393): the payload of `stage-message-branch`, which the repo-gateway
/// runs off the request path: the fixed operation, the run and the message, the `cc:` target, the branch and, when the run names one, the
/// commit the session's clone holds (`baseSha`), which the bundle leaves out.
pub fn stage_message_branch_payload(
    run_id: &str,
    message_id: &str,
    repo: &RepoTarget,
    branch: &str,
    base: Option<&str>,
) -> Value {
    let mut v = serde_json::json!({
        "operation": "stage-message-branch", "runId": run_id, "messageId": message_id, "target": repo.to_string(), "branch": branch
    });
    if let Some(b) = base {
        v["baseSha"] = Value::String(b.to_string());
    }
    v
}

/// Issue 1336: the name of the repo-gateway function from the environment (`REPO_GATEWAY_FUNCTION`), or none: a stage whose function has no
/// such variable reads no base for the start check.
pub fn repo_gateway_function(lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    lookup("REPO_GATEWAY_FUNCTION")
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

/// Issue 1336: the repo-gateway as the reader of a base branch for the start check (option A of the issue's design note). The gateway reads
/// the repository under its own grant; this service holds no CodeCommit permission and reads no repository itself.
#[derive(Clone, Debug)]
pub struct RepoGatewayReader {
    /// A client that repeats a throttled invoke only (it ran nothing): a person waits for the check.
    pub client: aws_sdk_lambda::Client,
    /// The function's name.
    pub function: String,
}

impl RepoGatewayReader {
    /// The reader the environment names.
    pub fn from_lookup(
        config: &aws_config::SdkConfig,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Option<Self> {
        let function = repo_gateway_function(lookup)?;
        Some(RepoGatewayReader {
            client: client!(aws_sdk_lambda, config, true),
            function,
        })
    }

    /// One synchronous invocation of `base-exists`, waiting [`BASE_EXISTS_TIMEOUT`] at the most. Every error has fixed words and, at the
    /// most, the service's error code; a function error (the gateway refused the target or could not read it) is an error too, since the
    /// check asks only after the target passed its own checks.
    pub async fn base_exists(
        &self,
        repo: &RepoTarget,
        base_ref: &str,
    ) -> Result<crate::handler::BaseRead, StoreError> {
        let out = self
            .invoke(base_exists_payload(repo, base_ref), BASE_EXISTS_TIMEOUT)
            .await?;
        if out.function_error().is_some() {
            return Err(StoreError::Unavailable(
                "the repo-gateway ended with an error".into(),
            ));
        }
        let bytes = out.payload().map(|b| b.as_ref()).unwrap_or_default();
        let v: Value = serde_json::from_slice(bytes).map_err(|_| {
            StoreError::Unavailable("the repo-gateway's answer is no base-exists answer".into())
        })?;
        match (
            v.get("exists").and_then(Value::as_bool),
            v.get("message").and_then(Value::as_str),
        ) {
            (Some(true), _) => Ok(crate::handler::BaseRead::Exists),
            (Some(false), Some(m)) if !m.trim().is_empty() => {
                Ok(crate::handler::BaseRead::Missing(m.to_string()))
            }
            _ => Err(StoreError::Unavailable(
                "the repo-gateway's answer is no base-exists answer".into(),
            )),
        }
    }

    /// Issue 1503: whether `repo` holds `commit` ([`commit_exists_payload`]): `true` when the gateway listed the commit's root, `false` when
    /// CodeCommit answered that the commit does not exist, and an error for every other answer.
    pub async fn commit_exists(
        &self,
        repo: &RepoTarget,
        commit: &str,
        delivered: &str,
    ) -> Result<bool, StoreError> {
        let unclear = || StoreError::Unavailable("the repo-gateway did not read the commit".into());
        let RepoTarget::CodeCommit { name } = repo else {
            return Err(unclear());
        };
        let out = self
            .invoke(
                commit_exists_payload(name, commit, delivered),
                COMMIT_EXISTS_TIMEOUT,
            )
            .await?;
        if out.function_error().is_some() {
            return Err(unclear());
        }
        let bytes = out.payload().map(|b| b.as_ref()).unwrap_or_default();
        let v: Value = serde_json::from_slice(bytes).map_err(|_| unclear())?;
        let text = |member: &str| v.get(member).and_then(Value::as_str).unwrap_or_default();
        match text("action") {
            "start" | "none" => Ok(true),
            "fail" if text("message").contains("CommitDoesNotExistException") => Ok(false),
            _ => Err(unclear()),
        }
    }

    /// Protocol 1.90.0 (issue 1393): the stage of a message's branch, off the request path. The
    /// branch's ref is read first, as the start check reads a base (`base-exists`, [`BASE_EXISTS_TIMEOUT`]): a branch the repository does
    /// not hold is the start's refusal of a missing `--fetch-branch`, and nothing is asked of the gateway. Then one asynchronous invocation
    /// (`InvocationType::Event`) of `stage-message-branch`: Lambda queues it and the gateway stages the branch within its own 900 s, writing
    /// at the message's key. [`crate::handler::BranchStage::Enqueued`] is the 202 Lambda gave the invocation; any other answer is an error.
    pub async fn stage_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<crate::handler::BranchStage, StoreError> {
        let full = format!(
            "refs/heads/{}",
            branch.strip_prefix("refs/heads/").unwrap_or(branch)
        );
        if let crate::handler::BaseRead::Missing(_) = self.base_exists(repo, &full).await? {
            let name = match repo {
                RepoTarget::CodeCommit { name } => name.clone(),
                other => other.to_string(),
            };
            return Ok(crate::handler::BranchStage::Refused(format!(
                "--fetch-branch {branch}: {branch} does not exist in cc:{name}"
            )));
        }
        self.enqueue_message_branch(run_id, message_id, repo, branch, base)
            .await
    }

    /// Protocol 1.90.0 (issue 1393): the one asynchronous invocation of `stage-message-branch` (`InvocationType::Event`), for a branch whose ref
    /// was read. Lambda queues it and answers 202 at once; any other answer, and an invoke that is refused or gets no answer, is an error.
    pub async fn enqueue_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<crate::handler::BranchStage, StoreError> {
        let out = self
            .invoke_as(
                stage_message_branch_payload(run_id, message_id, repo, branch, base),
                BASE_EXISTS_TIMEOUT,
                aws_sdk_lambda::types::InvocationType::Event,
            )
            .await?;
        if out.status_code() == 202 {
            Ok(crate::handler::BranchStage::Enqueued)
        } else {
            Err(StoreError::Unavailable(format!(
                "the repo-gateway did not take the stage (status {})",
                out.status_code()
            )))
        }
    }

    /// One synchronous invocation of the gateway with `payload`, waiting `limit` at the most. Every error has fixed words and, at the most,
    /// the service's error code.
    async fn invoke(
        &self,
        payload: Value,
        limit: Duration,
    ) -> Result<aws_sdk_lambda::operation::invoke::InvokeOutput, StoreError> {
        self.invoke_as(
            payload,
            limit,
            aws_sdk_lambda::types::InvocationType::RequestResponse,
        )
        .await
    }

    /// [`Self::invoke`] of the invocation type `kind` (`Event`: Lambda queues the payload and answers 202 at once).
    async fn invoke_as(
        &self,
        payload: Value,
        limit: Duration,
        kind: aws_sdk_lambda::types::InvocationType,
    ) -> Result<aws_sdk_lambda::operation::invoke::InvokeOutput, StoreError> {
        let call = self
            .client
            .invoke()
            .function_name(&self.function)
            .invocation_type(kind)
            .payload(aws_sdk_lambda::primitives::Blob::new(payload.to_string()))
            .send();
        match tokio::time::timeout(limit, call).await {
            Err(_) => Err(StoreError::Unavailable(
                "the repo-gateway did not answer in time".into(),
            )),
            Ok(Err(e)) => Err(StoreError::Unavailable(not_invoked("repo-gateway", &e))),
            Ok(Ok(out)) => Ok(out),
        }
    }
}

impl RunSessionHelper {
    /// Issue 569: the one asynchronous invoke (`InvocationType` `Event`) of the op `tag-synonyms` after a tag edit. Lambda queues the event
    /// and answers at once; nothing waits on the op, and the edit waits [`TAG_SYNONYMS_EVENT_TIMEOUT`] at the most for Lambda to take it. Every
    /// error has fixed words and, at the most, the service's error code.
    pub async fn request_tag_synonyms(&self, run_ids: &[String]) -> Result<(), StoreError> {
        let call = self
            .client
            .invoke()
            .function_name(&self.function)
            .invocation_type(aws_sdk_lambda::types::InvocationType::Event)
            .payload(aws_sdk_lambda::primitives::Blob::new(
                crate::tag_synonyms::request_payload(run_ids).to_string(),
            ))
            .send();
        match tokio::time::timeout(TAG_SYNONYMS_EVENT_TIMEOUT, call).await {
            Err(_) => Err(StoreError::Unavailable(
                "the helper function did not take the event in time".into(),
            )),
            Ok(Err(e)) => Err(helper_refused(&e)),
            Ok(Ok(_)) => Ok(()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SfnExecution {
    pub client: aws_sdk_sfn::Client,
    pub state_machine_arn: String,
    pub ssm: aws_sdk_ssm::Client,
    /// Issue 1212: Service Quotas, for the tokens-per-minute quota of a model in the stage's own account (`Execution::tpm_quota`). Each call names the row's
    /// Region, so the client's own Region does not matter.
    pub quotas: aws_sdk_servicequotas::Client,
    /// Issue 1283: CloudWatch, for the measured use of a model's tokens-per-minute quota (`Execution::tpm_use`). Each call names the row's Region.
    /// `None` reads no metric: the model list leaves the member out.
    pub metrics: Option<aws_sdk_cloudwatch::Client>,
    /// `/hamh/<stage>`: the deploy writes `<prefix>/deployment-digest` and
    /// `<prefix>/deployed-source-tree` after every stack is up.
    pub deployment_prefix: String,
    /// The helper of prompt help, when the function's environment names one; without it the stage serves no prompt help.
    pub helper: Option<RunSessionHelper>,
    /// Issue 1336: the repo-gateway that the start check reads a base branch through, when the function's environment names one; without it
    /// the check reads no base.
    pub gateway: Option<RepoGatewayReader>,
}

/// Issue 1145: the hold machine of the stage whose run machine is `run_arn`. The CDK app names both from the stage's prefix
/// (`<prefix>-run` and `<prefix>-hold`), so the one is the other with its last word changed; `None` for an ARN that does not end in
/// `-run`.
pub fn hold_machine_arn(run_arn: &str) -> Option<String> {
    run_arn.strip_suffix("-run").map(|p| format!("{p}-hold"))
}

/// Review of issue 1176: the error of a StartExecution that did not succeed. One of the refusals the operation lists (the execution quota,
/// a name, input, ARN or machine it does not take, a KMS key it cannot use) means Step Functions started nothing: an earlier attempt of the
/// SDK that had started the execution makes a repeat succeed or answer `ExecutionAlreadyExists`, never one of these. That is
/// [`StoreError::Refused`], on which the route puts the waiting tag back on the run's uploads. Every other failure (no answer, a throttle,
/// the KMS throttle, a fault of the service, an error the operation does not list) may follow an attempt that started it and stays
/// [`StoreError::Unavailable`].
fn start_error(
    e: aws_sdk_sfn::error::SdkError<aws_sdk_sfn::operation::start_execution::StartExecutionError>,
) -> StoreError {
    let refused = e.as_service_error().is_some_and(|se| {
        se.is_execution_limit_exceeded()
            || se.is_invalid_arn()
            || se.is_invalid_execution_input()
            || se.is_invalid_name()
            || se.is_kms_access_denied_exception()
            || se.is_kms_invalid_state_exception()
            || se.is_state_machine_deleting()
            || se.is_state_machine_does_not_exist()
            || se.is_validation_exception()
    });
    if refused {
        StoreError::Refused(sdk_words(&e))
    } else {
        sdk_unavailable(&e)
    }
}

impl SfnExecution {
    /// Issue 1283: the highest one-minute value of `stat` of `metric` (`namespace`, one `dimension`) over the last `window_min` minutes, in
    /// `region` (a per-call override of the client's Region); 0 for a window with no data. One GetMetricData, which takes no resource.
    async fn highest_minute(
        &self,
        region: &str,
        namespace: &str,
        metric: &str,
        dimension: (&str, &str),
        stat: &str,
        window_min: u32,
    ) -> crate::quota::QuotaRead {
        use crate::quota::QuotaRead;
        use aws_sdk_cloudwatch::types::{Dimension, Metric, MetricDataQuery, MetricStat};
        let Some(metrics) = &self.metrics else {
            return QuotaRead::NotAsked;
        };
        let now = std::time::SystemTime::now();
        let from = now - std::time::Duration::from_secs(u64::from(window_min) * 60);
        let query = MetricDataQuery::builder()
            .id("use")
            .metric_stat(
                MetricStat::builder()
                    .metric(
                        Metric::builder()
                            .namespace(namespace)
                            .metric_name(metric)
                            .dimensions(
                                Dimension::builder()
                                    .name(dimension.0)
                                    .value(dimension.1)
                                    .build(),
                            )
                            .build(),
                    )
                    .period(60)
                    .stat(stat)
                    .build(),
            )
            .return_data(true)
            .build();
        let res = metrics
            .get_metric_data()
            .metric_data_queries(query)
            .start_time(aws_sdk_cloudwatch::primitives::DateTime::from(from))
            .end_time(aws_sdk_cloudwatch::primitives::DateTime::from(now))
            .customize()
            .config_override(
                aws_sdk_cloudwatch::config::Builder::default()
                    .region(aws_sdk_cloudwatch::config::Region::new(region.to_string())),
            )
            .send()
            .await;
        match res {
            Ok(out) => {
                let values = out
                    .metric_data_results()
                    .iter()
                    .flat_map(|r| r.values().iter().copied());
                QuotaRead::Value(values.filter(|v| v.is_finite()).fold(0.0, f64::max))
            }
            Err(e) if is_throttled(&e) => QuotaRead::Unread(asked_to_slow_down("CloudWatch")),
            Err(e) => {
                let code = e.as_service_error().and_then(|se| {
                    use aws_sdk_cloudwatch::error::ProvideErrorMetadata;
                    se.code().map(str::to_string)
                });
                QuotaRead::Unread(match code {
                    Some(c) if c.contains("AccessDenied") => format!(
                        "CloudWatch refused the read: the stage's role lacks cloudwatch:GetMetricData ({c})"
                    ),
                    Some(c) => format!("CloudWatch refused the read ({c})"),
                    None => format!("no answer from CloudWatch: {}", sdk_words(&e)),
                })
            }
        }
    }
}

#[deny(clippy::missing_trait_methods)] // a default of the trait would hide a call this store does not make
impl Execution for SfnExecution {
    async fn start_hold(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        let Some(hold) = hold_machine_arn(&self.state_machine_arn) else {
            return Err(StoreError::NotSetUp(format!(
                "the run machine {} has no hold machine beside it",
                self.state_machine_arn
            )));
        };
        let res = self
            .client
            .start_execution()
            .state_machine_arn(&hold)
            .name(name)
            .input(input.to_string())
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // The input is the same on every try, so an execution of this name, running or closed, is this run's hold.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_execution_already_exists()) =>
            {
                Ok(())
            }
            Err(e) => Err(start_error(e)),
        }
    }

    async fn stop_hold(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        let Some(hold) = hold_machine_arn(&self.state_machine_arn) else {
            return Ok(());
        };
        let res = self
            .client
            .stop_execution()
            .execution_arn(execution_arn(&hold, name))
            .cause(cause)
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // A hold that ended, or never started, has nothing to stop.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_execution_does_not_exist()) =>
            {
                Ok(())
            }
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    async fn start(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        let res = self
            .client
            .start_execution()
            .state_machine_arn(&self.state_machine_arn)
            .name(name)
            .input(input.to_string())
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // Names are unique per state machine and the input is the run id alone, so an existing
            // execution of this name is this run's.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_execution_already_exists()) =>
            {
                Ok(())
            }
            Err(e) => Err(start_error(e)),
        }
    }

    async fn help_prompt(&self, prompt: &str) -> Result<PromptHelpResponse, StoreError> {
        match &self.helper {
            Some(helper) => helper.help_prompt(prompt).await,
            None => Ok(crate::prompt_help::off()),
        }
    }

    async fn base_exists(
        &self,
        repo: &RepoTarget,
        base_ref: &str,
    ) -> Result<crate::handler::BaseRead, StoreError> {
        match &self.gateway {
            Some(gateway) => gateway.base_exists(repo, base_ref).await,
            None => Ok(crate::handler::BaseRead::NotAsked),
        }
    }

    async fn commit_exists(
        &self,
        repo: &RepoTarget,
        commit: &str,
        delivered: &str,
    ) -> Result<bool, StoreError> {
        match &self.gateway {
            Some(gateway) => gateway.commit_exists(repo, commit, delivered).await,
            None => Err(StoreError::NotSetUp(
                "this stage names no repo-gateway to read a commit with".into(),
            )),
        }
    }

    async fn stage_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<crate::handler::BranchStage, StoreError> {
        match &self.gateway {
            Some(gateway) => {
                gateway
                    .stage_message_branch(run_id, message_id, repo, branch, base)
                    .await
            }
            None => Err(StoreError::NotSetUp(
                "this stage names no repo-gateway for a message's branch".into(),
            )),
        }
    }

    async fn enqueue_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<crate::handler::BranchStage, StoreError> {
        match &self.gateway {
            Some(gateway) => {
                gateway
                    .enqueue_message_branch(run_id, message_id, repo, branch, base)
                    .await
            }
            None => Err(StoreError::NotSetUp(
                "this stage names no repo-gateway for a message's branch".into(),
            )),
        }
    }

    async fn request_tag_synonyms(&self, run_ids: &[String]) -> Result<bool, StoreError> {
        match &self.helper {
            Some(helper) => helper.request_tag_synonyms(run_ids).await.map(|()| true),
            None => Ok(false),
        }
    }

    async fn stop(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        let res = self
            .client
            .stop_execution()
            .execution_arn(execution_arn(&self.state_machine_arn, name))
            .cause(cause)
            .send()
            .await;
        match res {
            Ok(_) => Ok(()),
            // A run whose execution never started has nothing to stop.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|se| se.is_execution_does_not_exist()) =>
            {
                Ok(())
            }
            Err(e) => Err(sdk_unavailable(&e)),
        }
    }

    /// Issue 1420: `SendTaskFailure` of the token. The codes of a closed task are those worker-api reads as a closed turn
    /// (`crates/worker-api/src/aws.rs`, `closed_or_unavailable`); every other failure may pass on a retry.
    async fn end_pause(
        &self,
        token: &str,
        error: &str,
        cause: &str,
    ) -> Result<PauseEnd, StoreError> {
        use aws_sdk_sfn::error::ProvideErrorMetadata as _;
        let res = self
            .client
            .send_task_failure()
            .task_token(token)
            .error(error)
            .cause(cause)
            .send()
            .await;
        match res {
            Ok(_) => Ok(PauseEnd::Ended),
            Err(e)
                if matches!(
                    e.code(),
                    Some("TaskTimedOut" | "InvalidToken" | "TaskDoesNotExist")
                ) =>
            {
                Ok(PauseEnd::Closed)
            }
            // The token is a secret of the run machine: the error's own words name no token.
            Err(e) => Err(StoreError::Unavailable(format!(
                "SendTaskFailure: {}",
                e.code().unwrap_or("no answer")
            ))),
        }
    }

    async fn instances_available(&self) -> Result<bool, StoreError> {
        let name = format!(
            "{}/worker-python-instances-runtime-arn",
            self.deployment_prefix
        );
        match self.ssm.get_parameter().name(&name).send().await {
            Ok(out) => Ok(out
                .parameter()
                .and_then(|p| p.value())
                .is_some_and(|v| v.starts_with("arn:aws:bedrock-agentcore:"))),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|s| s.is_parameter_not_found()) =>
            {
                Ok(false)
            }
            // A throttle, a fault of SSM or no answer may pass on a retry. Anything else SSM refuses (a role without `ssm:GetParameter` on the
            // parameter answers AccessDenied before it looks for the parameter) is the stage's own setup, and a retry cannot help.
            Err(e) if aws_error_text::may_pass(&e) => Err(sdk_unavailable(&e)),
            Err(e) => Err(StoreError::NotSetUp(sdk_words(&e))),
        }
    }

    async fn deploy_lock(&self) -> Result<Option<DeployLock>, StoreError> {
        // A call of its own, on the one parameter the role may read for this, so a missing grant never fails the deployment read below.
        let name = format!("{}/deploy-lock", self.deployment_prefix);
        match self.ssm.get_parameter().name(&name).send().await {
            Ok(out) => Ok(out.parameter().map(|p| DeployLock {
                value: p.value().unwrap_or_default().to_string(),
                written_epoch_s: p.last_modified_date().map(|at| at.secs()),
            })),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|s| s.is_parameter_not_found()) =>
            {
                Ok(None)
            }
            // The classes of the Instances parameter above: a read that may pass on a retry, and a read the stage's own setup refuses.
            Err(e) if aws_error_text::may_pass(&e) => Err(sdk_unavailable(&e)),
            Err(e) => Err(StoreError::NotSetUp(sdk_words(&e))),
        }
    }

    async fn version_image_protocol(
        &self,
        instances: bool,
        version: &str,
    ) -> Result<Option<String>, StoreError> {
        // Issue 1391: one GetParameter of the one name the deploy writes for the version (`ImageProtocols` of the role); a value that is
        // no protocol version is none, as run-session reads it.
        let name =
            crate::pinned_protocol::parameter_name(&self.deployment_prefix, instances, version);
        // Issue 1525: the client makes one attempt for `StageReads`, which passes this read through, so the call brings the policy.
        let policy = aws_sdk_ssm::config::Builder::default().retry_config(aws_error_text::retry());
        let read = self.ssm.get_parameter().name(&name).customize();
        match read.config_override(policy).send().await {
            Ok(out) => Ok(out
                .parameter()
                .and_then(|p| p.value())
                .filter(|v| harness_protocol::image_rows::is_protocol(v))
                .map(str::to_string)),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|s| s.is_parameter_not_found()) =>
            {
                Ok(None)
            }
            // The classes of the reads above: a read that may pass on a retry, and a read the stage's own setup refuses.
            Err(e) if aws_error_text::may_pass(&e) => Err(sdk_unavailable(&e)),
            Err(e) => Err(StoreError::NotSetUp(sdk_words(&e))),
        }
    }

    async fn tpm_use(&self, region: &str, model: &str, window_min: u32) -> crate::quota::QuotaRead {
        use harness_protocol::limits::{TPM_USE_DIMENSION, TPM_USE_METRIC, TPM_USE_NAMESPACE};
        // Issue 1283: the Sum of each minute of the model's estimated quota use, in the row's Region; the highest minute is the use.
        self.highest_minute(
            region,
            TPM_USE_NAMESPACE,
            TPM_USE_METRIC,
            (TPM_USE_DIMENSION, model),
            "Sum",
            window_min,
        )
        .await
    }

    async fn account_quota(&self, service: &str, code: &str) -> crate::quota::QuotaRead {
        self.account_quota_of(service, code).await.into()
    }

    async fn account_quota_of(&self, service: &str, code: &str) -> crate::quota::AccountQuota {
        use crate::quota::AccountQuota;
        // Issue 1283: one GetServiceQuota of the one quota in the client's own Region, the stage's. Its answer names the quota's value, its unit
        // and its period (review of issue 1283: the limit shows them and assumes no period of its own).
        let res = self
            .quotas
            .get_service_quota()
            .service_code(service)
            .quota_code(code)
            .send()
            .await;
        match res {
            Ok(out) => match out.quota() {
                Some(q) if q.value().is_some() => AccountQuota::Value {
                    value: q.value().unwrap_or_default(),
                    unit: q
                        .unit()
                        .filter(|u| !u.trim().is_empty())
                        .map(str::to_string),
                    period: q.period().and_then(|p| {
                        let value = u32::try_from(p.period_value()?).ok()?;
                        Some((value, p.period_unit()?.as_str().to_ascii_lowercase()))
                    }),
                },
                _ => AccountQuota::Unread("Service Quotas answered no value".into()),
            },
            Err(e) if is_throttled(&e) => {
                AccountQuota::Unread(asked_to_slow_down("Service Quotas"))
            }
            Err(e) => AccountQuota::Unread(match e.as_service_error() {
                // The GetServiceQuota reference gives NoSuchResource for two cases: the service holds no such quota code, or the quota's
                // applied value is not available (the quota is then not retrieved). The answer does not say which, so the reason names both.
                Some(se) if se.is_no_such_resource_exception() => format!(
                    "Service Quotas did not return quota {code} of service {service} in this Region: it holds no such quota code, or the quota's applied value is not available (NoSuchResourceException)"
                ),
                Some(se) if se.is_access_denied_exception() => format!(
                    "Service Quotas refused the read: the stage's role lacks servicequotas:GetServiceQuota on {service} (AccessDeniedException)"
                ),
                Some(_) => "Service Quotas refused the read".into(),
                None => format!("no answer from Service Quotas: {}", sdk_words(&e)),
            }),
        }
    }

    async fn sessions_in_use(&self, window_min: u32) -> crate::quota::QuotaRead {
        use harness_protocol::limits::{SESSIONS_DIMENSION, SESSIONS_METRIC, SESSIONS_NAMESPACE};
        // Issue 1283: the highest minute of AgentCore's active sessions (statistic Maximum) in the stage's own Region.
        let Some(region) = self.region() else {
            return crate::quota::QuotaRead::Unread("the run machine names no Region".into());
        };
        let (dim, value) = SESSIONS_DIMENSION;
        self.highest_minute(
            &region,
            SESSIONS_NAMESPACE,
            SESSIONS_METRIC,
            (dim, value),
            "Maximum",
            window_min,
        )
        .await
    }

    fn region(&self) -> Option<String> {
        // The Region of the run machine (`arn:aws:states:<region>:...`), the stage's own.
        self.state_machine_arn
            .split(':')
            .nth(3)
            .filter(|r| !r.is_empty())
            .map(str::to_string)
    }

    async fn tpm_quota(&self, region: &str, code: &str) -> crate::quota::QuotaRead {
        use crate::quota::QuotaRead;
        // Issue 1212: one GetServiceQuota of the one quota, in the row's Region (a per-call override of the client's Region). GetAWSDefaultServiceQuota
        // is never called: the role is granted the quota resource only, and the default is not what the account allows when an applied value exists.
        let res = self
            .quotas
            .get_service_quota()
            .service_code(crate::quota::SERVICE_CODE)
            .quota_code(code)
            .customize()
            .config_override(aws_sdk_servicequotas::config::Builder::default().region(
                aws_sdk_servicequotas::config::Region::new(region.to_string()),
            ))
            .send()
            .await;
        match res {
            Ok(out) => match out.quota().and_then(|q| q.value()) {
                Some(v) => QuotaRead::Value(v),
                None => QuotaRead::Unread("Service Quotas answered no value".into()),
            },
            Err(e) if is_throttled(&e) => QuotaRead::Unread(asked_to_slow_down("Service Quotas")),
            Err(e) => {
                let what = e.as_service_error().map(|se| {
                    // The GetServiceQuota reference gives NoSuchResource for two cases, and the answer does not say which: the service
                    // holds no such quota code, or the quota's applied value is not available.
                    if se.is_no_such_resource_exception() {
                        "Service Quotas did not return the quota: it holds no such quota code, or the quota's applied value is not available (NoSuchResourceException)"
                    } else if se.is_access_denied_exception() {
                        "Service Quotas refused the read: the stage's role lacks servicequotas:GetServiceQuota (AccessDeniedException)"
                    } else if se.is_service_exception() {
                        "Service Quotas failed (ServiceException)"
                    } else {
                        "Service Quotas refused the read"
                    }
                });
                QuotaRead::Unread(match what {
                    Some(w) => w.to_string(),
                    None => format!("no answer from Service Quotas: {}", sdk_words(&e)),
                })
            }
        }
    }

    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        let digest = format!("{}/deployment-digest", self.deployment_prefix);
        let tree = format!("{}/deployed-source-tree", self.deployment_prefix);
        // Issue 1135: the release label, read in the same call (a missing parameter is listed as invalid, not an error).
        let label = format!("{}/release-version", self.deployment_prefix);
        // Issue 1329: the classes of the two GetParameter reads above. A read that may pass on a retry is `Unavailable`, which `StageReads`
        // tries again; anything else SSM refuses (AccessDenied, a validation error) is the stage's own setup and is asked once.
        let out = match self
            .ssm
            .get_parameters()
            .names(&digest)
            .names(&tree)
            .names(&label)
            .send()
            .await
        {
            Ok(out) => out,
            Err(e) if aws_error_text::may_pass(&e) => return Err(sdk_unavailable(&e)),
            Err(e) => return Err(StoreError::NotSetUp(sdk_words(&e))),
        };
        let value = |name: &str| {
            out.parameters()
                .iter()
                .find(|p| p.name() == Some(name))
                .and_then(|p| p.value())
                .map(str::to_string)
        };
        Ok(DeployedAs {
            digest: value(&digest),
            source_tree: value(&tree),
            label: value(&label),
        })
    }
}

/// The release label of the stage: its parameter `<prefix>/release-version` and the source tree the stage runs, `<prefix>/deployed-source-tree`, read in one
/// call that is separate from the run start's read of the deployment (`SfnExecution::deployment`), so a label that cannot be read never reaches a run.
#[derive(Clone, Debug)]
pub struct SsmReleaseLabel {
    pub client: aws_sdk_ssm::Client,
    /// `/hamh/<stage>`.
    pub prefix: String,
}

impl crate::version::LabelStore for SsmReleaseLabel {
    async fn read(&self) -> Result<crate::version::LabelParameters, String> {
        let label = format!("{}/release-version", self.prefix);
        let tree = format!("{}/deployed-source-tree", self.prefix);
        let out = self
            .client
            .get_parameters()
            .names(&label)
            .names(&tree)
            .send()
            .await
            // Issue 1465: log-only: `ReleaseLabel::miss` writes this text to the log alone (its `diagnostic`), so it keeps the whole text.
            .map_err(aws_error_text::whole_text)?;
        let value = |name: &str| {
            out.parameters()
                .iter()
                .find(|p| p.name() == Some(name))
                .and_then(|p| p.value())
                .map(str::to_string)
        };
        Ok(crate::version::LabelParameters {
            label: value(&label),
            tree: value(&tree),
        })
    }
}

/// The ARN of execution `name` of the state machine `state_machine_arn`
/// (`arn:aws:states:<region>:<account>:stateMachine:<machine>` to `...:execution:<machine>:<name>`).
pub fn execution_arn(state_machine_arn: &str, name: &str) -> String {
    format!(
        "{}:{name}",
        state_machine_arn.replacen(":stateMachine:", ":execution:", 1)
    )
}

/// The most times one write reads the shard head again after another writer appended first (or found an offered event stored).
const APPEND_PASSES_MAX: usize = 16;
/// The bytes one of the writer's own actions is counted at in a transaction: the item limit, an upper bound.
const OWN_ACTION_BYTES_MAX: usize = 400 * 1024;
/// The items of one page of the lookup of a cursor without SEQ.
const EVENTS_LOOKUP_PAGE: i32 = 100;

/// What an append wrote: everything, or nothing because a condition of the writer's own failed (`reasons` of that cancellation).
enum Appended {
    Committed,
    Refused(Vec<String>),
}

/// What the lookup of the newest sequenced key below a cursor found ([`DynamoStore::newest_sequenced_at_or_below`]).
enum Below {
    Found(String),
    None,
    OutOfPages,
}

/// The head an item `#HEAD` holds.
pub fn head_of(item: &HashMap<String, AttributeValue>) -> ShardHead {
    let text = |k: &str| item.get(k).and_then(|v| v.as_s().ok()).cloned();
    ShardHead {
        seq: item
            .get("SEQ")
            .and_then(|v| v.as_n().ok())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        last: text("LAST"),
        base: text("BASE"),
        exists: true,
    }
}

fn seq_of(item: &Item) -> Option<u64> {
    item.get("SEQ")
        .and_then(|v| v.as_n().ok())
        .and_then(|n| n.parse().ok())
}

fn sk_of(item: &Item) -> Option<String> {
    item.get("SK").and_then(|v| v.as_s().ok()).cloned()
}

impl DynamoStore {
    /// The newest stored sort key of an event partition at or below `at` (the newest overall when `None`), with its item: consistent,
    /// newest first, one item, bounded at `SK >= "0"` so that the head and the pointers are not counted.
    async fn newest_event_at_or_below(
        &self,
        pk: &str,
        at: Option<&str>,
    ) -> Result<Option<Item>, StoreError> {
        let mut q = self
            .client
            .query()
            .table_name(&self.table)
            .consistent_read(true)
            .expression_attribute_values(":pk", s(pk))
            .expression_attribute_values(":floor", s(keys::EVENT_SK_FLOOR))
            .scan_index_forward(false)
            .limit(1);
        q = match at {
            Some(a) => q
                .key_condition_expression("PK = :pk AND SK BETWEEN :floor AND :at")
                .expression_attribute_values(":at", s(a)),
            None => q.key_condition_expression("PK = :pk AND SK >= :floor"),
        };
        let out = q.send().await.map_err(unavailable)?;
        Ok(out.items.unwrap_or_default().into_iter().next())
    }

    /// Issue 309: where a forward read from a cursor whose item holds no `SEQ` starts. At or below the head's `BASE` (or with no head,
    /// or no `BASE`): 1. Above it (an item a Lambda of the earlier release wrote during a deploy): one after the newest `SEQ` stored at or
    /// below the cursor, found by one newest-first query `SK BETWEEN BASE AND :after`. `None` when none is found there.
    async fn next_seq_after_unsequenced(
        &self,
        pk: &str,
        after: &str,
    ) -> Result<Option<u64>, StoreError> {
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
        let head = match out.item {
            Some(item) if item.contains_key("SEQ") => head_of(&item),
            // No head: nothing was appended yet, so no SEQ is stored.
            _ => return Ok(Some(1)),
        };
        // A head made on an empty shard has no BASE: every stored event is above it.
        let base = match head.base {
            Some(b) if after <= b.as_str() => return Ok(Some(1)),
            Some(b) => b,
            None => keys::EVENT_SK_FLOOR.to_string(),
        };
        let mut start: Option<Item> = None;
        for _ in 0..MAX_QUERY_PAGES {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .consistent_read(true)
                .key_condition_expression("PK = :pk AND SK BETWEEN :base AND :after")
                .expression_attribute_values(":pk", s(pk))
                .expression_attribute_values(":base", s(&base))
                .expression_attribute_values(":after", s(after))
                .filter_expression("attribute_exists(#seq)")
                .expression_attribute_names("#seq", "SEQ")
                .projection_expression("SK, #seq")
                .scan_index_forward(false)
                .limit(EVENTS_LOOKUP_PAGE)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(unavailable)?;
            if let Some(n) = out.items.unwrap_or_default().iter().find_map(seq_of) {
                return Ok(Some(n + 1));
            }
            match out.last_evaluated_key {
                Some(k) if !k.is_empty() => start = Some(k),
                _ => return Ok(Some(1)),
            }
        }
        Err(out_of_pages("event cursor"))
    }

    /// Issue 309: whether a gap the forward read met after a cursor without `SEQ` is one an older writer made, so the
    /// run may re-base on `seq`, the `SEQ` of the item at `found`, where the page expected `want`. A Query is read-committed per item: it
    /// can see one item of a transaction and not yet another. So two things must hold:
    /// - the transaction that stored `seq` has committed: a consistent GetItem of the head (a single-item read is serializable with a
    ///   transaction) shows a `SEQ` of at least `seq`, and every lower number had committed before it, because each head update is
    ///   conditioned on the `SEQ` before it;
    /// - the missing numbers belong to items that lost their `SEQ` (an older writer's plain put of the same event removes the attribute):
    ///   one consistent Query of `SK BETWEEN :from AND :found` (the keys and `SEQ` only) finds no item that holds a missing number and at
    ///   least `seq - want` items without `SEQ` above the head's `BASE` and after the last sequenced item below `want`; `from` is the newest
    ///   key at or below the cursor that holds a `SEQ`, else the head's `BASE` (nothing at or below it holds a `SEQ` or counts), else the
    ///   floor of the partition. A lookup or range that needs more than [`MAX_QUERY_PAGES`] pages, or a head without that `SEQ`, does not
    ///   re-base: the page ends at the gap, and the read does not fail.
    async fn seq_gap_persists(
        &self,
        pk: &str,
        after: &str,
        found: &str,
        want: u64,
        seq: u64,
    ) -> Result<bool, StoreError> {
        if found <= after || want == 0 || seq <= want {
            return Ok(false);
        }
        let head = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", s(pk))
            .key("SK", s(keys::EVENT_HEAD_SK))
            .consistent_read(true)
            .send()
            .await
            .map_err(unavailable)?;
        let Some(head) = head.item.filter(|h| seq_of(h).is_some_and(|n| n >= seq)) else {
            return Ok(false);
        };
        // No item at or below the head's `BASE` holds a `SEQ` (it was stored before the head existed), so the range starts above it.
        let base = head_of(&head).base;
        // From the newest key at or below the cursor that holds a `SEQ`: the item of `want - 1` (if any) and every unsequenced item after it.
        let from = match self
            .newest_sequenced_at_or_below(pk, after, base.as_deref())
            .await?
        {
            Below::Found(sk) => sk,
            Below::None => base
                .clone()
                .unwrap_or_else(|| keys::EVENT_SK_FLOOR.to_string()),
            Below::OutOfPages => return Ok(false),
        };
        let mut start: Option<Item> = None;
        let mut unsequenced: u64 = 0;
        for _ in 0..MAX_QUERY_PAGES {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .consistent_read(true)
                .key_condition_expression("PK = :pk AND SK BETWEEN :from AND :found")
                .expression_attribute_values(":pk", s(pk))
                .expression_attribute_values(":from", s(&from))
                .expression_attribute_values(":found", s(found))
                .expression_attribute_names("#seq", "SEQ")
                .projection_expression("SK, #seq")
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(unavailable)?;
            for item in out.items.unwrap_or_default() {
                // `BASE` itself is no item that lost its `SEQ`.
                if base.is_some() && sk_of(&item) <= base {
                    continue;
                }
                match seq_of(&item) {
                    Some(n) if (want..seq).contains(&n) => return Ok(false),
                    // The last sequenced item before the gap: only the unsequenced items after it can hold the missing numbers.
                    Some(n) if n < want => unsequenced = 0,
                    Some(_) => {}
                    None => unsequenced += 1,
                }
            }
            match out.last_evaluated_key {
                Some(k) if !k.is_empty() => start = Some(k),
                _ => return Ok(unsequenced >= seq - want),
            }
        }
        Ok(false)
    }

    /// The newest sort key at or below `at` whose item holds a `SEQ` (consistent, newest first, the keys and `SEQ` only), bounded below at
    /// the head's `BASE` (no item at or below it holds a `SEQ`), or at `SK >= "0"` for a head without one. A cursor at or below `BASE` reads
    /// nothing. [`Below::OutOfPages`] when [`MAX_QUERY_PAGES`] pages found none and the range goes on.
    async fn newest_sequenced_at_or_below(
        &self,
        pk: &str,
        at: &str,
        base: Option<&str>,
    ) -> Result<Below, StoreError> {
        let floor = match base {
            Some(b) if at <= b => return Ok(Below::None),
            Some(b) => b,
            None => keys::EVENT_SK_FLOOR,
        };
        let mut start: Option<Item> = None;
        for _ in 0..MAX_QUERY_PAGES {
            let out = self
                .client
                .query()
                .table_name(&self.table)
                .consistent_read(true)
                .key_condition_expression("PK = :pk AND SK BETWEEN :floor AND :at")
                .expression_attribute_values(":pk", s(pk))
                .expression_attribute_values(":floor", s(floor))
                .expression_attribute_values(":at", s(at))
                .filter_expression("attribute_exists(#seq)")
                .expression_attribute_names("#seq", "SEQ")
                .projection_expression("SK, #seq")
                .scan_index_forward(false)
                .limit(EVENTS_LOOKUP_PAGE)
                .set_exclusive_start_key(start.take())
                .send()
                .await
                .map_err(unavailable)?;
            if let Some(sk) = out.items.unwrap_or_default().iter().find_map(sk_of) {
                return Ok(Below::Found(sk));
            }
            match out.last_evaluated_key {
                Some(k) if !k.is_empty() => start = Some(k),
                _ => return Ok(Below::None),
            }
        }
        Ok(Below::OutOfPages)
    }

    async fn shard_head(&self, pk: &str) -> Result<ShardHead, StoreError> {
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
            _ => {
                let tail = self.newest_event_at_or_below(pk, None).await?;
                Ok(ShardHead::from_tail(tail.as_ref().and_then(sk_of)))
            }
        }
    }

    /// Whether `id` is stored in `pk`, or has a `#MINT#` pointer there (one consistent GetItem each; the harness writers offer one event).
    async fn event_stored(&self, pk: &str, id: &str) -> Result<bool, StoreError> {
        for sk in [id.to_string(), keys::event_mint_sk(id)] {
            let out = self
                .client
                .get_item()
                .table_name(&self.table)
                .key("PK", s(pk))
                .key("SK", s(sk))
                .consistent_read(true)
                .projection_expression("SK")
                .send()
                .await
                .map_err(unavailable)?;
            if out.item.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn chunk_actions(
        &self,
        pk: &str,
        chunk: &Chunk,
        item: &EventItem,
    ) -> Result<Vec<TransactWriteItem>, StoreError> {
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
        let mut out = vec![
            TransactWriteItem::builder()
                .update(u.update_expression(expr).build().map_err(unavailable)?)
                .build(),
        ];
        for p in &chunk.events {
            let mut event = item.clone();
            event.envelope.event_id.clone_from(&p.id);
            let mut attrs = item_of(&event)?;
            attrs.insert("SEQ".into(), AttributeValue::N(p.seq.to_string()));
            out.push(self.conditional_put(attrs)?);
            if let Some(offered) = &p.minted_from {
                out.push(self.conditional_put(HashMap::from([
                    ("PK".to_string(), s(pk)),
                    ("SK".to_string(), s(keys::event_mint_sk(offered))),
                    ("ID".to_string(), s(&p.id)),
                ]))?);
            }
        }
        Ok(out)
    }

    /// Issue 309: the append of one harness event to shard 0 with the writer's `own` actions in the same transaction. The head update
    /// joins it; a behind event is re-minted above `LAST` with a `#MINT#` pointer; a stored one is a duplicate, and `own` is then sent
    /// alone. A head that moved is read again and planned again. A failed condition of the writer's own commits neither the head nor the
    /// event and is answered with its reasons, as today's transaction is.
    async fn append_harness(
        &self,
        own: Vec<TransactWriteItem>,
        event: &Envelope,
    ) -> Result<Appended, StoreError> {
        let item = EventItem {
            envelope: event.clone(),
        };
        let pk = item.key().pk;
        let mut known = false;
        let reasons_of = |e: &aws_sdk_dynamodb::error::SdkError<TransactWriteItemsError, _>| match e
            .as_service_error()
        {
            Some(TransactWriteItemsError::TransactionCanceledException(t)) => Some(
                t.cancellation_reasons()
                    .iter()
                    .map(|r| r.code().map(str::to_string))
                    .collect::<Vec<Option<String>>>(),
            ),
            _ => None,
        };
        for _ in 0..APPEND_PASSES_MAX {
            let head = self.shard_head(&pk).await?;
            let stored = known
                || (head
                    .last
                    .as_deref()
                    .is_some_and(|l| event.event_id.as_str() <= l)
                    && self.event_stored(&pk, &event.event_id).await?);
            let offer = Offer {
                id: event.event_id.clone(),
                bytes: event_item_bytes(&item),
                stored,
            };
            let reserve = Reserve {
                actions: own.len(),
                bytes: own.len() * OWN_ACTION_BYTES_MAX,
            };
            let plan = plan_append(&head, std::slice::from_ref(&offer), now_millis(), reserve);
            let Some(chunk) = plan.chunks.first() else {
                if own.is_empty() {
                    return Ok(Appended::Committed);
                }
                return match self
                    .client
                    .transact_write_items()
                    .set_transact_items(Some(own.clone()))
                    .send()
                    .await
                {
                    Ok(_) => Ok(Appended::Committed),
                    Err(e) => match reasons_of(&e) {
                        Some(r) => Ok(Appended::Refused(
                            r.into_iter().map(Option::unwrap_or_default).collect(),
                        )),
                        None => Err(unavailable(e)),
                    },
                };
            };
            let mut actions = own.clone();
            actions.extend(self.chunk_actions(&pk, chunk, &item)?);
            match self
                .client
                .transact_write_items()
                .set_transact_items(Some(actions))
                .send()
                .await
            {
                Ok(_) => return Ok(Appended::Committed),
                Err(e) => {
                    let Some(reasons) = reasons_of(&e) else {
                        return Err(unavailable(e));
                    };
                    let codes: Vec<Option<&str>> = reasons.iter().map(Option::as_deref).collect();
                    match chunk.cancelled(own.len(), &codes) {
                        Cancelled::HeadMoved => {}
                        Cancelled::Stored(_) => known = true,
                        Cancelled::Other => {
                            return Ok(Appended::Refused(
                                reasons.into_iter().map(Option::unwrap_or_default).collect(),
                            ));
                        }
                    }
                }
            }
        }
        Err(StoreError::Unavailable(
            "the shard head kept moving under the append".into(),
        ))
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// The reasons of a cancelled transaction, and for a throttle the sentence that names the table's service (issue 1525).
fn cancelled_words(reasons: &[String]) -> String {
    let codes = reasons.join(", ");
    match reasons.iter().any(|c| is_throttle_code(c)) {
        true => format!("{codes}; {}", asked_to_slow_down("DynamoDB")),
        false => codes,
    }
}

/// A cancelled transaction's reasons read as today: a failed condition is `Conflict`, anything else is unavailable.
fn refused_result(reasons: &[String]) -> Result<(), StoreError> {
    if reasons.iter().any(|c| c == "ConditionalCheckFailed") {
        Err(StoreError::Conflict)
    } else {
        Err(StoreError::Unavailable(format!(
            "the transaction was cancelled: {}",
            cancelled_words(reasons)
        )))
    }
}
