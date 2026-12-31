//! Issue 1283 (protocol 1.85.0): the limits that can stop the work of a run, the use the stage measured against each, and where both come from.
//!
//! - **The measured use of a model's tokens-per-minute quota.** `ModelQuota.use` ([`MeasuredUse`]) on a row of `GET /v1/direct/models`: the
//!   stage reads the quota itself from Service Quotas (issue 1212) and its use from CloudWatch, the highest minute of the metric
//!   [`TPM_USE_METRIC`] in the namespace [`TPM_USE_NAMESPACE`] for the row's model id over the last [`TPM_USE_WINDOW_MIN`] minutes, in the row's
//!   Region and the stage's own account. `source` names where the number came from. A read that fails is `unread` with its reason and refuses
//!   nothing.
//! - **The account's limits.** `GET /v1/limits` ([`LimitsResponse`]): the applied quotas of the stage's own account that cap sessions and the
//!   runs that work at once ([`AccountLimit`]: the active sessions of AgentCore, [`SESSIONS_QUOTA_CODE`]; the rate of new runtime sessions,
//!   [`SESSION_RATE_QUOTA_CODE`]; both of Service Quotas service [`AGENTCORE_SERVICE_CODE`]; each with the unit and the period Service Quotas
//!   answered for it, [`AccountLimit::unit`] and [`AccountLimit::period`]), with the sessions in use the stage measured beside
//!   the session quota (the highest minute of [`SESSIONS_METRIC`] over the last [`SESSIONS_WINDOW_MIN`] minutes: every runtime session of the
//!   account in the Region, one per run that works) and the source of both.
//! - **The runs a throttle holds back.** `LimitsResponse.throttled` ([`ThrottledRun`]): the caller's active runs whose current session holds a
//!   throttled provider retry, with the model and the count. The first such retry is the signal (`ham_core::limits` holds the rule).
//!   `GET /v1/limits?only=throttled` ([`LIMITS_ONLY_QUERY`], [`ONLY_THROTTLED`]) answers these runs alone and reads no account quota and no
//!   metric: the read of the terminal app, which shows nothing else.
//!
//! Every member is optional and left out when absent, so a model row without `use` is byte for byte a row of 1.84.0. An older client never
//! calls `GET /v1/limits` and skips the member `use` (the row allows unknown members), so neither needs the 409 of the root contract.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The CloudWatch namespace of the measured use of a tokens-per-minute quota.
pub const TPM_USE_NAMESPACE: &str = "AWS/Bedrock";
/// The CloudWatch metric of the measured use: the tokens-per-minute quota a model's calls consumed, as Bedrock estimates it (cache writes and
/// the output burndown counted; the reservation of a call's `max_tokens` is not).
pub const TPM_USE_METRIC: &str = "EstimatedTPMQuotaUsage";
/// The dimension of the metric that names the model: the model id of the row (an inference profile id for a cross-Region route).
pub const TPM_USE_DIMENSION: &str = "ModelId";
/// The minutes of the window the measured use is the highest minute of.
pub const TPM_USE_WINDOW_MIN: u32 = 15;
/// The CloudWatch namespace of the sessions in use: AgentCore's own metrics.
pub const SESSIONS_NAMESPACE: &str = "AWS/Bedrock-AgentCore";
/// The CloudWatch metric of the sessions in use: the active sessions of the account in a Region, once per minute.
pub const SESSIONS_METRIC: &str = "ActiveSessionCount";
/// The dimension and value of [`SESSIONS_METRIC`] that names the runtime sessions (the sessions of runs), not those of the built-in tools.
pub const SESSIONS_DIMENSION: (&str, &str) = ("Service", "AgentCore.Runtime");
/// The minutes of the window the sessions in use are the highest minute of.
pub const SESSIONS_WINDOW_MIN: u32 = 5;
/// The Service Quotas service code of AgentCore.
pub const AGENTCORE_SERVICE_CODE: &str = "bedrock-agentcore";
/// The quota code of the active session workloads of AgentCore in an account and Region: one run works in one session, so it caps the runs that
/// work at once.
pub const SESSIONS_QUOTA_CODE: &str = "L-3E5722B2";
/// The quota code of the rate of new runtime sessions of AgentCore ("Rate of new Runtime session creation", read with ListServiceQuotas of
/// service [`AGENTCORE_SERVICE_CODE`]): it caps how many runs can start in a period. The period and the unit are the quota's own, as Service
/// Quotas answers them ([`AccountLimit::period`]).
pub const SESSION_RATE_QUOTA_CODE: &str = "L-8EE2AEA2";
/// The query word of `GET /v1/limits` that narrows the answer: [`ONLY_THROTTLED`] is the one value.
pub const LIMITS_ONLY_QUERY: &str = "only";
/// `only=throttled`: the caller's throttled runs alone, with no account limit and no read of Service Quotas or CloudWatch.
pub const ONLY_THROTTLED: &str = "throttled";
/// The most runs [`LimitsResponse::throttled`] names; the answer says `partial` when it left some out.
pub const MAX_THROTTLED_RUNS: usize = 20;

