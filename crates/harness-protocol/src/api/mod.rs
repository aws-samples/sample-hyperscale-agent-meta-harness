//! Control API types and route tables.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod internal;
pub mod v1;

/// One HTTP route; [`crate::export`] attaches its request and response schemas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    pub operation_id: &'static str,
    pub summary: &'static str,
}

const fn route(
    method: &'static str,
    path: &'static str,
    operation_id: &'static str,
    summary: &'static str,
) -> Route {
    Route {
        method,
        path,
        operation_id,
        summary,
    }
}

/// Public API `/v1` (AWS_IAM; owner check on every route; Deny for `harness-worker-session`).
pub const V1_ROUTES: &[Route] = &[
    route(
        "POST",
        "/v1/direct/runs",
        "startDirectRun",
        "Start a direct run: the prompt, one model and the user's rules go to Cline unchanged (direct stage only)",
    ),
    route(
        "POST",
        "/v1/direct/runs/check",
        "checkDirectRun",
        "Check a start without starting it: the body of a start in, every repository refusal the start would get out; nothing is written (direct stage only)",
    ),
    route(
        "GET",
        "/v1/direct/models",
        "listDirectModels",
        "The models a direct run may name, the default marked (direct stage only)",
    ),
    route("GET", "/v1/runs", "listRuns", "List the caller's runs"),
    route(
        "GET",
        "/v1/decisions",
        "listDecisions",
        "The open decision records of the caller's runs, needed-by time first (issue 1262); a record moves no run",
    ),
    route(
        "GET",
        "/v1/costs",
        "listCosts",
        "The caller's cost totals by run, by model and by UTC day, with the price table's version (issue 21; declared, answered 422 costs-not-served until it is served)",
    ),
    route(
        "GET",
        "/v1/limits",
        "listLimits",
        "The applied session quotas of the stage's account with the count in use, and the caller's active runs a throttled retry holds back (issue 1283)",
    ),
    route("GET", "/v1/runs/{runId}", "getRun", "Read one run"),
    route(
        "POST",
        "/v1/runs/{runId}/cancel",
        "cancelRun",
        "Cancel a run",
    ),
    route(
        "POST",
        "/v1/runs/{runId}/input",
        "answerInput",
        "Answer the question a direct run's Cline is waiting on: a new prompt, a fresh session, another model, or finish (direct stage only)",
    ),
    route(
        "POST",
        "/v1/runs/{runId}/messages",
        "sendMessage",
        "Send a message to a running Cline: delivered at the end of its turn (next) or by an interrupt (now), with a status the server keeps; the id is the client's idempotency key (direct stage only)",
    ),
    route(
        "GET",
        "/v1/runs/{runId}/messages",
        "listMessages",
        "The run's messages with their statuses, the current session and whether the run still takes messages (direct stage only)",
    ),
    route(
        "GET",
        "/v1/runs/{runId}/messages/{messageId}",
        "getMessage",
        "One message and its status (direct stage only)",
    ),
    route(
        "POST",
        "/v1/runs/{runId}/messages/{messageId}/withdraw",
        "withdrawMessage",
        "Withdraw a message nobody has claimed yet (pending or held; direct stage only)",
    ),
    route(
        "POST",
        "/v1/runs/{runId}/watch/ack",
        "ackWatchTransition",
        "Record that a reader of the run's watch session acknowledged one transition (issue 1245); the same id again is recorded once",
    ),
    // Issue 763 (protocol 1.90.0): a person's decision on the run's risk report, and the count of the caller's decisions.
    route(
        "POST",
        "/v1/runs/{runId}/decision",
        "recordRiskDecision",
        "Record a reviewer's decision on the run's advisory risk report; the same decisionId again is recorded once; it moves no run",
    ),
    route(
        "GET",
        "/v1/risk/calibration",
        "getRiskCalibration",
        "Count the caller's runs with a risk decision and how many of their newest decisions accept the report; nothing enforces anything",
    ),
    route(
        "GET",
        "/v1/runs/{runId}/events",
        "getEvents",
        "Cursor read of one event shard",
    ),
    route(
        "GET",
        "/v1/runs/{runId}/artifacts",
        "listArtifacts",
        "Artifact list",
    ),
    route(
        "POST",
        "/v1/runs/{runId}/artifacts/{artifactId}/download-url",
        "createDownloadUrl",
        "Presigned URL with its true expiry",
    ),
    route("GET", "/v1/models", "listModels", "Catalog with exclusions"),
    route("GET", "/v1/whoami", "whoAmI", "Caller identity"),
    route(
        "POST",
        "/v1/prompt-help",
        "helpPrompt",
        "A clearer wording of a prompt from the helper model, for the New run form to show beside the typed text: a suggestion or none, with a state word; nothing is stored",
    ),
    route(
        "GET",
        "/v1/repos",
        "listRepos",
        "The repository allowlist (ham doctor)",
    ),
    route(
        "POST",
        "/v1/admin/repos",
        "adminRepos",
        "Allow or deny a repository (ham-admin repos; operator principal only)",
    ),
];

