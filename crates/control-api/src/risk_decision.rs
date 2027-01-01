//! `POST /v1/runs/{runId}/decision` and `GET /v1/risk/calibration`: a reviewer's decision on a run's advisory
//! risk report, and the count of the caller's decisions.
//!
//! The record, in order: the owner check of every run route (another caller's run, a missing one and an id that is no ULID answer 404 alike,
//! before anything else is read); the body (`RiskDecisionRequest`, strict); the checks that need no store
//! ([`harness_protocol::risk_decision::check_request`]: a ULID `decisionId`, a reason with text for an `override` and a `revert`, at most
//! [`harness_protocol::messages::MAX_MESSAGE_TEXT_BYTES`] of it, and a `hotfixRunId` that is a ULID other than the run's own: 400); the
//! replay check, a consistent read of the pointer `RISKID#<decisionId>` (the same decision, reason and hotfix run answer 200 `recorded:
//! false` with the stored view, other content 409 `decision-id-taken`); the hotfix run, a run of the caller created after this one (422
//! for a missing run and another caller's run alike); the report, `runs/<run>/deliverable/risk.json` (no report 409 `no-risk-report`, one
//! that does not parse, names another run, holds another disposition or is larger than a reply can carry 409 `risk-report-unreadable`);
//! then one transaction of the history row and the pointer ([`Store::put_risk_decision`]). A pointer that appeared meanwhile is answered as
//! the replay check answers. The log line names the run, the word, whether it was recorded and the caller, never the reason.
//!
//! The calibration reads the caller's runs (`Store::list_runs`, at most [`MAX_RUN_PAGES`] pages, each run's owner checked again) and the
//! newest decision of each ([`Store::risk_decisions`] with a limit of 1), and counts them ([`RiskCalibrationResponse::count`]); a page left
//! unread or a run whose read failed makes the answer `partial`. Nothing enforces anything from the counts, and neither route moves a run.

use crate::body::parse_body;
use crate::handler::{
    Blobs, Deps, Execution, ReadOrRefused, Reply, RiskDecisionWrite, Store, StoreError, V1Request,
    error, json, not_found, owned, unavailable,
};
use harness_protocol::decisions::MAX_RUN_PAGES;
use harness_protocol::direct::MAX_REQUEST_BYTES;
use harness_protocol::risk_decision::{
    DISPOSITIONS, RiskCalibrationResponse, RiskDecisionHistory, RiskDecisionItem,
    RiskDecisionRequest, RiskDecisionResponse, RiskDecisionView, check_request,
};
use harness_protocol::store::RunItem;

/// The members of the report the record reads; the rest of the report is not parsed.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportHead {
    run_id: String,
    head_sha: String,
    disposition: String,
}

fn taken(decision_id: &str) -> Reply {
    error(
        409,
        "decision-id-taken",
        &format!(
            "decisionId {decision_id} was recorded with another decision, reason or hotfix run; a new decision needs a new id"
        ),
    )
}

/// The answer to a request whose `decisionId` is stored: 200 `recorded: false` when it asks for what is stored, else 409.
fn replay(
    run_id: &str,
    caller: &str,
    request: &RiskDecisionRequest,
    stored: &RiskDecisionItem,
) -> Reply {
    let view = stored.view();
    if !view.same_request(request) {
        return taken(&request.decision_id);
    }
    answer(run_id, caller, false, view)
}

fn answer(run_id: &str, caller: &str, recorded: bool, decision: RiskDecisionView) -> Reply {
    let word = decision.decision.word();
    let (reply, mut logs) = json(
        200,
        &RiskDecisionResponse {
            run_id: run_id.to_string(),
            recorded,
            decision,
        },
    );
    logs.push(format!(
        "risk decision: run {run_id} decision {word} recorded={recorded} by {caller}"
    ));
    (reply, logs)
}

fn not_set_up(run_id: &str, e: &StoreError) -> Reply {
    let (reply, _) = error(
        501,
        "not-implemented",
        "this stage cannot record a risk decision",
    );
    (reply, vec![format!("risk decision of run {run_id}: {e}")])
}

