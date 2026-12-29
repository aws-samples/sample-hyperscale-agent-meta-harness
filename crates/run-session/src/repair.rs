//! Issue 470 (design record 0280 item 1): the one repair attempt of a run that the delivery gate refused for secret findings alone.
//!
//! The state `Repair` of the run machine (op `plan-repair`) follows a failed validation. It plans one more session of the same run when
//! every violation of the answer is `secret` and the answer names its typed findings (`secretFindings`: rule id, path, start line and full
//! commit; never the matched text). The session restores the refused head, is the run's last (`last: true`), and the invocation's slice
//! names the findings, which agentd puts at the top of the session's first prompt. Review of issue 1339 (finding 2): when the run's total
//! leaves time for a report session after it, the plan says so (`report_session_ok`), so a repair session whose own time is too short for
//! the clean-checkout test report owes it to a report session (`crate::report_session`) instead of skipping it. Afterwards the machine delivers as after any slice;
//! the validator is then asked for the flattened export (`flatten`), so content that only an earlier commit held does not leave.
//!
//! The attempt is planned at most once per run (the record `runs/<run>/slices/repair.json`, written once), never when the run switched it
//! off (`secretRepair: false`, the user's `run.secret_repair`), never for a run that is no longer active or whose cancel is recorded, never
//! past [`MAX_SLICES`], and never when the run has no base to name (an empty repository). In each of those cases the answer is no repair
//! and the machine goes on to `Blocked`, as before this change. A planned attempt is told to the run's events (one `run.waiting` event of
//! kind [`KIND`] that names the findings) and the decision of the earlier delivery plan is set aside so the next plan reads the new slice.

use crate::error::RunSessionError;
use crate::ops::Deps;
use crate::plan_delivery::sha_ok;
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use crate::prepare::read_request;
use crate::slices::{
    LoopState, Restore, RestoreKind, SlicePlan, plan_timing, read_record, report_session_fits,
    slice_cap_s, total_s, write_once,
};
use harness_protocol::direct::{
    DIRECT_AGENT_ID, MAX_SECRET_FINDINGS, MAX_SLICES, SecretFinding, s3,
};
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalStatus;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use worker_api::handler::Minter;

/// The `kind` of the `run.waiting` event that announces the repair attempt.
pub const KIND: &str = "secret-repair";

/// `runs/<run>/slices/repair.json`: the one decision on the run's repair attempt.
pub fn repair_key(run_id: &str) -> String {
    format!("runs/{run_id}/slices/repair.json")
}

/// Review of issue 1247 part B (finding 2): `runs/<run>/slices/before-repair.json`, the decision of the delivery plan the attempt set aside (the
/// bytes of `evidence/direct.json` as they were), written once. Under `slices/`, the one prefix run-session writes its records to.
pub fn before_repair_key(run_id: &str) -> String {
    format!("runs/{run_id}/slices/before-repair.json")
}

/// The record of the decision: the slice of the attempt, the head it restores and the findings it names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairRecord {
    pub slice: u32,
    pub head_sha: String,
    pub findings: Vec<SecretFinding>,
    /// The findings the scan reported past those `findings` lists (review finding 5).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub left_out: u32,
    /// Issue 1223: the engine seconds of the repair session, decided with the decision from the time the run had left, so a retry plans
    /// the same session. Zero (a record of a release before issue 1223): the stage's slice cap, the longest one session lives (issue 1339).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub engine_s: u32,
    /// Review of issue 1339 (finding 2): the run's total left time for a report session after the repair session's engine seconds
    /// ([`crate::slices::report_session_fits`]), decided with the decision so a retry plans the same session. The repair session is the
    /// run's last (`last: true`); this is what tells agentd that a report its own time is too short for is owed, not skipped. `false` and
    /// off the record when no such session fits, and in a record written before the member existed (the report is then skipped for time).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_session_ok: bool,
    pub decided_at_ms: u64,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// The payload of the `run.waiting` event of the attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairWaiting {
    pub kind: String,
    pub session: u32,
    pub findings: Vec<SecretFinding>,
    /// The findings past those the event lists.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub left_out: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// What the op answers; the machine reads `repair` and goes on with `loop`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairAnswer {
    pub repair: bool,
    #[serde(rename = "loop")]
    pub loop_state: LoopState,
}

