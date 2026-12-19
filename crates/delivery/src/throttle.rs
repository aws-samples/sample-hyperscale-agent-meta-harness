//! The throttles of CodeCommit in repo-gateway: two callers, two sets of items in this one module.
//!
//! - The push-pr wait of issue 1413 (`gateway.rs` `push_pr` and `lambda.rs`, the CreatePullRequest of a delivery): [`ThrottleWait`], [`is_throttled`]
//!   and [`THROTTLE_MARKS`], below in the first part.
//! - The planning classifier of issue 1395 part two (`gateway.rs` `stage` and `new-repo`, the run machine's StageRepo and CreateRepo, and
//!   the CodeCommit adapter `aws.rs`): [`is_throttle_code`], [`is_throttle_text`], [`without_throttle_words`], [`is_throttle`] and
//!   [`at_planning`], in the second part.
//!
//! # The push-pr wait (issue 1413)
//!
//! Issue 1413: tries inside one `push-pr` call for a throttled CreatePullRequest. CodeCommit throttles an account and Region as a
//! whole; six runs of one migration used up the run machine's five retries of the call (`statemachines/direct.asl.json`
//! `PushPullRequest`: pauses of 5, 10, 20, 40 and 80 s) and were delivered as a zip only. A throttled CreatePullRequest is now tried again
//! inside the call, with full jitter: the pause before try n + 1 is a random length from zero to a ceiling that starts at 5 s and doubles
//! up to 80 s (the machine's own numbers), with no count of tries. Two limits stop the tries: the stage setting
//! `HAMH_DELIVERY_THROTTLE_WAIT_S` (default 480 s, the one throttle measured in the stage's account and Region, issue 1395), the seconds a
//! call may pause; and the invocation's deadline: a try is made only when its pause plus twice the longest try of the call so far ends
//! before it, so a pause never runs the function into its timeout. After the last try the step answers its last error, still
//! `Unavailable`, and the machine's retries follow unchanged. Every other error is answered at once, as before.
//!
//! The git push of the call is no step of this wait: every git call that reaches a remote, the push too, is tried again by the one git
//! layer (`git_tries`, issue 1430) inside the bound of its gateway operation, so a push has one layer of tries and one log line.
//!
//! # The planning classifier (issue 1395, part two)
//!
//! A throttle is the answer CodeCommit gives a caller that asks faster than the account's share allows: `ThrottlingException` or
//! `TooManyRequestsException` from a CodeCommit API call ([`is_throttle_code`], the SDK's error code), or HTTP 429 or a 5xx from the
//! CodeCommit git endpoint on a fetch, an ls-remote or a push, which git reports in its own words (`The requested URL returned error:
//! 429`, `RPC failed; HTTP 503`). [`is_throttle_text`] reads both from the text of an `Unavailable` error, the one place they meet: the
//! adapter tells a throttle by the SDK's typed code and writes it from the code (`CodeCommit <operation>: <code>: <message>`), and it
//! spaces the throttle's words apart in every other answer ([`without_throttle_words`]), so the text says a throttle exactly when the code
//! did; `crate::git` writes git's last lines into its text. A timeout is no throttle.
//! An access denial, a repository that does not exist, a refused name, a missing branch and every other git failure are not throttles.
//!
//! At planning (`stage` and `new-repo`, the run machine's StageRepo and CreateRepo) a throttle that the call's own tries could not outlast
//! (for a git call, the one retry layer `git_tries` of issue 1430)
//! becomes [`DeliveryError::Throttled`] ([`at_planning`]), naming the call and the repository; the run machine waits and tries the step
//! again instead of blocking the run. The delivery (`push-pr`) keeps `Unavailable`, which its own retries cover.

use crate::error::DeliveryError;
use regex::Regex;
use serde_json::json;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::LazyLock;

