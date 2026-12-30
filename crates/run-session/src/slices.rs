//! A run that outlives one microVM session.
//!
//! AgentCore ends a microVM session after 28,800 s. A run is therefore a list of slices: slice n is turn n of the one direct agent (its own
//! Turn item, its own `turns/n/` prefix in the bucket, its own runtime session id). The state machine owns the loop; this module is what the
//! `next-slice` op decides after each slice and what `start-session` obeys when it starts the next.
//!
//! Records, both written once (create-only) under `runs/<run>/slices/`, so a repeated call returns what the first call decided:
//!
//! * `<n>.json` ([`SlicePlan`]): what slice n restores, how many seconds its engine may run and whether it is the last.
//! * `<n>-end.json` ([`SliceEnd`]): how slice n ended and what was decided: go on with slice n+1, or deliver and end the run.
//!
//! A slice that was lost is also told to the run's events ([`announce_lost`]): one `run.waiting` event of the harness that names
//! the session, why it was lost and what follows, so a client can say it while the run goes on.
//!
//! Issue 1368: every other end of a slice is told too ([`announce_ended`]): one `run.waiting` event of the harness of kind `session-ended`
//! that names the session, when it started and ended, why it ended (the session time limit, the engine's stop, the run's time, no
//! progress, the user's cancel) and what follows, so a client lists each session and says when one handed over to the next.
//!
//! A cancel that sticks. The user's keep-the-work cancel is one attribute of the Run item (`cancelRequestedAt`, written by control-api).
//! `next-slice` reads the Run item again right before its decision, after everything that takes time, and with the record set it starts
//! no further session: a verdict to go on, and every end the loop would count itself (a lost session, a failed restore, no progress, no time
//! left), becomes "deliver" with the reason [`EndReason::Cancelled`]. An end the engine made and the run's total time keep their own reason.
//! `start-session` refuses a slice that was not invoked yet, so a cancel that lands after a stored decision to go on still starts nothing:
//! the machine's Catch leads back to `next-slice` for that slice, whose decision is made fresh. `plan-delivery` reads the record too.
//!
//! What the loop guarantees: the service writes the plan of slice n+1 only after it stopped the session of slice n and read how slice n ended;
//! the Agent item moves to slice n+1 (new session id, new refresh nonce) before the new session is invoked, so the old session can neither refresh
//! its credentials nor pass worker-api's generation check; work that was in the tree at the deadline is committed and bundled by agentd before it
//! says `handoff`; work since the last periodic snapshot of a session that vanished is lost, which is the recovery interval of the snapshot.

use crate::error::RunSessionError;
use crate::finalize::stop_agent_machine;
use crate::ops::{Deps, SessionState};
use crate::plan_delivery::sha_ok;
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use crate::prepare::read_request;
use crate::recover::{self, RecoveryResult, STATE_ABANDONED, STATE_COPIED, STATE_SKIPPED};
use ham_core::lost_session::{
    CAUSE_END_REQUESTED, CAUSE_NO_HEARTBEAT, CAUSE_NO_RESULT, CAUSE_RESTORE_FAILED, FROM_COPY,
    FROM_RECOVERED, FROM_START, KIND, LostRecovery, LostStorage, SessionLost, THEN_END,
    THEN_RESTART,
};
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::common::is_utc_timestamp;
use harness_protocol::direct::{
    DEFAULT_MAX_RUN_S, DIRECT_AGENT_ID, DirectOutcome, DirectSummary, MAX_DIRECT_TIMEOUT_S,
    MAX_EMPTY_SLICES, MAX_SLICE_BRIEF_BYTES, MAX_SLICES, MIN_SLICE_ENGINE_S, OLD_WORKER_TAIL_S,
    SLICE_RESERVE_S, SessionEnded, max_run_s_ok, s3,
};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{AgentItem, RecoveredCopyRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use worker_api::handler::Minter;

/// Why a run left the slice loop. `finalize` turns it into the status, the reason and the resume mode of the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// The run used the total time it was given: paused.
    TotalTime,
    /// A session stopped answering (or could not start) and no new session follows: no time is left, or its storage was read back
    /// nearly full (issue 1402: no count of lost sessions ends a run): stalled.
    SessionLost,
    /// A session could not restore the earlier slice's work and no time is left for a new one (issue 1402): stalled.
    RestoreFailed,
    /// Sessions in a row ran to their deadline and left the work as they found it: stalled.
    NoProgress,
    /// The run was ended by someone else (discarded) while the loop ran; `finalize` keeps its status.
    RunEnded,
    /// The user's keep-the-work cancel is recorded on the Run item, and the slice ended without a session that goes on. No further
    /// session is started and what exists is delivered; `finalize` ends such a run `complete`.
    Cancelled,
}

impl EndReason {
    /// The wire word, which is also the code in front of the run's `statusReason`.
    pub fn code(self) -> &'static str {
        match self {
            Self::TotalTime => "total_time",
            Self::SessionLost => "session_lost",
            Self::RestoreFailed => "restore_failed",
            Self::NoProgress => "no_progress",
            Self::RunEnded => "run_ended",
            Self::Cancelled => "cancelled",
        }
    }
}

fn one() -> u32 {
    1
}

/// `$.loop` of the state machine: which slice the machine is in and what the loop has counted. `Init` sets `{"slice": 1}`; `next-slice` answers
/// the new value, and the machine goes back to `StartSession` when `continue` is true.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopState {
    #[serde(default = "one")]
    pub slice: u32,
    /// Slices in a row that were lost.
    #[serde(default)]
    pub lost: u32,
    /// Slices in a row that ran to their deadline and changed nothing.
    #[serde(default)]
    pub empty: u32,
    #[serde(default, rename = "continue")]
    pub cont: bool,
    /// Always written (null when the loop has no reason of its own): the machine's ResultSelector reads the path.
    #[serde(default)]
    pub end_reason: Option<EndReason>,
}

impl Default for LoopState {
    fn default() -> Self {
        LoopState {
            slice: 1,
            lost: 0,
            empty: 0,
            cont: false,
            end_reason: None,
        }
    }
}

/// Review of issue 1402: the pause before the session that follows the first slice in a row that never ran (no record says its session
/// was invoked) or could not restore the work. The pause doubles after each further such slice, up to [`MAX_PAUSE_S`]; a slice whose
/// session was invoked and that restored the work sets none, so the pause starts again from this after it.
pub const FIRST_PAUSE_S: u32 = 30;
/// Review of issue 1402: the longest pause before a new session.
pub const MAX_PAUSE_S: u32 = 900;

/// Review of issue 1402: the pause after a slice that never ran or could not restore the work, given the pause the slice before it set
/// (0 for none): [`FIRST_PAUSE_S`], else twice the one before, at most [`MAX_PAUSE_S`].
pub fn next_pause_s(before: u32) -> u32 {
    if before == 0 {
        FIRST_PAUSE_S
    } else {
        before.saturating_mul(2).min(MAX_PAUSE_S)
    }
}

/// Issue 1420: the words, in lower case, of a start that met no EC2 capacity or the account's vCPU limit, as AgentCore and EC2 write them.
/// `crate::finalize::blocked_reason` reads them too, so a blocked run's reason and a paused start's cause agree.
pub const NO_CAPACITY_WORDS: [&str; 5] = [
    "insufficient ec2 capacity",
    "insufficientinstancecapacity",
    "vcpulimitexceeded",
    "vcpu limit",
    "requested more vcpu capacity",
];

/// Issue 1420: AgentCore's words for a machine it could not launch, in lower case, whatever the cause. A start that failed so is a start
/// that did not run for the cause [`ham_core::lost_session::START_NO_CAPACITY`]; the reason of a blocked run leads with the capacity
/// sentences for them only when the words also name capacity or vCPU (`crate::finalize`, issue 1420), so a subnet, parameter or
/// permission fault gets no advice to start again later.
pub const LAUNCH_FAILED_WORDS: &str = "failed to launch ec2 instance";

/// Issue 1420: the cause the service gives for a start that never ran, from the class of the start's error alone (the error the
/// machine caught, `$.session.failure`): no EC2 machine could be launched (no capacity, or the account's vCPU limit), the start was
/// throttled, or it failed for another reason. The words never carry the error's own text, an account number or an ARN.
pub fn start_failure(failure: Option<&crate::ops::StatesFailure>) -> &'static str {
    use ham_core::lost_session::{START_FAILED, START_NO_CAPACITY, START_THROTTLED};
    let reason = failure
        .map(crate::ops::failure_reason)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if reason.contains(LAUNCH_FAILED_WORDS) || NO_CAPACITY_WORDS.iter().any(|w| reason.contains(w))
    {
        START_NO_CAPACITY
    } else if [
        "(429)",
        "asked to slow down",
        "throttl",
        "toomanyrequests",
        "rate exceeded",
    ]
    .iter()
    .any(|w| reason.contains(w))
    {
        START_THROTTLED
    } else {
        START_FAILED
    }
}

/// The answer of `next-slice`: the loop state, and (review of issue 1402) the seconds the run waits before it starts the next slice: the
/// callback task `PauseCheck` waits them as its timeout (issue 1420, `TimeoutSecondsPath`), and the Wait state `Pause` waits them when
/// there are none or when `PauseCheck` failed. `pauseS` is always written, 0 for no pause, because `SliceChoice` and both paths must
/// find it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SliceAnswer {
    #[serde(flatten)]
    pub state: LoopState,
    pub pause_s: u32,
}

/// Where a slice's work comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreKind {
    Base,
    /// The final bundle of an earlier slice.
    Bundle,
    /// The last periodic snapshot of an earlier slice.
    Snapshot,
}

/// The object a slice restores and the commit it must be at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Restore {
    pub kind: RestoreKind,
    /// The key in the harness bucket.
    pub key: String,
    /// The commit the restored repository must be at; absent for [`RestoreKind::Base`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

