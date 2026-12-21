//! The AgentCore Runtime calls of a run's session: `InvokeAgentRuntime` and `StopRuntimeSession` at a named endpoint, with the retry of
//! the service's `RetryableConflictException`, and `DeleteCapacityProviderSession`, the call that ends an Instances session. Each call
//! is one request and its error mapping.

use aws_sdk_bedrockagentcore::config::http::HttpResponse;
use aws_sdk_bedrockagentcore::error::{
    DisplayErrorContext, ErrorMetadata, ProvideErrorMetadata, SdkError,
};
use aws_sdk_bedrockagentcore::primitives::Blob;

#[derive(Debug, thiserror::Error)]
pub enum AwsError {
    /// `message` is the short text a person reads ([`sdk_error_text`], issue 1463); `detail` is the whole text the SDK gives
    /// (`DisplayErrorContext`, with its debug view of the reply), kept for the log ([`AwsError::detail`]) and never shown by `Display`.
    #[error("{op}: {message}")]
    Call {
        op: &'static str,
        message: String,
        detail: String,
    },
    /// AgentCore's qualifier is an endpoint name; a bare version never leaves.
    #[error("{op}: qualifier {qualifier:?} is not an endpoint name ([a-zA-Z][a-zA-Z0-9_]{{0,47}})")]
    Qualifier { op: &'static str, qualifier: String },
}

impl AwsError {
    /// The whole text of the error for the log (issue 1463): `<op>: <detail>` of a call, the `Display` of a refused qualifier.
    pub fn detail(&self) -> String {
        match self {
            AwsError::Call { op, detail, .. } => format!("{op}: {detail}"),
            AwsError::Qualifier { .. } => self.to_string(),
        }
    }

