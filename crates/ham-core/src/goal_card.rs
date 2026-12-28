//! The card of a goal-loop brake.
//!
//! agentd's goal module ends a run with one of six stopping rules and writes a `turn.progress` event of kind `goal-loop`, phase `brake`, with
//! the `rule` and the sentence ("The harness ended the run: ..."); the round events before it carry the `rounds` and the `status` of the last
//! one. [`from_events`] reads those events and nothing else and builds the [`GoalBrakeCard`] that `RunView::goal_brake` carries: which rule, how
//! far the loop got, Cline's own `BLOCKED:` line when there is one, and the command that goes on from the run. The dashboard draws it as a card
//! and `ham watch` prints it once.
//!
//! The run is over when the card appears, so it asks for no answer in a window: it names the next instruction. Issue 1423: a run that a rule
//! of `GOAL_NO_PROGRESS_RULES` stopped ends `stalled`, and `ham resume` continues it with the request it was started with, so its card names
//! `ham resume <runId>` and then the exception of a run started with files `ham` uploaded (`ham continue` with the same `--attach`); every
//! other card names `ham continue` alone. Issue 1470: a resumable card of a run started with uploads ([`GoalBrakeCard::uploaded`], from the
//! worker's next step or the run's summary) names no `ham resume`, only `ham continue` with the same `--attach`. The run's status, once the
//! view has one that decides ([`GoalBrakeCard::run_status`]), wins over the rule. No line says
//! that the work was verified, tested, gated or evaluated; the label of the run stays the one of `run.completed`. Every string that
//! came from the agent's side passes the sanitizer before it reaches a screen.

use crate::notice::{NOTICE_MAX_CHARS, cut, goal_blocked_line};
use crate::redact::redact_tokens;
use crate::sanitize::{display_line, sanitize_block};
use harness_protocol::direct::GOAL_NO_PROGRESS_RULES;
use harness_protocol::envelope::{Envelope, EventType, Payload};
use harness_protocol::goal::GoalStatus;
use serde_json::Value;

/// Where a brake quotes the engine's last line (the sentence before it is the headline).
const QUOTE: &str = "Its words:";

/// Where agentd's stop of the brake inside a round names the next step: the card names it on its own lines, so the headline ends
/// before it (issue 1423: the headline cut the command and the run id short).
const NEXT_STEP: &str = " Next: ham ";

/// Issue 686: the words of the stop after the helper agent calls stayed open past the harness's cancels, as `Watch::helper_gave_up` of agentd
/// writes them in the brake's first sentence.
const HELPER_GAVE_UP: &str = "helper agent calls stayed open after the harness cancelled them";

/// Issue 1439: how a `no-progress` stop says that its rounds brought nothing new, and where its sentence on what was compared begins
/// (`Rounds 2 to 6 were compared: ...`), as agentd's goal machine writes them.
const NOTHING_NEW: &str = "brought nothing new";
/// The same for a stop whose rounds still changed something past the bound of what counts as new.
const NOTHING_COUNTS: &str = "brought nothing that still counts as new";
const ROUNDS: &str = " Rounds ";
const COMPARED: &str = " were compared: ";

/// What the card of a brake holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalBrakeCard {
    /// The id of the engine the run is on (an id of `crate::engines`), for the words of the card.
    pub engine: &'static str,
    /// The event id of the brake event: the card is shown once per brake.
    pub request_id: String,
    /// The stopping rule's word (`blocked-twice`, `text-only-stall`, `no-progress`, `round-no-progress`, `dead-loop`, `unfinished-claim`,
    /// `goal-cleared`), as the
    /// event wrote it; empty when the event named none.
    pub rule: String,
    /// The rounds that ended, from the last `round` event.
    pub rounds: Option<u64>,
    /// The status of the last round that ended (`completed`, `aborted`, `failed` or `unknown`).
    pub status: Option<String>,
    /// The first sentence of the brake's words ("The harness ended the run: ...").
    pub headline: String,
    /// Issue 1439: which rounds a `no-progress` stop compared and what was equal; `None` for a stop that does not say.
    pub compared: Option<String>,
    /// The engine's own `BLOCKED:` line, for the `blocked-twice` rule.
    pub blocked_line: Option<String>,
    /// The files that differed from the base when the harness braked, as the brake event names them; `None` when the event
    /// names none (an older agentd, or a tree that could not be measured).
    pub files_changed: Option<u64>,
    /// Issue 1423: the status of the run as the view knows it (`RunView::status`), set by the view; `None` from [`from_events`]. `stalled` and
    /// `paused` give the resume command, `complete`, `cleared`, `blocked` and the limits none; `active` or none leaves it to the rule.
    pub run_status: Option<GoalStatus>,
    /// Issue 1470: the run was started with files that `ham` uploaded, so a resume cannot carry them; false by default.
    pub uploaded: bool,
}