/// `runs/<run>/slices/<n>.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlicePlan {
    pub slice: u32,
    /// The slice's prompt deadline in seconds (`timeoutS` of the invocation).
    pub engine_s: u32,
    /// No slice follows this one.
    pub last: bool,
    pub restore: Restore,
    /// The copy the service read back from the storage of the session before and chose to start this session from, when it chose
    /// one. `restore` stays what the session would restore without it (the saved copy), so a reader that does not know this member starts
    /// from the saved copy. `start-session` takes this copy when the member is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<PlanRecovery>,
    /// The run's original base commit (`staged.baseSha`), when the stage reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    /// Engine sessions that earlier slices used (the slices before this one).
    pub sessions_before: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// Issue 470: the findings the repair slice names (`crate::repair`); empty and off the record for every other slice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_findings: Vec<harness_protocol::direct::SecretFinding>,
    /// Issue 470 review: the findings the scan reported past those `secret_findings` lists; zero and off the record for every other slice.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_findings_left_out: u32,
    /// Issue 1339: the slice is the report session (`crate::report_session`): its only work is the clean-checkout test report of the head
    /// it restores. `false` and off the record for every other slice, and in a record written before the member existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_only: bool,
    /// Review of issue 1339 (finding 2): the run's total leaves time for one more session after this slice's planned seconds
    /// ([`report_session_fits`]), so agentd owes a report its own time is too short for to a report session (`DirectSlice.reportSessionOk`).
    /// Set for an engine slice, for the repair slice and for a report session alike: a report session that has time for another one after it
    /// owes what it cannot end. `false` and off the record when no session fits, and in a record written before the member existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_session_ok: bool,
    pub planned_at_ms: u64,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// The read-back copy a plan names: its key in the harness bucket and the commit the restored repository must be at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRecovery {
    pub key: String,
    pub head: String,
    /// Issue 864: the S3 version of the object the read checked, when the bucket answered one for the worker's PUT. Absent in a plan an
    /// earlier release wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
}

/// How a slice ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndKind {
    /// Cline (or the harness) ended the run: delivered as it is.
    Done,
    /// The last slice reached its deadline: the run used its total time.
    Deadline,
    /// A slice that was not the last reached its deadline and said so.
    Handoff,
    /// No result: the heartbeat stopped, the state timed out, the start failed.
    Lost,
    /// The slice's agentd could not restore the earlier slice's work.
    RestoreFailed,
}

/// `runs/<run>/slices/<n>-end.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SliceEnd {
    pub slice: u32,
    pub kind: EndKind,
    #[serde(rename = "continue")]
    pub cont: bool,
    pub lost: u32,
    pub empty: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<EndReason>,
    /// The commit the slice ended on, when it reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub decided_at_ms: u64,
    /// Why a lost slice was lost (`no-heartbeat` or `no-result`), kept with the decision so that the event that announces it says
    /// the same however often it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_cause: Option<String>,
    /// The last heartbeat worker-api had recorded for a lost slice when the decision was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<String>,
    /// When the service took the worker's notice that the session is being ended, for a slice that ended with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// What was decided about the copy read back from this slice's storage. Absent when no read concerned the slice (it ended with
    /// a result, or it never ran on a machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoveryDecision>,
    /// The time of the user's cancel, when the loop ended for it ([`EndReason::Cancelled`]); kept with the decision, so the event
    /// that announces a lost slice says the same however often it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<String>,
    /// The loop ended after this lost slice because its storage was read back nearly full by the worker's disk rule: what the worker
    /// read. Kept with the decision, so the event that announces the slice says the same however often it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_full: Option<LostStorage>,
    /// Issue 1206: the start of this slice was refused for its machine (an explicit `instances` request the container check rules out,
    /// [`crate::compute::refused_start`]): no session ran, so none was lost and none is announced. The run ends here; `plan-delivery`
    /// says the start was refused. Absent for every other end and in a record written before the member existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused_start: bool,
    /// Review of issue 1402: the seconds the run waits before the next slice starts (0, and off the record, for none). Only a slice that
    /// goes on sets it: one that never ran or could not restore the work ([`next_pause_s`] of the pause the slice before it set).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pause_s: u32,
    /// Review of issue 1402: why a lost slice, or one that could not restore the work, ended the loop when the loop itself ended it:
    /// [`ham_core::lost_session::END_TIME`] (no time is left for another slice) or [`ham_core::lost_session::END_SESSION_CAP`] (the run
    /// reached [`MAX_SLICES`]). Absent for every other end; the event of the slice names it as `endReason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_end: Option<String>,
    /// Issue 1420: why the start of this slice did not run, for a slice that never ran and is followed by a pause: one short cause
    /// from the class of the start's error ([`start_failure`]), never the error's text. Absent for every other end; the event of the
    /// slice names it as `startFailure`, beside the pause as `pauseS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_failure: Option<String>,
    /// Issue 1339: why no report session follows a slice that owes the clean-checkout test report, for the words of the delivery
    /// (`crate::report_session::why_none`), or why this slice, a report session, was refused at its start. Absent when one
    /// follows, when the slice owes none and when the user's cancel is the cause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_report_session: Option<crate::report_session::NoReportSession>,
}

/// What `next-slice` decided about the copy read back from a lost slice's storage. The decision is made once, with the end record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryDecision {
    /// A read of the storage began (the service wrote an attempt record).
    pub tried: bool,
    /// The run goes on from the copy read back: the next slice starts from it, or the run delivers it when it ends here.
    pub used: bool,
    /// Why the copy read back is not used, as one word, when a word says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The key of the read-back object, when one is in the bucket. It stays there whether it is used or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The commit of the copy read back, when the worker stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_write_at: Option<String>,
    /// The files of which the saved copy holds more than the storage did, when there are any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regressed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regressed_path: Option<String>,
}

/// What `next-slice` finds when it decides: the read-back object and the run's newest saved copy as they are at that moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadNow {
    /// The key of the read-back object, when the bucket holds it.
    pub key: Option<String>,
    /// The commit the first bytes of that object name, when they name one.
    pub object_head: Option<String>,
    /// The commit of the run's newest saved copy now (the baseline, read again after the stopped machine had its last word).
    pub baseline_head: Option<String>,
}

/// The use rule. The copy read back is used only when nothing leaves a doubt: the worker stored it and the object is whole; it has a
/// parent (a tree without readable history is kept and never started from); two passes over the tree agreed; the comparison with the
/// saved copy was made; the tree differs from the saved copy's; the storage's marker names exactly the saved copy's commit, and its number
/// when both are known; no file of the saved copy holds more than the storage did; no file of the storage is the version below the saved
/// copy's; the saved copy has not moved since the read; and the object still names the commit. Anything else is doubt, and the run goes on
/// from the saved copy. Lineage is never judged by a time stamp. The result's own miss or skip keeps its reason word; a doubt for which no
/// word is settled has none.
pub fn use_recovery(result: &RecoveryResult, now: &ReadNow) -> RecoveryDecision {
    let copy = result.copy.as_ref();
    let mut d = RecoveryDecision {
        tried: result.attempt_id.is_some(),
        used: false,
        reason: None,
        key: now.key.clone(),
        head: copy.map(|c| c.head_sha.clone()),
        newest_write_at: copy.and_then(|c| c.newest_write_at.clone()),
        regressed: None,
        regressed_path: None,
    };
    let no = |mut d: RecoveryDecision, reason: Option<&str>| {
        d.reason = reason.map(str::to_string);
        d
    };
    if result.state != STATE_COPIED {
        let reason = result
            .reason
            .clone()
            .or_else(|| (result.state == STATE_ABANDONED).then(|| STATE_ABANDONED.to_string()));
        d.reason = reason;
        return d;
    }
    let (Some(copy), Some(baseline)) = (copy, result.baseline.as_ref()) else {
        return no(d, Some("not-whole"));
    };
    if now.key.is_none() {
        return no(d, Some("not-whole"));
    }
    // A saved copy that landed after the read wins, whatever the read found: the worker compared with the copy before it.
    if now.baseline_head.as_deref() != Some(baseline.head_sha.as_str()) {
        return no(d, Some("superseded"));
    }
    // No word is settled for a copy without a parent: it is kept, and no slice starts from it.
    if copy.parent_sha.is_none() {
        return no(d, None);
    }
    if !copy.stable {
        return no(d, Some("unstable"));
    }
    // No word is settled for a comparison that was not made: an unknown comparison is never read as "nothing is older".
    let Some(cmp) = result.comparison.as_ref().filter(|c| c.done()) else {
        return no(d, None);
    };
    if cmp.same_as_baseline {
        return no(d, Some("nothing-newer"));
    }
    let marker_ok = copy.marker.as_ref().is_some_and(|m| {
        m.head_sha == baseline.head_sha && baseline.count.is_none_or(|count| count == m.count)
    });
    if !marker_ok {
        return no(d, Some("storage-older"));
    }
    if cmp.regressed > 0 {
        d.regressed = Some(cmp.regressed);
        d.regressed_path = cmp.regressed_paths.first().cloned();
        return no(d, Some("older-file"));
    }
    // No word is settled for a file that is the version below the saved copy's: it is doubt, and the saved copy wins.
    if cmp.rewritten > 0 {
        return no(d, None);
    }
    if now.object_head.as_deref() != Some(copy.head_sha.as_str()) {
        return no(d, Some("not-whole"));
    }
    d.used = true;
    d
}

/// Whether the read of slice `n`'s storage proves that the slice restored the read-back copy its plan named and went to work on
/// it: the storage's marker, which the worker writes right after its restore check passed and before the engine starts, names this
/// slice and that commit.
fn restore_proven(result: &RecoveryResult, n: u32, planned: Option<&PlanRecovery>) -> bool {
    let marker = result.copy.as_ref().and_then(|c| c.marker.as_ref());
    match (marker, planned) {
        (Some(m), Some(p)) => m.session == n && m.head_sha == p.head,
        _ => false,
    }
}

/// The result of the read of slice `n`'s storage, once the stopped machine has had its last word. A copy the old machine was
/// uploading when it was stopped can still land for about a minute, and it can hold more of a file that was open than the storage does,
/// so nothing is decided before [`OLD_WORKER_TAIL_S`] after the service first knew that the session was ending: the worker's notice, else
/// the start of the service's own stop. The wait is the same whether the read looks usable or not. An attempt that left no result is
/// closed as abandoned first, so a result that arrives late is never used. No wait for a read that was skipped (the run switched it off,
/// its machine keeps no storage, the run is over) and for a slice that never ran on a machine.
async fn await_read<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    agent: Option<&AgentItem>,
    ended: Option<&SessionEnded>,
    stop_began_ms: u64,
) -> Res<Option<RecoveryResult>>
where
    S: Store,
    B: Blobs,
{
    let cfg = &deps.cfg;
    let mut result = recover::read_result(&deps.blobs, run_id, n).await?;
    if result.as_ref().is_some_and(|r| r.state == STATE_SKIPPED) {
        return Ok(result);
    }
    let attempt = recover::read_attempt(&deps.blobs, run_id, n).await?;
    if attempt.is_none() && result.is_none() {
        // No read was made (an execution of the machine from before the read, or a read that failed before its first record). The wait
        // still applies to a session that ran on a machine with storage of its own, in a run that reads storage back.
        let reads_back = agent.is_some_and(|a| {
            a.recover_after_stop != Some(false)
                && a.session_generation == Some(n)
                && a.compute.as_deref() != Some(crate::compute::Compute::Instances.word())
        });
        let invoked = deps
            .store
            .get_turn(run_id, DIRECT_AGENT_ID, n)
            .await?
            .is_some_and(|t| t.invoked_at.is_some());
        if !(reads_back && invoked) {
            return Ok(None);
        }
    }
    if let (Some(a), None) = (&attempt, &result) {
        result = Some(close_abandoned(deps, run_id, n, a).await?);
    }
    let known_ms = attempt
        .as_ref()
        .and_then(|a| a.end_known_at_ms)
        .or_else(|| {
            result
                .as_ref()
                .and_then(|r| r.stop.as_ref())
                .map(|s| s.started_at_ms)
        })
        .or_else(|| attempt.as_ref().map(|a| a.started_at_ms))
        .or_else(|| ended.and_then(|e| crate::run_ended::parse_rfc3339_ms(&e.at)))
        .unwrap_or(stop_began_ms);
    let wait = (known_ms + OLD_WORKER_TAIL_S * 1000).saturating_sub(cfg.now_ms());
    if wait > 0 {
        cfg.wait_ms(wait).await;
    }
    // The state `Recover` can end on its Catch while the function has not written its first record yet (an error of the invoke, a
    // slow start): the read then goes on beside this op. So when no record was found before the wait, the records are read once more
    // after it. A result that landed is the read's. An attempt without one is closed as abandoned, so a result that arrives later
    // is never used, and the decision then looks for the object and names a copy the read stored.
    if result.is_none() {
        result = recover::read_result(&deps.blobs, run_id, n).await?;
        if result.is_none()
            && let Some(a) = recover::read_attempt(&deps.blobs, run_id, n).await?
        {
            result = Some(close_abandoned(deps, run_id, n, &a).await?);
        }
    }
    Ok(result)
}

