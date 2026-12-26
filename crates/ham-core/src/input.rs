//! The "Cline needs you" card: what the client says about a run that waits for the user.
//!
//! The question is the `needs-input` event of the direct agent; its answer and its end are the `input-received`, `input-ignored`,
//! `input-closed` and `new-session` events. `harness_protocol::direct::fold_input` folds them (one fold for the client and
//! control-api); [`build`] sanitizes the result into the [`InputView`] a [`crate::state::RunView`] carries. Every string that came from
//! the agent's side passes `sanitize_line` (Cline's last words pass `sanitize_block`). The plain words for each reason code are
//! [`reason_words`]. Nothing here judges the work: the card says what happened to the run.

use crate::models;
use crate::sanitize::{sanitize_block, sanitize_line};
use crate::tables::group_digits;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::{
    DIRECT_AGENT_ID, InstructAction, MAX_INPUT_TEXT_BYTES, NeedsInputEvidence, NeedsInputModel,
    NeedsInputPayload, PROGRESS_NEEDS_INPUT, fold_input,
};
use harness_protocol::direct_input::{
    AnswerState, CLOSED_SESSION_ENDED, CLOSED_SESSION_LOST, ClosedRequest, FoldAnswer, THEN_END,
    THEN_RESTART,
};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::goal::GoalStatus;
use std::collections::HashMap;

/// Lines and columns of Cline's last words on the card. 64 columns plus the label "Last words: " fill the 76 columns of the card.
pub const LAST_WORDS_LINES: usize = 12;
pub const LAST_WORDS_COLS: usize = 64;
/// The width of a card line: `ham watch` indents it by two and stays within 78 columns, the TUI panel inside its border.
pub const CARD_COLS: usize = 76;

/// The title and the explanation of one reason code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReasonWords {
    /// What happened, in one phrase with no full stop.
    pub title: &'static str,
    /// What it means and what the user can do, as one or two sentences.
    pub explain: &'static str,
}

impl ReasonWords {
    /// The title for a run on the engine `engine` names (an id of `crate::engines`; `None` and an id this build lacks name the default engine).
    pub fn title_for(&self, engine: Option<&str>) -> String {
        crate::engines::say_for(engine, self.title)
    }

    /// The explanation for a run on the engine `engine` names.
    pub fn explain_for(&self, engine: Option<&str>) -> String {
        crate::engines::say_for(engine, self.explain)
    }
}

/// The words of a reason code (the snake_case wire word); `None` for a code this client does not know, and the caller then shows the
/// event's own `title`. The words are templates: `{engine}` stands for the name of the run's engine ([`ReasonWords::title_for`]).
pub fn reason_words(reason: &str) -> Option<ReasonWords> {
    REASONS
        .iter()
        .find(|(code, _)| *code == reason)
        .map(|(_, w)| *w)
}

const fn words(title: &'static str, explain: &'static str) -> ReasonWords {
    ReasonWords { title, explain }
}

const REASONS: [(&str, ReasonWords); 14] = [
    (
        "engine_stop",
        words(
            "{engine} stopped its own prompt",
            "{engine} ended the prompt itself, twice. Its guard stops after 5 identical tool calls; its mistake limit stops after 6 failed turns. The provider is fine. After this stop, the same chat stops again after one identical call. A fresh session starts both counts from zero.",
        ),
    ),
    (
        "no_changes",
        words(
            "{engine} ended without changing files",
            "{engine} ended normally with a message, but no file differs from the start. Read its message: it may answer a question or give up on an impossible task.",
        ),
    ),
    (
        "no_message",
        words(
            "{engine} sent an empty message",
            "{engine} ended its turn with an empty message. You can send another prompt.",
        ),
    ),
    (
        "output_limit",
        words(
            "The model reached its output limit",
            "The model reached its maximum output length for one answer. You can send another prompt.",
        ),
    ),
    (
        "request_limit",
        words(
            "{engine} reached its request limit",
            "{engine} reached its model-request limit for one prompt. You can start a fresh session.",
        ),
    ),
    (
        "refused",
        words(
            "The answer was refused or blocked",
            "The model refused, or the provider's filter blocked the answer. You can change your prompt.",
        ),
    ),
    (
        "replay_rejected",
        words(
            "The provider rejected the saved conversation",
            "The harness already tried a fresh session once. More prompts in the same session fail the same way; choose a fresh session.",
        ),
    ),
    (
        "context_full",
        words(
            "The conversation exceeds the context window",
            "The conversation no longer fits the model's context window. The harness already tried a fresh session once; you can request another.",
        ),
    ),
    (
        "provider_error",
        words(
            "The model provider failed",
            "Retries and route switches could not fix the provider failure. You can finish with the existing work.",
        ),
    ),
    (
        "cap_hit",
        words(
            "Automatic recovery reached its prompt cap",
            "The harness stopped after 12 prompts in a row without a new tool call or changed file. You can supply another prompt.",
        ),
    ),
    (
        "engine_died",
        words(
            "The {engine} process stopped",
            "The automatic fresh session did not help. Continuing is impossible; a fresh session starts a new process on the same files.",
        ),
    ),
    (
        "silence",
        words(
            "{engine} stopped sending output",
            "{engine} sent no output for 15 minutes, again after one resume. The process may be stuck; a fresh session starts a new process on the same files.",
        ),
    ),
    (
        "other_stop",
        words(
            "{engine} gave an unknown stop reason",
            "The harness does not know {engine}'s stop reason. You can finish with the existing work.",
        ),
    ),
    (
        "provider_outage",
        words(
            "Every model route is down",
            "All routes have been down for 30 minutes. No answer is needed; probing continues until the time limit. `ham cancel` stops the run and delivers what exists.",
        ),
    ),
];

