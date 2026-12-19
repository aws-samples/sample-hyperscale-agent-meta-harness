//! The one error type of the delivery Lambdas. Its kind becomes the Lambda `errorType`, so the
//! state machine can catch `Refused`, `Invalid`, `AccessDenied` and `StillFlagged` (the run is blocked with
//! the message as the reason, or for push-pr the pull request is not opened) and retry `Unavailable`. Issue 1395: `Throttled` is a
//! CodeCommit throttle at planning (`stage`, `new-repo`) that the call's own tries could not outlast; the machine waits and tries again.

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeliveryError {
    /// A target or push the harness never serves; the message is the exact reason `ham` shows.
    #[error("{0}")]
    Refused(String),
    /// A malformed request from the state machine.
    #[error("invalid input: {0}")]
    Invalid(String),
    /// A transient AWS, git or file failure.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// S3 refused the role the key or the action. The grant is the same on every retry, so the machine
    /// catches this by name without retrying it. Without `s3:ListBucket` S3 also answers it for a key that
    /// does not exist, so the message names the operation and the key.
    #[error("access denied: {0}")]
    AccessDenied(String),
    /// Issue 1226 (F4): a text that would leave beside the code is still flagged by the secret scan after the harness put its own
    /// sentence in place of what was flagged. The same text and rules flag it on every try, so the machine does not retry it.
    #[error("{0}")]
    StillFlagged(String),
    /// Issue 1395: CodeCommit still throttles a call of `stage` or `new-repo` (the run machine's planning) once the call's own tries are
    /// spent: a `ThrottlingException` or `TooManyRequestsException`, or HTTP 429 or a 5xx of the git endpoint
    /// ([`crate::throttle::is_throttle_text`]). The message names the call and the repository (`CodeCommit <call> of <repository>: <text>`).
    /// The run machine catches it by name and waits before it tries the step again; it never blocks the run by itself.
    #[error("throttled: {0}")]
    Throttled(String),
}

impl DeliveryError {
    pub fn error_type(&self) -> &'static str {
        match self {
            DeliveryError::Refused(_) => "Refused",
            DeliveryError::Invalid(_) => "Invalid",
            DeliveryError::Unavailable(_) => "Unavailable",
            DeliveryError::AccessDenied(_) => "AccessDenied",
            DeliveryError::StillFlagged(_) => "StillFlagged",
            DeliveryError::Throttled(_) => "Throttled",
        }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        DeliveryError::Invalid(msg.into())
    }

    pub fn unavailable(msg: impl Into<String>) -> Self {
        DeliveryError::Unavailable(msg.into())
    }

    /// Issue 1413: the same error after the push of `branch` (`harness/<runId>`) answered: the variant, and so the `errorType` and the run
    /// machine's Retry and Catch, stay; the inner text starts with `harness_protocol::delivery_problem::pushed_note`, which run-session reads
    /// back (`of_failure`) to say that the branch reached the repository.
    pub fn after_push(self, branch: &str) -> DeliveryError {
        let note = harness_protocol::delivery_problem::pushed_note(branch);
        match self {
            DeliveryError::Refused(m) => DeliveryError::Refused(format!("{note}{m}")),
            DeliveryError::Invalid(m) => DeliveryError::Invalid(format!("{note}{m}")),
            DeliveryError::Unavailable(m) => DeliveryError::Unavailable(format!("{note}{m}")),
            DeliveryError::AccessDenied(m) => DeliveryError::AccessDenied(format!("{note}{m}")),
            DeliveryError::StillFlagged(m) => DeliveryError::StillFlagged(format!("{note}{m}")),
            // Issue 1395: `Throttled` is answered only at planning, never after a push; it keeps its variant here as every other does.
            DeliveryError::Throttled(m) => DeliveryError::Throttled(format!("{note}{m}")),
        }
    }
}

impl From<std::io::Error> for DeliveryError {
    fn from(e: std::io::Error) -> Self {
        DeliveryError::Unavailable(format!("file I/O: {e}"))
    }
}
