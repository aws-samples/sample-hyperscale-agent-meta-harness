//! Issue 1354 (protocol 1.90.0): the check hold at a run's last seal.
//!
//! When the request carries `checkWaitS` and every module voted at the run's last seal that the run is over, the driver holds the run for
//! one check result from its owner (the coordinator outside the session runs the round; the product runs none). Before it waits it saves the
//! candidate: the end preparation that the end of the run makes (HEAD back on the run's branch, the end commit with its scan, the content
//! commit, the copy of the end with its head), through [`CheckPort::prepare`]. It names the head in a `turn.progress` event of kind
//! `check-wait`, and waits on the driver's idle hold until a result for that head, the deadline, the user's cancel or the session's end.
//!
//! [`CheckHold`] is the state the driver and the messages module share: the open candidate, the holds so far, and the newest result for each
//! head. The messages module asks it what a claimed message that carries a check result does ([`CheckHold::take`]); the driver asks it
//! whether the candidate was released; the end reads [`CheckHold::summary`]. A result the module refuses for the continuation
//! limit is kept through [`CheckHold::refused`] and reads failed with the reason. Nothing here calls the network.

use crate::BoxFuture;
use harness_protocol::direct::{DirectCheck, DirectCheckState};
use harness_protocol::messages::{CheckOutcome, CheckResult, RejectReason};
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;

/// What the end preparation made for a hold: the candidate head, the count of the copy that holds it and the files the scan left out of the
/// commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub head: String,
    pub copy: u32,
    pub left_out: u32,
}

/// What the driver asks of the run to hold: the end preparation.
pub trait CheckPort: Send + Sync {
    /// Makes the candidate: HEAD back on the run's branch, the end commit with its scan, the content commit, and the copy of the end with
    /// its head. `Err` says why no candidate could be made; the hold then does not open and the run ends as it would have.
    fn prepare(&self) -> BoxFuture<'_, Result<Candidate, String>>;
}

/// What the messages module does with a claimed message that carries a check result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// A pass for the candidate of the open hold: no prompt; the hold is released.
    Released,
    /// A pass for another head, or one while no hold is open: no prompt; it changes nothing.
    Stale,
    /// A fail for the candidate of the open hold: the prompt is sent and the run goes back to work.
    ReturnedToWork,
    /// A fail for another head, or one while no hold is open: the prompt is sent as feedback.
    Feedback,
}

impl Taken {
    /// The word of `taken` in the `check-result` event.
    pub fn word(&self) -> &'static str {
        match self {
            Taken::Released => "released",
            Taken::Stale => "stale",
            Taken::ReturnedToWork => "returned-to-work",
            Taken::Feedback => "feedback",
        }
    }

    /// Whether the message goes to the engine as a prompt.
    pub fn prompts(&self) -> bool {
        matches!(self, Taken::ReturnedToWork | Taken::Feedback)
    }
}

/// The newest result for one head.
#[derive(Clone, Debug)]
struct Seen {
    round: String,
    message: String,
    outcome: CheckOutcome,
    /// The run refused the message that carried it (issue 1354, the maintainers' decision): the result reads failed with the reason.
    refused: Option<RejectReason>,
}

#[derive(Debug, Default)]
struct Inner {
    holds: u32,
    /// The candidate of the open hold and the hold's number.
    open: Option<(String, u32)>,
    released: bool,
    /// Review of issue 1354 (finding 4): a seal closed admission (`limit-reached`, `terminal`, or the real seal); no result can be admitted
    /// any more, so a hold ends at once.
    sealed: bool,
    /// The newest result for each head, oldest first.
    results: Vec<(String, Seen)>,
}

/// The hold's state, shared by the driver, the messages module and the end of the run. Every run of this build has one (review of issue
/// 1354, ruling 2): the messages module decides each claimed message that carries a check result through it, whether or not the request
/// asked for a hold. Only the driver's hold and the summary's `check` depend on the request's `checkWaitS` ([`CheckHold::asked`]).
#[derive(Debug)]
pub struct CheckHold {
    wait: Duration,
    inner: Mutex<Inner>,
}

