//! Issue 1339 (done-when 2): the report session of a run. Every delivered head gets a clean-checkout test report, and the run waits for it:
//! a session that ended with the engine's own stop and owes the report (`reportOwed` in its turn-complete: its own time was too short for
//! the report, and its invocation said the run has time for a report session after it, `slice.reportSessionOk`) gets one more session of
//! the same run whose only work is that report.
//!
//! In every other case the run delivers, and `plan-delivery` says why the report is missing ([`skipped_report`]): in the words of `REPORT_SKIPPED_NO_TIME`, or by its cause when the image cannot make a report session, the bundle did not match or
//! the run has no base. A report session that ran and left no report is said as what happened, with its end reason ([`REPORT_SESSION_ENDED`], [`not_made_report`]; review finding 5), never as a skip for time.
//!
//! A report that has started goes on (issue 1339): a report session whose own end leaves commands without a result says `reportOwed` too and
//! stores what it has. [`go_on`] then lets one more report session follow, from the final bundle of the session before, while each one leaves
//! fewer commands without a result than the one before it. A command that the end of a session stopped counts as one without a result. The
//! bound of the chain: agentd gives the first command without a result a whole session, so each report session leaves at least one less, and
//! at most as many report sessions follow as the engine session left commands without a result. The run's own length (`run.max_run_hours`),
//! [`MAX_SLICES`] and the user's cancel end it earlier. The turn-complete of each is kept (`runs/<run>/slices/<n>-report-part.json`), so
//! [`one_report`] makes the report of the delivery from the versions agentd recorded, with every command once. A session that is lost leaves
//! no part: the session after it starts from the same bundle and so goes on from the same part.
//!
//! When none can follow although the report is owed, [`why_none`] names the cause and `next-slice` stores it with its decision
//! (`SliceEnd.no_report_session`), so the delivery says that cause and never the run's deadline for it.
//!
//! After the report session `plan-delivery` decides from the engine session (its summary, head, label and version records, from the
//! turn-complete the record keeps) and takes the report of the report session ([`delivered`]): the report session changes no label (root
//! invariant 1).

use crate::pinned::{self, Trust};
use crate::ports::{Blobs, Res, Store};
use crate::slices::{
    Restore, RestoreKind, SlicePlan, Timing, read_end, read_plan, read_record, write_once,
};
use agentd::direct::report::cancel::{BEFORE_A_COMMAND, Stopped};
use agentd::direct::report::part::{
    CANCELLED, cut_after_s, finished_in, is_owed, never_ran, never_ran_cancelled, no_result_known,
    result_not_read, waiting,
};
use agentd::direct::report::run::add_to_again_line;
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::{
    DEADLINE_BETWEEN_REASON, DEADLINE_NOT_STARTED, MAX_REPORT_BYTES, MAX_REPORT_TAIL_BYTES,
    MAX_SLICES, OWN_LIMIT_REASON, REPORT_OF_SESSION, REPORT_SKIPPED_NO_TIME, RESULT_IN_SESSION,
    SERVICE_COMMAND_PREFIX, STAGE_TIME_BETWEEN_REASON, TestReport, TestReportStatus, TestStep,
    TestStepRole, banned_claim_word, s3,
};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::RunItem;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `runs/<run>/slices/report.json`: the one decision on the run's report session, written once.
pub fn report_key(run_id: &str) -> String {
    format!("runs/{run_id}/slices/report.json")
}

/// The decision on the report session of engine session `n`, for a run that has one of an earlier engine session already (the repair session
/// after a head the secret scan refused delivers a head of its own).
fn later_report_key(run_id: &str, n: u32) -> String {
    format!("runs/{run_id}/slices/{n}-report.json")
}

/// `runs/<run>/slices/<n>-report-part.json`: what report session `n` left when it owed the rest of the report, written once.
fn part_key(run_id: &str, n: u32) -> String {
    format!("runs/{run_id}/slices/{n}-report-part.json")
}

/// The record of the decision: the slice of the report session, the engine session whose head it reports on, and that session's
/// turn-complete, from which `plan-delivery` reads the label, the summary and the version records of the delivered work.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportRecord {
    /// The slice of the report session.
    pub slice: u32,
    /// The engine session whose head the report session reports on.
    pub engine_slice: u32,
    pub head_sha: String,
    /// The engine seconds of the report session, decided with the decision from the time the run had left, so a retry plans the same session.
    pub engine_s: u32,
    /// The run's total leaves time for one more session after the report session, so a report it cannot end goes on in another.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_session_ok: bool,
    /// The turn-complete of the engine session, as the state machine passed it.
    pub engine_turn: Value,
    pub decided_at_ms: u64,
}