/// Whether `hotfix` was created after `run`: a later creation time, or the same second and a later id (both ids are ULIDs, which sort by
/// their creation).
fn later(hotfix: &RunItem, run: &RunItem) -> bool {
    (hotfix.created_at.as_str(), hotfix.run_id.as_str())
        > (run.created_at.as_str(), run.run_id.as_str())
}

/// The disposition and head of the run's report, or the reply that refuses the record. The read takes at most
/// [`MAX_REQUEST_BYTES`], the most a control-api reply can carry, so a report the route could not give back is refused as unreadable.
async fn report_of<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    deps: &Deps<S, B, E>,
) -> Result<ReportHead, Reply> {
    let unreadable = |why: &str| {
        let (reply, _) = error(
            409,
            "risk-report-unreadable",
            &format!(
                "run {run_id} has a risk report that cannot be read; no decision was recorded"
            ),
        );
        (reply, vec![format!("risk report of run {run_id}: {why}")])
    };
    let key = format!("runs/{run_id}/deliverable/risk.json");
    let object = match deps
        .blobs
        .read_or_refused(&key, MAX_REQUEST_BYTES as u64)
        .await
    {
        Ok(ReadOrRefused::Object(o)) => o,
        Ok(ReadOrRefused::Refused(why)) => {
            let (reply, _) = error(
                409,
                "no-risk-report",
                &format!(
                    "run {run_id} has no risk report to record a decision beside; the report is written when the run's delivery passes its checks"
                ),
            );
            return Err((reply, vec![format!("risk report of run {run_id}: {why}")]));
        }
        Err(e) => return Err(unavailable(&e, "retry")),
    };
    if object.size > object.bytes.len() as u64 {
        return Err(unreadable("larger than a reply can carry"));
    }
    let head: ReportHead = match serde_json::from_slice(&object.bytes) {
        Ok(h) => h,
        Err(_) => return Err(unreadable("not a report")),
    };
    if head.run_id != run_id {
        return Err(unreadable("the report names another run"));
    }
    if !DISPOSITIONS.contains(&head.disposition.as_str()) {
        return Err(unreadable("the report holds no disposition of the three"));
    }
    Ok(head)
}

/// `POST /v1/runs/{runId}/decision`.
pub(crate) async fn record<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    // Issue 1396: the run as the caller may use it (any run of the stage for a controller), as on every run route.
    let run = match owned(&deps.store, run_id, deps.caller(caller)).await {
        Ok(Some(run)) => run,
        Ok(None) => return not_found(&format!("no run {run_id} for this caller")),
        Err(e) => return unavailable(&e, "retry"),
    };
    let body: RiskDecisionRequest = match parse_body("RiskDecisionRequest", &req.body) {
        Ok(b) => b,
        Err(reply) => return reply,
    };
    if let Err(why) = check_request(&body, run_id) {
        return error(400, "bad-request", &why);
    }
    match deps
        .store
        .risk_decision_by_id(run_id, &body.decision_id)
        .await
    {
        Ok(Some(stored)) => return replay(run_id, caller, &body, &stored),
        Ok(None) => {}
        Err(e @ StoreError::NotSetUp(_)) => return not_set_up(run_id, &e),
        Err(e) => return unavailable(&e, "retry"),
    }
    if let Some(h) = &body.hotfix_run_id {
        match owned(&deps.store, h, deps.caller(caller)).await {
            Ok(Some(hotfix)) if later(&hotfix, &run) => {}
            Ok(_) => {
                return error(
                    422,
                    "bad-hotfix-run",
                    &format!("hotfixRunId {h} names no later run of yours"),
                );
            }
            Err(e) => return unavailable(&e, "retry"),
        }
    }
    let report = match report_of(run_id, deps).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let item = RiskDecisionItem {
        run_id: run_id.to_string(),
        decision_id: body.decision_id.clone(),
        decision: body.decision,
        reason: body.reason.clone(),
        hotfix_run_id: body.hotfix_run_id.clone(),
        principal_arn: caller.to_string(),
        decided_at: crate::ids::now_rfc3339_millis(),
        report_disposition: report.disposition,
        report_head_sha: report.head_sha,
    };
    match deps.store.put_risk_decision(run_id, &item).await {
        Ok(RiskDecisionWrite::Recorded) => answer(run_id, caller, true, item.view()),
        Ok(RiskDecisionWrite::Exists(stored)) => replay(run_id, caller, &body, &stored),
        Err(e @ StoreError::NotSetUp(_)) => not_set_up(run_id, &e),
        Err(e) => unavailable(&e, "retry"),
    }
}