/// Whether a number was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum UseState {
    /// The stage read the number.
    Read,
    /// The stage could not read it; `reason` says why. Nothing is refused for it.
    Unread,
}

/// The use the stage measured of a tokens-per-minute quota (`ModelQuota.use`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeasuredUse {
    pub state: UseState,
    /// The tokens per minute of the highest minute of the window; present when read (0 when the window holds no data).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_minute: Option<u64>,
    /// The minutes the window covers.
    pub window_minutes: u32,
    /// Where the number comes from, in words: the metric, its namespace and dimension, the Region and the account.
    pub source: String,
    /// Why it was not read; present for `unread`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// What a limit counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LimitKind {
    /// The sessions that work at once; one run is one session, so it caps the runs that work at once.
    Sessions,
    /// The sessions that may start in the period of the quota ([`AccountLimit::period`]).
    SessionStarts,
}

/// The period of a quota as Service Quotas answers it (`Period` of GetServiceQuota): `value` of `unit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuotaPeriod {
    pub value: u32,
    /// The unit in lower case: `second`, `minute`, `hour`, `day`, `week`, `millisecond` or `microsecond` (Service Quotas' `PeriodUnit`).
    pub unit: String,
}

/// One applied quota of the stage's own account and the count in use against it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountLimit {
    pub kind: LimitKind,
    /// The Service Quotas service code.
    pub service: String,
    /// The quota code.
    pub code: String,
    pub account: String,
    pub region: String,
    pub state: UseState,
    /// The applied value; present when read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u64>,
    /// Why the value was not read; present for `unread`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The unit Service Quotas answered for the quota (its `Unit`, such as `None` for a count); absent when it named none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// The period Service Quotas answered for the quota (its `Period`); absent for a quota without one, such as the sessions at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<QuotaPeriod>,
    /// The count in use; absent for a limit the stage does not count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_use: Option<InUse>,
}

/// The count in use against an [`AccountLimit`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InUse {
    pub state: UseState,
    /// The count; present when read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// Where the count comes from, in words.
    pub source: String,
    /// The count is a lower bound: the stage stopped counting at a page limit. Left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_least: bool,
    /// Why the count was not read; present for `unread`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One of the caller's active runs whose current session holds a throttled provider retry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThrottledRun {
    pub run_id: String,
    /// The model id the session is on; absent when its events do not name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The throttled retries of the session, from the first.
    pub retries: u32,
    /// The number of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<u32>,
    /// When the newest throttled retry was written (RFC 3339).
    pub last_at: String,
}

/// `GET /v1/limits` (protocol 1.85.0, issue 1283).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LimitsResponse {
    /// The account's limits of sessions, in the stage's Region.
    #[serde(default)]
    pub limits: Vec<AccountLimit>,
    /// The caller's active runs whose current session holds a throttled retry, newest first.
    #[serde(default)]
    pub throttled: Vec<ThrottledRun>,
    /// Some of the caller's active runs were not looked at (a time or page limit, a read that failed): `throttled` may lack some. Left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Protocol 1.95.0: a deploy holds the stage's deploy lock, the mark a start reads. Left out when false and when the lock could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub updating: bool,
}
