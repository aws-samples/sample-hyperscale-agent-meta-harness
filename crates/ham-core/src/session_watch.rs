//! The pure part of `ham watch --session <name>` (issue 1245): which transitions a run of a coordinator's watch session holds, which of
//! them nobody acknowledged, and the lines that say so. The watch itself (`ham::session_watch`) reads the stage and prints these.
//!
//! A transition comes from one record of the run, and its id is that record's ULID, so it never changes between two reads:
//!
//! | kind | record | id |
//! | --- | --- | --- |
//! | `held` | the summary's `startWhen`, or its `updateWaitSince` (a start queued for the stage's update) | the run's `run.created` |
//! | `waiting` | the summary's `needsInput` | its `requestId` |
//! | `lost` | a harness `run.waiting` of kind `session-lost` | that event |
//! | `paused`, `stalled`, `blocked`, `usage_limited`, `budget_limited`, `complete`, `cleared` | a harness `goal.status` with that status | that event |
//! | `stopped` | a harness `run.aborted` | that event |
//!
//! Only envelopes with harness authority count (root invariant 4). One state change gives one transition: the `goal.status` of a run that
//! `run.aborted` cleared is part of `stopped`, and a status the run holds twice in a row counts once, at its first event. A status
//! transition carries the reason (`statusReason`, or the reason of `goal.blocked`), the outcome and label of `run.completed`, the zip or
//! partial zip of the latest `delivery.ready` (artifact id, SHA-256 and size; never a download link, which is a bearer capability), the
//! pull request of `delivery.pr`, and `missing`: the records a run of that status should have and has not yet (`run.completed`; the zip
//! of a complete, paused or stalled run). A follow holds such a transition back until the records came or its settle time passed; a
//! read that does not wait prints it as it is and names what is missing.
//!
//! A transition is outstanding while its id is not in the run's `watchAcks` (the stage's record). [`Printed`] is the dedupe set of one
//! process, by run and id. Every text from the stage goes through [`crate::sanitize::sanitize_line`]. A line asks for inspection: it names
//! the next command as text and never calls a run verified, tested or certified.

use crate::sanitize::sanitize_line;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::goal::GoalStatus;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What a transition says happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Held,
    Waiting,
    Lost,
    Paused,
    Stalled,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
    Cleared,
    Stopped,
}

impl Kind {
    /// The word of the lines.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Held => "held",
            Kind::Waiting => "waiting",
            Kind::Lost => "lost",
            Kind::Paused => "paused",
            Kind::Stalled => "stalled",
            Kind::Blocked => "blocked",
            Kind::UsageLimited => "usage_limited",
            Kind::BudgetLimited => "budget_limited",
            Kind::Complete => "complete",
            Kind::Cleared => "cleared",
            Kind::Stopped => "stopped",
        }
    }

    fn of_status(s: GoalStatus) -> Option<Kind> {
        Some(match s {
            GoalStatus::Active => return None,
            GoalStatus::Paused => Kind::Paused,
            GoalStatus::Stalled => Kind::Stalled,
            GoalStatus::Blocked => Kind::Blocked,
            GoalStatus::UsageLimited => Kind::UsageLimited,
            GoalStatus::BudgetLimited => Kind::BudgetLimited,
            GoalStatus::Complete => Kind::Complete,
            GoalStatus::Cleared => Kind::Cleared,
        })
    }
}

/// The zip a transition names: the reference `ham pull` downloads by, never a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipRef {
    pub artifact_id: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// One transition of one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transition {
    pub run_id: String,
    pub transition_id: String,
    pub kind: Kind,
    pub reason: Option<String>,
    pub outcome: Option<String>,
    pub label: Option<String>,
    pub zip: Option<ZipRef>,
    pub pr_url: Option<String>,
    /// The records the run should have for this transition and has not: `run.completed`, `zip`.
    pub missing: Vec<String>,
    /// The next command, as text: `ham pull <runId>`, `ham pull <runId> --artifact partial`, `ham resume <runId>`, `ham pull <runId>
    /// --snapshot` or `ham watch <runId>`.
    pub next: String,
}

