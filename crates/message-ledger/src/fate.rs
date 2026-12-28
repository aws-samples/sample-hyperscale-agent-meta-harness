//! Issue 1525: the one place that decides what becomes of a message: [`decide`], from what is stored of it ([`Seen`]) and what happened
//! ([`Event`]). Every operation of the ledger that moves a message asks it, for one message or for all open ones ([`settle`]), and writes the
//! answer with [`apply`], or by attribute when the stored item cannot be read ([`bad_attributes`]).

use crate::error::Refusal;
use crate::ledger::{INTERRUPT_GIVEN_BACK, INTERRUPT_WISH, Now, UNREADABLE_DETAIL, is_wish};
use crate::table::Item;
use harness_protocol::messages::{
    Admission, FetchStageState, MAX_DETAIL_CHARS, MAX_HISTORY_STEPS, MessageCtlItem, MessageItem,
    MessageMode, MessageOutcome, MessageState, MessageStep, RejectReason,
};
use serde_json::{Value, json};

/// What the decision reads of a stored message.
pub(crate) struct Seen {
    state: MessageState,
    /// The item is of the form this build reads. One that is not can never be sent (issue 1510).
    readable: bool,
    /// No other worker than the one that holds the run claimed it.
    own: bool,
    /// The number of its newest claim.
    attempt: u32,
    /// The session it was written in; `None` before the first and between two.
    epoch_no: Option<u32>,
    reason: Option<RejectReason>,
    turn: Option<u32>,
    /// Delivered and marked not read.
    marked: bool,
    check: bool,
    stage: Option<FetchStageState>,
}

impl Seen {
    pub(crate) fn of(m: &MessageItem, ctl: &MessageCtlItem) -> Self {
        Self {
            state: m.state,
            readable: true,
            own: m.claimed_by.is_none() || m.claimed_by == ctl.generation,
            attempt: m.attempt,
            epoch_no: m.epoch.as_ref().map(|_| m.epoch_no),
            reason: m.reason,
            turn: m.delivered_turn,
            marked: m.detail.is_some(),
            check: m.check.is_some(),
            stage: m.fetch_stage.as_ref().map(|s| s.state),
        }
    }

    /// The same of an item that cannot be read (issue 1515), for an outcome of claim `asked`: each part that is not legible is taken as it
    /// should be. `None`: the message left the list of open ones, so it has its end, and its item no longer says which.
    pub(crate) fn of_bad(i: &Item, id: &str, ctl: &MessageCtlItem, asked: u32) -> Option<Self> {
        let number = |a: &str| i.get(a).and_then(Value::as_u64)?.try_into().ok();
        let fits = if may_be_current(i, asked) {
            asked
        } else {
            asked.saturating_add(1)
        };
        let holder = i.get("claimedBy").and_then(Value::as_str);
        Some(Self {
            state: bad_state(i, id, ctl)?,
            readable: false,
            own: holder.is_none() || holder == ctl.generation.as_deref(),
            attempt: number("attempt").unwrap_or(fits),
            epoch_no: None,
            reason: i
                .get("reason")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            turn: number("deliveredTurn"),
            marked: i.get("detail").is_some_and(Value::is_string),
            check: i.contains_key("check"),
            // The stage of such an item is not written.
            stage: Some(FetchStageState::Ready),
        })
    }
}

fn state_of(v: Option<&Value>) -> Option<MessageState> {
    serde_json::from_value(v?.clone()).ok()
}

/// The state of a message whose item cannot be read: the stored one, else the one the list of open messages has. A taken one is
/// `dispatching` only while its worker holds the open run; after that nobody answers for it, and the end the owner was told stands.
pub(crate) fn bad_state(i: &Item, id: &str, ctl: &MessageCtlItem) -> Option<MessageState> {
    let listed = ctl.find(id).map(|o| o.state);
    let state = state_of(i.get("state")).or(listed)?;
    let holder = i.get("claimedBy").and_then(Value::as_str);
    let held = ctl.admission == Admission::Open
        && ctl.generation.is_some()
        && match holder {
            Some(g) => ctl.generation.as_deref() == Some(g),
            None => listed == Some(MessageState::Dispatching),
        };
    Some(match state {
        MessageState::Dispatching if !held => MessageState::DeliveryUnknown,
        other => other,
    })
}