/// Closes the read of slice `n`'s storage that began with attempt `a` and left no result: the result `abandoned` is written
/// once, so whatever the read writes later is not used. Returns the result that stands, which is the read's own when it landed first.
async fn close_abandoned<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    a: &recover::RecoveryAttempt,
) -> Res<RecoveryResult>
where
    B: Blobs,
{
    let closed = RecoveryResult {
        schema_version: recover::SCHEMA_VERSION,
        run_id: run_id.to_string(),
        session: n,
        attempt_id: Some(a.attempt_id.clone()),
        state: STATE_ABANDONED.to_string(),
        reason: Some(STATE_ABANDONED.to_string()),
        cause: a.cause.clone(),
        end_known_at_ms: a.end_known_at_ms,
        stop: None,
        baseline: None,
        copy: None,
        comparison: None,
        invoke: None,
        worker: None,
        started_at_ms: a.started_at_ms,
        ended_at_ms: deps.cfg.now_ms(),
    };
    write_once(&deps.blobs, &s3::recovery_result_key(run_id, n), closed).await
}

/// The decision about the copy read back from slice `n`, against the object and the saved copy as they are now. A read of the
/// object that fails says nothing about it: the object is then neither named nor used, and the run goes on from the saved copy.
async fn decide_read<B: Blobs>(
    blobs: &B,
    run_id: &str,
    n: u32,
    result: &RecoveryResult,
    baseline_now: Option<&str>,
) -> RecoveryDecision {
    let key = s3::recovery_bundle_key(run_id, n);
    let exists = blobs.exists(&key).await.unwrap_or(false);
    let object_head = if exists {
        blobs
            .get_prefix(&key, ham_core::snapshot::HEADER_BYTES)
            .await
            .ok()
            .flatten()
            .and_then(|h| ham_core::snapshot::bundle_head(&h).ok())
    } else {
        None
    };
    use_recovery(
        result,
        &ReadNow {
            key: exists.then_some(key),
            object_head,
            baseline_head: baseline_now.map(str::to_string),
        },
    )
}

impl SliceEnd {
    /// The answer of `next-slice`: the loop state and the pause before the next slice.
    pub fn answer(&self) -> SliceAnswer {
        SliceAnswer {
            state: self.state(),
            pause_s: if self.cont { self.pause_s } else { 0 },
        }
    }

    /// The loop state the machine continues with.
    pub fn state(&self) -> LoopState {
        LoopState {
            slice: if self.cont {
                self.slice + 1
            } else {
                self.slice
            },
            lost: self.lost,
            empty: self.empty,
            cont: self.cont,
            end_reason: self.end_reason,
        }
    }
}

/// How long the next slice may run and whether it is the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub engine_s: u32,
    pub last: bool,
}

/// The seconds slice n+1 may run, given the run's total, the seconds already used and the longest a slice may be. `None`: not enough is left for
/// a slice worth starting. `cap_s` is the microVM's limit less the reserve (or a test's shorter limit); the least worth starting is
/// [`MIN_SLICE_ENGINE_S`], or `cap_s` when that is shorter. The reserve is counted as spent by the end of every slice, so a slice
/// after this one needs [`SLICE_RESERVE_S`] and the least engine time left once this one has ended.
pub fn plan_timing(max_run_s: u32, elapsed_s: u64, cap_s: u32) -> Option<Timing> {
    let reserve = u64::from(SLICE_RESERVE_S);
    let floor = u64::from(MIN_SLICE_ENGINE_S.min(cap_s));
    let remaining = u64::from(max_run_s).saturating_sub(elapsed_s);
    let engine = remaining.saturating_sub(reserve).min(u64::from(cap_s));
    if engine < floor || engine == 0 {
        return None;
    }
    let after = remaining.saturating_sub(engine).saturating_sub(reserve);
    Some(Timing {
        engine_s: u32::try_from(engine).ok()?,
        last: after < reserve + floor,
    })
}

/// Review of issue 1339 (finding 2): whether the run's total, `max_run_s`, leaves time for one more session after a slice that starts
/// `elapsed_s` into the run and runs `engine_s` seconds: the reserve of this slice and a whole later slice (its reserve and the least
/// engine time worth starting, under `cap_s`) are left, as [`plan_timing`] counts them. For the engine seconds `plan_timing` gives, it is
/// `!last`.
pub fn report_session_fits(max_run_s: u32, elapsed_s: u64, engine_s: u32, cap_s: u32) -> bool {
    let reserve = u64::from(SLICE_RESERVE_S);
    let floor = u64::from(MIN_SLICE_ENGINE_S.min(cap_s));
    let remaining = u64::from(max_run_s).saturating_sub(elapsed_s);
    let after = remaining
        .saturating_sub(u64::from(engine_s))
        .saturating_sub(reserve);
    floor > 0 && after >= reserve + floor
}

/// The longest a slice's prompt may run in this deployment: the microVM's lifetime less the reserve, at most the protocol maximum, and the
/// stage's shorter test limit when it sets one (`HAMH_SLICE_DEADLINE_S`).
pub fn slice_cap_s(max_lifetime_s: u64, test_limit_s: Option<u32>) -> u32 {
    let cap = crate::start_session::session_timeout_s(max_lifetime_s).min(MAX_DIRECT_TIMEOUT_S);
    match test_limit_s {
        Some(s) if s > 0 => cap.min(s),
        _ => cap,
    }
}

/// What the machine learned about how slice n ended.
pub fn classify(
    turn: Option<&TurnCompleteRequest>,
    outcome: Option<DirectOutcome>,
    slice: u32,
) -> EndKind {
    let Some(t) = turn else {
        return EndKind::Lost;
    };
    let outcome = outcome.or_else(|| outcome_of_turn(t));
    match outcome {
        Some(DirectOutcome::StoppedSetupFailed) if slice > 1 => EndKind::RestoreFailed,
        Some(DirectOutcome::StoppedTimeout) if t.handoff == Some(true) => EndKind::Handoff,
        Some(DirectOutcome::StoppedTimeout) => EndKind::Deadline,
        _ if t.handoff == Some(true) => EndKind::Handoff,
        _ => EndKind::Done,
    }
}

/// The direct outcome in the telemetry word of a turn-complete (`finishReason`), when summary.json is not there to say.
fn outcome_of_turn(t: &TurnCompleteRequest) -> Option<DirectOutcome> {
    DirectOutcome::ALL
        .into_iter()
        .find(|o| o.as_str() == t.finish_reason)
}

/// What the loop decides after slice n, before the timing and the restore are known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Start another slice.
    Next { lost: u32, empty: u32 },
    /// Deliver and end the run for this reason (`None`: Cline's own end).
    Deliver {
        lost: u32,
        empty: u32,
        reason: Option<EndReason>,
    },
}

/// The pure rule of the loop. `progress` is whether the slice left the work different from the one it restored (a head that differs).
pub fn decide(prev: &LoopState, kind: EndKind, progress: bool, time_left: bool) -> Verdict {
    let (mut lost, mut empty) = (prev.lost, prev.empty);
    match kind {
        EndKind::Done => Verdict::Deliver {
            lost: 0,
            empty: 0,
            reason: None,
        },
        EndKind::Deadline => Verdict::Deliver {
            lost: 0,
            empty: 0,
            reason: Some(EndReason::TotalTime),
        },
        EndKind::Handoff => {
            lost = 0;
            empty = if progress { 0 } else { empty + 1 };
            if empty >= MAX_EMPTY_SLICES {
                Verdict::Deliver {
                    lost,
                    empty,
                    reason: Some(EndReason::NoProgress),
                }
            } else if !time_left {
                Verdict::Deliver {
                    lost,
                    empty,
                    reason: Some(EndReason::TotalTime),
                }
            } else {
                Verdict::Next { lost, empty }
            }
        }
        EndKind::Lost | EndKind::RestoreFailed => {
            // Issue 1402: no count of lost sessions ends a run. A lost session, or one whose restore failed, is always followed by a
            // new session while the run has time left; `lost` still counts them in a row for the event's `lostInARow`.
            lost += 1;
            let reason = if kind == EndKind::RestoreFailed {
                EndReason::RestoreFailed
            } else {
                EndReason::SessionLost
            };
            if !time_left {
                Verdict::Deliver {
                    lost,
                    empty,
                    reason: Some(reason),
                }
            } else {
                Verdict::Next { lost, empty }
            }
        }
    }
}

fn invalid(what: &str, e: impl std::fmt::Display) -> RunSessionError {
    RunSessionError::Invalid(format!("{what}: {e}"))
}

/// The record at `key`, when it exists and reads as `T`.
pub(crate) async fn read_record<B: Blobs, T: for<'de> Deserialize<'de>>(
    blobs: &B,
    key: &str,
) -> Res<Option<T>> {
    match blobs.get(key).await? {
        Some(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| invalid(key, e)),
        None => Ok(None),
    }
}

/// Writes `record` at `key` once and returns the record that stands: this one, or the one an earlier attempt wrote.
pub(crate) async fn write_once<B: Blobs, T: Serialize + for<'de> Deserialize<'de>>(
    blobs: &B,
    key: &str,
    record: T,
) -> Res<T> {
    let body = serde_json::to_vec_pretty(&record).map_err(|e| invalid(key, e))?;
    if blobs.put_if_absent(key, &body).await? {
        return Ok(record);
    }
    read_record(blobs, key).await?.ok_or_else(|| {
        RunSessionError::Unavailable(format!("{key} was written and is not readable"))
    })
}