fn inline(e: &Envelope) -> Option<&Value> {
    match &e.payload {
        Payload::Inline { value } => Some(value),
        Payload::ClaimCheck { .. } => None,
    }
}

fn text(e: &Envelope, key: &str) -> Option<String> {
    inline(e)?.get(key)?.as_str().map(sanitize_line)
}

fn harness(events: &[Envelope]) -> Vec<&Envelope> {
    let mut out: Vec<&Envelope> = events
        .iter()
        .filter(|e| e.authority == Authority::Harness)
        .collect();
    out.sort_by(|a, b| a.event_id.cmp(&b.event_id));
    out
}

fn status_of(e: &Envelope) -> Option<GoalStatus> {
    serde_json::from_value(inline(e)?.get("status")?.clone()).ok()
}

/// The next command of a transition, as text.
fn next_of(run: &str, kind: Kind, zip: Option<&ZipRef>) -> String {
    match (kind, zip) {
        (Kind::Complete, Some(z)) if z.artifact_id.starts_with("partial-") => {
            format!("ham pull {run} --artifact partial")
        }
        (Kind::Complete, Some(_)) => format!("ham pull {run}"),
        (Kind::Paused | Kind::Stalled, _) => format!("ham resume {run}"),
        (Kind::Held | Kind::Waiting | Kind::Lost, _) => format!("ham watch {run}"),
        _ => format!("ham pull {run} --snapshot"),
    }
}

fn bare(run: &str, id: String, kind: Kind, reason: Option<String>) -> Transition {
    Transition {
        run_id: run.to_string(),
        transition_id: id,
        kind,
        reason,
        outcome: None,
        label: None,
        zip: None,
        pr_url: None,
        missing: Vec::new(),
        next: next_of(run, kind, None),
    }
}

