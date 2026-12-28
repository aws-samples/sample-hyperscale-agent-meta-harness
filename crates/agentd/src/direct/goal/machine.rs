//! The rules of the goal-loop supervisor, pure: what ends a run, when a "continue" is sent, when a done claim counts.
//! It reads facts (a round started, a round ended and what the tree looked like, the model called the completion tool, the goal is or is not
//! in the state file) with the time they were seen, and answers [`Decision`]. It has no clock, no file and no engine of its own, so the tests
//! move time by hand.
//!
//! There is no cap on rounds or tokens: every brake is a stall. The numbers are [`Limits`].
//!
//! Order of the answer: a done claim, then BLOCKED twice, then a text-only stall, then rounds that change nothing and bring
//! nothing new (issue 1439: [`News`]; rounds that change nothing and bring something new go on, [`Decision::GoOn`]), then a round in flight
//! (wait), then a goal that left the state file, then a dead loop (a continue, or, after [`Limits::kicks_max`] continues with nothing
//! changed, the numbered checks of the goal card: issue 1439, the dead loop ends no run while the goal is open). The first continue after a
//! round that ended aborted counts toward no stop ([`Machine::continue_follows_abort`]: the goal module sends it as the open checks of the
//! goal card), and the machine keeps the cause of each round that ended aborted ([`Machine::abort_causes`]).
//! A brake that fired stays the answer.
//!
//! The detail of a brake names its rule word in a sentence of its own after the first (issue 1104), and the quote of the engine's `BLOCKED:`
//! line keeps the whole line when the detail holds it ([`fit_quote`]).

use crate::direct::goal::rounds::{RoundEnd, blocked_line};
use harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS;
use std::time::{Duration, Instant};

/// The thresholds of the rules. `Default` holds the numbers of the decision record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How the words of a brake name the engine (its display name, or `the engine`).
    pub who: &'static str,
    /// Rounds in a row that end with the same `BLOCKED:` line.
    pub blocked_rounds: u32,
    /// Rounds in a row with no tool call and no change of the tree.
    pub stall_rounds: u32,
    /// Rounds in a row with no change of the tree. Issue 1439: that many end the run when they also brought nothing new ([`News`]); with
    /// something new among them the loop goes on ([`Decision::GoOn`]).
    pub idle_rounds: u32,
    /// How long after a completed round with no new round the loop counts as dead.
    pub kick_after: Duration,
    /// How long after a round that ended aborted or failed (the plugin queues nothing after those) the loop counts as dead.
    pub dead_grace: Duration,
    /// Continues with no change of the tree between them before the loop gets the numbered checks of the goal card instead (issue 1439: no
    /// value ends the run; 0 sends the checks at the first dead loop). The first continue after a round that ended aborted is not counted.
    pub kicks_max: u32,
    /// How long a done claim waits for a new round that would take its place.
    pub settle: Duration,
    /// Without the observer: how long the engine must be quiet after a done claim.
    pub fallback_quiet: Duration,
    /// How long the goal must be missing from the state file before that is reported (a read can meet half a write).
    pub cleared_confirm: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            who: "the engine",
            blocked_rounds: 2,
            stall_rounds: 3,
            idle_rounds: 5,
            kick_after: Duration::from_secs(15),
            dead_grace: Duration::from_secs(2),
            kicks_max: 2,
            settle: Duration::from_secs(3),
            fallback_quiet: Duration::from_secs(15),
            cleared_confirm: Duration::from_secs(2),
        }
    }
}

/// What the work tree looked like at the end of a round, compared with the end of the round before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fp {
    /// It could not be measured: counted as a change, never as "nothing changed".
    Unknown,
    /// The same as at the end of the round before.
    Same,
    /// Not the same as at the end of the round before, but a tree the work was in earlier (edits that undo each other): no change.
    Seen,
    /// This fingerprint (compared with the last one known).
    Is(String),
}

/// Issue 1439: what a round brought beside changed files, as [`news`](super::news) reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// A tool answered something the run had not seen.
    pub answers: bool,
    /// A call gave an answer the run had seen, but not from this call.
    pub calls: bool,
    /// A check of the goal card ran with a result it did not have since the last changed file.
    pub checks: bool,
    /// The lifecycle records hold a line they did not hold before.
    pub records: bool,
    /// What changed and no longer counts; no news.
    pub over: Over,
    /// Issue 1508: the round only waited, since then ([`wait`](super::wait)): it adds nothing to a count and resets none.
    pub waited: Option<Instant>,
    /// Issue 1508: the round started nothing; and a command the run started before still works, which then holds the stop: such a round is neutral
    /// like one that waited.
    pub quiet: bool,
    pub working: bool,
}