/// What the client says about an open question once the run said that its session was asked to end. A session that has
/// ended takes no answer; when the service calls it lost the question is closed, and the session it starts asks its own.
///
/// The sentence promises what the service does, by the rule of the notice of a silent session
/// (`crate::lost_session::Silence::sentence`): a new session starts "when the run has time left" (the client cannot see the run's
/// time), however many sessions were lost in a row. Issue 1402: no count of lost sessions ends a run, so the first argument, the count
/// of the run's events (`RunView::lost_in_a_row`), changes nothing in the sentence; callers still pass it. `cancelled` is whether
/// the user's cancel is recorded for the run (`RunView::cancel`): the service starts no further session then, so nobody asks again.
pub fn asked_by_ending_session(_lost_in_a_row: u32, cancelled: bool) -> String {
    of_ending_session("The open question", cancelled)
}

/// [`asked_by_ending_session`] for the last question of `input`: also for one that has an answer and is not closed (issue 1375), because an
/// answer the session has not used is lost with it. `None` when no question is open or answered.
pub fn question_of_ending_session(input: &InputView, cancelled: bool) -> Option<String> {
    if input.waiting().is_some() {
        Some(asked_by_ending_session(0, cancelled))
    } else {
        input.answered()?;
        Some(of_ending_session("The question you answered", cancelled))
    }
}

fn of_ending_session(question: &str, cancelled: bool) -> String {
    let head =
        format!("{question} was asked by that session: once it has ended, no answer reaches it.");
    if cancelled {
        format!("{head} You stopped the run, so no new session starts and nobody asks again.")
    } else {
        format!(
            "{head} When the run has time left, a new session starts and asks again when it needs your answer."
        )
    }
}

/// What the run waits for, or the notice it raised: a [`NeedsInputPayload`] with every string sanitized.
#[derive(Clone, Debug, PartialEq)]
pub struct InputRequest {
    /// The display name of the run's engine, for the words the commands and the card put around it.
    pub engine: String,
    /// The id of the question: the answer names it, and it is the event id of the `needs-input` event.
    pub request_id: String,
    /// The question's number in this run (1 for the first), counted across the run's sessions.
    pub n: u32,
    /// The reason code (`engine_stop`, ...); an unknown code is shown with the event's own title.
    pub reason: String,
    /// The headline: the event's title, else the title of the reason's words.
    pub title: String,
    /// The explanation: [`reason_words`]`.explain` for a known code, else the title.
    pub words: String,
    /// The wire word of how Cline's prompt ended, when the event names it.
    pub stop_outcome: Option<String>,
    pub evidence: NeedsInputEvidence,
    /// Cline's last words: at most [`LAST_WORDS_LINES`] lines of at most [`LAST_WORDS_COLS`] columns joined with `\n`.
    pub last_message: Option<String>,
    /// The first changed files.
    pub files: Vec<String>,
    pub files_total: u32,
    /// False only for the provider-outage notice: no keys, no window.
    pub blocking: bool,
    pub options: Vec<InstructAction>,
    /// The routes `try-model` may name.
    pub models: Vec<NeedsInputModel>,
    pub question: Option<String>,
    pub recommended: Option<InstructAction>,
    pub can_continue: bool,
    pub wait_s: u32,
    pub expires_at: Option<String>,
    /// Seconds left to answer when the view was built with a clock; [`InputRequest::secs_left_at`] for a later moment.
    pub secs_left: Option<i64>,
}