/// Internal API `/internal` (private API Gateway; only `harness-worker-session` may call it).
pub const INTERNAL_ROUTES: &[Route] = &[
    route(
        "POST",
        "/internal/creds",
        "refreshCredentials",
        "Re-mint session credentials after the goal, session and nonce checks",
    ),
    route(
        "POST",
        "/internal/heartbeat",
        "heartbeat",
        "SendTaskHeartbeat for the caller's open turn",
    ),
    route(
        "POST",
        "/internal/turn-complete",
        "completeTurn",
        "SendTaskSuccess for the caller's open turn; carries no verdict",
    ),
    route(
        "POST",
        "/internal/report-complete",
        "completeReport",
        "The clean-checkout test report that ran after the caller's turn-complete has ended; ends the wait for it",
    ),
    route(
        "POST",
        "/internal/events",
        "postEvents",
        "Store agent events; returns pending steer, cancel and approval answers and the notices of pending messages",
    ),
    route(
        "POST",
        "/internal/message-session",
        "reportMessageSession",
        "agentd reports its incarnation and its session (the epoch); messages pending in an older session become held",
    ),
    route(
        "POST",
        "/internal/message-claim",
        "claimMessages",
        "agentd claims pending messages before it sends them: one conditional write each, fenced by generation and session",
    ),
    route(
        "POST",
        "/internal/message-seal",
        "sealMessages",
        "agentd asks whether anything is pending; if not, admission closes in the same write",
    ),
    route(
        "POST",
        "/internal/message-outcome",
        "postMessageOutcome",
        "agentd reports that a claimed message was submitted, failed, released or rejected",
    ),
    route(
        "POST",
        "/internal/message-history",
        "listDeliveredMessages",
        "agentd asks, at the start of a session, for the user's messages that were delivered in earlier sessions of the run; it reads and changes nothing",
    ),
    route(
        "POST",
        "/internal/research/search",
        "researchSearch",
        "Search the web through the stage's research route (Tavily); served by the research-api Lambda, not worker-api",
    ),
    route(
        "POST",
        "/internal/research/fetch",
        "researchFetch",
        "Fetch pages the run has seen as stored research items; served by research-api",
    ),
    route(
        "POST",
        "/internal/research/repo",
        "researchRepo",
        "Start the download of one public GitHub repository as a stored research item (a job); served by research-api",
    ),
    route(
        "POST",
        "/internal/research/job",
        "researchJob",
        "Ask after a research job; served by research-api",
    ),
    route(
        "POST",
        "/internal/research/limits",
        "researchLimits",
        "Read the run's research limits and use; research-api answers disabled when research is off for the run",
    ),
];

/// Error body for every non-2xx response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    pub code: String,
    /// The exact reason shown in `ham`.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}
