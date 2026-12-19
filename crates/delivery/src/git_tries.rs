//! The git calls of repo-gateway that reach a remote, tried again inside the call when the git endpoint is busy (issue 1430).
//!
//! A burst of runs met HTTP 429 answers of the CodeCommit git endpoint (`git fetch: error: RPC failed; HTTP 429 curl 22 The requested URL
//! returned error: 429 | fatal: the remote end hung up ...`), and the run machine's own retries of the step, at the same 5, 10, 20, 40 and
//! 80 s for every run of the burst, met the same busy endpoint and blocked the runs. [`crate::git::Git`] now tries a `fetch`, `ls-remote`
//! or `push` again inside the call:
//!
//! - Only when git's error text shows a busy endpoint ([`endpoint_busy`]): an HTTP 429, 500, 502, 503 or 504 answer, in curl's words (`The
//!   requested URL returned error: NNN`) or git's (`RPC failed; HTTP NNN`). Every other failure (401, 403, a missing repository, a refused
//!   or non-fast-forward push, a local path) is answered after one try, as before. A push tried again is safe: it is never forced and
//!   pushes the same commit to the same ref, so a push that landed before its busy answer is answered "up to date".
//! - With full jitter and no count of tries: before try `n + 1` a random pause from zero to `first_pause * 2^(n-1)`, at most `max_pause`
//!   ([`GitTries::STANDARD`]: 1 s doubling to 20 s). No try starts when its pause would end [`GitTries::bound`] or later after the gateway
//!   operation started: `Gateway::handle_by` stamps the start once ([`within_operation`]) for every operation, `push-pr` too, and
//!   `Gateway::handle`, `Gateway::push_pr` and `lambda::gateway_event_by` all go through such a stamp, so every git call of one operation
//!   shares the bound, and a call outside an operation counts from its own first try. This layer is the one that tries a git call again: the
//!   throttle wait of issue 1413 (`throttle.rs`) never wraps a git call. After the last try the call answers its last error, still
//!   `Unavailable`, so the run machine's own retries stay.
//! - A call tried more than once writes one JSON line with `gitRemoteCall`, `repository` (the CodeCommit repository, or null),
//!   `gitRemoteTries` and `gitRemoteOutcome` (`answered`, `unavailable` or `refused`), never the URL, the credential or git's own text.

use crate::codecommit_reads::PauseFuture;
use std::future::Future;
use std::time::{Duration, Instant};

/// The timeout of the repo-gateway function, defined once for the crate (`throttle::FUNCTION_TIMEOUT_S`, which the test
/// `d1430m_the_gateway_timeout_is_the_delivery_timeout_of_infra` ties to `DELIVERY_TIMEOUT_S` of `infra/lib/config.ts`).
const FUNCTION_TIMEOUT: Duration = Duration::from_secs(crate::throttle::FUNCTION_TIMEOUT_S);
/// The part of the function's time kept for the rest of an operation after its last git try: the bundle downloads and uploads, the pull
/// request calls and the answer.
const KEPT_FOR_THE_REST: Duration = Duration::from_secs(300);

/// How a git call that met a busy endpoint is tried again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GitTries {
    /// The ceiling of the pause before the second try; it doubles for each later try.
    pub first_pause: Duration,
    /// The highest ceiling of a pause.
    pub max_pause: Duration,
    /// No try starts when its pause would end this long or later after the operation started.
    pub bound: Duration,
}

impl GitTries {
    /// The tries of the Lambda: pauses of up to 1 s doubling to up to 20 s (ceilings 1, 2, 4, 8, 16, 20, 20, ... s), no count of tries,
    /// and no try whose pause would end 600 s or later after the operation started: the function's 900 s timeout less the 300 s kept for
    /// the rest of the operation, so one operation never outlasts its function. The remote is signed once per operation step
    /// (`Remotes::remote`) and CodeCommit accepts a signed git password for about 15 minutes, so every try stays inside the life of the
    /// signature it carries.
    pub const STANDARD: GitTries = GitTries {
        first_pause: Duration::from_secs(1),
        max_pause: Duration::from_secs(20),
        bound: FUNCTION_TIMEOUT.saturating_sub(KEPT_FOR_THE_REST),
    };