/// The transitions of one run, oldest first, from its summary and its harness events (shard 0, read from its start). With `as_is` a
/// status transition is given as it is and names the records it lacks (the read of `--once`, and a follow once its settle time passed);
/// without it such a transition is held back until the records came.
pub fn transitions(summary: &RunSummary, events: &[Envelope], as_is: bool) -> Vec<Transition> {
    let run = summary.run_id.as_str();
    let events = harness(events);
    let mut out = Vec::new();
    let created = events
        .iter()
        .find(|e| e.event_type == EventType::RunCreated)
        .map(|e| e.event_id.clone());
    // A run the stage queued for its update has an empty condition, which the summary leaves out, and `updateWaitSince` (protocol 1.77.0).
    if let Some(id) = &created
        && (summary.start_when.is_some() || summary.update_wait_since.is_some())
    {
        let what = match summary.start_when.as_deref().map(|w| (&w.at, &w.after_run)) {
            Some((Some(at), _)) => format!("held until {}", sanitize_line(at)),
            Some((None, Some(r))) => format!("held until run {} has delivered", sanitize_line(r)),
            _ => "held until the stage's update ends".to_string(),
        };
        out.push(bare(run, id.clone(), Kind::Held, Some(what)));
    }
    if let Some(q) = &summary.needs_input
        && harness_protocol::common::is_ulid(&q.request_id)
    {
        out.push(bare(
            run,
            q.request_id.clone(),
            Kind::Waiting,
            Some(sanitize_line(&q.title)),
        ));
    }
    for e in events.iter().filter(|e| {
        e.event_type == EventType::RunWaiting
            && inline(e)
                .and_then(|v| v.get("kind"))
                .and_then(Value::as_str)
                == Some(crate::lost_session::KIND)
    }) {
        let session = inline(e)
            .and_then(|v| v.get("session"))
            .and_then(Value::as_u64);
        let why = session.map(|n| format!("the stage lost session {n} of the run"));
        out.push(bare(run, e.event_id.clone(), Kind::Lost, why));
    }
    let aborted = events
        .iter()
        .find(|e| e.event_type == EventType::RunAborted);
    if let Some(e) = aborted {
        let why = inline(e)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .map(|p: harness_protocol::orchestration::RunAbortedPayload| {
                crate::state::AbortedView::of(&p).line()
            });
        out.push(bare(run, e.event_id.clone(), Kind::Stopped, why));
    }
    let latest = |t: EventType| events.iter().rev().find(|e| e.event_type == t).copied();
    let completed = latest(EventType::RunCompleted);
    let zip = latest(EventType::DeliveryReady).and_then(|e| {
        let v = inline(e)?;
        Some(ZipRef {
            artifact_id: sanitize_line(v.get("artifactId")?.as_str()?),
            sha256: sanitize_line(v.get("sha256")?.as_str()?),
            size_bytes: v.get("sizeBytes")?.as_u64()?,
        })
    });
    let pr_url = latest(EventType::DeliveryPr)
        .and_then(|e| text(e, "url"))
        .or_else(|| latest(EventType::DeliveryReady).and_then(|e| text(e, "prUrl")));
    let blocked_reason = latest(EventType::GoalBlocked).and_then(|e| text(e, "reason"));
    let mut previous: Option<GoalStatus> = None;
    for e in events
        .iter()
        .filter(|e| e.event_type == EventType::GoalStatus)
    {
        let Some(status) = status_of(e) else { continue };
        let repeat = previous == Some(status);
        previous = Some(status);
        let Some(kind) = Kind::of_status(status).filter(|_| !repeat) else {
            continue;
        };
        // The status of a run that `run.aborted` cleared is part of `stopped`.
        if kind == Kind::Cleared && aborted.is_some() {
            continue;
        }
        let reason = match kind {
            Kind::Blocked => blocked_reason.clone().or_else(|| {
                summary
                    .status_reason
                    .as_deref()
                    .map(|r| sanitize_line(r.strip_prefix("blocked: ").unwrap_or(r)))
            }),
            _ if summary.status == status => summary.status_reason.as_deref().map(sanitize_line),
            _ => None,
        };
        let mut missing = Vec::new();
        if completed.is_none() {
            missing.push("run.completed".to_string());
        }
        if matches!(kind, Kind::Complete | Kind::Paused | Kind::Stalled) && zip.is_none() {
            missing.push("zip".to_string());
        }
        if !as_is && !missing.is_empty() {
            continue;
        }
        out.push(Transition {
            run_id: run.to_string(),
            transition_id: e.event_id.clone(),
            kind,
            reason,
            outcome: completed.and_then(|c| text(c, "outcome")),
            label: completed.and_then(|c| text(c, "label")),
            next: next_of(run, kind, zip.as_ref()),
            zip: zip.clone(),
            pr_url: pr_url.clone(),
            missing,
        });
    }
    out.sort_by(|a, b| a.transition_id.cmp(&b.transition_id));
    out
}

/// The transitions whose ids the run's `watchAcks` do not hold.
pub fn outstanding(summary: &RunSummary, all: Vec<Transition>) -> Vec<Transition> {
    all.into_iter()
        .filter(|t| !summary.watch_acks.contains(&t.transition_id))
        .collect()
}

/// The transition `--oldest` prints (issue 1251): of `open` (the outstanding transitions of the session), the one with the smallest
/// transition id, a ULID and so the oldest change, ties by run id. `None` when there is none. The pick depends on the ids alone, so every
/// call over the same stage picks the same transition until it is acknowledged; the caller prints it once it is settled.
pub fn oldest_of(open: &[Transition]) -> Option<&Transition> {
    open.iter()
        .min_by(|a, b| (&a.transition_id, &a.run_id).cmp(&(&b.transition_id, &b.run_id)))
}

