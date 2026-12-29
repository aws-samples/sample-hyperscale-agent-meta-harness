//! Issue 1527: the clean-checkout test report of a run that was delivered before it.
//!
//! The session's turn-complete said `reportFollows`: the machine goes on with the report while the run is delivered. Behind `Finalize` the run
//! machine waits for worker-api's word that the report has ended (`AwaitReport`, [`await_report`]), and then `AddReport` ([`add_report`]) stops
//! the machine first, whatever ended the wait, and takes the report the Turn item records. The second zip and the comment on the pull request
//! follow, and [`report_added`] tells the run what became of each. Nothing here changes the delivery: its zip, its texts and its label stand.

use crate::error::RunSessionError;
use crate::finalize::end_closed_session;
use crate::ops::{Deps, Op, to_value};
use crate::pinned::{self, Read};
use crate::plan_delivery::{PlannedDelivery, report::encode_copy};
use crate::ports::{Blobs, Res, Sessions, Store, Tokens};
use crate::start_session::twice;
use crate::text::{ReportCase, report_comment};
use harness_protocol::direct::{
    DIRECT_AGENT_ID, MAX_REPORT_BYTES, TestReport, TestReportStatus, s3,
};
use harness_protocol::envelope::{Envelope, EventType};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use worker_api::handler::TokenContext;

/// The `kind` of the run's last word about the report.
pub const KIND: &str = "report-added";

const SILENT: &str = "its session stopped answering before the report was stored";
const NO_WAIT: &str = "the harness could not wait for it";
const NONE_STORED: &str =
    "its session stored none, or another writer's object was in the report's place";
const NOT_THE_REPORT: &str = "what is stored is not the report the session recorded";

/// The three ops of this module.
pub(crate) async fn handle<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, op: &Op) -> Res<Value>
where
    S: Store,
    T: Tokens,
    R: Sessions,
    B: Blobs,
{
    match op {
        Op::AwaitReport {
            run_id,
            task_token,
            slice,
        } => to_value(await_report(deps, run_id, task_token, *slice).await?),
        Op::AddReport {
            run_id,
            plan,
            pr_out,
        } => to_value(add_report(deps, run_id, plan, pr_out).await?),
        Op::ReportAdded { run_id, state } => to_value(
            deps.store
                .put_event(&report_added(run_id, state, deps.cfg.now_ms()))
                .await?,
        ),
        other => Err(RunSessionError::Invalid(format!(
            "{} is no op of the report after the delivery",
            other.name()
        ))),
    }
}

/// The op `await-report`: stores the task token of the state that waits for the report of session `n`. The Turn item is read after the write, and
/// worker-api writes the end of the report before it looks for a token, so one of the two sees the other. An end that is there already ends the
/// wait at once, with the error that no retry repeats.
pub async fn await_report<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    task_token: &str,
    n: u32,
) -> Res<()>
where
    S: Store,
    T: Tokens,
{
    let ctx = TokenContext {
        run_id: run_id.to_string(),
        agent_id: DIRECT_AGENT_ID.to_string(),
        turn: n,
    };
    let turn = twice(|| async {
        let token = deps.tokens.encrypt(task_token, &ctx).await?;
        deps.store
            .set_report_token(run_id, DIRECT_AGENT_ID, n, &token)
            .await?;
        deps.store.get_turn(run_id, DIRECT_AGENT_ID, n).await
    })
    .await?;
    if turn.is_some_and(|t| t.report_ended_at.is_some()) {
        return Err(RunSessionError::Cancelled(format!(
            "the report of run {run_id} has ended; there is nothing to wait for"
        )));
    }
    Ok(())
}

/// The state of the machine behind `AddReport`: this op's answer, then what the two states behind it leave.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tail {
    pub run_id: String,
    pub planned_at_ms: u64,
    /// A report that agentd stored was added; otherwise the texts say why there is none.
    pub made: bool,
    /// The packager's payload for the second zip.
    pub package: Value,
    /// The gateway's payload for the comment; absent for a run without a pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_report: Option<Value>,
    /// The packager's answer; absent when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packaged: Option<Value>,
    /// The gateway's answer; absent when it failed or was not asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted: Option<Value>,
}

