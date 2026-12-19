//! Issue 763 (protocol 1.90.0): a person's decision on a run's advisory risk report.
//!
//! The bundle validator writes the advisory risk report of a run's change with
//! one of three dispositions: `agent-ready`, `agent-draft` or `human-led` ([`DISPOSITIONS`]). A risk decision is what a reviewer decided
//! beside that report: [`RiskDecisionKind::Accept`] (the reviewer agrees with the disposition), [`RiskDecisionKind::Override`] (the
//! reviewer, with authority, goes against it) or [`RiskDecisionKind::Revert`] (the delivered change was later reverted or hotfixed).
//! `POST /v1/runs/{runId}/decision` records one ([`RiskDecisionRequest`], [`RiskDecisionResponse`]); the run detail lists them newest first
//! ([`crate::api::v1::RunDetail::risk_decisions`], [`RiskDecisionHistory`]); `GET /v1/risk/calibration` counts the caller's runs with a
//! decision and how many of their newest decisions accept the report ([`RiskCalibrationResponse`]).
//!
//! The store keeps each decision as two rows of the run's partition with the same members ([`RiskDecisionItem`]): the history row
//! `RISKDEC#<decidedAt>#<decisionId>`, whose fixed-width server time to the millisecond sorts the history by when the service stored it,
//! and the pointer `RISKID#<decisionId>`, written in one transaction with it, which catches a replay of the same `decisionId` whatever the
//! clock says.
//!
//! A decision is a record beside the report. It moves no run, writes no event, changes no check, no outcome label, no delivery and no
//! report, and nothing enforces anything from the counts.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The dispositions of the risk report (`crates/delivery/src/risk.rs`, `disposition`), the only words a decision is recorded beside.
pub const DISPOSITIONS: [&str; 3] = ["agent-ready", "agent-draft", "human-led"];

/// The most runs `GET /v1/risk/calibration` reads: [`crate::decisions::MAX_RUN_PAGES`] pages of control-api's run page (100 runs); the
/// answer says `partial` when more were left. A control-api test holds the two equal.
pub const MAX_CALIBRATION_RUNS: u32 = 1_000;

/// The refusal of an `override` or a `revert` without a reason, in the words of the service and of `ham`.
pub const REASON_REQUIRED: &str = "a reason is required for an override or a revert";

/// What a reviewer decided beside the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RiskDecisionKind {
    /// The reviewer agrees with the report's disposition.
    Accept,
    /// The reviewer, with authority, goes against the report's disposition.
    Override,
    /// The delivered change was later reverted or hotfixed.
    Revert,
}

impl RiskDecisionKind {
    /// The three words, in the order of the enum.
    pub const ALL: [RiskDecisionKind; 3] = [Self::Accept, Self::Override, Self::Revert];

    /// The wire word: `accept`, `override` or `revert`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Override => "override",
            Self::Revert => "revert",
        }
    }

    /// The decision a wire word names; `None` for any other text.
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.word() == word)
    }

    /// Whether the decision needs a reason: an override and a revert do, an accept does not.
    pub fn needs_reason(self) -> bool {
        !matches!(self, Self::Accept)
    }
}

/// The body of `POST /v1/runs/{runId}/decision`. `decisionId` is a ULID that `ham` mints once per command and repeats on every retry: the
/// same id with the same request is recorded once. A member the service does not know is refused.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RiskDecisionRequest {
    pub decision_id: String,
    pub decision: RiskDecisionKind,
    /// Why the reviewer decided so; required for an `override` and a `revert`, at most
    /// [`crate::messages::MAX_MESSAGE_TEXT_BYTES`] bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The later run of the caller that reverted or hotfixed the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotfix_run_id: Option<String>,
}

/// The checks of a request that need no store, in the order the service runs them: `decisionId` is a ULID, an `override` and a `revert`
/// hold a reason with text after trimming ([`REASON_REQUIRED`]), a reason is at most [`crate::messages::MAX_MESSAGE_TEXT_BYTES`] bytes, and
/// a `hotfixRunId` is a ULID other than `run_id`. `Err` is the sentence of the refusal, which repeats no text of the request.
pub fn check_request(request: &RiskDecisionRequest, run_id: &str) -> Result<(), String> {
    if !crate::common::is_ulid(&request.decision_id) {
        return Err("decisionId is a ULID that ham mints for the command: 26 characters".into());
    }
    let reason = request.reason.as_deref().unwrap_or("");
    if request.decision.needs_reason() && reason.trim().is_empty() {
        return Err(REASON_REQUIRED.into());
    }
    if reason.len() > crate::messages::MAX_MESSAGE_TEXT_BYTES {
        return Err(format!(
            "a reason is at most {} bytes",
            crate::messages::MAX_MESSAGE_TEXT_BYTES
        ));
    }
    if let Some(h) = &request.hotfix_run_id
        && (!crate::common::is_ulid(h) || h == run_id)
    {
        return Err(
            "hotfixRunId names a later run of yours: a run id other than this run's".into(),
        );
    }
    Ok(())
}