/// The default of `HAMH_DELIVERY_THROTTLE_WAIT_S`, in seconds.
pub const DEFAULT_THROTTLE_WAIT_S: u64 = 480;
/// The repo-gateway function's timeout (Lambda's maximum), the one definition of it in the crate: `git_tries` derives its bound from it,
/// and the setting stays below it. It is `DELIVERY_TIMEOUT_S` of `infra/lib/config.ts`, which `infra/lib/stacks/delivery.ts` gives the
/// function; `tests/i1430_one_bound.rs` reads that number and fails when the two differ.
pub const FUNCTION_TIMEOUT_S: u64 = 900;
/// The variable of the setting.
pub const THROTTLE_WAIT_VAR: &str = "HAMH_DELIVERY_THROTTLE_WAIT_S";
/// The first ceiling of a pause, in milliseconds.
pub const FIRST_CEILING_MS: u64 = 5_000;
/// The largest ceiling of a pause, in milliseconds.
pub const LAST_CEILING_MS: u64 = 80_000;
/// The marks of a throttle in the text of an `Unavailable` error: CodeCommit's API answers (issues 1413 and 1395) and its git endpoint's
/// answer (`RPC failed; HTTP 429 curl 22 The requested URL returned error: 429`).
pub const THROTTLE_MARKS: [&str; 5] = [
    "ThrottlingException",
    "TooManyRequestsException",
    "Rate exceeded",
    "HTTP 429",
    "returned error: 429",
];

/// A throttle: an `Unavailable` error whose text holds one of [`THROTTLE_MARKS`]. Every other error, of any variant, is none.
pub fn is_throttled(e: &DeliveryError) -> bool {
    match e {
        DeliveryError::Unavailable(text) => THROTTLE_MARKS.iter().any(|m| text.contains(m)),
        _ => false,
    }
}

/// The ceiling of the pause before try `n + 1`, after `n` tries (n >= 1): 5, 10, 20, 40, 80, 80, ... s.
pub fn ceiling_ms(n: u32) -> u64 {
    let k = n.saturating_sub(1).min(5);
    (FIRST_CEILING_MS << k).min(LAST_CEILING_MS)
}

/// Whether a pause of `pause_ms` may be made: the call's pauses with it stay within `bound_s`, and the pause plus twice the longest try
/// of the call so far ends before `deadline_ms` (one for the try, one for the calls that follow it).
pub fn admits(
    paused_ms: u64,
    pause_ms: u64,
    bound_s: u64,
    now_ms: u64,
    longest_try_ms: u64,
    deadline_ms: u64,
) -> bool {
    let within_bound = paused_ms.saturating_add(pause_ms) <= bound_s.saturating_mul(1_000);
    let ends = now_ms
        .saturating_add(pause_ms)
        .saturating_add(longest_try_ms.saturating_mul(2));
    within_bound && ends < deadline_ms
}

/// The step of a `push-pr` call that is tried again: the gateway tries only `PullRequest` (the push is the git layer's, `git_tries`);
/// `Push` stays a word of the log line and of `harness_protocol::delivery_problem::DeliveryStep`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Push,
    PullRequest,
}

impl Step {
    /// The word of the log line (`deliveryStep`), the wire word of `harness_protocol::delivery_problem::DeliveryStep`.
    pub fn word(self) -> &'static str {
        match self {
            Step::Push => "push",
            Step::PullRequest => "pull-request",
        }
    }
}

/// What one `push-pr` call has used of its pauses and how long its longest try took. CreatePullRequest is the one step the gateway runs
/// through the wait; the push, tried by `git_tries` alone, counts only as the call's longest try so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    pub paused_ms: u64,
    pub longest_try_ms: u64,
}