/// The transitions one process printed, by run and id, with whether the line had every record (`missing` empty). A transition is printed
/// once; one printed while a record was not there yet is printed once more, once, when every record it named has come ([`Printed::offer`]).
#[derive(Clone, Debug, Default)]
pub struct Printed(BTreeMap<(String, String), bool>);

impl Printed {
    /// True the first time `t` is offered.
    pub fn first(&mut self, t: &Transition) -> bool {
        let key = (t.run_id.clone(), t.transition_id.clone());
        if self.0.contains_key(&key) {
            return false;
        }
        self.0.insert(key, t.missing.is_empty());
        true
    }

    /// True when `t` is to be printed: the first time, and once more when it was printed with `missing` and now has every record.
    pub fn offer(&mut self, t: &Transition) -> bool {
        let key = (t.run_id.clone(), t.transition_id.clone());
        match self.0.get(&key) {
            None => {
                self.0.insert(key, t.missing.is_empty());
                true
            }
            Some(false) if t.missing.is_empty() => {
                self.0.insert(key, true);
                true
            }
            Some(_) => false,
        }
    }

    /// Whether `t` was printed with every record: nothing of it is left to print.
    pub fn done(&self, t: &Transition) -> bool {
        self.0
            .get(&(t.run_id.clone(), t.transition_id.clone()))
            .copied()
            .unwrap_or(false)
    }

    /// Whether `t` was printed, with every record or without.
    pub fn was(&self, t: &Transition) -> bool {
        self.0
            .contains_key(&(t.run_id.clone(), t.transition_id.clone()))
    }
}

/// The counts of a read: the runs of the session, those still open (active) and the transitions nobody acknowledged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub runs: usize,
    pub open: usize,
    pub outstanding: usize,
}

impl Counts {
    fn phrase(self) -> String {
        format!(
            "{} run{}, {} open, {} outstanding transition{}",
            self.runs,
            if self.runs == 1 { "" } else { "s" },
            self.open,
            self.outstanding,
            if self.outstanding == 1 { "" } else { "s" }
        )
    }
}

fn line(session: &str, kind: &str, body: Value) -> Value {
    json!({"session": session, kind: body})
}

impl Transition {
    /// `{"session": <name>, "transition": {...}}`.
    pub fn json(&self, session: &str) -> Value {
        let mut t = json!({
            "runId": self.run_id,
            "transitionId": self.transition_id,
            "kind": self.kind.word(),
            "next": self.next,
            "ack": self.ack_command(session),
        });
        for (k, v) in [
            ("reason", &self.reason),
            ("outcome", &self.outcome),
            ("label", &self.label),
            ("prUrl", &self.pr_url),
        ] {
            if let Some(v) = v {
                t[k] = json!(v);
            }
        }
        if let Some(z) = &self.zip {
            t["zip"] =
                json!({"artifactId": z.artifact_id, "sha256": z.sha256, "sizeBytes": z.size_bytes});
        }
        if !self.missing.is_empty() {
            t["missing"] = json!(self.missing);
        }
        line(session, "transition", t)
    }

    /// The command that acknowledges it.
    pub fn ack_command(&self, session: &str) -> String {
        format!(
            "ham watch --session {session} --ack {}:{}",
            self.run_id, self.transition_id
        )
    }

    /// One plain line: the session, the run, the kind and the id, then what the records say and the next command.
    pub fn plain(&self, session: &str) -> String {
        let mut s = format!(
            "session {session}: run {} {} (transition {})",
            self.run_id,
            self.kind.word(),
            self.transition_id
        );
        if let Some(r) = &self.reason {
            s.push_str(&format!(": {r}"));
        }
        if let Some(l) = &self.label {
            s.push_str(&format!("; {l}"));
        }
        if let Some(z) = &self.zip {
            s.push_str(&format!(
                "; zip {} sha256 {} ({} bytes)",
                z.artifact_id, z.sha256, z.size_bytes
            ));
        }
        if let Some(p) = &self.pr_url {
            s.push_str(&format!("; pull request {p}"));
        }
        if !self.missing.is_empty() {
            s.push_str(&format!("; not there yet: {}", self.missing.join(", ")));
        }
        s.push_str(&format!(
            "; next: {}; acknowledge: {}",
            self.next,
            self.ack_command(session)
        ));
        s
    }
}