/// Whether `attempt` can be the current claim of a message whose stored number of it cannot be read: the steps of the message count its claims, at
/// least that many when old steps dropped out or a step cannot be read itself. Without legible steps nothing speaks against it.
fn may_be_current(i: &Item, attempt: u32) -> bool {
    let Some(steps) = i.get("history").and_then(Value::as_array) else {
        return true;
    };
    let states: Vec<_> = steps.iter().map(|s| state_of(s.get("state"))).collect();
    let count = |of: Option<MessageState>| states.iter().filter(|s| **s == of).count();
    let claims = count(Some(MessageState::Dispatching));
    let attempt = usize::try_from(attempt).unwrap_or(usize::MAX);
    attempt >= claims && (attempt <= claims + count(None) || steps.len() >= MAX_HISTORY_STEPS)
}

/// What happened to a message.
pub(crate) enum Event<'a> {
    Withdraw,
    /// The owner sends a copy of it again.
    Confirm,
    Claim,
    /// The worker's word on claim number `.1` (0: it never claimed the message).
    Outcome(&'a MessageOutcome, u32),
    /// A worker reported a session: whether it is another worker, another session, and the run's first one or the first after a gap.
    Session {
        new_worker: bool,
        new_epoch: bool,
        first: bool,
    },
    /// A later session of the run is about to start; the worker of the one before is gone.
    NextSession,
    /// Admission closes. `worker_gone`: nobody will answer for a claim any more.
    End {
        why: RejectReason,
        worker_gone: bool,
    },
}

/// What becomes of it.
pub(crate) enum Fate {
    /// Nothing: the event is not about it, or it was applied before.
    Stays,
    /// It belongs to the session that was reported.
    Joins,
    /// It waits for the next session.
    Waits,
    /// It stays delivered, and the sentence says that the engine never read it.
    NotRead(String),
    Staged(FetchStageState, Option<String>),
    Becomes {
        to: MessageState,
        reason: Option<RejectReason>,
        turn: Option<u32>,
        detail: Option<String>,
    },
}

fn to(to: MessageState) -> Fate {
    Fate::Becomes {
        to,
        reason: None,
        turn: None,
        detail: None,
    }
}

fn rejected(why: RejectReason) -> Fate {
    Fate::Becomes {
        to: MessageState::Rejected,
        reason: Some(why),
        turn: None,
        detail: None,
    }
}

fn failed(detail: &str) -> Fate {
    Fate::Becomes {
        to: MessageState::Failed,
        reason: None,
        turn: None,
        detail: Some(cut(detail)),
    }
}

pub(crate) fn cut(detail: &str) -> String {
    detail.chars().take(MAX_DETAIL_CHARS).collect()
}

/// What becomes of message `m` when `event` happens, or why it cannot.
pub(crate) fn decide(m: &Seen, event: &Event<'_>, ctl: &MessageCtlItem) -> Result<Fate, Refusal> {
    use MessageState as S;
    Ok(match (event, m.state) {
        (Event::Outcome(o, attempt), _) => return outcome(m, o, *attempt, ctl),
        (Event::Withdraw, S::Pending | S::Held) => to(S::Withdrawn),
        (Event::Withdraw, S::Withdrawn) => Fate::Stays,
        (Event::Withdraw, S::Dispatching) => return Err(Refusal::AlreadyDispatching),
        (Event::Withdraw, s) => return Err(Refusal::NotWithdrawable(s)),
        (Event::Confirm, S::Held | S::DeliveryUnknown) => to(S::Superseded),
        (Event::Confirm, s) => return Err(Refusal::NotHeld(s)),
        (Event::Claim, S::Pending) => to(S::Dispatching),
        // It may have reached the engine of the worker that is gone, so it is never sent again by itself.
        (
            Event::NextSession
            | Event::Session {
                new_worker: true, ..
            }
            | Event::End {
                worker_gone: true, ..
            },
            S::Dispatching,
        ) => to(S::DeliveryUnknown),
        (Event::NextSession, S::Pending) => Fate::Waits,
        // The first session is no change of session: a message sent before it was reported belongs to it.
        (Event::Session { first: true, .. }, S::Pending) if m.epoch_no.is_none() => Fate::Joins,
        (
            Event::Session {
                new_epoch: true, ..
            },
            S::Pending,
        ) => to(S::Held),
        (Event::End { why, .. }, S::Pending | S::Held) => rejected(*why),
        _ => Fate::Stays,
    })
}

