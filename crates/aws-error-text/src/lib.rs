//! The words of an AWS SDK error (issues 1463 and 1465): one short text for a person, the whole text for the log.
//!
//! Every crate that shows an AWS SDK error to a person (a run's reason, an event, an API answer, a command's message) builds the text
//! with [`sdk_error_text`] or [`error_text`]: the messages of the error's chain, each once, the code kept, the HTTP status of a reply
//! that names no modeled code, at most [`MESSAGE_CHARS`] characters, no `Debug` view and nothing of the raw reply. The whole text
//! (`DisplayErrorContext`, with the SDK's debug view of the reply) is [`whole_text`]; it goes only to the log, in the one line
//! [`error_line`] shapes. The crate prints nothing.

use aws_smithy_runtime_api::client::orchestrator::HttpResponse;
use aws_smithy_runtime_api::client::result::SdkError;
use aws_smithy_types::error::ErrorMetadata;
use aws_smithy_types::error::display::DisplayErrorContext;
use aws_smithy_types::error::metadata::ProvideErrorMetadata;

/// The most characters of the SDK part of every AWS error text a person reads (issue 1465); a wrapper's own prefix (`<op>: `,
/// `CodeCommit <op>: `) comes on top. Issue 1463 chose it for AgentCore: the Run item keeps 1,000 characters of a blocked reason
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

/// The whole text of `e` for the log (issue 1465): `DisplayErrorContext`, the chain with the SDK's debug view of the error and, for a
/// service error, of the raw reply. Never a text a person reads.
pub fn whole_text<E: std::error::Error>(e: E) -> String {
    DisplayErrorContext(e).to_string()
}

/// The one log line of an AWS error (issue 1465): `{"warning":"aws-error","detail":<detail>}`, with `detail` the [`whole_text`] of
/// the error. The caller prints it on the stream of its crate's other log lines.
pub fn error_line(detail: &str) -> String {
    serde_json::json!({ "warning": "aws-error", "detail": detail }).to_string()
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
