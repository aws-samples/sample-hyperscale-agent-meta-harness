//! The ledger: every change to a message of the user, as a pure rule applied to what was read and written back in one transaction.
//!
//! Every operation has the same shape. It reads the control item `MSGCTL` of the run (and the message items it will change), applies a rule
//! to copies, and writes the copies in one transaction that carries two conditions: the control item still has the version that was read,
//! and each message item still has the version and state that were read. When another request wrote in between, a condition fails, nothing
//! is written, and the operation starts again from the read. So a withdrawal and a claim of the same message cannot both succeed (the one
//! that writes second finds the version changed and reads the message in its new state), and neither can a late message and the seal: the
//! seal closes admission in the same write that checked nothing was pending, and an admission writes the control item too.

use crate::error::{LedgerError, Refusal};
use crate::fate::{
    Event, Fate, Seen, apply, bad_attributes, bad_state, cut, decide, interrupts_again, settle,
};
use crate::table::{Cond, Item, PK, SK, Table, TableError, WriteOp, diff};
use harness_protocol::common::is_ulid;
use harness_protocol::messages::{
    Admission, ClaimRefusal, ClaimResponse, ClaimedMessage, DeliveredMessage,
    GENERATION_CLOCK_SKEW_MS, HistoryResponse, MAX_CLAIM_BATCH, MAX_HISTORY_TEXT_BYTES,
    MAX_OUTSTANDING_MESSAGES, MAX_OWNER_ADMISSIONS_PER_MINUTE, MAX_RETIRED_GENERATIONS,
    MAX_RUN_ADMISSIONS_PER_MINUTE, MAX_RUN_MESSAGE_BYTES, MAX_RUN_MESSAGES, MessageCtlItem,
    MessageItem, MessageMode, MessageNotice, MessageOutcome, MessageState, MessageStep,
    MessageView, MessagesPage, OWNER_RATE_TTL_S, OpenMessage, OutcomeResponse, OwnerRateItem,
    RejectReason, SealMode, SealResponse, SendMessageRequest, SendOutcome, SessionAck,
    UnconfirmedMessage, bound_history_with, validate_send,
};
use harness_protocol::store::{Key, Keyed, keys};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

/// How many times an operation starts over when another request wrote in between.
const ATTEMPTS: usize = 8;
/// Longest session id (the engine's own id) the ledger stores.
const MAX_EPOCH_CHARS: usize = 256;

pub trait Clock: Send + Sync {
    /// Unix seconds.
    fn unix(&self) -> i64;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    }
}

/// A clock a test moves.
#[derive(Clone, Debug, Default)]
pub struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    pub fn at(unix: i64) -> Self {
        Self(Arc::new(AtomicI64::new(unix)))
    }
    pub fn set(&self, unix: i64) {
        self.0.store(unix, Ordering::SeqCst);
    }
    pub fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn unix(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// One reading of the clock, in the two forms the ledger needs.
#[derive(Clone, Debug)]
pub struct Now {
    pub unix: i64,
    pub rfc3339: String,
}

impl Now {
    pub fn at(unix: i64) -> Self {
        Self {
            unix,
            rfc3339: rfc3339(unix),
        }
    }

    /// The clock minute (Unix minutes).
    pub fn minute(&self) -> u64 {
        u64::try_from(self.unix.max(0)).unwrap_or(0) / 60
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds, 1970 for a negative number.
pub fn rfc3339(unix: i64) -> String {
    harness_protocol::common::rfc3339_of_unix(unix.max(0))
}

/// What a send stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admitted {
    pub outcome: SendOutcome,
    pub message: MessageView,
}

/// Why admission is closed from outside agentd.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// The run is finishing: pending and held messages end `rejected` (`run-sealed`), a dispatching one becomes `delivery-unknown`.
    Finalize,
    /// The user stopped the run: pending and held messages end `rejected` (`run-cancelled`); a dispatching one is left to agentd.
    Cancel,
}

/// What a close did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Closed {
    pub rejected: u32,
    pub delivery_unknown: u32,
    pub watermark: u32,
    /// The control item listed other messages as open than the message items say were open, and the close settled them from the items
    /// (only a finalize does that).
    pub repaired: bool,
}

/// Issue 1507: the `detail` of a message sent as `now` that waits between two sessions as a `next` one, where the user reads it. The first
/// claim of the next session makes it `now` again ([`Ledger::claim`]). `ham_core::messages::wants_interrupt` reads its first words.
pub const INTERRUPT_WISH: &str = "sent to interrupt: it goes out in the first prompt of the run's next session, or interrupts that prompt";

/// Issue 1507: the `detail` of a message sent as `now` whose claim the worker gave back: it goes on as a `next` one in this session, and a
/// start of a later session makes it [`INTERRUPT_WISH`].
pub(crate) const INTERRUPT_GIVEN_BACK: &str =
    "given back after it was sent to interrupt; it goes out after the turn";

/// Whether a waiting message was sent as `now`.
pub(crate) fn is_wish(detail: Option<&str>) -> bool {
    matches!(detail, Some(INTERRUPT_WISH | INTERRUPT_GIVEN_BACK))
}

/// Issue 1507: what the start of a later session of a run did ([`Ledger::next_session`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NextSession {
    /// The run takes messages and no worker holds it: the next worker that reports its session takes what waits.
    Ready {
        /// A seal of a session before was opened.
        opened: bool,
        /// The messages that wait for the next session, in the order they were admitted.
        waiting: Vec<String>,
        /// Messages the worker before had claimed and never answered for (`delivery-unknown`).
        delivery_unknown: u32,
    },
    /// The run is over or the user stopped it: nothing was changed.
    RunOver,
    /// Another worker reported itself since the caller looked: the session has started, and nothing was changed.
    NewerWorker,
}

/// How a control item lists `m`, if it does not list it the way `m` is: an open message is listed in its state and session, a settled one
/// is not listed.
fn disagreement(ctl: &MessageCtlItem, m: &MessageItem) -> Option<String> {
    match (m.state.is_open(), ctl.find(&m.message_id)) {
        (true, Some(o)) if o.state == m.state && o.epoch == m.epoch => None,
        (true, Some(o)) => Some(format!(
            "the control item lists message {} as {} in {:?} and the message is {} in {:?}",
            m.message_id,
            o.state.word(),
            o.epoch,
            m.state.word(),
            m.epoch
        )),
        (true, None) => Some(format!(
            "message {} is {} and the control item does not list it",
            m.message_id,
            m.state.word()
        )),
        (false, Some(o)) => Some(format!(
            "the control item lists message {} as {} and the message is {}",
            m.message_id,
            o.state.word(),
            m.state.word()
        )),
        (false, None) => None,
    }
}

/// The time of a ULID in Unix milliseconds (its first 10 characters, Crockford base 32).
fn ulid_ms(s: &str) -> Option<u64> {
    let mut v: u64 = 0;
    for c in s.bytes().take(10) {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'A'..=b'H' => c - b'A' + 10,
            b'J'..=b'K' => c - b'J' + 18,
            b'M'..=b'N' => c - b'M' + 20,
            b'P'..=b'T' => c - b'P' + 22,
            b'V'..=b'Z' => c - b'V' + 27,
            _ => return None,
        };
        v = v.checked_mul(32)?.checked_add(u64::from(d))?;
    }
    Some(v)
}

fn open_entry(m: &MessageItem) -> OpenMessage {
    OpenMessage {
        message_id: m.message_id.clone(),
        seq: m.seq,
        mode: m.mode,
        state: m.state,
        epoch: m.epoch.clone(),
        bytes: u32::try_from(m.text.len()).unwrap_or(u32::MAX),
        accepted_at: m.accepted_at.clone(),
    }
}

#[derive(Debug)]
pub struct Ledger<T, C = SystemClock> {
    table: T,
    clock: C,
}

impl<T: Table> Ledger<T, SystemClock> {
    pub fn new(table: T) -> Self {
        Self {
            table,
            clock: SystemClock,
        }
    }
}

/// How the error of a stored item that is wrong begins; a store that does not answer says something else.
const CORRUPT: &str = "a stored message item cannot be read: ";