pub async fn read_plan<B: Blobs>(blobs: &B, run_id: &str, n: u32) -> Res<Option<SlicePlan>> {
    read_record(blobs, &s3::slice_record_key(run_id, n)).await
}

pub(crate) async fn read_end<B: Blobs>(blobs: &B, run_id: &str, n: u32) -> Res<Option<SliceEnd>> {
    read_record(blobs, &end_key(run_id, n)).await
}

fn end_key(run_id: &str, n: u32) -> String {
    format!("runs/{run_id}/slices/{n}-end.json")
}

/// The run's total seconds: the request's, when it names a usable one.
pub fn total_s(requested: Option<u32>) -> u32 {
    requested
        .filter(|s| max_run_s_ok(*s))
        .unwrap_or(DEFAULT_MAX_RUN_S)
}

/// A retry reads the plan back.
pub async fn plan_first<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    max_run_s: Option<u32>,
    staged: &Value,
) -> Res<SlicePlan>
where
    B: Blobs,
{
    let cap = slice_cap_s(deps.cfg.max_lifetime_s, deps.cfg.slice_deadline_s);
    let total = total_s(max_run_s);
    let timing = plan_timing(total, 0, cap).unwrap_or(Timing {
        engine_s: cap,
        last: true,
    });
    let plan = SlicePlan {
        slice: 1,
        engine_s: timing.engine_s,
        last: timing.last,
        restore: Restore {
            kind: RestoreKind::Base,
            key: s3::repo_bundle_key(run_id),
            head: None,
        },
        recovery: None,
        base_sha: staged
            .get("baseSha")
            .and_then(Value::as_str)
            .filter(|s| sha_ok(s))
            .map(str::to_string),
        sessions_before: 0,
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        // Review of issue 1339 (finding 2): with a slice after it, a report session fits after it too.
        // Never without a base commit (an empty repository): no session can follow the first one then.
        report_session_ok: staged
            .get("baseSha")
            .and_then(Value::as_str)
            .is_some_and(sha_ok)
            && report_session_fits(total, 0, timing.engine_s, cap),
        planned_at_ms: deps.cfg.now_ms(),
    };
    write_once(&deps.blobs, &s3::slice_record_key(run_id, 1), plan).await
}

/// Issue 1378: the message a slice's summary leaves as the next slice's brief: the last message, but the work turn's message
/// (`messageBeforeReview`) when the slice ended in a review round that failed. After such a round the last message is the round's partial
/// text or nothing, while the work turn's report says what the slice did.
pub fn brief_message(s: &harness_protocol::direct::DirectSummary) -> Option<&str> {
    let failed_round = s
        .review
        .as_ref()
        .is_some_and(|r| r.result.as_deref() == Some(harness_protocol::direct::REVIEW_FAILED));
    match (failed_round, s.message_before_review.as_deref()) {
        (true, Some(before)) if !before.trim().is_empty() => Some(before),
        _ => s.cline_message.as_deref(),
    }
}

/// The brief a slice hands the next: the tail of Cline's last message that fits [`MAX_SLICE_BRIEF_BYTES`], cut at a character; `None` for a blank message.
pub fn brief_of(message: &str) -> Option<String> {
    let text = message.trim();
    if text.is_empty() {
        return None;
    }
    let mut start = text.len().saturating_sub(MAX_SLICE_BRIEF_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    Some(text[start..].trim_start().to_string())
}

/// The last snapshot a slice saved: the commit its bundle names; the record's commit only for a bundle whose header cannot be read.
pub(crate) async fn snapshot_of<B: Blobs>(blobs: &B, run_id: &str, n: u32) -> Res<Option<Restore>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Json {
        head_sha: String,
    }
    let record = match blobs.get(&s3::snapshot_json_key_t(run_id, n)).await? {
        Some(bytes) => serde_json::from_slice::<Json>(&bytes)
            .ok()
            .map(|snap| snap.head_sha)
            .filter(|head| sha_ok(head)),
        None => None,
    };
    // The commit the bundle itself names. A session stopped between its two uploads leaves the record of the copy before, and a
    // repository restored from the bundle is never at that commit.
    let head = match crate::plan_delivery::bundle_says(blobs, run_id, n).await? {
        crate::plan_delivery::BundleSays::Nothing => None,
        crate::plan_delivery::BundleSays::Commit(head) => Some(head),
        crate::plan_delivery::BundleSays::Unread => record,
    };
    Ok(head.map(|head| Restore {
        kind: RestoreKind::Snapshot,
        key: s3::snapshot_bundle_key_t(run_id, n),
        head: Some(head),
    }))
}

/// The final bundle slice n reported, when it is the slice's own key and exists.
async fn bundle_of<B: Blobs>(
    blobs: &B,
    bucket: &str,
    run_id: &str,
    n: u32,
    turn: &TurnCompleteRequest,
) -> Res<Option<Restore>> {
    let key = s3::bundle_key_t(run_id, n);
    let (Some(uri), Some(sha)) = (turn.bundle_uri.as_deref(), turn.last_commit_sha.as_deref())
    else {
        return Ok(None);
    };
    if uri == s3::uri(bucket, &key) && sha_ok(sha) && blobs.exists(&key).await? {
        Ok(Some(Restore {
            kind: RestoreKind::Bundle,
            key,
            head: Some(sha.to_string()),
        }))
    } else {
        Ok(None)
    }
}

/// The best head slice n left, whatever way it ended: its final bundle, else its last snapshot. `None`: nothing of its own.
pub async fn best_head<B: Blobs>(
    blobs: &B,
    bucket: &str,
    run_id: &str,
    n: u32,
    turn: Option<&TurnCompleteRequest>,
) -> Res<Option<Restore>> {
    if let Some(t) = turn
        && let Some(r) = bundle_of(blobs, bucket, run_id, n, t).await?
    {
        return Ok(Some(r));
    }
    snapshot_of(blobs, run_id, n).await
}

/// The summary slice n wrote, when it is this run's and well formed.
pub(crate) async fn summary_of<B: Blobs>(
    blobs: &B,
    run_id: &str,
    n: u32,
) -> Res<Option<DirectSummary>> {
    let Some(bytes) = blobs.get(&s3::summary_key_t(run_id, n)).await? else {
        return Ok(None);
    };
    Ok(serde_json::from_slice::<DirectSummary>(&bytes)
        .ok()
        .filter(|s| s.validate().is_ok() && s.run_id == run_id))
}

/// Review of issue 1247 part B (finding 2): the words of the refusal when the start of repair slice `n` was refused because the run's image does
/// not read the findings, or (issue 1339) the start of the report session because it does not read `reportOnly`
/// ([`crate::start_session::older_worker_refusal`]); `None` for every other failure. Pure but for the read of the slice's
/// Turn item, a stored record, so a repeated `next-slice` or `plan-delivery` decides the same.
pub(crate) async fn older_worker_refused<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    f: &crate::ops::StatesFailure,
    plan: Option<&SlicePlan>,
) -> Res<Option<String>>
where
    S: Store,
    B: Blobs,
{
    let message = crate::ops::failure_reason(f);
    if f.error.as_deref() != Some("RunSessionInvalid")
        || plan.is_none_or(|p| p.secret_findings.is_empty() && !p.report_only)
    {
        return Ok(None);
    }
    let invoked = deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, n)
        .await?
        .is_some_and(|t| t.invoked_at.is_some());
    Ok(
        crate::start_session::older_worker_refusal(f.error.as_deref(), &message, plan, invoked)
            .then_some(message),
    )
}

/// Issue 1404: the words of the refusal when the start of slice `n` was refused by the invocation check
/// ([`crate::start_session::invocation_refusal`]); `None` for every other failure. It reads the slice's Turn item, a stored record, so a
/// repeated `next-slice` or `plan-delivery` decides the same.
pub(crate) async fn invocation_refused<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    f: &crate::ops::StatesFailure,
) -> Res<Option<String>>
where
    S: Store,
{
    let message = crate::ops::failure_reason(f);
    let invoked = deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, n)
        .await?
        .is_some_and(|t| t.invoked_at.is_some());
    Ok(
        crate::start_session::invocation_refusal(f.error.as_deref(), &message, n, invoked)
            .then_some(message),
    )
}

/// Issue 1402: the words of the refusal when the start of slice `n` was refused before any
/// invoke: the failure is `RunSessionInvalid` (an input that can never work: a refusal of `start-session` itself, or a runtime that
/// answered 4xx) and no record says that the slice's session was invoked (its Turn item, if any, has no `invokedAt`). The same start
/// would be refused the same way, so it is a refused start like the compute refusal of issue 1206 and the run ends at once. One start is
/// not the same the next time: a slice planned to start from files read back, whose next slice starts from the saved copy, so it
/// keeps the path that costs one start (`None` here). Pure but for the read of the Turn item, a stored record, so a repeated
/// `next-slice` or `plan-delivery` decides the same.
pub(crate) async fn never_invoked_refusal<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    f: &crate::ops::StatesFailure,
    plan: Option<&SlicePlan>,
) -> Res<Option<String>>
where
    S: Store,
{
    if f.error.as_deref() != Some("RunSessionInvalid") || plan.is_some_and(|p| p.recovery.is_some())
    {
        return Ok(None);
    }
    let invoked = deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, n)
        .await?
        .is_some_and(|t| t.invoked_at.is_some());
    Ok((!invoked).then(|| crate::ops::failure_reason(f)))
}

/// Stops the machine of the slice that ended, but not one that still makes the report of the work it stored (issue 1527): `add-report` ends it.
async fn stop_unless_it_reports<S, T, M, R: Sessions, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    agent: &harness_protocol::store::AgentItem,
    kind: EndKind,
    turn: Option<&TurnCompleteRequest>,
) -> Res<()> {
    if kind == EndKind::Done && turn.is_some_and(|t| t.report_follows) {
        return Ok(());
    }
    stop_agent_machine(deps, agent).await
}

