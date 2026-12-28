//! The one policy of a throttled call (issue 1525): how often it is repeated, how long the pauses are, which codes count as a throttle and what a
//! person reads when it gives up. A throttle is a refusal to take the request now (HTTP 429, `ThrottlingException`, `SlowDown`), so the
//! request did nothing and may be sent again whatever it does.
//!
//! This file needs the standard library alone. A crate that has no dependency on harness-core (`aws-error-text`, `ham`, `research-api`)
//! compiles this same file with `#[path]`, so there is one text of it and the worker image key sees each change.

use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, Instant};

/// How a call is repeated: full jitter under a doubling ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tries {
    /// Tries in all, the first included.
    pub tries: u32,
    /// The ceiling of the pause before the second try; it doubles for each later try.
    pub first_pause: Duration,
    /// The highest ceiling of a pause.
    pub max_pause: Duration,
    /// No pause ends this long or later after the first try started.
    pub bound: Duration,
}

impl Tries {
    /// The policy: 6 tries, pauses of up to 0.1 s doubling to up to 1.6 s (3.1 s at most in all), within 5 s of the first try. It fits the 28 s
    /// of an API function; a throttle that lasts longer is left to the caller's own retry (a state machine, `ham`).
    pub const STANDARD: Tries = Tries {
        tries: 6,
        first_pause: Duration::from_millis(100),
        max_pause: Duration::from_millis(1_600),
        bound: Duration::from_secs(5),
    };

    /// The ceiling of the pause after `failed` failed tries (1 or more).
    pub fn ceiling(&self, failed: u32) -> Duration {
        self.first_pause
            .saturating_mul(1u32 << failed.saturating_sub(1).min(16))
            .min(self.max_pause)
    }

    /// The pause after `failed` failed tries, `since` the first one started; `None` when no further try is made.
    pub fn pause(&self, failed: u32, since: Duration) -> Option<Duration> {
        let pause = jittered(self.ceiling(failed));
        let ends = since.checked_add(pause);
        (failed < self.tries && ends.is_some_and(|end| end < self.bound)).then_some(pause)
    }

    /// `call` until `again` says no to its answer or no further try is made: the last answer and the count of tries. `first` is when the
    /// first try counts from, `clock` reads the time and `sleep` waits.
    pub async fn run<T, C: Future<Output = T>, S: Future<Output = ()>>(
        &self,
        first: Instant,
        clock: impl Fn() -> Instant,
        sleep: impl Fn(Duration) -> S,
        again: impl Fn(&T) -> bool,
        mut call: impl FnMut() -> C,
    ) -> (T, u32) {
        let mut tries = 0;
        loop {
            tries += 1;
            let answer = call().await;
            if tries >= self.tries || !again(&answer) {
                return (answer, tries);
            }
            match self.pause(tries, clock().saturating_duration_since(first)) {
                Some(pause) => sleep(pause).await,
                None => return (answer, tries),
            }
        }
    }
}

/// A full-jitter pause: a random length from zero to `ceiling`; a ceiling too long to draw from is the pause itself. The standard library
/// seeds each hasher from the system's randomness.
pub fn jittered(ceiling: Duration) -> Duration {
    match u64::try_from(ceiling.as_nanos()) {
        Ok(nanos) if nanos < u64::MAX => {
            Duration::from_nanos(RandomState::new().hash_one(Instant::now()) % (nanos + 1))
        }
        _ => ceiling,
    }
}

/// The codes with which AWS services say that they throttle.
const CODES: [&str; 15] = [
    "BandwidthLimitExceeded",
    "EC2ThrottledException",
    "PriorRequestNotComplete",
    "ProvisionedThroughputExceeded",
    "ProvisionedThroughputExceededException",
    "RequestLimitExceeded",
    "RequestThrottled",
    "RequestThrottledException",
    "SlowDown",
    "Throttled",
    "ThrottledException",
    "Throttling",
    "ThrottlingError",
    "ThrottlingException",
    "TooManyRequestsException",
];

/// Whether `code`, the error code of an answer, is a throttle.
pub fn is_throttle_code(code: &str) -> bool {
    CODES.contains(&code)
}

/// A status that a later try may change: a throttle, or a fault of the service.
pub fn later_status(status: u16) -> bool {
    status == 429 || status >= 500
}

const SENTENCE: &str =
    " asked to slow down (too many requests at once); wait a minute, then try again";

/// What a person reads when a throttled call gave up: which service, and what to do.
pub fn asked_to_slow_down(service: &str) -> String {
    format!("{service}{SENTENCE}")
}

/// The sentence of [`asked_to_slow_down`] in `text`, which holds it after "; " or at its start.
pub fn told_in(text: &str) -> Option<&str> {
    let at = text.find(SENTENCE)?;
    let from = text[..at].rfind("; ").map_or(0, |i| i + 2);
    Some(&text[from..at + SENTENCE.len()])
}
