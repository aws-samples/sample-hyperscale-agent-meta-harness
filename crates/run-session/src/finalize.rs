//! `finalize` and `mark-blocked`: the two ends of a run.
//!
//! "Complete" on a direct run means the harness delivered what the session left; what Cline said about itself is the
//! `outcome` and `label` of `run.completed`. A run that Cline stopped itself halfway (the mistake limit, a refusal)
//! still ends `complete` with a label that says so, because the zip and the pull request exist; a run that stopped at its
//! time limit is `paused`, and one that lost its progress, that the model provider stopped, or that the goal loop stopped for no progress
//! while its goal was not done, or for `round-no-progress` after its goal module switched itself off once its round watch had started (issue 1390:
//! whatever files it changed), is `stalled` ([`run_stop`]).
//! A run is `blocked` only when nothing could be delivered.

use crate::compute::Compute;
use crate::error::RunSessionError;
use crate::events;
use crate::ops::{Deps, StatesFailure, failure_reason};
use crate::plan_delivery::{
    EvidenceFile, PlannedDelivery, Snapshot, newest_snapshot, sha_ok, utc_words,
};
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use crate::slices::EndReason;
use dispatcher::endpoints::session_qualifier;
use ham_core::delivery_words::{merge_sentence, reason_sentence};
use ham_core::run_index::status_word;
use harness_protocol::common::Engine;
use harness_protocol::direct::{
    DIRECT_AGENT_ID, DirectGoalStop, DirectObservation, DirectOutcome, GOAL_NO_PROGRESS_RULES,
    HARNESS_STOP_PREFIX, HeadSource, MAX_DIRECT_DETAIL_CHARS, head_chars, shown_path,
};
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::{GoalPhase, GoalStatus, ResumeMode};
use harness_protocol::orchestration::{DeliveryReadyPayload, RunCompletedPayload};
use harness_protocol::store::RunItem;
use harness_protocol::target::RunTarget;
use serde::Serialize;
use serde_json::Value;
use worker_api::handler::Minter;

#[derive(Debug)]
pub struct FinalizeInput<'a> {
    pub run_id: &'a str,
    pub plan: &'a PlannedDelivery,
    pub validated: &'a Value,
    pub packaged: &'a Value,
    pub pr_link: &'a Value,
    /// Issue 1226 (F2): push-pr's answer as the machine keeps it (`$.prOut`, `{pr: ...}`); `{}` or null without a pull request.
    pub pr_out: &'a Value,
    pub pr_failure: Option<&'a StatesFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finalized {
    pub status: GoalStatus,
    pub outcome: DirectOutcome,
    pub label: String,
    /// Issue 1527: the session still makes its test report, so the machine waits for it. Not for a run its owner discarded: that session is stopped.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub report_follows: bool,
}

/// A delivered run that stopped for a reason of its own. `paused` is a stop at the total time the run was given; `stalled` is a stop
/// because the run lost its progress. Both name the reason as `code: sentence` and can go on as a follow-up from the code they delivered.
/// Issue 1324: `complete` with the resume mode `none` is a run the harness ended under `unfinished-claim`: it delivered, and the reason
/// says why the harness ended its goal loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunStop {
    pub status: GoalStatus,
    pub reason: String,
    pub mode: ResumeMode,
}

fn stop_reason(code: &str, sentence: &str) -> String {
    format!("{code}: {sentence}")
}

/// Issue 1286: the code of the `statusReason` of a run whose last session sent no record of the files it saved at its end
/// ([`PlannedDelivery::no_end_record`]); `ham` reads it (`ham_core::render::NO_END_RECORD_CODE`).
pub const NO_END_RECORD_CODE: &str = "no_end_record";

/// Issue 1324: the goal loop's rule word for a claim of the goal whose round did not end completed with a message (agentd's
/// `Rule::Unfinished`), as the summary's typed `goalStop` names it.
pub const UNFINISHED_CLAIM_RULE: &str = "unfinished-claim";

/// Issue 1324: the code of the `statusReason` of a run the harness ended under [`UNFINISHED_CLAIM_RULE`]. The run stays `complete`.
pub const UNFINISHED_CLAIM_CODE: &str = "unfinished_claim";

/// Issue 1324: the sentence of the reason of a run the harness ended under [`UNFINISHED_CLAIM_RULE`]: the stop of the run's detail as the
/// summary recorded it (agentd's words, which begin with [`HARNESS_STOP_PREFIX`] and carry `Rule: unfinished-claim.`), on one line and
/// at most [`MAX_DIRECT_DETAIL_CHARS`] characters. A detail that is not such a stop gives the harness's own sentence with the rule word.
fn unfinished_claim_sentence(plan: &PlannedDelivery) -> String {
    let stop = plan
        .detail
        .as_deref()
        .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|d| d.starts_with(HARNESS_STOP_PREFIX));
    match stop {
        Some(d) => head_chars(&d, MAX_DIRECT_DETAIL_CHARS).to_string(),
        None => format!(
            "{HARNESS_STOP_PREFIX} the goal-complete tool was called, but its round did not end completed with a message. Rule: {UNFINISHED_CLAIM_RULE}."
        ),
    }
}

/// Issue 1390: the sentence of the `no_progress` reason of a stop for no progress: the rule, what the stop left outside the run's records
/// (no file, how many files, which are delivered, or that they could not be counted), and the plan's clause of the goal loop's rounds and
/// the engine's last line when there is one ([`PlannedDelivery::rounds_clause`]). The clause is bounded where it is built (3 round words of
/// at most 32 characters and a quote of at most 200), so the reason stays well within [`MAX_DIRECT_DETAIL_CHARS`]; the cut below only
/// guards a plan made by another build.
fn no_progress_sentence(stop: &DirectGoalStop, rounds: Option<&str>, engine_name: &str) -> String {
    let left = match stop.work_files {
        Some(0) => "no file changed outside the run's records".to_string(),
        Some(1) => "1 file changed outside the run's records and is delivered".to_string(),
        Some(n) => format!("{n} files changed outside the run's records and are delivered"),
        None => "the files changed outside the run's records could not be counted".to_string(),
    };
    let sentence = format!(
        "the harness ended the run because {engine_name} made no progress (rule {}), and {left}",
        stop.rule
    );
    let whole = match rounds.map(|r| r.split_whitespace().collect::<Vec<_>>().join(" ")) {
        Some(r) if !r.is_empty() => format!("{sentence}; {r}"),
        _ => sentence,
    };
    head_chars(&whole, MAX_DIRECT_DETAIL_CHARS).to_string()
}

/// The status a delivered run ends in. The loop's own end reason decides first; without one the outcome does: a run that stopped at the
/// time limit is paused, a run whose session was lost or whose Cline went silent is stalled, a run the model provider stopped (issue 1151:
/// `stopped_provider_error`, after the worker's resumes and switches) is stalled with the reason `provider_error`, a run the goal loop's
/// brake stopped for no progress (issue 1174: the summary's typed `goalStop`; issue 1390: whatever files it changed, [`no_progress_sentence`])
/// is stalled with the reason `no_progress`, a run whose last session sent no record of its end-of-run files (issue 1286: the plan's typed
/// `noEndRecord`) is stalled with the reason `no_end_record`, a run the goal loop's brake ended under `unfinished-claim` (issue 1324: the
/// summary's typed `goalStop`) stays `complete` with the reason `unfinished_claim: <the stop>`, and every other end (Cline's own, a refusal,
/// the mistake limit) stays `complete` with its label and no reason, as before.
pub fn run_stop(plan: &PlannedDelivery, engine_name: &str) -> Option<RunStop> {
    let paused = |code: &str, sentence: &str| RunStop {
        status: GoalStatus::Paused,
        reason: stop_reason(code, sentence),
        mode: ResumeMode::FollowUp,
    };
    let stalled = |code: &str, sentence: &str| RunStop {
        status: GoalStatus::Stalled,
        reason: stop_reason(code, sentence),
        mode: ResumeMode::FollowUp,
    };
    match (plan.end_reason, plan.outcome) {
        // A run that ended for the user's recorded cancel is delivered and `complete`, like every cancel that keeps the work,
        // whatever the outcome of its last session says.
        (Some(EndReason::Cancelled), _) => None,
        // Issue 1286: the last session sent no record of the files it saved at its end. What the run delivers is its last saved copy, not
        // the session's end. The typed fact of the plan decides, never the words of the detail. A run someone else ended keeps its status,
        // and the plan never sets the fact while the Run item records a cancel (`plan_delivery`), so a recorded cancel keeps its end.
        (end, _) if plan.no_end_record && end != Some(EndReason::RunEnded) => Some(stalled(
            NO_END_RECORD_CODE,
            "the session sent no record of the files it saved at its end, so the run delivers its last saved copy",
        )),
        (Some(EndReason::NoProgress), _) => Some(stalled(
            "no_progress",
            "several sessions in a row ran to their time limit and changed nothing",
        )),
        (Some(EndReason::RestoreFailed), _) => Some(stalled(
            "restore_failed",
            "a new session could not restore the work of the one before it",
        )),
        (Some(EndReason::SessionLost), _) | (_, DirectOutcome::StoppedSessionLost) => {
            Some(stalled(
                "session_lost",
                "the session stopped answering before it finished",
            ))
        }
        (_, DirectOutcome::StoppedSilence) => Some(stalled(
            "silence",
            &format!("{engine_name} sent no output for the silence limit"),
        )),
        (Some(EndReason::TotalTime), _) | (_, DirectOutcome::StoppedTimeout) => Some(paused(
            "total_time",
            "the run used the total time it was given",
        )),
        // Issue 1151: what the run delivers is the work so far, not finished work.
        (None, DirectOutcome::StoppedProviderError) => Some(stalled(
            "provider_error",
            &provider_stop_sentence(engine_name, plan.detail.as_deref()),
        )),
        // Issue 1174: the goal loop's brake ended the run for no progress. Issue 1390: such a stop comes with a goal that is not done (agentd's
        // goal machine answers a claim of the goal first, and a goal that left the state file is a brake of its own); the in-round rule
        // `round-no-progress` can also end a run whose goal module switched off (`go_off` sets `Phase::Off` and the round watch goes on), a
        // plain run with no goal claimed. Either way the run is no finished work whatever files it changed: it ends `stalled` and `ham resume`
        // continues it. The typed stop of the summary decides,
        // never the words of the detail or of the goal card: a refusal of the final files and a cancel no session answered read no summary
        // and keep their end.
        (None, DirectOutcome::StoppedOther) => match plan.goal_stop.as_ref() {
            Some(g) if GOAL_NO_PROGRESS_RULES.contains(&g.rule.as_str()) => Some(stalled(
                "no_progress",
                &no_progress_sentence(g, plan.rounds_clause.as_deref(), engine_name),
            )),
            // Issue 1324: the harness ended the loop after the engine called its goal-complete tool, because the round after the call did
            // not end completed with a message. The run delivered, so it stays `complete`; its reason is the stop the summary recorded,
            // which names the rule and how that round ended (its own error, its status, or no message).
            Some(g) if g.rule == UNFINISHED_CLAIM_RULE => Some(RunStop {
                status: GoalStatus::Complete,
                reason: stop_reason(UNFINISHED_CLAIM_CODE, &unfinished_claim_sentence(plan)),
                mode: ResumeMode::None,
            }),
            _ => None,
        },
        (Some(EndReason::RunEnded), _) | (None, _) => None,
    }
}