/// Issue 1439: what a round with no news still brought, past the bound of rounds it counts in between two changed files
/// ([`news::RESULTS_MAX`](super::news::RESULTS_MAX)). The stop names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Over {
    /// A short answer, or the short result of a check, that the run had not seen.
    pub short: bool,
    /// The result of a check, longer than that.
    pub checks: bool,
    /// An answer the run had seen, from a call that had not given it.
    pub known: bool,
    /// A new line in the lifecycle records.
    pub records: bool,
    /// A helper agent answered, which never counts.
    pub helpers: bool,
}

impl Over {
    fn and(self, other: Self) -> Self {
        Self {
            short: self.short || other.short,
            checks: self.checks || other.checks,
            known: self.known || other.known,
            records: self.records || other.records,
            helpers: self.helpers || other.helpers,
        }
    }

    /// `short answers changed and the records gained lines`; empty when nothing changed that counts in a bounded number of rounds.
    fn words(self) -> String {
        let counts = self.short || self.checks || self.known || self.records;
        listed(&[
            (self.short, "short answers changed"),
            (self.checks, "results of checks changed"),
            (self.known, "answers seen before came back"),
            (self.records, "the records gained lines"),
            (counts && self.helpers, "helper agents answered"),
        ])
    }
}

/// The words that are on, as a list in a sentence.
fn listed(all: &[(bool, &str)]) -> String {
    let said: Vec<&str> = all.iter().filter(|(on, _)| *on).map(|(_, w)| *w).collect();
    match said.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => said.concat(),
    }
}

impl News {
    pub fn any(self) -> bool {
        self.answers || self.calls || self.checks || self.records
    }

    fn and(self, other: Self) -> Self {
        Self {
            answers: self.answers || other.answers,
            calls: self.calls || other.calls,
            checks: self.checks || other.checks,
            records: self.records || other.records,
            over: self.over.and(other.over),
            ..other
        }
    }

    /// The news in words (`new tool answers and new record lines`); empty for none.
    pub fn words(self) -> String {
        listed(&[
            (self.answers, "new tool answers"),
            (self.calls && !self.answers, "new calls"),
            (self.checks, "a new check result"),
            (self.records, "new record lines"),
        ])
    }
}

/// A fact the supervisor is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Obs {
    /// An engine run started (a line of the rounds log).
    Start { n: u64 },
    /// An engine run ended.
    End { end: RoundEnd, fp: Fp },
    /// Issue 1439: what the round whose end is told next brought beside changed files. A round with none told brought nothing new.
    News(News),
    /// The model called the completion tool and the plugin accepted it (the ACP stream says so).
    Candidate { summary: Option<String> },
    /// The engine sent a line (the observer may be missing; this is the only clock then).
    Line,
}

/// The rule that ended a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// The same `BLOCKED:` line in a row.
    Blocked,
    /// Rounds with no tool call and no change.
    TextOnly,
    /// Rounds with no change that brought nothing new (issue 1439).
    NoProgress,
    /// The loop stopped again and again and nothing changed. Issue 1439: the machine no longer takes this brake (a dead loop gets the checks
    /// of the goal card); the word stays for the summaries of earlier workers and the readers of the stop.
    DeadLoop,
    /// The model called the completion tool but its round did not end completed with a message (issue 1324: the stop names the round's
    /// own error, else its status, else that it had no message).
    Unfinished,
    /// The goal left the state file and the model never completed it.
    Cleared,
    /// Tool calls inside one round that changed no file and brought no text (many varied calls over a long time); see [`watch`](super::watch).
    RoundNoProgress,
}

impl Rule {
    /// A short word for events and logs.
    pub fn word(self) -> &'static str {
        match self {
            Self::Blocked => "blocked-twice",
            Self::TextOnly => "text-only-stall",
            Self::NoProgress => "no-progress",
            Self::DeadLoop => "dead-loop",
            Self::Unfinished => "unfinished-claim",
            Self::Cleared => "goal-cleared",
            Self::RoundNoProgress => "round-no-progress",
        }
    }
}

/// Issue 1104: `line` whole when it has at most `room` characters. A longer line is cut so that the kept part and an ellipsis (`…`) fill at
/// most `room`: at the last space in it, when that space comes after the line's first word, else where the room ends. The detail of a run
/// is cut at [`MAX_DIRECT_DETAIL_CHARS`] with no mark, so the quote is fitted before.
pub fn fit_quote(line: &str, room: usize) -> String {
    if line.chars().count() <= room {
        return line.to_string();
    }
    let Some(keep) = room.checked_sub(1) else {
        return String::new();
    };
    let head: String = line.chars().take(keep).collect();
    let at_a_word_end = line[head.len()..].starts_with(' ');
    let first_space = line.find(' ');
    let kept = if at_a_word_end && first_space.is_some_and(|f| f < head.len()) {
        head.trim_end()
    } else {
        match head.rfind(' ') {
            Some(i) if first_space.is_some_and(|f| i > f) => head[..i].trim_end(),
            _ => head.as_str(),
        }
    };
    format!("{kept}…")
}

