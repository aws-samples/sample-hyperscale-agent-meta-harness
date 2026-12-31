//! Issue 1283: the limits that can stop work, the use the stage measured against each, and where both come from.
//!
//! - [`annotate_use`] adds the measured use to each row of `GET /v1/direct/models` that carries a read tokens-per-minute quota
//!   (`ModelQuota.use`): one read of the metric `EstimatedTPMQuotaUsage` per distinct (Region, model id), all at once, each within the bound; the
//!   highest minute of the last [`TPM_USE_WINDOW_MIN`] minutes. A failed or late read is `unread` with its reason; a client that reads no metric
//!   leaves the member out. It never fails the list and never refuses a start.
//! - [`list`] answers `GET /v1/limits` ([`LimitsResponse`]): the applied session quotas of the stage's own account
//!   ([`SESSIONS_QUOTA_CODE`], [`SESSION_RATE_QUOTA_CODE`] of [`AGENTCORE_SERVICE_CODE`]) with the sessions in use (AgentCore's
//!   [`SESSIONS_METRIC`]) beside the session quota, and the caller's active runs whose current session holds a throttled retry (`ham_core::limits::throttle_of` over the tail of
//!   the run's direct agent, the tail the run list reads). Every read is bounded; nothing is kept between requests and nothing is written.
//!   Each account limit carries the unit and the period Service Quotas answered for it. `?only=throttled` (the read of the terminal app) answers
//!   the throttled runs alone and reads no account quota and no metric; another value of the word is a 400.

use crate::admission::{a_deploy_is_at_work, now_epoch_s};
use crate::handler::{Blobs, Deps, Execution, Reply, Store, V1Request, error, json};
use crate::quota::{AccountQuota, QuotaRead};
use harness_protocol::api::v1::{ModelList, QuotaState};
use harness_protocol::goal::GoalStatus;
use harness_protocol::limits::{
    AGENTCORE_SERVICE_CODE, AccountLimit, InUse, LIMITS_ONLY_QUERY, LimitKind, LimitsResponse,
    MAX_THROTTLED_RUNS, MeasuredUse, ONLY_THROTTLED, QuotaPeriod, SESSION_RATE_QUOTA_CODE,
    SESSIONS_DIMENSION, SESSIONS_METRIC, SESSIONS_NAMESPACE, SESSIONS_QUOTA_CODE,
    SESSIONS_WINDOW_MIN, TPM_USE_DIMENSION, TPM_USE_METRIC, TPM_USE_NAMESPACE, TPM_USE_WINDOW_MIN,
    ThrottledRun, UseState,
};
use std::time::{Duration, Instant};

/// The pages of the caller's runs the throttle look reads.
pub const RUN_PAGES: usize = 2;
/// The time the throttle look may spend on the tails of the caller's active runs.
pub const TAIL_BUDGET: Duration = Duration::from_secs(6);
/// Tail reads in flight at once.
const TAIL_WIDTH: usize = 8;

/// Where the measured use of `model` in `region` comes from, in words.
pub fn use_source(model: &str, region: &str, account: &str) -> String {
    format!(
        "CloudWatch {TPM_USE_NAMESPACE} {TPM_USE_METRIC} ({TPM_USE_DIMENSION} {model}), highest minute of the last {TPM_USE_WINDOW_MIN} min, {region}, account {account}"
    )
}

/// Where the sessions in use come from, in words.
pub fn sessions_source(region: &str, account: &str) -> String {
    let (dim, value) = SESSIONS_DIMENSION;
    format!(
        "CloudWatch {SESSIONS_NAMESPACE} {SESSIONS_METRIC} ({dim} {value}), highest minute of the last {SESSIONS_WINDOW_MIN} min, {region}, account {account}: every runtime session of the account there, one per run that works"
    )
}

fn use_of(read: QuotaRead, source: String) -> Option<MeasuredUse> {
    let (state, tokens_per_minute, reason) = match read {
        QuotaRead::NotAsked => return None,
        QuotaRead::Value(v) if v.is_finite() => {
            (UseState::Read, Some(v.max(0.0).round() as u64), None)
        }
        QuotaRead::Value(v) => (
            UseState::Unread,
            None,
            Some(format!(
                "CloudWatch answered a value that is no number ({v})"
            )),
        ),
        QuotaRead::Unread(why) => (UseState::Unread, None, Some(why)),
    };
    Some(MeasuredUse {
        state,
        tokens_per_minute,
        window_minutes: TPM_USE_WINDOW_MIN,
        source,
        reason,
    })
}