    /// A call error whose words are written here, not by the SDK: the message is also its detail.
    fn written(op: &'static str, message: impl Into<String>) -> AwsError {
        let message = message.into();
        AwsError::Call {
            op,
            detail: message.clone(),
            message,
        }
    }
}

/// The most characters of the short text of an AgentCore error (issue 1463). The Run item keeps 1,000 characters of a blocked reason
/// (`BLOCKED_REASON_CHARS` of run-session's `finalize`); around the service's words of a capacity block stand `CAPACITY_REASON` (179),
/// " The service said: " (19), the plan's reason (43), the brackets, the full stop and the space before the note (5),
/// "InvokeAgentRuntime: " (20) and a snapshot note of up to about 170, which leaves about 565. 500 is 2.7 times the longest AgentCore
/// message on record (181 characters).
pub const MESSAGE_CHARS: usize = 500;

/// The words of `e` a person reads (issue 1463): the `Display` text of `e` and of each `source()`, trimmed, joined with ": ", leaving
/// out a link whose text is empty or already in the text built so far. An `ErrorMetadata` link (the source of an error the SDK's model
/// does not name) gives its message alone. No `Debug` view is written. A text longer than [`MESSAGE_CHARS`] characters keeps its first
/// `MESSAGE_CHARS - 3`, cut on a character boundary, and ends with "...".
pub fn error_text(e: &dyn std::error::Error) -> String {
    chain_text(e, "")
}

/// [`error_text`] of an SDK error; a reply that carries no modeled error code keeps its HTTP status after the first message, as
/// ` (HTTP <code>)`. A reply that names no code (`code()` is none) always keeps it; one that names a code the SDK's model does not know
/// (the unhandled kind, whose chain holds an `ErrorMetadata` link) keeps it when a later try may pass (429 or 5xx), since its code says
/// the rest. `slices::start_failure` of run-session reads `(http 429)` as throttled.
pub fn sdk_error_text<E>(e: &SdkError<E, HttpResponse>) -> String
where
    E: std::error::Error + ProvideErrorMetadata + 'static,
{
    let status = match e.raw_response() {
        Some(raw)
            if e.code().is_none() || (holds_metadata(e) && may_pass(raw.status().as_u16())) =>
        {
            format!(" (HTTP {})", raw.status().as_u16())
        }
        _ => String::new(),
    };
    chain_text(e, &status)
}

/// A status a later try may pass (a throttle, a fault of the service): the status of an unmodeled code a reader of the words needs.
fn may_pass(status: u16) -> bool {
    status == 429 || status >= 500
}

/// Whether a link of `e`'s chain is an `ErrorMetadata`: the source of an error whose code the SDK's model does not name.
fn holds_metadata(e: &dyn std::error::Error) -> bool {
    let mut link = e.source();
    while let Some(err) = link {
        if err.is::<ErrorMetadata>() {
            return true;
        }
        link = err.source();
    }
    false
}

fn chain_text(e: &dyn std::error::Error, first_note: &str) -> String {
    let mut text = format!("{}{first_note}", e.to_string().trim());
    let mut link = e.source();
    while let Some(err) = link {
        let words = match err.downcast_ref::<ErrorMetadata>() {
            Some(meta) => meta.message().unwrap_or_default().to_string(),
            None => err.to_string(),
        };
        let words = words.trim();
        if !words.is_empty() && !text.contains(words) {
            if !text.is_empty() {
                text.push_str(": ");
            }
            text.push_str(words);
        }
        link = err.source();
    }
    if text.chars().count() > MESSAGE_CHARS {
        let mut cut: String = text.chars().take(MESSAGE_CHARS - 3).collect();
        cut.push_str("...");
        cut
    } else {
        text
    }
}

fn call<E>(op: &'static str) -> impl Fn(SdkError<E, HttpResponse>) -> AwsError
where
    E: std::error::Error + ProvideErrorMetadata + 'static,
{
    move |e| AwsError::Call {
        op,
        message: sdk_error_text(&e),
        detail: DisplayErrorContext(&e).to_string(),
    }
}

/// Attempts of one AgentCore call while the service provisions or tears down the session: it
/// answers `RetryableConflictException` (HTTP 409, "Session operation in progress") in that
/// window, which a planned handoff (stop, then probe) opens on purpose. Waits double from
/// `CONFLICT_BASE_MS`.
pub const CONFLICT_ATTEMPTS: u32 = 7;
pub const CONFLICT_BASE_MS: u64 = 1_000;

/// How long to back off after the `attempt`-th conflict (1-based); `base_ms` 0 in tests.
pub fn conflict_backoff_ms(attempt: u32, base_ms: u64) -> u64 {
    base_ms.saturating_mul(1u64 << attempt.saturating_sub(1).min(16))
}

async fn backoff(attempt: u32, base_ms: u64) {
    let ms = conflict_backoff_ms(attempt, base_ms);
    if ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// Refuses a qualifier that is not an endpoint name before `op` sends anything: AgentCore answers
/// a bare version with `ResourceNotFoundException` (the 4f77949 outage).
fn endpoint_qualifier(op: &'static str, qualifier: &str) -> Result<(), AwsError> {
    if crate::endpoints::is_endpoint_name(qualifier) {
        Ok(())
    } else {
        Err(AwsError::Qualifier {
            op,
            qualifier: qualifier.to_string(),
        })
    }
}

/// `InvokeAgentRuntime` on the session at endpoint `qualifier`.
pub async fn invoke_at(
    agentcore: &aws_sdk_bedrockagentcore::Client,
    runtime_arn: &str,
    qualifier: &str,
    session: &str,
    payload: Vec<u8>,
    base_ms: u64,
) -> Result<Vec<u8>, AwsError> {
    endpoint_qualifier("InvokeAgentRuntime", qualifier)?;
    let mut attempt = 0;
    let out = loop {
        attempt += 1;
        let res = agentcore
            .invoke_agent_runtime()
            .agent_runtime_arn(runtime_arn)
            .qualifier(qualifier)
            .runtime_session_id(session)
            .content_type("application/json")
            .accept("application/json")
            .payload(Blob::new(payload.clone()))
            .send()
            .await;
        match res {
            Ok(o) => break o,
            Err(e)
                if attempt < CONFLICT_ATTEMPTS
                    && e.as_service_error()
                        .is_some_and(|s| s.is_retryable_conflict_exception()) =>
            {
                backoff(attempt, base_ms).await;
            }
            Err(e) => return Err(call("InvokeAgentRuntime")(e)),
        }
    };
    let body = out
        .response
        .collect()
        .await
        .map_err(|e| AwsError::written("InvokeAgentRuntime", e.to_string()))?;
    Ok(body.into_bytes().to_vec())
}

/// `StopRuntimeSession` at endpoint `qualifier` (see [`stop_session`]).
pub async fn stop_session_at(
    agentcore: &aws_sdk_bedrockagentcore::Client,
    runtime_arn: &str,
    qualifier: &str,
    session: &str,
    base_ms: u64,
) -> Result<bool, AwsError> {
    endpoint_qualifier("StopRuntimeSession", qualifier)?;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let res = agentcore
            .stop_runtime_session()
            .agent_runtime_arn(runtime_arn)
            .qualifier(qualifier)
            .runtime_session_id(session)
            .send()
            .await;
        match res {
            Ok(_) => return Ok(true),
            Err(e)
                if e.as_service_error()
                    .is_some_and(|s| s.is_resource_not_found_exception()) =>
            {
                return Ok(false);
            }
            Err(e)
                if attempt < CONFLICT_ATTEMPTS
                    && e.as_service_error()
                        .is_some_and(|s| s.is_retryable_conflict_exception()) =>
            {
                backoff(attempt, base_ms).await;
            }
            Err(e) => return Err(call("StopRuntimeSession")(e)),
        }
    }
}

/// `DeleteCapacityProviderSession`: ends an Instances session and its billing. `StopRuntimeSession` stops only the agent inside the
/// session and leaves the machine up until its idle timeout; this call removes the machine, its network interface and its disks (the root volume
/// within a second, the workspace volume within a minute). `Ok(true)` when the service took the delete (the status is
/// `Deprovisioning`, `Deleting` or `Deleted`); `Ok(false)` when the session was already gone (`ResourceNotFoundException`). A provider id that is
/// not one, or a session id with a character outside `[a-zA-Z0-9._:-]`, is refused before anything is sent. The SDK retries throttling itself.
pub async fn delete_capacity_provider_session(
    agentcore: &aws_sdk_bedrockagentcore::Client,
    capacity_provider_id: &str,
    session_id: &str,
) -> Result<bool, AwsError> {
    const OP: &str = "DeleteCapacityProviderSession";
    if !crate::ids::is_capacity_provider_id(capacity_provider_id) {
        return Err(AwsError::written(
            OP,
            "the capacity provider id is not a capacity provider id",
        ));
    }
    let session_ok = !session_id.is_empty()
        && session_id.len() <= 256
        && session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'));
    if !session_ok {
        return Err(AwsError::written(
            OP,
            "the session id is not a runtime session id",
        ));
    }
    match agentcore
        .delete_capacity_provider_session()
        .capacity_provider_id(capacity_provider_id)
        .session_id(session_id)
        .send()
        .await
    {
        Ok(_) => Ok(true),
        Err(e)
            if e.as_service_error()
                .is_some_and(|s| s.is_resource_not_found_exception()) =>
        {
            Ok(false)
        }
        Err(e) => Err(call(OP)(e)),
    }
}
