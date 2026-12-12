//! Issue 1289: the compactions the engine reports in the answer of a `session/prompt`, said as notices of the run.
//!
//! The engine's patch 0010 empties its list of compactions at the start of each prompt and returns it when it answers the prompt, as
//! `result._meta.harness.compactions` (each entry `{mode, tokensBefore?, tokensAfter?, messagesBefore?, messagesAfter?}`), with the
//! settings the turn ran with in `result._meta.harness.compaction` (`thresholdRatio`, `windowTokens`, `null` for a window it does not
//! know). So a compaction is known only when its prompt is answered, not at the moment the engine compacts, and a prompt that ends in
//! an error reports none.
//!
//! The token counts are the engine's estimates: patch 0010 sets `tokensBefore` from the fork's estimate of the request
//! (`requestInputTokens`) and compares that estimate (and the provider's reported count, capped at a factor of it) with the trigger, so
//! the sentences say "an estimated ... tokens", and a count below the trigger times the window is no sign that the trigger failed.
//!
//! [`say`] turns each well-formed entry into one `turn.progress` event of kind `notify` with the reason [`NOTE_REASON`], in the
//! worker's own sentence ([`sentences`]), with a log line `direct turn compaction: <sentence>`. It is sent with
//! `DirectCollector::record_note`: no ladder event, so no module can turn it into a prompt, and it changes no outcome. Nothing here can
//! fail, wait or end a run: an answer it cannot read says nothing.

use crate::direct::collector::DirectCollector;
use serde_json::Value;

/// The reason of the notice (`notify`), the word the client reads (`ham_core::notice::COMPACTION`).
pub const NOTE_REASON: &str = "compaction";

/// The most compactions said one by one for one answer; one more sentence names how many were left out. The long test run of issue 23
/// saw at most three in one prompt, each of which halved the conversation, so eight leaves room for a long prompt and still bounds what
/// one answer adds to the run's events and to the run screen.
pub const MAX_SAID: usize = 8;

/// The engine's own range of the trigger (patch 0010, `MIN_THRESHOLD_RATIO` and `MAX_THRESHOLD_RATIO`); a value outside it is not said.
const TRIGGER_RANGE: std::ops::RangeInclusive<f64> = 0.1..=0.99;

/// Why the engine compacted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The conversation reached the trigger (`auto`).
    Auto,
    /// The provider refused a request as too long (`overflow_recovery`).
    OverflowRecovery,
    /// Someone asked for it (`manual`).
    Manual,
}

impl Mode {
    fn of(word: &str) -> Option<Self> {
        match word {
            "auto" => Some(Self::Auto),
            "overflow_recovery" => Some(Self::OverflowRecovery),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Self::Auto => "at its trigger",
            Self::OverflowRecovery => "after a request was refused as too long,",
            Self::Manual => "on request",
        }
    }
}

/// One compaction as the engine reported it; a count it left out is `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compaction {
    pub mode: Mode,
    pub tokens_before: Option<u64>,
    pub tokens_after: Option<u64>,
    pub messages_before: Option<u64>,
    pub messages_after: Option<u64>,
}

/// What one answer reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reported {
    /// The well-formed entries, in the engine's order.
    pub entries: Vec<Compaction>,
    /// The trigger (a share of the window) and the window in tokens, when the settings name both and both are what the engine writes.
    pub trigger: Option<(f64, u64)>,
    /// The trigger alone, when the settings name one the engine writes and a window that is known or `null` (the engine writes `null`
    /// for a window it does not know, and the ratio is then said as a share of the context window).
    pub ratio: Option<f64>,
}

/// The compactions of the answer `result` of a `session/prompt`. An entry that is not an object, has no known mode, or carries a count
/// that is not a whole number of zero or more is skipped; no `_meta`, no list or an empty list reads as none.
pub fn read(result: &Value) -> Reported {
    let Some(harness) = result.pointer("/_meta/harness").filter(|h| h.is_object()) else {
        return Reported::default();
    };
    let entries = harness
        .get("compactions")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(entry).collect())
        .unwrap_or_default();
    let settings = harness.get("compaction").and_then(|c| {
        let ratio = c
            .get("thresholdRatio")
            .and_then(Value::as_f64)
            .filter(|r| TRIGGER_RANGE.contains(r))?;
        // A window the engine does not know is `null`; any other value that is not a whole number above zero makes the settings
        // unreadable.
        let window = match c.get("windowTokens") {
            None | Some(Value::Null) => None,
            Some(w) => Some(w.as_u64().filter(|w| *w > 0)?),
        };
        Some((ratio, window))
    });
    Reported {
        entries,
        trigger: settings.and_then(|(r, w)| w.map(|w| (r, w))),
        ratio: settings.map(|(r, _)| r),
    }
}