/// How an earlier question ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputOutcome {
    pub request_id: String,
    pub n: u32,
    pub reason: String,
    /// `answered:<action>`, `expired`, `cancelled`, `deadline`, `finish`, `superseded`, `recovered`, `ended`, `session-lost` or `session-ended`.
    pub how: String,
    pub ts: String,
    /// Issue 1375, for `session-lost` and `session-ended` while the run goes on: `restart` when a new session can ask again, `end` when none does.
    /// `None` once the run is over, and for a question that a later session followed while the run delivers.
    pub then: Option<String>,
    /// What every reader says of the question (issue 1375): [`closed_phrase`] for a closed one, [`phrase_of`] for one that is not.
    pub phrase: String,
    /// Issue 1375: the answer the question had and where it is ([`fold_input`] decides it); `None` for a question without one and for a log
    /// of a service and a worker that say nothing about it.
    pub answer: Option<FoldAnswer>,
    /// Issue 1375: the question closed without its answer being used, by a log that says so; `phrase` tells it.
    pub unused_answer: bool,
    /// Issue 1375: false for the question that has an answer and is not closed yet, the last entry then.
    pub closed: bool,
    /// The routes the answered question that is not closed offered, so the same model switch sent again names the same route; empty for a
    /// closed one.
    pub models: Vec<NeedsInputModel>,
}

/// The question the run waits on and the last few that ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputView {
    pub open: Option<InputRequest>,
    /// Oldest first, at most the last 8 closed ones, and after them the answered one that is not closed (issue 1375).
    pub history: Vec<InputOutcome>,
}

impl InputView {
    /// The open question that waits for an answer (not the outage notice).
    pub fn waiting(&self) -> Option<&InputRequest> {
        self.open.as_ref().filter(|r| r.blocking)
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_none() && self.history.is_empty()
    }

    /// Issue 1375: the question that has an answer and is not closed yet.
    pub fn answered(&self) -> Option<&InputOutcome> {
        self.history.last().filter(|h| !h.closed)
    }

    /// Issue 1375: what the run's line and screen say of the last answer while it matters: where it is until the question closes, and how the
    /// question closed when it did so without using the answer.
    pub fn answer_note(&self) -> Option<&str> {
        if self.open.is_some() {
            return None;
        }
        let last = self.history.last()?;
        (!last.closed || last.unused_answer).then_some(last.phrase.as_str())
    }
}

/// A fresh Cline session started on the same files: the dashboard says "restarted from the work tree".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartNote {
    /// The session's number (2 for the first fresh session).
    pub session: u32,
    /// `harness`, `user` or `analyzer`.
    pub trigger: String,
    pub reason: Option<String>,
}

impl RestartNote {
    /// `Session 2 \u{b7} restarted from the work tree`, the line of the dashboard's status block.
    pub fn line(&self) -> String {
        format!(
            "Session {} \u{b7} restarted from the work tree",
            self.session
        )
    }

    /// `restarted from the work tree: session 2`, the line of `ham watch`.
    pub fn watch_line(&self) -> String {
        format!("restarted from the work tree: session {}", self.session)
    }
}

/// What [`build`] reads out of a run's events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Built {
    pub input: InputView,
    /// 1, plus one for every fresh session.
    pub sessions: u32,
    pub restarted: Option<RestartNote>,
}

/// Folds the accepted events (in event-id order) into the input state. `now` is Unix seconds on the client's clock, for `secs_left`;
/// `None` leaves it unset.
pub fn build<'a>(events: impl IntoIterator<Item = &'a Envelope>, now: Option<i64>) -> Built {
    build_for(events, now, None)
}