/// Waits the given milliseconds.
pub type Pause = Arc<dyn Fn(u64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// The bound, the pause, the clock, the jitter and the log line of the tries; each is injectable, so a test records the pauses and moves
/// the clock without sleeping.
#[derive(Clone)]
pub struct ThrottleWait {
    /// The seconds a call may pause for CreatePullRequest, the one step the gateway runs through the wait; 0 makes one try of it.
    pub bound_s: u64,
    /// Unix milliseconds (the clock of the Lambda context's `deadline`).
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub pause: Pause,
    /// A length from zero to the given ceiling, both included, in milliseconds.
    pub jitter: Arc<dyn Fn(u64) -> u64 + Send + Sync>,
    /// Writes one log line.
    pub log: Arc<dyn Fn(String) + Send + Sync>,
}

impl std::fmt::Debug for ThrottleWait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThrottleWait")
            .field("bound_s", &self.bound_s)
            .finish_non_exhaustive()
    }
}

/// Two waits are alike when their bounds are: the clock, the pause, the jitter and the log are the function's or a test's own.
impl PartialEq for ThrottleWait {
    fn eq(&self, other: &Self) -> bool {
        self.bound_s == other.bound_s
    }
}

impl Eq for ThrottleWait {}

/// The wait of a gateway that names none (a test's): no tries inside the call, so a throttled CreatePullRequest, the one step the
/// gateway runs through the wait, is answered at once, as before issue 1413. The function reads its bound from its environment
/// ([`ThrottleWait::from_lookup`]; unset is [`DEFAULT_THROTTLE_WAIT_S`]).
impl Default for ThrottleWait {
    fn default() -> Self {
        ThrottleWait::off()
    }
}

/// Unix milliseconds now.
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A random length from zero to `ceiling_ms`. The jitter spreads the tries of many calls and needs no secret randomness, so the standard
/// library's randomly keyed hasher serves.
pub fn random_upto(ceiling_ms: u64) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(unix_ms());
    h.finish() % ceiling_ms.saturating_add(1)
}

impl ThrottleWait {
    /// The function's own wait: the system clock, a real sleep, random jitter and a line on standard output.
    pub fn new(bound_s: u64) -> Self {
        ThrottleWait::with(
            bound_s,
            Arc::new(unix_ms),
            Arc::new(|ms| Box::pin(tokio::time::sleep(std::time::Duration::from_millis(ms)))),
            Arc::new(random_upto),
            Arc::new(|line| println!("{line}")),
        )
    }

    /// A wait with the given parts (a test's recorded pauses and hand-moved clock).
    pub fn with(
        bound_s: u64,
        now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
        pause: Pause,
        jitter: Arc<dyn Fn(u64) -> u64 + Send + Sync>,
        log: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        ThrottleWait {
            bound_s,
            now_ms,
            pause,
            jitter,
            log,
        }
    }

    /// No tries inside the call (the bound 0): a throttled CreatePullRequest, the one step the gateway runs through the wait, is answered
    /// at once and the run machine's retries follow.
    pub fn off() -> Self {
        ThrottleWait::new(0)
    }