impl CheckHold {
    /// The state of a run whose request asks for a hold of `wait`; `Duration::ZERO` for a run that asks for none.
    pub fn new(wait: Duration) -> Self {
        Self {
            wait,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The longest a hold waits: the request's bound.
    pub fn wait(&self) -> Duration {
        self.wait
    }

    /// Whether the request asked for a hold (`checkWaitS` above 0): the driver holds and the summary names the check only then.
    pub fn asked(&self) -> bool {
        !self.wait.is_zero()
    }

    /// A seal closed admission: no result can be admitted any more, and a hold ends at once (finding 4 of the review).
    pub fn sealed(&self) {
        self.lock().sealed = true;
    }

    /// Whether a seal closed admission.
    pub fn is_sealed(&self) -> bool {
        self.lock().sealed
    }

    /// How long a hold that opens now waits with `time_left` of the session left: the smaller of the bound and the time left less the
    /// reserve `margin`, never below zero. It is fixed at the hold's start: stale results and retries do not move it.
    pub fn window(&self, time_left: Duration, margin: Duration) -> Duration {
        self.wait.min(time_left.saturating_sub(margin))
    }

    /// Opens a hold on `head`; returns its number (1, 2, ...).
    pub fn open(&self, head: &str) -> u32 {
        let mut i = self.lock();
        i.holds += 1;
        let n = i.holds;
        i.open = Some((head.to_string(), n));
        i.released = false;
        n
    }

    /// Closes the open hold (work resumed, the deadline, the end).
    pub fn close(&self) {
        self.lock().open = None;
    }

    /// The candidate of the open hold and its number.
    pub fn candidate(&self) -> Option<(String, u32)> {
        self.lock().open.clone()
    }

    /// Whether a pass for the candidate of the open hold arrived.
    pub fn released(&self) -> bool {
        self.lock().released
    }

    /// What a claimed message `message` that carries `check` does, and the number of the hold it was judged against (0: none open). A
    /// pass for the candidate releases the hold; a pass is never kept for a later hold.
    pub fn take(&self, message: &str, check: &CheckResult) -> (Taken, u32) {
        let mut i = self.lock();
        let (for_candidate, hold) = match &i.open {
            Some((head, n)) => (*head == check.head_sha, *n),
            None => (false, 0),
        };
        let taken = match (check.outcome, for_candidate) {
            (CheckOutcome::Passed, true) => Taken::Released,
            (CheckOutcome::Passed, false) => Taken::Stale,
            (CheckOutcome::Failed, true) => Taken::ReturnedToWork,
            (CheckOutcome::Failed, false) => Taken::Feedback,
        };
        if taken == Taken::Released {
            i.released = true;
        }
        let seen = Seen {
            round: check.round_id.clone(),
            message: message.to_string(),
            outcome: check.outcome,
            refused: None,
        };
        i.results.retain(|(h, _)| *h != check.head_sha);
        i.results.push((check.head_sha.clone(), seen));
        (taken, hold)
    }

    /// The run refused the message `message` that carries `check` (issue 1354, the maintainers' decision: `continuation-limit`, the message
    /// limit a stage set): it is the newest result for its head and reads failed with the reason, whatever its outcome said. A refused
    /// result changes no hold.
    pub fn refused(&self, message: &str, check: &CheckResult, why: RejectReason) {
        let mut i = self.lock();
        let seen = Seen {
            round: check.round_id.clone(),
            message: message.to_string(),
            outcome: check.outcome,
            refused: Some(why),
        };
        i.results.retain(|(h, _)| *h != check.head_sha);
        i.results.push((check.head_sha.clone(), seen));
    }

    /// How many holds the run opened.
    pub fn holds(&self) -> u32 {
        self.lock().holds
    }

    /// The summary's member for the delivered head `head`: the newest result for that head, or none.
    pub fn summary(&self, head: &str) -> DirectCheck {
        let i = self.lock();
        let found = i
            .results
            .iter()
            .rev()
            .find(|(h, _)| h == head)
            .map(|(_, r)| r);
        let refused = found.and_then(|r| r.refused);
        let state = match found.map(|r| r.outcome) {
            _ if refused.is_some() => DirectCheckState::Failed,
            Some(CheckOutcome::Passed) => DirectCheckState::Passed,
            Some(CheckOutcome::Failed) => DirectCheckState::Failed,
            None => DirectCheckState::None,
        };
        DirectCheck {
            head_sha: head.to_string(),
            state,
            round_id: found.map(|r| r.round.clone()),
            message_id: found.map(|r| r.message.clone()),
            holds: i.holds,
            refused,
        }
    }
}

/// When a hold that opens now ends: `Instant::now()` plus [`CheckHold::window`].
pub fn deadline_after(window: Duration) -> Instant {
    Instant::now() + window
}

/// The prompt of a failed result: the owner's text, then a fenced block of the round, the head, the failing tests and the uncovered lines.
/// The fence is longer than any run of backticks in the block, so nothing in it can close it. The log references never go into a prompt.
pub fn failed_prompt(text: &str, check: &CheckResult) -> String {
    let mut block = format!("round: {}\nhead: {}\n", check.round_id, check.head_sha);
    if !check.failing_tests.is_empty() {
        block.push_str("failing tests:\n");
        for t in &check.failing_tests {
            block.push_str(&format!("- {t}\n"));
        }
    }
    if !check.uncovered_lines.is_empty() {
        block.push_str("uncovered lines:\n");
        for l in &check.uncovered_lines {
            block.push_str(&format!("- {l}\n"));
        }
    }
    let longest = block.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{text}\n\n{fence}\n{block}{fence}")
}