/// The number of each question within the run, by request id. A worker numbers its own questions from 1, so the first
/// question of a later session carried the number of the run's first. The numbers of a session go on after the highest number of the
/// sessions before it. A session is a worker that names itself at its start (`session` of `turn.started`): a run of one session, and a
/// run whose workers name none, keep the numbers as written. The events are put in id order and a repeated request id counts once, as
/// in `fold_input`.
fn run_numbers(events: &[&Envelope]) -> HashMap<String, u32> {
    let mut evs: Vec<&Envelope> = events
        .iter()
        .copied()
        .filter(|e| {
            e.authority == Authority::Agent
                && e.agent_id.as_deref() == Some(DIRECT_AGENT_ID)
                && matches!(
                    e.event_type,
                    EventType::TurnStarted | EventType::TurnProgress
                )
        })
        .collect();
    evs.sort_by(|a, b| a.event_id.cmp(&b.event_id));
    evs.dedup_by(|a, b| a.event_id == b.event_id);
    let number = |v: &serde_json::Value, key: &str| {
        v.get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let mut out = HashMap::new();
    // The session in progress, the numbers given to the sessions before it, and the highest number of this one.
    let (mut session, mut base, mut highest) = (1u32, 0u32, 0u32);
    for e in evs {
        let Payload::Inline { value } = &e.payload else {
            continue;
        };
        if e.event_type == EventType::TurnStarted {
            if let Some(n) = number(value, "session").filter(|n| *n > session) {
                session = n;
                base = base.saturating_add(highest);
                highest = 0;
            }
            continue;
        }
        if value.get("kind").and_then(serde_json::Value::as_str) != Some(PROGRESS_NEEDS_INPUT) {
            continue;
        }
        let id = value
            .get("requestId")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty());
        let (Some(id), Some(own)) = (id, number(value, "n")) else {
            continue;
        };
        if out.contains_key(id) {
            continue;
        }
        highest = highest.max(own);
        out.insert(id.to_string(), base.saturating_add(own));
    }
    out
}

/// [`build`] for a run on the engine `engine` names (an id of `crate::engines`). The questions are numbered across the run's sessions
/// ([`run_numbers`]).
pub fn build_for<'a>(
    events: impl IntoIterator<Item = &'a Envelope>,
    now: Option<i64>,
    engine: Option<&str>,
) -> Built {
    let events: Vec<&Envelope> = events.into_iter().collect();
    let numbers = run_numbers(&events);
    let number = |id: &str, own: u32| numbers.get(id).copied().unwrap_or(own);
    let fold = fold_input(events.iter().copied());
    let open = fold.open.as_ref().map(|o| {
        let mut r = InputRequest::of_for(&o.payload, now, engine);
        r.n = number(&o.request_id, r.n);
        r
    });
    let clean = |a: &FoldAnswer| FoldAnswer {
        action: sanitize_line(&a.action),
        at: sanitize_line(&a.at),
        state: a.state,
        ignored: a.ignored.as_deref().map(sanitize_line),
    };
    let mut history: Vec<InputOutcome> = fold
        .closed
        .iter()
        .map(|c| {
            let how = sanitize_line(&c.how);
            let answer = c.answer.as_ref().map(clean);
            let phrase = closed_phrase(&ClosedRequest {
                how: how.clone(),
                answer: answer.clone(),
                ..c.clone()
            });
            InputOutcome {
                request_id: sanitize_line(&c.request_id),
                n: number(&c.request_id, c.n),
                reason: sanitize_line(&c.reason),
                how,
                ts: sanitize_line(&c.ts),
                then: c.then.clone(),
                phrase,
                unused_answer: !c.used_its_answer()
                    && answer.as_ref().is_some_and(|a| {
                        a.state != AnswerState::Answered || c.how == CLOSED_SESSION_LOST
                    }),
                answer,
                closed: true,
                models: Vec::new(),
            }
        })
        .collect();
    // Issue 1375: an answer is in the history from the moment the service accepted it.
    history.extend(fold.answered.as_ref().map(|q| {
        let a = clean(&q.answer);
        InputOutcome {
            request_id: sanitize_line(&q.request_id),
            n: number(&q.request_id, q.payload.n),
            reason: sanitize_line(&q.payload.reason),
            how: format!("answered:{}", a.action),
            ts: a.at.clone(),
            then: None,
            phrase: phrase_of(&a),
            answer: Some(a),
            unused_answer: false,
            closed: false,
            models: q.payload.models.clone(),
        }
    }));
    let restarted = fold.last_session.as_ref().map(|s| RestartNote {
        session: s.session,
        trigger: sanitize_line(&s.trigger),
        reason: Some(sanitize_line(&s.reason)),
    });
    Built {
        input: InputView { open, history },
        sessions: fold.sessions.max(1),
        restarted,
    }
}

impl InputRequest {
    /// The sanitized request of an event payload.
    pub fn of(p: &NeedsInputPayload, now: Option<i64>) -> Self {
        Self::of_for(p, now, None)
    }