/// The op `next-slice`: how did slice n end, and does the run go on?
pub async fn next_slice<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    staged: &Value,
    session: &SessionState,
    prev: &LoopState,
) -> Res<SliceAnswer>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let n = prev.slice.max(1);
    // 1. a decision is made once; its word to the run's events is written again, the same
    if let Some(end) = read_end(&deps.blobs, run_id, n).await? {
        let closed = close_when_over(deps, run_id, &end).await;
        note_recovered(deps, run_id, &end).await;
        tell_lost(deps, run_id, &end).await;
        tell_ended(deps, run_id, &end).await;
        closed?;
        return Ok(end.answer());
    }
    let now = deps.cfg.now_ms();
    let run = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))?;
    let plan = read_plan(&deps.blobs, run_id, n).await?;
    let turn: Option<TurnCompleteRequest> = session
        .turn
        .as_ref()
        .filter(|v| v.as_object().is_some_and(|o| !o.is_empty()))
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let summary = if turn.is_some() {
        summary_of(&deps.blobs, run_id, n).await?
    } else {
        None
    };
    let kind = classify(turn.as_ref(), summary.as_ref().map(|s| s.outcome), n);

    // 2. the slice's machine is stopped before anything is decided from what it left: nothing of this slice writes after the decision
    let mut last_heartbeat_at = None;
    let agent = deps.store.get_agent(run_id, DIRECT_AGENT_ID).await?;
    // Issue 1206: a start refused for its machine before anything of the session was written. No session ran: none is charged as lost,
    // none is announced and none is started again, since the same request on the same repository is refused the same way. A recorded
    // cancel or a run someone else ended keeps the path below, whose reason is theirs.
    if kind == EndKind::Lost
        && run.status == GoalStatus::Active
        && run.cancel_requested_at.is_none()
    {
        let failure = session.failure.as_ref();
        // Issue 1339: why the start of a report session was refused, for the words of the delivery.
        let mut no_report_session = None;
        let refused = match failure {
            Some(f) => {
                let (request, _) = read_request(&deps.store, &deps.blobs, run_id).await?;
                let by_the_image = older_worker_refused(deps, run_id, n, f, plan.as_ref()).await?;
                if plan.as_ref().is_some_and(|p| p.report_only) {
                    use crate::report_session::NoReportSession::{Image, Start};
                    no_report_session = Some(if by_the_image.is_some() { Image } else { Start });
                }
                crate::compute::refused_start(
                    f.error.as_deref(),
                    &crate::ops::failure_reason(f),
                    agent.is_some(),
                    request.compute.as_ref(),
                    deps.cfg.compute.policy,
                    staged,
                )
                .or(by_the_image)
                .or(invocation_refused(deps, run_id, n, f).await?)
                .or(never_invoked_refusal(deps, run_id, n, f, plan.as_ref()).await?)
            }
            None => None,
        };
        if refused.is_some() {
            let end = SliceEnd {
                slice: n,
                kind,
                cont: false,
                lost: prev.lost,
                empty: prev.empty,
                end_reason: None,
                head: None,
                decided_at_ms: now,
                lost_cause: None,
                last_heartbeat_at: None,
                ended_at: None,
                recovery: None,
                cancel_requested_at: None,
                storage_full: None,
                refused_start: true,
                pause_s: 0,
                loop_end: None,
                start_failure: None,
                no_report_session,
            };
            let end = write_once(&deps.blobs, &end_key(run_id, n), end).await?;
            close_when_over(deps, run_id, &end).await?;
            return Ok(end.answer());
        }
    }
    if let Some(agent) = &agent {
        // The last heartbeat of this slice's session, while the Agent item still names it.
        if kind == EndKind::Lost && agent.session_generation.is_none_or(|g| g == n) {
            last_heartbeat_at = agent.heartbeat_at.clone().filter(|t| is_utc_timestamp(t));
        }
        stop_unless_it_reports(deps, agent, kind, turn.as_ref()).await?;
    }
    // Why a lost slice was lost: its worker gave notice that the session is being ended, its heartbeat stopped, or it ended
    // without a result for another reason. A notice is no proof that the machine stopped, which is why the cause is not called a stop.
    let ended = session.ended().filter(|_| kind == EndKind::Lost);
    let mut lost_cause = if kind == EndKind::Lost {
        let cause = if ended.is_some() {
            CAUSE_END_REQUESTED
        } else {
            let age = crate::plan_delivery::session_age_s(deps, run_id, n, now).await?;
            if crate::plan_delivery::heartbeat_stopped(session, age) {
                CAUSE_NO_HEARTBEAT
            } else {
                CAUSE_NO_RESULT
            }
        };
        Some(cause.to_string())
    } else {
        None
    };
    let ended_at = ended
        .as_ref()
        .map(|e| e.at.clone())
        .filter(|t| is_utc_timestamp(t));
    // What came of the read of this slice's storage, after the stopped machine had its last word. The clock is read again: the
    // decision, the time the run has used and the plan of the next slice are of the moment after the wait.
    let read = if kind == EndKind::Lost {
        await_read(deps, run_id, n, agent.as_ref(), ended.as_ref(), now).await?
    } else {
        None
    };
    let now = deps.cfg.now_ms();

    // 3. what the slice left, and whether it moved the work
    let own = best_head(
        &deps.blobs,
        deps.cfg.bucket.as_str(),
        run_id,
        n,
        turn.as_ref(),
    )
    .await?;
    let restored = plan.as_ref().map(|p| p.restore.clone());
    // The read-back copy this slice was planned to start from, when its plan names one.
    let planned_recovery = plan.as_ref().and_then(|p| p.recovery.clone());
    // The head the slice started on: the read-back copy its plan names, else the commit it restored, or the staged base for a slice that
    // restored the base itself.
    let started_on = planned_recovery
        .as_ref()
        .map(|r| r.head.clone())
        .or_else(|| {
            plan.as_ref()
                .and_then(|p| p.restore.head.clone().or_else(|| p.base_sha.clone()))
        });
    let progress = own.as_ref().is_some_and(|o| o.head != started_on);
    // The decision about the copy read back, against the newest saved copy as it is now: the copy this slice saved (read after
    // the wait, so a copy that landed late is seen), else what the slice started from.
    let baseline_now = own
        .as_ref()
        .and_then(|o| o.head.clone())
        .or_else(|| started_on.clone());
    let decision = match &read {
        Some(result) => {
            Some(decide_read(&deps.blobs, run_id, n, result, baseline_now.as_deref()).await)
        }
        None => None,
    };
    // A slice that was planned to start from a read-back copy and provably never worked on it: its worker said it could not
    // restore the copy, its start was refused before any machine was called, or it was lost with no copy of its own and the read of its
    // storage found no marker that names the slice and the restored commit. Such a slice is not charged as a lost session, and the next
    // one starts from the saved copy: a read-back copy that cannot be started from costs one start and never the run.
    //
    // Only a storage that was read is proof. A read that missed, was abandoned or skipped, or that never began, says nothing about
    // what the slice did: whether it worked is then not known, and not known is never read as "never worked". That slice is a lost
    // session like any other, and the run goes on from the read-back copy the slice started from, which is the newest copy the service
    // found whole; an older saved copy never replaces it without proof.
    let proven = read
        .as_ref()
        .is_some_and(|r| restore_proven(r, n, planned_recovery.as_ref()));
    let storage_read = read.as_ref().is_some_and(|r| r.state == STATE_COPIED);
    let left_nothing = own.is_none();
    // Whether a record says that the machine of this slice was called. It is asked only for a lost slice that was planned to start
    // from a read-back copy and left nothing of its own; the rule below reads it once the Run item has been read again.
    let invoked = match (&planned_recovery, kind) {
        (Some(_), EndKind::Lost) if left_nothing => deps
            .store
            .get_turn(run_id, DIRECT_AGENT_ID, n)
            .await?
            .is_some_and(|t| t.invoked_at.is_some()),
        _ => true,
    };
    let (request, _) = read_request(&deps.store, &deps.blobs, run_id).await?;
    let total = total_s(request.max_run_s);
    // Counting from this op's own clock made every pause free, so such a run waited 900 s at a time until `MAX_SLICES`.
    let started_ms = match deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, 1)
        .await?
        .and_then(|t| t.started_at_ms)
    {
        Some(ms) => ms,
        None => read_plan(&deps.blobs, run_id, 1)
            .await?
            .map(|p| p.planned_at_ms)
            .or_else(|| crate::run_ended::parse_rfc3339_ms(&run.created_at))
            .unwrap_or(now),
    };
    let elapsed_s = now.saturating_sub(started_ms) / 1000;
    // Issue 1402: a slice that never ran (no record says its session was invoked) or could not restore
    // the work is followed by a new session only after a pause, which grows with each such slice in a row ([`next_pause_s`] of the pause
    // the slice before set); a slice whose session was invoked and that restored the work sets none. The pause is spent before the next
    // slice starts, so it counts against the run's time: the next slice is planned as if it had passed.
    let ran = kind != EndKind::RestoreFailed
        && (kind != EndKind::Lost
            || deps
                .store
                .get_turn(run_id, DIRECT_AGENT_ID, n)
                .await?
                .is_some_and(|t| t.invoked_at.is_some()));
    let pause_s = if ran {
        0
    } else {
        let before = match n.checked_sub(1).filter(|k| *k >= 1) {
            Some(k) => read_end(&deps.blobs, run_id, k)
                .await?
                .map_or(0, |e| e.pause_s),
            None => 0,
        };
        next_pause_s(before)
    };
    let cap = slice_cap_s(deps.cfg.max_lifetime_s, deps.cfg.slice_deadline_s);
    let timing = if n < MAX_SLICES && run.status == GoalStatus::Active {
        plan_timing(total, elapsed_s + u64::from(pause_s), cap)
    } else {
        None
    };
    // Review of issue 1402, finding 2: the word for an end the loop makes itself after a lost slice: the run's most slices, or its time.
    let loop_end_word = if n >= MAX_SLICES {
        ham_core::lost_session::END_SESSION_CAP
    } else {
        ham_core::lost_session::END_TIME
    };

    // 4. the decision. The Run item is read again here, after everything above that can take time (the stop of the machine, the
    // reads of the bucket), so a cancel or a discard that landed since the top of the op is seen before the decision is stored.
    let fresh = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))?;
    // With: a slice that was never invoked while the user's keep-the-work cancel is recorded did not fail on the copy. Its
    // start was refused for the cancel, or failed before the cancel landed, so the copy was never tried. The run ends here for the
    // cancel and delivers that copy, the newest one the service found whole: `plan-delivery` skips the read-back copy of a plan only
    // for a slice whose cause says that it could not start from it.
    let cancel_recorded = fresh.status == GoalStatus::Active && fresh.cancel_requested_at.is_some();
    let never_worked = match (&planned_recovery, kind) {
        (Some(_), EndKind::RestoreFailed) => true,
        (Some(_), EndKind::Lost) if left_nothing => {
            (!invoked && !cancel_recorded) || (storage_read && !proven)
        }
        _ => false,
    };
    if never_worked {
        lost_cause = Some(CAUSE_RESTORE_FAILED.to_string());
    }
    let mut verdict = decide(prev, kind, progress, timing.is_some());
    if never_worked {
        // The count of lost sessions in a row counts sessions that worked. With time left the run goes on; without, it ends as it would.
        verdict = match verdict {
            Verdict::Deliver { empty, reason, .. } if timing.is_none() => Verdict::Deliver {
                lost: prev.lost,
                empty,
                reason,
            },
            Verdict::Next { empty, .. } | Verdict::Deliver { empty, .. } => Verdict::Next {
                lost: prev.lost,
                empty,
            },
        };
    }
    // A lost slice whose storage the worker read back nearly full by its own disk rule. Each session has a storage of its own, and the next
    // one would clone the same repository and restore the same files into a storage of the same size: no further session starts, and
    // the run ends as a lost session with no time left does. A reading with room, a walk that gave no number and the answer of an earlier worker
    // leave the loop as it was. A slice that never worked on the files read back costs one start whatever its storage holds (the rule
    // above, and the guide's): the session after it starts from the saved copy.
    let nearly_full = read
        .as_ref()
        .and_then(|r| r.worker.as_ref())
        .and_then(|w| w.storage)
        .filter(|s| s.nearly_full);
    let mut storage_full = None;
    if kind == EndKind::Lost
        && !never_worked
        && let Some(reading) = nearly_full
        && let Verdict::Next { lost, empty } = verdict
    {
        storage_full = Some(LostStorage {
            used_mib: reading.used_mib,
            stop_mark_mib: reading.stop_mark_mib,
            partial: reading.partial,
        });
        verdict = Verdict::Deliver {
            lost,
            empty,
            reason: Some(EndReason::SessionLost),
        };
    }
    let mut cancelled_at = None;
    if fresh.status != GoalStatus::Active {
        verdict = Verdict::Deliver {
            lost: prev.lost,
            empty: prev.empty,
            reason: Some(EndReason::RunEnded),
        };
    } else if let Some(at) = fresh.cancel_requested_at.clone() {
        // The user's keep-the-work cancel is recorded: no further session. A verdict to go on, and an end the loop counts itself (the
        // lost session or a failed restore with no time left, no progress, no time left), delivers what exists for the cancel. An end the engine made
        // and the run's total time keep their own reason.
        let cancelled = |lost, empty| Verdict::Deliver {
            lost,
            empty,
            reason: Some(EndReason::Cancelled),
        };
        verdict = match (verdict, kind) {
            (Verdict::Next { lost, empty }, _) => cancelled(lost, empty),
            (
                Verdict::Deliver { lost, empty, .. },
                EndKind::Lost | EndKind::RestoreFailed | EndKind::Handoff,
            ) => cancelled(lost, empty),
            (other, _) => other,
        };
        if matches!(
            verdict,
            Verdict::Deliver {
                reason: Some(EndReason::Cancelled),
                ..
            }
        ) {
            cancelled_at = Some(at);
        }
    }
    let head = turn.as_ref().and_then(|t| t.last_commit_sha.clone());
    // Issue 1339: the engine ended the run and its session owed the clean-checkout test report (its own time was too short for it). The
    // run waits for the report: one more session of the run makes it, when the run allows one (`crate::report_session`). The report session
    // is followed by no engine session: another report session when it could not end the report, else the delivery of the engine session's work.
    let mut no_report_session = None;
    if kind == EndKind::Done
        && matches!(verdict, Verdict::Deliver { reason: None, .. })
        && crate::report_session::owed(turn.as_ref())
    {
        let base_sha = plan.as_ref().and_then(|p| p.base_sha.clone()).or_else(|| {
            staged
                .get("baseSha")
                .and_then(Value::as_str)
                .filter(|s| sha_ok(s))
                .map(str::to_string)
        });
        let image = deps.store.image_protocol_of_run(run_id).await?;
        let ask = crate::report_session::Ask {
            run_id,
            n,
            run: &fresh,
            plan: plan.as_ref(),
            turn: turn.as_ref(),
            turn_value: session.turn.as_ref(),
            own: own.as_ref(),
            base_sha,
            timing,
            image: image.as_deref(),
            now_ms: now,
        };
        // A report session that owes the rest of its report is followed by another one while that gets the report further.
        let follows = if plan.as_ref().is_some_and(|p| p.report_only) {
            crate::report_session::go_on(&deps.store, &deps.blobs, &ask).await?
        } else {
            crate::report_session::plan(&deps.blobs, &ask)
                .await?
                .is_some()
        };
        if follows {
            verdict = Verdict::Next { lost: 0, empty: 0 };
        } else {
            no_report_session = crate::report_session::why_none(&ask);
        }
    }
    let end = match verdict {
        Verdict::Deliver {
            lost,
            empty,
            reason,
        } => SliceEnd {
            slice: n,
            kind,
            cont: false,
            lost,
            empty,
            end_reason: reason,
            head,
            decided_at_ms: now,
            lost_cause,
            last_heartbeat_at,
            ended_at,
            recovery: decision,
            cancel_requested_at: cancelled_at,
            // Only an end for this reason says it: a discard or the user's cancel decided first keeps its own words.
            storage_full: storage_full.filter(|_| reason == Some(EndReason::SessionLost)),
            refused_start: false,
            pause_s: 0,
            // Only the loop's own end after a lost slice or a failed restore says why: no slice could be planned (its time, or the most
            // slices). A storage read back nearly full ends a run that had time left, and keeps its own words.
            loop_end: (matches!(
                reason,
                Some(EndReason::SessionLost | EndReason::RestoreFailed)
            ) && timing.is_none()
                && storage_full.is_none())
            .then(|| loop_end_word.to_string()),
            start_failure: None,
            no_report_session,
        },
        Verdict::Next { lost, empty } => {
            // The commit every later slice is told as the run's base: the original base.
            // A run whose stage reported none (an empty repository) cannot
            // name the commit a new session must be at, so it delivers what it has instead of starting a session that could not be checked.
            let base_sha = plan.as_ref().and_then(|p| p.base_sha.clone()).or_else(|| {
                staged
                    .get("baseSha")
                    .and_then(Value::as_str)
                    .filter(|s| sha_ok(s))
                    .map(str::to_string)
            });
            // The read-back copy the next slice starts from. It is the one read from this slice's storage when the decision uses
            // it. Else it is the one this slice itself started from, when the slice was lost and left no copy of its own, unless the
            // slice provably never worked on it: the work is still only in that copy, whether the slice is known to have restored it
            // or its start is not known. A slice that never worked on its read-back copy hands none on. `restore` below stays what
            // the rule gave before the read existed, so a reader that does not know the member starts from the saved copy.
            // Issue 1339: a report session changes nothing, so the session that replaces a lost one starts from the same final bundle, which
            // names the session whose report it goes on with; no copy of the lost one takes its place.
            let lost_report = kind != EndKind::Done && plan.as_ref().is_some_and(|p| p.report_only);
            let next_recovery = match (&decision, &planned_recovery) {
                _ if lost_report => None,
                (Some(d), _) if d.used => {
                    // Issue 864: the version the bucket answered for the worker's PUT of the copy the decision names.
                    let version_id = read
                        .as_ref()
                        .and_then(|r| r.copy.as_ref())
                        .filter(|c| d.key.as_deref() == Some(c.key.as_str()))
                        .and_then(|c| c.version_id.clone());
                    d.key
                        .clone()
                        .zip(d.head.clone())
                        .map(|(key, head)| PlanRecovery {
                            key,
                            head,
                            version_id,
                        })
                }
                (_, Some(carried)) if kind == EndKind::Lost && left_nothing && !never_worked => {
                    Some(carried.clone())
                }
                _ => None,
            };
            // The next slice starts from the best head there is: what this slice left, else what it restored (a replay), else the base.
            let restore = match (own, restored) {
                (_, Some(r)) if lost_report => r,
                (Some(o), _) => o,
                (None, Some(r)) => r,
                (None, None) => Restore {
                    kind: RestoreKind::Base,
                    key: s3::repo_bundle_key(run_id),
                    head: None,
                },
            };
            // The base bundle is at the base commit: that is the head a replay from it must find.
            let restore = if restore.kind == RestoreKind::Base {
                Restore {
                    head: base_sha.clone(),
                    ..restore
                }
            } else {
                restore
            };
            if base_sha.is_none() || restore.head.is_none() {
                SliceEnd {
                    cancel_requested_at: None,
                    slice: n,
                    kind,
                    cont: false,
                    lost,
                    empty,
                    end_reason: Some(if kind == EndKind::RestoreFailed {
                        EndReason::RestoreFailed
                    } else {
                        EndReason::SessionLost
                    }),
                    head,
                    decided_at_ms: now,
                    lost_cause,
                    last_heartbeat_at,
                    ended_at,
                    recovery: decision,
                    storage_full: None,
                    refused_start: false,
                    pause_s: 0,
                    loop_end: None,
                    start_failure: None,
                    no_report_session: None,
                }
            } else {
                let timing = timing.ok_or_else(|| {
                    RunSessionError::Invalid("a next slice was decided with no time to plan".into())
                })?;
                // Issue 470 review, finding 6: the session that replaces a lost repair session is the same attempt. It is told the
                // same findings and the count past them, and it is the last session, as the attempt was; nor does it get more engine
                // time than the attempt was planned with.
                let (secret_findings, secret_findings_left_out, repair_last, engine_s) = match &plan
                {
                    Some(p) if !p.secret_findings.is_empty() => (
                        p.secret_findings.clone(),
                        p.secret_findings_left_out,
                        p.last,
                        timing.engine_s.min(p.engine_s),
                    ),
                    _ => (Vec::new(), 0, false, timing.engine_s),
                };
                // Issue 1339: the session that replaces a lost report session is the same report session: it makes only the report, it
                // is followed by no engine session, and it gets no more time than the report session was planned with.
                let report_only = plan.as_ref().is_some_and(|p| p.report_only);
                let (repair_last, engine_s) = match &plan {
                    Some(p) if report_only => (true, engine_s.min(p.engine_s)),
                    _ => (repair_last, engine_s),
                };
                let next = SlicePlan {
                    slice: n + 1,
                    engine_s,
                    last: timing.last || repair_last,
                    restore,
                    recovery: next_recovery,
                    base_sha,
                    sessions_before: n,
                    brief: summary.as_ref().and_then(brief_message).and_then(brief_of),
                    secret_findings,
                    secret_findings_left_out,
                    report_only,
                    // Review of issue 1339 (finding 2): the run has time for a report session after this one, which a report session that
                    // cannot end its report needs too.
                    report_session_ok: n + 1 < MAX_SLICES
                        && report_session_fits(total, elapsed_s, engine_s, cap),
                    planned_at_ms: now,
                };
                write_once(&deps.blobs, &s3::slice_record_key(run_id, n + 1), next).await?;
                SliceEnd {
                    cancel_requested_at: None,
                    slice: n,
                    kind,
                    cont: true,
                    lost,
                    empty,
                    end_reason: None,
                    head,
                    decided_at_ms: now,
                    lost_cause,
                    last_heartbeat_at,
                    ended_at,
                    recovery: decision,
                    storage_full: None,
                    refused_start: false,
                    pause_s,
                    loop_end: None,
                    // Issue 1420: a pause after a start that never ran says why the start did not run.
                    start_failure: (pause_s > 0 && kind == EndKind::Lost)
                        .then(|| start_failure(session.failure.as_ref()).to_string()),
                    no_report_session: None,
                }
            }
        }
    };
    let end = write_once(&deps.blobs, &end_key(run_id, n), end).await?;
    // A close that fails is the op's failure after the words about the session are written: they do not wait for the ledger.
    let closed = close_when_over(deps, run_id, &end).await;
    note_recovered(deps, run_id, &end).await;
    tell_lost(deps, run_id, &end).await;
    tell_ended(deps, run_id, &end).await;
    closed?;
    Ok(end.answer())
}