/// Whether the session of `turn` owes the clean-checkout test report (`reportOwed`).
pub fn owed(turn: Option<&TurnCompleteRequest>) -> bool {
    turn.is_some_and(|t| t.report_owed == Some(true))
}

/// The first decision, when the run has one.
pub async fn read<B: Blobs>(blobs: &B, run_id: &str) -> Res<Option<ReportRecord>> {
    read_record(blobs, &report_key(run_id)).await
}

/// The key of the decision for engine session `n`, and that decision when it is stored.
async fn decision_of<B: Blobs>(
    blobs: &B,
    run_id: &str,
    n: u32,
) -> Res<(String, Option<ReportRecord>)> {
    match read(blobs, run_id).await? {
        Some(first) if first.engine_slice != n => {
            let key = later_report_key(run_id, n);
            let record = read_record(blobs, &key).await?;
            Ok((key, record))
        }
        first => Ok((report_key(run_id), first)),
    }
}

/// Whether an image of `protocol` reads the slice member `reportOnly`. A protocol that is not recorded is answered with this build's row, as
/// `start-session` answers it; a protocol of no row reads nothing.
pub fn image_reads(protocol: Option<&str>) -> bool {
    harness_protocol::image_rows::row_for(protocol)
        .is_some_and(|row| row.slice.contains(&"reportOnly"))
}

/// What `next-slice` knows when it asks for a report session after slice `n`.
#[derive(Debug)]
pub struct Ask<'a> {
    pub run_id: &'a str,
    pub n: u32,
    /// The Run item as read right before the decision.
    pub run: &'a RunItem,
    /// The plan of slice `n`; what follows a report session is decided by [`go_on`].
    pub plan: Option<&'a SlicePlan>,
    pub turn: Option<&'a TurnCompleteRequest>,
    /// The turn-complete of slice `n` as the state machine passed it, kept in the record.
    pub turn_value: Option<&'a Value>,
    /// What slice `n` left: its final bundle, else its snapshot.
    pub own: Option<&'a Restore>,
    /// The run's original base commit.
    pub base_sha: Option<String>,
    /// What the run's total leaves for a session after this one.
    pub timing: Option<Timing>,
    /// The protocol of the run's image as the Run item records it.
    pub image: Option<&'a str>,
    pub now_ms: u64,
}

/// Plans the report session after slice `n` when the run allows one (see the module), and answers its record; `None`: the run delivers.
/// A decision that is stored already is answered again, and its plan is written when a retry finds it missing.
pub async fn plan<B: Blobs>(blobs: &B, ask: &Ask<'_>) -> Res<Option<ReportRecord>> {
    let (key, stored) = decision_of(blobs, ask.run_id, ask.n).await?;
    if let Some(record) = stored {
        if read_plan(blobs, ask.run_id, record.slice).await?.is_none() {
            let (Some(own), Some(base)) = (ask.own, ask.base_sha.clone()) else {
                return Ok(None);
            };
            write_plan(blobs, ask.run_id, &record, own, base).await?;
        }
        return Ok(Some(record));
    }
    if ask.plan.is_some_and(|p| p.report_only) {
        return Ok(None);
    }
    let (Some((timing, own, head)), Some(base), Some(value)) =
        (allowed(ask), ask.base_sha.clone(), ask.turn_value)
    else {
        return Ok(None);
    };
    let record = write_once(
        blobs,
        &key,
        ReportRecord {
            slice: ask.n + 1,
            engine_slice: ask.n,
            head_sha: head,
            engine_s: timing.engine_s,
            report_session_ok: !timing.last && ask.n + 1 < MAX_SLICES,
            engine_turn: value.clone(),
            decided_at_ms: ask.now_ms,
        },
    )
    .await?;
    write_plan(blobs, ask.run_id, &record, own, base).await?;
    Ok(Some(record))
}

/// What a report session after slice `n` would run on, when the run allows one: its time, the final bundle and the head it holds.
fn allowed<'a>(ask: &Ask<'a>) -> Option<(Timing, &'a Restore, String)> {
    if !owed(ask.turn)
        || ask.run.status != GoalStatus::Active
        || ask.run.cancel_requested_at.is_some()
        || ask.n >= MAX_SLICES
        || !image_reads(ask.image)
    {
        return None;
    }
    let (own, head) = delivered_bundle(ask)?;
    Some((ask.timing?, own, head))
}

/// Why no report session follows a session that owes the report, when the run's time and the user's cancel are not the cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoReportSession {
    /// The run's image does not read `reportOnly` ([`image_reads`]).
    Image,
    /// The final bundle of the session is not stored where and at the commit its turn-complete names.
    Bundle,
    /// The run has no base commit, which every later session is told.
    NoBase,
    /// The run's total leaves no session.
    Time,
    /// The planned report session was refused at its start, for another cause than the image.
    Start,
    /// A cause of a later build.
    #[serde(other)]
    Unknown,
}

