//! What the engine spent outside every answered prompt.
//!
//! A turn's final usage takes the pinned engine's report only from the answer of a `session/prompt`: the difference of its session total across
//! that prompt; the session figure it streams after each model call feeds the live figure only. A prompt
//! that ends in an error has no answer to carry it, and the follow-up rounds the engine's goal plugin queues have no prompt at all, so their
//! tokens were not in the run's usage (the run of 2026-11-11 showed 67.6% of the metered cost). The observer writes each engine run's own
//! counts on its end line ([`super::rounds::parse_usage`]); this part adds up what the runs spent outside every prompt whose answer reported
//! usage, and the driver adds that to what the prompts reported.
//!
//! A run is matched to a prompt by time. The engine writes a run's end line before it answers the prompt that started the run, so the end of
//! that run lies between the moment the prompt was sent and the moment its answer arrived; the two times come from the clock of the machine
//! the engine runs on. A run that began and ended inside such a window is already in that prompt's figure. Every other run with counts is
//! added: the run of a prompt that ended in an error or whose answer had no usage, and every round the engine started by itself. The sum is
//! taken when the engine is gone, so the order in which end lines and answers were read does not matter, and a prompt still open then counts
//! as unanswered.
//!
//! Helper agents (issue 1290). An answer holds every model call that ended between the two readings of the session total, those of the helper
//! agents the prompt's run started too, and each helper has an end line of its own with its own calls. A helper can outlive the answer: it
//! runs on after it, or a cancel ends the prompt a moment before the helper's end line. The calls it finished before the answer are then in
//! the answer and in its end line. No line says when a call ended, but the answer says how much it holds: what it reports beyond the runs
//! that began and ended in its window is what the runs that reach out of the window spent inside it. That much is taken off those runs, each
//! kind of token by itself and never below zero, and the rest is added. The runs in question are those of the window's own stretch of work
//! ([`super::rounds::RunSpan`]): a round the engine begins once the prompt's run has ended, which can be before the answer is read, spent
//! nothing in the answer and is added in full. A run whose beginning the log does not show is matched by its end alone.
//!
//! The rounds log is the engine user's to write: each line is bounded ([`super::rounds::MAX_RUN_TOKENS`]) and what it adds is only ever added
//! on top of what the prompts reported: what an answer holds is taken off the log's part only. No outcome, label, limit or delivery depends on it.

use crate::direct::summary::add_usage;
use harness_protocol::common::Usage;
use std::collections::BTreeMap;

use super::rounds::{RunSpan, RunUsage};

/// The most runs kept; a run with more adds the first ones only (each entry is a few dozen bytes).
pub const MAX_RUNS: usize = 100_000;
/// The reads of the rounds log made when the engine is gone (each at most `rounds::POLL_BYTES`).
pub const FINAL_READS: usize = 64;

/// Milliseconds since the epoch on this machine's clock, the clock the observer writes `t` with.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A prompt whose answer reported usage.
#[derive(Clone, Copy, Debug)]
struct Window {
    /// From sending to answer.
    from: u64,
    to: u64,
    /// What the answer reported.
    usage: Usage,
}

impl Window {
    fn holds(&self, at_ms: u64) -> bool {
        self.from <= at_ms && at_ms <= self.to
    }

    /// The run is in this answer with all its calls: it began and ended in the window, or ended in it and its beginning is not known.
    fn covers(&self, run: &RunUsage) -> bool {
        self.holds(run.t_ms) && run.span.is_none_or(|s| self.holds(s.began_ms))
    }

    /// The run can have calls in this answer beside calls outside it: it was open in the window, in the stretch of work the prompt met or
    /// began. When a run that began in the window belongs to an earlier stretch, the prompt's own run has ended before this one began: the run
    /// is of a round of the engine's own, whose calls the answer does not hold.
    fn shares(&self, run: &RunUsage, span: &RunSpan) -> bool {
        span.began_ms <= self.to
            && run.t_ms >= self.from
            && span.before_ms.is_none_or(|before| before < self.from)
    }
}