/// One recorded decision as a reader sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RiskDecisionView {
    pub decision_id: String,
    pub decision: RiskDecisionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotfix_run_id: Option<String>,
    /// The IAM caller the request arrived with; never a member of the request.
    pub principal_arn: String,
    /// The service's clock when it stored the decision, UTC to the millisecond: `YYYY-MM-DDTHH:MM:SS.mmmZ`.
    pub decided_at: String,
    /// The report's `disposition` when the decision was recorded.
    pub report_disposition: String,
    /// The report's `headSha`: the commit the report assessed.
    pub report_head_sha: String,
}

impl RiskDecisionView {
    /// Whether `request` asks for what this decision already holds: the same decision, the same reason as sent and the same hotfix run.
    pub fn same_request(&self, request: &RiskDecisionRequest) -> bool {
        self.decision == request.decision
            && self.reason == request.reason
            && self.hotfix_run_id == request.hotfix_run_id
    }
}

/// The decisions of one run in its detail, newest first by the service's clock.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RiskDecisionHistory {
    pub decisions: Vec<RiskDecisionView>,
    /// Older decisions exist that this read left out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The read of the decisions failed; `decisions` is empty.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
}

/// The answer of `POST /v1/runs/{runId}/decision`: the stored decision; `recorded` is false when the same `decisionId` was stored before
/// and nothing was written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RiskDecisionResponse {
    pub run_id: String,
    pub recorded: bool,
    pub decision: RiskDecisionView,
}

/// The answer of `GET /v1/risk/calibration`: of the caller's runs read, those with at least one decision (`cases`) and the word of each
/// one's newest decision. Agreement is the share of newest labels that are `accept`; it is not a claim that the report was right, and
/// nothing enforces anything from it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RiskCalibrationResponse {
    /// Runs with at least one decision.
    pub cases: u32,
    /// Runs whose newest decision is `accept`.
    pub agreed: u32,
    /// Runs whose newest decision is `override`.
    pub overridden: u32,
    /// Runs whose newest decision is `revert`.
    pub reverted: u32,
    /// `agreed / cases`, a fraction from 0 to 1; absent at 0 cases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreement_rate: Option<f64>,
    /// The runs read.
    pub runs_read: u32,
    /// Runs were left unread: the pages ran out or a read failed.
    pub partial: bool,
}

impl RiskCalibrationResponse {
    /// Counts one run read whose newest decision is `newest` (`None`: the run has no decision).
    pub fn count(&mut self, newest: Option<RiskDecisionKind>) {
        self.runs_read += 1;
        let Some(kind) = newest else {
            return;
        };
        self.cases += 1;
        match kind {
            RiskDecisionKind::Accept => self.agreed += 1,
            RiskDecisionKind::Override => self.overridden += 1,
            RiskDecisionKind::Revert => self.reverted += 1,
        }
        self.agreement_rate = Some(f64::from(self.agreed) / f64::from(self.cases));
    }
}

/// `RUN#<runId>` / `RISKDEC#<decidedAt>#<decisionId>` (the history row) and `RUN#<runId>` / `RISKID#<decisionId>` (the pointer): one
/// decision, both rows with the same members, written in one transaction ([`crate::store::keys::risk_decision_sk`],
/// [`crate::store::keys::risk_decision_id_sk`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RiskDecisionItem {
    pub run_id: String,
    pub decision_id: String,
    pub decision: RiskDecisionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotfix_run_id: Option<String>,
    pub principal_arn: String,
    /// The service's clock when it stored the decision, UTC to the millisecond: `YYYY-MM-DDTHH:MM:SS.mmmZ`.
    pub decided_at: String,
    pub report_disposition: String,
    pub report_head_sha: String,
}

impl RiskDecisionItem {
    /// The decision as a reader sees it.
    pub fn view(&self) -> RiskDecisionView {
        RiskDecisionView {
            decision_id: self.decision_id.clone(),
            decision: self.decision,
            reason: self.reason.clone(),
            hotfix_run_id: self.hotfix_run_id.clone(),
            principal_arn: self.principal_arn.clone(),
            decided_at: self.decided_at.clone(),
            report_disposition: self.report_disposition.clone(),
            report_head_sha: self.report_head_sha.clone(),
        }
    }

    /// The key of the pointer row, `RUN#<runId>` / `RISKID#<decisionId>`; [`crate::store::Keyed::key`] is the history row's.
    pub fn pointer_key(&self) -> crate::store::Key {
        crate::store::Key {
            pk: crate::store::keys::run_pk(&self.run_id),
            sk: crate::store::keys::risk_decision_id_sk(&self.decision_id),
        }
    }
}