/// [`decide`] for the worker's word. It is fenced by the claim: another worker's, or a word on another claim than the newest, settles nothing.
/// Asked again, an applied word is answered with [`Fate::Stays`].
fn outcome(
    m: &Seen,
    o: &MessageOutcome,
    attempt: u32,
    ctl: &MessageCtlItem,
) -> Result<Fate, Refusal> {
    use {MessageOutcome as O, MessageState as S};
    let closed = ctl.admission == Admission::Closed;
    let claimed_once = (1..=m.attempt).contains(&attempt);
    let fenced = |fits: bool, fate: Fate| fits.then_some(fate).ok_or(Refusal::StaleAttempt);
    match (o, m.state) {
        // A message this worker does not hold: attempt 0 rejects it as it is, any other must be the claim it was last given back from.
        (O::Rejected { reason }, S::Pending) if m.readable => {
            return fenced(attempt == 0 || attempt == m.attempt, rejected(*reason));
        }
        (O::Rejected { reason }, S::Rejected) if m.reason == Some(*reason) => {
            return fenced(attempt <= m.attempt, Fate::Stays);
        }
        // The release was applied and its answer was lost; on a run closed meanwhile it ended the message `rejected`.
        (O::Released, S::Pending | S::Held) => return fenced(claimed_once, Fate::Stays),
        (O::Released, S::Rejected)
            if m.own && closed && m.reason.is_some() && m.reason == ctl.closed_reason =>
        {
            return fenced(claimed_once, Fate::Stays);
        }
        _ => {}
    }
    if !m.own {
        return Err(Refusal::StaleAttempt);
    }
    let fate = match (o, m.state) {
        (O::Submitted { turn }, S::Dispatching) => Fate::Becomes {
            to: S::Delivered,
            reason: None,
            turn: Some(*turn),
            detail: None,
        },
        (O::Submitted { turn }, S::Delivered)
            if m.turn == Some(*turn) || (!m.readable && m.turn.is_none()) =>
        {
            Fate::Stays
        }
        (O::Failed { detail }, S::Dispatching) => failed(detail),
        (O::Failed { .. }, S::Failed) => Fate::Stays,
        (O::Rejected { reason }, S::Dispatching) => rejected(*reason),
        // Nobody would claim it again on a closed run, and nobody can send one that cannot be read.
        (O::Released, S::Dispatching) if closed => {
            rejected(ctl.closed_reason.unwrap_or(RejectReason::RunCancelled))
        }
        (O::Released, S::Dispatching) if !m.readable => failed(UNREADABLE_DETAIL),
        (O::Released, S::Failed) if !m.readable => Fate::Stays,
        // The session may have changed since the claim: then the owner confirms it, as any message written to an older session.
        (O::Released, S::Dispatching) if m.epoch_no == Some(ctl.epoch_no) => to(S::Pending),
        (O::Released, S::Dispatching) => to(S::Held),
        (O::NotRead { .. }, S::Delivered) if m.marked => Fate::Stays,
        (O::NotRead { detail }, S::Delivered) => Fate::NotRead(cut(detail)),
        // Issue 1354: taken as a check result, with no prompt and so with no turn.
        (O::CheckTaken, S::Dispatching) if m.check => to(S::Delivered),
        (O::CheckTaken, S::Delivered) if m.check && m.turn.is_none() => Fate::Stays,
        // Issue 1393: the message does not move with its branch, and the first result of a stage is the one kept.
        (O::FetchStaged { state, detail }, S::Dispatching | S::Delivered) if m.stage.is_some() => {
            if m.stage == Some(FetchStageState::Pending) {
                let detail = detail.as_deref().map(cut);
                Fate::Staged(*state, detail.filter(|d| !d.trim().is_empty()))
            } else {
                Fate::Stays
            }
        }
        _ => {
            return Err(Refusal::BadTransition(format!(
                "a message that is {} cannot be settled that way",
                m.state.word()
            )));
        }
    };
    fenced(attempt == m.attempt, fate)
}