    /// [`InputRequest::of`] for a run on the engine `engine` names.
    pub fn of_for(p: &NeedsInputPayload, now: Option<i64>, engine: Option<&str>) -> Self {
        let reason = sanitize_line(&p.reason);
        let known = reason_words(&reason);
        let event_title = sanitize_line(&p.title);
        let title = if event_title.trim().is_empty() {
            known.map_or_else(String::new, |w| w.title_for(engine))
        } else {
            event_title
        };
        let words = known.map_or_else(|| title.clone(), |w| w.explain_for(engine));
        let mut evidence = p.evidence.clone();
        evidence.last_error = evidence.last_error.as_deref().map(sanitize_line);
        let lines = p
            .last_message
            .as_deref()
            .map(|m| sanitize_block(m, LAST_WORDS_LINES, LAST_WORDS_COLS))
            .filter(|l| !l.is_empty());
        let mut r = Self {
            engine: crate::engines::say_for(engine, "{engine}"),
            request_id: sanitize_line(&p.request_id),
            n: p.n,
            reason,
            title,
            words,
            stop_outcome: p.stop_outcome.as_deref().map(sanitize_line),
            evidence,
            last_message: lines.map(|l| l.join("\n")),
            files: p.files.iter().map(|f| sanitize_line(f)).collect(),
            files_total: p.files_total,
            blocking: p.blocking,
            options: p.options.clone(),
            models: p
                .models
                .iter()
                .map(|m| NeedsInputModel {
                    id: sanitize_line(&m.id),
                    name: sanitize_line(&m.name),
                    context_tokens: m.context_tokens,
                })
                .collect(),
            question: p.question.as_deref().map(sanitize_line),
            recommended: p.recommended,
            can_continue: p.can_continue,
            wait_s: p.wait_s,
            expires_at: p.expires_at.as_deref().map(sanitize_line),
            secs_left: None,
        };
        r.secs_left = now.and_then(|n| r.secs_left_at(n));
        r
    }

    /// Seconds from `now` (Unix seconds) to the end of the answer window, at least 0; `None` for a notice or an unreadable time.
    pub fn secs_left_at(&self, now: i64) -> Option<i64> {
        let end = parse_utc_unix(self.expires_at.as_deref()?)?;
        Some((end - now).max(0))
    }

    /// `about 27 min left to answer`, from [`InputRequest::secs_left`].
    pub fn left_text(&self) -> Option<String> {
        self.secs_left.map(left_text)
    }

    /// The headline with a full stop: `Cline stopped its own prompt.`
    pub fn headline(&self) -> String {
        format!("{}.", self.title.trim_end_matches('.'))
    }

    /// `41 tool calls, 3 files changed`.
    pub fn numbers(&self) -> String {
        let e = &self.evidence;
        let (calls, files) = (e.tool_calls, u64::from(e.files_changed));
        format!(
            "{calls} tool call{}, {files} file{} changed",
            if calls == 1 { "" } else { "s" },
            if files == 1 { "" } else { "s" },
        )
    }