/// A run of the session the watch found: `registered`.
pub fn registered_json(session: &str, run_id: &str, status: GoalStatus) -> Value {
    line(
        session,
        "registered",
        json!({"runId": run_id, "status": status}),
    )
}

pub fn registered_plain(session: &str, run_id: &str, status: GoalStatus) -> String {
    format!(
        "session {session}: run {run_id} is in the session ({})",
        json!(status).as_str().unwrap_or("unknown")
    )
}

/// The heartbeat of a follow: the time of the last complete read, the counts, and the runs whose session the stage calls silent.
pub fn heartbeat_json(
    session: &str,
    last_read: &str,
    c: Counts,
    silent: &[(String, String)],
) -> Value {
    let silent: Vec<Value> = silent
        .iter()
        .map(|(run, since)| json!({"runId": run, "silentSince": since}))
        .collect();
    line(
        session,
        "heartbeat",
        json!({"lastCompleteRead": last_read, "runs": c.runs, "open": c.open, "outstanding": c.outstanding, "silent": silent}),
    )
}

pub fn heartbeat_plain(
    session: &str,
    last_read: &str,
    c: Counts,
    silent: &[(String, String)],
) -> String {
    let mut s = if c.runs == 0 {
        format!(
            "session {session}: heartbeat, last complete read {last_read}: no run carries the session yet; a start with --session {session} adds one"
        )
    } else {
        format!(
            "session {session}: heartbeat, last complete read {last_read}: {}",
            c.phrase()
        )
    };
    for (run, since) in silent {
        s.push_str(&format!(
            "; the stage has heard nothing from the session of run {run} since {since}"
        ));
    }
    s
}

/// The line of a follow that has had no complete read for its `--stale-after` seconds. `None`: no read ever completed.
pub fn stale_json(session: &str, last_read: Option<&str>, why: &str) -> Value {
    line(
        session,
        "stale",
        json!({"lastCompleteRead": last_read, "error": why}),
    )
}

pub fn stale_plain(session: &str, last_read: Option<&str>, why: &str) -> String {
    match last_read {
        Some(at) => format!(
            "session {session}: the watch is stale: no complete read since {at} ({why}); nothing here says the runs are fine"
        ),
        None => format!(
            "session {session}: the watch is stale: no read completed since it started ({why}); nothing here says the runs are fine"
        ),
    }
}

/// The last line of `--once` after a complete read.
pub fn summary_json(session: &str, c: Counts) -> Value {
    line(
        session,
        "summary",
        json!({"runs": c.runs, "open": c.open, "outstanding": c.outstanding}),
    )
}

pub fn summary_plain(session: &str, c: Counts) -> String {
    format!("session {session}: {}", c.phrase())
}

/// The sentence of `--once` for a session no run carries: it is no all-clear.
pub fn empty_sentence(session: &str) -> String {
    format!(
        "session {session}: no run carries the session; start a run with --session {session} to add one (a run started in the last seconds shows on the next read)"
    )
}

/// The answer of `--ack`.
pub fn ack_json(session: &str, a: &harness_protocol::session_watch::WatchAckResponse) -> Value {
    line(
        session,
        "ack",
        json!({"runId": a.run_id, "transitionId": a.transition_id, "recorded": a.recorded, "acks": a.acks}),
    )
}

pub fn ack_plain(session: &str, a: &harness_protocol::session_watch::WatchAckResponse) -> String {
    if a.recorded {
        format!(
            "session {session}: run {} transition {} acknowledged; later watches of the session leave it out",
            a.run_id, a.transition_id
        )
    } else {
        format!(
            "session {session}: run {} transition {} was already acknowledged",
            a.run_id, a.transition_id
        )
    }
}