/// Issue 1151: the provider's text of a run the model provider stopped, for the run list: the detail of the label, at most
/// [`MAX_DIRECT_DETAIL_CHARS`] characters. `None` for every other end, so that the end's write of the search item takes off a text an
/// earlier end of the run left there.
fn provider_detail(reason: Option<&str>, detail: Option<&str>) -> Option<String> {
    reason
        .filter(|r| r.split_once(": ").map(|(code, _)| code) == Some("provider_error"))
        .and(detail)
        .map(|d| head_chars(d.trim(), MAX_DIRECT_DETAIL_CHARS).to_string())
        .filter(|d| !d.is_empty())
}

/// Issue 1151: the sentence of the reason of a run the model provider stopped. These are the harness's own words, never the provider's text,
/// which stays in the detail of the label (the continuation paragraph of a resumed run gives this sentence to the engine). A detail with the
/// engine's words for a response the content filter blocked adds that cause.
fn provider_stop_sentence(engine_name: &str, detail: Option<&str>) -> String {
    let sentence = format!("the model provider stopped the run before {engine_name} finished");
    if detail.is_some_and(|d| d.to_lowercase().contains("blocked by a content filter")) {
        format!("{sentence} (its content filter blocked a response)")
    } else {
        sentence
    }
}

/// Stops the machine of the Agent item's current session and nothing else: `StopRuntimeSession` (a session that is already gone is fine; any
/// other failure is an error, because a session that could not be stopped is still running Cline with live credentials), and for an Instances
/// session `DeleteCapacityProviderSession`, which ends the EC2 machine and its billing. Both steps are safe to repeat. The Agent item stays as
/// it is: `end_session` revokes it at the end of the run, `start-session` moves it to the next slice.
pub(crate) async fn stop_agent_machine<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    agent: &harness_protocol::store::AgentItem,
) -> Res<()>
where
    R: Sessions,
{
    if !agent.runtime_arn.is_empty() && !agent.runtime_session_id.is_empty() {
        deps.sessions
            .stop(
                &agent.runtime_arn,
                session_qualifier(agent.runtime_endpoint.as_deref()),
                &agent.runtime_session_id,
            )
            .await?;
    }
    if agent.compute.as_deref() == Some(Compute::Instances.word())
        && let Some(provider) = agent.capacity_provider_id.as_deref()
        && !agent.runtime_session_id.is_empty()
    {
        deps.sessions
            .delete_provider_session(provider, &agent.runtime_session_id)
            .await?;
    }
    Ok(())
}

/// Issue 1527: ends the session of a delivered run, but not one that still makes the test report: `add-report` ends that one. Its conversation
/// ended with the turn.
async fn end_unless_it_reports<S: Store, T, M, R: Sessions, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    plan: &crate::plan_delivery::PlannedDelivery,
) -> Res<()> {
    if !plan.report_follows {
        end_closed_session(deps, run_id).await?;
    }
    Ok(())
}

/// Issue 1527: stops the machine that still makes a report, for an op that needs it stopped before the next one or before the run ends blocked.
/// With `n`, an Agent item that names another session is left alone, so a late retry never stops the session that took over.
pub(crate) async fn stop_reporting<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: Option<u32>,
) -> Res<()>
where
    S: Store,
    R: Sessions,
{
    let agent = deps.store.get_agent(run_id, DIRECT_AGENT_ID).await?;
    match agent.filter(|a| a.report_open && n.is_none_or(|n| a.session_generation == Some(n))) {
        Some(agent) => stop_agent_machine(deps, &agent).await,
        None => Ok(()),
    }
}

/// Ends the run's session: first the run's messages are closed (`Store::close_messages`), then `StopRuntimeSession` (a session that is already gone is fine; any other failure is an error,
/// because a session that could not be stopped is still running Cline with live credentials), then the Agent item is
/// marked `stopped` with its credential binding revoked. Both steps are safe to repeat, so the op that calls this is too.
/// Returns whether the run has an Agent item at all.
pub(crate) async fn end_session<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
) -> Res<bool>
where
    S: Store,
    R: Sessions,
{
    // The run takes no more messages from here on, and what is open ends. Before the session stops, so none arrives while
    // it does; a message agentd holds in `dispatching` becomes `delivery-unknown`.
    deps.store.close_messages(run_id).await?;
    end_closed_session(deps, run_id).await
}

/// Issue 1510: [`end_session`] for an op after which nothing else stops the session (`mark-blocked`, the clean-up of an ended execution, a
/// start whose run is over): the session is stopped and its slot given back whatever the ledger answers. A close that failed is still the
/// op's error, so the op is asked again and the retry closes. `finalize` keeps the order of [`end_session`]: its last failure goes to
/// `mark-blocked`.
pub(crate) async fn end_session_first<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
) -> Res<bool>
where
    S: Store,
    R: Sessions,
{
    let closed = deps.store.close_messages(run_id).await;
    let stopped = end_closed_session(deps, run_id).await?;
    closed.map(|()| stopped)
}

/// [`end_session`] of a run whose messages are closed already.
pub(crate) async fn end_closed_session<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
) -> Res<bool>
where
    S: Store,
    R: Sessions,
{
    let Some(agent) = deps.store.get_agent(run_id, DIRECT_AGENT_ID).await? else {
        // A run that took an Instances slot and failed before its Agent item was written still holds the slot (the claim comes first).
        deps.store.release_instances_slot(run_id).await?;
        return Ok(false);
    };
    // An Instances session is its own EC2 machine in the stage's account. `StopRuntimeSession` stops only the agent inside it; the machine and its
    // disks (and their billing) end with `DeleteCapacityProviderSession`, so that call is part of ending the session. A session that is
    // already gone is fine; any other failure leaves the Agent item open and fails the op, so the machine's retry (or the reaper) repeats it.
    stop_agent_machine(deps, &agent).await?;
    // The run's id leaves the stage's set of active Instances sessions whatever the cap says now and whichever machine the Agent item records: the
    // claim was made under the cap of an earlier attempt or deploy, and an attempt that claimed and failed before its Agent item was written may have
    // been followed by one that chose the microVM. It is one DELETE of the run's own id, so a run that holds nothing changes nothing.
    deps.store.release_instances_slot(run_id).await?;
    deps.store.end_agent(run_id, DIRECT_AGENT_ID).await?;
    Ok(true)
}

/// Records the end of a run on its search item: the outcome label and the time. The index is derived data, so a failure is one
/// log line and never fails the end of a run; the answer says whether it was written.
pub(crate) async fn touch_index<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &harness_protocol::store::RunItem,
    outcome: Option<&str>,
    provider_detail: Option<&str>,
    at_ms: u64,
) -> bool
where
    S: Store,
{
    touch_index_end(deps, run, outcome, provider_detail, None, at_ms).await
}

/// Issue 1235: [`touch_index`] for an end that knows its outcome: beside the label it records the outcome word (`outcomeCode`) and the
/// goal loop's stop (`goalStop`), or takes an earlier stop off when this end has none. Issue 1362: the same for the model a run that
/// switched ended on and its switch count (`endedOnModelId`, `modelSwitches`).
pub(crate) async fn touch_index_end<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &harness_protocol::store::RunItem,
    outcome: Option<&str>,
    provider_detail: Option<&str>,
    code: Option<(
        DirectOutcome,
        Option<&harness_protocol::direct::DirectGoalStop>,
        Option<&crate::plan_delivery::EndedOn>,
    )>,
    at_ms: u64,
) -> bool
where
    S: Store,
{
    let at = dispatcher::items::rfc3339(at_ms / 1000);
    let (word, stop, ended_on) = match code {
        Some((o, stop, ended_on)) => (
            Some(o.as_str()),
            stop,
            ended_on.map(|e| (e.model_id.as_str(), e.switches)),
        ),
        None => (None, None, None),
    };
    let written = deps
        .store
        .touch_run_index_ended_on(run, outcome, &at, provider_detail, word, stop, ended_on)
        .await;
    if let Err(e) = &written {
        println!(
            "{}",
            serde_json::json!({ "warning": "run-index", "runId": run.run_id, "reason": e.to_string() })
        );
    }
    written.is_ok()
}

/// Issue 1157: the files a run was started with that `ham` uploaded (`runs/<run>/input/upload/`) leave the bucket at the run's end, unless
/// its start asked to keep them (`keepUploads`, the start switch `--keep-uploads`). No session of the run starts after an end, and neither
/// a retry nor a resume can bring the files to a new run. Each one is a delete: the bucket keeps versions, so the bytes go when its rule
/// removes the earlier version (30 days). Like the index, this never fails the end of a run: a failure is one log line, and a stored
/// request that cannot be read keeps the files. The answer says whether there was no such failure (issue 1515).
pub(crate) async fn remove_uploads<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &harness_protocol::store::RunItem,
) -> bool
where
    B: Blobs,
{
    if !run.uploads.is_some_and(|n| n > 0) {
        return true;
    }
    let warn = |reason: String| {
        println!(
            "{}",
            serde_json::json!({ "warning": "run-uploads", "runId": run.run_id, "reason": reason })
        );
    };
    let (keep, why) = uploads_stay(
        deps.blobs
            .get(&harness_protocol::store::s3::request_key(&run.run_id))
            .await,
    );
    let mut worked = why.is_none();
    if let Some(w) = why {
        warn(w);
    }
    if keep {
        return worked;
    }
    let prefix = harness_protocol::store::s3::upload_prefix(&run.run_id);
    let mut after: Option<String> = None;
    loop {
        let page = match deps.blobs.list(&prefix, after.as_deref(), 1000).await {
            Ok(p) => p,
            Err(e) => {
                warn(format!("the uploads cannot be listed: {e}"));
                return false;
            }
        };
        after = page.objects.last().map(|o| o.key.clone());
        for o in &page.objects {
            if let Err(e) = deps.blobs.delete(&o.key).await {
                warn(format!("{} could not be deleted: {e}", o.key));
                worked = false;
            }
        }
        if !page.truncated || after.is_none() {
            break;
        }
    }
    worked
}

/// Issue 1157: whether a run's uploads stay at its end, from the read of its stored request (`request.json`): `true` when the request
/// asks to keep them (`keepUploads: true`), and also when the request is missing or cannot be read, with the words of the log line that
/// says so.
pub fn uploads_stay(stored: Res<Option<Vec<u8>>>) -> (bool, Option<String>) {
    match stored {
        Ok(Some(body)) => {
            match serde_json::from_slice::<harness_protocol::api::v1::StartDirectRunRequest>(&body)
            {
                Ok(r) => (r.keep_uploads == Some(true), None),
                Err(e) => (
                    true,
                    Some(format!(
                        "the stored request cannot be read, so the uploads stay: {e}"
                    )),
                ),
            }
        }
        Ok(None) => (
            true,
            Some("the stored request is missing, so the uploads stay".to_string()),
        ),
        Err(e) => (
            true,
            Some(format!(
                "the stored request cannot be read, so the uploads stay: {e}"
            )),
        ),
    }
}