fn entry(v: &Value) -> Option<Compaction> {
    let mode = Mode::of(v.get("mode")?.as_str()?)?;
    // A count left out (or `null`) is unknown; any other value that is not a whole number of zero or more makes the entry unreadable.
    let count = |name: &str| -> Option<Option<u64>> {
        match v.get(name) {
            None | Some(Value::Null) => Some(None),
            Some(n) => n.as_u64().map(Some),
        }
    };
    Some(Compaction {
        mode,
        tokens_before: count("tokensBefore")?,
        tokens_after: count("tokensAfter")?,
        messages_before: count("messagesBefore")?,
        messages_after: count("messagesAfter")?,
    })
}

/// `n` with a comma between each group of three digits (83,795).
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A share with at most three decimals and no trailing zero (0.1, 0.85, 0.855): the engine takes any value of its range.
fn share(r: f64) -> String {
    let s = format!("{r:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The counts before and after, `lead` in front ("an estimated " for the tokens, which are the engine's estimates; "" for the messages).
fn pair(before: Option<u64>, after: Option<u64>, unit: &str, lead: &str) -> Option<String> {
    match (before, after) {
        (Some(b), Some(a)) => Some(format!("{lead}{} to {} {unit}", grouped(b), grouped(a))),
        (Some(b), None) => Some(format!("{lead}{} {unit} before", grouped(b))),
        (None, Some(a)) => Some(format!("{lead}{} {unit} after", grouped(a))),
        (None, None) => None,
    }
}

/// The words in front of the token counts: the engine estimates them (see the module's notes).
const ESTIMATE: &str = "an estimated ";

fn capitalized(label: &str) -> String {
    let mut c = label.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The most characters of one sentence: the client shows a notice in one line of this many and cuts a longer one
/// (`ham_core::notice::NOTICE_MAX_CHARS`).
pub const MAX_CHARS: usize = 160;

/// The worker's sentences for one answer, `engine` the run's display label (`engine::direct::engine_label`; "the engine" for an
/// engine without one): one per entry, the token counts as the engine's estimates, the first with the trigger and the window when the
/// settings name them (the trigger as a share of the context window when the engine does not know the window), at most [`MAX_SAID`],
/// then one that names how many more there were. Each sentence keeps within [`MAX_CHARS`]: the first tries the trigger in its long
/// form and then in its short form, first with and then without its message counts, and else says the trigger in a sentence of its
/// own after it; a sentence that still does not fit leaves out its message counts. The token counts are always said.
pub fn sentences(read: &Reported, engine: &str) -> Vec<String> {
    let who = capitalized(engine);
    let fits = |s: &String| s.chars().count() <= MAX_CHARS;
    let mut out: Vec<String> = Vec::new();
    for (i, c) in read.entries.iter().take(MAX_SAID).enumerate() {
        let tokens = pair(c.tokens_before, c.tokens_after, "tokens", ESTIMATE);
        let messages = pair(c.messages_before, c.messages_after, "messages", "");
        let sentence = |with_messages: bool, trigger: &str| {
            let counts: Vec<&str> = tokens
                .iter()
                .chain(messages.iter().filter(|_| with_messages))
                .map(String::as_str)
                .collect();
            let counts = if counts.is_empty() {
                String::new()
            } else {
                format!(": {}", counts.join(", "))
            };
            format!(
                "{who} compacted the conversation {} in the last prompt{counts}{trigger}.",
                c.mode.words()
            )
        };
        let alone = || {
            let full = sentence(true, "");
            if fits(&full) {
                full
            } else {
                sentence(false, "")
            }
        };
        let said = read.ratio.map(|r| (r, read.trigger.map(|(_, w)| w)));
        match said.filter(|_| i == 0) {
            None => out.push(alone()),
            Some((ratio, window)) => {
                let r = share(ratio);
                let w = window.map_or_else(
                    || "the context window".to_string(),
                    |w| format!("{} tokens", grouped(w)),
                );
                let long = format!("; the trigger is {r} of {w}");
                let short = format!("; trigger {r} of {w}");
                let tries = [
                    sentence(true, &long),
                    sentence(true, &short),
                    sentence(false, &long),
                    sentence(false, &short),
                ];
                match tries.into_iter().find(|s| fits(s)) {
                    Some(s) => out.push(s),
                    None => {
                        out.push(alone());
                        out.push(format!(
                            "{who}'s compaction trigger in that prompt was {r} of {w}."
                        ));
                    }
                }
            }
        }
    }
    let left = read.entries.len().saturating_sub(MAX_SAID);
    if left > 0 {
        let times = if left == 1 { "time" } else { "times" };
        out.push(format!(
            "{who} compacted the conversation {left} more {times} in the last prompt; the run names the first {MAX_SAID}."
        ));
    }
    out
}

/// Says the compactions of the answered prompt `result`: one notice and one log line per sentence ([`sentences`]), in order. An answer
/// without a readable compaction says nothing. Returns whether the answer reported one (issue 1301: the next prompt then names the file
/// that keeps the request, `kept_request.rs`).
pub fn say(collector: &DirectCollector, result: &Value) -> bool {
    let reported = read(result);
    if reported.entries.is_empty() {
        return false;
    }
    for sentence in sentences(&reported, collector.engine_label()) {
        collector.record_note(NOTE_REASON, &sentence);
        collector.log_line(&format!("direct turn compaction: {sentence}"));
    }
    true
}