/// Writes `fate` into the message and into the control item's list of open ones.
pub(crate) fn apply(m: &mut MessageItem, ctl: &mut MessageCtlItem, fate: Fate, now: &Now) {
    let old = m.clone();
    let as_now = old.mode == MessageMode::Now || is_wish(old.detail.as_deref());
    match fate {
        Fate::Stays => {}
        Fate::Joins => {
            m.epoch = ctl.epoch.clone();
            m.epoch_no = ctl.epoch_no;
        }
        Fate::Waits => {
            m.epoch = None;
            m.mode = MessageMode::Next;
            if as_now {
                m.detail = Some(INTERRUPT_WISH.to_string());
            }
        }
        Fate::NotRead(detail) => m.detail = Some(detail),
        Fate::Staged(state, detail) => {
            if let Some(stage) = &mut m.fetch_stage {
                (stage.state, stage.detail) = (state, detail);
            }
        }
        Fate::Becomes {
            to,
            reason,
            turn,
            detail,
        } => {
            if to == MessageState::Dispatching {
                m.claimed_by = ctl.generation.clone();
                m.attempt += 1;
            } else if to.is_open() && old.state == MessageState::Dispatching {
                m.mode = MessageMode::Next;
                m.claimed_by = None;
                if as_now {
                    m.detail = Some(INTERRUPT_GIVEN_BACK.to_string());
                }
            } else if !to.is_open() && is_wish(m.detail.as_deref()) {
                // The wish of a message that waits is over with the wait; on a delivered message a detail says that it was not read.
                m.detail = None;
            }
            m.state = to;
            m.reason = reason.or(m.reason);
            m.delivered_turn = turn.or(m.delivered_turn);
            m.detail = detail.or(m.detail.take());
            m.history.push(MessageStep {
                state: to,
                at: now.rfc3339.clone(),
                reason,
                turn,
            });
            while m.history.len() > MAX_HISTORY_STEPS {
                m.history.remove(1);
            }
        }
    }
    if *m != old {
        m.updated_at = now.rfc3339.clone();
        relist(m, ctl);
    }
}

/// Issue 1507: a message that waited between two sessions with the wish to interrupt is a `now` message again.
pub(crate) fn interrupts_again(m: &mut MessageItem, ctl: &mut MessageCtlItem, now: &Now) {
    if m.detail.as_deref() == Some(INTERRUPT_WISH) {
        m.mode = MessageMode::Now;
        m.detail = None;
        m.updated_at = now.rfc3339.clone();
        relist(m, ctl);
    }
}

fn relist(m: &MessageItem, ctl: &mut MessageCtlItem) {
    if !m.state.is_open() {
        ctl.open.retain(|o| o.message_id != m.message_id);
    } else if let Some(o) = ctl.open.iter_mut().find(|o| o.message_id == m.message_id) {
        (o.state, o.mode, o.epoch) = (m.state, m.mode, m.epoch.clone());
    }
}

/// `event` happens to all open messages of the run: those that change, as read and as they will be written. One whose item could not be read
/// is not in `open` and leaves the list (issue 1510): what the owner reads of it is [`bad_state`].
pub(crate) fn settle(
    ctl: &mut MessageCtlItem,
    open: Vec<MessageItem>,
    event: &Event<'_>,
    now: &Now,
) -> Vec<(MessageItem, MessageItem)> {
    ctl.open
        .retain(|o| open.iter().any(|m| m.message_id == o.message_id));
    let mut changed = Vec::new();
    for old in open {
        let mut new = old.clone();
        let fate = decide(&Seen::of(&old, ctl), event, ctl).unwrap_or(Fate::Stays);
        apply(&mut new, ctl, fate, now);
        if new != old {
            changed.push((old, new));
        }
    }
    changed
}

/// The attributes `fate` writes into an item that cannot be read, and the state it leaves; none when it stays as it is.
pub(crate) fn bad_attributes(seen: &Seen, fate: Fate) -> (MessageState, Item) {
    let mut set = Item::new();
    let mut put = |name: &str, v: Value| {
        if !v.is_null() {
            set.insert(name.to_string(), v);
        }
    };
    let state = match fate {
        Fate::Becomes {
            to,
            reason,
            turn,
            detail,
        } => {
            put("state", json!(to));
            put("reason", json!(reason));
            put("deliveredTurn", json!(turn));
            put("detail", json!(detail));
            to
        }
        Fate::NotRead(detail) => {
            put("detail", json!(detail));
            seen.state
        }
        _ => seen.state,
    };
    (state, set)
}