impl NoReportSession {
    /// The cause in words; `None` for the run's time, which has its own sentences.
    fn words(self) -> Option<&'static str> {
        match self {
            Self::Image => Some("the worker image of the run cannot make a report session"),
            Self::Bundle => Some(
                "the stored bundle of the session before it did not match the commit it delivered",
            ),
            Self::NoBase => Some("the run has no base commit to start a report session from"),
            Self::Start => Some(NOT_STARTED),
            Self::Time => None,
            Self::Unknown => Some("no report session could follow"),
        }
    }
}

/// The cause that no report session can follow slice `n`, which owes the report, in the order of [`allowed`]; `None` when the cancel, the run's
/// end or its most sessions are the cause, which the delivery knows itself, and when nothing stands against one.
pub fn why_none(ask: &Ask<'_>) -> Option<NoReportSession> {
    if !owed(ask.turn)
        || ask.run.status != GoalStatus::Active
        || ask.run.cancel_requested_at.is_some()
        || ask.n >= MAX_SLICES
    {
        return None;
    }
    if !image_reads(ask.image) {
        Some(NoReportSession::Image)
    } else if delivered_bundle(ask).is_none() {
        Some(NoReportSession::Bundle)
    } else if ask.base_sha.is_none() {
        Some(NoReportSession::NoBase)
    } else if ask.timing.is_none() {
        Some(NoReportSession::Time)
    } else {
        None
    }
}

/// The final bundle slice `n` left and the head it holds, when that is the commit its turn-complete names: the report is of that head.
fn delivered_bundle<'a>(ask: &Ask<'a>) -> Option<(&'a Restore, String)> {
    let own = ask.own?;
    let reported = ask.turn.and_then(|t| t.last_commit_sha.as_deref());
    let head = own
        .head
        .clone()
        .filter(|h| own.kind == RestoreKind::Bundle && reported == Some(h.as_str()))?;
    Some((own, head))
}

/// What a report session that owes the rest of the report left ([`part_key`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportPart {
    pub slice: u32,
    /// Its turn-complete, whose version record names the report it stored.
    pub turn: Value,
    /// How many commands had no result after it; absent when its report could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<u32>,
    /// It left as many of them as the session before it, so no report session follows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_progress: bool,
    pub decided_at_ms: u64,
}

/// Whether one more report session follows report session `n`, which owes the rest of its report: the run allows one ([`allowed`]) and
/// session `n` left fewer commands without a result than the part it went on from. `next-slice` writes the plan of that session.
pub async fn go_on<S: Store, B: Blobs>(store: &S, blobs: &B, ask: &Ask<'_>) -> Res<bool> {
    let (Some(plan), Some(value), Some(turn)) = (
        ask.plan.filter(|p| p.report_only),
        ask.turn_value,
        ask.turn.filter(|_| owed(ask.turn)),
    ) else {
        return Ok(false);
    };
    let head = turn.last_commit_sha.as_deref().unwrap_or_default();
    let open = match part_of(store, blobs, ask.run_id, ask.n, turn, head).await? {
        Part::Found(r) => Some(waiting(&r)),
        Part::Reason(_) | Part::None | Part::Refused => None,
    };
    // The session it went on from is the one whose bundle it restored. One that stored no part left every command open.
    let from = (1..ask.n).find(|k| plan.restore.key == s3::bundle_key_t(ask.run_id, *k));
    let before = match from {
        Some(k) => match turn_of(blobs, ask.run_id, k).await? {
            Some(t) => match part_of(store, blobs, ask.run_id, k, &t, head).await? {
                Part::Found(r) => Some(waiting(&r).0),
                Part::Reason(_) | Part::None | Part::Refused => None,
            },
            None => None,
        },
        None => None,
    };
    let progress = open.is_some_and(|(open, of)| open > 0 && open < before.unwrap_or(of));
    let part = write_once(
        blobs,
        &part_key(ask.run_id, ask.n),
        ReportPart {
            slice: ask.n,
            turn: value.clone(),
            open: open.and_then(|(open, _)| u32::try_from(open).ok()),
            no_progress: !progress,
            decided_at_ms: ask.now_ms,
        },
    )
    .await?;
    Ok(!part.no_progress && allowed(ask).is_some())
}

/// The turn-complete of session `n` as the decisions kept it: a report session's part, else the engine session of a decision.
async fn turn_of<B: Blobs>(blobs: &B, run_id: &str, n: u32) -> Res<Option<TurnCompleteRequest>> {
    let value = match read_record::<_, ReportPart>(blobs, &part_key(run_id, n)).await? {
        Some(p) => Some(p.turn),
        None => decision_of(blobs, run_id, n)
            .await?
            .1
            .map(|r| r.engine_turn),
    };
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
}