/// Issue 1324: the most characters of a round's error that the stop of `unfinished-claim` quotes (the observer plugin writes at most 300).
pub const MAX_ROUND_ERROR_CHARS: usize = 200;

/// Issue 1324: a round's error as the stop of `unfinished-claim` quotes it: secret shapes hidden (`harness_core::refusal::redact`; the
/// session's own secret values are hidden again where the stop leaves the module), on one line with its white space joined, a sentence
/// break inside it written `; ` and a double quote `'` (the label rule ends the reason at the first `. `, and the quote stays one),
/// with no closing period, and cut by [`fit_quote`] to [`MAX_ROUND_ERROR_CHARS`]. `None` for an error that is blank, or that holds a
/// word the product never uses for a run (`banned_claim_word`: the label would lose its reason), so the stop names the status alone.
pub fn round_error_words(error: &str) -> Option<String> {
    let redacted = harness_core::refusal::redact(error);
    let one_line = redacted
        .chars()
        .map(|c| match c {
            '"' => '\'',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(". ", "; ");
    let words = one_line.trim_end_matches(['.', ' ']);
    if words.is_empty() || harness_protocol::direct::banned_claim_word(words).is_some() {
        return None;
    }
    Some(fit_quote(words, MAX_ROUND_ERROR_CHARS))
}

/// An end of the run chosen by the harness, with the words that say so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Brake {
    pub rule: Rule,
    /// One line that begins "The harness ended the run:" and names the rule; a quoted line of the engine stays in quotes.
    pub detail: String,
    /// Issue 1338: the engine's own line the detail quotes, whole (the `BLOCKED:` line of `blocked-twice`); `None` for a rule that quotes none.
    pub line: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing to do yet.
    Wait,
    /// The loop ended with a done claim that counts.
    Done { summary: Option<String> },
    /// End the run.
    Brake(Brake),
    /// The loop is dead: send "continue" ([`Machine::kicked`] after it was sent).
    Kick,
    /// Issue 1439: the loop is dead and the continues before changed nothing: send the numbered checks of the goal card
    /// ([`Machine::checks_sent`] after it was sent). The run goes on.
    Checks,
    /// Issue 1439: as many rounds as [`Limits::idle_rounds`] changed no file, but they brought something new and the goal is open: the loop goes
    /// on with the checks of the goal card. `from` and `to` are the rounds as [`Machine::ends`] counts them; the count of these rounds
    /// has started again.
    GoOn { from: u64, to: u64, news: News },
}

/// Issue 1439: a cancel agentd sent while a round was open, one of the causes of a round that ended aborted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancel {
    /// A person's message that could not wait (`ham say --now`).
    Person,
    /// The goal module's own cancel of a stalled wait for helper agents.
    Helpers,
    /// Any other `session/cancel` agentd wrote that is not the user's (the driver's cancel at a stall).
    Harness,
}

impl Cancel {
    /// The words of the cause.
    fn words(self) -> &'static str {
        match self {
            Self::Person => "a person's ham say --now message cancelled it",
            Self::Helpers => "the harness cancelled a stalled wait for helper agents",
            Self::Harness => "the harness cancelled the prompt at a stall",
        }
    }
}

/// Issue 1439: the words for a round that ended aborted with no cancel of agentd and no error in its record.
pub const NO_ABORT_CAUSE: &str = "the engine's round record gives no cause";

/// Issue 1439: what is known of one round that ended aborted.
#[derive(Clone, Debug)]
struct Aborted {
    /// The round's number as [`Machine::ends`] counts it.
    round: u64,
    cancels: Vec<Cancel>,
    /// The quotable words of the round's own error ([`round_error_words`]).
    error: Option<String>,
}

impl Aborted {
    /// The cause in words: the cancels of agentd first (a module's own cancel stands for the `session/cancel` it wrote), then the engine's
    /// error, else [`NO_ABORT_CAUSE`].
    fn cause(&self) -> String {
        let module = self
            .cancels
            .iter()
            .any(|c| matches!(c, Cancel::Person | Cancel::Helpers));
        let mut parts: Vec<String> = Vec::new();
        for c in &self.cancels {
            if module && *c == Cancel::Harness {
                continue;
            }
            let w = c.words().to_string();
            if !parts.contains(&w) {
                parts.push(w);
            }
        }
        if let Some(e) = &self.error {
            parts.push(format!("the engine's error: \"{e}\""));
        }
        if parts.is_empty() {
            return NO_ABORT_CAUSE.to_string();
        }
        parts.join(" and ")
    }
}

#[derive(Clone, Debug)]
struct Kicked {
    at: Instant,
    /// The number of rounds started when the continue was sent: a new start means the continue (or something else) started a round.
    starts: u64,
}