fn clean(text: &str) -> String {
    redact_tokens(&display_line(text))
}

/// Issue 1470: the worker's next-step sentence in a stop's words, from `Next: ham ` to the first `. ` (period kept) or the end, cleaned;
/// `None` for a text without one. Only the harness's words before `Its words:` are read: the engine's quoted line is never a next step.
pub fn next_step_sentence(text: &str) -> Option<String> {
    // The engine's own line after `Its words:` is the agent's text, never the harness's next step.
    let text = text.split(QUOTE).next().unwrap_or(text);
    let at = text.find(NEXT_STEP.trim_start())?;
    let rest = &text[at..];
    let sentence = rest.find(". ").map_or(rest, |end| &rest[..=end]);
    let cleaned = clean(sentence).trim().to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Issue 1470: whether a next-step sentence is the one the worker writes for a run started with files `ham` uploaded (agentd's
/// `next_step_words`): `ham continue` with the same `--attach`. The sentence of a v5.73 worker (`ham pull ... or ham continue ...`) is not.
fn names_uploads(sentence: &str) -> bool {
    sentence.starts_with("Next: ham continue ") && sentence.contains("with the same --attach")
}

/// The number in "<n> rounds in a row" of a stop sentence (agentd's `goal::machine` words: "3 rounds in a row had no tool call",
/// "reported the same blocker 2 rounds in a row", before issue 1528 "ended 2 rounds in a row with the same last line"), or `None` for a
/// sentence without it.
fn rounds_in_a_row(sentence: &str) -> Option<u64> {
    let (before, _) = sentence.split_once(" rounds in a row")?;
    let digits: String = before
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

fn inline(e: &Envelope) -> Option<&Value> {
    match &e.payload {
        Payload::Inline { value } => Some(value),
        Payload::ClaimCheck { .. } => None,
    }
}

fn goal_loop(e: &Envelope) -> Option<(&Value, &str)> {
    if e.event_type != EventType::TurnProgress {
        return None;
    }
    let v = inline(e)?;
    (v.get("kind")?.as_str()? == "goal-loop").then_some(())?;
    Some((v, v.get("phase")?.as_str()?))
}

/// The card of the last brake in `events` (in event-id order), or `None` for a run that no rule stopped.
pub fn from_events<'a>(events: impl IntoIterator<Item = &'a Envelope>) -> Option<GoalBrakeCard> {
    let mut brake: Option<&Envelope> = None;
    let mut rounds: Option<u64> = None;
    let mut status: Option<String> = None;
    let mut engine = crate::engines::default_engine();
    let mut engine_seen = false;
    for e in events {
        if !engine_seen && let Some(named) = crate::engines::engine_in(e) {
            engine = named;
            engine_seen = true;
        }
        match goal_loop(e) {
            Some((_, "brake")) => brake = Some(e),
            Some((v, "round")) => {
                if let Some(n) = v.get("rounds").and_then(Value::as_u64) {
                    rounds = Some(n);
                    status = v
                        .get("status")
                        .and_then(Value::as_str)
                        .map(|s| clean(s).trim().to_string())
                        .filter(|s| !s.is_empty());
                }
            }
            _ => {}
        }
    }
    let brake = brake?;
    let (v, _) = goal_loop(brake)?;
    let rule = v
        .get("rule")
        .and_then(Value::as_str)
        .map(|r| clean(r).trim().to_string())
        .unwrap_or_default();
    let words = v.get("text").and_then(Value::as_str).unwrap_or("");
    let first = words.split(QUOTE).next().unwrap_or(words);
    let first = first.split(NEXT_STEP).next().unwrap_or(first);
    let (first, compared) = match first.split_once(ROUNDS) {
        Some((head, rest)) if rest.contains(COMPARED) => {
            (head, Some(clean(&format!("{}{rest}", ROUNDS.trim_start()))))
        }
        _ => (first, None),
    };
    let first = clean(first).trim().to_string();
    let headline = if !first.is_empty() {
        cut_closing_quote(&first, NOTICE_MAX_CHARS)
    } else if rule.is_empty() {
        "The harness ended the run.".to_string()
    } else {
        format!("The harness ended the run: rule {rule}.")
    };
    Some(GoalBrakeCard {
        engine: engine.id,
        request_id: brake.event_id.clone(),
        rule,
        rounds,
        status,
        headline,
        compared,
        blocked_line: goal_blocked_line(brake),
        files_changed: v.get("filesChanged").and_then(Value::as_u64),
        run_status: None,
        uploaded: next_step_sentence(words).is_some_and(|s| names_uploads(&s)),
    })
}

/// Issue 686: the sentence about the `n` files that differed from the code the run started from (the brake's `filesChanged`), for the goal
/// card's line and the run card's `Files` row (`render::FILES_LABEL`). The count is taken when the brake fired, before the run's last turn.
pub fn files_at_stop(n: u64) -> String {
    let files = if n == 1 {
        "1 file differed".to_string()
    } else {
        format!("{n} files differed")
    };
    format!(
        "When the harness's brake fired, {files} from the code the run started from (lifecycle records included)."
    )
}

/// [`cut`] at a word (issue 1423): the text before the last space that keeps it within `max` characters with the ellipsis, so a command or a
/// run id is never cut inside; a text with no space there is cut as [`cut`] cuts it.
fn cut_at_word(text: &str, max: usize) -> String {
    let out = cut(text, max);
    if out == text {
        return out;
    }
    let head: String = text.chars().take(max.saturating_sub(1)).collect();
    let next_is_space = text.chars().nth(head.chars().count()) == Some(' ');
    let kept = if next_is_space {
        head.as_str()
    } else {
        head.rsplit_once(' ').map_or(head.as_str(), |(k, _)| k)
    };
    format!("{}\u{2026}", kept.trim_end())
}

/// Issue 1324: [`cut_at_word`], and a cut that falls inside a quote (the error an `unfinished-claim` stop quotes) closes it after the ellipsis,
/// still within `max` characters.
fn cut_closing_quote(text: &str, max: usize) -> String {
    let out = cut_at_word(text, max);
    if out == text || out.matches('"').count().is_multiple_of(2) {
        return out;
    }
    let mut head = cut_at_word(text, max.saturating_sub(1));
    if !head.matches('"').count().is_multiple_of(2) {
        head.push('"');
    }
    head
}

impl GoalBrakeCard {
    /// The border title of the card.
    pub fn title(&self) -> String {
        "goal loop stopped by the harness".to_string()
    }

    /// What the rule means, in one sentence. A rule this client has no words for is said so.
    pub fn explain(&self) -> String {
        let say = |t: &str| crate::engines::say_for(Some(self.engine), t);
        if self.rule == "round-no-progress" {
            // Issue 686: the helper give-up stop (`Watch::helper_gave_up` of agentd) counts cancels across the run and names no stretch.
            if self.headline.contains(HELPER_GAVE_UP) {
                return say(
                    "{engine}'s helper agent calls stayed open after the harness cancelled them, so the harness ended the run.",
                );
            }
            // Issue 686: the stop is about a stretch of the run (the first line names it), not the whole run.
            return say(
                "{engine} kept calling tools inside one round with no change outside the lifecycle records for the stretch named above, so the harness ended the run.",
            );
        }
        match self.rule.as_str() {
            "blocked-twice" => say("{engine} ended two rounds in a row with the same line that begins BLOCKED:, so the harness stopped the loop."),
            "text-only-stall" => "Several rounds in a row had no tool call and changed no file, so the harness stopped the loop.".to_string(),
            "no-progress" if self.headline.contains(NOTHING_NEW) => "Several rounds in a row changed no file and brought nothing new, so the harness stopped the loop.".to_string(),
            "no-progress" if self.headline.contains(NOTHING_COUNTS) => "Several rounds in a row changed no file and brought nothing that still counts as new, so the harness stopped the loop.".to_string(),
            "no-progress" => "Several rounds in a row changed no file, so the harness stopped the loop.".to_string(),
            "dead-loop" => "The goal loop stopped and the harness's continues did not start it again.".to_string(),
            "unfinished-claim" => say("{engine} called its goal-complete tool, but the round after it failed or ended with no message; the first line says which."),
            "goal-cleared" => say("The goal left the loop's state and {engine} never completed it."),
            _ => "The harness stopped the goal loop by a rule this client has no words for.".to_string(),
        }
    }

    /// The counter line, when the round events gave one. The worker writes a round event at most once in a few seconds, so the last one
    /// can count fewer rounds than the stop sentence counts in a row; the line then
    /// says the loop ran at least the rounds of the sentence, and the status of the last round is not known from the events.
    fn counter(&self) -> Option<String> {
        let n = self.rounds?;
        if let Some(in_a_row) = rounds_in_a_row(&self.headline).filter(|r| *r > n) {
            return Some(format!(
                "The goal loop ran at least {in_a_row} rounds; the round events counted {n} when they were last written."
            ));
        }
        let noun = if n == 1 { "round" } else { "rounds" };
        let last = match self.status.as_deref() {
            Some(s @ ("completed" | "aborted" | "failed")) => format!("the last one {s}"),
            _ => "the last one's status is unknown".to_string(),
        };
        Some(format!("The goal loop ran {n} {noun}; {last}."))
    }

    /// Issue 1423: whether the next step is `ham resume`. The run's status decides once it is one that does: `stalled` and `paused` are
    /// continued by a resume, and every other end (`complete`, a recorded cancel among them) is not. While the view has no such status the
    /// rule decides: a stop for no progress (`GOAL_NO_PROGRESS_RULES`) ends the run `stalled`.
    pub fn resumable(&self) -> bool {
        match self.run_status {
            Some(GoalStatus::Stalled | GoalStatus::Paused) => true,
            Some(GoalStatus::Active) | None => GOAL_NO_PROGRESS_RULES.contains(&self.rule.as_str()),
            Some(_) => false,
        }
    }

    /// The lines of the card for a screen `width` columns wide: the headline, what the rule means, how far the loop got, the engine's own line,
    /// and the command that goes on from the run; a run that changed no file delivered no code, and the card says so before the command.
    /// A run [`Self::resumable`] names `ham resume <run>` first and then the exception of a run started with files `ham` uploaded,
    /// `ham continue` with the same `--attach` (issue 1423); any other run names `ham continue <run>` alone. Issue 1470: a run that can be
    /// resumed and was started with uploads ([`Self::uploaded`]) names no resume: one sentence and one `ham continue <run> '...' --attach
    /// '<file>'` line, kept whole whatever the width.
    pub fn lines(&self, run_id: &str, width: usize) -> Vec<String> {
        let w = width.max(1);
        let wrap = |text: &str| sanitize_block(text, 8, w);
        let mut out = wrap(&self.headline);
        out.extend(wrap(&self.explain()));
        if let Some(c) = &self.compared {
            out.extend(wrap(c));
        }
        // Issue 686: a run that changed files before the stretch the stop is about says so, whatever the rule.
        if let Some(n) = self.files_changed.filter(|n| *n >= 1) {
            out.extend(wrap(&files_at_stop(n)));
        }
        if let Some(c) = self.counter() {
            out.extend(wrap(&c));
        }
        if let Some(b) = &self.blocked_line {
            out.extend(wrap(&format!("Last words: {b}")));
        }
        let say = |t: &str| crate::engines::say_for(Some(self.engine), t);
        out.extend(wrap(&say(
            "{engine} decides when its work is done; the harness ended this run by one of its stopping rules.",
        )));
        if self.files_changed == Some(0) {
            out.extend(wrap(&say(
                "{engine} changed no file, so this run delivered no code.",
            )));
            out.extend(wrap("To try again from the same start:"));
        } else {
            out.extend(wrap("To go on from the code this run delivered:"));
        }
        if self.resumable() && self.uploaded {
            // Issue 1470: a resume cannot bring the uploaded files to a new run, so the card names the one command that can.
            out.extend(wrap(
                "This run was started with files that ham uploaded, which a resume cannot bring to a new run; ham continue with the same --attach options continues it and uploads the files again:",
            ));
            // The command is one line whatever the width, so a copied line is the whole command.
            let command = format!(
                "ham continue {run_id} '{}' --attach '<file>'",
                say("<what {engine} should do next>")
            );
            out.extend(sanitize_block(&command, 1, w.max(command.chars().count())));
            return out;
        }
        if self.resumable() {
            out.extend(wrap(&format!("ham resume {run_id}")));
            out.extend(wrap(
                "A run started with files that ham uploaded is the exception: ham continue with the same --attach continues it and uploads the files again:",
            ));
        }
        out.extend(wrap(&format!(
            "ham continue {run_id} '{}'",
            say("<what {engine} should do next>")
        )));
        out
    }
}
