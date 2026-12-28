//! The words of an AWS SDK error (issues 1463 and 1465): one short text for a person, the whole text for the log.
//!
//! Every crate that shows an AWS SDK error to a person (a run's reason, an event, an API answer, a command's message) builds the text
//! with [`sdk_error_text`] or [`error_text`]: the messages of the error's chain, each once, the code kept, the HTTP status of a reply
//! that names no modeled code, at most [`MESSAGE_CHARS`] characters, no `Debug` view and nothing of the raw reply. The whole text
//! (`DisplayErrorContext`, with the SDK's debug view of the reply) is [`whole_text`]; it goes only to the log, in the one line
//! [`error_line`] shapes. The crate prints nothing.

#[path = "../../harness-core/src/throttle.rs"]
pub mod throttle;

pub use throttle::{Tries, asked_to_slow_down, is_throttle_code, later_status};

use aws_smithy_runtime_api::client::interceptors::context::InterceptorContext;
use aws_smithy_runtime_api::client::orchestrator::HttpResponse;
use aws_smithy_runtime_api::client::result::SdkError;
use aws_smithy_runtime_api::client::retries::classifiers::{
    ClassifyRetry, RetryAction, RetryClassifierPriority, RetryReason,
};
use aws_smithy_types::error::ErrorMetadata;
use aws_smithy_types::error::display::DisplayErrorContext;
use aws_smithy_types::error::metadata::ProvideErrorMetadata;
use aws_smithy_types::retry::{ErrorKind, RetryConfig};

/// The policy as the SDK's retry configuration (issue 1525): every Lambda loads its shared configuration with it. The SDK draws its pauses
/// under the same doubling ceilings.
pub fn retry() -> RetryConfig {
    RetryConfig::standard()
        .with_max_attempts(Tries::STANDARD.tries)
        .with_initial_backoff(Tries::STANDARD.first_pause)
        .with_max_backoff(Tries::STANDARD.max_pause)
}

/// The client of the SDK crate `$sdk` from the shared configuration `$config`, which also repeats the throttles the SDK's own classifiers do not
/// know ([`Throttles`]). `$only` is true for a call that is repeated after a throttle and after nothing else.
#[macro_export]
macro_rules! client {
    ($sdk:ident, $config:expr) => {
        $crate::client!($sdk, $config, false)
    };
    ($sdk:ident, $config:expr, $only:expr) => {
        $sdk::Client::from_conf(
            $sdk::config::Builder::from($config)
                .retry_classifier($crate::Throttles { only: $only })
                .build(),
        )
    };
}

/// The last classifier of a client of [`client!`]: an HTTP 429 without a code the SDK knows and a transaction DynamoDB cancelled for a throttle
/// are throttles. With `only`, any other failure (a fault, no answer: the call may have run) is never repeated.
#[derive(Debug)]
pub struct Throttles {
    pub only: bool,
}

impl ClassifyRetry for Throttles {
    fn classify_retry(&self, ctx: &InterceptorContext) -> RetryAction {
        self.classify_retry_v2(ctx, &RetryAction::NoActionIndicated)
    }

    fn classify_retry_v2(&self, ctx: &InterceptorContext, before: &RetryAction) -> RetryAction {
        // A throttle the SDK knows keeps the delay the service asked for.
        let known = matches!(
            before,
            RetryAction::RetryIndicated(RetryReason::RetryableError {
                kind: ErrorKind::ThrottlingError,
                ..
            })
        );
        if known {
            before.clone()
        } else if ctx.response().is_some_and(throttled_reply) {
            RetryAction::throttling_error()
        } else if self.only {
            RetryAction::RetryForbidden
        } else {
            RetryAction::NoActionIndicated
        }
    }

    fn name(&self) -> &'static str {
        "the throttles of issue 1525"
    }

    fn priority(&self) -> RetryClassifierPriority {
        RetryClassifierPriority::run_after(RetryClassifierPriority::transient_error_classifier())
    }
}

/// A 429, or a cancelled transaction whose every reason is a throttle: nothing of it was written.
fn throttled_reply(reply: &HttpResponse) -> bool {
    let reasons = || {
        let body: serde_json::Value = serde_json::from_slice(reply.body().bytes()?).ok()?;
        let codes = body["CancellationReasons"].as_array()?.iter();
        let mut codes = codes
            .filter_map(|r| r["Code"].as_str())
            .filter(|c| *c != "None")
            .peekable();
        Some(codes.peek().is_some() && codes.all(is_throttle_code))
    };
    match reply.status().as_u16() {
        429 => true,
        400 => reasons().unwrap_or(false),
        _ => false,
    }
}

/// Whether a failed call was throttled: by its code, or by its answer ([`throttled_reply`]).
pub fn is_throttled<E: ProvideErrorMetadata>(e: &SdkError<E, HttpResponse>) -> bool {
    e.code().is_some_and(is_throttle_code) || e.raw_response().is_some_and(throttled_reply)
}

/// The codes of a request that a later try may pass although it is no throttle: a token, a signature or a clock that was wrong for a moment
/// (the next try signs afresh) and a request S3 did not read in time.
const LATER_CODES: [&str; 8] = [
    "ExpiredTokenException",
    "ExpiredToken",
    "RequestExpired",
    "InvalidSignatureException",
    "SignatureDoesNotMatch",
    "UnrecognizedClientException",
    "RequestTimeout",
    "RequestTimeTooSkewed",
];

