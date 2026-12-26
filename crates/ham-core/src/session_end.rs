//! Every session end that is no loss, and the list of a run's sessions (issue 1368).
//!
//! A run is a list of sessions, one microVM session each. When the service decides how a session ended it writes one `run.waiting` event
//! of the harness: kind `session-lost` for a lost session ([`crate::lost_session`]) and kind [`KIND`] for every other end: a hand-over
//! at the session time limit, the engine's own stop, the run's total time, no progress, the user's cancel. `run-session` builds the payload
//! with [`SessionEnded`] and the client reads it with [`SessionEnded::parse`]. Every reader of `run.waiting` matches on its payload kind, so a client older than the payload accepts the
//! event and shows nothing for it. The correction path's fold (`harness_protocol::direct_input::fold_input`) counts no lost session for it and
//! reads from it only what follows (`SessionWord`, issue 1375).
//!
//! [`SessionRow`] is one session of the list `RunView::session_list` keeps: its number and start from its worker's `turn.started`, its end
//! from the service's word. [`SessionEnded::sentence`] is the line `ham watch` prints and the conversation tells at a hand-over, and
//! [`SessionEnded::card_row`] the card's `Ended` row. Nothing here is an outcome of the run: the event changes no status and no label.

use crate::lost_session::{FROM_COPY, FROM_RECOVERED, FROM_START, SessionLost, THEN_RESTART};
use crate::sanitize::sanitize_line;
use crate::saved_copy::utc_minute;
use harness_protocol::common::is_utc_timestamp;
use harness_protocol::direct_input::{Follows, SessionWord};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The `kind` of the payload of the `run.waiting` event that tells a session end that is no loss.
pub const KIND: &str = harness_protocol::direct_input::SESSION_ENDED_KIND;
/// `reason`: the session reached the session time limit and handed over to the next one (`limitS` names the limit).
pub const REASON_TIME_LIMIT: &str = "time-limit";
/// `reason`: the engine ended the run itself.
pub const REASON_ENGINE_STOP: &str = harness_protocol::direct_input::ENDED_BY_ENGINE;
/// `reason`: the run used the total time it was given.
pub const REASON_RUN_TIME: &str = "run-time";
/// `reason`: sessions in a row ran to their deadline and changed nothing.
pub const REASON_NO_PROGRESS: &str = "no-progress";
/// `reason`: the user's keep-the-work cancel was recorded, so no further session starts.
pub const REASON_CANCEL: &str = "cancel";
/// `reason`: the session could not restore the work of the session before it, and the service told no lost session for it.
pub const REASON_RESTORE_FAILED: &str = "restore-failed";
/// `reason`: the session handed over, but no next session could start (the run names no commit a new session could start from, as in
/// an empty repository, or the session left no head), so the run ended with `session_lost`. No session of it was lost while it worked.
pub const REASON_SESSION_LOST: &str = "session-lost";
/// `reason` (issue 1339): the session was the run's report session: it made only the clean-checkout test report of the head the session
/// before it left, which that session had too little time for. A client older than the word shows the word as it is.
pub const REASON_TEST_REPORT: &str = "test-report";
/// The reason of a lost session in the list (the service's `session-lost` event); no `session-ended` event carries it.
pub const REASON_LOST: &str = "lost";
/// The label of the card's row for a session that handed over.
pub const ENDED_LABEL: &str = "Ended     ";
/// The most sessions a view keeps in its list (the newest ones), as many as it keeps lost sessions.
pub const MAX_KEPT: usize = crate::lost_session::MAX_KEPT;

/// What the service decided when a session ended without being lost: the payload of its `run.waiting` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnded {
    /// [`KIND`].
    pub kind: String,
    pub session: u32,
    /// When the session's machine was called (the Turn item's `invokedAt`, else its `startedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// When the session ended (the Turn item's `endedAt`, else the time of the decision).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// When the service decided how the run goes on.
    pub decided_at: String,
    /// One of the `REASON_` words.
    pub reason: String,
    /// The session time limit the session reached, in seconds: only for [`REASON_TIME_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_s: Option<u32>,
    /// `restart` or `end`, the words of [`crate::lost_session`].
    pub then: String,
    /// The session that starts, when one starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_session: Option<u32>,
    /// What the next session starts from: `copy`, `start` or `recovered`, the words of [`crate::lost_session`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The commit the next session starts from, when its plan names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