/// What a delivered zip holds that a repository would have refused, in the words the user reads on the run card. The bundle
/// validator reports a workflow file and a root build specification under `findings` when the run delivers a zip alone; one sentence for
/// each kind says that the zip holds it and when it would run. One path is named and the rest are counted. `None` without such a finding
/// (an answer of an earlier validator has none). The words are `harness_protocol::direct::zip_holds`, which the packager uses for the
/// same sentence in EVIDENCE.md. Issue 864: the sentence of [`held_back_sentence`] on what the head keeps under `.ham/held-back/`
/// (the validator's `held-back` findings) follows, for a pull request and for a zip; an answer without such a finding is unchanged.
/// Issue 864, its review: `pr_opened` says whether a pull request was opened (no `prFailure`, no `noPrReason`); the held-back sentence names
/// the pull request's branch only then, and the zip otherwise ([`HeldBackIn`]): with no pull request the branch may not exist (a failed push, or
/// `noPrReason`: the run left the repository unchanged and `harness/<runId>` is never pushed), while the zip is packaged on both paths.
fn zip_notice(validated: &Value, pr_opened: bool) -> Option<String> {
    let findings = validated.get("findings").and_then(Value::as_array)?;
    let detail_has = |f: &Value, words: &str| {
        f.get("detail")
            .and_then(Value::as_str)
            .is_some_and(|d| d.contains(words))
    };
    let paths_where = |rule: &str, keep: &dyn Fn(&Value) -> bool| -> Vec<String> {
        findings
            .iter()
            .filter(|f| f.get("rule").and_then(Value::as_str) == Some(rule) && keep(f))
            .filter_map(|f| f.get("path").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    };
    let paths = |rule: &str| paths_where(rule, &|_| true);
    // Issue 864: what the head keeps under `.ham/held-back/`, last; the finding's detail says which delivery it is (the validator knows the
    // target). Issue 864, its review: the validator names at most `MOST_NAMES` files and then gives one row without a path whose detail opens
    // with the count of the rest, so the count here is the named rows plus that number.
    let is_held = |f: &Value| f.get("rule").and_then(Value::as_str) == Some("held-back");
    let held = paths("held-back");
    let rest: usize = findings
        .iter()
        .filter(|f| is_held(f) && f.get("path").and_then(Value::as_str).is_none())
        .filter_map(|f| f.get("detail").and_then(Value::as_str))
        .filter_map(|d| d.split_whitespace().next()?.parse::<usize>().ok())
        .sum();
    let place = if findings
        .iter()
        .any(|f| is_held(f) && detail_has(f, "the delivered branch keeps"))
    {
        if pr_opened {
            HeldBackIn::PullRequest
        } else {
            HeldBackIn::Zip
        }
    } else {
        HeldBackIn::Zip
    };
    let held = held
        .first()
        .map(|first| held_back_sentence(first, held.len().saturating_add(rest), place));
    let with_held = |notice: Option<String>| match (notice, held.clone()) {
        (Some(n), Some(h)) => Some(format!("{n} {h}")),
        (n, h) => n.or(h),
    };
    // Issue 1319: a pull request that took workflow files reports them as findings too, in its own words, and (its review) one it removes.
    // Issue 864: only a workflow-file finding is read so.
    let workflow = |f: &Value| f.get("rule").and_then(Value::as_str) == Some("workflow-file");
    let holds = |f: &Value| detail_has(f, "the pull request holds it");
    let removes = |f: &Value| detail_has(f, "the pull request removes it");
    if findings
        .iter()
        .any(|f| workflow(f) && (holds(f) || removes(f)))
    {
        return with_held(harness_protocol::direct::pull_request_workflows(
            &paths_where("workflow-file", &holds),
            &paths_where("workflow-file", &removes),
        ));
    }
    with_held(harness_protocol::direct::zip_holds(
        &paths("workflow-file"),
        &paths("buildspec"),
    ))
}

/// Issue 864 (points C3 and P3): the sentence of the run card on what the head keeps under `.ham/held-back/`, read from the bundle
/// validator's `held-back` findings (`paths`, in path order). One path is named (`harness_protocol::direct::shown_path`) and the rest are
/// counted; `pull_request` picks the words of a pull request that opened, else the zip's. `None` without a path. [`held_back_sentence`]
/// gives the words for a count that the paths alone do not hold.
pub fn held_back_notice(paths: &[String], pull_request: bool) -> Option<String> {
    let place = if pull_request {
        HeldBackIn::PullRequest
    } else {
        HeldBackIn::Zip
    };
    Some(held_back_sentence(paths.first()?, paths.len(), place))
}

/// Where the files under `.ham/held-back/` that the run card names are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldBackIn {
    /// A delivery to a repository whose pull request opened: the pull request's branch.
    PullRequest,
    /// A zip: a zip run, and a delivery to a repository whose pull request did not open (`prFailure`, `noPrReason`), where the branch may not
    /// exist and the zip holds the files.
    Zip,
}

/// The held-back sentence for `count` files of which `first` is the first. The words say what the delivery holds, never that this run
/// held a file back: the head can hold files an earlier run kept there. They never name the pull request
/// description: push-pr leaves its section out when its scan flags it or it would pass CodeCommit's limit, and its answer does not say so,
/// so a sentence that named it could be false (the same review).
pub fn held_back_sentence(first: &str, count: usize, place: HeldBackIn) -> String {
    let first = harness_protocol::direct::shown_path(first);
    let folder = harness_protocol::direct::HELD_BACK_FOLDER;
    let what = match place {
        HeldBackIn::PullRequest => "The branch holds",
        HeldBackIn::Zip => "The zip holds",
    };
    let files = match count {
        0 | 1 => format!("a file under {folder} ({first})"),
        n => format!("{n} files under {folder} ({first} and {} more)", n - 1),
    };
    format!("{what} {files}, where changes held back from a delivery are kept.")
}

/// Issue 1340: the sentence of a delivery after a secret repair (`export` of the validator's answer): [`rewritten_notice`] when the run's
/// commits were kept (`kind: rewritten`), else [`flattened_notice`]. `None` for every other delivery. It never names a finding.
pub fn delivery_notice(validated: &Value) -> Option<String> {
    match validated
        .get("export")
        .and_then(|e| e.get("kind"))
        .and_then(Value::as_str)
    {
        Some("rewritten") => rewritten_notice(validated),
        _ => flattened_notice(validated),
    }
}

/// Issue 1340: the sentence of a delivery whose commits the bundle validator kept: how many commits, how many flagged strings it
/// replaced with `REDACTED` in how many commits, the base (none: the empty tree), the new tip and the head whose tree the tip holds.
fn rewritten_notice(validated: &Value) -> Option<String> {
    let export = validated.get("export")?;
    let tip = export.get("headSha").and_then(Value::as_str)?;
    let head = export
        .get("sourceHeadSha")
        .and_then(Value::as_str)
        .unwrap_or("the run's head");
    let kept = export
        .get("commits")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let count = |member: &str| export.get(member).and_then(Value::as_u64).unwrap_or(0);
    let plural = |n: u64, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let on = match export.get("baseSha").and_then(Value::as_str) {
        Some(base) => format!("on {base}"),
        None => "from the empty tree".to_string(),
    };
    Some(format!(
        "The harness kept the run's {}: it replaced {} the secret scan flagged in {} with REDACTED and delivered them in order {on} as {tip}, scanned again; their tree is the tree of {head}.",
        plural(kept as u64, "commit", "commits"),
        plural(count("replaced"), "string", "strings"),
        plural(count("changedCommits"), "earlier commit", "earlier commits"),
    ))
}

/// Issue 470: the sentence of a delivery whose history the bundle validator flattened (`export` of its answer): the export is one commit,
/// whose only parent the sentence names for a pull request (none for a zip), with the export commit and the SHA-256 of its bundle. `None`
/// for every other delivery. It never names a finding. Issue 1340: it ends with why the run's commits were not kept, when the record
/// names a reason.
fn flattened_notice(validated: &Value) -> Option<String> {
    let export = validated.get("export")?;
    let head = export.get("headSha").and_then(Value::as_str)?;
    let digest = export.get("bundleSha256").and_then(Value::as_str)?;
    let source = export
        .get("sourceHeadSha")
        .and_then(Value::as_str)
        .unwrap_or("the run's head");
    let on = match export.get("baseSha").and_then(Value::as_str) {
        Some(base) => format!("one commit {head} whose only parent is the verified base {base}"),
        None => format!("one root commit {head}"),
    };
    // Issue 1223 (first review, finding 15): a run whose judged range held merge commits is told that the export keeps none of their
    // ancestry; the words say that the range can include earlier runs' merges.
    let merged = match export.get("merges").and_then(Value::as_u64) {
        Some(n) if n > 0 => format!(" {}", merge_sentence(n)),
        _ => String::new(),
    };
    let why = match export.get("historyNotKept").and_then(Value::as_str) {
        Some(word) => format!(" {}", reason_sentence(word)),
        None => String::new(),
    };
    Some(format!(
        "The harness flattened the run's history: it delivered the final tree of {source} as {on} (bundle SHA-256 {digest}), scanned again; the earlier commits stay in the run's snapshot.{merged}{why}"
    ))
}

/// Issue 1226 (F2): the most fields [`left_out_notice`] names, and the most characters of each.
const LEFT_OUT_FIELDS: usize = 4;
const LEFT_OUT_FIELD_CHARS: usize = 60;

/// Issue 1226 (F2): the sentence of `run.completed` that says the harness left flagged text out of what was delivered, from the
/// `leftOut` members of push-pr's answer (`pr_out.pr.leftOut`) and the packager's (`packaged.leftOut`): the count of the places and the
/// fields they were in, never a value. A message or a test's output that held a real credential would otherwise be left out only inside
/// the pull request and the zip, and the run would end complete with nothing on its card. `None` when neither answer left anything out.
pub fn left_out_notice(packaged: &Value, pr_out: &Value) -> Option<String> {
    let mut count: u64 = 0;
    let mut fields: Vec<String> = Vec::new();
    for member in [
        pr_out.get("pr").and_then(|p| p.get("leftOut")),
        packaged.get("leftOut"),
    ]
    .into_iter()
    .flatten()
    {
        let Some(n) = member
            .get("count")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
        else {
            continue;
        };
        count = count.saturating_add(n);
        for f in member
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let f: String = f
                .chars()
                .filter(|c| !c.is_control())
                .take(LEFT_OUT_FIELD_CHARS)
                .collect();
            if !f.is_empty() && !fields.contains(&f) {
                fields.push(f);
            }
        }
    }
    if count == 0 {
        return None;
    }
    let places = if count == 1 {
        "1 place".to_string()
    } else {
        format!("{count} places")
    };
    let more = fields.len().saturating_sub(LEFT_OUT_FIELDS);
    fields.truncate(LEFT_OUT_FIELDS);
    let mut named = fields.join(", ");
    if more > 0 {
        named.push_str(&format!(" and {more} more"));
    }
    let r#in = if named.is_empty() {
        String::new()
    } else {
        format!(" in {named}")
    };
    Some(format!(
        "The harness left out {places} of text that its secret scan flagged{in}, so the flagged text did not leave with the delivery; the run's events and its record in the stage's bucket still hold it. If one held a real credential, rotate it.",
        r#in = r#in
    ))
}

/// Adds `part` to the `lead` of a detail so that the text reads as sentences. After a part that ends a sentence (a period, an
/// exclamation mark or a question mark) the next one follows after one space, and a fragment of the harness's own (`own`: the note
/// about the test report, the sentence about the sessions, why there is no pull request) begins with a capital letter. After any other
/// part the joiner is "; " and the part stays as it is. A sentence end is never followed by a semicolon.
fn push_part(lead: &mut String, part: &str, own: bool) {
    if lead.is_empty() {
        lead.push_str(part);
        return;
    }
    if !lead.ends_with(['.', '!', '?']) {
        lead.push_str("; ");
        lead.push_str(part);
        return;
    }
    lead.push(' ');
    let mut rest = part.chars();
    match rest.next() {
        Some(first) if own => {
            lead.extend(first.to_uppercase());
            lead.push_str(rest.as_str());
        }
        _ => lead.push_str(part),
    }
}