/// `a` less `b`, each count by itself and never below zero.
fn less(a: Usage, b: Usage) -> Usage {
    Usage {
        input_tokens: a.input_tokens.saturating_sub(b.input_tokens),
        output_tokens: a.output_tokens.saturating_sub(b.output_tokens),
        cache_read_input_tokens: a
            .cache_read_input_tokens
            .saturating_sub(b.cache_read_input_tokens),
        cache_write_input_tokens: a
            .cache_write_input_tokens
            .saturating_sub(b.cache_write_input_tokens),
    }
}

/// The prompts of a run and the runs of its engine, for [`OutsideUsage::total`].
#[derive(Debug, Default)]
pub struct OutsideUsage {
    /// Prompts sent and not answered yet: their number and when they went out.
    open: BTreeMap<u32, u64>,
    /// Every prompt whose answer reported usage, in the order answered.
    reported: Vec<Window>,
    /// Every end line that carried counts, in the order read.
    runs: Vec<RunUsage>,
    /// The last answer added the last window of `reported`.
    last_covers: bool,
}

impl OutsideUsage {
    /// Prompt `no` went out at `at_ms`.
    pub fn prompt_sent(&mut self, no: u32, at_ms: u64) {
        self.last_covers = false;
        self.open.insert(no, at_ms);
    }

    /// Prompt `no` was answered at `at_ms` with `usage`, the usage of the answer (`None` for an error or an answer without usage). Only an
    /// answer with usage that is not all zero covers its window: an answer of zeros added nothing to what the prompts reported. An answer to
    /// a prompt that was never seen as sent changes nothing.
    pub fn prompt_replied(&mut self, no: u32, at_ms: u64, usage: Option<Usage>) {
        self.last_covers = false;
        if let Some(from) = self.open.remove(&no)
            && let Some(usage) = usage.filter(|u| *u != Usage::default())
        {
            self.reported.push(Window {
                from,
                to: at_ms,
                usage,
            });
            self.last_covers = true;
        }
    }

    /// The retry loop dropped the try just answered and goes on (the engine ended it `cancelled` by itself, and the harness resumes, or the
    /// route probe found the route down, or the user cancelled while it waited): its usage is not in what the prompts reported, so its window
    /// no longer covers its run.
    pub fn try_dropped(&mut self) {
        if std::mem::take(&mut self.last_covers) {
            self.reported.pop();
        }
    }

    /// An engine run ended with these counts.
    pub fn run_ended(&mut self, run: RunUsage) {
        if self.runs.len() < MAX_RUNS {
            self.runs.push(run);
        }
    }

    /// What the runs spent outside every prompt whose answer reported usage: the sum of the runs no such window covers, less what those
    /// answers already hold of them (module documentation). `None` when there is none, so a run with nothing outside its prompts keeps the
    /// usage it had. A run that spent nothing (it failed before its first model response) adds nothing and is not "none": a run whose only
    /// outside runs are empty keeps the usage it had too, not measured zeros.
    pub fn total(&self) -> Option<Usage> {
        let mut outside: Vec<RunUsage> = self
            .runs
            .iter()
            .filter(|r| !self.reported.iter().any(|w| w.covers(r)))
            .copied()
            .collect();
        for w in &self.reported {
            let mut sharing = outside
                .iter_mut()
                .filter(|r| r.span.is_some_and(|s| w.shares(r, &s)))
                .peekable();
            if sharing.peek().is_none() {
                continue;
            }
            let mut held = self
                .runs
                .iter()
                .filter(|r| w.covers(r))
                .fold(w.usage, |left, r| less(left, r.usage));
            for run in sharing {
                let rest = less(run.usage, held);
                held = less(held, run.usage);
                run.usage = rest;
            }
        }
        outside
            .into_iter()
            .map(|r| r.usage)
            .filter(|u| *u != Usage::default())
            .reduce(add_usage)
    }
}