/// The typed findings of a refused validation when the refusal is for secret findings alone; `None` for every other answer (it passed,
/// another rule refused it too, or a validator of an earlier release named no typed findings).
pub fn secret_only(validated: &Value) -> Option<Vec<SecretFinding>> {
    if validated.get("pass").and_then(Value::as_bool) != Some(false) {
        return None;
    }
    let violations = validated.get("violations").and_then(Value::as_array)?;
    if violations.is_empty()
        || !violations
            .iter()
            .all(|v| v.get("rule").and_then(Value::as_str) == Some("secret"))
    {
        return None;
    }
    let findings: Vec<SecretFinding> =
        serde_json::from_value(validated.get("secretFindings")?.clone()).ok()?;
    let usable = !findings.is_empty()
        && findings
            .iter()
            .all(|f| sha_ok(&f.commit) && !f.path.is_empty() && !f.rule_id.is_empty());
    usable.then_some(findings)
}

fn planned(prev: &LoopState, slice: u32) -> RepairAnswer {
    RepairAnswer {
        repair: true,
        loop_state: LoopState {
            slice,
            lost: prev.lost,
            empty: 0,
            cont: true,
            end_reason: None,
        },
    }
}

/// Whether the run's repair attempt ran: the decision is written and the session of the repair slice, or of a later slice (only ever the
/// replacement of a lost repair session, second review N5), was invoked (its Turn item has `invokedAt`), as `plan-delivery` counts the
/// sessions of a run. A slice that was only planned is no attempt: issue 1226 (third review, F1), a cancel recorded between `plan-repair`
/// and the start of the repair session makes `start-session` refuse the slice, and a retry that could not plan the session (second
/// review, N7) plans none. The delivery after a repair that ran asks the validator for the flattened export, the detail names the repair
/// session's outcome, and a blocked reason says the attempt ran.
pub async fn attempted<S: Store, B: Blobs>(store: &S, blobs: &B, run_id: &str) -> Res<bool> {
    let Some(r) = read_record::<_, RepairRecord>(blobs, &repair_key(run_id)).await? else {
        return Ok(false);
    };
    for n in r.slice..=MAX_SLICES {
        match store.get_turn(run_id, DIRECT_AGENT_ID, n).await? {
            Some(t) if t.invoked_at.is_some() => return Ok(true),
            Some(_) => {}
            // `start-session` writes the Turn item before it invokes, and a refused start writes none: no later slice ran either.
            None => return Ok(false),
        }
    }
    Ok(false)
}

/// The slice of the run's repair attempt, when one was planned (review finding 7: the outcome of that slice is the repair session's). A
/// later slice can only be the session that replaced a lost repair session, which is the same attempt (second review, N5).
pub async fn repair_slice<B: Blobs>(blobs: &B, run_id: &str) -> Res<Option<u32>> {
    Ok(read_record::<_, RepairRecord>(blobs, &repair_key(run_id))
        .await?
        .map(|r| r.slice))
}

/// Review finding 7: the sentence that the detail of a run delivered after its repair attempt ends with. The label keeps its frozen
/// words; this sentence says whose outcome it is.
pub const REPAIR_OUTCOME_SENTENCE: &str = "The outcome is the repair session's: the harness started it only to remove what the secret scan flagged.";