async fn bounded<R: From<QuotaRead>>(
    read: impl std::future::Future<Output = R>,
    bound: Duration,
    what: &str,
) -> R {
    match tokio::time::timeout(bound, read).await {
        Ok(r) => r,
        Err(_) => QuotaRead::Unread(format!(
            "no answer from {what} within {} ms",
            bound.as_millis()
        ))
        .into(),
    }
}

/// The measured use of each row's quota in `list`, read through `execution` within `bound`.
pub async fn annotate_use<E: Execution>(
    list: &mut ModelList,
    execution: &E,
    account: &str,
    bound: Duration,
) {
    let mut wanted: Vec<(String, String)> = Vec::new();
    for row in &list.models {
        if let Some(q) = row
            .tpm_quota
            .as_ref()
            .filter(|q| q.state != QuotaState::Unread)
        {
            let k = (q.region.clone(), row.id.clone());
            if !wanted.contains(&k) {
                wanted.push(k);
            }
        }
    }
    let reads: Vec<_> = wanted
        .iter()
        .map(|(region, model)| {
            bounded(
                execution.tpm_use(region, model, TPM_USE_WINDOW_MIN),
                bound,
                "CloudWatch",
            )
        })
        .collect();
    let width = reads.len();
    let got = crate::run_index::join_bounded(reads, width).await;
    for row in &mut list.models {
        let id = row.id.clone();
        if let Some(q) = row.tpm_quota.as_mut()
            && let Some(i) = wanted.iter().position(|(r, m)| *r == q.region && *m == id)
        {
            q.used = use_of(got[i].clone(), use_source(&id, &q.region, account));
        }
    }
}

fn limit_of(
    kind: LimitKind,
    code: &str,
    account: &str,
    region: &str,
    read: AccountQuota,
) -> Option<AccountLimit> {
    let (state, value, reason, unit, period) = match read {
        AccountQuota::NotAsked => return None,
        AccountQuota::Value {
            value,
            unit,
            period,
        } if value.is_finite() => (
            UseState::Read,
            Some(value.max(0.0).round() as u64),
            None,
            unit,
            period.map(|(value, unit)| QuotaPeriod { value, unit }),
        ),
        AccountQuota::Value { value, .. } => (
            UseState::Unread,
            None,
            Some(format!(
                "Service Quotas answered a value that is no number ({value})"
            )),
            None,
            None,
        ),
        AccountQuota::Unread(why) => (UseState::Unread, None, Some(why), None, None),
    };
    Some(AccountLimit {
        kind,
        service: AGENTCORE_SERVICE_CODE.to_string(),
        code: code.to_string(),
        account: account.to_string(),
        region: region.to_string(),
        state,
        value,
        reason,
        unit,
        period,
        in_use: None,
    })
}

fn in_use_of(read: QuotaRead, source: String) -> Option<InUse> {
    let (state, count, reason) = match read {
        QuotaRead::NotAsked => return None,
        QuotaRead::Value(v) if v.is_finite() => {
            (UseState::Read, Some(v.max(0.0).round() as u64), None)
        }
        QuotaRead::Value(v) => (
            UseState::Unread,
            None,
            Some(format!(
                "CloudWatch answered a value that is no number ({v})"
            )),
        ),
        QuotaRead::Unread(why) => (UseState::Unread, None, Some(why)),
    };
    Some(InUse {
        state,
        count,
        source,
        at_least: false,
        reason,
    })
}

/// The account's limits of sessions, each read within `bound`.
async fn account_limits<E: Execution>(
    execution: &E,
    account: &str,
    bound: Duration,
) -> Vec<AccountLimit> {
    let region = execution
        .region()
        .unwrap_or_else(|| "the stage's Region".to_string());
    let (sessions, rate, running) = tokio::join!(
        bounded(
            execution.account_quota_of(AGENTCORE_SERVICE_CODE, SESSIONS_QUOTA_CODE),
            bound,
            "Service Quotas"
        ),
        bounded(
            execution.account_quota_of(AGENTCORE_SERVICE_CODE, SESSION_RATE_QUOTA_CODE),
            bound,
            "Service Quotas"
        ),
        bounded(
            execution.sessions_in_use(SESSIONS_WINDOW_MIN),
            bound,
            "CloudWatch"
        ),
    );
    let mut out = Vec::new();
    if let Some(mut l) = limit_of(
        LimitKind::Sessions,
        SESSIONS_QUOTA_CODE,
        account,
        &region,
        sessions,
    ) {
        l.in_use = in_use_of(running, sessions_source(&region, account));
        out.push(l);
    } else if let Some(in_use) = in_use_of(running, sessions_source(&region, account)) {
        // The quota was not asked, the count was: the limit is named unread so the count has its row.
        out.push(AccountLimit {
            kind: LimitKind::Sessions,
            service: AGENTCORE_SERVICE_CODE.to_string(),
            code: SESSIONS_QUOTA_CODE.to_string(),
            account: account.to_string(),
            region: region.clone(),
            state: UseState::Unread,
            value: None,
            reason: Some("this stage reads no account quota".to_string()),
            unit: None,
            period: None,
            in_use: Some(in_use),
        });
    }
    out.extend(limit_of(
        LimitKind::SessionStarts,
        SESSION_RATE_QUOTA_CODE,
        account,
        &region,
        rate,
    ));
    out
}