/// The report session `plan.slice` recorded, or why there is none.
async fn recorded<S: Store, T, M, R, B: Blobs, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    head_sha: &str,
    n: u32,
) -> Res<Result<TestReport, &'static str>> {
    let turn = deps.store.get_turn(run_id, DIRECT_AGENT_ID, n).await?;
    let waited = turn
        .as_ref()
        .is_some_and(|t| t.report_token_ciphertext.is_some());
    let Some(turn) = turn.filter(|t| t.report_ended_at.is_some()) else {
        return Ok(Err(if waited { SILENT } else { NO_WAIT }));
    };
    let key = s3::test_report_key_t(run_id, n);
    let pin = turn.report_pin.as_ref();
    let read = pinned::read(&deps.blobs, &key, pin, "test-report.json", MAX_REPORT_BYTES);
    Ok(match read.await? {
        Read::Absent => Err(NONE_STORED),
        Read::Refused(_) => Err(NOT_THE_REPORT),
        Read::Found(bytes) => serde_json::from_slice::<TestReport>(&bytes)
            .ok()
            .filter(|r| r.validate(run_id, head_sha).is_ok())
            .ok_or(NOT_THE_REPORT),
    })
}

/// The op `add-report`: stops the machine and revokes its credentials, then writes the checked copy of the report in place of the one that said it
/// was not there yet, and answers the payloads of the second zip and of the comment. Every step can be repeated, with the same answer.
pub async fn add_report<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    plan: &PlannedDelivery,
    pr_out: &Value,
) -> Res<Tail>
where
    S: Store,
    R: Sessions,
    B: Blobs,
{
    end_closed_session(deps, run_id).await?;
    let head_sha = plan.head_sha.as_deref().unwrap_or_default();
    let found = recorded(deps, run_id, head_sha, plan.slice).await?;
    let made = found.is_ok();
    let report = found.unwrap_or_else(|why| {
        let status = TestReportStatus::NotRun;
        TestReport::without_steps(run_id, head_sha, status, Some(why.to_string()))
    });
    let mut report = report.bounded();
    // An image that reads `reportAfter` lists its whole plan, so the summary is this build's.
    let summary = report.summary();
    report.summary = Some(summary.clone());
    let worker = Some(harness_protocol::PROTOCOL_VERSION);
    let (summary, body) = encode_copy(report, summary, worker).ok_or_else(|| {
        RunSessionError::Invalid(format!("the report of run {run_id} is over its bound"))
    })?;
    deps.blobs
        .put(&s3::evidence_test_report_key(run_id), &body)
        .await?;

    let mut package = plan.package.clone().unwrap_or_default();
    package["withReport"] = json!(true);
    package["direct"]["testReport"] = json!(summary);
    let pr = &pr_out["pr"];
    if let Some(url) = pr["url"].as_str() {
        package["prUrl"] = json!(url);
    }
    let target = plan.push_pr.as_ref().map(|p| &p["target"]);
    let post_report = target.filter(|_| pr["pullRequestId"].is_string()).map(|t| {
        let comment = report_comment(&summary.sentence(), ReportCase::of(Some(&summary)));
        json!({"operation": "post-report", "runId": run_id, "target": t, "pullRequestId": pr["pullRequestId"],
               "headSha": pr["headSha"], "comment": comment})
    });
    Ok(Tail {
        run_id: run_id.to_string(),
        planned_at_ms: plan.planned_at_ms,
        made,
        package,
        post_report,
        packaged: None,
        posted: None,
    })
}

/// The word of the op `report-added`, said at `now_ms`. Its id is made from the plan's time, so the word that is asked for again is the same one
/// and the first stands.
pub fn report_added(run_id: &str, tail: &Tail, now_ms: u64) -> Envelope {
    let mut word = crate::events::harness_event(
        run_id,
        tail.planned_at_ms + crate::events::offset::REPORT_ADDED,
        0,
        EventType::RunWaiting,
        None,
        &json!({"kind": KIND, "report": if tail.made { "added" } else { "not-made" },
                "packaged": tail.packaged.is_some(), "commented": tail.posted.is_some()}),
    );
    word.ts = dispatcher::items::rfc3339(now_ms / 1000);
    word
}