impl SessionEnded {
    /// The payload of a harness `run.waiting` event of kind [`KIND`]; `None` for every other event. Its words are made safe for a
    /// terminal, and a time that is no UTC time is dropped (without the time of the decision the event is not read at all).
    pub fn parse(e: &Envelope) -> Option<Self> {
        if e.event_type != EventType::RunWaiting || e.authority != Authority::Harness {
            return None;
        }
        let Payload::Inline { value } = &e.payload else {
            return None;
        };
        if value.get("kind").and_then(Value::as_str) != Some(KIND) {
            return None;
        }
        let mut end: SessionEnded = serde_json::from_value(value.clone()).ok()?;
        if !is_utc_timestamp(&end.decided_at) {
            return None;
        }
        end.started_at = end.started_at.filter(|t| is_utc_timestamp(t));
        end.ended_at = end.ended_at.filter(|t| is_utc_timestamp(t));
        end.reason = sanitize_line(&end.reason);
        end.then = sanitize_line(&end.then);
        end.from = end.from.map(|f| sanitize_line(&f));
        end.head = end.head.map(|h| sanitize_line(&h));
        Some(end)
    }

    /// The number of the session the service starts, when it starts one.
    pub fn restart(&self) -> Option<u32> {
        self.next_session.filter(|_| self.then == THEN_RESTART)
    }

    /// The session reached the session time limit and the next session starts: the hand-over `ham watch` prints a line for.
    pub fn is_hand_over(&self) -> bool {
        self.reason == REASON_TIME_LIMIT && self.restart().is_some()
    }

    /// Issue 1375: this end when the session it announced never started: the run ended with this one.
    pub(crate) fn none_followed(&self) -> Self {
        Self {
            then: harness_protocol::direct_input::THEN_END.to_string(),
            next_session: None,
            from: None,
            ..self.clone()
        }
    }

    /// The time the session ended, as the event names it, else the time of the decision.
    fn end_time(&self) -> &str {
        self.ended_at.as_deref().unwrap_or(&self.decided_at)
    }

    /// What the next session starts from, in the words of a sentence: `from its final copy`.
    fn start_words(&self) -> &'static str {
        match self.from.as_deref() {
            Some(FROM_COPY) => " from its final copy",
            Some(FROM_START) => " from the files the run started with",
            Some(FROM_RECOVERED) => " from the files the service read back",
            _ => "",
        }
    }

    /// The line of `ham watch` and the notice of the conversation at a hand-over: `Session 1 reached the session time limit of 27,900
    /// seconds (7 hours 45 minutes) at 19:45 UTC and handed over: session 2 starts from its final copy.` An end for another reason reads
    /// `Session 1 ended at 13:00 UTC: <reason>.`
    pub fn sentence(&self) -> String {
        let n = self.session;
        let at = clock_minute(self.end_time());
        match (self.is_hand_over(), self.restart(), self.limit_s) {
            (true, Some(m), Some(limit)) => format!(
                "Session {n} reached the session time limit of {} at {at} and handed over: session {m} starts{}.",
                limit_words(limit),
                self.start_words()
            ),
            (true, Some(m), None) => format!(
                "Session {n} reached the session time limit at {at} and handed over: session {m} starts{}.",
                self.start_words()
            ),
            _ => format!("Session {n} ended at {at}: {}.", reason_words(self)),
        }
    }

    /// The card's row: `Ended     session 1: 12:00 to 19:45 UTC, the session time limit (27,900 s); session 2 started from its final copy`.
    pub fn card_row(&self) -> String {
        let n = self.session;
        let end = self.end_time();
        let span = match self.started_at.as_deref() {
            Some(start) if start.get(..10) == end.get(..10) => {
                format!("{} to {}", clock(start), clock_minute(end))
            }
            Some(start) => format!("{} to {}", utc_minute(start), utc_minute(end)),
            None => format!("ended {}", clock_minute(end)),
        };
        let then = match self.restart() {
            Some(m) => format!("session {m} started{}", self.start_words()),
            None => "the run ended".to_string(),
        };
        format!(
            "{ENDED_LABEL}session {n}: {span}, {}; {then}",
            reason_words(self)
        )
    }
}