/// Issue 1507: no session follows, and this decision is the first to know it: the run takes no more messages from here on. A session that
/// handed over, or that was lost, sealed nothing. It comes after the decision is stored, so a close that fails fails the op, and the
/// machine's retry reads the same decision and closes.
async fn close_when_over<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    end: &SliceEnd,
) -> Res<()>
where
    S: Store,
{
    if end.cont {
        return Ok(());
    }
    deps.store.close_messages(run_id).await
}

/// Names the read-back copy a stored decision uses on the Run item (`recoveredCopy`), where the download route finds the copy the
/// run goes on from. Like the word about a lost session it never changes what the run does: a failure is tried once more and then
/// logged, and a repeated `next-slice` writes it again. A copy that is not used is not named there: it is found by its slice's key.
async fn note_recovered<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    end: &SliceEnd,
) where
    S: Store,
    B: Blobs,
{
    let Some((key, head)) = end
        .recovery
        .as_ref()
        .filter(|d| d.used)
        .and_then(|d| d.key.clone().zip(d.head.clone()))
    else {
        return;
    };
    let noted = crate::tag_run::retry_once_after(LOST_WORD_PAUSE.0, LOST_WORD_PAUSE.1, || async {
        let copy = recover::read_result(&deps.blobs, run_id, end.slice)
            .await?
            .and_then(|r| r.copy);
        let reference = RecoveredCopyRef {
            session: end.slice,
            key: key.clone(),
            version_id: copy.as_ref().and_then(|c| c.version_id.clone()),
            head_sha: head.clone(),
            at: dispatcher::items::rfc3339(end.decided_at_ms / 1000),
            newest_write_at: copy.as_ref().and_then(|c| c.newest_write_at.clone()),
            bundle_bytes: copy.as_ref().map_or(0, |c| c.bundle_bytes),
        };
        deps.store.set_recovered_copy(run_id, &reference).await
    })
    .await;
    if let Err(e) = noted {
        println!(
            "{}",
            serde_json::json!({ "warning": "recovered-copy-reference", "runId": run_id, "session": end.slice, "reason": e.to_string() })
        );
    }
}