    /// The setting from the function's environment: unset is [`DEFAULT_THROTTLE_WAIT_S`]; a value that is no whole number of seconds below
    /// [`FUNCTION_TIMEOUT_S`] is refused with one sentence that names the setting and the value.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<ThrottleWait, String> {
        let Some(v) = get(THROTTLE_WAIT_VAR) else {
            return Ok(ThrottleWait::new(DEFAULT_THROTTLE_WAIT_S));
        };
        match v.parse::<u64>() {
            Ok(n) if n < FUNCTION_TIMEOUT_S && v.bytes().all(|b| b.is_ascii_digit()) => {
                Ok(ThrottleWait::new(n))
            }
            _ => Err(format!(
                "{THROTTLE_WAIT_VAR}={v:?} is not a whole number of seconds from 0 to {}, below the repo-gateway function's timeout of {FUNCTION_TIMEOUT_S} seconds",
                FUNCTION_TIMEOUT_S - 1
            )),
        }
    }

    /// Unix milliseconds now.
    pub fn now(&self) -> u64 {
        (self.now_ms)()
    }

    /// `call` tried until it answers, fails with an error that is no throttle, or the bound or the deadline admits no further try; then
    /// its last answer. A step tried more than once writes one log line.
    pub async fn run<T, F, Fut>(
        &self,
        at: Where<'_>,
        budget: &mut Budget,
        mut call: F,
    ) -> Result<T, DeliveryError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, DeliveryError>>,
    {
        let mut tries: u32 = 0;
        let mut paused_ms: u64 = 0;
        loop {
            let start = self.now();
            let answer = call().await;
            budget.longest_try_ms = budget.longest_try_ms.max(self.now().saturating_sub(start));
            tries = tries.saturating_add(1);
            let outcome = match &answer {
                Ok(_) => "answered",
                Err(e) if is_throttled(e) && self.bound_s > 0 => {
                    let ceiling = ceiling_ms(tries);
                    let pause = (self.jitter)(ceiling).min(ceiling);
                    let room = admits(
                        budget.paused_ms,
                        pause,
                        self.bound_s,
                        self.now(),
                        budget.longest_try_ms,
                        at.deadline_ms,
                    );
                    if room {
                        (self.pause)(pause).await;
                        budget.paused_ms = budget.paused_ms.saturating_add(pause);
                        paused_ms = paused_ms.saturating_add(pause);
                        continue;
                    }
                    "throttled"
                }
                Err(_) => "failed",
            };
            if tries > 1 {
                (self.log)(log_line(at, tries, paused_ms, outcome));
            }
            return answer;
        }
    }
}

/// The step, the run, the repository and the invocation's deadline (Unix milliseconds) of one tried step.
#[derive(Clone, Copy, Debug)]
pub struct Where<'a> {
    pub step: Step,
    pub run_id: &'a str,
    pub repository: &'a str,
    pub deadline_ms: u64,
}

/// The log line of a step tried more than once, in the shape of the gateway's read lines: never the text the service sent.
pub fn log_line(at: Where<'_>, tries: u32, paused_ms: u64, outcome: &str) -> String {
    let diagnostic = match outcome {
        "answered" => "repo-gateway tried a throttled delivery step again and it answered",
        "throttled" => {
            "repo-gateway tried a throttled delivery step again until the bound or the deadline left no room for another try"
        }
        _ => "repo-gateway tried a throttled delivery step again and it failed for another reason",
    };
    json!({
        "diagnostic": diagnostic,
        "runId": at.run_id,
        "deliveryStep": at.step.word(),
        "repository": at.repository,
        "deliveryTries": tries,
        "deliveryThrottledS": paused_ms.div_ceil(1_000),
        "deliveryTryOutcome": outcome,
    })
    .to_string()
}

// ---- The planning classifier of issue 1395, part two ----

/// The SDK error codes of a CodeCommit throttle.
pub const THROTTLE_CODES: [&str; 2] = ["ThrottlingException", "TooManyRequestsException"];

/// Whether `code`, the SDK's error code of a CodeCommit answer, is a throttle.
pub fn is_throttle_code(code: &str) -> bool {
    THROTTLE_CODES.contains(&code)
}

/// The words of a throttle in an error's text: one of [`THROTTLE_CODES`] as a word, or git's report of HTTP 429 or a 5xx.
const THROTTLE_PATTERN: &str = r"\b(?:ThrottlingException|TooManyRequestsException)\b|(?:returned error: |\bHTTP )(?:429|5[0-9]{2})\b";
static THROTTLE_TEXT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(THROTTLE_PATTERN).ok());

/// Whether `text`, the text of a failed CodeCommit API call or git remote call, reports a throttle. The pattern is fixed and tested
/// (`tests/i1395b_throttle_class.rs`); were it ever not to compile, nothing would count as a throttle and the run machine would retry
/// and block as it did before issue 1395.
pub fn is_throttle_text(text: &str) -> bool {
    THROTTLE_TEXT.as_ref().is_some_and(|re| re.is_match(text))
}