/// Why a session ended, in the words of the card and of a sentence.
fn reason_words(e: &SessionEnded) -> String {
    match (e.reason.as_str(), e.limit_s) {
        (REASON_TIME_LIMIT, Some(limit)) => {
            format!("the session time limit ({} s)", thousands(u64::from(limit)))
        }
        (REASON_TIME_LIMIT, None) => "the session time limit".to_string(),
        (REASON_ENGINE_STOP, _) => "the engine ended the run".to_string(),
        (REASON_RUN_TIME, _) => "the run used its total time".to_string(),
        (REASON_NO_PROGRESS, _) => "sessions in a row changed nothing".to_string(),
        (REASON_CANCEL, _) => "you had stopped the run".to_string(),
        (REASON_RESTORE_FAILED, _) => "it could not restore the work".to_string(),
        (REASON_SESSION_LOST, _) => "no next session could start".to_string(),
        // Issue 1339: a report session that another session follows left the rest of the report to it.
        (REASON_TEST_REPORT, _) if e.restart().is_some() => {
            "it made a part of the clean-checkout test report".to_string()
        }
        (REASON_TEST_REPORT, _) => "it made the clean-checkout test report".to_string(),
        (other, _) => other.to_string(),
    }
}

/// `27,900 seconds (7 hours 45 minutes)`: the number as the service wrote it, and its hours and minutes.
fn limit_words(s: u32) -> String {
    let secs = format!("{} seconds", thousands(u64::from(s)));
    let (h, m) = (s / 3600, s % 3600 / 60);
    let unit = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let words = match (h, m) {
        (0, 0) => return secs,
        (0, m) => unit(m, "minute", "minutes"),
        (h, 0) => unit(h, "hour", "hours"),
        (h, m) => format!(
            "{} {}",
            unit(h, "hour", "hours"),
            unit(m, "minute", "minutes")
        ),
    };
    format!("{secs} ({words})")
}

/// `27,900`.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `19:45` for an RFC 3339 UTC time.
fn clock(t: &str) -> String {
    let whole = utc_minute(t);
    whole.get(11..16).map_or(whole.clone(), str::to_string)
}

/// `19:45 UTC`.
fn clock_minute(t: &str) -> String {
    format!("{} UTC", clock(t))
}

/// One session of a run, as the view lists it (`RunView::session_list`): its number and start from its worker's `turn.started`, its end
/// from the service's word. A lost session reads reason [`REASON_LOST`], the time the service called it lost and its cause.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRow {
    pub session: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub then: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_session: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Why a lost session was lost (`no-heartbeat`, `no-result`, ...); absent for every other end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// The service's word about an end that is no loss, which the card's row and the hand-over line are made from.
    #[serde(skip)]
    pub ended: Option<SessionEnded>,
}

impl SessionRow {
    /// The session handed over at the session time limit.
    pub fn handed_over(&self) -> Option<&SessionEnded> {
        self.ended.as_ref().filter(|e| e.is_hand_over())
    }

    /// The view holds how the session ended.
    pub fn has_ended(&self) -> bool {
        self.reason.is_some()
    }
}

/// Issue 1507: why a run whose last session makes only the test report takes no message: the refusal of the message route and the line of the
/// message box.
pub const TEST_REPORT_WORDS: &str = "the run is making its test report, so no turn follows to take a message; its work is delivered when the run ends, and a follow-up run can start from that result then";

/// Issue 1507: the `kind` of the service's `run.waiting` event that says the start of a session could not reach the message ledger
/// (`session`): admission stays as it was, open or closed, and the start of the run's next session opens it.
pub const MESSAGES_CLOSED_KIND: &str = "messages-closed";

/// Issue 1507: why a run that goes on takes no message after such a start, when it was closed before the start and stayed so: the refusal of
/// the message route.
pub const NOT_OPENED_WORDS: &str = "the service could not open the run to messages when this session started, so it takes none now; if the run's next session starts, it takes them again";

/// Issue 1510: the refusal when the run was open at such a start and was closed later, by the session that works on it.
pub const CLOSED_LATER_WORDS: &str = "the run was closed to messages after this session had started, so it takes none now; if the run's next session starts, it takes them again";

/// Issue 1510: the words after such a start for a reader that knows the run is closed and not since when: the line of the message box.
pub const CLOSED_NOW_WORDS: &str =
    "the run is closed to messages now; if the run's next session starts, it takes them again";

/// The refusal of a run that is closed to messages after a start that could not reach the ledger at `missed_at`, from the time the ledger
/// says it was closed. Both are RFC 3339 UTC times to the second, which sort as text.
pub fn closed_words(missed_at: &str, closed_at: Option<&str>) -> &'static str {
    match closed_at {
        Some(at) if at > missed_at => CLOSED_LATER_WORDS,
        Some(at) if at < missed_at => NOT_OPENED_WORDS,
        // Within the same second either may have come first.
        _ => CLOSED_NOW_WORDS,
    }
}