/// The report one session stored, read by the record of its turn-complete.
enum Part {
    Found(Box<TestReport>),
    /// It stored a report of this head without a command, which says why it has none.
    Reason(String),
    /// It stored none, or none of this head.
    None,
    /// What lies there is not what agentd recorded.
    Refused,
}

async fn part_of<S: Store, B: Blobs>(
    store: &S,
    blobs: &B,
    run_id: &str,
    n: u32,
    turn: &TurnCompleteRequest,
    head: &str,
) -> Res<Part> {
    let key = s3::test_report_key_t(run_id, n);
    let bytes = match pinned::trust_of(store, run_id, Some(turn)).await? {
        Trust::Legacy => blobs.get(&key).await?,
        Trust::Unattested => None,
        Trust::Pinned(p) => {
            let pin = p.test_report.as_ref();
            match pinned::read(blobs, &key, pin, "test-report.json", MAX_REPORT_BYTES).await? {
                pinned::Read::Found(bytes) => Some(bytes),
                pinned::Read::Absent => None,
                pinned::Read::Refused(_) => return Ok(Part::Refused),
            }
        }
    };
    Ok(bytes
        .filter(|b| b.len() <= MAX_REPORT_BYTES)
        .and_then(|b| serde_json::from_slice::<TestReport>(&b).ok())
        .filter(|r| r.validate(run_id, head).is_ok())
        .map_or(Part::None, |r| {
            if r.steps.is_empty() {
                Part::Reason(r.reason.unwrap_or_default())
            } else {
                Part::Found(Box::new(r))
            }
        }))
}

/// The plan of the report session, written once: no engine session follows it, from the engine session's final bundle.
async fn write_plan<B: Blobs>(
    blobs: &B,
    run_id: &str,
    record: &ReportRecord,
    own: &Restore,
    base: String,
) -> Res<()> {
    write_once(
        blobs,
        &s3::slice_record_key(run_id, record.slice),
        SlicePlan {
            slice: record.slice,
            engine_s: record.engine_s,
            last: true,
            restore: own.clone(),
            recovery: None,
            base_sha: Some(base),
            sessions_before: record.slice - 1,
            brief: None,
            secret_findings: Vec::new(),
            secret_findings_left_out: 0,
            report_only: true,
            report_session_ok: record.report_session_ok,
            planned_at_ms: record.decided_at_ms,
        },
    )
    .await
    .map(|_| ())
}

/// What `plan-delivery` decides from after a report session: the engine session and its turn-complete.
#[derive(Clone, Debug, PartialEq)]
pub struct Delivered {
    pub engine_slice: u32,
    pub engine_turn: Option<TurnCompleteRequest>,
}

/// [`Delivered`] for slice `slice` when it is a report session (its plan says `reportOnly`); `None` for every other slice.
pub async fn delivered<B: Blobs>(blobs: &B, run_id: &str, slice: u32) -> Res<Option<Delivered>> {
    if !read_plan(blobs, run_id, slice)
        .await?
        .is_some_and(|p| p.report_only)
    {
        return Ok(None);
    }
    // The engine session is the newest one before `slice` that is no report session.
    let mut engine = slice.saturating_sub(1);
    while engine > 1
        && read_plan(blobs, run_id, engine)
            .await?
            .is_some_and(|p| p.report_only)
    {
        engine -= 1;
    }
    Ok(decision_of(blobs, run_id, engine)
        .await?
        .1
        .map(|r| Delivered {
            engine_slice: r.engine_slice,
            engine_turn: serde_json::from_value(r.engine_turn).ok(),
        }))
}

/// Review of issue 1339 (finding 5): how the `reason` of the `not_run` report begins when a report session ran and left no report of its
/// own; its end reason follows after ": " ([`not_made_report`]). The report was not skipped for time, so today's sentence
/// (`REPORT_SKIPPED_NO_TIME`) is not said for it.
pub const REPORT_SESSION_ENDED: &str =
    "test report not made: the report session ended before the report";

/// The longest end reason [`not_made_report`] quotes, in characters; the report's whole reason stays far under its bound.
const MAX_END_REASON_CHARS: usize = 400;

/// How a report session ended, as one plain line: the error of its turn-complete, else its finish reason, else that it left no result.
fn end_words(report_turn: Option<&TurnCompleteRequest>) -> String {
    let end = match report_turn {
        Some(t) => t
            .error
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .unwrap_or(t.finish_reason.as_str())
            .to_string(),
        None => "the session left no result".to_string(),
    };
    one_line(&end)
}