/// `GET /v1/risk/calibration`.
pub(crate) async fn calibration<S: Store, B: Blobs, E: Execution>(
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let mut out = RiskCalibrationResponse::default();
    let mut logs: Vec<String> = Vec::new();
    let mut token: Option<String> = None;
    let started = tokio::time::Instant::now();
    'pages: for page in 1..=MAX_RUN_PAGES {
        let (runs, next) = match deps.store.list_runs(caller, token.as_deref()).await {
            Ok(p) => p,
            Err(StoreError::BadCursor) => {
                return error(400, "bad-request", "the list of runs could not be read");
            }
            Err(e) => return unavailable(&e, "retry"),
        };
        for run in runs {
            // `list_runs` reads the caller's partition only; the owner is checked again so no other caller's run is counted.
            if run.owner_principal_arn != caller {
                continue;
            }
            if started.elapsed() >= crate::run_index::TOTAL_BUDGET {
                out.partial = true;
                break 'pages;
            }
            match deps.store.risk_decisions(&run.run_id, Some(1)).await {
                Ok((items, _)) => out.count(items.first().map(|i| i.decision)),
                Err(e) => {
                    out.partial = true;
                    logs.push(format!("risk decisions of run {}: {e}", run.run_id));
                }
            }
        }
        token = next;
        if token.is_none() {
            break;
        }
        if page == MAX_RUN_PAGES {
            out.partial = true;
        }
    }
    let (resp, mut more) = json(200, &out);
    more.splice(0..0, logs);
    (resp, more)
}

/// The decisions of the run detail: one page newest first. `None` when the read succeeded and found none, so the detail is the one of
/// before; a failed read is `unread` with one line for the log.
pub(crate) async fn history_of<S: Store>(
    store: &S,
    run_id: &str,
    logs: &mut Vec<String>,
) -> Option<RiskDecisionHistory> {
    match store.risk_decisions(run_id, None).await {
        Ok((items, more)) if items.is_empty() && !more => None,
        Ok((items, more)) => Some(RiskDecisionHistory {
            decisions: items.iter().map(RiskDecisionItem::view).collect(),
            more,
            unread: false,
        }),
        Err(e) => {
            logs.push(format!("risk decisions of run {run_id}: {e}"));
            Some(RiskDecisionHistory {
                decisions: Vec::new(),
                more: false,
                unread: true,
            })
        }
    }
}

/// Drops the oldest decisions of `detail` until it fits one reply ([`crate::handler::detail_fits_a_reply`]) and says `more` when it
/// dropped any. The size is counted once and lowered by each dropped decision, so a long history costs one more serialization, not one per
/// decision; the last loop checks the whole detail again and catches what the count could not.
pub(crate) fn fit(detail: &mut harness_protocol::api::v1::RunDetail) {
    use harness_protocol::direct::event_body_bytes;
    if crate::handler::detail_fits_a_reply(detail) {
        return;
    }
    let mut size = serde_json::to_vec(&*detail).map_or(usize::MAX, |b| event_body_bytes(&b));
    let Some(history) = detail.risk_decisions.as_mut() else {
        return;
    };
    history.more = true;
    while size > MAX_REQUEST_BYTES {
        let Some(oldest) = history.decisions.pop() else {
            break;
        };
        size =
            size.saturating_sub(serde_json::to_vec(&oldest).map_or(size, |b| event_body_bytes(&b)));
    }
    while !crate::handler::detail_fits_a_reply(detail)
        && detail
            .risk_decisions
            .as_mut()
            .is_some_and(|h| h.decisions.pop().is_some())
    {}
}