/// The session of a [`MESSAGES_CLOSED_KIND`] event.
pub fn messages_closed_of(e: &Envelope) -> Option<u32> {
    if e.event_type != EventType::RunWaiting || e.authority != Authority::Harness {
        return None;
    }
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    if value.get("kind").and_then(Value::as_str) != Some(MESSAGES_CLOSED_KIND) {
        return None;
    }
    u32::try_from(value.get("session")?.as_u64()?).ok()
}

/// When the start of the running session could not reach the message ledger (`decidedAt` of its event), from the service's own events, oldest
/// first; `None` when it did. The word holds until that session, or a later one, has ended, and while a next session can start
/// ([`SessionWord::may_follow`]): the words name one.
pub fn missed_the_ledger_at(events: &[Envelope]) -> Option<String> {
    let mut closed = None;
    for e in events {
        if let Some(n) = messages_closed_of(e) {
            let at = match &e.payload {
                Payload::Inline { value } => value.get("decidedAt").and_then(Value::as_str),
                Payload::ClaimCheck { .. } => None,
            };
            closed = Some((n, at.unwrap_or_default().to_string()));
        } else {
            let ended = SessionLost::parse(e)
                .map(|l| l.session)
                .or_else(|| SessionEnded::parse(e).map(|s| s.session));
            closed = closed.filter(|(n, _)| ended.is_none_or(|over| over < *n));
        }
    }
    closed
        .filter(|(n, _)| SessionWord::of(events).may_follow(*n))
        .map(|(_, at)| at)
}

/// Issue 1375: the same for an answer: the refusal of the input route and of the commands that answer.
pub const TEST_REPORT_ANSWER: &str = "the run is making its test report, so no turn follows to take an answer; its work is delivered when the run ends, and a follow-up run can start from that result then";

/// Issue 1507: the run is in its report session (issue 1339), as the service's own events tell it: the engine ended the run and one more
/// session followed for the report. A report session that was lost is followed by another one, one that the service could not start makes no
/// report, and a repair session is announced with an end of its own (`then: end`), so it is none. [`SessionWord`] is the one rule, for the
/// refusal of a message and of an answer and for the client's view (issue 1375).
pub fn events_say_test_report<'a>(events: impl IntoIterator<Item = &'a Envelope>) -> bool {
    SessionWord::of(events).after(u32::MAX) == Some(Follows::Report)
}

/// The row of session `n` in `list`, made where the list has none; the list stays in session order and keeps the newest [`MAX_KEPT`].
fn row(list: &mut Vec<SessionRow>, n: u32) -> Option<&mut SessionRow> {
    let at = match list.binary_search_by_key(&n, |r| r.session) {
        Ok(at) => at,
        Err(at) => {
            list.insert(
                at,
                SessionRow {
                    session: n,
                    ..SessionRow::default()
                },
            );
            let excess = list.len().saturating_sub(MAX_KEPT);
            list.drain(..excess);
            at.checked_sub(excess)?
        }
    };
    list.get_mut(at)
}

/// A session's worker wrote its `turn.started` at `ts`: the session's start. The first start of a session stands.
pub fn note_started(list: &mut Vec<SessionRow>, n: u32, ts: &str) {
    if let Some(r) = row(list, n)
        && r.started_at.is_none()
        && is_utc_timestamp(ts)
    {
        r.started_at = Some(sanitize_line(ts));
    }
}

/// The service's word that a session ended without being lost.
pub fn note_ended(list: &mut Vec<SessionRow>, e: &SessionEnded) {
    if let Some(r) = row(list, e.session) {
        r.started_at = r.started_at.take().or_else(|| e.started_at.clone());
        r.ended_at = Some(e.end_time().to_string());
        r.reason = Some(e.reason.clone());
        r.limit_s = e.limit_s.filter(|_| e.reason == REASON_TIME_LIMIT);
        r.then = Some(e.then.clone());
        r.next_session = e.restart();
        r.from = e.from.clone();
        r.cause = None;
        r.ended = Some(e.clone());
    }
}

/// The service's word that a session was lost: reason [`REASON_LOST`], the time it was called lost and its cause.
pub fn note_lost(list: &mut Vec<SessionRow>, l: &SessionLost) {
    if let Some(r) = row(list, l.session) {
        r.ended_at = Some(l.decided_at.clone());
        r.reason = Some(REASON_LOST.to_string());
        r.limit_s = None;
        r.then = Some(l.then.clone());
        r.next_session = l.restart();
        r.from = l.from.clone();
        r.cause = Some(l.cause.clone());
        r.ended = None;
    }
}