/// `parts` joined by the rule of [`push_part`], none of them a fragment of the harness's own: one space after a part that
/// ends a sentence, "; " after any other. For a text that was joined with "; " throughout,
/// `join_parts(text.split("; "))` is the same text with no sentence end followed by a semicolon.
pub(crate) fn join_parts<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut joined = String::new();
    for part in parts {
        push_part(&mut joined, part, false);
    }
    joined
}

/// Whether the label rule (`DirectOutcome::label_for`) finds the end of the first sentence of `stop`, a detail that begins with
/// [`HARNESS_STOP_PREFIX`], when more text follows it: the rule ends the reason at a period followed by a space.
fn first_sentence_ends(stop: &str) -> bool {
    stop.ends_with('.') || stop.contains(". ")
}

/// The first `n` characters of `s`, cut at a word: when the cut would fall inside a word (a letter or digit on both sides of
/// it), the head ends at the last white space before that word, and a comma, semicolon or colon left at its end is dropped. A head with
/// no white space to fall back on is cut at the character, as [`head_chars`] cuts.
fn head_at_word(s: &str, n: usize) -> &str {
    let head = head_chars(s, n);
    let next = s[head.len()..].chars().next();
    let inside = next.is_some_and(char::is_alphanumeric)
        && head.chars().next_back().is_some_and(char::is_alphanumeric);
    if !inside {
        return head;
    }
    match head.rfind(char::is_whitespace) {
        Some(i) => head[..i].trim_end_matches([',', ';', ':', ' ']),
        None => head,
    }
}

/// What the packager found when it compared a delivered copy of the work tree with the engine's last commit, read from the
/// member `copyDiffers` of its answer (`delivery::copy_differs::CopyAnswer`). The member stands beside the members of the
/// `delivery.ready` payload and is no part of it.
#[derive(Debug, PartialEq, Eq)]
enum CopyNotice {
    /// The comparison could not be made.
    Unknown,
    /// The copy was compared with a commit.
    Compared {
        /// The first seven characters of that commit's id.
        commit: String,
        /// Whether it is the engine's last commit; `false` when the engine made none, and it is the commit the run started from.
        engine_commit: bool,
        /// How many files of the copy differ from it: every one.
        count: u64,
        /// The first of them in path order, each as a path is shown (`shown_path`).
        names: Vec<String>,
    },
}

impl CopyNotice {
    /// The member of `packaged`. `None` without one (the answer of an earlier packager, and of every run that is delivered from its
    /// final bundle) and for one that does not read as this op knows it: the detail then says what it said before.
    fn read(packaged: &Value) -> Option<Self> {
        let member = packaged.get("copyDiffers")?;
        match member.get("state").and_then(Value::as_str)? {
            "unknown" => Some(CopyNotice::Unknown),
            "done" => {
                let commit = member
                    .get("commit")
                    .and_then(Value::as_str)
                    .filter(|c| sha_ok(c))?;
                let engine_commit = member.get("engineCommit").and_then(Value::as_bool)?;
                let count = member.get("count").and_then(Value::as_u64)?;
                let names: Vec<String> = match member.get("names") {
                    None => Vec::new(),
                    Some(list) => list
                        .as_array()?
                        .iter()
                        .map(|name| name.as_str().map(shown_path))
                        .collect::<Option<_>>()?,
                };
                (names.len() as u64 <= count).then(|| CopyNotice::Compared {
                    commit: commit[..7].to_string(),
                    engine_commit,
                    count,
                    names,
                })
            }
            _ => None,
        }
    }

    /// The one sentence of the detail, in at most `room` characters: the count, which is exact, then as many of the first names as the
    /// room holds, how many more there are, and where the list stands. `engine` is the display name of the run's engine. `None` when the
    /// sentence without a name is longer than `room`: it is never cut.
    fn sentence(&self, engine: &str, room: usize) -> Option<String> {
        const LIST: &str = "(the list is in EVIDENCE.md of the zip)";
        let fits = |s: String| (s.chars().count() <= room).then_some(s);
        let (commit, engine_commit, count, names) = match self {
            CopyNotice::Unknown => {
                return fits(format!(
                    "Which files of this copy differ from {engine}'s last commit could not be read."
                ));
            }
            CopyNotice::Compared {
                commit,
                engine_commit,
                count,
                names,
            } => (commit, *engine_commit, *count, names),
        };
        if count == 0 {
            return fits(if engine_commit {
                format!("This copy equals {engine}'s last commit {commit}.")
            } else {
                format!(
                    "{engine} made no commit, and this copy equals the commit the run started from, {commit}."
                )
            });
        }
        let (files, differ) = if count == 1 {
            ("file", "differs")
        } else {
            ("files", "differ")
        };
        let head = if engine_commit {
            format!("{count} {files} of this copy {differ} from {engine}'s last commit {commit}")
        } else {
            format!(
                "{engine} made no commit; {count} {files} of this copy {differ} from the commit the run started from, {commit}"
            )
        };
        // The most names that fit, down to none.
        (0..=names.len()).rev().find_map(|shown| {
            if shown == 0 {
                return fits(format!("{head} {LIST}."));
            }
            let more = match count - shown as u64 {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            fits(format!(
                "{head}: {}{more} {LIST}.",
                names[..shown].join(", ")
            ))
        })
    }
}

/// The parts of the detail of `run.completed` before the limit of a detail is applied to them ([`fit_detail`]).
struct DetailParts {
    /// Everything but the notice, joined as sentences.
    lead: String,
    /// What the zip holds that a repository would have refused: it comes last and is kept whole.
    notice: Option<String>,
}

/// The parts of the detail of `run.completed`: a fault of the test report's storage, Cline's specifics, how many sessions the run used, then why no
/// pull request was opened, then what the zip holds that a repository would have refused. The parts are joined as sentences.
/// `copy` is the sentence about a delivered copy of the work tree: it stands directly behind the plan's
/// detail, whose last sentence says that the work is a copy.
///
/// The label of the event is the plan's, and a reader checks it against this detail (`label == outcome.label_for(detail)`). So a
/// stop by the harness leads the detail, as it leads the plan's, and its first sentence is closed with a period when more text follows:
/// the label rule then reads the same reason from this detail as from the plan's.
fn detail_parts(input: &FinalizeInput<'_>, copy: Option<&str>) -> DetailParts {
    let text = |t: &'_ Option<String>| -> Option<String> {
        t.as_deref()
            .map(str::trim_end)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };
    let note = text(&input.plan.report_note);
    let detail = text(&input.plan.detail);
    // A run that renewed its session says how many sessions it used. The sessions that were invoked; a plan made before
    // that count existed counts its slices.
    let sessions = input.plan.sessions.unwrap_or(input.plan.slice);
    let sessions = (sessions > 1).then(|| format!("The run used {sessions} sessions."));
    let pull_request = match (input.pr_failure, &input.plan.no_pr_reason) {
        (Some(f), _) => Some(format!("pull request not opened: {}", failure_reason(f))),
        (None, Some(r)) => Some(format!("no pull request: {r}")),
        (None, None) => None,
    };
    let notice = match (
        zip_notice(input.validated, pull_request.is_none()),
        delivery_notice(input.validated),
    ) {
        (Some(z), Some(f)) => Some(format!("{f} {z}")),
        (z, f) => f.or(z),
    };
    // Issue 1226 (F2): what the scan of the outgoing texts left out is the harness's own word about the delivery too, kept whole. It
    // leads the notice: a notice past the limit of a detail keeps its start, and this sentence tells the user to rotate a credential.
    let notice = match (left_out_notice(input.packaged, input.pr_out), notice) {
        (Some(l), Some(n)) => Some(format!("{l} {n}")),
        (l, n) => l.or(n),
    };
    let mut lead = String::new();
    match &detail {
        Some(stop) if stop.starts_with(HARNESS_STOP_PREFIX) => {
            // The note about the test report and the notice are the harness's own words about a fault and about the delivery: both are
            // kept whole, and a long detail gives way to them.
            let kept: usize = [&note, &notice]
                .into_iter()
                .flatten()
                .map(|t| t.chars().count() + 2)
                .sum();
            let stop = head_at_word(stop, MAX_DIRECT_DETAIL_CHARS.saturating_sub(kept)).trim_end();
            lead.push_str(stop);
            let more = note.is_some()
                || sessions.is_some()
                || pull_request.is_some()
                || notice.is_some()
                || copy.is_some();
            if more && !first_sentence_ends(stop) {
                lead.push('.');
            }
            if let Some(c) = copy {
                push_part(&mut lead, c, true);
            }
            if let Some(n) = &note {
                push_part(&mut lead, n, true);
            }
        }
        _ => {
            // A fault of the test report's storage comes first: a harness fault must not be cut off by a long detail of Cline's.
            if let Some(n) = &note {
                push_part(&mut lead, n, true);
            }
            if let Some(d) = &detail {
                push_part(&mut lead, d, false);
            }
            if let Some(c) = copy {
                push_part(&mut lead, c, true);
            }
        }
    }
    for part in [&sessions, &pull_request].into_iter().flatten() {
        push_part(&mut lead, part, true);
    }
    DetailParts { lead, notice }
}

/// The detail from its parts, inside the limit of a detail (`MAX_DIRECT_DETAIL_CHARS`).
fn fit_detail(parts: DetailParts) -> Option<String> {
    let DetailParts { lead, notice } = parts;
    let lead = (!lead.is_empty()).then_some(lead);
    let Some(notice) = notice else {
        return lead.map(|l| {
            head_chars(&l, MAX_DIRECT_DETAIL_CHARS)
                .trim_end()
                .to_string()
        });
    };
    // The notice is the harness's own sentence about the delivery and is kept whole: the text before it gives way, at a word. It comes
    // last, because the label reads the start of the detail.
    let room = MAX_DIRECT_DETAIL_CHARS.saturating_sub(notice.chars().count() + 2);
    let lead = lead
        .map(|l| head_at_word(&l, room).trim_end().to_string())
        .filter(|l| !l.is_empty());
    let whole = match lead {
        Some(l) if l.ends_with(['.', '!', '?']) => format!("{l} {notice}"),
        Some(l) => format!("{l}. {notice}"),
        None => notice,
    };
    Some(head_chars(&whole, MAX_DIRECT_DETAIL_CHARS).to_string())
}

/// The detail of `run.completed` ([`detail_parts`], [`fit_detail`]). `engine` is the display name of the run's engine.
///
/// A run that is delivered from a saved copy of the work tree gets one sentence more, when the packager's answer says what the
/// copy holds beyond the engine's last commit ([`CopyNotice`]). The sentence takes the room that the limit of a detail leaves once
/// every other part has its place: the count is always whole, the names are as many of the first as fit, and a sentence that has no
/// room even without a name is left out. No other part of the detail is cut or moved out by it, so a detail without the sentence is
/// the detail of before. EVIDENCE.md of the zip names the files whatever the card has room for.
fn completed_detail(input: &FinalizeInput<'_>, engine: &str) -> Option<String> {
    let plain = || fit_detail(detail_parts(input, None));
    if input.plan.head_source != Some(HeadSource::Snapshot) {
        return plain();
    }
    let Some(copy) = CopyNotice::read(input.packaged) else {
        return plain();
    };
    // What every other part and the joiners take, measured with a sentence of one character in the place of the real one.
    let probe = detail_parts(input, Some("0"));
    let taken =
        probe.lead.chars().count() - 1 + probe.notice.as_ref().map_or(0, |n| n.chars().count() + 2);
    match copy.sentence(engine, MAX_DIRECT_DETAIL_CHARS.saturating_sub(taken)) {
        Some(sentence) => fit_detail(detail_parts(input, Some(&sentence))),
        None => plain(),
    }
}