/// The pause before the second try of the word about a lost session ([`tell_lost`]): the pause of the store calls of the tag branch.
const LOST_WORD_PAUSE: (std::time::Duration, std::time::Duration) = (
    std::time::Duration::from_millis(200),
    std::time::Duration::from_millis(400),
);

/// [`announce_lost`] for a decision that is stored. The word about a lost session never changes what the run does: a failure to
/// read its records or to write the event is logged, and the caller returns the decision. A repeated `next-slice` writes the event again.
/// A failure that a second try can change (the store was unavailable, a conditional write lost) gets that second try after a short
/// pause before it is logged: the state machine never sees this error, so nothing else tries again, and without the event the run's
/// screens never say that the session was lost and what the next one started from. An error that can never work is not tried again.
async fn tell_lost<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, run_id: &str, end: &SliceEnd)
where
    S: Store,
    B: Blobs,
{
    let told = crate::tag_run::retry_once_after(LOST_WORD_PAUSE.0, LOST_WORD_PAUSE.1, || {
        announce_lost(deps, run_id, end)
    })
    .await;
    if let Err(e) = told {
        println!(
            "{}",
            serde_json::json!({ "warning": "session-lost-event", "runId": run_id, "session": end.slice, "reason": e.to_string() })
        );
    }
}

/// The service's word to the run's events that the session of `end` was lost and what follows: the session that starts and what it
/// starts from, or the end of the run. It is built from the records of the decision alone (the end record, the plan of the next slice
/// and the record of the copy that plan restores), so a repeated `next-slice` writes the same event. A slice that ended any other way,
/// and a run that someone else ended, are not announced.
async fn announce_lost<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    end: &SliceEnd,
) -> Res<()>
where
    S: Store,
    B: Blobs,
{
    // A slice that could not start from the files read back is told too: the run goes on from the saved copy, and says so.
    let failed_start = end.lost_cause.as_deref() == Some(CAUSE_RESTORE_FAILED);
    // Issue 1206: a start refused for its machine ran no session, so no session was lost.
    if end.refused_start {
        return Ok(());
    }
    if !(end.kind == EndKind::Lost || failed_start) || end.end_reason == Some(EndReason::RunEnded) {
        return Ok(());
    }
    // The session whose storage a read-back copy was read from: the slice that names its key, this one or an earlier one.
    let read_from = |key: &str| {
        (1..=end.slice)
            .rev()
            .find(|k| s3::recovery_bundle_key(run_id, *k) == key)
    };
    // A run that ends for the user's cancel announces the lost session only when a record says that the session was invoked. A
    // slice whose start was refused for the cancel never ran and was not lost. The Turn item is a stored record, so a repeat says the same.
    // Issue 864 (N5): `invokedAt` is written only after the invoke was accepted, so a session whose write of it failed did run. A record
    // written by the session itself says so too: the heartbeat the end record keeps (`start-session` clears the Agent item's heartbeat
    // when it binds the slice, so it is this session's own) or the time of its worker's end notice. Both are in the stored end record.
    let own_record = end.last_heartbeat_at.is_some() || end.ended_at.is_some();
    if end.end_reason == Some(EndReason::Cancelled)
        && !own_record
        && !deps
            .store
            .get_turn(run_id, DIRECT_AGENT_ID, end.slice)
            .await?
            .is_some_and(|t| t.invoked_at.is_some())
    {
        return Ok(());
    }
    let (from, saved_at, mut read_back_session) = if end.cont {
        match read_plan(&deps.blobs, run_id, end.slice + 1).await? {
            // The next slice starts from files the service read back: from this slice's storage, or from an earlier slice's
            // when this slice had started from those and left no copy of its own.
            Some(plan) if plan.recovery.is_some() => (
                Some(FROM_RECOVERED),
                None,
                plan.recovery.as_ref().and_then(|r| read_from(&r.key)),
            ),
            Some(plan) => match plan.restore.kind {
                RestoreKind::Base => (Some(FROM_START), None, None),
                RestoreKind::Bundle => (Some(FROM_COPY), None, None),
                RestoreKind::Snapshot => (
                    Some(FROM_COPY),
                    copy_time(&deps.blobs, run_id, end.slice, &plan.restore).await?,
                    None,
                ),
            },
            None => (None, None, None),
        }
    } else {
        (None, None, None)
    };
    // What the run delivers when it ends here, in the order `plan-delivery` takes it: the copy read back from this slice's storage
    // when the decision uses it, else the copy this slice saved, else the work it restored (the read-back copy the delivery's chooser
    // takes, `plan_delivery::delivered_read_back`, else the saved copy).
    let delivers = if end.cont {
        None
    } else if let Some(read_back) =
        crate::plan_delivery::read_back_head(&deps.blobs, run_id, end.slice).await?
    {
        read_back_session = read_from(&read_back.key);
        Some(ham_core::lost_session::DELIVERS_COPY.to_string())
    } else if crate::plan_delivery::snapshot_head(&deps.blobs, run_id, end.slice)
        .await?
        .is_some()
    {
        Some(ham_core::lost_session::DELIVERS_COPY.to_string())
    } else if let Some(read_back) = crate::plan_delivery::delivered_read_back(
        &deps.blobs,
        run_id,
        end.slice,
        deps.store
            .get_run(run_id)
            .await?
            .and_then(|run| run.recovered_copy.map(|c| c.session)),
    )
    .await?
    {
        read_back_session = read_from(&read_back.key);
        Some(ham_core::lost_session::DELIVERS_COPY.to_string())
    } else if crate::plan_delivery::restored_head(&deps.blobs, run_id, end.slice)
        .await?
        .is_some()
    {
        Some(ham_core::lost_session::DELIVERS_COPY.to_string())
    } else {
        Some(ham_core::lost_session::DELIVERS_NOTHING.to_string())
    };
    let payload = SessionLost {
        kind: KIND.to_string(),
        session: end.slice,
        decided_at: dispatcher::items::rfc3339(end.decided_at_ms / 1000),
        last_heartbeat_at: end.last_heartbeat_at.clone(),
        cause: end
            .lost_cause
            .clone()
            .unwrap_or_else(|| CAUSE_NO_RESULT.to_string()),
        silence_s: crate::plan_delivery::SESSION_HEARTBEAT_S,
        lost_in_a_row: end.lost,
        // Issue 1402: no count ends a run, so a new event names none; an event of an earlier service carried the count it ended at.
        limit: None,
        then: if end.cont { THEN_RESTART } else { THEN_END }.to_string(),
        next_session: end.cont.then_some(end.slice + 1),
        from: from.map(str::to_string),
        saved_at,
        delivers,
        ended_at: end.ended_at.clone(),
        recovery: end.recovery.as_ref().map(|d| LostRecovery {
            tried: d.tried,
            used: d.used,
            reason: d.reason.clone(),
            newest_write_at: d.newest_write_at.clone(),
            regressed: d.regressed,
            regressed_path: d.regressed_path.clone(),
            // The files read back are in the bucket: the client names the command that downloads them when they are not used.
            kept: d.key.is_some(),
        }),
        read_back_session,
        // The run is named by the event's envelope, where the client reads it.
        run_id: String::new(),
        // The run ends because the user had stopped it.
        cancelled_at: end.cancel_requested_at.clone(),
        storage_full: end.storage_full,
        // Review of issue 1402, finding 2: why the loop started no new session, when it ended the run itself.
        end_reason: end.loop_end.clone().filter(|_| !end.cont),
        // Issue 1420: a start that never ran is told as the pause before the next start, with its cause; every other loss carries
        // neither member.
        pause_s: end
            .start_failure
            .as_ref()
            .filter(|_| end.cont && end.pause_s > 0)
            .map(|_| end.pause_s),
        start_failure: end
            .start_failure
            .clone()
            .filter(|_| end.cont && end.pause_s > 0),
    };
    deps.store
        .put_event(&crate::events::session_lost(
            run_id,
            end.decided_at_ms,
            end.slice,
            &payload,
        ))
        .await
}

