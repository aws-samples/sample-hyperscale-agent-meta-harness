//! Issue 1339 (done-when 2): the report session of a run. Every delivered head gets a clean-checkout test report, and the run waits for it:
//! a session that ended with the engine's own stop and owes the report (`reportOwed` in its turn-complete: its own time was too short for
//! the report, and its invocation said the run has time for a report session after it, `slice.reportSessionOk`) gets one more session of
//! the same run whose only work is that report.
//!
//! In every other case the run delivers, and `plan-delivery` says why the report is missing in today's words (`REPORT_SKIPPED_NO_TIME`,
//! [`skipped_report`]). A report session that ran and left no report is said as what happened, with its end reason ([`REPORT_SESSION_ENDED`],
//! [`not_made_report`]; review finding 5), never as a skip for time.
//!
//! After the report session `plan-delivery` decides from the engine session (its summary, head, label and version records, from the
//! turn-complete the record keeps) and takes the report of the report session ([`delivered`]): the report session changes no label (root
//! invariant 1).

use crate::ports::{Blobs, Res};
use crate::slices::{Restore, RestoreKind, SlicePlan, Timing, read_plan, read_record, write_once};
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::{
    MAX_SLICES, REPORT_SKIPPED_NO_TIME, TestReport, TestReportStatus, s3,
};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::RunItem;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `runs/<run>/slices/report.json`: the one decision on the run's report session, written once.
pub fn report_key(run_id: &str) -> String {
    format!("runs/{run_id}/slices/report.json")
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
    /// The turn-complete of the engine session, as the state machine passed it.
    pub engine_turn: Value,
    pub decided_at_ms: u64,
}

/// Whether the session of `turn` owes the clean-checkout test report (`reportOwed`).
pub fn owed(turn: Option<&TurnCompleteRequest>) -> bool {
    turn.is_some_and(|t| t.report_owed == Some(true))
}

/// The decision, when the run has one.
pub async fn read<B: Blobs>(blobs: &B, run_id: &str) -> Res<Option<ReportRecord>> {
    read_record(blobs, &report_key(run_id)).await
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
    /// The plan of slice `n`; a report session never plans another.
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
    if let Some(record) = read(blobs, ask.run_id).await? {
        if record.engine_slice != ask.n {
            return Ok(None);
        }
        if read_plan(blobs, ask.run_id, record.slice).await?.is_none() {
            let (Some(own), Some(base)) = (ask.own, ask.base_sha.clone()) else {
                return Ok(None);
            };
            write_plan(blobs, ask.run_id, &record, own, base).await?;
        }
        return Ok(Some(record));
    }
    if !owed(ask.turn)
        || ask.plan.is_some_and(|p| p.report_only)
        || ask.run.status != GoalStatus::Active
        || ask.run.cancel_requested_at.is_some()
        || ask.n >= MAX_SLICES
        || !image_reads(ask.image)
    {
        return Ok(None);
    }
    let (Some(timing), Some(own), Some(base), Some(value)) =
        (ask.timing, ask.own, ask.base_sha.clone(), ask.turn_value)
    else {
        return Ok(None);
    };
    // The report is of the head the session delivered: its final bundle, at the commit its turn-complete names.
    let reported = ask.turn.and_then(|t| t.last_commit_sha.as_deref());
    let Some(head) = own
        .head
        .clone()
        .filter(|h| own.kind == RestoreKind::Bundle && reported == Some(h.as_str()))
    else {
        return Ok(None);
    };
    let record = write_once(
        blobs,
        &report_key(ask.run_id),
        ReportRecord {
            slice: ask.n + 1,
            engine_slice: ask.n,
            head_sha: head,
            engine_s: timing.engine_s,
            engine_turn: value.clone(),
            decided_at_ms: ask.now_ms,
        },
    )
    .await?;
    write_plan(blobs, ask.run_id, &record, own, base).await?;
    Ok(Some(record))
}

/// The plan of the report session, written once: the run's last session, from the engine session's final bundle.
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
            report_session_ok: false,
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
    Ok(read(blobs, run_id).await?.map(|r| Delivered {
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
    let end: String = ham_core::sanitize::sanitize_line(&end)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_END_REASON_CHARS)
        .collect();
    let end = end.trim();
    let end = if end.is_empty() {
        "no reason given"
    } else {
        end
    };
    owed(engine_turn).then(|| {
        TestReport::without_steps(
            run_id,
            head_sha,
            TestReportStatus::NotRun,
            Some(format!("{REPORT_SESSION_ENDED}: {end}")),
        )
    })
}

/// The report `plan-delivery` delivers for a session that owed the report and got no report session (the user's cancel, the run's own
/// time, an image that does not read the member): `not_run` with today's sentence, so the delivery says why the report is missing.
/// `None` when the session owed nothing.
pub fn skipped_report(
    run_id: &str,
    head_sha: &str,
    turn: Option<&TurnCompleteRequest>,
) -> Option<TestReport> {
    owed(turn).then(|| {
        TestReport::without_steps(
            run_id,
            head_sha,
            TestReportStatus::NotRun,
            Some(REPORT_SKIPPED_NO_TIME.to_string()),
        )
    })
}