/// Issue 1205: the payload of the `run.completed` event `finalize` has just written, as [`Store::run_completed`] reads it back.
fn completed_payload(
    e: &harness_protocol::envelope::Envelope,
) -> Option<harness_protocol::orchestration::RunCompletedPayload> {
    match &e.payload {
        harness_protocol::envelope::Payload::Inline { value } => {
            serde_json::from_value(value.clone()).ok()
        }
        harness_protocol::envelope::Payload::ClaimCheck { .. } => None,
    }
}

/// The `run.completed` event of a run that ends in status `to`, with `named` as its observations. Issue 1235: it carries the goal loop's stop
/// of the plan, beside the outcome, the label and the detail.
fn completed_event(
    input: &FinalizeInput<'_>,
    to: GoalStatus,
    engine: Engine,
    named: Vec<harness_protocol::direct::DirectObservation>,
) -> harness_protocol::envelope::Envelope {
    events::run_completed_with_stop(
        input.run_id,
        input.plan.planned_at_ms,
        to,
        input.plan.outcome,
        input.plan.label.clone(),
        completed_detail(input, engine.display_name()),
        named,
        input.plan.goal_stop.clone(),
    )
}

/// Tries of [`last_event`] against writers that change the Run item between its read and its write.
const LAST_EVENT_ATTEMPTS: u32 = 8;

/// Issue 1515: what [`last_event`] found or wrote.
enum Last {
    /// The run has its one last event. `ours`: this call wrote it.
    Told {
        end: Box<RunCompletedPayload>,
        ours: bool,
    },
    /// Another op moved the run to another status first: nothing was written.
    Moved(Box<RunItem>),
}

/// Issue 1515: the one writer of `run.completed`. The run gets `event` only while it is in `status` and has none. Two ops that overlap both read
/// the Run item first and look for the event after it; the write holds the version that was read and raises it, so the second one is refused,
/// reads again and finds the event of the first, or another status.
async fn last_event<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    status: GoalStatus,
    event: &Envelope,
) -> Res<Last>
where
    S: Store,
{
    for _ in 0..LAST_EVENT_ATTEMPTS {
        let run = run_item(deps, run_id).await?;
        if run.status != status {
            return Ok(Last::Moved(Box::new(run)));
        }
        if let Some(end) = deps.store.run_completed(run_id).await? {
            return Ok(Last::Told {
                end: Box::new(end),
                ours: false,
            });
        }
        if deps.store.put_last_event(&run, event).await?
            && let Some(end) = completed_payload(event)
        {
            return Ok(Last::Told {
                end: Box::new(end),
                ours: true,
            });
        }
    }
    Err(RunSessionError::Conflict(format!(
        "run {run_id} changed under {LAST_EVENT_ATTEMPTS} attempts to write its last event"
    )))
}

async fn run_item<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, run_id: &str) -> Res<RunItem>
where
    S: Store,
{
    let run = deps.store.get_run(run_id).await?;
    run.ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))
}

/// `runs/<run>/slices/run-end.json` (issue 1515): the steps behind the run's last event all worked. Written once, after the last of them; an op
/// that finds the last event and no such record does them again.
pub fn run_end_key(run_id: &str) -> String {
    format!("runs/{run_id}/slices/run-end.json")
}

/// Issue 1515: whether the steps behind the last event still have to be done. A bucket that cannot answer says yes: a repeat changes nothing.
pub(crate) async fn steps_owed<B: Blobs>(blobs: &B, run_id: &str) -> bool {
    !blobs.exists(&run_end_key(run_id)).await.unwrap_or(false)
}

/// Writes the record of [`run_end_key`] when every step `worked`. A write that fails is one log line: the next op repeats the steps.
pub(crate) async fn steps_done<B: Blobs>(blobs: &B, run_id: &str, worked: bool) {
    if !worked {
        return;
    }
    let body = serde_json::json!({"schemaVersion": 1, "runId": run_id}).to_string();
    let key = run_end_key(run_id);
    if let Err(e) = blobs.put_if_absent(&key, body.as_bytes()).await {
        println!(
            "{}",
            serde_json::json!({"warning": "run-end-record", "runId": run_id, "reason": e.to_string()})
        );
    }
}

/// What the run list keeps of an end beside the members of its last event.
struct Listed {
    provider_detail: Option<String>,
    ended_on: Option<crate::plan_delivery::EndedOn>,
    at_ms: u64,
}

/// The steps behind the last event `end` that may come before the session is stopped (issue 1515): the runs that wait for this one, its entry in
/// the run list and its uploaded files. None of them fails the op; the answer is whether all worked. Each is safe to repeat: a waiting run
/// is started by one conditional write (`Store::launch_held`), the entry of the run list is set to the same values, and a deleted file is no
/// longer listed.
async fn steps_behind<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &RunItem,
    end: &RunCompletedPayload,
    listed: &Listed,
) -> bool
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    // Issue 1205: the runs held with `--after` this run start now, by the hold's own decision and write, not at their hold's next look. A
    // waiter the wake did not start is left to its hold. A run that delivered nothing wakes nobody: the hold's look says why. Boxed: a wake can
    // end a waiting run here.
    let mut worked = true;
    if end.status.is_some_and(GoalStatus::is_delivered) {
        worked = Box::pin(crate::hold::wake_waiters(deps, run, Some(end))).await;
    }
    worked &= touch_index_end(
        deps,
        run,
        end.label.as_deref(),
        listed.provider_detail.as_deref(),
        end.outcome
            .map(|o| (o, end.goal_stop.as_ref(), listed.ended_on.as_ref())),
        listed.at_ms,
    )
    .await;
    worked & remove_uploads(deps, run).await
}

/// The last step behind the last event, once the session is stopped: the conversation can be searched; a repeat writes the same item. Then
/// the record that all of them worked.
async fn steps_after_the_stop<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    worked: bool,
) where
    S: Store,
    B: Blobs,
{
    let indexed = crate::index::best_effort(deps, run_id).await;
    steps_done(&deps.blobs, run_id, worked && indexed.outcome != "failed").await;
}

/// What an op that finds a run at its end knows of its delivery: the state of the machine, or what is stored.
struct Known {
    plan: Option<PlannedDelivery>,
    validated: Value,
    packaged: Value,
    pr_link: Value,
    pr_out: Value,
    pr_failure: Option<StatesFailure>,
    listed: Listed,
}

impl Known {
    /// The state of the machine holds what `finalize` was given.
    fn of_state(state: &Value, engine: Engine) -> Option<Self> {
        let of = |name: &str| state.get(name).cloned().unwrap_or_default();
        let result = |name: &str| of(name).get("result").cloned().unwrap_or_default();
        let plan = serde_json::from_value::<PlannedDelivery>(result("plan")).ok()?;
        let listed = listed_of(&plan, engine);
        Some(Self {
            validated: result("validated"),
            packaged: result("packaged"),
            pr_link: of("prLink"),
            pr_out: of("prOut"),
            pr_failure: StatesFailure::of_push_pr(
                serde_json::from_value(of("prFailure")).ok(),
                &of("prOut"),
            ),
            plan: Some(plan),
            listed,
        })
    }

    /// Issue 1515: without that state (the clean-up of an ended execution): the stored decision of `plan-delivery` and the Run item, which names
    /// why the run has no pull request. `now_ms` dates an end of which nothing is stored. A bucket that cannot answer is an error: the op is
    /// asked again, and an end without its outcome is not written for good.
    async fn stored<B: Blobs>(blobs: &B, run: &RunItem, now_ms: u64) -> Res<Self> {
        let key = harness_protocol::direct::s3::evidence_key(&run.run_id);
        let bytes = blobs.get(&key).await?;
        let file = bytes
            .as_deref()
            .and_then(|b| serde_json::from_slice::<EvidenceFile>(b).ok())
            .filter(|e| e.run_id == run.run_id);
        let plan = file.as_ref().map(EvidenceFile::known_plan);
        let detail = plan.as_ref().and_then(|p| p.detail.as_deref());
        Ok(Self {
            validated: Value::Null,
            packaged: Value::Null,
            pr_link: Value::Null,
            pr_out: Value::Null,
            pr_failure: run.delivery_problem.as_ref().map(|p| StatesFailure {
                error: None,
                cause: Some(p.reason.clone()),
            }),
            listed: Listed {
                provider_detail: provider_detail(run.status_reason.as_deref(), detail),
                ended_on: plan.as_ref().and_then(|p| p.ended_on.clone()),
                at_ms: bytes
                    .as_deref()
                    .and_then(planned_at_ms_of)
                    .unwrap_or(now_ms),
            },
            plan,
        })
    }

    /// The last event of `run` with `named` as observations; without a plan it says the status alone.
    fn completed(&self, run: &RunItem, named: Vec<DirectObservation>) -> Envelope {
        let Some(plan) = &self.plan else {
            return events::run_completed_unknown(
                &run.run_id,
                self.listed.at_ms,
                run.status,
                named,
            );
        };
        let input = FinalizeInput {
            run_id: &run.run_id,
            plan,
            validated: &self.validated,
            packaged: &self.packaged,
            pr_link: &self.pr_link,
            pr_out: &self.pr_out,
            pr_failure: self.pr_failure.as_ref(),
        };
        completed_event(&input, run.status, Engine::or_default(run.engine), named)
    }
}

fn listed_of(plan: &PlannedDelivery, engine: Engine) -> Listed {
    let stop = run_stop(plan, engine.display_name());
    let reason = stop.as_ref().map(|s| s.reason.as_str());
    Listed {
        provider_detail: provider_detail(reason, plan.detail.as_deref()),
        ended_on: plan.ended_on.clone(),
        at_ms: plan.planned_at_ms,
    }
}

/// Issues 1510 and 1515: does what is left of the end of a run whose status is its end already (delivered, or blocked with its last event): for
/// `mark-blocked`, with the `state` of the machine, and for the clean-up, without one. The session is stopped first, whatever the ledger answers.
/// A run without its last event gets it, since a client and the runs that wait for this one wait for it; the steps behind it follow when no
/// op did all of them. A close or a stop that failed fails the op at the end, so it is asked again. The event itself does not wait for the ledger:
/// when the close or the read of the messages failed, it can lack the names of messages that no engine got, and it stays so, since it is written
/// once; `ham say <runId> --status` lists them. Returns whether the run has an Agent item.
pub(crate) async fn finish_end<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &RunItem,
    state: &Value,
    now_ms: u64,
) -> Res<bool>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let run_id = run.run_id.as_str();
    let closed = deps.store.close_messages(run_id).await;
    let stopped = end_closed_session(deps, run_id).await;
    let known = match Known::of_state(state, Engine::or_default(run.engine)) {
        Some(known) => known,
        None => Known::stored(&deps.blobs, run, now_ms).await?,
    };
    let named = known.plan.as_ref().map(|p| p.observations.clone());
    let named =
        crate::messages::not_delivered(&deps.store, run_id, named.unwrap_or_default()).await;
    let completed = known.completed(run, named);
    // `Moved`: the user's cancel cleared a blocked run meanwhile, which is an end of its own.
    if let Last::Told { end, ours } = last_event(deps, run_id, run.status, &completed).await?
        && (ours || steps_owed(&deps.blobs, run_id).await)
    {
        let worked = steps_behind(deps, run, &end, &known.listed).await;
        // Only a stopped session's conversation is complete; the op that stops it does this step.
        if stopped.is_ok() {
            steps_after_the_stop(deps, run_id, worked).await;
        }
    }
    let stopped = stopped?;
    closed.map(|()| stopped)
}