    /// Cline's last words as lines (at most [`LAST_WORDS_LINES`]).
    pub fn last_words(&self) -> Vec<String> {
        self.last_message
            .as_deref()
            .map(|m| m.split('\n').map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// `Files: PROGRESS.md src/app.py (+3 more)`, `None` when no file changed.
    pub fn files_line(&self) -> Option<String> {
        if self.files.is_empty() {
            return None;
        }
        let more = (self.files_total as usize).saturating_sub(self.files.len());
        let mut line = format!("Files: {}", self.files.join(" "));
        if more > 0 {
            line.push_str(&format!(" (+{more} more)"));
        }
        Some(line)
    }

    /// The card without its keys: the headline, the explanation, the numbers, the last error, Cline's last words and the files.
    pub fn card_lines(&self) -> Vec<String> {
        let wrap = |text: &str| sanitize_block(text, LAST_WORDS_LINES, CARD_COLS);
        let mut out = vec![self.headline()];
        out.extend(wrap(&self.words));
        out.extend(wrap(&format!("{}.", self.numbers())));
        if let Some(q) = &self.question {
            out.extend(wrap(q));
        }
        if let Some(e) = self
            .evidence
            .last_error
            .as_deref()
            .filter(|e| !e.is_empty())
        {
            out.extend(wrap(&format!("Error: {e}")));
        }
        let words = self.last_words();
        if let Some((first, rest)) = words.split_first() {
            out.push(format!("Last words: {first}"));
            out.extend(rest.iter().map(|l| format!("            {l}")));
        }
        if let Some(files) = self.files_line() {
            out.extend(wrap(&files));
        }
        out
    }

    /// Whether `action` is one the question offers now: it is in `options`, and a message or a model switch also needs a live session.
    pub fn offers(&self, action: InstructAction) -> bool {
        self.options.contains(&action)
            && (self.can_continue
                || !matches!(
                    action,
                    InstructAction::ContinueWithPrompt | InstructAction::TryModel
                ))
    }

    /// The commands that answer this question, one per offered action.
    pub fn commands(&self, run_id: &str) -> Vec<String> {
        let mut out = Vec::new();
        if self.offers(InstructAction::ContinueWithPrompt) {
            out.push(format!(
                "ham say {run_id} '<message>'            send a message to the same {} session",
                self.engine
            ));
        }
        if self.offers(InstructAction::NewSessionWithPrompt) {
            out.push(format!(
                "ham new-session {run_id} ['<message>']  start a fresh {} session on the same files",
                self.engine
            ));
        }
        if self.offers(InstructAction::TryModel) && !self.models.is_empty() {
            let mut names: Vec<String> = Vec::new();
            for n in offered_handles(&self.models) {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            out.push(format!(
                "ham try-model {run_id} <model> ['<message>']  switch model ({})",
                names.join(", ")
            ));
        }
        if self.offers(InstructAction::Finish) {
            out.push(format!(
                "ham finish {run_id}                    finish with what exists"
            ));
        }
        out
    }
}

/// The short name for a route id: the alias of the listed model it belongs to, else the id itself.
pub fn model_handle(id: &str) -> String {
    let list = models::builtin();
    list.find(id)
        .or_else(|| list.find_route(id))
        .and_then(|m| m.alias.clone())
        .unwrap_or_else(|| id.to_string())
}

/// The name of each route a question offers, one per route and in its order: a route whose alias ([`model_handle`]) no
/// other offered route shares is named by the alias, and routes of one model (two inference profiles) are named by their ids, which
/// [`resolve_offered`] takes as typed, so no two routes read the same.
pub fn offered_handles(offered: &[NeedsInputModel]) -> Vec<String> {
    let handles: Vec<String> = offered.iter().map(|m| model_handle(&m.id)).collect();
    offered
        .iter()
        .zip(&handles)
        .map(|(m, h)| {
            let shared = offered
                .iter()
                .zip(&handles)
                .any(|(o, oh)| oh == h && o.id != m.id);
            if shared { m.id.clone() } else { h.clone() }
        })
        .collect()
}

/// `about 27 min left to answer`.
pub fn left_text(secs: i64) -> String {
    match secs {
        s if s <= 0 => "no time left to answer".to_string(),
        s if s < 60 => "less than a minute left to answer".to_string(),
        s => format!("about {} min left to answer", (s + 30) / 60),
    }
}

/// Whether a question that ended this way (the `how` of an [`InputOutcome`]) ends the run (issue 1123): a finish, the run's time limit,
/// the user's cancel and the end of the run. No turn follows such a close, so a message sent after it is never taken. A question that
/// expired, was replaced or closed when a model route answered again does not end the run: the run goes on or asks again.
pub fn close_ends_the_run(how: &str) -> bool {
    matches!(
        how,
        "finish" | "answered:finish" | "deadline" | "cancelled" | "ended"
    )
}

/// How a question ended, in words that read after "Its last question was": the `how` of an [`InputOutcome`].
pub fn outcome_phrase(how: &str) -> String {
    match how {
        "answered:continue_with_prompt" => "answered with a message",
        "answered:new_session_with_prompt" => "answered with a fresh session",
        "answered:try_model" => "answered with another model",
        "finish" | "answered:finish" => "answered with finish",
        "expired" => "closed when nobody answered in time",
        "cancelled" => "closed by your cancel",
        "deadline" => "closed at the run's time limit",
        "superseded" => "replaced by a newer question",
        "recovered" => "closed when a model route answered again",
        "ended" => "closed when the run ended",
        CLOSED_SESSION_ENDED => "closed when its session ended",
        "session-lost" => {
            "closed when its session was lost; a new session asks again when it needs your answer"
        }
        other => return format!("closed ({other})"),
    }
    .to_string()
}

/// Issue 1375: what every surface says of an accepted answer no session has taken yet, and of one no session took by the end of the run.
pub const WAITING_FOR_SESSION: &str = "waiting for the session to take it";
pub const REACHED_NO_SESSION: &str = "your answer reached no session";

/// Issue 1375: where an answer is, in words that read after "Its last question was": how it was answered and what [`AnswerState`] says. An
/// answer whose worker does not report the taking has the words it always had.
pub fn answer_phrase(action: &str, state: AnswerState, ignored: Option<&str>) -> String {
    let answered = outcome_phrase(&format!("answered:{action}"));
    let place = match state {
        AnswerState::Waiting => format!(", {WAITING_FOR_SESSION}"),
        AnswerState::Taken => "; the session took it".to_string(),
        AnswerState::Answered => String::new(),
        AnswerState::NotTaken => format!("; {REACHED_NO_SESSION}"),
    };
    match ignored {
        Some(why) if state == AnswerState::Taken => format!(
            "{answered}{place} and did not use it: {}",
            ignored_phrase(why)
        ),
        Some(why) => format!(
            "{answered}; the session did not use it: {}",
            ignored_phrase(why)
        ),
        None => format!("{answered}{place}"),
    }
}

/// Issue 1375: the words of a closed question, from how it closed, what follows a lost session and the answer it had: the one function every
/// reader's words come from ([`InputOutcome::phrase`]), so no reader says that an answer waits, or was taken, when nothing can use it.
pub fn closed_phrase(c: &ClosedRequest) -> String {
    if c.how == CLOSED_SESSION_LOST {
        let (mut words, again) = match &c.answer {
            Some(a) => (
                format!(
                    "{}; its session was lost before it used your answer",
                    outcome_phrase(&format!("answered:{}", a.action))
                ),
                "; a new session asks again when it needs one",
            ),
            None => (
                "closed when its session was lost".to_string(),
                "; a new session asks again when it needs your answer",
            ),
        };
        let not_taken = |a: &FoldAnswer| a.state == AnswerState::NotTaken;
        match c.then.as_deref() {
            Some(THEN_RESTART) => words.push_str(again),
            Some(THEN_END) => words.push_str("; the run ends"),
            // The run is over, or it delivers what a later session left.
            _ if c.answer.as_ref().is_some_and(not_taken) => {
                words.push_str(&format!("; {REACHED_NO_SESSION}"));
            }
            _ => {}
        }
        return words;
    }
    if c.how == CLOSED_SESSION_ENDED {
        return ended_phrase(c);
    }
    let phrase = outcome_phrase(&c.how);
    let Some(a) = c.answer.as_ref().filter(|_| !c.used_its_answer()) else {
        return phrase;
    };
    match (a.state, a.ignored.as_deref()) {
        (AnswerState::Answered, _) => phrase,
        (_, Some(why)) => format!(
            "{phrase}; your answer was not used: {}",
            ignored_phrase(why)
        ),
        (AnswerState::NotTaken, None) if c.how == "ended" => {
            format!("{phrase}; {REACHED_NO_SESSION}")
        }
        // The end of the run closed the question: that the session took the answer is all the log says.
        (AnswerState::Taken, None) if c.how == "ended" => {
            format!("{phrase}; the session took your answer")
        }
        _ => format!("{phrase}; your answer was not used"),
    }
}

/// Issue 1375: the words of a question whose session ended and wrote no close of it: what became of the answer, then what follows.
fn ended_phrase(c: &ClosedRequest) -> String {
    let mut words = outcome_phrase(&c.how);
    let ignored = c.answer.as_ref().and_then(|a| a.ignored.as_deref());
    match (c.answer.as_ref().map(|a| a.state), ignored) {
        // The run is over, or it delivers what a later session left. Issue 1519: also when a session that did not ask got the answer.
        (Some(AnswerState::NotTaken), _) if c.then.is_none() => {
            words.push_str(&format!("; {REACHED_NO_SESSION}"));
        }
        (Some(_), Some(why)) => words.push_str(&format!(
            "; your answer was not used: {}",
            ignored_phrase(why)
        )),
        (Some(AnswerState::Taken), None) => words.push_str("; the session took your answer"),
        (Some(AnswerState::NotTaken | AnswerState::Waiting), None) => {
            words.push_str("; your answer was not used");
        }
        // A worker of an earlier release: its silence says nothing.
        (Some(AnswerState::Answered) | None, _) => {}
    }
    match c.then.as_deref() {
        Some(THEN_RESTART) if c.answer.is_some() => {
            words.push_str("; a new session asks again when it needs one");
        }
        Some(THEN_RESTART) => {
            words.push_str("; a new session asks again when it needs your answer");
        }
        Some(THEN_END) => words.push_str("; the run ends"),
        _ => {}
    }
    words
}

/// [`answer_phrase`] of an answer of a [`FoldAnswer`].
pub fn phrase_of(a: &FoldAnswer) -> String {
    answer_phrase(&a.action, a.state, a.ignored.as_deref())
}

/// [`answer_phrase`] of the run list's `answeredInput`; a state this client does not know leaves the words of the answer alone.
pub fn brief_phrase(b: &harness_protocol::api::v1::AnsweredInputBrief) -> String {
    let state = AnswerState::from_wire(&b.state).unwrap_or(AnswerState::Answered);
    answer_phrase(&sanitize_line(&b.action), state, None)
}

/// Issue 1375: the way on for a run whose status says that it is over: a run that delivered is continued, any other keeps its saved copy.
pub fn way_on_ended(run_id: &str, status: GoalStatus) -> String {
    if status.is_delivered() {
        format!("ham continue {run_id} '<text>' starts a new run from what it delivered")
    } else {
        format!(
            "ham pull {run_id} --snapshot downloads the last copy of its work, when it saved one"
        )
    }
}

/// Issue 1375: the refusal of an answer to a run whose session is gone while no new one is planned, with the way on. Such a run ends by
/// itself, so no cancel is advised: one would label it as stopped by its user and switch off the repair of a found secret.
/// `delivers_nothing`: the service said that the run saved no copy of its work.
pub fn no_session_planned(run_id: &str, cancelled: bool, delivers_nothing: bool) -> String {
    let head = "the session that asked is gone and no new one is planned, so no session can take your answer";
    let ends = if cancelled {
        "Your cancel is recorded and the run ends"
    } else {
        "The run ends by itself"
    };
    if delivers_nothing {
        format!("{head}. {ends}; it saved no copy of its work, so it delivers nothing")
    } else {
        format!(
            "{head}. {ends} and delivers its saved copy when it has one; after that, ham continue {run_id} '<text>' goes on from it"
        )
    }
}

/// Why Cline did not take an answer (`input-ignored`'s `why`), in plain words.
pub fn ignored_phrase(why: &str) -> String {
    match why {
        "window-closed" => "the answer window is closed",
        "unknown-request" => "that question is not open",
        "already-answered" => "that question was already answered",
        "session-dead" => "its session is gone",
        "bad-action" => "it cannot do that now",
        "bad-model" => "that model is not one of this run's routes",
        "limit" => "the limit of questions or fresh sessions is reached",
        other => return format!("refused ({other})"),
    }
    .to_string()
}

/// The text of an answer is some text of at most 262,144 bytes (the server's rule; there is no limit in characters), checked before anything is sent.
/// This form has no run at hand and names the default engine: the client's callers know the run and call [`check_text_for`] with its engine.
pub fn check_text(text: &str) -> Result<(), String> {
    check_text_for(None, text)
}

/// [`check_text`] for a message to the engine `engine` names.
pub fn check_text_for(engine: Option<&str>, text: &str) -> Result<(), String> {
    let say = |t: &str| crate::engines::say_for(engine, t);
    if text.trim().is_empty() {
        return Err(say("the message is empty; write some text for {engine}"));
    }
    if text.len() > MAX_INPUT_TEXT_BYTES {
        return Err(format!(
            "the message is {} bytes; {}",
            group_digits(text.len() as u64),
            say(&format!(
                "{{engine}} takes at most {} bytes (256 KiB)",
                group_digits(MAX_INPUT_TEXT_BYTES as u64)
            )),
        ));
    }
    Ok(())
}

/// The route of `offered` that the user's `typed` model names: an offered id exactly, else the listed model an alias or id names, on
/// whichever of its routes the question offers (its own first, then the alternates). The error says what to type instead.
pub fn resolve_offered<'a>(
    typed: &str,
    offered: &'a [NeedsInputModel],
) -> Result<&'a NeedsInputModel, String> {
    let t = typed.trim();
    let choices = || {
        offered_handles(offered)
            .into_iter()
            .zip(offered)
            .map(|(h, m)| format!("{h} ({})", m.name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if offered.is_empty() {
        return Err("this question offers no other model to switch to".into());
    }
    if let Some(m) = offered.iter().find(|m| m.id == t) {
        return Ok(m);
    }
    let list = models::builtin();
    let Some(row) = list.find(t).or_else(|| list.find_route(t)) else {
        return Err(format!(
            "{t:?} is not a model this run can switch to; choose one of: {}",
            choices()
        ));
    };
    std::iter::once(row.id.as_str())
        .chain(row.alternate_routes.iter().map(|a| a.id.as_str()))
        .find_map(|id| offered.iter().find(|m| m.id == id))
        .ok_or_else(|| {
            format!(
                "{} is not one this run can switch to now; choose one of: {}",
                row.name,
                choices()
            )
        })
}