/// The state of one goal loop.
#[derive(Debug)]
pub struct Machine {
    limits: Limits,
    last_fp: Option<String>,
    open: Option<u64>,
    starts: u64,
    ends: u64,
    last_end: Option<(RoundEnd, Instant)>,
    /// The `BLOCKED:` line the last round ended with and how many rounds in a row did; a person's message clears it (issue 1528).
    pub blocked: Option<(String, String, u32)>,
    text_only: u32,
    /// Completed rounds in a row with no change and nothing new.
    idle: u32,
    /// Issue 1439: the first round of that row ([`Self::ends`]), and whether a round of it went back to an earlier tree ([`Fp::Seen`]).
    idle_from: u64,
    idle_back: bool,
    /// Issue 1439: how many of that row a session before this one ended ([`Self::carrying`]), and what still changed in the row.
    idle_before: u32,
    idle_over: Over,
    /// Issue 1439: completed rounds with no change since the last change or [`Decision::GoOn`], the first of them, and what they brought.
    still: u32,
    still_from: u64,
    still_news: News,
    /// Issue 1439: what was told of the round whose end comes next.
    news: News,
    /// Issue 1508: the row of neutral rounds: since when, how many, and whether the person was told; whether such a round lies in the idle row;
    /// whether a command worked as the last round ended, and whether that round holds the stop; and the program of the last look.
    waits: Option<(Instant, u32, bool)>,
    idle_waited: bool,
    pub worked: bool,
    held: bool,
    pub look: Option<&'static str>,
    kicks: u32,
    kicked: Option<Kicked>,
    /// Issue 1439: the number of rounds ended ([`Self::ends`]) when the loop's last prompt was sent (a continue or the checks of
    /// the goal card); `None` before the first.
    prompted_at_end: Option<u64>,
    candidate: Option<(Instant, Option<String>)>,
    last_line: Option<Instant>,
    /// The goal was last read as active (`true`) or missing since the given time.
    goal_missing_since: Option<Instant>,
    brake: Option<Brake>,
    /// Issue 1390: the round open when a person's `--now` message cancelled the prompt; its end adds to no count of no change.
    excused: bool,
    /// Issue 1439: the cancels agentd sent that no round end has been read for yet. The rounds log is read at the module's looks, so a
    /// round can be open in the log and not yet here; a cancel is kept for the next round end read, whatever its status.
    cancels: Vec<Cancel>,
    /// Issue 1439: the rounds that ended aborted, oldest first.
    aborted: Vec<Aborted>,
    /// Issue 1439: how many of them [`Self::take_new_causes`] has handed out.
    causes_taken: usize,
}