fn finalized(plan: &PlannedDelivery, status: GoalStatus) -> Finalized {
    Finalized {
        status,
        outcome: plan.outcome,
        label: plan.label.clone(),
        report_follows: plan.report_follows && status != GoalStatus::Cleared,
    }
}

pub async fn finalize<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    input: &FinalizeInput<'_>,
) -> Res<Finalized>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let run_id = input.run_id;
    let plan = input.plan;
    let mut run = run_item(deps, run_id).await?;
    // The engine of the run: the Run item's, Cline when the request named none.
    let engine = Engine::or_default(run.engine);
    let stop = run_stop(plan, engine.display_name());
    let to = stop.as_ref().map_or(GoalStatus::Complete, |s| s.status);
    let done = |status| finalized(plan, status);
    // A run the owner discarded stays cleared: the work is not published under a run that was thrown away.
    if run.status == GoalStatus::Cleared {
        end_session(deps, run_id).await?;
        return Ok(done(GoalStatus::Cleared));
    }
    let lost = |status: GoalStatus| {
        let what = if to == GoalStatus::Complete {
            "completed".to_string()
        } else {
            format!("moved to {}", status_word(to))
        };
        RunSessionError::Conflict(format!(
            "run {run_id} is {} and could not be {what}",
            status_word(status)
        ))
    };
    // Issue 1515: `mark-blocked` ended the run while this op still worked. That end stands; the work is not announced under it.
    if run.status == GoalStatus::Blocked {
        return Err(lost(run.status));
    }
    let mut ready: DeliveryReadyPayload = serde_json::from_value(input.packaged.clone())
        .map_err(|e| RunSessionError::Invalid(format!("the packager's answer: {e}")))?;
    // Issue 1413: why the repository part of the delivery failed, computed once from the machine's caught push-pr failure; set only then.
    // It rides on `delivery.ready` and is written onto the Run item before the status moves. The detail of `run.completed` keeps the
    // reason as the gateway sent it (`detail_parts`).
    ready.delivery_problem = input.pr_failure.map(|f| {
        harness_protocol::delivery_problem::of_failure_or(
            run_id,
            &failure_reason(f),
            f.error.as_deref(),
        )
    });
    let pr_url = input.pr_link["prUrl"]
        .as_str()
        .map(str::to_string)
        .or(ready.pr_url.clone())
        .filter(|_| input.pr_failure.is_none());
    ready.pr_url.clone_from(&pr_url);
    let ms = plan.planned_at_ms;
    // Written before the status moves, so a run already in the status it ends in has it from the attempt that moved it: a retry writes
    // nothing. `false`: the status moved between the read and the write (that attempt wrote the same value), which is no error.
    if let (Some(problem), true) = (&ready.delivery_problem, run.status != to) {
        deps.store.set_delivery_problem(&run, problem).await?;
    }
    if run.status != to {
        // Issue 1515: the pull request and the zip are told in the write that moves the status, so a run that `mark-blocked` or the clean-up
        // ended meanwhile gets no word of a delivery. A run that is in the status it ends in has these events from that write.
        let mut told: Vec<Envelope> = Vec::new();
        if let Some(url) = &pr_url {
            told.push(events::delivery_pr(run_id, ms, url));
        }
        told.push(events::delivery_ready(run_id, ms, &ready));
        told.push(match &stop {
            Some(s) => events::goal_stopped(run_id, ms, s.status),
            None => events::goal_complete(run_id, ms),
        });
        let moved = match &stop {
            Some(s) => {
                deps.store
                    .set_run_stop(&run, to, &told, &s.reason, s.mode)
                    .await?
            }
            None => deps.store.set_run_status(&run, to, &told).await?,
        };
        if !moved {
            // Lost a race, or this is a retry that already moved it: only a run in the status it ends in is a success.
            run = run_item(deps, run_id).await?;
            if run.status != to {
                return Err(lost(run.status));
            }
        }
    }
    // The run takes no more messages, before the session stops, and its last event names what no engine got (issue 1510). The
    // event is written once and stands, so a close that fails fails the op before it: the next try, or `mark-blocked` after the last one,
    // writes it with the names.
    let (closed, named) =
        crate::messages::close_and_name(&deps.store, run_id, plan.observations.clone()).await;
    closed?;
    let completed = completed_event(input, to, engine, named);
    // The label is the plan's. It is also the label of this event's own detail, because `completed_detail` puts a stop by the
    // harness first, in front of a note about the test report, so the label rule reads the same reason from both.
    let end = match last_event(deps, run_id, to, &completed).await? {
        Last::Told { end, .. } => end,
        // The clean-up ended a paused or stalled run that had neither a last event nor a stored delivery decision.
        Last::Moved(now) if now.status == GoalStatus::Cleared => {
            end_closed_session(deps, run_id).await?;
            return Ok(done(GoalStatus::Cleared));
        }
        Last::Moved(now) => return Err(lost(now.status)),
    };
    // A `finalize` that is asked again repeats the steps whatever the record of them says.
    let worked = steps_behind(deps, &run, &end, &listed_of(plan, engine)).await;
    end_unless_it_reports(deps, run_id, plan).await?;
    // The run has its final status and its session is stopped: index its chat for search. Never an error.
    steps_after_the_stop(deps, run_id, worked).await;
    Ok(done(to))
}

/// What a blocked run says when EC2 had no machine for its session: the cause in plain words and the two ways out. The service's own words
/// follow it ([`blocked_reason`]).
pub const CAPACITY_REASON: &str = "EC2 had no free capacity for the machine this --compute instances run asked for. Start the run again later, or start it with --compute microvm and it runs in the standard session.";

/// Whether `reason` is the answer of a start that found no EC2 capacity: AgentCore's `Insufficient EC2 capacity`, EC2's own error code, or the
/// account's vCPU limit.
/// AgentCore's generic "Failed to launch EC2 instance" counts only together with a word of
/// capacity or vCPU: its other causes (a subnet, a parameter, a permission) are no shortage, and a later start would fail the same way.
pub(crate) fn no_ec2_capacity(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    crate::slices::NO_CAPACITY_WORDS
        .iter()
        .any(|w| lower.contains(w))
        || (lower.contains(crate::slices::LAUNCH_FAILED_WORDS)
            && (lower.contains("capacity") || lower.contains("vcpu")))
}

/// The reason a run ended blocked: the failed step's own error, else the bundle validation's violations, else why
/// nothing could be delivered, else how the session state failed. A start that found no EC2 capacity reads [`CAPACITY_REASON`] first, then the
/// service's words.
pub fn blocked_reason(state: &Value) -> String {
    let reason = blocked_reason_raw(state);
    if no_ec2_capacity(&reason) {
        format!("{CAPACITY_REASON} The service said: {reason}")
    } else {
        reason
    }
}

/// The reason a Step Functions failure object gives, when it names one.
fn stated_failure(v: Option<&Value>) -> Option<String> {
    v.and_then(|v| serde_json::from_value::<StatesFailure>(v.clone()).ok())
        .filter(|f| f.error.is_some() || f.cause.is_some())
        .map(|f| failure_reason(&f))
        .filter(|r| !r.is_empty())
}

/// The bundle validator's answer when the validation failed and that is the reason the run is blocked (no step failed with an error of
/// its own).
fn failed_validation(state: &Value) -> Option<&Value> {
    if stated_failure(state.get("failure")).is_some() {
        return None;
    }
    state
        .get("validated")
        .and_then(|v| v.get("result"))
        .filter(|v| v.get("pass").and_then(Value::as_bool) == Some(false))
}

/// The most characters of a blocked reason that the answer of `mark-blocked` and the Run item's `statusReason` (issue 1107) carry; the
/// `goal.blocked` event keeps the whole reason.
const BLOCKED_REASON_CHARS: usize = 1_000;

/// The last sentence of a blocked reason when `ham pull --snapshot` has nothing to download and no follow-up brings the work
/// back. True whether the run saved no snapshot or its newest snapshot record has no bundle that can be read.
const NO_SNAPSHOT_NOTE: &str = "The run has no snapshot to download.";

/// The last sentence of a blocked reason when the copy of the session's end is the run's base: the engine changed no file.
const NO_CHANGE_NOTE: &str = "The run changed no file, so there is no work to download.";

/// Issue 470: what a refusal for secret findings alone means once the run's one repair attempt has run: the final tree still holds what
/// the scan flagged. A follow-up is delivered as one flattened commit of its final tree, so it is refused only for what that tree holds.
const SECRET_REPAIRED_NOTE: &str = "The harness's repair attempt ran and the final tree still holds what the secret scan flagged, so nothing was delivered. A follow-up with `ham continue` is delivered as one new commit of its final tree, scanned again.";

/// Issue 470: the same refusal when no repair attempt ran (the run switched it off, or none could start).
const SECRET_NO_REPAIR_NOTE: &str = "No repair attempt ran. A follow-up with `ham continue` is delivered as one new commit of its final tree, scanned again: content that only an earlier commit held does not leave with it.";

/// Issue 470 review: what a refused secret beside another violation means for a follow-up. The follow-up is judged with this
/// run's commits: while its work holds the other refusal it is refused again; once only the secret is left, its refusal is one for
/// secret findings alone, so it gets its own repair attempt (`crate::repair`) and is delivered flattened.
const SECRET_FOLLOW_UP_NOTE: &str = "A follow-up of this run is refused again while its work holds the other refusal. Once only the secret is left, the follow-up gets its own repair attempt and is delivered as one new commit of its final tree, scanned again. With `run.secret_repair` off it ends blocked for the secret instead, and a follow-up of that run is delivered the same flattened way.";

/// The rule a violation of the bundle validator names.
fn rule_of(violation: &Value) -> Option<&str> {
    violation.get("rule").and_then(Value::as_str)
}

/// Which ways to get the work back the violations of a refused delivery leave.
struct WayBack {
    /// A follow-up with the zip target delivers all of the work.
    zip_follow_up: bool,
    /// The run allowed third-party copies and holds some (they are findings, not violations). A follow-up is judged with this run's
    /// commits and reads the items it stored, so it needs the same option or it is refused for the copies.
    allow_third_party: bool,
    /// A follow-up is refused for the same secret.
    secret: bool,
    /// Issue 470: every violation is a secret finding: a follow-up is delivered flattened. `Some(true)` when the run's repair attempt ran.
    secret_only: Option<bool>,
}