/// Whether a failed read may pass on a retry: a throttle, a fault of the service (HTTP 5xx), a credential or clock failure of the moment, or a call
/// that got no answer. A refusal of the call itself comes back the same every time, and so does a request that could not be built.
pub fn may_pass<E: ProvideErrorMetadata>(e: &SdkError<E, HttpResponse>) -> bool {
    match e {
        SdkError::ConstructionFailure(_) => false,
        SdkError::ServiceError(se) => {
            later_status(se.raw().status().as_u16())
                || se
                    .err()
                    .code()
                    .is_some_and(|c| is_throttle_code(c) || LATER_CODES.contains(&c))
        }
        _ => true,
    }
}

/// The service of an SDK error by the name of its type, which holds the SDK crate's name.
fn service_of<E: ?Sized>() -> &'static str {
    let name = std::any::type_name::<E>();
    let sdk = name.split("aws_sdk_").nth(1).unwrap_or_default();
    match sdk.split("::").next().unwrap_or_default() {
        "bedrockagentcore" | "bedrockagentcorecontrol" => "Bedrock AgentCore",
        "cloudwatch" => "CloudWatch",
        "cloudwatchlogs" => "CloudWatch Logs",
        "codecommit" => "CodeCommit",
        "dynamodb" => "DynamoDB",
        "kms" => "KMS",
        "lambda" => "Lambda",
        "s3" => "S3",
        "servicequotas" => "Service Quotas",
        "sfn" => "Step Functions",
        "ssm" => "Parameter Store",
        "sts" => "STS",
        _ => "the AWS service",
    }
}

/// The most characters of the SDK part of every AWS error text a person reads (issue 1465); a wrapper's own prefix (`<op>: `,
/// `CodeCommit <op>: `) comes on top. Issue 1463 chose it for AgentCore: the Run item keeps 1,000 characters of a blocked reason
/// (`BLOCKED_REASON_CHARS` of run-session's `finalize`); around the service's words of a capacity block stand `CAPACITY_REASON` (179),
/// " The service said: " (19), the plan's reason (43), the brackets, the full stop and the space before the note (5),
/// "InvokeAgentRuntime: " (20) and a snapshot note of up to about 170, which leaves about 565. 500 is 2.7 times the longest AgentCore
/// message on record (181 characters).
pub const MESSAGE_CHARS: usize = 500;

/// The words of `e` a person reads (issue 1463): the `Display` text of `e` and of each `source()`, trimmed, joined with ": ", leaving
/// out a link whose text is empty or already in the text built so far. An `ErrorMetadata` link (the source of an error the SDK's model
/// does not name) gives its message alone. No `Debug` view is written. Issue 1525: a throttle ends with the sentence of
/// [`asked_to_slow_down`]. A text longer than [`MESSAGE_CHARS`] characters keeps its first ones, cut on a character boundary, then "..." and
/// that sentence.
pub fn error_text<E: std::error::Error + ?Sized>(e: &E) -> String {
    chain_text(e, "", false)
}

/// [`error_text`] of an SDK error; a reply that carries no modeled error code keeps its HTTP status after the first message, as
/// ` (HTTP <code>)`. A reply that names no code (`code()` is none) always keeps it; one that names a code the SDK's model does not know
/// (the unhandled kind, whose chain holds an `ErrorMetadata` link) keeps it when a later try may pass (429 or 5xx), since its code says
/// the rest.
pub fn sdk_error_text<E>(e: &SdkError<E, HttpResponse>) -> String
where
    E: std::error::Error + ProvideErrorMetadata + 'static,
{
    let status = match e.raw_response().map(|raw| raw.status().as_u16()) {
        Some(s) if e.code().is_none() || (holds_metadata(e) && later_status(s)) => {
            format!(" (HTTP {s})")
        }
        _ => String::new(),
    };
    chain_text(e, &status, e.raw_response().is_some_and(throttled_reply))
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

fn chain_text<E>(e: &E, first_note: &str, mut throttled: bool) -> String
where
    E: std::error::Error + ?Sized,
{
    let mut text = format!("{}{first_note}", e.to_string().trim());
    let mut link = e.source();
    while let Some(err) = link {
        let (code, words) = match err.downcast_ref::<ErrorMetadata>() {
            Some(m) => (m.code(), m.message().unwrap_or_default().to_string()),
            None => (None, err.to_string()),
        };
        // A modeled error starts with its shape name, which is its code.
        let code = code.or_else(|| words.split(':').next());
        throttled |= code.is_some_and(is_throttle_code);
        let words = words.trim();
        if !words.is_empty() && !text.contains(words) {
            if !text.is_empty() {
                text.push_str(": ");
            }
            text.push_str(words);
        }
        link = err.source();
    }
    let told = match throttled {
        true => format!("; {}", asked_to_slow_down(service_of::<E>())),
        false => String::new(),
    };
    let room = MESSAGE_CHARS - told.chars().count();
    if text.chars().count() > room {
        text = text.chars().take(room - 3).collect();
        text.push_str("...");
    }
    text + &told
}
