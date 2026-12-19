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
//! | `artifact_ready` | a harness `run.waiting` of kind `artifact-ready` ([`crate::artifact_ready`], issue 1350) | that event |
//! | `no_progress` | the summary's `progress`, at least the watch's threshold old ([`progress_transition`], issue 1350) | its `eventId` |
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
    /// Issue 1350: the head the run delivers is stored; no delivery.
    ArtifactReady,
    /// Issue 1350: the run's session recorded no event for at least the watch's threshold; no loss.
    NoProgress,
}

impl Kind {
    /// Every kind, in the order of the enum.
    pub const ALL: [Kind; 13] = [
        Kind::Held,
        Kind::Waiting,
        Kind::Lost,
        Kind::Paused,
        Kind::Stalled,
        Kind::Blocked,
        Kind::UsageLimited,
        Kind::BudgetLimited,
        Kind::Complete,
        Kind::Cleared,
        Kind::Stopped,
        Kind::ArtifactReady,
        Kind::NoProgress,
    ];

    /// The kind of a word of [`Kind::word`]; `None` for any other text.
    pub fn of_word(w: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.word() == w)
    }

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
            Kind::ArtifactReady => "artifact_ready",
            Kind::NoProgress => "no_progress",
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
    /// Issue 1350: the stored head of an `artifact_ready` transition; the members of `artifact` in `--json`.
    pub artifact: Option<crate::artifact_ready::ArtifactReady>,
    /// Issue 1350: the newest event of the session (id, age in seconds) and the stage's `sessionSilentSince` of a `no_progress` transition.
    pub progress: Option<(String, u64, Option<String>)>,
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
        (Kind::Held | Kind::Waiting | Kind::Lost | Kind::NoProgress, _) => {
            format!("ham watch {run}")
        }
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
        artifact: None,
        progress: None,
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
    // Issue 1350: the service's word that the head the run delivers is stored, once per event id (a store may answer an event twice).
    let mut stored: Vec<&str> = Vec::new();
    for e in &events {
        let Some(a) = crate::artifact_ready::ArtifactReady::parse(e) else {
            continue;
        };
        if stored.contains(&e.event_id.as_str()) {
            continue;
        }
        stored.push(&e.event_id);
        let why = format!(
            "session {} stored head {} ({})",
            a.session,
            a.short_head(),
            a.source_words()
        );
        let mut t = bare(run, e.event_id.clone(), Kind::ArtifactReady, Some(why));
        t.artifact = Some(a);
        out.push(t);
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
            artifact: None,
            progress: None,
            missing,
        });
    }
    out.sort_by(|a, b| a.transition_id.cmp(&b.transition_id));
    out
}

/// Issue 1350: the `no_progress` transition of a run, when the watch has a threshold (`after`), the summary carries `progress` (the newest
/// event of the run's session as the stage read it) and that event is at least `after` old by the stage's clock (`ageS`). Its id is the
/// event's id, so a new event gives a new transition and an acknowledged one stays acknowledged. Without `after`, none is ever made. A
/// session records nothing while one long command runs: the transition says the session is quiet, never that it is lost.
pub fn progress_transition(
    summary: &RunSummary,
    after: Option<std::time::Duration>,
) -> Option<Transition> {
    let after = after?;
    let p = summary.progress.as_deref()?;
    if !harness_protocol::common::is_ulid(&p.event_id) || p.age_s < after.as_secs() {
        return None;
    }
    let silent = summary.session_silent_since.as_deref().map(sanitize_line);
    let mut why = format!("no event from the run's session for {} min", p.age_s / 60);
    if let Some(at) = silent.as_deref().and_then(utc_hh_mm) {
        why.push_str(&format!(
            "; the stage calls the session silent since {at} UTC"
        ));
    }
    let mut t = bare(
        &summary.run_id,
        p.event_id.clone(),
        Kind::NoProgress,
        Some(why),
    );
    t.progress = Some((p.event_id.clone(), p.age_s, silent));
    Some(t)
}