/// How the user gets the work back when the delivery was refused for a protected path (a workflow file, the build specification,
/// the engine's executable configuration) or a secret; `None` for any other reason. Each sentence of [`way_back_note`] names a route that
/// exists for this run:
///
/// - A repository run refused for nothing but a workflow file or the build specification: the follow-up with the zip target. It starts
///   on the refused head (the validator wrote the bundle before it refused the head), `plan-delivery` has it judged from this run's base
///   under the zip rule, and the zip holds all of the work with the file. Any other violation beside it (the engine's configuration, a
///   secret, a size, a copy) would refuse that follow-up too, so it is not named then. A zip run needs no such sentence. When this run
///   allowed third-party copies and holds some, the command carries `--allow-third-party`: the follow-up reads this run's stored items.
/// - A secret: a follow-up is judged from this run's base and the scan reads every commit of that range, so it is refused again.
/// - The snapshot command, only when the run saved a snapshot that the command finds, with the time it was saved (a short run has none,
///   and the snapshot of a longer run is older than the refused head). Without one, and without the follow-up, the reason says so.
fn way_back(state: &Value, target: &RunTarget, repaired: bool) -> Option<WayBack> {
    let validation = failed_validation(state)?;
    let violations = validation.get("violations").and_then(Value::as_array)?;
    let zip_takes = |x: &Value| matches!(rule_of(x), Some("workflow-file" | "buildspec"));
    let protected_path = violations
        .iter()
        .any(|x| zip_takes(x) || rule_of(x) == Some("engine-config"));
    let secret = violations.iter().any(|x| rule_of(x) == Some("secret"));
    if !protected_path && !secret {
        return None;
    }
    let allow_third_party = validation
        .get("findings")
        .and_then(Value::as_array)
        .is_some_and(|found| found.iter().any(|x| rule_of(x) == Some("third-party-copy")));
    let secret_only =
        (secret && violations.iter().all(|x| rule_of(x) == Some("secret"))).then_some(repaired);
    Some(WayBack {
        zip_follow_up: !matches!(target, RunTarget::S3Only) && violations.iter().all(zip_takes),
        allow_third_party,
        secret: secret && secret_only.is_none(),
        secret_only,
    })
}

/// What the bucket said about the run's snapshot when the blocked reason was written.
enum SnapshotLookup {
    /// The snapshot `ham pull <run> --snapshot` downloads.
    Found(Snapshot),
    /// The command has nothing to download.
    None,
    /// The bucket could not answer.
    Unread,
}

/// The sentences of [`way_back`], in the order a reader needs them: the follow-up that brings all of the work, what a secret means,
/// then the snapshot `ham pull` finds, the fact that there is none, or that the bucket could not say.
///
/// Every blocked reason whose run saved a copy ends with the command that downloads it, whatever blocked the run (`way` is then the
/// empty one and `refused` is false), so a refused or failed delivery never hides the work. The copy agentd saved when the engine had
/// stopped holds the work as `engine` left it; a copy made while the run worked is named with its time, as before; a copy of the end that
/// equals the run's base says that no file changed. That there is no snapshot is said only for the refusals (`refused`), whose
/// reason names ways back; any other reason of a run without a copy says by itself why there is no work.
///
/// When the run's newest copy is files the service read back from a stopped session's storage (`read_back` names that session),
/// the reason names that copy and the command of its session in place of the sentences about a saved snapshot: it is what
/// `ham pull --snapshot` downloads then, and a reason that said "no snapshot" or named the time of an older saved copy would hide it.
fn way_back_note(
    way: &WayBack,
    run_id: &str,
    snapshot: &SnapshotLookup,
    engine: &str,
    refused: bool,
    read_back: Option<u32>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if way.zip_follow_up {
        let allow = if way.allow_third_party {
            " --allow-third-party"
        } else {
            ""
        };
        parts.push(format!(
            "To get all of this work as a zip, start a follow-up run with `ham continue {run_id} --s3-only{allow} '<prompt>'`. A zip run delivers such a file."
        ));
    }
    if way.secret {
        parts.push(SECRET_FOLLOW_UP_NOTE.to_string());
    }
    match way.secret_only {
        Some(true) => parts.push(SECRET_REPAIRED_NOTE.to_string()),
        Some(false) => parts.push(SECRET_NO_REPAIR_NOTE.to_string()),
        None => {}
    }
    if let Some(n) = read_back {
        parts.push(format!(
            "The run's newest copy is what the service read back from the storage of session {n} after that session ended. Download it with `ham pull {run_id} --read-back {n}`."
        ));
        return parts.join(" ");
    }
    match snapshot {
        SnapshotLookup::Found(s) if s.final_copy && s.unchanged => {
            parts.push(NO_CHANGE_NOTE.to_string());
        }
        SnapshotLookup::Found(s) if s.final_copy => parts.push(format!(
            "The run's work is saved as {engine} left it. Download it with `ham pull {run_id} --snapshot`."
        )),
        SnapshotLookup::Found(s) => parts.push(match s.at.as_deref().and_then(utc_words) {
            Some(at) => format!(
                "The run's last snapshot was saved at {at}. Download it with `ham pull {run_id} --snapshot`; it does not hold work done after that time."
            ),
            None => format!(
                "Download the run's last snapshot with `ham pull {run_id} --snapshot`; it does not hold work done after it was saved."
            ),
        }),
        SnapshotLookup::None if refused && !way.zip_follow_up => {
            parts.push(NO_SNAPSHOT_NOTE.to_string());
        }
        SnapshotLookup::None => {}
        SnapshotLookup::Unread => parts.push(format!(
            "Whether the run saved a snapshot could not be read; `ham pull {run_id} --snapshot` downloads it if it did."
        )),
    }
    parts.join(" ")
}

fn blocked_reason_raw(state: &Value) -> String {
    let failure = stated_failure;
    if let Some(r) = failure(state.get("failure")) {
        return r;
    }
    if let Some(v) = failed_validation(state) {
        let parts: Vec<String> = v
            .get("violations")
            .and_then(Value::as_array)
            .map(|a| a.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|x| {
                let rule = x.get("rule").and_then(Value::as_str).unwrap_or("rule");
                let detail = x.get("detail").and_then(Value::as_str).unwrap_or_default();
                match x.get("path").and_then(Value::as_str) {
                    Some(p) => format!("{rule} {p}: {detail}"),
                    None => format!("{rule}: {detail}"),
                }
            })
            .collect();
        // The violations are joined as the parts of a detail are: the words of a violation that end a sentence (a delivered
        // copy of third-party text) are followed by one space, any other by "; ".
        return format!(
            "bundle validation failed: {}",
            join_parts(parts.iter().map(String::as_str))
        );
    }
    let session_failure = state.get("session").and_then(|s| s.get("failure"));
    let session = failure(session_failure);
    let plan = state.get("plan").and_then(|p| p.get("result"));
    if let Some(r) = plan.and_then(|p| p.get("reason")).and_then(Value::as_str) {
        // The reason of a run that ended for a recorded cancel says the cancel; the detail in brackets would say it a second time.
        if plan
            .and_then(|p| p.get("endReason"))
            .and_then(Value::as_str)
            == Some(EndReason::Cancelled.code())
        {
            return r.to_string();
        }
        // A failure that names only an error, or whose cause is Step Functions' own word for a timeout (a missed heartbeat reaches here as
        // `States.Timeout`), is told in the plan's own words.
        let failed = session_failure
            .and_then(|v| serde_json::from_value::<StatesFailure>(v.clone()).ok())
            .unwrap_or_default();
        let timeout_name = matches!(
            failed.error.as_deref(),
            Some("States.Timeout" | "States.HeartbeatTimeout")
        );
        let plain = plan
            .and_then(|p| p.get("detail"))
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty() && (failed.cause.is_none() || timeout_name))
            .map(str::to_string);
        return match plain.or(session) {
            Some(s) => format!("{r} ({s})"),
            None => r.to_string(),
        };
    }
    session.unwrap_or_else(|| "the run could not be delivered".to_string())
}

/// `plannedAtMs` of an `evidence/direct.json` (the plan-delivery decision, or the marker [`blocked_base_ms`] wrote).
fn planned_at_ms_of(bytes: &[u8]) -> Option<u64> {
    serde_json::from_slice::<Value>(bytes)
        .ok()?
        .get("plannedAtMs")?
        .as_u64()
}

/// The time the blocked events are dated from, the same on every attempt so their ids repeat: the delivery plan's, else
/// the one `evidence/direct.json` holds (a plan that wrote it and then failed, or an earlier attempt's marker), else the
/// clock of this attempt, which is the first, stored there as a marker. Dating a run that was never planned by its creation would put the blocked events hours
/// before the events agentd wrote, and a client following events by "id greater than the last one seen" would never
/// show them (review S4).
async fn blocked_base_ms<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    state: &Value,
) -> Res<u64>
where
    B: Blobs,
{
    if let Some(ms) = state
        .get("plan")
        .and_then(|p| p.get("result"))
        .and_then(|p| p.get("plannedAtMs"))
        .and_then(Value::as_u64)
    {
        return Ok(ms);
    }
    // The create-only write is the whole protocol: it wins on the first attempt, and on any later one (or after a plan that wrote the
    // file and then failed) it loses and the stored time is read back.
    let key = harness_protocol::direct::s3::evidence_key(run_id);
    let now = deps.cfg.now_ms();
    let marker = serde_json::json!({
        "schemaVersion": 1, "runId": run_id, "blocked": true,
        "plannedAt": dispatcher::items::rfc3339(now / 1000), "plannedAtMs": now,
    });
    let body = serde_json::to_vec_pretty(&marker)
        .map_err(|e| RunSessionError::Invalid(format!("evidence/direct.json: {e}")))?;
    if deps.blobs.put_if_absent(&key, &body).await? {
        return Ok(now);
    }
    // The file exists (a plan's, or an earlier attempt's marker, or one that raced this write): its time stands.
    Ok(deps
        .blobs
        .get(&key)
        .await?
        .as_deref()
        .and_then(planned_at_ms_of)
        .unwrap_or(now))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocked {
    pub status: GoalStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The session whose read-back copy is the run's newest copy: the Run item names a copy the service chose, its object is in the
/// bucket, and no session after it has saved a copy of its own. It is the copy `ham pull --snapshot` downloads then. `None` otherwise,
/// and when the bucket cannot say: the sentences about the saved snapshot then stand as they did. Issue 864: when the Run item names the
/// S3 version the service chose, the object at the key must still be that version; with no version, the object's header must still
/// name the chosen commit. An object written over after the check is treated as a gone one.
///
/// Issue 864: when the chosen copy is gone or written over, the copy the run went on from is the read-back copy that the
/// chosen session's own plan names (`runs/<run>/slices/<n>.json`, `recovery`), by the delivery's own rule (with a version named, it must
/// still be current), while no session after it has saved a copy: `plan_delivery::went_on_from`, which the delivery takes too,
/// also when the run ended on a later session that started from the chosen copy. The reason then names
/// `ham pull <run> --read-back <m>` for it, which control-api answers with that object; `--snapshot` would download an older saved
/// copy there, so the reason never names it. Only after both does the reason name the newest saved copy.
async fn newest_copy_read_back<B: Blobs>(
    blobs: &B,
    run_id: &str,
    run: &harness_protocol::store::RunItem,
) -> Option<u32> {
    let chosen = run.recovered_copy.as_deref()?;
    let newest = run.slice.unwrap_or(1).max(1);
    if !read_back_intact(
        blobs,
        &chosen.key,
        chosen.version_id.as_deref(),
        &chosen.head_sha,
    )
    .await?
    {
        // Issue 864: the fallback has the delivery's condition. The run's ending session took the chosen copy (its own
        // read is that copy) or started from it (its plan's `recovery` is that key): then the copy the run went on from
        // (`plan_delivery::went_on_from`), the same lookup the delivery makes. Otherwise the ending session started from another copy
        // (a session between was refused, and the plan names `restore` alone), which the delivery takes, and the reason names it
        // through the sentences of the saved copy.
        let ending_from_chosen = chosen.session == newest
            || crate::slices::read_plan(blobs, run_id, newest)
                .await
                .ok()?
                .and_then(|plan| plan.recovery)
                .is_some_and(|r| r.key == chosen.key);
        if !ending_from_chosen {
            return None;
        }
        return crate::plan_delivery::went_on_from(blobs, run_id, chosen.session, newest)
            .await
            .ok()?
            .map(|(m, _)| m);
    }
    let session = chosen.session;
    for later in session.saturating_add(1)..=newest {
        if blobs
            .exists(&harness_protocol::direct::s3::snapshot_bundle_key_t(
                run_id, later,
            ))
            .await
            .unwrap_or(true)
        {
            return None;
        }
    }
    Some(session)
}

/// Issue 864: whether the read-back object at `key` is still the copy that was checked: the current version is `version_id` when one
/// is named (`plan_delivery::copy_at_key`); with none, an object is there and its header names `head`. An object whose header names
/// no commit is not that copy either: the read stored the copy only when its header named the chosen commit, and control-api's
/// Issue 864: whether the read-back object at `key` is still the copy that was checked: the current version is `version_id` when one
/// is named (`plan_delivery::copy_at_key`); with none, an object is there and its header names `head`. An object whose header names
/// no commit is not that copy either: the read stored the copy only when its header named the chosen commit, and control-api's
/// `?readBack=<n>` refuses such an object. `None`: the bucket could not say. The rule is `plan_delivery::copy_intact`, which the
/// delivery applies to the same copy.
async fn read_back_intact<B: Blobs>(
    blobs: &B,
    key: &str,
    version_id: Option<&str>,
    head: &str,
) -> Option<bool> {
    let at = crate::plan_delivery::copy_intact(blobs, key, version_id, head)
        .await
        .ok()?;
    Some(at == crate::plan_delivery::AtKey::Checked)
}

/// The answer of `mark-blocked` for a run that has another end: it is not turned into a blocked one by a late failure, and gets what is left of
/// its own end. `paused` and `stalled` are ends that `finalize` writes for work it delivered, as `complete` is (issue 1510). `None`: the run has
/// no such end.
async fn ended_already<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &RunItem,
    state: &Value,
) -> Res<Option<Blocked>>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    if run.status.is_delivered() {
        // Boxed: it wakes the runs that wait for this one, and a wake can end one of those here.
        Box::pin(finish_end(deps, run, state, deps.cfg.now_ms())).await?;
    } else if run.status == GoalStatus::Cleared {
        end_session_first(deps, &run.run_id).await?;
    } else {
        return Ok(None);
    }
    Ok(Some(Blocked {
        status: run.status,
        reason: None,
    }))
}