    /// The ceiling of the pause after `failed` failed tries (1 or more).
    pub fn ceiling(&self, failed: u32) -> Duration {
        self.first_pause
            .saturating_mul(1u32 << failed.saturating_sub(1).min(16))
            .min(self.max_pause)
    }
}

/// The HTTP answers of a busy git endpoint: throttled, or a server error that may pass on a retry.
const BUSY: [&str; 5] = ["429", "500", "502", "503", "504"];
/// The words before the status code: curl's, and git's own.
const STATUS_WORDS: [&str; 2] = ["The requested URL returned error: ", "RPC failed; HTTP "];

/// Whether git's error text shows a busy endpoint: one of [`BUSY`] right after one of [`STATUS_WORDS`], as three digits.
pub fn endpoint_busy(stderr: &str) -> bool {
    STATUS_WORDS.iter().any(|words| {
        stderr.match_indices(words).any(|(at, _)| {
            let rest = &stderr[at + words.len()..];
            let code = rest.get(..3).unwrap_or("");
            let after = rest[code.len()..].chars().next();
            BUSY.contains(&code) && !after.is_some_and(|c| c.is_ascii_digit())
        })
    })
}

/// The CodeCommit repository an HTTPS remote names (`https://git-codecommit.<region>.amazonaws.com/v1/repos/<name>`), for the log line;
/// `None` for any other remote.
pub fn codecommit_repository(url: &str) -> Option<&str> {
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    if !(host.starts_with("git-codecommit.") && host.ends_with(".amazonaws.com")) {
        return None;
    }
    let name = path.strip_prefix("v1/repos/")?;
    (!name.is_empty() && !name.contains('/')).then_some(name)
}

tokio::task_local! {
    static OPERATION_START: Instant;
}

/// Runs `f` as one gateway operation that started at `start`: every git call inside it shares the bound counted from `start`.
pub async fn within_operation<F: Future>(start: Instant, f: F) -> F::Output {
    OPERATION_START.scope(start, f).await
}

/// The start of the operation the current task runs, when one was stamped.
pub(crate) fn operation_start() -> Option<Instant> {
    OPERATION_START.try_with(|start| *start).ok()
}

/// The one line of a call tried more than once: the call, the CodeCommit repository, the tries and the outcome, never the URL, the
/// credential or git's own text.
pub(crate) fn line(call: &str, url: &str, tries: u32, outcome: &str) -> String {
    let repository = codecommit_repository(url);
    let of = repository.map_or_else(|| "a remote".to_string(), |r| format!("cc:{r}"));
    serde_json::json!({
        "diagnostic": format!("the git {call} of {of} was tried {tries} times: {outcome}"),
        "gitRemoteCall": call,
        "repository": repository,
        "gitRemoteTries": tries,
        "gitRemoteOutcome": outcome,
    })
    .to_string()
}

type Clock = Box<dyn Fn() -> Instant + Send + Sync>;
type Pause = Box<dyn Fn(Duration) -> PauseFuture + Send + Sync>;
type Log = Box<dyn Fn(&str) + Send + Sync>;

/// The tries, the clock, the pause and the log of the git calls that reach a remote.
pub(crate) struct Policy {
    pub(crate) tries: GitTries,
    pub(crate) clock: Clock,
    pub(crate) pause: Pause,
    pub(crate) log: Log,
}

impl std::fmt::Debug for Policy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Policy")
            .field("tries", &self.tries)
            .finish_non_exhaustive()
    }
}

impl Policy {
    /// The policy of the Lambda: [`GitTries::STANDARD`], the system clock, `tokio::time::sleep`, the line on standard output.
    pub(crate) fn standard() -> Self {
        Self {
            tries: GitTries::STANDARD,
            clock: Box::new(Instant::now),
            pause: Box::new(|d: Duration| -> PauseFuture { Box::pin(tokio::time::sleep(d)) }),
            log: Box::new(|line: &str| println!("{line}")),
        }
    }
}
