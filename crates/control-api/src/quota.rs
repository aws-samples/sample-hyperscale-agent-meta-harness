//! Issue 1212: the tokens-per-minute quota of a model in the stage's own account, read at run time.
//!
//! Each row of `engine/catalog/models.json` names the Service Quotas code of the tokens-per-minute quota of its route (`tpmQuotaCode`, service code
//! `bedrock`, in the row's Region: Converse for a Converse row, the Mantle input tokens-per-minute quota for a row on the Mantle Responses route, issue 1332).
//! The stage reads that quota with its own role (`Execution::tpm_quota`; `SfnExecution` calls GetServiceQuota in
//! the row's Region) before it creates a run (`direct::start_prepared`, where the start, the retry and the resume end) and for `GET /v1/direct/models`.
//! Nothing is kept between requests, so a changed quota is seen by the next call.
//!
//! - A Value of 0 is [`QuotaState::Zero`]: every call of the model would be throttled, so a start is refused with 422 [`MODEL_QUOTA_ZERO`] and only the
//!   idempotency claim is written. This refuses a run that cannot call its model, like `compute-unavailable`; it is no gate on the work, so it has no setting.
//! - A Value above 0 is [`QuotaState::Available`].
//! - Every other answer is [`QuotaState::Unread`] with its reason: no such quota (NoSuchResource: the service holds no such quota code, or the quota's applied value is not available), a refused read
//!   (AccessDenied: the stage's own setup), a throttle, a fault of the service, an answer without a value, or no answer within [`READ_BOUND`]. An unread
//!   quota refuses nothing.
//! - [`QuotaRead::NotAsked`] is an execution client that reads no quota (the default of the trait): the start logs nothing and the list leaves the member out.

use crate::handler::{Execution, Reply, error};
use harness_protocol::api::v1::{ModelList, ModelQuota, QuotaState};
use std::time::Duration;

/// The code of the refusal of a start on a model whose quota is 0.
pub const MODEL_QUOTA_ZERO: &str = "model-quota-zero";

/// The longest one read may take before it counts as unread; the start and the list pass it to [`read`].
pub const READ_BOUND: Duration = Duration::from_secs(2);

/// The service code of the quotas of Bedrock in Service Quotas.
pub const SERVICE_CODE: &str = "bedrock";

/// What one quota read gave, before it is judged.
#[derive(Clone, Debug, PartialEq)]
pub enum QuotaRead {
    /// The execution client reads no quota.
    NotAsked,
    /// Service Quotas answered this Value.
    Value(f64),
    /// The read gave no value; the text says why.
    Unread(String),
}

/// Review of issue 1283: what one read of an account quota gave, with the unit and the period Service Quotas answered for it, so a limit names
/// the quota's own period and never assumes one.
#[derive(Clone, Debug, PartialEq)]
pub enum AccountQuota {
    /// The execution client reads no quota.
    NotAsked,
    /// Service Quotas answered this value, with its `Unit` and its `Period` (`(value, unit in lower case)`) when it named them.
    Value {
        value: f64,
        unit: Option<String>,
        period: Option<(u32, String)>,
    },
    /// The read gave no value; the text says why.
    Unread(String),
}

impl From<QuotaRead> for AccountQuota {
    fn from(r: QuotaRead) -> Self {
        match r {
            QuotaRead::NotAsked => Self::NotAsked,
            QuotaRead::Value(value) => Self::Value {
                value,
                unit: None,
                period: None,
            },
            QuotaRead::Unread(why) => Self::Unread(why),
        }
    }
}

impl From<AccountQuota> for QuotaRead {
    fn from(q: AccountQuota) -> Self {
        match q {
            AccountQuota::NotAsked => Self::NotAsked,
            AccountQuota::Value { value, .. } => Self::Value(value),
            AccountQuota::Unread(why) => Self::Unread(why),
        }
    }
}