pub async fn mark_blocked<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    state: &Value,
) -> Res<Blocked>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    // Issue 1527: a machine that still makes a report is stopped first. A stop that fails is made again behind the last event, as the op's error.
    let _ = stop_reporting(deps, run_id, None).await;
    mark_blocked_as(deps, run_id, state, false).await
}

/// The outcome, the detail and the phase of a blocked run: the delivery plan's. Issue 1504: `blocked` in the phase `planning` says that the
/// run did not start, and no other blocked run is stored so. A run that ends with no plan and that no session was started for (its base was
/// refused, `prepare` or the stage failed) is one too, with `reason` as its detail.
fn blocked_outcome(
    run: &RunItem,
    state: &Value,
    reason: &str,
) -> (Option<DirectOutcome>, Option<String>, GoalPhase) {
    let cut = |d: &str| head_chars(d, MAX_DIRECT_DETAIL_CHARS).to_string();
    match state.get("plan").and_then(|p| p.get("result")) {
        None if run.slice.is_none() => (
            Some(DirectOutcome::StoppedSetupFailed),
            Some(cut(reason)),
            GoalPhase::Planning,
        ),
        plan => (
            plan.and_then(|p| p.get("outcome"))
                .and_then(|o| serde_json::from_value(o.clone()).ok()),
            plan.and_then(|p| p.get("detail"))
                .and_then(Value::as_str)
                .map(cut),
            match plan.and_then(|p| p.get("neverStarted")) {
                Some(Value::Bool(true)) => GoalPhase::Planning,
                _ => GoalPhase::Delivering,
            },
        ),
    }
}

/// [`mark_blocked`]; with `keep_held_reason` a held run that never started keeps its reason on its item too (issue 1213: the run it
/// waited for delivered without reporting done, which its condition alone does not say).
///
/// Issue 1515: the run is blocked by one write that holds only while it is in the status that was read, with both words of it (`goal.blocked` and
/// `goal.status`). When another op ended the run meanwhile, that end stands and gets what is left of it ([`ended_already`]). The last event names
/// the messages that no engine got as the ledger holds them after the close; when the ledger answers neither the close nor the read, the event
/// is written without those names, because it is written once and nothing is left to come back for them. The steps behind it
/// ([`steps_behind`], [`steps_after_the_stop`]) are done also when the event exists already and no op did all of them.
pub(crate) async fn mark_blocked_as<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    state: &Value,
    keep_held_reason: bool,
) -> Res<Blocked>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let mut run = run_item(deps, run_id).await?;
    if let Some(end) = ended_already(deps, &run, state).await? {
        return Ok(end);
    }
    // Issue 1395 part two: the run machine ended a loop of Lambda throttles of `Prepare` by itself (`PlanningLeft`), at the deadline or
    // when the history had no room; no step failed, so the reason comes from the wait the state carries.
    let mut reason = crate::planning_wait::machine_end_reason(state, deps.cfg.now_ms())
        .unwrap_or_else(|| blocked_reason(state));
    let (outcome, detail, phase) = blocked_outcome(&run, state, &reason);
    if [phase, run.phase].contains(&GoalPhase::Planning) {
        run.phase = phase;
    }
    // A delivery refused for a protected path or a secret names the ways to get the work back that exist for this run. The
    // sentence about the snapshot is advice: a bucket that cannot answer does not keep the run from being recorded as blocked, and
    // the reason then says that the snapshot could not be read.
    // The blocked reason of every run that saved a copy ends with the command that downloads it, whatever blocked the run; that
    // there is no snapshot is said only for the refusals above, whose reason names ways back.
    {
        let repaired = crate::repair::attempted(&deps.store, &deps.blobs, run_id).await?;
        let known = way_back(state, &run.target, repaired);
        let refused = known.is_some();
        let way = known.unwrap_or(WayBack {
            zip_follow_up: false,
            allow_third_party: false,
            secret: false,
            secret_only: None,
        });
        // Issue 470: the record that a follow-up of this run is delivered flattened. Written once, before the run is marked.
        if way.secret_only.is_some() {
            deps.blobs
                .put_if_absent(&crate::repair::secret_block_key(run_id), b"{}")
                .await?;
        }
        let snapshot = match newest_snapshot(&deps.blobs, run_id, run.slice.unwrap_or(1)).await {
            Ok(Some(found)) => SnapshotLookup::Found(found),
            Ok(None) => SnapshotLookup::None,
            Err(_) => SnapshotLookup::Unread,
        };
        let read_back = newest_copy_read_back(&deps.blobs, run_id, &run).await;
        let note = way_back_note(
            &way,
            run_id,
            &snapshot,
            Engine::or_default(run.engine).display_name(),
            refused,
            read_back,
        );
        // Issue 1504: that a run which did not start changed no file goes without saying.
        if !note.is_empty() && (phase, note.as_str()) != (GoalPhase::Planning, NO_CHANGE_NOTE) {
            if !reason.ends_with(['.', '!', '?']) {
                reason.push('.');
            }
            reason.push(' ');
            reason.push_str(&note);
        }
    }
    let ms = blocked_base_ms(deps, run_id, state).await?;
    // The engine of the run: the Run item's, Cline when the request named none.
    let engine = Engine::or_default(run.engine);
    let plan = state.get("plan").and_then(|p| p.get("result"));
    if run.status != GoalStatus::Blocked {
        let words = [
            events::goal_blocked(run_id, ms, &reason),
            events::goal_blocked_status(run_id, ms, phase),
        ];
        // Issue 1107: the Run item keeps why the run is blocked, in the same write as the status, so the run listings can say it: the
        // reason of the event behind the code `blocked`, cut as the answer of this step is, and the resume mode `none` (the service
        // resumes no blocked run). A held run that never started keeps no reason (issue 1145): its condition stays on the item, and the
        // run list says from it that the run did not start and what it waited for. Issue 1213: a held run whose named run delivered
        // without reporting done keeps its reason as well, because "waited for run <id>" alone would not say why it never started.
        let stored = format!("blocked: {}", head_chars(&reason, BLOCKED_REASON_CHARS));
        let stored = (run.start_when.is_none() || keep_held_reason).then_some(stored.as_str());
        if !deps.store.block_run(&run, &words, stored).await? {
            run = run_item(deps, run_id).await?;
            if let Some(end) = ended_already(deps, &run, state).await? {
                return Ok(end);
            }
            if run.status != GoalStatus::Blocked {
                return Err(RunSessionError::Conflict(format!(
                    "run {run_id} is {} and could not be blocked",
                    status_word(run.status)
                )));
            }
        }
    }
    // Issue 1507: the end names the messages it rejects, so they are closed before its event is written. A close that fails keeps no event
    // back and no session running: the end of the session below closes again, stops the session and fails the op.
    let closed = deps.store.close_messages(run_id).await.is_ok();
    let messages = crate::messages::not_delivered_blocked(&deps.store, run_id, plan).await;
    // Its label is also the label of the run list: a run the harness ended names its reason in both.
    let completed = events::run_blocked_naming(run_id, ms, engine, outcome, detail, messages);
    let (end, ours) = match last_event(deps, run_id, GoalStatus::Blocked, &completed).await? {
        Last::Told { end, ours } => (end, ours),
        Last::Moved(now) => {
            let end = ended_already(deps, &now, state).await?;
            return end.ok_or_else(|| {
                RunSessionError::Conflict(format!("run {run_id} changed after it was blocked"))
            });
        }
    };
    // Issue 1235: the outcome word goes beside the label; a blocked run delivered nothing, so it names no stop (an earlier one is taken off).
    // Issue 1362: the model the run ended on, when the plan names it (a plan made before the member names none).
    let listed = Listed {
        provider_detail: None,
        ended_on: plan
            .and_then(|p| p.get("endedOn"))
            .and_then(|e| serde_json::from_value(e.clone()).ok()),
        at_ms: ms,
    };
    let owed = ours || steps_owed(&deps.blobs, run_id).await;
    let worked = owed && steps_behind(deps, &run, &end, &listed).await;
    if closed {
        end_closed_session(deps, run_id).await?;
    } else {
        end_session_first(deps, run_id).await?;
    }
    // A blocked run's conversation is searchable too; never an error.
    if owed {
        steps_after_the_stop(deps, run_id, worked).await;
    }
    Ok(Blocked {
        status: GoalStatus::Blocked,
        reason: Some(head_chars(&reason, BLOCKED_REASON_CHARS).to_string()),
    })
}