impl Machine {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            last_fp: None,
            open: None,
            starts: 0,
            ends: 0,
            last_end: None,
            blocked: None,
            text_only: 0,
            idle: 0,
            idle_from: 0,
            idle_back: false,
            idle_before: 0,
            idle_over: Over::default(),
            still: 0,
            still_from: 0,
            still_news: News::default(),
            news: News::default(),
            waits: None,
            idle_waited: false,
            worked: false,
            held: false,
            look: None,
            kicks: 0,
            kicked: None,
            prompted_at_end: None,
            candidate: None,
            last_line: None,
            goal_missing_since: None,
            brake: None,
            excused: false,
            cancels: Vec::new(),
            aborted: Vec::new(),
            causes_taken: 0,
        }
    }

    /// The fingerprint of the tree when the loop began (the first round is compared with it).
    pub fn with_base(mut self, fp: Option<String>) -> Self {
        self.last_fp = fp;
        self
    }

    /// Issue 1439: a new session goes on with the row of rounds that changed no file and brought nothing new, and with the tree they ended in.
    /// Every other count starts again. A full row (its stop was not reached) lacks one round, so the new session has one before it ends.
    pub fn carrying(mut self, before: &Self) -> Self {
        self.last_fp = self.last_fp.or_else(|| before.last_fp.clone());
        self.idle = before.idle.min(self.limits.idle_rounds.saturating_sub(1));
        self.idle_before = self.idle;
        self.idle_back = before.idle_back;
        self.idle_over = before.idle_over;
        self.waits = before.waits;
        self
    }

    /// Issue 1508: since when the run has only waited and for how many rounds, once for a row that is as long as one that ends a run.
    pub fn take_wait(&mut self) -> Option<(Instant, u32)> {
        let full = self.limits.idle_rounds;
        let row = self.waits.as_mut().filter(|w| w.1 >= full && !w.2)?;
        row.2 = true;
        Some((row.0, row.1))
    }

    /// The row of rounds with no change and nothing new is broken.
    fn end_idle_row(&mut self) {
        self.idle = 0;
        self.idle_before = 0;
        self.idle_back = false;
        self.idle_over = Over::default();
    }

    pub fn open_round(&self) -> bool {
        self.open.is_some()
    }

    /// How many rounds have ended.
    pub fn ends(&self) -> u64 {
        self.ends
    }

    pub fn starts(&self) -> u64 {
        self.starts
    }

    pub fn last_end(&self) -> Option<&RoundEnd> {
        self.last_end.as_ref().map(|(e, _)| e)
    }

    /// When the last round was seen to end.
    pub fn last_end_at(&self) -> Option<Instant> {
        self.last_end.as_ref().map(|(_, at)| *at)
    }

    /// The limits in force.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Whether the rounds log has shown anything yet.
    pub fn observed(&self) -> bool {
        self.starts > 0 || self.ends > 0
    }

    pub fn has_candidate(&self) -> bool {
        self.candidate.is_some()
    }

    /// The goal is in the state file (`true`) or is not (`false`), as read at `at`.
    pub fn goal_seen(&mut self, at: Instant, active: bool) {
        if active {
            self.goal_missing_since = None;
        } else if self.goal_missing_since.is_none() {
            self.goal_missing_since = Some(at);
        }
    }

    /// How many continues were sent with no change of the tree since (issue 1390: tests read it; nothing of the product does).
    pub fn kicks(&self) -> u32 {
        self.kicks
    }

    /// A continue was sent at `at`: the wait before the next one starts again. Issue 1439: a continue that follows a round that ended
    /// `aborted` (the engine's turn did not end on its own) counts toward no stop, but only the first one after that round
    /// ([`Self::continue_follows_abort`]): a continue that starts no round is counted, as is a continue after any other round or before the
    /// first, so a loop whose prompts start no round still reaches the checks of the goal card.
    pub fn kicked(&mut self, at: Instant) {
        if !self.continue_follows_abort() {
            self.kicks += 1;
        }
        self.prompted_at_end = Some(self.ends);
        self.kicked = Some(Kicked {
            at,
            starts: self.starts,
        });
    }

    /// Issue 1439: the stop to answer now follows a round that ended aborted, and no prompt of the loop (a continue, the checks of
    /// the goal card) was sent since that round ended. The goal module answers such a continue with the open checks of the goal card.
    pub fn continue_follows_abort(&self) -> bool {
        self.last_end
            .as_ref()
            .is_some_and(|(e, _)| e.status == "aborted")
            && self.prompted_at_end != Some(self.ends)
    }

    /// Issue 1439: a round that ended aborted has a cause that no round event named yet ([`Self::take_new_causes`]).
    pub fn causes_pending(&self) -> bool {
        self.causes_taken < self.aborted.len()
    }

    /// Issue 1439: the prompt of [`Decision::Checks`] was sent at `at`. The wait starts again as after a continue, and the count of
    /// continues with no change starts from 0, so the next stops get plain continues again before the checks are sent again.
    pub fn checks_sent(&mut self, at: Instant) {
        self.kicks = 0;
        self.prompted_at_end = Some(self.ends);
        self.kicked = Some(Kicked {
            at,
            starts: self.starts,
        });
    }

    /// Issue 1439: agentd cancelled the engine's prompt; `cancel` says whose cancel it was. A cancel of the harness (the `session/cancel` the
    /// driver wrote, seen on the wire) waits for the next round end read, whatever round is open in the log by then. The cancel of a module
    /// (a person's `--now` message, the wait for helper agents) is told at the turn end it caused: with a round open here, or a cancel of the
    /// harness still waiting, it waits for the next round end too; else it is the cause of the round that ended last when that round ended
    /// aborted, and of nothing otherwise.
    pub fn cancel_seen(&mut self, cancel: Cancel) {
        // A cancel of the harness still waiting means the round it ended has not been read yet: the module's cancel waits with it.
        if cancel == Cancel::Harness || self.open.is_some() || !self.cancels.is_empty() {
            self.cancels.push(cancel);
            return;
        }
        if let Some(a) = self.aborted.last_mut()
            && a.round == self.ends
            && !a.cancels.contains(&cancel)
        {
            a.cancels.push(cancel);
        }
    }

    /// Issue 1439: the cause of the `round`-th round that ended (counted from 1, as [`Self::ends`] counts), when it ended aborted.
    pub fn abort_cause(&self, round: u64) -> Option<String> {
        self.aborted
            .iter()
            .find(|a| a.round == round)
            .map(Aborted::cause)
    }

    /// Issue 1439: every round that ended aborted, with its number (counted from 1, as [`Self::ends`] counts) and its cause, oldest first.
    pub fn abort_causes(&self) -> Vec<(u64, String)> {
        self.aborted.iter().map(|a| (a.round, a.cause())).collect()
    }

    /// Issue 1439: the rounds that ended aborted since the last call, with their causes, oldest first: a round event names each once, and
    /// a new machine (a fresh session, a rearm) names its own from its first round.
    pub fn take_new_causes(&mut self) -> Vec<(u64, String)> {
        let new = self
            .aborted
            .get(self.causes_taken..)
            .unwrap_or_default()
            .iter()
            .map(|a| (a.round, a.cause()))
            .collect();
        self.causes_taken = self.aborted.len();
        new
    }

    /// Issue 1390: a person's message that could not wait (`ham say --now`) cancelled the engine's prompt at `at`. The round it ended and
    /// the continues before it count toward no brake: the counts of rounds and continues with no change (`kicks`, `idle`, `text_only`)
    /// and the pending continue start again. A round still open now is the one the message ended; its end, read later from the rounds log,
    /// adds to no count either, so the result is the same whichever the module learns first. Issue 1528: a person's message clears the
    /// count of the same `BLOCKED:` line too. A brake that fired stays.
    pub fn person_interrupted(&mut self, _at: Instant) {
        // Issue 1439: the message is the cause of the round it ended, when that round ends (or ended) aborted, unless the module's own cancel
        // of a stalled wait for helper agents was told for the same prompt (its turn end reaches this branch when the engine is not told).
        let helpers = self.cancels.contains(&Cancel::Helpers)
            || self
                .aborted
                .last()
                .is_some_and(|a| a.round == self.ends && a.cancels.contains(&Cancel::Helpers));
        if !helpers {
            self.cancel_seen(Cancel::Person);
            self.blocked = None;
        }
        self.kicks = 0;
        self.end_idle_row();
        self.still = 0;
        self.text_only = 0;
        self.kicked = None;
        self.excused = self.open.is_some();
    }

    pub fn observe(&mut self, at: Instant, obs: Obs) {
        match obs {
            Obs::Line => self.last_line = Some(at),
            Obs::Start { n } => {
                self.starts += 1;
                self.open = Some(n);
                // A new round: the one a person's interrupt ended left no end line, so nothing waits to be excused.
                self.excused = false;
                if self
                    .kicked
                    .as_ref()
                    .is_some_and(|k| k.starts != self.starts)
                {
                    self.kicked = None;
                }
            }
            Obs::Candidate { summary } => {
                if self.candidate.is_none() {
                    self.candidate = Some((at, summary));
                }
            }
            Obs::News(news) => self.news = self.news.and(news),
            Obs::End { end, fp } => self.round_ended(at, end, fp),
        }
    }

    fn round_ended(&mut self, at: Instant, end: RoundEnd, fp: Fp) {
        self.ends += 1;
        self.open = None;
        // Issue 1390: the round a person's `--now` message ended counts toward no brake for no change.
        let excused = std::mem::take(&mut self.excused);
        let progress = match &fp {
            Fp::Unknown => true,
            Fp::Same | Fp::Seen => false,
            Fp::Is(f) => self.last_fp.as_deref() != Some(f.as_str()),
        };
        let back = fp == Fp::Seen;
        if let Fp::Is(f) = fp {
            self.last_fp = Some(f);
        }
        // Issue 1439: a round that brought something new is no round of a circle, however it ended.
        let news = std::mem::take(&mut self.news);
        let waited = news.waited.filter(|_| !progress);
        // A waiting round ends nothing, and the round after the command's end can read its result. Neither adds to a count or resets one.
        let worked = std::mem::replace(&mut self.worked, news.working);
        self.held = waited.is_some() || (news.quiet && (news.working || worked));
        let neutral = self.held && !progress;
        // The rounds a stop names begin with the first idle one of this session.
        self.idle_waited = self.idle > self.idle_before && (self.idle_waited || neutral);
        let row = self.waits.take();
        if neutral {
            let (since, n, told) = row.unwrap_or((waited.unwrap_or(at), 0, false));
            self.waits = Some((since, n + 1, told));
        }
        if progress {
            self.text_only = 0;
            self.kicks = 0;
            self.still = 0;
        }
        if progress || (news.any() && !neutral) {
            self.end_idle_row();
        } else if !neutral {
            self.idle_over = self.idle_over.and(news.over);
        }
        // Issue 1439: the cancels agentd sent before this end are its cause when it ended aborted; they are spent by it either way.
        let cancels = std::mem::take(&mut self.cancels);
        if end.status == "aborted" {
            self.aborted.push(Aborted {
                round: self.ends,
                cancels,
                error: end.error.as_deref().and_then(round_error_words),
            });
        }
        if end.status == "completed" {
            match blocked_line(&end.text) {
                Some(b) => {
                    let n = match &self.blocked {
                        Some((key, _, n)) if *key == b.key => n + 1,
                        _ => 1,
                    };
                    self.blocked = Some((b.key, b.shown, n));
                }
                None => self.blocked = None,
            }
            if progress || excused {
                // counters were reset above, or by the person's interrupt
            } else if neutral {
                // Issue 1508: its call still ends a row of rounds with no tool call.
                if waited.is_some() || end.iterations > 1 {
                    self.text_only = 0;
                }
            } else {
                if !news.any() {
                    if self.idle == self.idle_before {
                        self.idle_from = self.ends;
                        if self.idle == 0 {
                            // What a round before the row changed is no part of what the stop says of the row.
                            self.idle_over = news.over;
                        }
                    }
                    self.idle += 1;
                    self.idle_back |= back;
                }
                if self.still == 0 {
                    self.still_from = self.ends;
                    self.still_news = News::default();
                }
                self.still += 1;
                self.still_news = self.still_news.and(news);
                self.text_only = if end.iterations <= 1 {
                    self.text_only + 1
                } else {
                    0
                };
            }
        }
        self.last_end = Some((end, at));
    }

    /// Issue 1104: `first` is the first sentence, the one the run's label carries (`DirectOutcome::label_for_engine`); the detail adds the
    /// rule word in a sentence of its own, `Rule: <word>.`.
    fn take_brake(&mut self, rule: Rule, first: String) -> Decision {
        self.take_brake_quoting(rule, first, None)
    }

    /// [`Self::take_brake`] with a sentence after the rule word: what the rule compared (issue 1439).
    fn take_brake_comparing(&mut self, rule: Rule, first: &str, compared: &str) -> Decision {
        let b = Brake {
            rule,
            detail: format!("{first} Rule: {}. {compared}", rule.word()),
            line: None,
        };
        self.brake = Some(b.clone());
        Decision::Brake(b)
    }

    /// [`Self::take_brake`] with the engine's own line after `Its words:`, where the client reads it (its notice shows what comes
    /// before), cut by [`fit_quote`] to what the detail holds. A cut quote follows a sentence that says where the whole line is: the
    /// engine's last message, which EVIDENCE.md quotes (the line ends a round's text, at most [`super::rounds::MAX_TEXT_CHARS`]
    /// characters, and the summary keeps the last `MAX_CLINE_MESSAGE_CHARS` of the message).
    fn take_brake_quoting(&mut self, rule: Rule, first: String, quote: Option<&str>) -> Decision {
        let mut detail = format!("{first} Rule: {}.", rule.word());
        if let Some(line) = quote {
            let whole = format!("{detail} Its words: \"{line}\"");
            if whole.chars().count() <= MAX_DIRECT_DETAIL_CHARS {
                detail = whole;
            } else {
                detail.push_str(&format!(
                    " The quote is cut; {}'s last message in EVIDENCE.md holds the whole line.",
                    self.limits.who
                ));
                detail.push_str(" Its words: \"");
                let room = MAX_DIRECT_DETAIL_CHARS.saturating_sub(detail.chars().count() + 1);
                detail.push_str(&fit_quote(line, room));
                detail.push('"');
            }
        }
        let b = Brake {
            rule,
            detail,
            line: quote.map(str::to_string),
        };
        self.brake = Some(b.clone());
        Decision::Brake(b)
    }

    pub fn decide(&mut self, at: Instant) -> Decision {
        if let Some(b) = &self.brake {
            return Decision::Brake(b.clone());
        }
        if let Some((claimed_at, summary)) = self.candidate.clone() {
            return self.judge_claim(at, claimed_at, summary);
        }
        if let Some((_, shown, n)) = &self.blocked
            && *n >= self.limits.blocked_rounds
        {
            let first = format!(
                "The harness ended the run: {} reported the same blocker {n} rounds in a row.",
                self.limits.who
            );
            let shown = shown.clone();
            return self.take_brake_quoting(Rule::Blocked, first, Some(&shown));
        }
        if self.text_only >= self.limits.stall_rounds && !self.held {
            let detail = format!(
                "The harness ended the run: {} rounds in a row had no tool call and changed no file.",
                self.text_only
            );
            return self.take_brake(Rule::TextOnly, detail);
        }
        if self.idle >= self.limits.idle_rounds && !self.held {
            // Issue 1439: the first sentence is the label's; the last one says which rounds were compared and what was equal.
            let over = self.idle_over.words();
            let first = format!(
                "The harness ended the run: {} rounds in a row changed no file and brought {}.",
                self.idle,
                if over.is_empty() {
                    "nothing new"
                } else {
                    "nothing that still counts as new"
                }
            );
            let files = if self.idle_back {
                "the files were as an earlier round left them"
            } else {
                "the files were the same"
            };
            let mut rounds = if self.idle_from == self.ends {
                format!("Round {}", self.ends)
            } else {
                format!("Rounds {} to {}", self.idle_from, self.ends)
            };
            if self.idle_before > 0 {
                rounds.push_str(&format!(
                    " of this session and the {} before it",
                    self.idle_before
                ));
            }
            if self.idle_waited {
                rounds.push_str(" without those that only waited");
            }
            // Issue 1508: the last look, after the rounds, or after the files when the rounds name a session before.
            let mut files = files.to_string();
            if let Some(look) = &self.look {
                let before = self.idle_before > 0;
                let place = if before { &mut files } else { &mut rounds };
                place.push_str(&format!(" (the last look ran {look})"));
            }
            let compared = if over.is_empty() {
                format!(
                    "{rounds} were compared: {files}, and the harness saw no new tool answer{}, no new check result and no new line in the records.",
                    if self.idle_over.helpers {
                        " but the words of helper agents"
                    } else {
                        ""
                    }
                )
            } else {
                format!(
                    "{rounds} were compared: {files}; only {over}; that counts in at most {} rounds between two changed files.",
                    super::news::RESULTS_MAX
                )
            };
            return self.take_brake_comparing(Rule::NoProgress, &first, &compared);
        }
        // Issue 1439: the goal is open and the rounds brought something new, so they end nothing: the loop goes on as a dead loop does,
        // with the checks of the goal card.
        if self.still >= self.limits.idle_rounds
            && self.still_news.any()
            && self.goal_missing_since.is_none()
        {
            self.still = 0;
            return Decision::GoOn {
                from: self.still_from,
                to: self.ends,
                news: self.still_news,
            };
        }
        if self.open.is_some() {
            return Decision::Wait;
        }
        if let Some(since) = self.goal_missing_since
            && at.saturating_duration_since(since) >= self.limits.cleared_confirm
        {
            return self.take_brake(
                Rule::Cleared,
                format!(
                    "The harness ended the run: the goal is no longer in the state file and {} never completed it.",
                    self.limits.who
                ),
            );
        }
        self.dead_loop(at)
    }

    fn judge_claim(
        &mut self,
        at: Instant,
        claimed_at: Instant,
        summary: Option<String>,
    ) -> Decision {
        if self.open.is_some() {
            return Decision::Wait;
        }
        let gone = self
            .goal_missing_since
            .is_some_and(|s| at.saturating_duration_since(s) >= self.limits.cleared_confirm);
        let Some((end, ended_at)) = self.last_end.clone() else {
            // No observer: only the engine's quiet and the missing goal are left to go on.
            let quiet_since = self.last_line.map_or(claimed_at, |l| l.max(claimed_at));
            if gone && at.saturating_duration_since(quiet_since) >= self.limits.fallback_quiet {
                return Decision::Done { summary };
            }
            return Decision::Wait;
        };
        if end.status != "completed" {
            // Issue 1324: the round's own error, when its record carries one, so the stop says what failed and not only its status. The
            // run's label (120 characters of the reason) and the card's headline (160) show the start of it: where they cut inside the
            // quote they close it with the ellipsis inside (`harness_stop_reason` in harness-protocol, `goal_card::cut_closing_quote`), and
            // the detail and the run's `statusReason` keep the whole error.
            let detail = match end.error.as_deref().and_then(round_error_words) {
                Some(error) => format!(
                    "The harness ended the run: {} called the goal-complete tool, but its round ended {} with the error \"{error}\".",
                    self.limits.who, end.status
                ),
                None => format!(
                    "The harness ended the run: {} called the goal-complete tool, but its round ended {}.",
                    self.limits.who, end.status
                ),
            };
            return self.take_brake(Rule::Unfinished, detail);
        }
        if end.text.trim().is_empty() {
            return self.take_brake(
                Rule::Unfinished,
                format!(
                    "The harness ended the run: {} called the goal-complete tool, but its round ended with no message.",
                    self.limits.who
                ),
            );
        }
        if at.saturating_duration_since(ended_at) >= self.limits.settle {
            Decision::Done { summary }
        } else {
            Decision::Wait
        }
    }

    fn dead_loop(&mut self, at: Instant) -> Decision {
        let goal_active = self.goal_missing_since.is_none();
        let Some((end, ended_at)) = self.last_end.clone() else {
            return Decision::Wait;
        };
        if !goal_active {
            return Decision::Wait;
        }
        // After a continue the loop gets the long time again, whatever the last round said.
        let (since, wait) = match &self.kicked {
            Some(k) => (k.at.max(ended_at), self.limits.kick_after),
            None if end.status == "completed" => (ended_at, self.limits.kick_after),
            None => (ended_at, self.limits.dead_grace),
        };
        if at.saturating_duration_since(since) < wait {
            return Decision::Wait;
        }
        // Issue 1439: the goal is open here (a claim was judged before and the goal is in the state file), so the loop is never ended for
        // stopping: past the continues the stage allows it gets the numbered checks of the goal card, and the count starts again.
        if self.kicks >= self.limits.kicks_max {
            return Decision::Checks;
        }
        Decision::Kick
    }
}