fn corrupt(what: impl std::fmt::Display) -> LedgerError {
    LedgerError::Unavailable(format!("{CORRUPT}{what}"))
}

fn is_corrupt(e: &LedgerError) -> bool {
    matches!(e, LedgerError::Unavailable(why) if why.starts_with(CORRUPT))
}

fn to_item<K: Serialize + Keyed>(k: &K) -> Result<Item, LedgerError> {
    let Key { pk, sk } = k.key();
    let Value::Object(mut m) = serde_json::to_value(k).map_err(corrupt)? else {
        return Err(corrupt("an item is not an object"));
    };
    m.insert(PK.into(), Value::String(pk));
    m.insert(SK.into(), Value::String(sk));
    Ok(m)
}

/// The error names the item by its key. serde's own words can quote the value they refuse, which is the user's text or the engine's (issue
/// 1510), so they are left out.
fn from_item<K: DeserializeOwned>(i: Item) -> Result<K, LedgerError> {
    let part = |a: &str| i.get(a).and_then(Value::as_str).unwrap_or_default();
    let key = format!("{}/{}", part(PK), part(SK));
    serde_json::from_value(Value::Object(i))
        .map_err(|_| corrupt(format!("{key} is not of the form this build reads")))
}

/// Issue 1510: the `detail` of a message whose stored item cannot be read, in the list the user reads ([`Ledger::list`]).
pub const UNREADABLE_DETAIL: &str = "the stored record of this message cannot be read";

/// Issue 1510: one stored message item as a reader finds it. A bad one costs its own message and no other.
enum Stored {
    Good(Box<MessageItem>),
    /// The item is not of the form this build reads: its attributes as the table holds them.
    Bad(Item),
}

fn stored(i: Item) -> Stored {
    match serde_json::from_value(Value::Object(i.clone())) {
        Ok(m) => Stored::Good(Box::new(m)),
        Err(_) => Stored::Bad(i),
    }
}

/// The id of the message a stored item belongs to, from its key, which no writer changes.
fn id_of(i: &Item) -> String {
    let sk = i.get(SK).and_then(Value::as_str).unwrap_or_default();
    sk.strip_prefix(keys::MESSAGE_PREFIX)
        .unwrap_or(sk)
        .to_string()
}

/// Issue 1510: the bad items one operation met: each is one log line with its key and never its content, however often the operation reads
/// it.
struct Skipped<'a> {
    run_id: &'a str,
    op: &'static str,
    ids: HashSet<String>,
}

impl<'a> Skipped<'a> {
    fn by(op: &'static str, run_id: &'a str) -> Self {
        Self {
            run_id,
            op,
            ids: HashSet::new(),
        }
    }

    fn note(&mut self, message_id: &str) {
        if self.ids.insert(message_id.to_string()) {
            let key = format!(
                "{}/{}",
                keys::run_pk(self.run_id),
                keys::message_sk(message_id)
            );
            println!(
                "{}",
                json!({"warning": "message-item-unreadable", "op": self.op, "key": key})
            );
        }
    }
}

/// The owner's view of a message whose item cannot be read: what is legible of it, and an end. It is `failed` with [`UNREADABLE_DETAIL`],
/// because nothing can send it; one a worker took stays `dispatching` while that worker holds the open run and is `delivery-unknown` after it.
/// Without a state that can be read, the worker the item names says that it was taken. An end the stored state names stands. `before` is the
/// `seq` of the item before it, for one whose own cannot be read.
fn unreadable_view(i: &Item, ctl: &MessageCtlItem, before: u32) -> MessageView {
    let id = id_of(i);
    let text = |a: &str| i.get(a).and_then(Value::as_str).map(str::to_string);
    let number = |a: &str| i.get(a).and_then(Value::as_u64)?.try_into().ok();
    // One that left the list without a legible state had been taken when a worker is named on it.
    let state = match bad_state(i, &id, ctl) {
        None if i.contains_key("claimedBy") => MessageState::DeliveryUnknown,
        None | Some(MessageState::Pending | MessageState::Held) => MessageState::Failed,
        Some(state) => state,
    };
    let listed = ctl.find(&id);
    let accepted_at = text("acceptedAt")
        .or_else(|| listed.map(|o| o.accepted_at.clone()))
        .unwrap_or_default();
    MessageView {
        seq: number("seq")
            .or_else(|| listed.map(|o| o.seq))
            .unwrap_or(before),
        mode: listed.map_or(MessageMode::Next, |o| o.mode),
        state,
        text: text("text").unwrap_or_default(),
        epoch: text("epoch"),
        epoch_no: number("epochNo").unwrap_or(0),
        reason: i
            .get("reason")
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        // On a delivered message a detail says that it was never read, so only a stored one stands there.
        detail: match state {
            MessageState::Failed | MessageState::DeliveryUnknown => {
                Some(UNREADABLE_DETAIL.to_string())
            }
            MessageState::Delivered => text("detail"),
            _ => None,
        },
        delivered_turn: number("deliveredTurn"),
        confirms: None,
        superseded_by: None,
        updated_at: text("updatedAt").unwrap_or_else(|| accepted_at.clone()),
        accepted_at,
        history: Vec::new(),
        fetch_stage: None,
        acting_principal_arn: text("principalArn"),
        check: None,
        message_id: id,
    }
}

/// The write of an outcome into item `i`, which cannot be read (issue 1515): the attributes `set` and nothing else, so what cannot be read stays for whoever repairs it. It holds only
/// while the legible state and version are the ones that were read; the control item's version guards the rest. `None`: nothing to write.
fn unreadable_write(i: &Item, mut set: Item, now: &Now) -> Option<WriteOp> {
    if set.is_empty() {
        return None;
    }
    let key = |a: &str| i.get(a).and_then(Value::as_str).map(str::to_string);
    let mut holds = vec![Cond::Exists(PK)];
    if let Some(v) = i.get("version").and_then(Value::as_u64) {
        holds.push(Cond::Eq("version", json!(v)));
        set.insert("version".into(), json!(v + 1));
    }
    if let Some(state) = i.get("state").filter(|v| v.is_string()) {
        holds.push(Cond::Eq("state", state.clone()));
    }
    // The wish of a message that waited is over with the wait ([`apply`]).
    let wish = !set.contains_key("detail") && is_wish(i.get("detail").and_then(Value::as_str));
    set.insert("updatedAt".into(), json!(now.rfc3339));
    Some(WriteOp::Update {
        pk: key(PK)?,
        sk: key(SK)?,
        set,
        remove: wish.then(|| "detail".to_string()).into_iter().collect(),
        cond: Some(Cond::And(holds)),
    })
}

fn state_value(s: MessageState) -> Value {
    json!(s.word())
}

/// Puts an incarnation of agentd on the list of the ones the run has replaced (the oldest drop out).
fn retire(ctl: &mut MessageCtlItem, generation: String) {
    ctl.retired.push(generation);
    while ctl.retired.len() > MAX_RETIRED_GENERATIONS {
        ctl.retired.remove(0);
    }
}

/// Issue 1507: the run is active and the user has not stopped it, as a condition on its Run item.
fn run_goes_on() -> Cond {
    Cond::And(vec![
        Cond::Exists(PK),
        Cond::Eq("status", json!("active")),
        Cond::NotExists("cancelRequestedAt"),
    ])
}

/// agentd's incarnation and session as the ledger checks them for a claim or a seal.
fn fence((ctl, existed): &ReadCtl, generation: &str, epoch: &str) -> Result<(), Refusal> {
    // Issue 1507: between two sessions no worker holds the run; the one before is retired and hears so.
    if ctl.retired.iter().any(|g| g == generation) {
        return Err(Refusal::StaleGeneration);
    }
    if !*existed || ctl.generation.is_none() {
        return Err(Refusal::NoSession);
    }
    if ctl.generation.as_deref() != Some(generation) {
        return Err(Refusal::StaleGeneration);
    }
    if ctl.epoch.as_deref() != Some(epoch) {
        return Err(Refusal::StaleEpoch);
    }
    Ok(())
}