/// `hh:mm` of an RFC 3339 UTC time; `None` for a text that is no UTC time.
fn utc_hh_mm(at: &str) -> Option<String> {
    harness_protocol::common::is_utc_timestamp(at)
        .then(|| at.get(11..16).map(str::to_string))
        .flatten()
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

/// The words after a run id that name its backend in a plain line: ` on <alias>`, or nothing for a watch of one backend.
fn on(backend: Option<&str>) -> String {
    backend.map(|a| format!(" on {a}")).unwrap_or_default()
}

/// `v[kind]` with the member `backend` when `backend` names one.
fn with_backend(mut v: Value, kind: &str, backend: Option<&str>) -> Value {
    if let Some(alias) = backend {
        v[kind]["backend"] = json!(alias);
    }
    v
}

/// What a notice tells the coordinator (issue 1304): `Ready` (the run delivered a zip, so its own check can start), `NotReady` (nothing to
/// act on yet: a held run, a session the stage starts again by itself, a zip that may still come) or `Blocker` (the run needs the
/// coordinator: it stalled, paused, waits for an answer, or ended without a usable zip). It never moves a hold, certifies a result or
/// stands for an outcome label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    NotReady,
    Blocker,
}

impl Readiness {
    /// The word of the JSON line: `ready`, `not_ready`, `blocker`.
    pub fn word(self) -> &'static str {
        match self {
            Readiness::Ready => "ready",
            Readiness::NotReady => "not_ready",
            Readiness::Blocker => "blocker",
        }
    }

    /// The words of the plain line: `ready`, `not ready`, `blocker`.
    pub fn label(self) -> &'static str {
        match self {
            Readiness::Ready => "ready",
            Readiness::NotReady => "not ready",
            Readiness::Blocker => "blocker",
        }
    }
}

/// The notice of a transition (issue 1304): readiness or a blocker, and one sentence that says what the coordinator does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub readiness: Readiness,
    pub text: String,
}

/// The exception of a resume, in the notice of a paused or stalled run: a resume cannot carry the files a start uploaded.
const RESUME_UPLOADS: &str =
    "a run started with uploaded files: ham continue <runId> with the same --attach";

/// The Unix milliseconds of a ULID's time part (its first ten characters), or `None` for a text that is no ULID.
pub fn record_ms(id: &str) -> Option<u64> {
    if !harness_protocol::common::is_ulid(id) {
        return None;
    }
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    id.bytes().take(10).try_fold(0u64, |ms, c| {
        let digit = CROCKFORD.iter().position(|d| *d == c)?;
        Some((ms << 5) | digit as u64)
    })
}

/// Whether the record whose ULID is `id` is at least `age` old at `now_ms` (Unix milliseconds); `false` for an id that is no ULID. A watch
/// reads the age of a status from its record, so a run that ended long before the watch started is judged by when it ended.
pub fn record_older_than(id: &str, now_ms: u64, age: std::time::Duration) -> bool {
    let age_ms = u64::try_from(age.as_millis()).unwrap_or(u64::MAX);
    record_ms(id).is_some_and(|at| now_ms >= at.saturating_add(age_ms))
}

impl Transition {
    /// `<runId>:<transitionId>` (issue 1304): the key of this transition's notice, the text `--ack` takes. Both parts are ULIDs of the
    /// stage's records, so every read of the same stage gives the same key, and a coordinator that dedupes its downstream check on it
    /// starts that check once however often the notice is printed again.
    pub fn key(&self) -> String {
        format!("{}:{}", self.run_id, self.transition_id)
    }