/// The quota of `code` in `region`, read through `execution` within `bound`, as the wire names it; `None` when the client reads no quota.
pub async fn read<E: Execution>(
    execution: &E,
    account: &str,
    region: &str,
    code: &str,
    bound: Duration,
) -> Option<ModelQuota> {
    let got = match tokio::time::timeout(bound, execution.tpm_quota(region, code)).await {
        Ok(r) => r,
        Err(_) => QuotaRead::Unread(format!(
            "no answer from Service Quotas within {} ms",
            bound.as_millis()
        )),
    };
    let quota = |state, value, reason| ModelQuota {
        code: code.to_string(),
        account: account.to_string(),
        region: region.to_string(),
        state,
        value,
        reason,
        used: None,
    };
    match got {
        QuotaRead::NotAsked => None,
        QuotaRead::Value(v) if v.is_finite() && v <= 0.0 => {
            Some(quota(QuotaState::Zero, Some(0), None))
        }
        // A whole number of tokens per minute; the read holds a double (30000000.0). A value past the largest u64 saturates, and a fraction above 0
        // stays above 0.
        QuotaRead::Value(v) if v.is_finite() => Some(quota(
            QuotaState::Available,
            Some(v.round().max(1.0) as u64),
            None,
        )),
        QuotaRead::Value(v) => Some(quota(
            QuotaState::Unread,
            None,
            Some(format!(
                "Service Quotas answered a value that is no number ({v})"
            )),
        )),
        QuotaRead::Unread(why) => Some(quota(QuotaState::Unread, None, Some(why))),
    }
}

/// The words of the refusal of a start on the model `name` (`id`) whose quota `q` is 0.
pub fn zero_message(name: &str, id: &str, q: &ModelQuota) -> String {
    format!(
        "{name} ({id}) cannot run on this stage: its tokens-per-minute quota {} is 0 in account {} ({}), so every call of the model would be throttled. \
         The run was not started. The account owner can raise the quota in Service Quotas (service Amazon Bedrock, quota code {}), or you can pick another model.",
        q.code, q.account, q.region, q.code
    )
}

/// The one log line of a read at a start.
pub fn start_line(id: &str, q: &ModelQuota) -> String {
    match q.state {
        QuotaState::Zero => format!(
            "start refused for model {id}: the tokens-per-minute quota {} is 0 in account {} ({})",
            q.code, q.account, q.region
        ),
        QuotaState::Available => format!(
            "the tokens-per-minute quota {} of model {id} is {} in account {} ({}); the run starts",
            q.code,
            q.value.unwrap_or_default(),
            q.account,
            q.region
        ),
        QuotaState::Unread => format!(
            "the tokens-per-minute quota {} of model {id} was not read in account {} ({}): {}; the run starts",
            q.code,
            q.account,
            q.region,
            q.reason.as_deref().unwrap_or("no reason given")
        ),
    }
}

/// The 422 of a start on the model `name` (`id`) whose quota `q` is 0, with its log line.
pub fn refusal(name: &str, id: &str, q: &ModelQuota) -> Reply {
    let (resp, _) = error(422, MODEL_QUOTA_ZERO, &zero_message(name, id, q));
    (resp, vec![start_line(id, q)])
}

/// The rows of `list` with the state of their quota (`tpmQuota`): each distinct (Region, code) of the rows that name a code in `catalog` is read once, all at
/// once, each within `bound`. A failed read is an unread row and never fails the list; a client that reads no quota leaves the member out.
pub async fn annotate<E: Execution>(
    list: &mut ModelList,
    catalog: &ham_core::models::Catalog,
    execution: &E,
    account: &str,
    bound: Duration,
) {
    let code_of = |id: &str, engine: Option<harness_protocol::common::Engine>| {
        catalog
            .for_engine(harness_protocol::common::Engine::or_default(engine))
            .and_then(|l| l.models().iter().find(|m| m.id == id))
            .and_then(|m| m.tpm_quota_code.clone().map(|c| (m.region.clone(), c)))
    };
    let mut wanted: Vec<(String, String)> = Vec::new();
    for row in &list.models {
        if let Some(k) = code_of(&row.id, row.engine)
            && !wanted.contains(&k)
        {
            wanted.push(k);
        }
    }
    let reads: Vec<_> = wanted
        .iter()
        .map(|(region, code)| read(execution, account, region, code, bound))
        .collect();
    let width = reads.len();
    let got = crate::run_index::join_bounded(reads, width).await;
    for row in &mut list.models {
        if let Some(k) = code_of(&row.id, row.engine)
            && let Some(i) = wanted.iter().position(|w| *w == k)
        {
            row.tpm_quota = got.get(i).cloned().flatten();
        }
    }
}