fn check_ids(generation: &str, epoch: &str) -> Result<(), Refusal> {
    if !is_ulid(generation) {
        return Err(Refusal::BadInput(
            "generation must be a ULID made when agentd started".into(),
        ));
    }
    if epoch.trim().is_empty() || epoch.chars().count() > MAX_EPOCH_CHARS {
        return Err(Refusal::BadInput(format!(
            "epoch is the engine's session id (1 to {MAX_EPOCH_CHARS} characters)"
        )));
    }
    Ok(())
}

/// The control item as an operation read it, and whether it was there.
type ReadCtl = (MessageCtlItem, bool);

impl<T: Table, C: Clock> Ledger<T, C> {
    pub fn with_clock(table: T, clock: C) -> Self {
        Self { table, clock }
    }

    pub fn table(&self) -> &T {
        &self.table
    }

    fn now(&self) -> Now {
        Now::at(self.clock.unix())
    }

    async fn load_ctl(&self, run_id: &str) -> Result<ReadCtl, LedgerError> {
        match self
            .table
            .get(&keys::run_pk(run_id), keys::MESSAGE_CTL)
            .await?
        {
            Some(i) => Ok((from_item(i)?, true)),
            None => Ok((MessageCtlItem::new(run_id), false)),
        }
    }

    async fn load_message(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<MessageItem>, LedgerError> {
        self.table
            .get(&keys::run_pk(run_id), &keys::message_sk(message_id))
            .await?
            .map(from_item)
            .transpose()
    }

    /// [`Self::load_message`] for an operation that goes on without a message whose item cannot be read (issue 1510).
    async fn read_message(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<Stored>, LedgerError> {
        let item = self
            .table
            .get(&keys::run_pk(run_id), &keys::message_sk(message_id))
            .await?;
        Ok(item.map(stored))
    }

    /// `Ok` when the control item is no longer the version that was read: an ordinary transition happened between the two reads, so the caller
    /// reads again. The fault when nothing changed: the control item and the message disagree for good.
    async fn differs(
        &self,
        run_id: &str,
        ctl_read: &MessageCtlItem,
        what: String,
    ) -> Result<(), LedgerError> {
        let (now, _) = self.load_ctl(run_id).await?;
        if now.version == ctl_read.version {
            return Err(corrupt(what));
        }
        Ok(())
    }

    /// The state of the message `id` that a claim names: what the list says, else its item. `None`: read again.
    async fn state_of(
        &self,
        run_id: &str,
        ctl: &MessageCtlItem,
        id: &str,
        skipped: &mut Skipped<'_>,
    ) -> Result<Option<MessageState>, LedgerError> {
        let what = match ctl.find(id) {
            Some(o) if o.state == MessageState::Pending && o.epoch != ctl.epoch => format!(
                "the control item lists message {id} as pending in {:?} and the session is {:?}",
                o.epoch, ctl.epoch
            ),
            Some(o) => return Ok(Some(o.state)),
            None => match self.read_message(run_id, id).await? {
                // Issue 1541: one that waits and is not listed was sent after the list was read, or the list lost it: no claim takes that one.
                Some(Stored::Good(m)) => {
                    let sent_since = m.state == MessageState::Pending
                        && self.load_ctl(run_id).await?.0.version != ctl.version;
                    return Ok((!sent_since).then_some(m.state));
                }
                Some(Stored::Bad(_)) => {
                    skipped.note(id);
                    return Ok(Some(MessageState::Failed));
                }
                None => return Err(Refusal::NotFound.into()),
            },
        };
        self.differs(run_id, ctl, what).await?;
        Ok(None)
    }

    /// The items of the messages `ctl` lists as open that `wanted` names, each in the state and session it is listed in. One that cannot be
    /// read is left out and noted in `skipped` (issue 1510). `None`: read again.
    async fn load_open(
        &self,
        run_id: &str,
        ctl: &MessageCtlItem,
        wanted: impl Fn(&OpenMessage) -> bool,
        skipped: &mut Skipped<'_>,
    ) -> Result<Option<Vec<MessageItem>>, LedgerError> {
        let mut out = Vec::with_capacity(ctl.open.len());
        for o in ctl.open.iter().filter(|o| wanted(o)) {
            // The control item and the message are written in one transaction, so they agree. When they do not, something else wrote
            // one of them; acting on either would be a guess.
            let what = match self.read_message(run_id, &o.message_id).await? {
                Some(Stored::Good(m)) => match disagreement(ctl, &m) {
                    None => {
                        out.push(*m);
                        continue;
                    }
                    Some(what) => what,
                },
                Some(Stored::Bad(_)) => {
                    skipped.note(&o.message_id);
                    continue;
                }
                None => format!(
                    "the control item lists message {} and it does not exist",
                    o.message_id
                ),
            };
            self.differs(run_id, ctl, what).await?;
            return Ok(None);
        }
        Ok(Some(out))
    }

    /// The open messages as the message items say, and the control item with its list made to match: what a finalize settles from, because
    /// it has to end the run whatever the list says. One consistent query of the run's messages (at most 100 items). With `skipped` an item
    /// that cannot be read is left out of both and noted (issue 1510); without it, it is an error.
    async fn repair_open(
        &self,
        run_id: &str,
        ctl_old: &MessageCtlItem,
        mut skipped: Option<&mut Skipped<'_>>,
    ) -> Result<(MessageCtlItem, Vec<MessageItem>), LedgerError> {
        let items = self
            .table
            .query(&keys::run_pk(run_id), keys::MESSAGE_PREFIX)
            .await?;
        let mut open: Vec<MessageItem> = Vec::with_capacity(items.len());
        for i in items {
            match (stored(i), skipped.as_deref_mut()) {
                (Stored::Good(m), _) => open.push(*m),
                (Stored::Bad(i), Some(s)) => s.note(&id_of(&i)),
                (Stored::Bad(i), None) => open.push(from_item(i)?),
            }
        }
        open.retain(|m| m.state.is_open());
        open.sort_by_key(|m| m.seq);
        let mut ctl = ctl_old.clone();
        ctl.open = open.iter().map(open_entry).collect();
        Ok((ctl, open))
    }

    /// Writes `ctl`, the message items `msgs` (each as read and as it will be written) and `extra` in one transaction. `false`: another request
    /// wrote in between, so read again.
    async fn commit(
        &self,
        (ctl_old, existed): &ReadCtl,
        mut ctl: MessageCtlItem,
        msgs: Vec<(MessageItem, MessageItem)>,
        extra: Vec<WriteOp>,
        round: usize,
    ) -> Result<bool, LedgerError> {
        let mut ops = Vec::with_capacity(1 + msgs.len() + extra.len());
        ctl.version = ctl_old.version + 1;
        let new_item = to_item(&ctl)?;
        let ctl_key = ctl.key();
        if *existed {
            let (set, remove) = diff(&to_item(ctl_old)?, &new_item);
            ops.push(WriteOp::Update {
                pk: ctl_key.pk,
                sk: ctl_key.sk,
                set,
                remove,
                cond: Some(Cond::And(vec![
                    Cond::Exists(PK),
                    Cond::Eq("version", json!(ctl_old.version)),
                ])),
            });
        } else {
            // The first write of the control item is an update that creates it, guarded so it cannot replace one: worker-api and
            // run-session hold `dynamodb:UpdateItem` and not `PutItem` on this partition.
            let (set, remove) = diff(&Item::new(), &new_item);
            ops.push(WriteOp::Update {
                pk: ctl_key.pk,
                sk: ctl_key.sk,
                set,
                remove,
                cond: Some(Cond::NotExists(PK)),
            });
        }
        for (old, mut new) in msgs {
            new.version = old.version + 1;
            let (set, remove) = diff(&to_item(&old)?, &to_item(&new)?);
            let k = new.key();
            ops.push(WriteOp::Update {
                pk: k.pk,
                sk: k.sk,
                set,
                remove,
                cond: Some(Cond::And(vec![
                    Cond::Exists(PK),
                    Cond::Eq("version", json!(old.version)),
                    Cond::Eq("state", state_value(old.state)),
                ])),
            });
        }
        ops.extend(extra);
        match self.table.transact(ops).await {
            Ok(()) => Ok(true),
            Err(TableError::ConditionFailed { .. }) => Ok(false),
            Err(TableError::Contended(_)) => {
                let ms = 20u64 * (round as u64 + 1);
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn contended() -> LedgerError {
        LedgerError::Unavailable(
            "too many requests changed the run's messages at once; retry".to_string(),
        )
    }

    // ---- reads ------------------------------------------------------------------------------------------------------

    /// Issue 1393: one message of the run as it is stored, with every member the owner's view leaves out (the staged branch). One read; it
    /// writes nothing.
    pub async fn message_item(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<MessageItem>, LedgerError> {
        self.load_message(run_id, message_id).await
    }

    /// One message of the run.
    pub async fn get_message(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<MessageView>, LedgerError> {
        Ok(self
            .load_message(run_id, message_id)
            .await?
            .map(|m| m.view()))
    }

    /// Issue 1510: when the run was closed to messages (RFC 3339 UTC, to the second); `None` while it is open. One read of the control item.
    pub async fn closed_at(&self, run_id: &str) -> Result<Option<String>, LedgerError> {
        Ok(self.load_ctl(run_id).await?.0.closed_at)
    }

    /// Every message of the run in the order it was admitted, with the session and the admission state. A message whose item cannot be read
    /// is listed as one that was not sent ([`UNREADABLE_DETAIL`], issue 1510), beside the others; a list that is read again and again writes
    /// no log line for it.
    pub async fn list(&self, run_id: &str) -> Result<MessagesPage, LedgerError> {
        let (ctl, _) = self.load_ctl(run_id).await?;
        let items = self
            .table
            .query(&keys::run_pk(run_id), keys::MESSAGE_PREFIX)
            .await?;
        let mut messages: Vec<MessageView> = Vec::with_capacity(items.len());
        for i in items {
            let before = messages.last().map_or(0, |m| m.seq);
            messages.push(match stored(i) {
                Stored::Good(m) => m.view(),
                Stored::Bad(i) => unreadable_view(&i, &ctl, before),
            });
        }
        messages.sort_by_key(|m| m.seq);
        Ok(MessagesPage {
            run_id: run_id.to_string(),
            messages,
            admission: ctl.admission,
            epoch: ctl.epoch.clone(),
            epoch_no: ctl.epoch_no,
            watermark: ctl.seq,
        })
    }

    /// The messages of the run that were delivered to an engine: what a later session of the run is told the user said. Each
    /// text is the one that was stored when the user sent the message; the order is the order the messages were admitted in; the answer
    /// stays within [`MAX_HISTORY_TEXT_BYTES`] ([`bound_history_with`]: whole messages, the oldest cut first and counted).
    ///
    /// Only the state `delivered` counts as delivered, and only when the run did not mark the message not read. A delivered message
    /// the run marked not read (`MessageOutcome::NotRead`, its `detail`; issue 1325), and a message that was handed to a worker and
    /// has no report of its delivery (`dispatching`, or `delivery-unknown` once the session after it has reported itself or the run
    /// closed), may have reached an engine unread: the answer names it apart, as unconfirmed, with its stored text, and leaves it out
    /// of `messages`. A message that is pending or held is still to be delivered or confirmed, and one that was withdrawn, rejected,
    /// superseded or failed reached no engine: these are in neither part.
    ///
    /// A message whose item cannot be read is left out and logged by its key (issue 1515): a later session is told the others.
    ///
    /// One query of the run's message items. It writes nothing and takes no generation and no session, so it moves no message, makes no
    /// control item and replaces no incarnation of agentd.
    pub async fn delivered(&self, run_id: &str) -> Result<HistoryResponse, LedgerError> {
        let items = self
            .table
            .query(&keys::run_pk(run_id), keys::MESSAGE_PREFIX)
            .await?;
        let mut skipped = Skipped::by("history", run_id);
        let mut messages: Vec<MessageItem> = Vec::with_capacity(items.len());
        for i in items {
            match stored(i) {
                Stored::Good(m) => messages.push(*m),
                Stored::Bad(i) => skipped.note(&id_of(&i)),
            }
        }
        messages.sort_by_key(|m| m.seq);
        let mut delivered = Vec::new();
        let mut unconfirmed = Vec::new();
        for m in messages {
            match m.state {
                // Issue 1325: a delivered message the run named not read (`MessageOutcome::NotRead`, its `detail`) is told to a later
                // session as one whose delivery is not confirmed, so the user's words stay and are not taken for read.
                // Issue 1354: a message taken as a check result was sent to no engine: no later session is told it.
                MessageState::Delivered if m.check.is_some() && m.delivered_turn.is_none() => {}
                MessageState::Delivered if m.detail.is_some() => {
                    unconfirmed.push(UnconfirmedMessage {
                        message_id: m.message_id,
                        seq: m.seq,
                        text: m.text,
                    });
                }
                MessageState::Delivered => delivered.push(DeliveredMessage {
                    message_id: m.message_id,
                    seq: m.seq,
                    delivered_turn: m.delivered_turn,
                    text: m.text,
                }),
                MessageState::Dispatching | MessageState::DeliveryUnknown => {
                    unconfirmed.push(UnconfirmedMessage {
                        message_id: m.message_id,
                        seq: m.seq,
                        text: m.text,
                    });
                }
                MessageState::Pending
                | MessageState::Held
                | MessageState::Withdrawn
                | MessageState::Rejected
                | MessageState::Superseded
                | MessageState::Failed => {}
            }
        }
        Ok(bound_history_with(
            delivered,
            unconfirmed,
            MAX_HISTORY_TEXT_BYTES,
        ))
    }

    /// The notices agentd is handed: the pending messages of the current session, in the order claims take them. One read of one item.
    pub async fn notices(&self, run_id: &str) -> Result<Vec<MessageNotice>, LedgerError> {
        let (ctl, existed) = self.load_ctl(run_id).await?;
        if !existed {
            return Ok(Vec::new());
        }
        Ok(eligible(&ctl)
            .into_iter()
            .map(OpenMessage::notice)
            .collect())
    }

    // ---- the owner's calls ------------------------------------------------------------------------------------------

    /// Admits a message: one transaction writes the message, the control item (a new count, the new `seq`, the rate window) and the owner's
    /// counter, and, for a confirmation, supersedes the held original. An id that was admitted before returns the stored message when the
    /// payload is the same and is refused when it is not.
    pub async fn admit(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
    ) -> Result<Admitted, LedgerError> {
        self.admit_staged(run_id, principal, req, None).await
    }

    /// Protocol 1.90.0 (issue 1393): [`Self::admit`] of a message whose branch (`fetchBranch`) the repo-gateway staged before the admission:
    /// the stored message carries `staged`, and each claim of it hands it to agentd. A retry of an admitted id returns the stored message, as
    /// [`Self::admit`] does, and keeps the branch it was stored with.
    pub async fn admit_staged(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
        staged: Option<harness_protocol::messages::StagedMessageBranch>,
    ) -> Result<Admitted, LedgerError> {
        self.admit_with_stage(run_id, principal, req, staged, None)
            .await
    }

    /// Protocol 1.90.0 (issue 1393): [`Self::admit_staged`] of a message whose branch is staged off the request
    /// path: the stored message carries `stage` (pending, or failed when the stage could not be asked for), the owner's view and each claim
    /// carry it, and agentd reads the object at its key when it takes the message. The admission is the one conditional write keyed by the
    /// message id; a retry of an admitted id returns the stored message with the stage it was stored with.
    pub async fn admit_with_stage(
        &self,
        run_id: &str,
        principal: &str,
        req: &SendMessageRequest,
        staged: Option<harness_protocol::messages::StagedMessageBranch>,
        stage: Option<harness_protocol::messages::MessageFetchStage>,
    ) -> Result<Admitted, LedgerError> {
        validate_send(req).map_err(|e| Refusal::BadInput(e.to_string()))?;
        let sha = req.payload_sha256();
        for round in 0..ATTEMPTS {
            let now = self.now();
            if let Some(m) = self.load_message(run_id, &req.message_id).await? {
                if m.principal_arn != principal {
                    return Err(Refusal::NotFound.into());
                }
                if m.payload_sha256 != sha {
                    return Err(Refusal::IdempotencyConflict.into());
                }
                return Ok(Admitted {
                    outcome: SendOutcome::AlreadyAccepted,
                    message: m.view(),
                });
            }
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            if ctl_old.admission == Admission::Closed {
                return Err(Refusal::RunSealed(ctl_old.closed_reason).into());
            }
            let mut ctl = ctl_old.clone();
            // A confirmation replaces a held (or unknown) message, once, and only for the session the user was shown.
            let mut original = Vec::new();
            if let Some(c) = &req.confirms {
                let Some(orig) = self.load_message(run_id, &c.message_id).await? else {
                    return Err(Refusal::NotFound.into());
                };
                if orig.principal_arn != principal {
                    return Err(Refusal::NotFound.into());
                }
                if let Some(what) = disagreement(ctl_old, &orig) {
                    self.differs(run_id, ctl_old, what).await?;
                    continue;
                }
                let fate = decide(&Seen::of(&orig, ctl_old), &Event::Confirm, ctl_old)?;
                if ctl.epoch.as_deref() != Some(c.epoch.as_str()) {
                    return Err(Refusal::EpochChanged.into());
                }
                if orig.text != req.text || orig.mode != req.mode {
                    return Err(Refusal::ConfirmMismatch.into());
                }
                let mut next = orig.clone();
                next.superseded_by = Some(req.message_id.clone());
                apply(&mut next, &mut ctl, fate, &now);
                original.push((orig, next));
            }
            // The budget counts the bytes the text takes inside JSON, which is what the list of the run answers with. Issue 1354:
            // a check result counts with its JSON.
            let bytes = harness_protocol::direct::json_len(&req.text)
                + req.check.as_ref().map_or(0, |c| c.canonical_json().len());
            if ctl.seq >= MAX_RUN_MESSAGES {
                return Err(Refusal::RunLimit(format!(
                    "this run has taken {MAX_RUN_MESSAGES} messages; start a follow-up run"
                ))
                .into());
            }
            if ctl.bytes_total + bytes as u64 > MAX_RUN_MESSAGE_BYTES {
                return Err(Refusal::RunLimit(format!(
                    "this run has taken {} KiB of messages; start a follow-up run",
                    MAX_RUN_MESSAGE_BYTES / 1024
                ))
                .into());
            }
            if ctl.outstanding() + 1 > MAX_OUTSTANDING_MESSAGES {
                return Err(Refusal::TooManyPending.into());
            }
            let minute = now.minute();
            let run_count = if ctl.rate_minute == minute {
                ctl.rate_count
            } else {
                0
            };
            if run_count + 1 > MAX_RUN_ADMISSIONS_PER_MINUTE {
                return Err(Refusal::RateLimited("run").into());
            }
            let owner_old = self
                .table
                .get(
                    &keys::owner_rate_pk(principal),
                    &keys::owner_rate_sk(minute),
                )
                .await?
                .map(from_item::<OwnerRateItem>)
                .transpose()?;
            let owner_count = owner_old.as_ref().map_or(0, |r| r.count);
            if owner_count + 1 > MAX_OWNER_ADMISSIONS_PER_MINUTE {
                return Err(Refusal::RateLimited("owner").into());
            }
            let seq = ctl.seq + 1;
            // Issue 1507: between two sessions there is no turn to interrupt: the message waits for the next session as a `next` one, and one
            // sent as `now` keeps that wish.
            let between = ctl.epoch.is_none() && ctl.epoch_no > 0;
            let mode = if between { MessageMode::Next } else { req.mode };
            let wish = between && req.mode == MessageMode::Now;
            let item = MessageItem {
                run_id: run_id.to_string(),
                message_id: req.message_id.clone(),
                seq,
                principal_arn: principal.to_string(),
                text: req.text.clone(),
                mode,
                epoch: ctl.epoch.clone(),
                epoch_no: ctl.epoch_no,
                state: MessageState::Pending,
                reason: None,
                detail: wish.then(|| INTERRUPT_WISH.to_string()),
                delivered_turn: None,
                confirms: req.confirms.as_ref().map(|c| c.message_id.clone()),
                superseded_by: None,
                claimed_by: None,
                attempt: 0,
                payload_sha256: sha.clone(),
                accepted_at: now.rfc3339.clone(),
                updated_at: now.rfc3339.clone(),
                history: vec![MessageStep {
                    state: MessageState::Pending,
                    at: now.rfc3339.clone(),
                    reason: None,
                    turn: None,
                }],
                version: 1,
                fetch_branch: staged.clone(),
                fetch_stage: stage.clone(),
                check: req.check.clone(),
            };
            ctl.seq = seq;
            ctl.bytes_total += bytes as u64;
            ctl.rate_minute = minute;
            ctl.rate_count = run_count + 1;
            ctl.open.push(OpenMessage {
                message_id: item.message_id.clone(),
                seq,
                mode: item.mode,
                state: MessageState::Pending,
                epoch: item.epoch.clone(),
                bytes: u32::try_from(bytes).unwrap_or(u32::MAX),
                accepted_at: now.rfc3339.clone(),
            });
            let rate = OwnerRateItem {
                principal_arn: principal.to_string(),
                minute,
                count: owner_count + 1,
                ttl: (minute + 1) * 60 + OWNER_RATE_TTL_S,
            };
            let rate_cond = if owner_old.is_some() {
                Cond::Eq("count", json!(owner_count))
            } else {
                Cond::NotExists(PK)
            };
            let extra = vec![
                WriteOp::Put {
                    item: to_item(&item)?,
                    cond: Some(Cond::NotExists(PK)),
                },
                WriteOp::Put {
                    item: to_item(&rate)?,
                    cond: Some(rate_cond),
                },
            ];
            let view = item.view();
            if self.commit(&read, ctl, original, extra, round).await? {
                return Ok(Admitted {
                    outcome: SendOutcome::Accepted,
                    message: view,
                });
            }
        }
        Err(Self::contended())
    }

    /// Withdraws a message nobody has claimed (pending or held). A withdrawn message is withdrawn again without a write.
    pub async fn withdraw(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<MessageView, LedgerError> {
        for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            let Some(old) = self.load_message(run_id, message_id).await? else {
                return Err(Refusal::NotFound.into());
            };
            if let Some(what) = disagreement(ctl_old, &old) {
                self.differs(run_id, ctl_old, what).await?;
                continue;
            }
            let fate = decide(&Seen::of(&old, ctl_old), &Event::Withdraw, ctl_old)?;
            let (mut ctl, mut new) = (ctl_old.clone(), old.clone());
            apply(&mut new, &mut ctl, fate, &now);
            let view = new.view();
            if new == old
                || self
                    .commit(&read, ctl, vec![(old, new)], Vec::new(), round)
                    .await?
            {
                return Ok(view);
            }
        }
        Err(Self::contended())
    }

    // ---- agentd's calls ----------------------------------------------------------------------------------------------

    /// agentd reports its incarnation and its session. The server commits both before any later claim.
    ///
    /// `number` is the ordinal of the session within the incarnation (1 for its first). A report with a lower number than the last one of
    /// the same incarnation is the late retry of an older report and changes nothing; the same number with another session id is refused.
    /// An incarnation the server has not seen replaces the current one, unless its ULID is older than the current one's by more than
    /// [`GENERATION_CLOCK_SKEW_MS`] (the delayed first report of one that was replaced already); one it has retired is refused.
    pub async fn report_session(
        &self,
        run_id: &str,
        generation: &str,
        epoch: &str,
        number: u32,
    ) -> Result<SessionAck, LedgerError> {
        check_ids(generation, epoch)?;
        if number == 0 {
            return Err(Refusal::BadInput(
                "number counts the sessions of an agentd incarnation from 1".into(),
            )
            .into());
        }
        let mut skipped = Skipped::by("session", run_id);
        for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            let same = ctl_old.generation.as_deref() == Some(generation);
            if !same && ctl_old.retired.iter().any(|g| g == generation) {
                return Err(Refusal::StaleGeneration.into());
            }
            // An incarnation the server has not seen replaces the current one, unless it started long before it: that is the delayed
            // first report of one that was replaced already, and it must not take the run back.
            if !same
                && let (Some(current), Some(new)) = (
                    ctl_old.generation.as_deref().and_then(ulid_ms),
                    ulid_ms(generation),
                )
                && current.saturating_sub(new) > GENERATION_CLOCK_SKEW_MS
            {
                return Err(Refusal::StaleGeneration.into());
            }
            let ack = |ctl: &MessageCtlItem, held, unknown| SessionAck {
                epoch_no: ctl.epoch_no,
                held,
                delivery_unknown: unknown,
                admission: ctl.admission,
            };
            if same {
                if number < ctl_old.session_number {
                    return Ok(ack(ctl_old, 0, 0));
                }
                if number == ctl_old.session_number {
                    if ctl_old.epoch.as_deref() == Some(epoch) {
                        return Ok(ack(ctl_old, 0, 0));
                    }
                    return Err(Refusal::BadTransition(format!(
                        "session number {number} was already reported for another session"
                    ))
                    .into());
                }
            }
            let replaced = ctl_old.generation.is_some() && !same;
            let epoch_changed = ctl_old.epoch.as_deref() != Some(epoch);
            let mut ctl = ctl_old.clone();
            let first_session = ctl.epoch.is_none();
            let open = if replaced || epoch_changed {
                let open = self.load_open(run_id, ctl_old, |_| true, &mut skipped);
                match open.await? {
                    Some(open) => open,
                    None => continue,
                }
            } else {
                Vec::new()
            };
            if replaced && let Some(old_generation) = ctl_old.generation.clone() {
                retire(&mut ctl, old_generation);
            }
            ctl.generation = Some(generation.to_string());
            ctl.session_number = number;
            if epoch_changed {
                ctl.epoch = Some(epoch.to_string());
                ctl.epoch_no += 1;
            }
            let mut msgs = Vec::new();
            if replaced || epoch_changed {
                let event = Event::Session {
                    new_worker: replaced,
                    new_epoch: epoch_changed,
                    first: first_session,
                };
                msgs = settle(&mut ctl, open, &event, &now);
            }
            let result = ack(
                &ctl,
                count(&msgs, MessageState::Held),
                count(&msgs, MessageState::DeliveryUnknown),
            );
            if self.commit(&read, ctl, msgs, Vec::new(), round).await? {
                return Ok(result);
            }
        }
        Err(Self::contended())
    }

    /// Issue 1507: the incarnation of agentd that holds the run's messages now; `None` before the first report and between two sessions.
    pub async fn worker(&self, run_id: &str) -> Result<Option<String>, LedgerError> {
        Ok(self.load_ctl(run_id).await?.0.generation)
    }

    /// Issue 1507: a later session of the run is about to start. `seen` is the worker the caller read ([`Self::worker`]) before it found
    /// that the session has not started; a worker that reported itself since is that session's, and nothing is changed.
    ///
    /// The worker of the session before is retired: what it had claimed and never answered for becomes `delivery-unknown` (it may have
    /// reached the engine and is never sent again), and every later call of it is `stale-generation`. A pending message leaves the session
    /// it was written in and waits as a `next` message (there is no turn to interrupt), so the first report of the next worker takes it; one
    /// sent as `now` keeps that wish ([`INTERRUPT_WISH`]). A held one stays held. A seal of a session before is opened; what it rejected stays rejected. A run that is not active, or that the
    /// user stopped, is never opened: the write holds only while the Run item says so, in the same transaction.
    pub async fn next_session(
        &self,
        run_id: &str,
        seen: Option<&str>,
    ) -> Result<NextSession, LedgerError> {
        let mut skipped = Skipped::by("next-session", run_id);
        for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            let run = self.table.get(&keys::run_pk(run_id), keys::META).await?;
            if !run_goes_on().holds(run.as_ref())
                || ctl_old.closed_reason == Some(RejectReason::RunCancelled)
            {
                return Ok(NextSession::RunOver);
            }
            if ctl_old.generation.is_some() && ctl_old.generation.as_deref() != seen {
                return Ok(NextSession::NewerWorker);
            }
            // As a finalize does, it settles from the message items: a list that lost track of a message must not stop the next session.
            // Issue 1510: an item that cannot be read costs its own message while the run is open. A seal is not opened over one: what waited
            // was rejected by that seal, so no other message is held back, and the session starts without this.
            let sealed = ctl_old.admission == Admission::Closed;
            let skip = (!sealed).then_some(&mut skipped);
            let (mut ctl, open) = self.repair_open(run_id, ctl_old, skip).await?;
            let opened = sealed;
            ctl.admission = Admission::Open;
            ctl.closed_reason = None;
            ctl.closed_at = None;
            if let Some(g) = ctl.generation.take() {
                retire(&mut ctl, g);
            }
            ctl.epoch = None;
            ctl.session_number = 0;
            let waiting = open.iter().filter(|m| m.state == MessageState::Pending);
            let waiting = waiting.map(|m| m.message_id.clone()).collect();
            let msgs = settle(&mut ctl, open, &Event::NextSession, &now);
            let ready = NextSession::Ready {
                opened,
                waiting,
                delivery_unknown: count(&msgs, MessageState::DeliveryUnknown),
            };
            // A start that is tried again, or a run with no message and no worker yet: nothing is to be written.
            if ctl == *ctl_old {
                return Ok(ready);
            }
            // The Run item gets the id it has: an update is the write whose condition the role of run-session may make.
            let mut same = Item::new();
            same.insert("runId".into(), json!(run_id));
            let goes_on = WriteOp::Update {
                pk: keys::run_pk(run_id),
                sk: keys::META.to_string(),
                set: same,
                remove: Vec::new(),
                cond: Some(run_goes_on()),
            };
            if self.commit(&read, ctl, msgs, vec![goes_on], round).await? {
                return Ok(ready);
            }
        }
        Err(Self::contended())
    }

    /// agentd claims pending messages before it sends them: each moves from pending to dispatching in the same write that checked it was
    /// pending in the current session, for the current agentd. `cancel_queued` is true while a run-level Cancel waits for agentd: it wins,
    /// and the open messages end `rejected` (`run-cancelled`).
    ///
    /// Issue 1507: a claim makes a message that was sent as `now` and waited between two sessions `now` again. One without an id reads the
    /// messages that wait, does so for each of them and takes those first, so the hand-out names what it
    /// leaves as `now` and the worker interrupts for it.
    pub async fn claim(
        &self,
        run_id: &str,
        generation: &str,
        epoch: &str,
        message_id: Option<&str>,
        limit: u8,
        cancel_queued: bool,
    ) -> Result<ClaimResponse, LedgerError> {
        check_ids(generation, epoch)?;
        let take = usize::from(limit.clamp(1, MAX_CLAIM_BATCH));
        let mut skipped = Skipped::by("claim", run_id);
        'rounds: for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            fence(&read, generation, epoch)?;
            if cancel_queued {
                if ctl_old.admission == Admission::Open {
                    let open = self.load_open(run_id, ctl_old, |_| true, &mut skipped);
                    let Some(open) = open.await? else { continue };
                    let (ctl, msgs, _) =
                        end_all(ctl_old, open, RejectReason::RunCancelled, false, &now);
                    if !self.commit(&read, ctl, msgs, Vec::new(), round).await? {
                        continue;
                    }
                }
                return Ok(ClaimResponse::Refused {
                    reason: ClaimRefusal::CancelQueued,
                });
            }
            let asked = |o: &OpenMessage| message_id.is_none_or(|id| id == o.message_id);
            // A claim whose answer was lost is asked again: the messages this generation holds in `dispatching` come back, unchanged, also
            // when the session changed since.
            let holds = |o: &OpenMessage| o.state == MessageState::Dispatching && asked(o);
            let held = self.load_open(run_id, ctl_old, holds, &mut skipped);
            let Some(held) = held.await? else {
                continue;
            };
            let other = |m: &&MessageItem| m.claimed_by.as_deref() != Some(generation);
            if let Some(m) = held.iter().find(other) {
                let what = format!("message {} names another worker", m.message_id);
                self.differs(run_id, ctl_old, what).await?;
                continue;
            }
            if !held.is_empty() {
                return Ok(ClaimResponse::Claimed {
                    messages: held.iter().map(handed).collect(),
                    redelivered: true,
                });
            }
            if let Some(id) = message_id {
                let state = self.state_of(run_id, ctl_old, id, &mut skipped);
                let Some(state) = state.await? else { continue };
                let lost = ctl_old.admission == Admission::Open && ctl_old.find(id).is_none();
                if state != MessageState::Pending || lost {
                    return Ok(ClaimResponse::NotPending { state });
                }
            }
            if ctl_old.admission == Admission::Closed {
                return Ok(ClaimResponse::Refused {
                    reason: ClaimRefusal::AdmissionClosed,
                });
            }
            // One that is not what the list says is a fault only for a claim that reaches it, and what was sent as `now` goes out before it. One
            // the store could not read may have been sent as `now` before all of them ([`INTERRUPT_WISH`]), so none goes out (issue 1541).
            let (mut waiting, mut fault) = (Vec::new(), None);
            for next in eligible(ctl_old).into_iter().filter(|o| asked(o)) {
                let this = |o: &OpenMessage| o.message_id == next.message_id;
                match self.load_open(run_id, ctl_old, this, &mut skipped).await {
                    Ok(Some(m)) => waiting.extend(m),
                    Ok(None) => continue 'rounds,
                    Err(e) if !is_corrupt(&e) => return Err(e),
                    Err(_) if waiting.len() >= take => {}
                    Err(e) => fault = fault.or(Some(e)),
                }
            }
            // Each that was sent as `now` and waited between two sessions is `now` again, also when this claim does not take it.
            let mut ctl = ctl_old.clone();
            let mut msgs: Vec<(MessageItem, MessageItem)> = Vec::with_capacity(waiting.len());
            for old in waiting {
                let mut new = old.clone();
                interrupts_again(&mut new, &mut ctl, &now);
                msgs.push((old, new));
            }
            msgs.sort_by_key(|(_, m)| (m.mode != MessageMode::Now, m.seq));
            let now_first = msgs.partition_point(|(_, m)| m.mode == MessageMode::Now);
            let take = match fault {
                Some(e) if now_first == 0 => return Err(e),
                Some(_) => take.min(now_first),
                None => take,
            };
            for (_, new) in msgs.iter_mut().take(take) {
                let fate = decide(&Seen::of(new, &ctl), &Event::Claim, &ctl)?;
                apply(new, &mut ctl, fate, &now);
            }
            let claimed: Vec<_> = msgs.iter().take(take).map(|(_, m)| handed(m)).collect();
            if claimed.is_empty() {
                return Ok(match message_id {
                    Some(id) => unreadable_claim(&mut skipped, id),
                    None => ClaimResponse::Nothing {
                        admission: ctl_old.admission,
                    },
                });
            }
            msgs.retain(|(old, new)| old != new);
            if self.commit(&read, ctl, msgs, Vec::new(), round).await? {
                return Ok(ClaimResponse::Claimed {
                    messages: claimed,
                    redelivered: false,
                });
            }
        }
        Err(Self::contended())
    }

    /// agentd's one atomic question before it declares the run done. See [`SealMode`].
    ///
    /// A `normal` or `limit-reached` seal is refused while agentd still owes the outcome of a message it claimed: it posts the outcomes
    /// first. The `terminal` seal does not wait, because agentd is going away; what it still holds becomes `delivery-unknown`. On a run that
    /// is closed already, a seal is the closed answer, and the terminal seal of the current incarnation also settles what was left
    /// `dispatching` (a cancel leaves it to agentd).
    pub async fn seal(
        &self,
        run_id: &str,
        generation: &str,
        epoch: &str,
        mode: SealMode,
    ) -> Result<SealResponse, LedgerError> {
        check_ids(generation, epoch)?;
        let mut skipped = Skipped::by("seal", run_id);
        for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            let sealed = |c: Closed| SealResponse::Sealed {
                watermark: ctl_old.seq,
                rejected: c.rejected,
                delivery_unknown: c.delivery_unknown,
            };
            let closed = ctl_old.admission == Admission::Closed;
            // On a closed run only the current incarnation holds anything to settle; anybody else gets the closed answer.
            match fence(&read, generation, epoch) {
                Err(_) if closed => return Ok(sealed(Closed::default())),
                fenced => fenced?,
            }
            if mode != SealMode::Terminal {
                if let Some(owed) = owed_outcomes(ctl_old) {
                    return Err(Refusal::BadTransition(owed).into());
                }
                if closed {
                    return Ok(sealed(Closed::default()));
                }
            }
            if mode == SealMode::Normal {
                let mut pending: Vec<MessageNotice> = Vec::new();
                for o in eligible(ctl_old) {
                    // Issue 1510: a message that cannot be read can never go out, so it does not hold the seal.
                    match self.read_message(run_id, &o.message_id).await? {
                        Some(Stored::Bad(_)) => skipped.note(&o.message_id),
                        _ => pending.push(o.notice()),
                    }
                }
                if !pending.is_empty() {
                    return Ok(SealResponse::Pending { messages: pending });
                }
            }
            let reason = match mode {
                SealMode::LimitReached => RejectReason::ContinuationLimit,
                _ => RejectReason::RunSealed,
            };
            let open = self.load_open(run_id, ctl_old, |_| true, &mut skipped);
            let Some(open) = open.await? else { continue };
            let (ctl, msgs, done) = end_all(ctl_old, open, reason, true, &now);
            if closed && msgs.is_empty() || self.commit(&read, ctl, msgs, Vec::new(), round).await?
            {
                return Ok(sealed(done));
            }
        }
        Err(Self::contended())
    }

    /// Protocol 1.90.0 (issue 1393): the repo-gateway's asynchronous invoke ran out of tries for message `message_id` (the on-failure destination
    /// of the function, which control-api takes): the stored stage of the message moves from pending to failed with `reason`, so that agentd
    /// delivers the text with the sentence. One conditional write of that one message item, whoever holds the message and whatever its state; a
    /// stage that has a result already keeps it, and a message with no stage, or no message, is left as it is. `true` when the stage was moved.
    pub async fn fail_stage(
        &self,
        run_id: &str,
        message_id: &str,
        reason: &str,
    ) -> Result<bool, LedgerError> {
        for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            let Some(old) = self.load_message(run_id, message_id).await? else {
                return Ok(false);
            };
            let Some(stage) = &old.fetch_stage else {
                return Ok(false);
            };
            if stage.state != harness_protocol::messages::FetchStageState::Pending {
                return Ok(false);
            }
            if let Some(what) = disagreement(ctl_old, &old) {
                self.differs(run_id, ctl_old, what).await?;
                continue;
            }
            let (mut ctl, mut new) = (ctl_old.clone(), old.clone());
            let failed = harness_protocol::messages::FetchStageState::Failed;
            let fate = Fate::Staged(failed, Some(cut(reason)));
            apply(&mut new, &mut ctl, fate, &now);
            let msgs = vec![(old, new)];
            if self.commit(&read, ctl, msgs, Vec::new(), round).await? {
                return Ok(true);
            }
        }
        Err(Self::contended())
    }

    /// What agentd did with a message it claimed (or will not take).
    ///
    /// An outcome is fenced by the incarnation and by the claim: `attempt` is the number of the claim it answers, so the late retry of an
    /// earlier attempt cannot settle a later one. `epoch` is informative; the session may have changed between the claim and the outcome,
    /// and the outcome of a message agentd really sent must still be recorded. `attempt` 0 is for `rejected` of a message agentd never
    /// claimed.
    ///
    /// A message whose item cannot be read any more is settled all the same (issue 1515; [`Seen::of_bad`]), so the worker's post ends and
    /// its seal does not wait for that message.
    pub async fn outcome(
        &self,
        run_id: &str,
        generation: &str,
        epoch: &str,
        message_id: &str,
        attempt: u32,
        outcome: &MessageOutcome,
    ) -> Result<OutcomeResponse, LedgerError> {
        check_ids(generation, epoch)?;
        // Issue 1325: the run's sentence is the mark of a message not read; a blank one would mark the record with nothing to show.
        if let MessageOutcome::NotRead { detail } = outcome
            && detail.trim().is_empty()
        {
            return Err(Refusal::BadInput(
                "detail of not-read is the run's sentence and must not be blank".into(),
            )
            .into());
        }
        // Protocol 1.90.0 (issue 1393): `pending` is no result of a stage.
        if let MessageOutcome::FetchStaged {
            state: harness_protocol::messages::FetchStageState::Pending,
            ..
        } = outcome
        {
            return Err(Refusal::BadInput(
                "state of fetch-staged is ready or failed, not pending".into(),
            )
            .into());
        }
        if let MessageOutcome::Rejected { reason } = outcome
            && !reason.agent_may_set()
        {
            return Err(Refusal::BadTransition(format!(
                "agentd cannot reject a message as {}",
                reason.word()
            ))
            .into());
        }
        let mut skipped = Skipped::by("outcome", run_id);
        for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            // The session the worker names is informative, so the one the run is in stands for it.
            fence(&read, generation, ctl_old.epoch.as_deref().unwrap_or(epoch))?;
            let event = Event::Outcome(outcome, attempt);
            let answer = |state| OutcomeResponse {
                message_id: message_id.to_string(),
                state,
            };
            let mut ctl = ctl_old.clone();
            let old = match self.read_message(run_id, message_id).await? {
                Some(Stored::Good(m)) => *m,
                Some(Stored::Bad(i)) => {
                    skipped.note(message_id);
                    let Some(seen) = Seen::of_bad(&i, message_id, ctl_old, attempt) else {
                        return Ok(answer(MessageState::DeliveryUnknown));
                    };
                    let fate = decide(&seen, &event, ctl_old)?;
                    let (state, set) = bad_attributes(&seen, fate);
                    if let Some(op) = unreadable_write(&i, set, &now) {
                        ctl.open.retain(|o| o.message_id != message_id);
                        let ops = vec![op];
                        if !self.commit(&read, ctl, Vec::new(), ops, round).await? {
                            continue;
                        }
                    }
                    return Ok(answer(state));
                }
                None => return Err(Refusal::NotFound.into()),
            };
            if let Some(what) = disagreement(ctl_old, &old) {
                self.differs(run_id, ctl_old, what).await?;
                continue;
            }
            let mut new = old.clone();
            let fate = decide(&Seen::of(&old, ctl_old), &event, ctl_old)?;
            apply(&mut new, &mut ctl, fate, &now);
            let state = new.state;
            if new == old
                || self
                    .commit(&read, ctl, vec![(old, new)], Vec::new(), round)
                    .await?
            {
                return Ok(answer(state));
            }
        }
        Err(Self::contended())
    }

    /// Closes admission from outside agentd: at finalize (agentd is gone) or when the user stops the run. It creates the control item when
    /// there is none, so a message admitted afterwards finds admission closed. Safe to repeat. On a run that is closed already it still
    /// settles what is open: a finalize turns the message a cancel left `dispatching` into `delivery-unknown`. A message whose item cannot be
    /// read keeps no run open (issue 1510): it is logged by its key, its item stays as it is, and [`Self::list`] names it as not sent.
    pub async fn close(&self, run_id: &str, reason: CloseReason) -> Result<Closed, LedgerError> {
        let mut skipped = Skipped::by("close", run_id);
        for round in 0..ATTEMPTS {
            let now = self.now();
            let read = self.load_ctl(run_id).await?;
            let ctl_old = &read.0;
            let was_closed = ctl_old.admission == Admission::Closed;
            // A finalize has to end the run whatever the list says, so it settles from the message items; a cancel trusts the list and
            // refuses when a listed message is not what its entry says.
            let (base, open, why) = if reason == CloseReason::Finalize {
                let (fixed, open) = self
                    .repair_open(run_id, ctl_old, Some(&mut skipped))
                    .await?;
                (fixed, open, RejectReason::RunSealed)
            } else {
                let open = self.load_open(run_id, ctl_old, |_| true, &mut skipped);
                let Some(open) = open.await? else { continue };
                (ctl_old.clone(), open, RejectReason::RunCancelled)
            };
            let repaired = !same_entries(&ctl_old.open, &base.open);
            let worker_gone = reason == CloseReason::Finalize;
            let (ctl, msgs, mut closed) = end_all(&base, open, why, worker_gone, &now);
            closed.repaired = repaired;
            // Closed already and nothing to settle (a cancel after a cancel, a finalize after a finalize): nothing is written.
            if was_closed && msgs.is_empty() && !repaired
                || self.commit(&read, ctl, msgs, Vec::new(), round).await?
            {
                return Ok(closed);
            }
        }
        Err(Self::contended())
    }
}

/// How many of `msgs` became `state`.
fn count(msgs: &[(MessageItem, MessageItem)], state: MessageState) -> u32 {
    let became = msgs.iter().filter(|(_, new)| new.state == state).count();
    u32::try_from(became).unwrap_or(u32::MAX)
}

/// Admission closes for `why`, and every open message gets the end [`decide`] names.
fn end_all(
    ctl_old: &MessageCtlItem,
    open: Vec<MessageItem>,
    why: RejectReason,
    worker_gone: bool,
    now: &Now,
) -> (MessageCtlItem, Vec<(MessageItem, MessageItem)>, Closed) {
    let mut ctl = ctl_old.clone();
    let msgs = settle(&mut ctl, open, &Event::End { why, worker_gone }, now);
    if ctl.admission != Admission::Closed {
        ctl.admission = Admission::Closed;
        ctl.closed_reason = Some(why);
        ctl.closed_at = Some(now.rfc3339.clone());
    }
    let closed = Closed {
        rejected: count(&msgs, MessageState::Rejected),
        delivery_unknown: count(&msgs, MessageState::DeliveryUnknown),
        watermark: ctl.seq,
        repaired: false,
    };
    (ctl, msgs, closed)
}

/// A claimed message as its worker gets it.
fn handed(m: &MessageItem) -> ClaimedMessage {
    ClaimedMessage {
        message_id: m.message_id.clone(),
        seq: m.seq,
        mode: m.mode,
        epoch_no: m.epoch_no,
        attempt: m.attempt,
        text: m.text.clone(),
        accepted_at: m.accepted_at.clone(),
        fetch_branch: m.fetch_branch.clone(),
        fetch_stage: m.fetch_stage.clone(),
        check: m.check.clone(),
    }
}

/// The answer to a claim that names a message whose item cannot be read: nothing to send, so the worker goes on with the next one.
fn unreadable_claim(skipped: &mut Skipped<'_>, message_id: &str) -> ClaimResponse {
    skipped.note(message_id);
    ClaimResponse::NotPending {
        state: MessageState::Failed,
    }
}

/// Do two lists name the same messages in the same states and sessions?
fn same_entries(a: &[OpenMessage], b: &[OpenMessage]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.message_id == y.message_id && x.state == y.state && x.epoch == y.epoch)
}

/// What the current incarnation still owes, as a sentence for a refusal: the messages it claimed and has not answered.
fn owed_outcomes(ctl: &MessageCtlItem) -> Option<String> {
    let owed: Vec<&str> = ctl
        .open
        .iter()
        .filter(|o| o.state == MessageState::Dispatching)
        .map(|o| o.message_id.as_str())
        .collect();
    if owed.is_empty() {
        None
    } else {
        Some(format!(
            "agentd still owes the outcome of {} message(s) it claimed ({}); post the outcomes before sealing",
            owed.len(),
            owed.join(", ")
        ))
    }
}

/// The pending messages of the current session in the order a claim takes them: interrupts first, then the rest, each in server order.
fn eligible(ctl: &MessageCtlItem) -> Vec<&OpenMessage> {
    let mut v: Vec<&OpenMessage> = ctl
        .pending()
        .filter(|m| m.epoch.is_some() && m.epoch == ctl.epoch)
        .collect();
    v.sort_by_key(|m| (m.mode != MessageMode::Now, m.seq));
    v
}
