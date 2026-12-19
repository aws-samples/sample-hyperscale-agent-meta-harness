//! `ham risk record <runId> <accept|override|revert> [--reason <text>] [--hotfix-run <runId>] [--json]` and `ham risk calibration [--json]`:
//! a reviewer's decision on a run's advisory risk report, recorded on the stage, and the count of the caller's decisions with the
//! activation gate of the user's `[risk]` settings.
//!
//! `record` mints the `decisionId` once for the command (a ULID, [`crate::message_routes::mint_message_id`]) and sends it on every retry, so
//! a retried command is recorded once; it keeps nothing on this machine (root invariant 5). It prints the stored decision in the line of
//! `ham watch` (`ham_core::risk_decision::line`), or with `--json` the stage's answer. `calibration` prints
//! `ham_core::risk_decision::calibration_lines`, or with `--json` the stage's answer. A stage that predates the routes is told so in one
//! sentence that names `setup.sh --update` (code `stage-predates-risk-decisions`). Neither form moves a run, and the gate enforces nothing.

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
use crate::json_error::JsonError;
use crate::output::Output;
use ham_core::config::Config;
use ham_core::risk_decision::{Gate, calibration_lines, line};
use ham_core::sanitize::sanitize_line;
use harness_protocol::risk_decision::{RiskDecisionKind, RiskDecisionRequest};

/// The answer of a failed call: the stage's own sentence for a stage without the routes, else the route and the error.
fn failed(out: &Output, what: &str, e: &ApiError) -> i32 {
    let words = match e {
        ApiError::Http { error, .. } if error.code == "stage-predates-risk-decisions" => {
            sanitize_line(&error.message)
        }
        _ => format!("{what}: {e}"),
    };
    out.err_line(format!("ham: {words}"));
    crate::json_error::write(out, &JsonError::refused(e, &words));
    1
}

/// `ham risk record`.
pub async fn record<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    decision: RiskDecisionKind,
    reason: Option<&str>,
    hotfix_run_id: Option<&str>,
    json: bool,
    out: &Output,
) -> i32 {
    let request = RiskDecisionRequest {
        decision_id: crate::message_routes::mint_message_id(),
        decision,
        reason: reason.map(str::to_string),
        hotfix_run_id: hotfix_run_id.map(str::to_string),
    };
    let answer = match api.record_risk_decision(run_id, &request).await {
        Ok(a) => a,
        Err(e) => {
            return failed(out, &format!("risk record {}", sanitize_line(run_id)), &e);
        }
    };
    if json {
        out.out_line(serde_json::json!(answer));
    } else {
        out.out_line(line(&answer.decision));
        if !answer.recorded {
            out.out_line(
                "recorded before: this decision id was stored already, so nothing new was written",
            );
        }
    }
    0
}

/// `ham risk calibration`.
pub async fn calibration<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    json: bool,
    out: &Output,
) -> i32 {
    let answer = match api.risk_calibration().await {
        Ok(a) => a,
        Err(e) => return failed(out, "risk calibration", &e),
    };
    if json {
        out.out_line(serde_json::json!(answer));
    } else {
        for l in calibration_lines(Gate::of(cfg), &answer) {
            out.out_line(l);
        }
    }
    0
}