    /// The notice of this transition (issue 1304). `late` says that the settle time passed since the status was recorded (or since this
    /// watch first saw it): a zip that is still missing then will not come, and the run ended without a usable artifact.
    pub fn notice(&self, late: bool) -> Notice {
        let run = &self.run_id;
        let snapshot = format!("ham pull {run} --snapshot downloads its latest saved copy");
        let no_zip = self.missing.iter().any(|m| m == "zip");
        let zip_words = || match (&self.zip, no_zip, late) {
            (Some(z), _, _) => format!("zip {} is there", z.artifact_id),
            (None, true, false) => "its zip is not there yet".to_string(),
            _ => format!("it ended without a zip: {snapshot}"),
        };
        let (readiness, text) = match self.kind {
            Kind::Held => (
                Readiness::NotReady,
                format!(
                    "{}; the stage starts it then, and this notice does not start it; {} follows it",
                    self.reason.as_deref().unwrap_or("held"),
                    self.next
                ),
            ),
            Kind::Lost => (
                Readiness::NotReady,
                format!(
                    "the stage starts a new session by itself when the run has time left: from the files it read back from the lost session's storage when its checks leave no doubt, else from its latest saved copy, else from the run's first files; otherwise the run ends, which is a transition of its own; {} follows it",
                    self.next
                ),
            ),
            Kind::Waiting => (
                Readiness::Blocker,
                format!("the run waits for an answer; {} shows the question", self.next),
            ),
            Kind::Complete => match (&self.zip, late) {
                (Some(z), _) => (
                    Readiness::Ready,
                    format!(
                        "the run delivered zip {}; {} downloads it, and your own review and checks decide what it is worth",
                        z.artifact_id, self.next
                    ),
                ),
                (None, false) => (
                    Readiness::NotReady,
                    "the run is complete and its zip is not there yet; read the session again before you act".to_string(),
                ),
                (None, true) => (
                    Readiness::Blocker,
                    format!("the run ended without a zip; {snapshot}"),
                ),
            },
            Kind::Stalled => (
                Readiness::Blocker,
                format!("the run stalled before its work was done; {}; {} continues it ({RESUME_UPLOADS})", zip_words(), self.next),
            ),
            Kind::Paused => (
                Readiness::Blocker,
                format!("the run paused before its work was done; {}; {} continues it ({RESUME_UPLOADS})", zip_words(), self.next),
            ),
            Kind::Blocked => (Readiness::Blocker, format!("the run is blocked and delivered nothing; {snapshot}")),
            Kind::UsageLimited => (
                Readiness::Blocker,
                format!("the run stopped at a usage limit and delivered nothing; {snapshot}"),
            ),
            Kind::BudgetLimited => (
                Readiness::Blocker,
                format!("the run stopped at its budget and delivered nothing; {snapshot}"),
            ),
            Kind::Cleared => (Readiness::Blocker, format!("the run was cleared and delivered nothing; {snapshot}")),
            Kind::Stopped => (Readiness::Blocker, format!("the run was stopped and delivered nothing; {snapshot}")),
            Kind::ArtifactReady => (
                Readiness::Ready,
                format!(
                    "the head the run delivers is stored{}; this is no delivery, and the run's own checks still decide how it ends; {} downloads the stored copy: check that its head is {}",
                    self.artifact.as_ref().map(|a| format!(" ({})", a.source_words())).unwrap_or_default(),
                    self.next,
                    self.artifact.as_ref().map_or("the one named here", |a| a.head_sha.as_str())
                ),
            ),
            Kind::NoProgress => (
                Readiness::Blocker,
                format!(
                    "the run's session is quiet: quiet is no loss, and a long command records nothing while it runs; {} shows what it does, and the run goes on unless you act",
                    self.next
                ),
            ),
        };
        Notice { readiness, text }
    }

    /// [`Transition::json_on`] with the notice of `late` (issue 1304).
    pub fn json_at(&self, session: &str, backend: Option<&str>, late: bool) -> Value {
        let mut v = self.bare_json(session);
        if let Some(alias) = backend {
            v["transition"]["backend"] = json!(alias);
        }
        let n = self.notice(late);
        v["transition"]["notice"] = json!({"readiness": n.readiness.word(), "text": n.text});
        v
    }

    /// [`Transition::plain_on`] with the notice of `late` (issue 1304).
    pub fn plain_at(&self, session: &str, backend: Option<&str>, late: bool) -> String {
        self.line_of(session, backend, late)
    }

    /// `{"session": <name>, "transition": {...}}`, with the key and the notice of a status recorded within its settle time.
    pub fn json(&self, session: &str) -> Value {
        self.json_at(session, None, false)
    }