/// Issue 1395 part two: `text`, the words of a CodeCommit answer whose typed code is no throttle, with the words a throttle is
/// told by spaced apart (`Throttling Exception`, `HTTP status 503`, `returned error code 503`), so [`is_throttle_text`] never reads a
/// throttle that the service's code did not name. The CodeCommit adapter writes every text it does not build from a throttle code
/// through it (`crate::aws`).
pub fn without_throttle_words(text: &str) -> String {
    spaced_apart(THROTTLE_TEXT.as_ref(), text)
}

/// [`without_throttle_words`] over `pattern`: each match of a throttle's words spaced apart; a match in none of the three forms stays as
/// it is, and with no pattern (one that did not compile) the text stays as it is.
fn spaced_apart(pattern: Option<&Regex>, text: &str) -> String {
    match pattern {
        Some(re) => re
            .replace_all(text, |c: &regex::Captures<'_>| {
                let m = &c[0];
                if let Some(code) = m.strip_suffix("Exception") {
                    format!("{code} Exception")
                } else if let Some(rest) = m.strip_prefix("HTTP ") {
                    format!("HTTP status {rest}")
                } else if let Some(rest) = m.strip_prefix("returned error: ") {
                    format!("returned error code {rest}")
                } else {
                    m.to_string()
                }
            })
            .into_owned(),
        None => text.to_string(),
    }
}

/// Whether `e` is a throttle: an `Unavailable` whose text reports one. Every other kind, a refusal included, is not.
pub fn is_throttle(e: &DeliveryError) -> bool {
    matches!(e, DeliveryError::Unavailable(m) if is_throttle_text(m))
}

/// At planning, `e` of the call `call` (`GetRepository`, `CreateRepository`, `git fetch`, ...) on `repository`: a throttle becomes
/// [`DeliveryError::Throttled`] with the text `CodeCommit <call> of <repository>: <what CodeCommit or git said>`, and anything else is
/// `e` unchanged.
pub fn at_planning(call: &str, repository: &str, e: DeliveryError) -> DeliveryError {
    match e {
        // The adapter and git name the call at the front (`CodeCommit GetRepository: `, `git fetch: `): only a failure of that call
        // counts, so a throttle of another service on the way (the allowlist's table) is never called CodeCommit's.
        DeliveryError::Unavailable(m) if is_throttle_text(&m) => {
            let said = m
                .strip_prefix(&format!("CodeCommit {call}: "))
                .or_else(|| m.strip_prefix(&format!("{call}: ")));
            match said {
                Some(said) => {
                    DeliveryError::Throttled(format!("CodeCommit {call} of {repository}: {said}"))
                }
                None => DeliveryError::Unavailable(m),
            }
        }
        other => other,
    }
}

/// [`at_planning`] as a closure for `map_err`.
pub fn planning(
    call: &'static str,
    repository: &str,
) -> impl FnOnce(DeliveryError) -> DeliveryError {
    let repository = repository.to_string();
    move |e| at_planning(call, &repository, e)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 1395 part two, the diff coverage of the words spaced apart: a match in none of the three forms is kept as it was, and without
    /// a pattern (one that did not compile) the text is kept whole, so the adapter's text is never cut.
    #[test]
    fn d1395bfixfixfix_cov_a_match_of_no_known_form_and_a_missing_pattern_leave_the_text_as_it_is()
    {
        let other = Regex::new(r"\bRate exceeded\b").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            spaced_apart(Some(&other), "service error: Rate exceeded, try later"),
            "service error: Rate exceeded, try later"
        );
        let text = "upstream said ThrottlingException and HTTP 503";
        assert_eq!(spaced_apart(None, text), text);
        // The pattern of the product spaces both apart.
        assert_eq!(
            spaced_apart(THROTTLE_TEXT.as_ref(), text),
            "upstream said Throttling Exception and HTTP status 503"
        );
    }
}