/// The op `plan-repair`: plans the run's one repair attempt when the refusal allows one, else answers `repair: false`.
pub async fn plan_repair<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    staged: &Value,
    validated: &Value,
    prev: &LoopState,
) -> Res<RepairAnswer>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let none = || RepairAnswer {
        repair: false,
        loop_state: prev.clone(),
    };
    let n = prev.slice.max(1);
    // A decision is made once. A repeat of the op for the same refusal (a retry of the state) finishes what the first call began: each
    // step below is written once or is a repeat that changes nothing (the plan, the event of the same id, a delete of the decision that
    // is already gone), so a retry after any of them failed completes the attempt once. The refusal of the attempt's own head gets no
    // second attempt.
    if let Some(bytes) = deps.blobs.get(&repair_key(run_id)).await? {
        let record: RepairRecord = serde_json::from_slice(&bytes)
            .map_err(|e| RunSessionError::Invalid(format!("{}: {e}", repair_key(run_id))))?;
        if record.slice != n + 1 {
            return Ok(none());
        }
        let planned_already =
            read_record::<_, SlicePlan>(&deps.blobs, &s3::slice_record_key(run_id, record.slice))
                .await?
                .is_some();
        let plan = if planned_already {
            None
        } else {
            let Some(base) = staged
                .get("baseSha")
                .and_then(Value::as_str)
                .filter(|b| sha_ok(b))
            else {
                return Ok(none());
            };
            let Some(restore) = restore_of(deps, run_id, n, &record.head_sha).await? else {
                return Ok(none());
            };
            Some((base.to_string(), restore))
        };
        finish(deps, run_id, &record, plan).await?;
        return Ok(planned(prev, record.slice));
    }
    let Some(findings) = secret_only(validated) else {
        return Ok(none());
    };
    let Some(head) = validated
        .get("headSha")
        .and_then(Value::as_str)
        .filter(|h| sha_ok(h))
    else {
        return Ok(none());
    };
    let Some(base) = staged
        .get("baseSha")
        .and_then(Value::as_str)
        .filter(|b| sha_ok(b))
    else {
        return Ok(none());
    };
    let (request, _) = read_request(&deps.store, &deps.blobs, run_id).await?;
    if request.secret_repair == Some(false) {
        return Ok(none());
    }
    let run = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))?;
    if run.status != GoalStatus::Active || run.cancel_requested_at.is_some() || n >= MAX_SLICES {
        return Ok(none());
    }
    // Issue 1223 (finding 8): the attempt runs inside the run's total, as any later session of the run does. Issue 1339: and it gets
    // all of what the total leaves under the slice cap ([`plan_timing`]: from the start of the first session, less the reserve each
    // session keeps for its end), with no fixed hour, so a repair making progress is not cut off at an hour. A run without enough time
    // left for a session gets no attempt and ends blocked, as with the attempt switched off.
    let now = deps.cfg.now_ms();
    let started_ms = deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, 1)
        .await?
        .and_then(|t| t.started_at_ms)
        .unwrap_or(now);
    let cap = slice_cap_s(deps.cfg.max_lifetime_s, deps.cfg.slice_deadline_s);
    let total = total_s(request.max_run_s);
    let elapsed_s = now.saturating_sub(started_ms) / 1000;
    let Some(timing) = plan_timing(total, elapsed_s, cap) else {
        return Ok(none());
    };
    // The attempt starts from the head the refused validation judged: the final bundle of the last slice, else its last snapshot.
    let Some(restore) = restore_of(deps, run_id, n, head).await? else {
        return Ok(none());
    };
    let mut shown = findings.clone();
    shown.truncate(MAX_SECRET_FINDINGS);
    let left_out = u32::try_from(findings.len() - shown.len()).unwrap_or(u32::MAX);
    let record = write_once(
        &deps.blobs,
        &repair_key(run_id),
        RepairRecord {
            slice: n + 1,
            head_sha: head.to_string(),
            findings: shown,
            left_out,
            engine_s: timing.engine_s,
            report_session_ok: n + 1 < MAX_SLICES
                && report_session_fits(total, elapsed_s, timing.engine_s, cap),
            decided_at_ms: now,
        },
    )
    .await?;
    finish(deps, run_id, &record, Some((base.to_string(), restore))).await?;
    Ok(planned(prev, record.slice))
}