/// The caller's active runs whose current session holds a throttled retry, newest first; `true` when some runs were not looked at.
async fn throttled_runs<S: Store>(
    store: &S,
    caller: &str,
    logs: &mut Vec<String>,
) -> (Vec<ThrottledRun>, bool) {
    let mut partial = false;
    let mut active: Vec<String> = Vec::new();
    let mut token: Option<String> = None;
    for page in 1..=RUN_PAGES {
        let (runs, next) = match store.list_runs(caller, token.as_deref()).await {
            Ok(p) => p,
            Err(e) => {
                logs.push(format!("limits: the caller's runs: {e}"));
                return (Vec::new(), true);
            }
        };
        // `list_runs` reads the caller's partition only; the owner is checked again so no other caller's run can reach a row.
        active.extend(
            runs.into_iter()
                .filter(|r| r.owner_principal_arn == caller && r.status == GoalStatus::Active)
                .map(|r| r.run_id),
        );
        token = next;
        if token.is_none() {
            break;
        }
        if page == RUN_PAGES {
            partial = true;
        }
    }
    let deadline = Instant::now() + TAIL_BUDGET;
    let mut out: Vec<ThrottledRun> = Vec::new();
    for chunk in active.chunks(TAIL_WIDTH) {
        let left = deadline.saturating_duration_since(Instant::now());
        let reads = chunk
            .iter()
            .map(|id| {
                store.latest_events(id, crate::input::direct_shard(), crate::input::TAIL_EVENTS)
            })
            .collect();
        let Ok(results) =
            tokio::time::timeout(left, crate::run_index::join_bounded(reads, TAIL_WIDTH)).await
        else {
            logs.push(
                "limits: the tails of the remaining active runs skipped: time budget reached"
                    .into(),
            );
            return (out, true);
        };
        for (id, tail) in chunk.iter().zip(results) {
            match tail {
                Ok(events) => {
                    if let Some(t) = ham_core::limits::throttle_of(&events) {
                        out.push(ThrottledRun {
                            run_id: id.clone(),
                            model: t.model,
                            retries: t.retries,
                            session: t.session,
                            last_at: t.last_at,
                        });
                    }
                }
                Err(e) => {
                    partial = true;
                    logs.push(format!("limits: the tail of run {id}: {e}"));
                }
            }
        }
    }
    if out.len() > MAX_THROTTLED_RUNS {
        out.truncate(MAX_THROTTLED_RUNS);
        partial = true;
    }
    (out, partial)
}

/// `GET /v1/limits`.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let only_throttled = match req.query.get(LIMITS_ONLY_QUERY).map(String::as_str) {
        None => false,
        Some(ONLY_THROTTLED) => true,
        Some(_) => {
            return error(
                400,
                "bad-request",
                &format!("{LIMITS_ONLY_QUERY} takes one value: {ONLY_THROTTLED}"),
            );
        }
    };
    let mut logs: Vec<String> = Vec::new();
    let account = async {
        if only_throttled {
            Vec::new()
        } else {
            account_limits(&deps.execution, &deps.account, crate::quota::READ_BOUND).await
        }
    };
    let (limits, (throttled, partial), lock) = tokio::join!(
        account,
        throttled_runs(&deps.store, caller, &mut logs),
        tokio::time::timeout(crate::quota::READ_BOUND, deps.execution.deploy_lock()),
    );
    let updating = match lock
        .map_err(|e| e.to_string())
        .and_then(|l| l.map_err(|e| e.to_string()))
    {
        Ok(lock) => lock.is_some_and(|l| a_deploy_is_at_work(&l, now_epoch_s())),
        Err(e) => {
            logs.push(format!("limits: the deploy lock could not be read: {e}"));
            false
        }
    };
    let (resp, mut more) = json(
        200,
        &LimitsResponse {
            limits,
            throttled,
            partial,
            updating,
        },
    );
    logs.append(&mut more);
    (resp, logs)
}