    fn bare_json(&self, session: &str) -> Value {
        let mut t = json!({
            "runId": self.run_id,
            "transitionId": self.transition_id,
            "kind": self.kind.word(),
            "next": self.next,
            "ack": self.ack_command(session),
            "key": self.key(),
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
        // Issue 1350: the stored head of `artifact_ready`, and the progress of `no_progress`.
        if let Some(a) = &self.artifact {
            let mut v = json!({"session": a.session, "headSha": a.head_sha, "source": a.source, "object": a.object});
            if let Some(s) = &a.sha256 {
                v["sha256"] = json!(s);
            }
            if let Some(id) = &a.version_id {
                v["versionId"] = json!(id);
            }
            t["artifact"] = v;
        }
        if let Some((id, age, silent)) = &self.progress {
            t["progress"] = json!({"eventId": id, "ageS": age});
            if let Some(at) = silent {
                t["sessionSilentSince"] = json!(at);
            }
        }
        if !self.missing.is_empty() {
            t["missing"] = json!(self.missing);
        }
        line(session, "transition", t)
    }

    /// The command that acknowledges it.
    pub fn ack_command(&self, session: &str) -> String {
        format!("ham watch --session {session} --ack {}", self.key())
    }

    /// One plain line: the session, the run, the kind and the id, then what the records say and the next command.
    pub fn plain(&self, session: &str) -> String {
        self.plain_on(session, None)
    }

    /// [`Transition::json`] of a watch over several backends (issue 1271): `backend` adds the member `backend`; `None` gives the same bytes.
    pub fn json_on(&self, session: &str, backend: Option<&str>) -> Value {
        self.json_at(session, backend, false)
    }

    /// [`Transition::plain`] of a watch over several backends (issue 1271): `backend` adds ` on <alias>` after the run id; `None` gives the
    /// same bytes.
    pub fn plain_on(&self, session: &str, backend: Option<&str>) -> String {
        self.plain_at(session, backend, false)
    }

    fn line_of(&self, session: &str, backend: Option<&str>, late: bool) -> String {
        let mut s = format!(
            "session {session}: run {}{} {} (transition {})",
            self.run_id,
            on(backend),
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
        let n = self.notice(late);
        s.push_str(&format!("; {}: {}", n.readiness.label(), n.text));
        s.push_str(&format!(
            "; next: {}; acknowledge: {}",
            self.next,
            self.ack_command(session)
        ));
        s
    }
}

/// Issue 1304: what a start says about the watch session its run joined, on standard error beside the start line: the session, the layer
/// that named it (`--session`, or the setting `run.watch_session`) and the command that reports the run. `from_file` is true when the
/// setting named it.
pub fn joined_line(session: &str, from_file: bool) -> String {
    let by = if from_file {
        "run.watch_session"
    } else {
        "--session"
    };
    format!(
        "ham: the run joined watch session {session} ({by}); ham watch --session {session} reports it"
    )
}

/// Issue 1304: the line after the refusal of a stage that predates session watches, for a start whose session the setting named: the start
/// line had no `--session` to drop, so the line names the key and how to start without it. `None` for a start whose `--session` named it.
pub fn setting_refused_line(code: &str, from_file: bool) -> Option<String> {
    (from_file && code == "stage-predates-session-watch").then(|| {
        "ham: the session came from run.watch_session; run ham config unset run.watch_session to start without a session on this stage".to_string()
    })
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
    registered_plain_on(session, run_id, status, None)
}

/// [`registered_json`] of a watch over several backends (issue 1271): `backend` adds the member `backend`; `None` gives the same bytes.
pub fn registered_json_on(
    session: &str,
    run_id: &str,
    status: GoalStatus,
    backend: Option<&str>,
) -> Value {
    with_backend(
        registered_json(session, run_id, status),
        "registered",
        backend,
    )
}

/// [`registered_plain`] of a watch over several backends: `backend` adds ` on <alias>` after the run id.
pub fn registered_plain_on(
    session: &str,
    run_id: &str,
    status: GoalStatus,
    backend: Option<&str>,
) -> String {
    format!(
        "session {session}: run {run_id}{} is in the session ({})",
        on(backend),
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
    ack_plain_on(session, a, None)
}

/// [`ack_json`] of a watch over several backends (issue 1271): `backend` adds the member `backend`; `None` gives the same bytes.
pub fn ack_json_on(
    session: &str,
    a: &harness_protocol::session_watch::WatchAckResponse,
    backend: Option<&str>,
) -> Value {
    with_backend(ack_json(session, a), "ack", backend)
}

/// [`ack_plain`] of a watch over several backends: `backend` adds ` on <alias>` after the run id.
pub fn ack_plain_on(
    session: &str,
    a: &harness_protocol::session_watch::WatchAckResponse,
    backend: Option<&str>,
) -> String {
    let at = on(backend);
    if a.recorded {
        format!(
            "session {session}: run {}{at} transition {} acknowledged; later watches of the session leave it out",
            a.run_id, a.transition_id
        )
    } else {
        format!(
            "session {session}: run {}{at} transition {} was already acknowledged",
            a.run_id, a.transition_id
        )
    }
}

// ---- several backends (issue 1271) ----------------------------------------------------------------------------------------------------

/// What a watch over several backends knows of one backend: its last complete read (its time and what it found), the error of its last
/// read when that one failed, and how long it has gone without a complete read (since the watch started, when none completed yet).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendState {
    pub alias: String,
    /// The time of the last complete read, as a line shows it; `None`: no read of this backend completed.
    pub last_read: Option<String>,
    /// The counts of the last complete read.
    pub counts: Counts,
    /// The runs of the last complete read whose session the stage calls silent, with the time.
    pub silent: Vec<(String, String)>,
    /// Why the last read failed; `None` when it completed.
    pub error: Option<String>,
    /// How long since the last complete read, or since the watch started.
    pub quiet: std::time::Duration,
}

/// The backends whose last read failed, in the order given.
pub fn failed(states: &[BackendState]) -> Vec<&BackendState> {
    states.iter().filter(|s| s.error.is_some()).collect()
}

/// The backends that have had no complete read for `after`: a follow over several backends is stale when this is not empty, and its stale
/// line names these and no other.
pub fn stale_of(states: &[BackendState], after: std::time::Duration) -> Vec<&BackendState> {
    states.iter().filter(|s| s.quiet >= after).collect()
}

/// The counts of every backend that had a complete read, each from its last one.
pub fn total(states: &[BackendState]) -> Counts {
    states
        .iter()
        .filter(|s| s.last_read.is_some())
        .fold(Counts::default(), |c, s| Counts {
            runs: c.runs + s.counts.runs,
            open: c.open + s.counts.open,
            outstanding: c.outstanding + s.counts.outstanding,
        })
}

/// The oldest of the backends' last complete reads; `None` when one of them has none.
fn oldest_read<'a>(states: impl IntoIterator<Item = &'a BackendState>) -> Option<String> {
    let mut oldest: Option<&str> = None;
    for s in states {
        let at = s.last_read.as_deref()?;
        oldest = Some(oldest.map_or(at, |o| o.min(at)));
    }
    oldest.map(str::to_string)
}

fn failed_json(states: &[BackendState]) -> Value {
    json!(
        failed(states)
            .iter()
            .map(|s| json!({"backend": s.alias, "error": s.error}))
            .collect::<Vec<_>>()
    )
}

/// The heartbeat of a follow over several backends: the totals of the backends read, `lastCompleteRead` the oldest of their last complete
/// reads (`null` while one has none), each backend with its own, the silent runs with their backend, and the backends whose last read failed.
pub fn heartbeat_json_of(session: &str, states: &[BackendState]) -> Value {
    let c = total(states);
    let silent: Vec<Value> = states
        .iter()
        .filter(|s| s.last_read.is_some())
        .flat_map(|s| {
            s.silent
                .iter()
                .map(|(run, since)| json!({"runId": run, "silentSince": since, "backend": s.alias}))
        })
        .collect();
    let backends: Vec<Value> = states
        .iter()
        .map(|s| {
            let mut b = json!({"backend": s.alias, "lastCompleteRead": s.last_read});
            if s.last_read.is_some() {
                b["runs"] = json!(s.counts.runs);
                b["open"] = json!(s.counts.open);
                b["outstanding"] = json!(s.counts.outstanding);
            }
            if let Some(e) = &s.error {
                b["error"] = json!(e);
            }
            b
        })
        .collect();
    line(
        session,
        "heartbeat",
        json!({"lastCompleteRead": oldest_read(states), "runs": c.runs, "open": c.open, "outstanding": c.outstanding,
            "silent": silent, "backends": backends, "failed": failed_json(states)}),
    )
}

/// The plain heartbeat of a follow over several backends: one part for each backend, in config order.
pub fn heartbeat_plain_of(session: &str, states: &[BackendState]) -> String {
    let parts: Vec<String> = states
        .iter()
        .map(|s| match (&s.last_read, &s.error) {
            (Some(at), error) => {
                let mut p = if s.counts.runs == 0 {
                    format!(
                        "{}: last complete read {at}: no run carries the session there yet",
                        s.alias
                    )
                } else {
                    format!("{}: last complete read {at}: {}", s.alias, s.counts.phrase())
                };
                for (run, since) in &s.silent {
                    p.push_str(&format!(
                        "; the stage of {} has heard nothing from the session of run {run} since {since}",
                        s.alias
                    ));
                }
                if let Some(e) = error {
                    p.push_str(&format!("; its last read failed: {e}"));
                }
                p
            }
            (None, Some(e)) => format!("{}: {e} (no complete read yet)", s.alias),
            (None, None) => format!("{}: no complete read yet", s.alias),
        })
        .collect();
    format!("session {session}: heartbeat: {}", parts.join("; "))
}

fn stale_why(s: &BackendState, after: std::time::Duration) -> String {
    s.error.clone().unwrap_or_else(|| {
        format!(
            "the stage did not answer a read within {} seconds",
            after.as_secs()
        )
    })
}

/// The stale line of a follow over several backends: it names each backend that has had no complete read for `after` ([`stale_of`]) and
/// why, and no other.
pub fn stale_json_of(session: &str, states: &[BackendState], after: std::time::Duration) -> Value {
    let stale = stale_of(states, after);
    let error = stale
        .iter()
        .map(|s| format!("{}: {}", s.alias, stale_why(s, after)))
        .collect::<Vec<_>>()
        .join("; ");
    let backends: Vec<Value> = stale
        .iter()
        .map(|s| json!({"backend": s.alias, "lastCompleteRead": s.last_read, "error": stale_why(s, after)}))
        .collect();
    line(
        session,
        "stale",
        json!({"lastCompleteRead": oldest_read(stale.iter().copied()), "error": error, "backends": backends}),
    )
}

pub fn stale_plain_of(
    session: &str,
    states: &[BackendState],
    after: std::time::Duration,
) -> String {
    let parts: Vec<String> = stale_of(states, after)
        .iter()
        .map(|s| match &s.last_read {
            Some(at) => format!(
                "{}: no complete read since {at} ({})",
                s.alias,
                stale_why(s, after)
            ),
            None => format!(
                "{}: no read completed since the watch started ({})",
                s.alias,
                stale_why(s, after)
            ),
        })
        .collect();
    format!(
        "session {session}: the watch is stale: {}; nothing here says the runs are fine",
        parts.join("; ")
    )
}

/// The last line of `--once` over several backends: the totals and each backend read, then each backend whose read failed.
pub fn summary_json_of(session: &str, states: &[BackendState]) -> Value {
    let c = total(states);
    let backends: Vec<Value> = states
        .iter()
        .filter(|s| s.last_read.is_some())
        .map(|s| json!({"backend": s.alias, "runs": s.counts.runs, "open": s.counts.open, "outstanding": s.counts.outstanding}))
        .collect();
    line(
        session,
        "summary",
        json!({"runs": c.runs, "open": c.open, "outstanding": c.outstanding, "backends": backends, "failed": failed_json(states)}),
    )
}

pub fn summary_plain_of(session: &str, states: &[BackendState]) -> String {
    let each: Vec<String> = states
        .iter()
        .filter(|s| s.last_read.is_some())
        .map(|s| format!("{}: {}", s.alias, s.counts.phrase()))
        .collect();
    let mut out = format!("session {session}: {}", total(states).phrase());
    if !each.is_empty() {
        out.push_str(&format!(" ({})", each.join("; ")));
    }
    for s in failed(states) {
        out.push_str(&format!(
            "; {}: {}; nothing here says the runs of {} are fine",
            s.alias,
            s.error.as_deref().unwrap_or_default(),
            s.alias
        ));
    }
    out
}