/// The head the attempt restores: the final bundle of slice `n`, else its last snapshot, when it is at `head`; `None` when the run has
/// neither.
async fn restore_of<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    head: &str,
) -> Res<Option<Restore>>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let bucket = deps.cfg.bucket.as_str();
    Ok(
        match crate::slices::best_head(&deps.blobs, bucket, run_id, n, None).await? {
            Some(r) if r.head.as_deref() == Some(head) => Some(r),
            _ if deps.blobs.exists(&s3::bundle_key_t(run_id, n)).await? => Some(Restore {
                kind: RestoreKind::Bundle,
                key: s3::bundle_key_t(run_id, n),
                head: Some(head.to_string()),
            }),
            _ => None,
        },
    )
}

/// The steps after the decision, each written once or a repeat that changes nothing, so a retry after any of them failed completes the
/// attempt once (review finding 4): the plan of the repair slice (`plan`: its base and restore; `None` when it is written already), the
/// decision of the earlier delivery plan set aside, and the one `run.waiting` event (its id is made from the run, the type and the slice).
async fn finish<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    record: &RepairRecord,
    plan: Option<(String, Restore)>,
) -> Res<()>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    crate::finalize::stop_reporting(deps, run_id, Some(record.slice - 1)).await?;
    if let Some((base, restore)) = plan {
        let cap = slice_cap_s(deps.cfg.max_lifetime_s, deps.cfg.slice_deadline_s);
        write_once(
            &deps.blobs,
            &s3::slice_record_key(run_id, record.slice),
            SlicePlan {
                slice: record.slice,
                // Issue 1339: a record without engine seconds was decided by a release before issue 1223, which did not count the run's
                // total; it gets the longest one session lives, without a new look at what the total leaves (the hour it had before
                // was not cut to the total either). The session is the run's last.
                engine_s: match record.engine_s {
                    0 => cap,
                    s => s.min(cap),
                },
                last: true,
                restore,
                recovery: None,
                base_sha: Some(base),
                sessions_before: record.slice - 1,
                brief: None,
                secret_findings: record.findings.clone(),
                secret_findings_left_out: record.left_out,
                report_only: false,
                report_session_ok: record.report_session_ok,
                planned_at_ms: record.decided_at_ms,
            },
        )
        .await?;
    }
    // The decision of the earlier delivery plan is set aside: the next `plan-delivery` decides from the slice of the attempt, and replaces
    // the checked copy of the refused head's test report with the repaired head's (review finding 9). Review of issue 1247 part B (finding 2): it is
    // kept first, written once, so a repair slice whose start the run's older worker refuses is delivered as the run was before the attempt.
    if let Some(bytes) = deps.blobs.get(&s3::evidence_key(run_id)).await? {
        deps.blobs
            .put_if_absent(&before_repair_key(run_id), &bytes)
            .await?;
    }
    deps.blobs.delete(&s3::evidence_key(run_id)).await?;
    deps.store
        .put_event(&crate::events::harness_event(
            run_id,
            record.decided_at_ms,
            record.slice,
            EventType::RunWaiting,
            None,
            &RepairWaiting {
                kind: KIND.to_string(),
                session: record.slice,
                findings: record.findings.clone(),
                left_out: record.left_out as usize,
            },
        ))
        .await?;
    Ok(())
}

/// `runs/<run>/slices/secret-block.json`: written by `mark-blocked` for a run that ended blocked for secret findings alone, so a
/// follow-up of it (`ham continue`) is delivered flattened. Under `slices/`, the one prefix run-session writes its records to
/// (`SliceRecords` of the orchestration stack).
pub fn secret_block_key(run_id: &str) -> String {
    format!("runs/{run_id}/slices/secret-block.json")
}

/// Whether one of the runs whose commits a follow-up is judged with ended blocked for secret findings alone: the follow-up
/// is then delivered as the flattened export of its final tree.
pub async fn continues_secret_block<B: Blobs>(blobs: &B, sources: &[String]) -> Res<bool> {
    for id in sources {
        if blobs.exists(&secret_block_key(id)).await? {
            return Ok(true);
        }
    }
    Ok(false)
}