/// `text` as one plain line of at most [`MAX_END_REASON_CHARS`] characters. Its values are hidden before that cut (issue 1346): behind it, a part
/// of one would match no form.
fn one_line(text: &str) -> String {
    let end: String = ham_core::sanitize::sanitize_line(&harness_core::refusal::redact(text))
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_END_REASON_CHARS)
        .collect();
    match end.trim() {
        "" => "no reason given".to_string(),
        end => end.to_string(),
    }
}

/// Review of issue 1339 (finding 5): the report `plan-delivery` delivers when the report session ran (it was invoked) and left no report of
/// its own: `not_run`, with [`REPORT_SESSION_ENDED`] and the session's end reason: the error of its turn-complete (a restore check that
/// refused another head, a failed setup), else its finish reason, else (no turn-complete: the session was lost) that it left no result.
/// The reason is one plain line. `None` when the engine session owed nothing.
pub fn not_made_report(
    run_id: &str,
    head_sha: &str,
    engine_turn: Option<&TurnCompleteRequest>,
    report_turn: Option<&TurnCompleteRequest>,
) -> Option<TestReport> {
    let end = end_words(report_turn);
    owed(engine_turn).then(|| {
        TestReport::without_steps(
            run_id,
            head_sha,
            TestReportStatus::NotRun,
            Some(format!("{REPORT_SESSION_ENDED}: {end}")),
        )
    })
}

/// The report `plan-delivery` delivers for a session that owed the report, stored none and got no report session: `not_run` with the reason
/// why it is missing. The user's cancel and the run's own time keep today's sentence; every other `cause` ([`cause_of`]) is named: an image that
/// cannot make a report session, a bundle that did not match, a run without a base commit. `None` when the session owed nothing.
pub fn skipped_report(
    run_id: &str,
    head_sha: &str,
    turn: Option<&TurnCompleteRequest>,
    cause: Option<NoReportSession>,
) -> Option<TestReport> {
    let why = cause.map_or_else(|| REPORT_SKIPPED_NO_TIME.to_string(), not_made);
    owed(turn)
        .then(|| TestReport::without_steps(run_id, head_sha, TestReportStatus::NotRun, Some(why)))
}

/// The cause `next-slice` stored that no report session followed slice `n`, or that slice `n`, a report session, could not be started.
pub async fn cause_of<B: Blobs>(blobs: &B, run_id: &str, n: u32) -> Res<Option<NoReportSession>> {
    Ok(read_end(blobs, run_id, n)
        .await?
        .and_then(|end| end.no_report_session))
}

/// The reason of a report without a result for `cause`.
fn not_made(cause: NoReportSession) -> String {
    cause.words().map_or_else(
        || REPORT_SKIPPED_NO_TIME.to_string(),
        |words| format!("{REPORT_NOT_MADE}{words}"),
    )
}

/// How the `reason` of a `not_run` report starts that has no result because no report session could follow; the cause comes behind it
/// ([`NoReportSession`]).
pub const REPORT_NOT_MADE: &str = "test report not made: ";

/// Why a command that waits for a session never gets one, behind the words of [`never_ran`]: the report session before it made no progress
/// ([`ReportPart::no_progress`]).
const NO_PROGRESS: &str = "the report session before it got the report no further";
/// The report session that was to run it ended before it.
const SESSION_ENDED: &str = "the report session ended before it: ";
/// The report session that was to run it did not start.
const NOT_STARTED: &str = "the report session could not be started";
/// The run's own end came first.
const RUN_ENDED: &str = "the run's deadline came";

/// What a delivery says of the part session `n` stored when it is not the one agentd recorded.
fn unmatched_words(n: u32) -> String {
    format!("{REPORT_OF_SESSION}{n} did not match the harness's record of it")
}