/// Issue 1368: [`announce_ended`] for a decision that is stored, as [`tell_lost`] is for a lost slice. The word never changes what the run
/// does: a failure that a second try can change gets that try after the same pause, and then it is logged as one JSON warning line; the
/// caller returns the decision. A repeated `next-slice` writes the event again.
async fn tell_ended<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, run_id: &str, end: &SliceEnd)
where
    S: Store,
    B: Blobs,
{
    let told = crate::tag_run::retry_once_after(LOST_WORD_PAUSE.0, LOST_WORD_PAUSE.1, || {
        announce_ended(deps, run_id, end)
    })
    .await;
    if let Err(e) = told {
        println!(
            "{}",
            serde_json::json!({ "warning": "session-ended-event", "runId": run_id, "session": end.slice, "reason": e.to_string() })
        );
    }
}

/// Issue 1368: the reason word of a slice end that is no loss: a hand-over the loop goes on from is the session time limit; a hand-over
/// that ends the run keeps the loop's reason; the engine's own end, the last slice's deadline and a slice that could not restore the work
/// keep their kind's word. `None` for an end this word never tells: a lost slice (its `session-lost` event tells it) and a run that
/// someone else ended. Issue 1368: every kind and every reason has its own arm and no arm is a wildcard, so a new `EndKind` or
/// `EndReason` does not compile here until it has a word. A combination that `decide` and the overrides of `next_slice` never store
/// keeps the word its kind or the loop's reason gives, so a record read back says no more than it holds.
fn ended_reason(end: &SliceEnd) -> Option<&'static str> {
    use EndReason as R;
    use ham_core::session_end::{
        REASON_CANCEL, REASON_ENGINE_STOP, REASON_NO_PROGRESS, REASON_RESTORE_FAILED,
        REASON_RUN_TIME, REASON_SESSION_LOST, REASON_TIME_LIMIT,
    };
    let word = match end.kind {
        EndKind::Done => match end.end_reason {
            None | Some(R::TotalTime | R::SessionLost | R::RestoreFailed) => REASON_ENGINE_STOP,
            Some(R::NoProgress) => REASON_NO_PROGRESS,
            Some(R::Cancelled) => REASON_CANCEL,
            Some(R::RunEnded) => return None,
        },
        EndKind::Deadline => match end.end_reason {
            None | Some(R::TotalTime | R::SessionLost | R::RestoreFailed) => REASON_RUN_TIME,
            Some(R::NoProgress) => REASON_NO_PROGRESS,
            Some(R::Cancelled) => REASON_CANCEL,
            Some(R::RunEnded) => return None,
        },
        EndKind::Handoff => match end.end_reason {
            // The loop goes on: the session reached its time limit and handed over.
            None => REASON_TIME_LIMIT,
            Some(R::TotalTime) => REASON_RUN_TIME,
            Some(R::NoProgress) => REASON_NO_PROGRESS,
            Some(R::Cancelled) => REASON_CANCEL,
            // The loop would go on, but no next session can start: the run names no base commit (an empty repository) or the slice
            // left no head (`next_slice`, `base_sha.is_none() || restore.head.is_none()`). The run ends stalled with `session_lost`.
            Some(R::SessionLost) => REASON_SESSION_LOST,
            // Stored only for a slice of kind `RestoreFailed`; kept as that kind's word.
            Some(R::RestoreFailed) => REASON_RESTORE_FAILED,
            Some(R::RunEnded) => return None,
        },
        EndKind::RestoreFailed => match end.end_reason {
            None | Some(R::TotalTime | R::SessionLost | R::RestoreFailed) => REASON_RESTORE_FAILED,
            Some(R::NoProgress) => REASON_NO_PROGRESS,
            Some(R::Cancelled) => REASON_CANCEL,
            Some(R::RunEnded) => return None,
        },
        // Unreachable from `announce_ended`, which returns first for a lost slice: the session-lost event tells it.
        EndKind::Lost => return None,
    };
    Some(word)
}

/// Issue 1368: the service's word to the run's events that the session of `end` ended without being lost: when it started and ended, why,
/// and the session that starts with what it starts from, or the end of the run. It is built from the stored records alone (the end record,
/// the plans of this slice and the next, and the Turn item), so a repeated `next-slice` writes the same event. It is written for every end
/// that [`announce_lost`] does not announce, with the same exceptions: a start that was refused ran no session, a run that someone else
/// ended is theirs to tell, and a slice of a cancelled run that was never invoked never ran.
async fn announce_ended<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    end: &SliceEnd,
) -> Res<()>
where
    S: Store,
    B: Blobs,
{
    let told_lost =
        end.kind == EndKind::Lost || end.lost_cause.as_deref() == Some(CAUSE_RESTORE_FAILED);
    if end.refused_start || told_lost || end.end_reason == Some(EndReason::RunEnded) {
        return Ok(());
    }
    let turn = deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, end.slice)
        .await?;
    if end.end_reason == Some(EndReason::Cancelled)
        && !turn.as_ref().is_some_and(|t| t.invoked_at.is_some())
    {
        return Ok(());
    }
    let Some(reason) = ended_reason(end) else {
        return Ok(());
    };
    // Issue 1339: the report session ran no engine: its own end is the report, whatever word the kind gives.
    let reason = if end.kind == EndKind::Done
        && end.end_reason.is_none()
        && read_plan(&deps.blobs, run_id, end.slice)
            .await?
            .is_some_and(|p| p.report_only)
    {
        ham_core::session_end::REASON_TEST_REPORT
    } else {
        reason
    };
    let decided_at = dispatcher::items::rfc3339(end.decided_at_ms / 1000);
    let limit_s = if reason == ham_core::session_end::REASON_TIME_LIMIT {
        read_plan(&deps.blobs, run_id, end.slice)
            .await?
            .map(|p| p.engine_s)
    } else {
        None
    };
    let (from, head) = if end.cont {
        match read_plan(&deps.blobs, run_id, end.slice + 1).await? {
            Some(plan) => match &plan.recovery {
                Some(r) => (Some(FROM_RECOVERED), Some(r.head.clone())),
                None => (
                    Some(match plan.restore.kind {
                        RestoreKind::Base => FROM_START,
                        RestoreKind::Bundle | RestoreKind::Snapshot => FROM_COPY,
                    }),
                    plan.restore.head.clone(),
                ),
            },
            None => (None, None),
        }
    } else {
        (None, None)
    };
    let payload = ham_core::session_end::SessionEnded {
        kind: ham_core::session_end::KIND.to_string(),
        session: end.slice,
        started_at: turn
            .as_ref()
            .and_then(|t| t.invoked_at.clone().or_else(|| Some(t.started_at.clone())))
            .filter(|t| is_utc_timestamp(t)),
        ended_at: turn
            .as_ref()
            .and_then(|t| t.ended_at.clone())
            .filter(|t| is_utc_timestamp(t))
            .or_else(|| Some(decided_at.clone())),
        decided_at,
        reason: reason.to_string(),
        limit_s,
        then: if end.cont { THEN_RESTART } else { THEN_END }.to_string(),
        next_session: end.cont.then_some(end.slice + 1),
        from: from.map(str::to_string),
        head: head.filter(|h| sha_ok(h)),
    };
    deps.store
        .put_event(&crate::events::session_ended(
            run_id,
            end.decided_at_ms,
            end.slice,
            &payload,
        ))
        .await
}

/// The time the record of the snapshot at `restore.key` names, when the record is that copy's: the session that saved it is the newest
/// one (`newest` down to 1) whose snapshot key is the restore's. `plan-delivery` asks it too, for the work the last slice restored.
pub(crate) async fn copy_time<B: Blobs>(
    blobs: &B,
    run_id: &str,
    newest: u32,
    restore: &Restore,
) -> Res<Option<String>> {
    for k in (1..=newest).rev() {
        if s3::snapshot_bundle_key_t(run_id, k) == restore.key {
            return Ok(crate::plan_delivery::snapshot_head(blobs, run_id, k)
                .await?
                .filter(|s| Some(s.head_sha.as_str()) == restore.head.as_deref())
                .and_then(|s| s.at)
                .filter(|t| is_utc_timestamp(t)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod d1368fixfix_tests {
    use super::*;

    /// A stored slice end of `kind` with `end_reason`; `ended_reason` reads only those two members.
    fn end(kind: EndKind, end_reason: Option<EndReason>) -> SliceEnd {
        SliceEnd {
            slice: 1,
            kind,
            cont: false,
            lost: 0,
            empty: 0,
            end_reason,
            head: None,
            decided_at_ms: 0,
            lost_cause: None,
            last_heartbeat_at: None,
            ended_at: None,
            recovery: None,
            cancel_requested_at: None,
            storage_full: None,
            refused_start: false,
            pause_s: 0,
            loop_end: None,
            start_failure: None,
            no_report_session: None,
        }
    }

    /// Issue 1368: every end kind with every end reason (none and each variant) gets the word the doc
    /// comment of `ended_reason` states, or none, including the pairs that `decide` and the overrides of `next_slice` never store.
    #[test]
    fn d1368fixfix_ended_reason_gives_every_end_kind_and_end_reason_its_word() {
        use EndKind as K;
        use EndReason as R;
        let reasons = [
            None,
            Some(R::TotalTime),
            Some(R::SessionLost),
            Some(R::RestoreFailed),
            Some(R::NoProgress),
            Some(R::RunEnded),
            Some(R::Cancelled),
        ];
        // One row per kind; its words in the order of `reasons`.
        let table: [(EndKind, [Option<&str>; 7]); 5] = [
            (
                K::Done,
                [
                    Some("engine-stop"),
                    Some("engine-stop"),
                    Some("engine-stop"),
                    Some("engine-stop"),
                    Some("no-progress"),
                    None,
                    Some("cancel"),
                ],
            ),
            (
                K::Deadline,
                [
                    Some("run-time"),
                    Some("run-time"),
                    Some("run-time"),
                    Some("run-time"),
                    Some("no-progress"),
                    None,
                    Some("cancel"),
                ],
            ),
            (
                K::Handoff,
                [
                    Some("time-limit"),
                    Some("run-time"),
                    Some("session-lost"),
                    Some("restore-failed"),
                    Some("no-progress"),
                    None,
                    Some("cancel"),
                ],
            ),
            (
                K::RestoreFailed,
                [
                    Some("restore-failed"),
                    Some("restore-failed"),
                    Some("restore-failed"),
                    Some("restore-failed"),
                    Some("no-progress"),
                    None,
                    Some("cancel"),
                ],
            ),
            (K::Lost, [None; 7]),
        ];
        let mut wrong = Vec::new();
        for (kind, words) in table {
            for (reason, want) in reasons.iter().zip(words) {
                let got = ended_reason(&end(kind, *reason));
                if got != want {
                    wrong.push(format!(
                        "{kind:?} with {reason:?}: got {got:?}, want {want:?}"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("; "));
    }
}