/// What `plan-delivery` knows when it asks for the one report of a delivery.
#[derive(Debug)]
pub struct Chain<'a> {
    pub run_id: &'a str,
    pub head_sha: &'a str,
    /// The engine session and its turn-complete.
    pub engine: (u32, Option<&'a TurnCompleteRequest>),
    /// The run's last session: the engine session itself, or its last report session with its turn-complete.
    pub last: (u32, Option<&'a TurnCompleteRequest>),
    /// The last session was invoked.
    pub invoked: bool,
    /// The user's cancel is recorded.
    pub cancelled: bool,
}

/// The one report of a delivery whose report went on over sessions, with the sentence that says so when more than one made it. `None` when
/// the report is of one session (the object of the last session is then read as before; one whose command failed in an earlier session says so) and when no session stored a part. When the last
/// session's object is not the one agentd recorded and an earlier session made a result, that result is delivered, and the sentence and each
/// command left open name the part that was not used; with no result before it, `None`.
///
/// The newest part names for each command the session that finished it, and the result is taken from that session's recorded version; a
/// command it left open takes the newest result an earlier session recorded. A command that never got one is listed as not run with what ended the chain. The parts are read one after the other and the report is cut to
/// its bounds after each, so the function never holds more than one part beside it.
pub async fn one_report<S: Store, B: Blobs>(
    store: &S,
    blobs: &B,
    c: &Chain<'_>,
) -> Res<Option<(TestReport, Option<String>)>> {
    let turn_at = async |n: u32| -> Res<Option<TurnCompleteRequest>> {
        if n == c.last.0 {
            Ok(c.last.1.cloned())
        } else if n == c.engine.0 {
            Ok(c.engine.1.cloned())
        } else {
            turn_of(blobs, c.run_id, n).await
        }
    };
    let load = async |n: u32| -> Res<Part> {
        match turn_at(n).await? {
            Some(t) => part_of(store, blobs, c.run_id, n, &t, c.head_sha).await,
            None => Ok(Part::None),
        }
    };
    // Why the last session made no part of the report, in its own report's words.
    let mut last_reason = None;
    // The last session's report is not the one agentd recorded.
    let mut unmatched = false;
    let mut newest = None;
    for n in (c.engine.0..=c.last.0).rev() {
        match load(n).await? {
            Part::Found(r) => {
                newest = Some((n, *r));
                break;
            }
            Part::Refused if n == c.last.0 => unmatched = true,
            Part::Reason(why) if n == c.last.0 => last_reason = Some(why),
            Part::Reason(_) | Part::None | Part::Refused => {}
        }
    }
    let Some((at, mut report)) = newest else {
        return Ok(None);
    };
    let open = report.steps.iter().any(is_owed);
    // The run's own end (or a stage's time) ended the newest session between two commands: nothing is open then, and the report is no report whose
    // commands all ran.
    let ended_between = matches!(
        report.reason.as_deref().and_then(|r| r.lines().next()),
        Some(DEADLINE_BETWEEN_REASON | STAGE_TIME_BETWEEN_REASON)
    );
    let goes_on_from_earlier = report.steps.iter().any(|s| finished_in(s).is_some());
    // The commands that say that they failed in an earlier session.
    let mut told: Vec<usize> = Vec::new();
    if !open && !goes_on_from_earlier && !unmatched {
        // The newest session has every result itself, also when it started over: only a failure in an earlier session is still to say. An
        // earlier part that cannot be read costs no result of this one.
        for k in (c.engine.0..at).rev() {
            if let Ok(Part::Found(part)) = load(k).await {
                fill(&mut report, k, &part, &mut told);
            }
        }
        return Ok((!told.is_empty()).then(|| (report.bounded(), None)));
    }
    let ran_setup = |r: &TestReport| r.steps.iter().any(|s| is_setup(s) && !s.is_not_run());
    let (runs_setup, mut setup_again) = (ran_setup(&report), false);
    // A session that only left the rest to the next one made no part of the report.
    let made = |r: &TestReport| {
        r.steps
            .iter()
            .any(|s| !is_service(s) && !is_owed(s) && finished_in(s).is_none())
    };
    let mut made_in = u32::from(made(&report));
    // The places of the test commands that failed as the first ones of a checkout, the newest session's first.
    let mut failed_first: Vec<usize> = failed_first_in_its_checkout(&report).into_iter().collect();
    let mut services: Vec<TestStep> = Vec::new();
    // The oldest last, so the start of the report is the oldest session's.
    for k in (c.engine.0..at).rev() {
        let part = match load(k).await? {
            Part::Found(p) => *p,
            Part::Reason(_) | Part::None | Part::Refused => continue,
        };
        // A part of other commands (a later session started over with another plan) gave this report nothing.
        let same = fill(&mut report, k, &part, &mut told);
        if same && made(&part) {
            made_in += 1;
            failed_first.extend(failed_first_in_its_checkout(&part));
            setup_again |= runs_setup && ran_setup(&part);
            report.duration_ms = report.duration_ms.saturating_add(part.duration_ms);
            report.started_at = part.started_at.or(report.started_at);
            services.extend(part.steps.into_iter().filter(is_service));
        }
        report = report.bounded();
    }
    let mut cause = cause_of(blobs, c.run_id, at).await?;
    // A later session that was planned and refused at its start has the cause in its own end record.
    if at < c.last.0 && !c.invoked {
        cause = cause_of(blobs, c.run_id, c.last.0).await?;
    }
    if !made(&report) && !report.steps.iter().any(|s| finished_in(s).is_some()) {
        // No command has a result. A report session that ran and made nothing is told by its end ([`not_made_report`]), a cancel and the
        // run's own time in the words they have for a report that never began, any other cause by its name.
        if at < c.last.0 {
            return Ok(None);
        }
        if c.cancelled || at == c.engine.0 {
            let why = if c.cancelled {
                BEFORE_A_COMMAND.to_string()
            } else {
                not_made(cause.unwrap_or(NoReportSession::Unknown))
            };
            let status = TestReportStatus::NotRun;
            let none = TestReport::without_steps(c.run_id, c.head_sha, status, Some(why));
            return Ok(Some((none, None)));
        }
    }
    // A place whose result is not in the version agentd recorded says so: it is neither a pass nor a failure.
    for s in &mut report.steps {
        if let Some(k) = finished_in(s) {
            let why = format!("{RESULT_IN_SESSION}{k} could not be read");
            *s = TestStep::not_run(s.role, s.source, &s.command, &why, s.logged);
        }
    }
    // A server an earlier session started for its commands is listed once, whether or not the newest session needed it too.
    for s in services {
        match report.steps.iter_mut().find(|o| o.command == s.command) {
            Some(o) if o.is_not_run() => *o = s,
            Some(_) => {}
            None => report.steps.insert(0, s),
        }
    }
    let open = report.steps.iter().any(is_owed);
    let end = match &last_reason {
        Some(why) => one_line(why),
        None => end_words(c.last.1),
    };
    let session_end = if unmatched {
        unmatched_words(c.last.0)
    } else {
        format!("{SESSION_ENDED}{end}")
    };
    let most_sessions = format!("the run reached its most sessions ({MAX_SLICES})");
    let no_progress = read_record::<_, ReportPart>(blobs, &part_key(c.run_id, at))
        .await?
        .is_some_and(|p| p.no_progress);
    // What kept the open commands from running; `None`: the run's own end, which has its own sentences.
    let ended = if no_progress {
        Some(NO_PROGRESS)
    } else if at < c.last.0 && !c.invoked {
        cause.and_then(NoReportSession::words).or(Some(NOT_STARTED))
    } else if at < c.last.0 {
        Some(session_end.as_str())
    } else if c.last.0 >= MAX_SLICES {
        Some(most_sessions.as_str())
    } else {
        cause.unwrap_or(NoReportSession::Unknown).words()
    };
    // A later session was invoked and left no part: whether it ran a command that was stopped before is not known.
    let began = at < c.last.0 && c.invoked;
    for s in report.steps.iter_mut().filter(|s| is_owed(s)) {
        match ended {
            // Also beside a cancel: that session stored a report, so its command may have run.
            Some(why) if unmatched => result_not_read(s, why),
            _ if c.cancelled && began => no_result_known(s, CANCELLED),
            _ if c.cancelled => never_ran_cancelled(s),
            Some(why) if began => no_result_known(s, why),
            Some(why) => never_ran(s, why),
            None if cut_after_s(s).is_some() => never_ran(s, RUN_ENDED),
            None => {
                *s = TestStep::not_run(s.role, s.source, &s.command, DEADLINE_NOT_STARTED, s.logged)
            }
        }
    }
    let stopped = report.steps.iter().any(|s| s.timed_out);
    let by_the_run = open && !c.cancelled && ended.is_none();
    report.reason = if open && c.cancelled {
        let commands: Vec<&TestStep> = report.steps.iter().filter(|s| !is_service(s)).collect();
        let finished = commands.iter().filter(|s| !s.is_not_run()).count();
        Some(
            Stopped {
                finished,
                of: commands.len(),
            }
            .reason(),
        )
    } else if by_the_run {
        Some(DEADLINE_BETWEEN_REASON.to_string())
    } else {
        report
            .reason
            .take()
            .or_else(|| stopped.then(|| OWN_LIMIT_REASON.to_string()))
    };
    report.status = if stopped || by_the_run || ended_between {
        TestReportStatus::TimedOut
    } else {
        TestReportStatus::Ran
    };
    let note = (made_in > 1).then(|| {
        let again = if setup_again {
            ", and its setup steps ran again in the later ones"
        } else {
            ""
        };
        let failed = new_checkout_words(&report, &failed_first);
        format!("the test report was made in {made_in} sessions of the run{again}{failed}")
    });
    let note = if unmatched {
        let not_used = format!("{} and was not used", unmatched_words(c.last.0));
        Some(note.map_or(not_used.clone(), |n| format!("{n}; {not_used}")))
    } else {
        note
    };
    // Bounded once more: the servers put back above have outputs of their own.
    Ok(Some((report.bounded(), note)))
}

fn tests(r: &TestReport) -> impl Iterator<Item = &TestStep> {
    r.steps.iter().filter(|s| s.role == TestStepRole::Test)
}

/// The place among the test commands of the first one the session of `part` ran, when it failed.
fn failed_first_in_its_checkout(part: &TestReport) -> Option<usize> {
    let (at, step) = tests(part).enumerate().find(|(_, s)| !s.is_not_run())?;
    (step.timed_out || step.exit_code != Some(0)).then_some(at)
}

/// The longest command [`new_checkout_words`] quotes, in characters.
const MAX_QUOTED_COMMAND_CHARS: usize = 120;

/// What the note says of the commands of `report` at the places `failed` ([`failed_first_in_its_checkout`]) that have a command before them
/// which ran, so in an earlier checkout: its files were not there. The first by its name, the others as a count. A command that holds a word
/// the product never uses for a run is not quoted.
fn new_checkout_words(report: &TestReport, failed: &[usize]) -> String {
    let ran = |s: &TestStep| !s.is_not_run() || s.limit_s.is_some();
    let failed: Vec<&str> = failed
        .iter()
        .filter(|at| tests(report).take(**at).any(ran))
        .filter_map(|at| tests(report).nth(*at).map(|s| s.command.as_str()))
        .collect();
    let Some(first) = failed.last() else {
        return String::new();
    };
    let line = one_line(first);
    let mut name: String = line.chars().take(MAX_QUOTED_COMMAND_CHARS).collect();
    if name.len() < line.len() {
        name.push_str("...");
    }
    let name = match banned_claim_word(&name) {
        Some(_) => "a command".to_string(),
        None => format!("`{}`", name.replace('`', "'")),
    };
    let more = match failed.len() - 1 {
        0 => String::new(),
        n => format!(", and {n} more in later ones"),
    };
    format!(
        "; {name} failed as the first test command in a new checkout, and commands before it ran in an earlier one{more}"
    )
}

fn is_service(s: &TestStep) -> bool {
    s.command.starts_with(SERVICE_COMMAND_PREFIX)
}

fn is_setup(s: &TestStep) -> bool {
    s.role == TestStepRole::Setup && !is_service(s)
}

/// Puts the results session `k` stored (`part`) in the places of `report` that name it, and in those still open that hold the same command: a
/// later session that could not read the part before it started over, and what was finished before stays finished. A command that no session
/// started again after the end of session `k` had stopped it keeps the seconds it had there. A command that failed in session `k` and passes in
/// the later one says so on its step ([`failed_before`]); no result and no count changes. `told` holds the places that have said it: only the newest
/// failure is said. Whether `part` is of the same commands as `report`.
fn fill(report: &mut TestReport, k: u32, part: &TestReport, told: &mut Vec<usize>) -> bool {
    let stored: Vec<&TestStep> = part.steps.iter().filter(|s| !is_service(s)).collect();
    let of = report.steps.iter().filter(|s| !is_service(s)).count();
    if stored.len() != of {
        return false;
    }
    let mut same = true;
    let places = report.steps.iter_mut().filter(|s| !is_service(s));
    for (at, (place, result)) in places.zip(stored).enumerate() {
        // A place that names session `k` was matched by the worker, which also knows the command a step fell back to.
        let named = finished_in(place) == Some(k);
        let matches = result.role == place.role && (named || result.command == place.command);
        same &= matches;
        if matches && (named || is_owed(place)) && !is_owed(result) && finished_in(result).is_none()
        {
            *place = result.clone();
        } else if matches
            && is_owed(place)
            && cut_after_s(place).is_none()
            && cut_after_s(result).is_some()
        {
            // `result` waits too: it adds only the seconds it had.
            *place = result.clone();
        } else if matches
            && !told.contains(&at)
            && let Some(words) = failed_before(place, result, k)
        {
            told.push(at);
            add_to_again_line(place, &words, MAX_REPORT_TAIL_BYTES);
        }
    }
    same
}

/// `it failed in session 1 before (exit 1)`, when `result`, of session `k`, failed and `now`, of a later session that started over, passes.
fn failed_before(now: &TestStep, result: &TestStep, k: u32) -> Option<String> {
    let passes = !now.is_not_run() && !now.timed_out && now.exit_code == Some(0);
    let failed = !result.is_not_run() && (result.timed_out || result.exit_code != Some(0));
    if !passes || !failed {
        return None;
    }
    let how = match (result.timed_out, result.exit_code) {
        (true, _) => format!("timed out after {} s", result.limit_s.unwrap_or(0).max(1)),
        (false, Some(code)) => format!("exit {code}"),
        (false, None) => "no exit code".to_string(),
    };
    Some(format!("it failed in session {k} before ({how})"))
}
