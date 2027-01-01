//! The send-message experience. A child module of
//! `app`. What Enter does with the text in the pinned box follows the state of the run, and the box's title says which:
//!
//! | The run | Enter |
//! | --- | --- |
//! | has an open question | answers it through `POST /v1/runs/{id}/input` (the existing route, unchanged) |
//! | works, on an image with message control | sends a message that is delivered after the turn (`POST /v1/runs/{id}/messages`) |
//! | works, on an image without it | keeps the text and says that the agent is not waiting; `/cancel` stops the run |
//! | is finished and delivered | prepares a follow-up in the box (the digest of `ham_core::followup`), then asks for a confirmation |
//! | ended blocked | offers to start it again with the request it was started with, keeps the text in the box, and starts the new run on the second Enter |
//!
//! `/now <text>` asks for a second Enter and then sends the message as an interrupt. A **pending row** above the box shows each message
//! with the words of its state (`ham_core::messages::status_line_for`); `w` withdraws one nobody has claimed; `x` confirms a message held
//! after a session change (or one that may have reached the agent) with a **new** message that names it and the session the user was shown.
//! A refusal the server states gives the text back; a send with no answer keeps its message id, shows "sending" and is asked again by
//! that id (the id is the idempotency key, and the answer to a repeat is the message as the server holds it) for as long as the service is
//! silent, with longer pauses; the text is not put back as a fresh message, and the row is never called "not delivered". An answer to an
//! open question typed in the box is a sent message too: a pending row while it is on its way, and the user's own block in the conversation
//! once the service has it. When two messages are held, one is **chosen** at a time (`h` moves the choice) and `x` and `w` act on that
//! one.
//!
//! Enter is bound to what the box shows: a change of the run's state, question or session less than 300 ms before the key blocks it (the
//! title flashes "changed just now"), and a changed state never retargets the text. The server owns every state; the client shows the
//! list it last read and the sends it has on their way.

use super::*;
use crate::message_routes::mint_message_id;
use ham_core::chat::{Block, ChatModel, Origin, Role};
use ham_core::engines;
use ham_core::followup::{self, ChangedFiles};
use ham_core::head::{Changes, DeliveredHead};
use ham_core::messages::{
    self, MessagesPage, explain_refusal_for, is_confirmable, is_withdrawable, status_line_for,
};
use ham_core::retry;
use ham_core::stored::UserItem;
use harness_protocol::api::v1::{InputAccepted, InputAnswer};
use harness_protocol::direct::DIRECT_AGENT_ID;
use harness_protocol::messages::{MessageMode, MessageState, MessageView, SendMessageRequest};
use harness_protocol::start_inputs::StartInputs;

use crate::tui::chat::{PendingRow, PendingStatus};
use crate::tui::ext::{Done, Job, SendFailure};

/// Asks of an uncertain send made at the first pace; after them the pause doubles.
const FAST_TRIES: u8 = 5;
/// Seconds before an uncertain send is asked again, at the first pace.
const RETRY_AFTER: Duration = Duration::from_secs(4);
/// The longest pause between two asks of an uncertain send.
const RETRY_MAX: Duration = Duration::from_secs(60);
/// How long the title flashes after Enter was blocked by a change of context.
const FLASH: Duration = Duration::from_secs(2);
/// Seconds between reads of the message list while a message is on its way.
const LIST_EVERY: Duration = Duration::from_secs(2);
/// Issue 1507: how much longer a list that says the run takes no messages waits before it is read again.
const CLOSED_LIST_EVERY: Duration = Duration::from_secs(30);
/// How long a settled message stays on the pending rows.
const SHOW_SETTLED: Duration = Duration::from_secs(20);
/// Pending rows the box shows.
const MAX_ROWS: usize = 3;
/// Messages a run holds open at once.
const MAX_OPEN: usize = harness_protocol::messages::MAX_OUTSTANDING_MESSAGES as usize;
/// A confirming key within this long of the preview is ignored.
const CONFIRM_DELAY_MS: u64 = 300;
/// A change of the context this long before Enter blocks it.
const CONTEXT_GUARD_MS: u64 = 300;

/// What the card and the typing screen say of an answer whose reply was lost (issue 1519), and the row, which leaves room for the text.
pub(crate) const ON_ITS_WAY: &str = "on its way, not confirmed yet; ham sends it again";
const ON_ITS_WAY_ROW: &str = "on its way, not confirmed yet";

/// How the notices about such an answer begin.
pub(crate) const UNSURE_NOTICE: &str = "Your answer is on its way";

pub(crate) const NOT_WAITING_TEXT: &str = engines::NOT_WAITING;
/// Why a run whose list of messages is closed takes none.
const ENDING_TEXT: &str = "the run is ending and takes no more messages; its work is delivered when the run ends, and a follow-up run can start from that result then";

/// The largest count of runs that the sentences of a paused or stalled run's screen give as a number:
/// three digits fit the title of the box at 80 columns.
const RESUME_COUNT_MOST: usize = 999;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// The request is on its way.
    Sending,
    /// It got no answer; it is asked again by its id for as long as the service is silent.
    Uncertain,
}

/// The pause before an uncertain send is asked again after `tries` asks: the first pace for [`FAST_TRIES`] asks, then twice as long each
/// time, never over [`RETRY_MAX`].
fn retry_pause(tries: u8) -> Duration {
    let slow = u32::from(tries.saturating_sub(FAST_TRIES)) + 1;
    if tries < FAST_TRIES {
        RETRY_AFTER
    } else {
        RETRY_AFTER
            .saturating_mul(1u32.checked_shl(slow).unwrap_or(u32::MAX))
            .min(RETRY_MAX)
    }
}

/// Where an answer stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnswerPhase {
    /// The request is on its way, or its reply was lost ([`AnswerRow::unconfirmed`]).
    Sending,
    /// The service has it (`queued`); the run's events show when the agent takes it.
    Taken,
    /// A session took it: its text comes back only when the events say later that it was not used.
    Used,
}

/// An answer to a question (the question's request id is its key), and its own repeat (issue 1533).
#[derive(Clone, Debug)]
pub(super) struct AnswerRow {
    pub(super) answer: InputAnswer,
    /// When it was sent last, or the service replied last, by the app's clock.
    pub(super) sent: Duration,
    /// The rule of its last repeat; [`Repeat::No`] once no other follows.
    pub(super) repeat: Repeat,
    /// When the service took it (RFC 3339 UTC, from the app's clock; empty when the clock is not set), to place it among the stored records.
    at: String,
    pub(super) phase: AnswerPhase,
    /// Typed in the message box: a row shows it. An answer of the typing screen shows one only while its reply is lost.
    in_box: bool,
    /// The last read of the run showed that no session took it. The next one has to show it too: one read asks for the service's words and the
    /// worker's side by side, so the worker's word can be missing in it.
    untaken: bool,
    /// Issue 1519: the reply was lost or was no answer about it (a timeout, a 5xx, a sign-in that ran out), and the service has not said since
    /// whether it has this answer: the app sends it again. The events tell the action of an answer and not its text, so another client's answer of
    /// the same kind looks like this one until the service replies.
    unconfirmed: bool,
}

/// What a read of the run says of a typed answer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Fate {
    /// Nothing yet.
    Open,
    /// The service has it, and no session has taken it yet; when it accepted it.
    Accepted(String),
    /// A session took it, or its worker does not say so and the question is closed; when the service accepted it.
    Used(String),
    /// No session took it, or the one that did has not used it, and none will.
    Untaken,
}

impl AnswerRow {
    fn text(&self) -> &str {
        self.answer.text.as_deref().unwrap_or_default()
    }

    /// The first request with it is out.
    pub(super) fn is_out(&self) -> bool {
        self.phase == AnswerPhase::Sending && !self.unconfirmed
    }

    /// The service has not said that it has this text: a request with it is out, or its reply was lost.
    pub(super) fn has_no_reply(&self) -> bool {
        self.answer.text.is_some() && (self.is_out() || self.unconfirmed)
    }

    /// The reply to this text was lost, and the events tell of no answer of this kind.
    pub(super) fn is_unsure(&self) -> bool {
        self.answer.text.is_some() && self.unconfirmed && self.phase == AnswerPhase::Sending
    }

    /// Whether it goes out again: a text that the service has not confirmed does until the service replies (issue 1519), any other answer while the
    /// events show that its question has one that waits. That one is of its kind, unless the service said that it has this one.
    pub(super) fn repeats(&self, view: Option<&RunView>) -> Repeat {
        if self.unconfirmed && self.answer.text.is_some() {
            return Repeat::Again;
        }
        let how = format!("answered:{}", self.answer.action.as_str());
        let waits = |v: &&RunView| {
            v.input.answered().is_some_and(|h| {
                h.request_id == self.answer.request_id
                    && (self.phase != AnswerPhase::Sending || h.how == how)
            })
        };
        let view = view.filter(|_| self.repeat != Repeat::No).filter(waits);
        view.map_or(Repeat::No, |v| repeat_of(v, &self.answer.request_id))
    }

    fn fate(&self, input: &ham_core::input::InputView) -> Fate {
        let mut asked = input.history.iter().rev();
        let Some(h) = asked.find(|h| h.request_id == self.answer.request_id) else {
            return Fate::Open;
        };
        let action = self.answer.action.as_str();
        let Some(answer) = &h.answer else {
            // The service never stored it, or it is a stage that writes no word of an accepted answer.
            let used = h.how == format!("answered:{action}");
            return if used {
                Fate::Used(h.ts.clone())
            } else {
                Fate::Untaken
            };
        };
        // The question closed without it, in the words of the app too. Of a session that took it and ended with the run nobody knows whether it did.
        let unused = h.unused_answer && !["ended", CLOSED_SESSION_ENDED].contains(&h.how.as_str());
        match answer.state {
            // Another answer came first: a question takes one.
            _ if answer.action != action || unused => Fate::Untaken,
            // The session said that it does not use it.
            AnswerState::Taken if answer.ignored.is_some() => Fate::Untaken,
            AnswerState::Taken => Fate::Used(answer.at.clone()),
            AnswerState::NotTaken => Fate::Untaken,
            AnswerState::Answered if h.closed => Fate::Used(answer.at.clone()),
            AnswerState::Answered | AnswerState::Waiting => Fate::Accepted(answer.at.clone()),
        }
    }
}

/// Whether the service refused the answer for good.
pub(super) fn is_refusal(result: &Result<InputAccepted, String>) -> bool {
    matches!(result, Err(e) if refused_for_good(status_of(e)))
}

/// The service's reply to an answer to `request_id`. It is about one row: that of the repeat `repeated`, or, for the first request of an answer, the
/// one that has had no reply (while there is one, no other answer to its question goes out). Returns that row when the reply tells the person
/// something new. One that was refused for good is gone then, and so are its repeats. The service says yes to a repeat of an answer that a session
/// took, so a text that it had not confirmed comes back also when the events tell of an answer of its kind: that one was another client's.
pub(super) fn reply_to_row(
    rows: &mut Vec<AnswerRow>,
    (clock, now): (Duration, Option<i64>),
    request_id: &str,
    repeated: Option<&InputAnswer>,
    result: &Result<InputAccepted, String>,
) -> Option<AnswerRow> {
    let of_it = |a: &AnswerRow| a.answer.request_id == request_id;
    let its_row = |a: &AnswerRow| repeated.map_or(a.is_out() || a.unconfirmed, |r| a.answer == *r);
    let at = rows.iter().rposition(|a| of_it(a) && its_row(a))?;
    if is_refusal(result) {
        // A session took the confirmed text: what the events say of it counts.
        if rows[at].phase == AnswerPhase::Used && !rows[at].unconfirmed {
            return None;
        }
        let mut row = rows.remove(at);
        row.unconfirmed = false;
        return (repeated.is_none() || row.answer.text.is_some()).then_some(row);
    }
    if result.is_ok() {
        // An earlier text to the question keeps its text alone: one block of the conversation shows the answer, and one answer is repeated.
        for (n, a) in rows.iter_mut().enumerate() {
            if n != at && of_it(a) {
                a.in_box = false;
                if !a.has_no_reply() {
                    a.repeat = Repeat::No;
                }
            }
        }
    }
    let row = &mut rows[at];
    let news = repeated.is_none() || (result.is_ok() && row.is_unsure());
    if news {
        row.sent = clock;
    }
    row.unconfirmed = result.is_err() && (row.unconfirmed || row.phase == AnswerPhase::Sending);
    if result.is_ok() {
        if row.phase == AnswerPhase::Sending {
            row.phase = AnswerPhase::Taken;
        }
        if row.repeat == Repeat::Once {
            row.repeat = Repeat::No;
        }
        if let Some(now) = now.filter(|_| row.at.is_empty()) {
            let (y, mo, d, h, mi, s) = utc_civil(now);
            row.at = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z");
        }
    }
    news.then(|| row.clone())
}

/// A send of this process that the server's list does not hold yet.
#[derive(Clone, Debug)]
struct Local {
    request: SendMessageRequest,
    phase: Phase,
    tries: u8,
    retry_at: Duration,
    inflight: bool,
}

/// What Enter does now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    Answer,
    Next,
    FollowUp,
    /// The run ended blocked: nothing can answer it or take a message, and the offer is to start it again.
    Retry,
    Unavailable(String),
}

/// A preview that waits for its second Enter.
#[derive(Clone, Debug)]
enum Confirm {
    /// `/now <text>`.
    Now { text: String, shown_ms: u64 },
    /// `x` on a held message or one that may have reached the agent.
    Held {
        message: Box<MessageView>,
        epoch: String,
        shown_ms: u64,
    },
    /// The follow-up prepared in the box with its confirmation on the screen: the next Enter looks for a follow-up that is already going
    /// (unless `checked`: the person saw the offer, or the look failed and they chose to go on) and then starts it.
    FollowUp { shown_ms: u64, checked: bool },
    /// A follow-up from the same source is already going: Enter opens it, anything else keeps the text and brings the start back.
    FollowUpRunning { existing: String, shown_ms: u64 },
    /// The offer to start a blocked run again: Enter, or `r` in browse mode, 300 ms or more later starts it; the text in the box is kept.
    Retry { shown_ms: u64 },
}

/// The look for the delivered head of a finished run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum HeadLookup {
    /// The timer asks as soon as the run is finished and delivered.
    #[default]
    NotAsked,
    Asking {
        tries: u8,
    },
    Known,
    /// No answer yet. `tries` asks have been made; a refusal that will not change (`definitive`: the server's code and words) is not asked again.
    Failed {
        tries: u8,
        retry_at: Duration,
        definitive: Option<(String, String)>,
    },
}

/// Times the head route is asked when it gets no answer, and the waits between them.
const HEAD_TRIES: u8 = 4;
const HEAD_RETRY_AFTER: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

#[derive(Debug, Default)]
pub(crate) struct SendState {
    run_id: String,
    page: Option<MessagesPage>,
    local: Vec<Local>,
    /// When a settled message was first on the rows (the app's clock).
    settled_seen: HashMap<String, Duration>,
    /// The server said this run takes no messages.
    no_control: bool,
    /// What Enter did at the last look: the plan, the open question and the session.
    seen: Option<(Plan, Option<String>, Option<u32>)>,
    changed_at: Option<Instant>,
    confirm: Option<Confirm>,
    list_inflight: bool,
    next_list: Duration,
    /// The delivered head of the finished run, when known (the follow-up's "from commit"): the full commit id of the head route's answer.
    head: Option<String>,
    /// The engine's last message once the person pressed the key that adds it to the draft (it is then in the box, fenced).
    final_text: Option<String>,
    /// How the head route is doing: asked by the timer once a finished run is on screen.
    lookup: HeadLookup,
    /// The checked answer of the head route: the commit, the engine's last message and the files the delivery changed.
    delivered: Option<DeliveredHead>,
    /// The random word that fences the engine's own text in a follow-up draft (made when the draft is prepared).
    fence: String,
    /// The look for a follow-up that is already going is out.
    looking: bool,
    /// The answers, newest last; a question can have more than one ([`reply_to_row`] finds the one that a reply is about).
    pub(super) answers: Vec<AnswerRow>,
    /// The held message the person chose (`h`), when two or more are held: `x` and `w` act on it.
    choice: Option<String>,
    /// The title flashes until this time of the app's clock.
    flash_until: Option<Duration>,
    /// The settings hash of the engine file as it is now, asked when a follow-up is prepared (`Job::EngineSettings`): `None` until the answer
    /// comes, `Some(None)` for a file that sets no key.
    engine_now: Option<Option<String>>,
    /// The retry of this run is on its way: a second Enter or `r` waits for the answer.
    retrying: bool,
}

fn open_state(m: &MessageView) -> bool {
    m.state.is_open()
}

impl App {
    /// The run is open: its messages are read.
    pub(crate) fn send_open(&mut self, run_id: &str) -> Vec<Effect> {
        self.send = SendState {
            run_id: run_id.to_string(),
            list_inflight: true,
            ..SendState::default()
        };
        vec![Effect::Ext(Job::Messages {
            run_id: run_id.to_string(),
        })]
    }

    /// The delivered head the follow-up header names. The head route fills it; this setter lets a test stand in for the route.
    #[doc(hidden)]
    pub fn set_delivered_head(&mut self, head: Option<String>) {
        self.send.head = head;
    }

    // ---- what Enter does ----------------------------------------------------------------------------------------------------

    /// The plan for the focused run, from its state.
    pub(crate) fn send_plan(&self) -> Plan {
        let Some(v) = self.cached.as_ref() else {
            return Plan::Unavailable("no run is open".into());
        };
        // A blocked run has ended without a session: it takes no answer, no message and no cancel. The offer is the retry.
        if v.status == Some(harness_protocol::goal::GoalStatus::Blocked) {
            return Plan::Retry;
        }
        // A run that ended paused or stalled delivered its work and has no session: it takes no answer and no message and has nothing to
        // cancel, and `R` resumes it. The box is in typing mode when Enter is pressed, where `R` is a letter: the words name Esc
        // first, and what `R` resumes ([`App::resume_words`]): this run alone only when it is the only one.
        if matches!(
            v.status,
            Some(
                harness_protocol::goal::GoalStatus::Paused
                    | harness_protocol::goal::GoalStatus::Stalled
            )
        ) {
            return Plan::Unavailable(match self.resume_words() {
                Some((word, object)) => {
                    format!("this run ended {word}: Esc, then R resumes {object}")
                }
                None => "this run has ended and takes no messages".to_string(),
            });
        }
        if self.question().is_some() {
            return Plan::Answer;
        }
        if v.status.is_some_and(|s| s.is_terminal()) {
            return if v.zip.is_some() || v.result.is_some() {
                Plan::FollowUp
            } else {
                Plan::Unavailable(
                    "this run delivered nothing, so there is nothing to follow up from".into(),
                )
            };
        }
        if !matches!(
            v.status,
            Some(harness_protocol::goal::GoalStatus::Active) | None
        ) {
            return Plan::Unavailable(self.engine_say(NOT_WAITING_TEXT));
        }
        // Issue 1375: the refusal of `ham say --next`, also while a `finish` waits for its session.
        if let Some(why) = self.no_further_turn() {
            return Plan::Unavailable(why);
        }
        if !self.caps.offers(engines::NEXT_CONTROL) || self.send.no_control {
            return Plan::Unavailable(self.engine_say(NOT_WAITING_TEXT));
        }
        if let Some(why) = self.takes_no_messages() {
            return Plan::Unavailable(why.into());
        }
        Plan::Next
    }

    /// Issue 1375: why the run on screen takes no message any more although it goes on: its last session makes only the test report (issue
    /// 1507), or its last question ended it (`RunView::no_further_turn`).
    fn no_further_turn(&self) -> Option<String> {
        let v = self.cached.as_ref()?;
        if v.makes_test_report() {
            return Some(ham_core::session_end::TEST_REPORT_WORDS.to_string());
        }
        v.no_further_turn().map(|why| format!("the run {why}"))
    }

    /// Why a run whose list of messages is closed takes none: the start of this session could not open the run (issue 1507) and the run goes
    /// on, or the run is ending. The service's word that the run ends is enough for the second one, whatever list was read last (issue 1375).
    fn takes_no_messages(&self) -> Option<&'static str> {
        let v = self.cached.as_ref()?;
        let closed = self
            .send
            .page
            .as_ref()
            .is_some_and(|p| p.admission == harness_protocol::messages::Admission::Closed);
        if v.run_ends() {
            Some(ENDING_TEXT)
        } else if closed && v.not_opened() {
            // The list does not say since when the run is closed, so neither do the words (issue 1510).
            Some(ham_core::session_end::CLOSED_NOW_WORDS)
        } else {
            closed.then_some(ENDING_TEXT)
        }
    }

    /// How many messages are open now: those the last list showed and those still on their way.
    fn open_messages(&self) -> usize {
        self.send
            .page
            .as_ref()
            .map_or(0, |p| p.messages.iter().filter(|m| open_state(m)).count())
            + self.send.local.len()
    }

    /// The words after the box's name in its title: what Enter will do.
    pub(crate) fn send_title(&self) -> Option<String> {
        let id = self.focused_run()?;
        let short: String = id.chars().take(8).collect();
        let draft = self.chat_text().unwrap_or_default();
        let now = draft.starts_with("/now ") || draft == "/now";
        // The rows show the newest few messages: the title counts all of them once some are out of sight.
        let waiting = self.open_messages();
        let more = if waiting > MAX_ROWS {
            format!(" \u{b7} {waiting} waiting")
        } else {
            String::new()
        };
        let unsure = self
            .question()
            .is_some_and(|q| self.answer_is_unsure(&q.request_id));
        let title = match self.send_plan() {
            Plan::Answer if unsure => "Not now: your answer is on its way".to_string(),
            Plan::Answer => "Enter: Answer question".to_string(),
            Plan::Next if now => format!("Enter: Interrupt run {short} (/now){more}"),
            Plan::Next => format!("Enter: Send next to run {short}{more}"),
            Plan::FollowUp => format!("Enter: {}", followup::header(self.send.head.as_deref())),
            Plan::Retry => format!("Enter: {}", retry::header(id)),
            // A run that has ended has nothing to cancel, so its title names no `/cancel`: it names the key that resumes a paused
            // or stalled run, after Esc, because the title is shown while the box has the focus, and what that key resumes.
            Plan::Unavailable(_) => match (self.resume_words(), self.run_has_ended()) {
                (Some((word, object)), _) => {
                    format!("Not available: run {word}; Esc, then R resumes {object}")
                }
                (None, true) => "Not available: the run has ended".to_string(),
                (None, false) if self.no_further_turn().is_some() => {
                    "Not available: the run takes no further turn".to_string()
                }
                // Issue 1375: such a run ends by itself; a cancel would label it as stopped by its user.
                (None, false) if self.takes_no_messages() == Some(ENDING_TEXT) => {
                    "Not available: the run is ending".to_string()
                }
                (None, false) => self.engine_say(engines::NOT_WAITING_TITLE),
            },
        };
        // A blocked Enter makes the title say so for a moment, so the person reads it again before pressing Enter once more.
        let flashing = self
            .send
            .flash_until
            .is_some_and(|until| self.clock < until);
        Some(if flashing {
            format!("{title} (changed just now)")
        } else {
            title
        })
    }

    /// Notes a change of what Enter would do; a key within [`CONTEXT_GUARD_MS`] of it is blocked.
    pub(crate) fn send_context_changed(&mut self) {
        let key = (
            self.send_plan(),
            self.question().map(|q| q.request_id.clone()),
            self.send.page.as_ref().map(|p| p.epoch_no),
        );
        if self.send.seen.as_ref() != Some(&key) {
            self.send.changed_at = Some(Instant::now());
            self.send.seen = Some(key);
        }
    }

    /// Enter in the box for a plain line (not a command): `None` when the existing route answers it (an open question).
    pub(crate) fn send_enter(&mut self, line: &str) -> Option<Vec<Effect>> {
        let plan = self.send_plan();
        // Enter is bound to what the box showed, an answer included: a question that closed or was replaced in the last moments blocks it,
        // and the text is never answered to a question the person did not see.
        if let Some(at) = self.send.changed_at {
            let changed_ms = u64::try_from(at.saturating_duration_since(self.epoch).as_millis())
                .unwrap_or(u64::MAX);
            if self.key_ms.saturating_sub(changed_ms) < CONTEXT_GUARD_MS {
                self.send.flash_until = Some(self.clock + FLASH);
                self.notice = Some(
                    "the run changed just now: check the title of the box, then press Enter again"
                        .into(),
                );
                return Some(vec![]);
            }
        }
        Some(match plan {
            Plan::Answer => return None,
            Plan::Next => self.send_text(line, MessageMode::Next),
            Plan::FollowUp => self.follow_up_enter(line),
            Plan::Retry => self.retry_offer(),
            Plan::Unavailable(why) => {
                self.notice = Some(format!("{why}. The text stays in the box."));
                vec![]
            }
        })
    }

    /// Sends `text` as a message in `mode` now (the plan has been checked): the box is emptied, a pending row shows "sending".
    pub(crate) fn send_text(&mut self, text: &str, mode: MessageMode) -> Vec<Effect> {
        let req = messages::plain(mint_message_id(), text, mode);
        self.send_request(req, true)
    }

    /// Starts the send of `req`; `clear` empties the box (the text was the box's).
    fn send_request(&mut self, req: SendMessageRequest, clear: bool) -> Vec<Effect> {
        if let Err(e) = messages::validate_send(&req) {
            self.say(&e.to_string());
            return vec![];
        }
        if self.open_messages() >= MAX_OPEN {
            self.say(&self.engine_say(&format!(
                "{MAX_OPEN} messages are waiting for {{engine}} already; wait for one to be delivered or withdraw one (w)"
            )));
            return vec![];
        }
        let Some(run_id) = self.focused_run().map(str::to_string) else {
            return vec![];
        };
        self.send.local.push(Local {
            request: req.clone(),
            phase: Phase::Sending,
            tries: 1,
            retry_at: Duration::ZERO,
            inflight: true,
        });
        if clear {
            self.clear_chat();
        }
        self.panel = None;
        vec![Effect::Ext(Job::SendMessage {
            run_id,
            request: req,
        })]
    }

    // ---- /now ------------------------------------------------------------------------------------------------------------------

    /// `/now <text>`: a preview, and the interrupt on the second Enter.
    pub(crate) fn send_now(&mut self, text: &str) -> Vec<Effect> {
        if !self.caps.offers(engines::NOW_CONTROL) {
            self.panel = Some(Panel::not_run(
                "Nothing was sent",
                "This session does not take /now, an interrupt. Enter sends the text as a message for after the turn.",
            ));
            return vec![];
        }
        match self.send_plan() {
            Plan::Next => {}
            Plan::Answer => {
                self.panel = Some(Panel::not_run(
                    "Nothing was sent",
                    &self.engine_say(
                        "{engine} is waiting for your answer to a question; Enter sends the text as the answer.",
                    ),
                ));
                return vec![];
            }
            Plan::Retry => {
                self.panel = Some(Panel::not_run("Nothing was sent", &self.retry_hint()));
                return vec![];
            }
            Plan::FollowUp | Plan::Unavailable(_) => {
                // A run that has ended has no turn to interrupt and nothing to cancel.
                let why = if self.run_has_ended() {
                    "This run has ended: there is no turn to interrupt.".to_string()
                } else if let Some(why) = self.no_further_turn() {
                    format!("Nothing takes it: {why}.")
                } else if let Some(why) = self.takes_no_messages() {
                    format!("Nothing takes it: {why}.")
                } else {
                    self.engine_say(NOT_WAITING_TEXT)
                };
                self.panel = Some(Panel::not_run("Nothing was sent", &why));
                return vec![];
            }
        }
        let run = self.focused_run().unwrap_or_default().to_string();
        // The title is the Confirm box's, like every line that changes a run and waits for a second Enter.
        self.panel = Some(Panel::info(
            "Confirm",
            &self.engine_say(&format!(
                "Interrupt {{engine}}?\nRun {run}\nThis stops what {{engine}} is doing now and sends:\n{text}\nA cancelled turn leaves no partial text in {{engine}}'s memory, so restate what your message refers to.\nEnter sends it now \u{b7} Esc cancels"
            )),
        ).asking());
        self.send.confirm = Some(Confirm::Now {
            text: text.to_string(),
            shown_ms: self.key_ms,
        });
        self.asked();
        vec![]
    }

    /// Another question takes the panel: the preview of this file is withdrawn.
    pub(crate) fn send_withdraw(&mut self) {
        self.send.confirm = None;
    }

    /// A preview of this file waits for its second key.
    pub(crate) fn send_asks(&self) -> bool {
        self.send.confirm.is_some()
    }

    /// A key that would confirm a preview whose panel was replaced by another one, the result of a command that ran before (issue 1509): the
    /// preview is shown again and the key confirms nothing. The follow-up asks again by itself (`follow_up_enter`).
    pub(crate) fn covered_question_key(&mut self, key: &KeyEvent) -> bool {
        let waits = self.tags_confirms()
            || matches!(
                self.send.confirm,
                Some(Confirm::Now { .. } | Confirm::Held { .. } | Confirm::Retry { .. })
            );
        let retries = matches!(self.send.confirm, Some(Confirm::Retry { .. }))
            && self.mode == Mode::Browse
            && key.code == KeyCode::Char('r');
        let confirms = key.code == KeyCode::Enter && key.modifiers.is_empty() || retries;
        if !waits || !confirms || self.panel.as_ref().is_some_and(Panel::asks) {
            return false;
        }
        self.panel = self.question_panel.clone();
        self.asked();
        true
    }

    /// The preview came on the screen at `now_ms`: its delay runs from here.
    pub(crate) fn send_appeared(&mut self, now_ms: u64) {
        match &mut self.send.confirm {
            Some(
                Confirm::Now { shown_ms, .. }
                | Confirm::Held { shown_ms, .. }
                | Confirm::FollowUp { shown_ms, .. }
                | Confirm::FollowUpRunning { shown_ms, .. }
                | Confirm::Retry { shown_ms },
            ) => *shown_ms = now_ms,
            None => {}
        }
    }

    // ---- keys ------------------------------------------------------------------------------------------------------------------

    /// A key while a preview waits (typing mode): Enter after the delay confirms, Esc cancels, anything else cancels and is the box's.
    pub(crate) fn send_typing_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        if let Some(Confirm::Retry { shown_ms }) = self.send.confirm {
            return self.retry_confirm_key(key, shown_ms, false);
        }
        let Some(Confirm::Now { text, shown_ms }) = self.send.confirm.clone() else {
            return None;
        };
        match key.code {
            KeyCode::Enter => {
                if !self.calm || self.key_ms.saturating_sub(shown_ms) < CONFIRM_DELAY_MS {
                    return Some(vec![]);
                }
                self.send.confirm = None;
                self.panel = None;
                let req = messages::plain(mint_message_id(), &text, MessageMode::Now);
                Some(self.send_request(req, true))
            }
            KeyCode::Esc => {
                self.send.confirm = None;
                self.panel = None;
                Some(vec![])
            }
            _ => {
                self.send.confirm = None;
                self.panel = None;
                None
            }
        }
    }

    /// A key in browse mode while a confirmation of a held message waits (typing mode never has one): Enter after the delay sends it, Esc
    /// cancels, `x` again cancels it, any other key cancels it and is the screen's. The keys `w`, `x` and `h` themselves are rows of the
    /// key table (`keys::TABLE`) and run through `browse_action`, after the search bar and the result panel have had their turn.
    pub(crate) fn send_browse_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        if let Some(Confirm::Retry { shown_ms }) = self.send.confirm {
            return self.retry_confirm_key(key, shown_ms, true);
        }
        let Some(Confirm::Held {
            message,
            epoch,
            shown_ms,
        }) = self.send.confirm.clone()
        else {
            return None;
        };
        Some(match key.code {
            KeyCode::Enter => {
                if !self.calm || self.key_ms.saturating_sub(shown_ms) < CONFIRM_DELAY_MS {
                    return Some(vec![]);
                }
                self.send.confirm = None;
                self.panel = None;
                // The confirmation names the session the person was shown. A session that changed again, or a message that is no longer
                // waiting, sends nothing: the person reads the rows again (the service refuses it as well; this saves the round trip).
                let page = self.send.page.as_ref();
                let now_epoch = page.and_then(|p| p.epoch.clone()).unwrap_or_default();
                let still_waiting = page
                    .and_then(|p| {
                        p.messages
                            .iter()
                            .find(|m| m.message_id == message.message_id)
                    })
                    .is_some_and(is_confirmable);
                if now_epoch != epoch {
                    self.say(
                        "the session changed again while you were looking: read the messages and confirm again",
                    );
                    return Some(vec![]);
                }
                if !still_waiting {
                    self.say("that message is no longer waiting for you");
                    return Some(vec![]);
                }
                // The message was confirmable when the preview opened and is still waiting, so the request is always made.
                match messages::confirmation(mint_message_id(), &message, &epoch) {
                    Ok(req) => self.send_request(req, false),
                    Err(_) => vec![],
                }
            }
            KeyCode::Esc => {
                self.send.confirm = None;
                self.panel = None;
                vec![]
            }
            _ => {
                self.send.confirm = None;
                self.panel = None;
                // `x` again only cancels; it does not open a second preview.
                if keys::lookup(Mode::Browse, key) == Some(Action::ConfirmHeld) {
                    return Some(vec![]);
                }
                return None;
            }
        })
    }

    /// The messages the person can send again on purpose (held, or that may have reached the agent), oldest first.
    fn confirmables(&self) -> Vec<MessageView> {
        self.send.page.as_ref().map_or_else(Vec::new, |p| {
            p.messages
                .iter()
                .filter(|m| is_confirmable(m))
                .cloned()
                .collect()
        })
    }

    /// The id of the chosen row, when two or more messages are waiting for a confirmation and the person has chosen one that still is.
    fn chosen(&self) -> Option<String> {
        let list = self.confirmables();
        let id = self.send.choice.as_deref()?;
        (list.len() > 1 && list.iter().any(|m| m.message_id == id)).then(|| id.to_string())
    }

    /// `w`: withdraws the chosen message, else the newest one nobody has claimed.
    pub(crate) fn send_withdraw_action(&mut self) -> Vec<Effect> {
        if !self.calm {
            return vec![];
        }
        let chosen = self.chosen();
        let messages: &[MessageView] = self.send.page.as_ref().map_or(&[], |p| &p.messages);
        // The chosen row is the one `w` acts on; a chosen message that cannot be withdrawn is never swapped for another one.
        let chosen_row = chosen
            .as_deref()
            .and_then(|id| messages.iter().find(|m| m.message_id == id));
        let target = match chosen_row {
            Some(m) if is_withdrawable(m) => Ok(m.message_id.clone()),
            Some(_) => Err(self.engine_say(
                "the chosen message may have reached {engine}, so it cannot be withdrawn (x sends it again)",
            )),
            None => messages
                .iter()
                .rev()
                .find(|m| is_withdrawable(m))
                .map(|m| m.message_id.clone())
                .ok_or_else(|| {
                    if self.send.local.is_empty() {
                        "no message is waiting to be withdrawn".to_string()
                    } else {
                        "the message is still on its way: w can withdraw it once the service has it"
                            .to_string()
                    }
                }),
        };
        match target {
            Ok(message_id) => {
                let run_id = self.focused_run().unwrap_or_default().to_string();
                vec![Effect::Ext(Job::Withdraw { run_id, message_id })]
            }
            Err(why) => {
                self.say(&why);
                vec![]
            }
        }
    }

    /// `h`: the choice moves to the next held message (the first when none is chosen), and wraps. One message needs no choice.
    pub(crate) fn send_choose_action(&mut self) -> Vec<Effect> {
        let list = self.confirmables();
        match list.len() {
            0 => self.say("no message is held"),
            1 => self.say("one message is held: x shows it, then Enter sends it again"),
            n => {
                let at = self
                    .send
                    .choice
                    .as_deref()
                    .and_then(|id| list.iter().position(|m| m.message_id == id));
                let next = at.map_or(0, |i| (i + 1) % n);
                self.send.choice = Some(list[next].message_id.clone());
                self.say(&format!(
                    "{n} messages are held: the one marked chosen is the one x and w act on; h chooses the next"
                ));
            }
        }
        vec![]
    }

    /// `x`: previews the confirmation of the chosen held message, or of the only one. With two or more held and none chosen it chooses the
    /// first and shows no preview: a confirmation is bound to a row the person has seen marked.
    pub(crate) fn send_confirm_action(&mut self) -> Vec<Effect> {
        if !self.calm {
            return vec![];
        }
        let list = self.confirmables();
        let m = match (list.len(), self.chosen()) {
            (0, _) => {
                self.say("no message is waiting for your confirmation");
                return vec![];
            }
            (1, _) => list[0].clone(),
            (_, Some(id)) => match list.iter().find(|m| m.message_id == id) {
                Some(m) => m.clone(),
                None => return vec![],
            },
            (n, None) => {
                self.send.choice = Some(list[0].message_id.clone());
                self.say(&format!(
                    "{n} messages are held: the first is chosen. h chooses another, then x shows the chosen one"
                ));
                return vec![];
            }
        };
        // Issue 1507: a confirmation names the session that runs, and between two sessions there is none: the service would refuse it.
        if self
            .send
            .page
            .as_ref()
            .is_some_and(|p| p.epoch.is_none() && p.epoch_no > 0)
        {
            self.say("a held message can be confirmed once the run's next session has started");
            return vec![];
        }
        let (epoch, now_no) = self.send.page.as_ref().map_or((String::new(), 0), |p| {
            (p.epoch.clone().unwrap_or_default(), p.epoch_no)
        });
        let run = self.focused_run().unwrap_or_default().to_string();
        let mut lines = vec![
            format!("Run {run}"),
            format!("Written to session {}, now session {now_no}.", m.epoch_no),
            format!("Text: {}", m.text),
        ];
        if m.state == MessageState::DeliveryUnknown {
            lines.push(self.engine_say(
                "It may already have run: {engine} could have taken it before the worker was lost. This sends it again.",
            ));
        }
        lines.push("Enter sends it as a new message \u{b7} Esc cancels".to_string());
        self.panel = Some(Panel::info("Send this message again?", &lines.join("\n")).asking());
        self.send.confirm = Some(Confirm::Held {
            message: Box::new(m),
            epoch,
            shown_ms: self.key_ms,
        });
        self.asked();
        vec![]
    }

    /// The footer with the message keys that work now: while a message can be withdrawn or confirmed the footer says which key does it (the
    /// letters work in browse mode only, so in typing mode the hint names the way there).
    pub(crate) fn send_footer(&self, base: String, typing: bool) -> String {
        // A blocked run: browse mode's footer already names `r retry` in the place of `c cancel` (`usual_help`); typing mode names the way there.
        if typing && self.run_is_blocked() {
            // A screen too narrow for the ending names the retry inside the Esc part: that line needs no ending.
            if base.contains(retry::AFTER_ESC) {
                return base;
            }
            return format!("{base} \u{b7} Esc, then r retry");
        }
        let Some(page) = self.send.page.as_ref() else {
            return base;
        };
        let confirmable = page.messages.iter().filter(|m| is_confirmable(m)).count();
        let mut hints: Vec<&str> = Vec::new();
        if page.messages.iter().any(is_withdrawable) {
            hints.push("w withdraw");
        }
        if confirmable > 0 {
            hints.push("x confirm");
        }
        if confirmable > 1 {
            hints.push("h choose");
        }
        if hints.is_empty() {
            return base;
        }
        if typing {
            // One part (commas, not the footer's separator): a part of its own that starts with a letter would be a click target that types it.
            format!("{base} \u{b7} Esc, then {}", hints.join(", "))
        } else {
            format!("{} \u{b7} {base}", hints.join(" \u{b7} "))
        }
    }

    // ---- an answer typed in the box ---------------------------------------------------------------------------------------------------

    /// `answer` goes out, from the box when `in_box`: a pending row then shows it as "sending". A second answer to the same question stands beside the
    /// first one, whose text can still come back; the same one again replaces it.
    pub(super) fn send_answer(&mut self, answer: InputAnswer, in_box: bool) -> Vec<Effect> {
        self.send.answers.retain(|a| a.answer != answer);
        self.send.answers.push(AnswerRow {
            answer: answer.clone(),
            sent: self.clock,
            repeat: Repeat::Again,
            at: String::new(),
            phase: AnswerPhase::Sending,
            in_box,
            untaken: false,
            unconfirmed: false,
        });
        let run_id = self.focused_run().unwrap_or_default().to_string();
        vec![Effect::Answer { run_id, answer }]
    }

    /// The answers of the run that leaves the screen, for its repeats when it comes back. One the service has shows no row then. The run is read from
    /// its start again, so what one read showed counts no more.
    pub(super) fn take_answers(&mut self) -> Vec<AnswerRow> {
        let mut rows = std::mem::take(&mut self.send.answers);
        for a in &mut rows {
            a.untaken = false;
            a.in_box &= a.phase == AnswerPhase::Sending;
        }
        rows
    }

    /// Whether `text` was sent as an answer to `request_id` and has not come back.
    pub(crate) fn answer_is_out(&self, request_id: &str, text: &str) -> bool {
        let mut rows = self.send.answers.iter();
        rows.any(|a| a.answer.request_id == request_id && a.answer.text.as_deref() == Some(text))
    }

    /// Whether the service may hold a typed answer to `request_id` and has not said so.
    pub(crate) fn answer_is_unsure(&self, request_id: &str) -> bool {
        let mut rows = self.send.answers.iter();
        rows.any(|a| a.answer.request_id == request_id && a.is_unsure())
    }

    /// The text of an answer that nobody took: the typing screen that shows it keeps it, else it goes back into the message box. Another text on
    /// the typing screen stays where it is.
    pub(super) fn answer_comes_back(&mut self, run_id: &str, request_id: &str, text: &str) {
        let on_screen = self.screen == Screen::Reply;
        let mut typed = self
            .reply
            .take_if(|r| r.request_id == request_id && r.text.trim() == text.trim());
        if let Some(r) = typed.as_mut().filter(|_| on_screen) {
            r.sending = false;
            self.reply = typed;
        } else {
            self.restore_text_of(run_id, text);
        }
    }

    /// Issue 1519: after a read of the run, what its events say of the typed answers. The text of one that no session took comes back once two
    /// reads say so; the second one is asked for at once.
    pub(crate) fn send_answers_read(&mut self) -> Vec<Effect> {
        let Some(v) = self.cached.as_ref() else {
            return vec![];
        };
        let (mut back, mut look, mut redraw) = (vec![], false, false);
        let mut settled = None;
        self.send.answers.retain_mut(|a| {
            let was_unsure = a.is_unsure();
            // An answer without text has none to give back.
            if a.is_out() || a.answer.text.is_none() {
                return true;
            }
            match a.fate(&v.input) {
                Fate::Open => a.untaken = false,
                Fate::Accepted(at) => {
                    a.untaken = false;
                    if a.is_unsure() {
                        a.phase = AnswerPhase::Taken;
                        a.at = at;
                        redraw = true;
                    }
                }
                Fate::Used(at) => {
                    if a.at.is_empty() {
                        a.at = at;
                    }
                    a.phase = AnswerPhase::Used;
                    redraw = true;
                }
                Fate::Untaken if a.untaken => {
                    back.push((a.answer.request_id.clone(), a.text().to_string()));
                    if was_unsure {
                        settled = Some(a.answer.request_id.clone());
                    }
                    return false;
                }
                Fate::Untaken => {
                    a.untaken = true;
                    look = true;
                }
            }
            if was_unsure && !a.is_unsure() {
                settled = Some(a.answer.request_id.clone());
            }
            true
        });
        // The notice of the lost reply gives way to what the events say now.
        if let Some(request_id) = settled
            && self
                .notice
                .as_ref()
                .is_some_and(|n| n.starts_with(UNSURE_NOTICE))
        {
            self.notice = self.closed_words(&request_id);
        }
        redraw |= !back.is_empty();
        let run_id = self.send.run_id.clone();
        for (request_id, text) in back {
            self.answer_comes_back(&run_id, &request_id, &text);
        }
        if redraw {
            self.rebuild_chat();
        }
        if look { self.poll_effect() } else { vec![] }
    }

    // ---- answers and the timer -------------------------------------------------------------------------------------------

    /// An answer to a send, a withdrawal or a read of the list.
    pub(crate) fn send_done(&mut self, done: Done) -> Vec<Effect> {
        match done {
            Done::Messages { run_id, result } if run_id == self.send.run_id => {
                self.send.list_inflight = false;
                self.send.next_list = self.clock + LIST_EVERY;
                if let Ok(page) = result {
                    // A send of ours that the list now holds is the list's.
                    self.send.local.retain(|l| {
                        !page
                            .messages
                            .iter()
                            .any(|m| m.message_id == l.request.message_id)
                    });
                    self.send.page = Some(page);
                }
            }
            Done::Sent {
                run_id,
                message_id,
                result,
            } if run_id == self.send.run_id => self.sent(&message_id, *result),
            Done::Withdrawn {
                run_id,
                message_id,
                result,
            } if run_id == self.send.run_id => {
                match *result {
                    Ok(r) => self.upsert(r.message),
                    Err(f) => {
                        let why = match f.code.as_str() {
                            "already-dispatching" => self.engine_say(
                                "{engine} has already taken that message, so it cannot be withdrawn",
                            ),
                            _ => ham_core::sanitize::sanitize_line(&f.message),
                        };
                        self.say(&why);
                        // The real state is read again at once.
                        self.send.next_list = self.clock;
                        let _ = message_id;
                    }
                }
            }
            Done::FollowUpFound { run_id, result } => {
                return self.follow_up_found(&run_id, result);
            }
            Done::FollowUpStarted { run_id, result } => {
                return self.follow_up_done(&run_id, result, None);
            }
            Done::FollowUpNoted {
                run_id,
                result,
                note,
            } => {
                let new_run = match result {
                    Ok(new_run) => new_run,
                    // A start that failed after ham looked at the account: the card of the run puts the line in front of why, because the account
                    // may have changed.
                    Err(why) => return self.follow_up_done(&run_id, Err(why), Some(&note)),
                };
                self.sharing_notes.insert(new_run.clone(), note.clone());
                let fx = self.follow_up_done(&run_id, Ok(new_run), None);
                if self.screen == Screen::Runs {
                    self.runs_detail_add(SHARING_TITLE, note);
                } else {
                    self.say(&note);
                }
                return fx;
            }
            Done::RetryStarted { run_id, result } => {
                return self.retry_done(&run_id, result);
            }
            Done::RetryNoted {
                run_id,
                result,
                note,
            } => {
                // The retry started after ham looked at the account: the new run keeps the line as its card. The notice keeps what
                // started; on the Runs screen the panel above it shows the line whole.
                let started = result.as_ref().ok().cloned();
                if let Some(new_run) = &started {
                    self.sharing_notes.insert(new_run.clone(), note.clone());
                }
                let fx = self.retry_done(&run_id, result);
                // The account is switched for every run, so the line is said wherever the person is: in the panel of the Runs screen, on the
                // card of the new run when it is the run on screen, and in the notice otherwise (a screen the person went to while the
                // retry was out), the way a follow-up says it.
                let new_run_on_screen = self.screen == Screen::Dashboard
                    && started.is_some()
                    && self.focused_run() == started.as_deref();
                if self.screen == Screen::Runs {
                    self.runs_detail_add(SHARING_TITLE, note);
                } else if !new_run_on_screen {
                    self.say(&note);
                }
                return fx;
            }
            Done::Resumed { outcomes } => {
                return self.resume_done(&outcomes, &[]);
            }
            Done::ResumedNoted { outcomes, notes } => {
                // Each run that started after ham looked at its account keeps its line as the card of the new run. On the Runs screen the panel
                // above the summary shows each line once.
                for (new_run, note) in &notes {
                    self.sharing_notes.insert(new_run.clone(), note.clone());
                }
                return self.resume_done(&outcomes, &notes);
            }
            Done::Head { run_id, result } => {
                return self.head_done(&run_id, result);
            }
            Done::EngineSettings { result } => {
                return self.engine_settings_done(result);
            }
            _ => return vec![],
        }
        self.send_note_settled();
        self.send_context_changed();
        self.rebuild_chat();
        vec![]
    }

    fn upsert(&mut self, m: MessageView) {
        let page = self.send.page.get_or_insert_with(|| MessagesPage {
            run_id: self.send.run_id.clone(),
            messages: Vec::new(),
            admission: harness_protocol::messages::Admission::Open,
            epoch: m.epoch.clone(),
            epoch_no: m.epoch_no,
            watermark: 0,
        });
        match page
            .messages
            .iter_mut()
            .find(|x| x.message_id == m.message_id)
        {
            Some(x) => *x = m,
            None => page.messages.push(m),
        }
        page.messages.sort_by_key(|x| x.seq);
    }

    fn sent(
        &mut self,
        message_id: &str,
        result: Result<messages::SendMessageResponse, SendFailure>,
    ) {
        match result {
            Ok(r) => {
                self.send
                    .local
                    .retain(|l| l.request.message_id != message_id);
                self.upsert(r.message);
                self.send.next_list = self.clock + LIST_EVERY;
            }
            Err(f) => {
                if f.code == "no-message-control" {
                    self.send.no_control = true;
                }
                let r =
                    explain_refusal_for(Some(self.run_engine().id), f.status, &f.code, &f.message);
                let Some(at) = self
                    .send
                    .local
                    .iter()
                    .position(|l| l.request.message_id == message_id)
                else {
                    return;
                };
                if r.definitive {
                    let local = self.send.local.remove(at);
                    if r.restore_text {
                        self.restore_text(&local.request.text);
                    }
                    self.say(&r.text);
                } else {
                    // No answer is not a refusal: the id stays, the row stays "sending", and the send is asked again by that id (the service
                    // answers a repeat with the message it holds). The text is not put back as a fresh message.
                    let l = &mut self.send.local[at];
                    l.inflight = false;
                    l.phase = Phase::Uncertain;
                    l.retry_at = self.clock + retry_pause(l.tries);
                }
            }
        }
    }

    /// Puts a message's text back in the box (before whatever has been typed since).
    fn restore_text(&mut self, text: &str) {
        if let Some(run) = self.focused_run().map(str::to_string) {
            self.restore_text_of(&run, text);
        }
    }

    /// The 1 s timer: uncertain sends again, the list while a message is on its way.
    pub(crate) fn send_tick(&mut self) -> Vec<Effect> {
        if self.screen != Screen::Dashboard || self.send.run_id.is_empty() {
            return vec![];
        }
        let mut effects = Vec::new();
        let run_id = self.send.run_id.clone();
        let clock = self.clock;
        effects.extend(self.head_lookup_tick(&run_id));
        for l in &mut self.send.local {
            if l.phase == Phase::Uncertain && !l.inflight && clock >= l.retry_at {
                l.inflight = true;
                l.tries = l.tries.saturating_add(1);
                effects.push(Effect::Ext(Job::SendMessage {
                    run_id: run_id.clone(),
                    request: l.request.clone(),
                }));
            }
        }
        let open = self
            .send
            .page
            .as_ref()
            .is_some_and(|p| p.messages.iter().any(open_state))
            || self.send.local.iter().any(|l| l.phase == Phase::Sending);
        let wanted = open
            || self.send.page.as_ref().is_some_and(|p| {
                p.messages
                    .iter()
                    .any(|m| m.state == MessageState::Dispatching)
            });
        // Issue 1507: a closed list is read again, at a slow pace, while the run goes on: the next session of a run opens it.
        let reopens = self
            .send
            .page
            .as_ref()
            .is_some_and(|p| p.admission == harness_protocol::messages::Admission::Closed)
            && clock >= self.send.next_list + CLOSED_LIST_EVERY
            && self
                .cached
                .as_ref()
                .is_some_and(|v| v.status == Some(harness_protocol::goal::GoalStatus::Active));
        if (wanted || reopens) && !self.send.list_inflight && clock >= self.send.next_list {
            self.send.list_inflight = true;
            effects.push(Effect::Ext(Job::Messages { run_id }));
        }
        effects
    }

    // ---- what the screen shows ----------------------------------------------------------------------------------------------

    /// The pending rows above the box.
    pub(crate) fn pending_rows(&self) -> Vec<PendingRow> {
        let mut rows: Vec<(u32, PendingRow, bool)> = Vec::new();
        let epoch_no = self.send.page.as_ref().map_or(1, |p| p.epoch_no);
        let many = self
            .send
            .page
            .as_ref()
            .is_some_and(|p| p.messages.iter().filter(|m| is_confirmable(m)).count() > 1);
        let choice = self.chosen();
        let between = self.cached.as_ref().is_some_and(|v| v.between_sessions());
        if let Some(p) = &self.send.page {
            for m in &p.messages {
                let m = &*ham_core::messages::as_told(m, between);
                let chosen = choice.as_deref() == Some(m.message_id.as_str());
                let keep = match self.send.settled_seen.get(&m.message_id) {
                    _ if open_state(m) => true,
                    _ if matches!(m.state, MessageState::DeliveryUnknown) => true,
                    Some(first) => self.clock.saturating_sub(*first) < SHOW_SETTLED,
                    None => true,
                };
                if !keep {
                    continue;
                }
                let status = match (m.state, m.mode) {
                    // Issue 1507: between two sessions no turn is open that could end.
                    (MessageState::Pending, _) if ham_core::messages::waits_for_next_session(m) => {
                        let wish = if ham_core::messages::wants_interrupt(m) {
                            " (sent to interrupt)"
                        } else {
                            ""
                        };
                        PendingStatus::Words(format!(
                            "sending: waits for the run's next session{wish}"
                        ))
                    }
                    (MessageState::Pending, _) if ham_core::messages::wants_interrupt(m) => {
                        PendingStatus::Words(
                            self.engine_say("sending: waiting to interrupt {engine}"),
                        )
                    }
                    // Issue 885: while the goal loop's follow-up rounds run no turn of the service is open: the message waits for the round.
                    (MessageState::Pending, MessageMode::Next)
                        if self
                            .view()
                            .is_some_and(|v| v.goal_rounds_running && !v.has_ended()) =>
                    {
                        PendingStatus::WaitingForRound
                    }
                    (MessageState::Pending, MessageMode::Next) => {
                        // Issue 1233: while the turn retries after a provider failure the row says so; the message goes out with the next try.
                        match self.view().and_then(|v| v.retry_now()) {
                            Some((attempt, of)) => {
                                PendingStatus::WaitingForTurnRetry { attempt, of }
                            }
                            None => PendingStatus::WaitingForTurn,
                        }
                    }
                    // A message on its way that is not waiting for the turn to end starts with the word `sending` (the battery reads the
                    // status of a pending row from a fixed vocabulary), and the words after it say what is happening.
                    (MessageState::Pending, MessageMode::Now) => PendingStatus::Words(
                        self.engine_say("sending: waiting to interrupt {engine}"),
                    ),
                    (MessageState::Dispatching, _) => {
                        PendingStatus::Words(self.engine_say("sending: {engine} is taking it now"))
                    }
                    // Review of issue 1325: a delivered message the run's end marked not read (the outcome `not-read`) shows the run's
                    // sentence, as `ham watch` does.
                    (MessageState::Delivered, _)
                        if ham_core::messages::record_note(m).is_some() =>
                    {
                        PendingStatus::Failed(
                            ham_core::messages::never_sent_why(Some(self.run_engine().id), m, None)
                                .unwrap_or_default(),
                        )
                    }
                    (MessageState::Delivered, _) => match m.delivered_turn {
                        Some(turn) => PendingStatus::Delivered { turn },
                        None => PendingStatus::Words("delivered".into()),
                    },
                    (MessageState::Rejected, _) => {
                        let words = status_line_for(Some(self.run_engine().id), m, epoch_no);
                        let why = words.strip_prefix("not sent: ").unwrap_or(&words);
                        PendingStatus::Failed(why.to_string())
                    }
                    // With two or more messages waiting for a confirmation, one is chosen at a time: its row says so, the others say how to
                    // choose them.
                    (MessageState::Held, _) => PendingStatus::Words(match (many, chosen) {
                        (false, _) => format!(
                            "held: written to session {}, now session {epoch_no} (x confirms, w withdraws)",
                            m.epoch_no
                        ),
                        (true, true) => format!(
                            "held, chosen: written to session {}, now session {epoch_no} (x confirms, w withdraws)",
                            m.epoch_no
                        ),
                        (true, false) => format!(
                            "held: written to session {}, now session {epoch_no} (h chooses)",
                            m.epoch_no
                        ),
                    }),
                    (MessageState::DeliveryUnknown, _) => {
                        PendingStatus::Words(self.engine_say(match (many, chosen) {
                            (false, _) => "may have reached {engine} (x sends it again)",
                            (true, true) => "may have reached {engine}, chosen (x sends it again)",
                            (true, false) => "may have reached {engine} (h chooses)",
                        }))
                    }
                    _ => PendingStatus::Words(status_line_for(
                        Some(self.run_engine().id),
                        m,
                        epoch_no,
                    )),
                };
                // Protocol 1.90.0 (issue 1393): what became of the branch the message brings in follows the row's own words. The words of a
                // stage still pending (it is being staged, the session gets it before the text) only fit a message that can still go out,
                // one that is pending or dispatching; any other row (withdrawn, held, delivered, failed) names only a stage that has a result.
                let can_go_out =
                    matches!(m.state, MessageState::Pending | MessageState::Dispatching);
                let status = match &m.fetch_stage {
                    Some(s)
                        if !matches!(status, PendingStatus::Failed(_))
                            && (can_go_out
                                || s.state
                                    != harness_protocol::messages::FetchStageState::Pending) =>
                    {
                        PendingStatus::WithStage(
                            Box::new(status),
                            ham_core::messages::stage_words(s),
                        )
                    }
                    _ => status,
                };
                rows.push((
                    m.seq,
                    PendingRow {
                        text: m.text.clone(),
                        status,
                    },
                    true,
                ));
            }
        }
        for (n, l) in self.send.local.iter().enumerate() {
            let status = match &l.phase {
                Phase::Sending => PendingStatus::Sending,
                // No answer yet: still "sending", and the row says why and that the id is asked about again.
                Phase::Uncertain => PendingStatus::Words(
                    explain_refusal_for(Some(self.run_engine().id), 0, "", "").text,
                ),
            };
            rows.push((
                u32::MAX - 100 + u32::try_from(n).unwrap_or(0),
                PendingRow {
                    text: l.request.text.clone(),
                    status,
                },
                true,
            ));
        }
        // The answers typed in the box: on their way, or taken by the service while the question they answer is still open.
        let open_question = self.question().map(|q| q.request_id.as_str());
        let shows = |a: &&AnswerRow| a.in_box || a.is_unsure();
        for (n, a) in self.send.answers.iter().filter(shows).enumerate() {
            let status = match a.phase {
                AnswerPhase::Sending if a.unconfirmed => {
                    PendingStatus::Words(ON_ITS_WAY_ROW.into())
                }
                AnswerPhase::Sending => PendingStatus::Sending,
                AnswerPhase::Taken if open_question == Some(a.answer.request_id.as_str()) => {
                    PendingStatus::Words(
                        self.engine_say("sending: waiting for {engine} to take it"),
                    )
                }
                AnswerPhase::Taken | AnswerPhase::Used => continue,
            };
            rows.push((
                u32::MAX - 50 + u32::try_from(n).unwrap_or(0),
                PendingRow {
                    text: a.text().to_string(),
                    status,
                },
                true,
            ));
        }
        rows.sort_by_key(|(seq, _, _)| *seq);
        let skip = rows.len().saturating_sub(MAX_ROWS);
        rows.into_iter().skip(skip).map(|(_, r, _)| r).collect()
    }

    /// Notes when each settled message was first on the rows, so it can leave them after [`SHOW_SETTLED`].
    pub(crate) fn send_note_settled(&mut self) {
        let clock = self.clock;
        if let Some(p) = &self.send.page {
            for m in &p.messages {
                if !open_state(m) {
                    self.send
                        .settled_seen
                        .entry(m.message_id.clone())
                        .or_insert(clock);
                }
            }
        }
    }

    /// The user's own items of the conversation: the messages that the agent has been given, placed by the time the server accepted them.
    pub(crate) fn send_user_items(&self) -> Vec<UserItem> {
        let mut items: Vec<UserItem> = self.send.page.as_ref().map_or_else(Vec::new, |p| {
            p.messages
                .iter()
                .filter(|m| m.state == MessageState::Delivered)
                .map(|m| UserItem {
                    at: m.accepted_at.clone(),
                    block: Block::message(
                        &format!("msg:{}", m.message_id),
                        Role::You,
                        Origin::User,
                        &m.text,
                    ),
                })
                .collect()
        });
        // An answer typed in the box stands in the conversation from the moment the service took it.
        items.extend(
            self.send
                .answers
                .iter()
                .filter(|a| a.in_box)
                .filter(|a| matches!(a.phase, AnswerPhase::Taken | AnswerPhase::Used))
                .map(|a| UserItem {
                    at: a.at.clone(),
                    block: Block::message(
                        &format!("ans:{}", a.answer.request_id),
                        Role::You,
                        Origin::User,
                        a.text(),
                    ),
                }),
        );
        items
    }

    /// The user's own items placed in `model`, a progress feed (the run has no stored conversation to compose them into, so the store's
    /// `compose` does not run): each stands before the first block of the feed that is later than it, else at the end.
    pub(crate) fn send_with_user_items(&self, model: ChatModel) -> ChatModel {
        let mut items = self.send_user_items();
        if items.is_empty() {
            return model;
        }
        items.sort_by_key(|i| harness_protocol::common::parse_utc_unix(&i.at).unwrap_or(i64::MAX));
        let mut items = items.into_iter().peekable();
        let mut blocks: Vec<Block> = Vec::with_capacity(model.blocks.len() + items.len());
        for b in model.blocks {
            // A progress-feed id is `<kind>:<ULID>`; the prompt and the cards have no time and keep their place.
            let at =
                b.id.split_once(':')
                    .and_then(|(_, rest)| ham_core::stored::ulid_secs(rest));
            while let Some(bt) = at
                && let Some(item) = items.peek()
                && harness_protocol::common::parse_utc_unix(&item.at).is_some_and(|t| t < bt)
            {
                if let Some(item) = items.next() {
                    blocks.push(item.block);
                }
            }
            blocks.push(b);
        }
        blocks.extend(items.map(|i| i.block));
        ChatModel { blocks, ..model }
    }

    // ---- the follow-up ------------------------------------------------------------------------------------------------------

    fn digest_inputs<'a>(&'a self, said: &'a [String]) -> followup::Inputs<'a> {
        let view = self.cached.as_ref();
        followup::Inputs {
            run_id: self.focused_run().unwrap_or_default(),
            objective: self.detail.as_ref().and_then(|d| d.objective.as_deref()),
            outcome_label: view
                .and_then(|v| v.result.as_ref())
                .map(|r| r.label.as_str()),
            // What the delivery changed comes from the validator's record, through the head route; a run with no record says so.
            changed: match self.send.delivered.as_ref().map(|d| &d.changes) {
                Some(Changes::Recorded(list)) => ChangedFiles::Listed(list),
                _ => ChangedFiles::Unavailable,
            },
            pr_url: view.and_then(|v| v.pr_url.as_deref()),
            head_sha: self.send.head.as_deref(),
            said,
            harness_prompts: view.map_or(0, |v| v.harness_prompts as usize),
            // The engine's last message is not an input of the digest: the key adds it to the box after the digest (`add_cline_message_for`).
            cline_final: None,
            nonce: &self.send.fence,
        }
    }

    /// The offer of a finished run, drawn as a panel above the box as soon as the box holds text and nothing else is in that place (T60: the
    /// two sentences of the plan).
    pub(crate) fn follow_up_hint(&self) -> Option<Panel> {
        if self.panel.is_some()
            || self.send.confirm.is_some()
            || self.screen != Screen::Dashboard
            || self
                .chat_text()
                .is_none_or(|t| t.trim().is_empty() || t.trim_start().starts_with('/'))
        {
            return None;
        }
        match self.send_plan() {
            Plan::FollowUp => Some(Panel::not_run(
                "Follow-up",
                &self.engine_say(&format!("{}\n{}", followup::OFFER, followup::NOTE)),
            )),
            // A blocked run says what happened and what Enter does as soon as the box holds text.
            Plan::Retry => Some(Panel::not_run("Blocked run", &self.retry_hint())),
            _ => None,
        }
    }

    /// The panel of a prepared follow-up: the offer, then what the second Enter starts (the commit, the source run and its target, the
    /// target of the new run, that it is billable) and the keys.
    fn follow_up_panel(&self) -> Panel {
        let run = self.focused_run().unwrap_or_default().to_string();
        let source_target = self
            .detail
            .as_ref()
            .map(|d| ham_core::run_index::target_text(&d.summary.target))
            .map(|t| ham_core::sanitize::sanitize_line(&t));
        let waiting = match self.send.lookup {
            HeadLookup::NotAsked | HeadLookup::Asking { .. } if self.send.head.is_none() => {
                "\nLooking up the delivered commit: the panel names it in a moment."
            }
            _ => "",
        };
        let has_message = self
            .send
            .delivered
            .as_ref()
            .and_then(DeliveredHead::message)
            .is_some();
        let keys = if has_message {
            "Enter starts it \u{b7} Ctrl-L adds {engine}'s last message (untrusted, cut to 1,500 characters) \u{b7} Esc keeps editing"
        } else {
            "Enter starts it \u{b7} Esc keeps editing"
        };
        let changed = self.engine_settings_line(&run);
        let mut carried = self.follow_up_carry_lines(&run);
        // Issue 1490: a run whose model nobody named: the settings choose the follow-up's, which the panel says before it starts.
        if self.follow_up_model(&run).is_none() {
            carried.push_str(
                "\nThe model of that run is not known here, so your settings choose the model of the new run.",
            );
        }
        Panel::not_run(
            "Follow-up",
            &self.engine_say(&format!(
                "{}\n{}\n{}{waiting}{changed}{carried}\n{keys}",
                followup::OFFER,
                followup::NOTE,
                followup::confirmation_for(
                    Some(self.follow_up_engine().id),
                    &run,
                    self.send.head.as_deref(),
                    source_target.as_deref()
                ),
            )),
        )
    }

    /// Issue 1399: the lines of the confirmation about what the follow-up keeps of the run on screen, from the summary the app read: the
    /// sentences of `ham_core::continue_inputs::carry_for_app` for the follow-up's start (the same carry the start makes), each on its own
    /// line; empty while the summary has not arrived.
    fn follow_up_carry_lines(&self, run: &str) -> String {
        let Some(detail) = self.detail.as_ref() else {
            return String::new();
        };
        let mut args = crate::tui::ext::follow_up_args(
            run,
            "",
            ham_core::command::TargetArg::S3Only,
            Some(self.follow_up_engine().id),
        );
        ham_core::continue_inputs::carry_for_app(
            &mut args,
            run,
            detail.summary.start_inputs.as_ref(),
        )
        .iter()
        .map(|line| format!("\n{line}."))
        .collect()
    }

    /// The line of the confirmation about the engine settings: empty while the file's hash is not known and when it equals the hash of the run's
    /// own card (or neither has settings); else that the settings changed since the run, with what the new run sends. The follow-up reads the
    /// file afresh and does not copy the source run's settings.
    fn engine_settings_line(&self, run: &str) -> String {
        let Some(now) = &self.send.engine_now else {
            return String::new();
        };
        let then = self
            .cached
            .as_ref()
            .and_then(|v| v.engine_config.as_ref())
            .map(|c| c.sha256.clone());
        if *now == then {
            return String::new();
        }
        let run = ham_core::sanitize::sanitize_line(run);
        match now {
            Some(hash) => format!(
                "\nEngine settings changed since run {run}: the new run sends the file as it is now (settings hash {}).",
                hash.get(..12).unwrap_or("?")
            ),
            None => format!(
                "\nEngine settings changed since run {run}: the file now sets none, so the new run uses the engine's own."
            ),
        }
    }

    /// The answer to [`Job::EngineSettings`]: the line about changed settings joins the confirmation if it is on the screen. A file the check
    /// refuses adds nothing here; the start refuses it with the words.
    fn engine_settings_done(&mut self, result: Result<Option<String>, String>) -> Vec<Effect> {
        let Ok(hash) = result else {
            return vec![];
        };
        self.send.engine_now = Some(hash);
        if self.panel.as_ref().is_some_and(Panel::asks)
            && matches!(self.send.confirm, Some(Confirm::FollowUp { .. }))
        {
            self.follow_up_rewritten();
        }
        vec![]
    }

    /// The panel of a follow-up is written again with what is known now. Issue 1519: when it says something new it is a new question: an Enter
    /// read before its frame confirms nothing (`inbox.rs`), and neither does the one that began the look for a follow-up that is going.
    fn follow_up_rewritten(&mut self) {
        let panel = self.follow_up_panel().asking();
        if self.panel.as_ref().is_some_and(|p| p.says_what(&panel)) {
            return;
        }
        self.panel = Some(panel);
        self.asked();
        if std::mem::take(&mut self.send.looking) {
            self.say("the panel says something new: read it, then press Enter again");
        }
    }

    /// Whether `event` is the text's while the message box is typed in and the panel of a follow-up is the one question: every key but
    /// Enter and Alt-Enter, which start it, and a paste. It confirms nothing, so it counts also when it was read before the panel was on the screen (issue 1519).
    pub(crate) fn edits_beside_follow_up(&self, event: &crossterm::event::Event) -> bool {
        let confirms = match event {
            crossterm::event::Event::Key(key) => {
                let action = keys::lookup(Mode::Typing, key);
                matches!(action, Some(Action::Send | Action::SendLiteral))
            }
            crossterm::event::Event::Paste(_) => false,
            _ => return false,
        };
        !confirms
            && self.screen == Screen::Dashboard
            && self.mode == Mode::Typing
            && matches!(self.send.confirm, Some(Confirm::FollowUp { .. }))
            && self.panel.as_ref().is_some_and(Panel::asks)
            && self.questions().count_ones() == 1
    }

    /// The engine a follow-up of the run on screen starts on: the engine that run was on. The start (`follow_up_job`) and the words
    /// of the confirmation both read it here, so they name one engine.
    fn follow_up_engine(&self) -> &'static ham_core::engines::Engine {
        self.run_engine()
    }

    /// Issue 1490: the model a follow-up of `run_id` keeps: the one that run was started with, as this app asked for it or its row of the run list
    /// names it, else the one its session named. `None` when none of them is known.
    fn follow_up_model(&self, run_id: &str) -> Option<String> {
        self.model_fallback(run_id)
            .or_else(|| self.cached.as_ref().and_then(|v| v.direct_model_id()))
            .map(str::to_string)
    }

    /// The job the second Enter starts: a finished repository run is followed on its own repository, so the new run opens a pull
    /// there; an `s3-only` run, or one whose summary has not arrived (the confirmation then said s3-only), is followed by a zip alone. The target
    /// is read from the same summary as the confirmation's words, so the run that starts is the one that was confirmed.
    fn follow_up_job(&self, run_id: String, text: String) -> Job {
        let head = self.send.head.clone();
        let repo = self.detail.as_ref().and_then(|d| match &d.summary.target {
            harness_protocol::target::RunTarget::Repo { repo }
            | harness_protocol::target::RunTarget::NewRepo { repo } => Some(repo.clone()),
            harness_protocol::target::RunTarget::S3Only => None,
        });
        let engine = Some(self.follow_up_engine().id.to_string());
        let model = self.follow_up_model(&run_id);
        // The stage's default models the session read when it started: the follow-up takes the one of its engine, as
        // the composer does.
        // With several backends the New run form's pick lays another backend's defaults over the form's (issue 1271); a follow-up keeps these.
        let stage_models = self.follow_up_stage_models();
        // Issue 1399: the inputs the run on screen was started with, from the same summary, so the follow-up keeps them with no read of its own.
        // Issue 1502: before the summary arrives, the Region its session named. The first of the model is not named, so the same text sent again
        // once the summary is there is the same request under the same key.
        let session = self
            .cached
            .as_ref()
            .and_then(|v| v.agents.get(DIRECT_AGENT_ID));
        let first = model.as_deref().and_then(ham_core::route_list::region_of);
        let start_inputs = match &self.detail {
            Some(d) => d.summary.start_inputs.clone(),
            None => session.map(|s| StartInputs {
                model_region: s.region.clone().filter(|r| Some(r) != first.as_ref()),
                ..StartInputs::default()
            }),
        };
        match repo {
            Some(repo) => Job::StartRepoFollowUp {
                run_id,
                text,
                head,
                repo,
                engine,
                model,
                stage_models,
                start_inputs,
            },
            None => Job::StartFollowUp {
                run_id,
                text,
                head,
                engine,
                model,
                stage_models,
                start_inputs,
            },
        }
    }

    fn show_follow_up_confirm(&mut self, checked: bool) {
        self.panel = Some(self.follow_up_panel().asking());
        self.send.confirm = Some(Confirm::FollowUp {
            shown_ms: self.key_ms,
            checked,
        });
        self.asked();
    }

    // ---- the delivered head ---------------------------------------------------------------------------------------------------

    /// The timer's part of the head lookup: once a finished, delivered run is on screen the head route is asked, and asked
    /// again after a failure that may pass (no answer, a 5xx), up to [`HEAD_TRIES`] times. A refusal that will not change is not asked again.
    fn head_lookup_tick(&mut self, run_id: &str) -> Vec<Effect> {
        if self.screen != Screen::Dashboard || self.send_plan() != Plan::FollowUp {
            return vec![];
        }
        let tries = match &self.send.lookup {
            HeadLookup::NotAsked => 0,
            HeadLookup::Failed {
                tries,
                retry_at,
                definitive: None,
            } if *tries < HEAD_TRIES && self.clock >= *retry_at => *tries,
            _ => return vec![],
        };
        self.send.lookup = HeadLookup::Asking { tries: tries + 1 };
        vec![Effect::Ext(Job::Head {
            run_id: run_id.to_string(),
        })]
    }

    /// The answer of the head route: the commit and what comes with it are kept, and a panel that is open is written again with the commit.
    fn head_done(
        &mut self,
        run_id: &str,
        result: Result<DeliveredHead, SendFailure>,
    ) -> Vec<Effect> {
        if run_id != self.send.run_id {
            return vec![];
        }
        let tries = match self.send.lookup {
            HeadLookup::Asking { tries } => tries,
            _ => 1,
        };
        match result {
            Ok(head) if head.check(run_id).is_ok() => {
                self.send.head = Some(head.head_sha.clone());
                self.send.delivered = Some(head);
                self.send.lookup = HeadLookup::Known;
                // The panel that names the commit says it now, and is a new question for it.
                if matches!(self.send.confirm, Some(Confirm::FollowUp { .. }))
                    && self
                        .panel
                        .as_ref()
                        .is_some_and(|p| p.title() == "Follow-up")
                {
                    self.follow_up_rewritten();
                }
            }
            Ok(_) => {
                self.send.lookup = HeadLookup::Failed {
                    tries,
                    retry_at: self.clock,
                    definitive: Some((
                        "unusable-answer".into(),
                        "the head lookup answered about another run or with a head that is not a commit".into(),
                    )),
                };
            }
            Err(f) => {
                // A refusal the server states does not change by asking again; no answer, a throttle or a 5xx does.
                let transient = f.status == 0 || ham_core::throttle::later_status(f.status);
                let wait = HEAD_RETRY_AFTER
                    .get(usize::from(tries).saturating_sub(1))
                    .copied()
                    .unwrap_or(Duration::from_secs(60));
                self.send.lookup = HeadLookup::Failed {
                    tries,
                    retry_at: self.clock + wait,
                    definitive: (!transient).then(|| {
                        (
                            f.code.clone(),
                            ham_core::sanitize::sanitize_line(&f.message),
                        )
                    }),
                };
            }
        }
        vec![]
    }

    /// The key that adds the engine's last message to the follow-up draft. It works while the confirmation is on the screen,
    /// appends the message in its untrusted, nonce-fenced block after everything in the box, and a second press changes nothing. The key also
    /// repaints the screen on every screen (`App::key_at` asks for it before any screen sees the key), so outside a prepared follow-up the
    /// notice says so first.
    pub(crate) fn add_cline_message(&mut self) -> Vec<Effect> {
        if !matches!(self.send.confirm, Some(Confirm::FollowUp { .. })) {
            self.say(&self.engine_say(
                "repainted the screen · Ctrl-L adds {engine}'s last message to a follow-up draft: press Enter on a finished run first",
            ));
            return vec![];
        }
        let Some(message) = self
            .send
            .delivered
            .as_ref()
            .and_then(DeliveredHead::message)
        else {
            let words = match self.send.lookup {
                HeadLookup::NotAsked | HeadLookup::Asking { .. } => {
                    "still looking up {engine}'s last message: try again in a moment"
                }
                _ => "{engine} left no last message to add",
            };
            self.say(&self.engine_say(words));
            return vec![];
        };
        let text = self.chat_text().unwrap_or_default();
        // The message is the last one of the run on screen, so its engine wrote it: the marker names that engine.
        let engine = Some(self.run_engine().id);
        let mut attempt =
            followup::add_cline_message_for(engine, &text, &message, &self.send.fence);
        if attempt == Err(followup::AddRefused::NonceInMessage) {
            // The message holds this draft's random word: another word closes no fence of it.
            self.send.fence = crate::start::new_nonce();
            attempt = followup::add_cline_message_for(engine, &text, &message, &self.send.fence);
        }
        match attempt {
            Ok(boxed) => {
                self.set_chat_text(&boxed);
                self.send.final_text = Some(message);
                self.say(&self.engine_say(
                    "added {engine}'s last message at the end of the draft (untrusted, cut to 1,500 characters)",
                ));
            }
            Err(followup::AddRefused::Already) => {
                self.say(&self.engine_say("{engine}'s last message is already in the draft"));
            }
            Err(_) => self.say(&self.engine_say("{engine} left no last message to add")),
        }
        vec![]
    }

    /// The answer to the look for a follow-up that is already going: none starts the run, one is offered, a failure asks again.
    fn follow_up_found(
        &mut self,
        source: &str,
        result: Result<Option<(String, harness_protocol::goal::GoalStatus)>, String>,
    ) -> Vec<Effect> {
        if !self.send.looking || self.focused_run() != Some(source) {
            return vec![];
        }
        self.send.looking = false;
        // The person asked for something else meanwhile: what they confirmed is not what the box holds now.
        if self.send.confirm.is_none() && matches!(result, Ok(None)) {
            return vec![];
        }
        match result {
            Ok(None) => {
                let text = self.expanded_chat_text().unwrap_or_default();
                if text.trim().is_empty() {
                    self.say("write the text for the new run first");
                    return vec![];
                }
                self.start_follow_up(source.to_string(), text)
            }
            Ok(Some((existing, status))) => {
                let word = serde_json::to_value(status)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                self.panel = Some(Panel::not_run(
                    "Follow-up",
                    &format!(
                        "{}\nRun {} is {}. Enter opens it \u{b7} Esc keeps your text, and the start comes back for you to confirm.",
                        followup::RUNNING_OFFER,
                        ham_core::sanitize::sanitize_line(&existing),
                        word.replace('_', " ")
                    ),
                ).asking());
                self.tags_withdraw();
                self.send.confirm = Some(Confirm::FollowUpRunning {
                    existing,
                    shown_ms: self.key_ms,
                });
                self.asked();
                vec![]
            }
            Err(why) => {
                self.panel = Some(Panel::not_run(
                    "Follow-up",
                    &format!(
                        "could not look for a follow-up that is already running ({}). Enter starts it anyway \u{b7} Esc keeps editing",
                        ham_core::sanitize::sanitize_line(&why)
                    ),
                ).asking());
                self.tags_withdraw();
                self.send.confirm = Some(Confirm::FollowUp {
                    shown_ms: self.key_ms,
                    checked: true,
                });
                self.asked();
                vec![]
            }
        }
    }

    /// Starts the follow-up of `source` with `text`: the box gives up what it held, pasted blocks as the text they stand for.
    fn start_follow_up(&mut self, source: String, text: String) -> Vec<Effect> {
        self.send.confirm = None;
        self.panel = None;
        let taken = self.expanded_chat_text().unwrap_or_default();
        self.follow_ups_out.insert(source.clone(), taken);
        self.clear_chat();
        self.say("starting the follow-up run");
        vec![Effect::Ext(self.follow_up_job(source, text))]
    }

    /// The answer to a follow-up. `note` is the line of AWS data review of a start that failed after ham looked at the account.
    fn follow_up_done(
        &mut self,
        source: &str,
        result: Result<String, String>,
        note: Option<&str>,
    ) -> Vec<Effect> {
        let taken = self.follow_ups_out.remove(source);
        match result {
            Ok(new_run) => {
                self.start_refusals.remove(source);
                self.send.confirm = None;
                self.panel = None;
                if self.focused_run() == Some(source) {
                    // The start carried the engine of the run on screen (`follow_up_job`), so the new run is on it.
                    let engine = self.follow_up_engine();
                    self.engine_started_as(&new_run, engine);
                    self.open_run(&new_run)
                } else {
                    self.say(&format!("started the follow-up run {new_run}"));
                    vec![]
                }
            }
            Err(why) => {
                if let Some(text) = taken {
                    self.restore_text_of(source, &text);
                }
                if why.contains("head-mismatch") {
                    // The delivery is another commit than the one shown: the shown one is dropped and asked for again, and the person
                    // confirms the new one.
                    self.send.head = None;
                    self.send.delivered = None;
                    self.send.lookup = HeadLookup::NotAsked;
                }
                let why = ham_core::sanitize::sanitize_line(&why);
                let card = note
                    .map(str::to_string)
                    .into_iter()
                    .chain([why.clone()])
                    .collect();
                self.start_refused(source, Refused::FollowUp, card, &why, true);
                vec![]
            }
        }
    }

    /// Enter on a finished run: the first Enter prepares the follow-up in the box and shows its confirmation, the second starts it with the
    /// text that stands in the box then.
    fn follow_up_enter(&mut self, line: &str) -> Vec<Effect> {
        if self
            .focused_run()
            .is_some_and(|r| self.follow_ups_out.contains_key(r))
        {
            self.say("the follow-up is being started: wait for the answer");
            return vec![];
        }
        match self.send.confirm.clone() {
            Some(Confirm::FollowUp { shown_ms, checked }) => {
                if !self.calm || self.key_ms.saturating_sub(shown_ms) < CONFIRM_DELAY_MS {
                    return vec![];
                }
                if !self.panel.as_ref().is_some_and(Panel::asks) {
                    // The confirmation was dismissed, or another panel took its place: it is asked again, nothing starts.
                    self.show_follow_up_confirm(checked);
                    return vec![];
                }
                if line.trim().is_empty() {
                    self.say("write the text for the new run first");
                    return vec![];
                }
                let run_id = self.focused_run().unwrap_or_default().to_string();
                if matches!(self.send.lookup, HeadLookup::Asking { .. }) {
                    // The commit the person is shown is the commit the run starts from: the start waits for the lookup.
                    self.say("looking up the delivered commit: press Enter again in a moment");
                    return vec![];
                }
                if self.send.looking {
                    // The look is out; its answer decides.
                    return vec![];
                }
                if !checked {
                    // Before anything starts, a follow-up from this run that is still going is looked for.
                    self.send.looking = true;
                    self.say("looking for a follow-up that is already running");
                    return vec![Effect::Ext(Job::FindFollowUp { run_id })];
                }
                self.start_follow_up(run_id, line.to_string())
            }
            Some(Confirm::FollowUpRunning { existing, shown_ms }) => {
                if !self.calm || self.key_ms.saturating_sub(shown_ms) < CONFIRM_DELAY_MS {
                    return vec![];
                }
                if !self.panel.as_ref().is_some_and(Panel::asks) {
                    // The offer was dismissed: the person has seen it, so the start is confirmed once more and then goes.
                    self.show_follow_up_confirm(true);
                    return vec![];
                }
                self.send.confirm = None;
                self.panel = None;
                self.open_run(&existing)
            }
            _ => {
                if let HeadLookup::Failed {
                    definitive: Some((code, _)),
                    ..
                } = &self.send.lookup
                    && code == "no-delivered-head"
                {
                    self.say("this run delivered no code, so there is nothing to follow up from. The text stays in the box.");
                    return vec![];
                }
                let said: Vec<String> = self
                    .send
                    .page
                    .as_ref()
                    .map(|p| {
                        p.messages
                            .iter()
                            .filter(|m| m.state == MessageState::Delivered)
                            .map(|m| m.text.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                self.send.fence = crate::start::new_nonce();
                let inputs = self.digest_inputs(&said);
                let d = followup::digest(&inputs);
                let text = followup::compose_for(Some(self.run_engine().id), line, &d, &inputs);
                self.set_chat_text(&text);
                // The settings of the engine file as it is now are asked for the confirmation's line about changed settings.
                self.send.engine_now = None;
                self.show_follow_up_confirm(false);
                vec![Effect::Ext(Job::EngineSettings {
                    engine: self.run_engine().id.to_string(),
                })]
            }
        }
    }

    // ---- the retry of a blocked run ----------------------------------------------------------------------------------

    /// The hint of a blocked run with where its work is: saved (when the run's events show a copy) and the command that downloads it.
    fn retry_hint(&self) -> String {
        let run = self.focused_run().unwrap_or_default().to_string();
        retry::hint(&run, self.view().and_then(|v| v.saved).as_ref())
    }

    /// Whether the run on screen ended blocked (the box offers the retry, and `c`, `/cancel` and the answer keys have nothing to act on).
    pub(crate) fn run_is_blocked(&self) -> bool {
        self.send_plan() == Plan::Retry
    }

    /// Whether the run on screen has ended and has nothing to cancel: it delivered its work (`complete`, `paused`, `stalled`), was
    /// cleared, or ended blocked. The service refuses the cancel of a run that delivered, and no session of the others is left to stop. The
    /// box title, the key lines and the command list offer no cancel then, and `c` says so ([`App::ended_words`]).
    pub(crate) fn run_has_ended(&self) -> bool {
        use harness_protocol::goal::GoalStatus;
        self.cached.as_ref().is_some_and(|v| {
            v.aborted.is_some()
                || v.status.is_some_and(|s| {
                    s.is_delivered() || s.is_terminal() || s == GoalStatus::Blocked
                })
        })
    }

    /// Whether the held Runs list is older than the events of the run on screen: the events say that the run ended paused or
    /// stalled, and the list holds no row of the run with that status. The list was read while the run worked (the screen of a start
    /// command reads it once, when it opens) or before the run started, so the plan of `R` over it leaves the run out and counts the
    /// other runs as they were. Nothing is counted from such a list: the words read as with no list, and the list is asked for again
    /// ([`App::runs_catch_up`]).
    pub(crate) fn runs_behind_view(&self) -> bool {
        use harness_protocol::goal::GoalStatus;
        let Some(v) = self.cached.as_ref() else {
            return false;
        };
        let Some(status @ (GoalStatus::Paused | GoalStatus::Stalled)) = v.status else {
            return false;
        };
        !self.runs.is_empty()
            && !self
                .runs
                .iter()
                .any(|r| r.run_id == v.run_id && r.status == status)
    }

    /// One read of the Runs list when the run on screen has ended paused or stalled and the held list is older than that,
    /// so that the screen can say again how many runs `R` resumes. It is asked for once for each
    /// stop of a run: a list that does not catch up (the read fails, or the run is not on the page the read returns) keeps the words
    /// that give no count, and no poll of the run asks again.
    pub(crate) fn runs_catch_up(&mut self) -> Vec<Effect> {
        if self.runs_inflight || !self.runs_behind_view() {
            return vec![];
        }
        let Some(stop) = self
            .cached
            .as_ref()
            .and_then(|v| Some((v.run_id.clone(), v.status?)))
        else {
            return vec![];
        };
        if self.runs_caught_up.as_ref() == Some(&stop) {
            return vec![];
        }
        self.runs_caught_up = Some(stop);
        self.runs_inflight = true;
        vec![Effect::RefreshRuns(Refresh::Timer)]
    }

    /// The run on screen as `R` takes it: its status word (`paused` or `stalled`) and how many runs the plan of `R` over the
    /// held Runs list resumes, this run among them. `None` when `R` does not resume this run: it did not end paused or stalled, or the
    /// plan leaves it out (a run that a later run continues, or whose row says that nothing can be resumed), so no line promises that
    /// `R` resumes it. With no list read (a chat opened without the Runs screen), or with a list that is older than the run's events
    /// ([`App::runs_behind_view`]), the command reads the list itself: the word stands and the count is `None`.
    fn resume_scope(&self) -> Option<(&'static str, Option<usize>)> {
        use harness_protocol::goal::GoalStatus;
        let v = self.cached.as_ref()?;
        let word = match v.status? {
            GoalStatus::Paused => "paused",
            GoalStatus::Stalled => "stalled",
            _ => return None,
        };
        if self.runs.is_empty() || self.runs_behind_view() || !self.runs_whole() {
            return Some((word, None));
        }
        let plan = self.resume_plan();
        plan.resume
            .contains(&v.run_id)
            .then_some((word, Some(plan.resume.len())))
    }

    /// The status word of a run on screen that `R` resumes, and what `R` resumes, for the sentences of that screen. `R` is the
    /// key of `/resume --all`: it resumes every paused and stalled run of the list that no later run continues, never the run on
    /// screen alone, and each resume starts a billable run. So the sentences say `R resumes it` only when this run is the only one the
    /// plan takes, `R resumes <n> runs` when it takes more, and `R resumes all` when no list has been read and nothing can be counted;
    /// the preview of the first `R` then names the runs before anything starts. A count of four digits or more reads `all` too
    /// ([`RESUME_COUNT_MOST`]): the title of the box has room for three at 80 columns, and a longer title is cut without a mark.
    pub(crate) fn resume_words(&self) -> Option<(&'static str, String)> {
        let (word, count) = self.resume_scope()?;
        let object = match count {
            Some(n) if n <= 1 => "it".to_string(),
            Some(n) if n <= RESUME_COUNT_MOST => format!("{n} runs"),
            _ => "all".to_string(),
        };
        Some((word, object))
    }

    /// The label of `R` on the key lines of a paused or stalled run that `R` resumes: `R resume` when this run is the only one
    /// the plan takes, `R resume all` when it takes more or no list has been read. The key lines have no room for the count; the title
    /// of the box and the preview of the first `R` give it.
    pub(crate) fn resume_label(&self) -> Option<&'static str> {
        Some(match self.resume_scope()?.1 {
            Some(n) if n <= 1 => "R resume",
            _ => "R resume all",
        })
    }

    /// What `c` says on a run that has ended: its status, that there is nothing to cancel, and the key that does something
    /// for it: `r` retries a blocked run, `R` resumes a paused or stalled one, with what `R` resumes ([`App::resume_words`]). The notice
    /// is one row: a sentence that a long count makes wider than [`NOTICE_COLUMNS`] takes its short form.
    pub(crate) fn ended_words(&self) -> String {
        use harness_protocol::goal::GoalStatus;
        if self.run_is_blocked() {
            return retry::ENDED.to_string();
        }
        if let Some((word, object)) = self.resume_words() {
            let whole = format!(
                "This run already ended ({word}): there is nothing to cancel. R resumes {object}."
            );
            if whole.chars().count() <= NOTICE_COLUMNS {
                return whole;
            }
            return format!("This run ended {word}: nothing to cancel. R resumes {object}.");
        }
        let status = match self.cached.as_ref().and_then(|v| v.status) {
            Some(GoalStatus::Complete) => "complete",
            Some(GoalStatus::Paused) => "paused",
            Some(GoalStatus::Stalled) => "stalled",
            Some(GoalStatus::Cleared) => "cleared",
            _ => "ended",
        };
        format!("This run already ended ({status}): there is nothing to cancel.")
    }

    /// Shows the offer to start the blocked run again and waits for the second Enter (typing mode) or the second `r` (browse mode): what
    /// starts, the blocked run's target when its detail has arrived, and that the text in the box is kept and not sent. Nothing starts here.
    pub(crate) fn retry_offer(&mut self) -> Vec<Effect> {
        let run = self.focused_run().unwrap_or_default().to_string();
        // Issue 1157: the service refuses the retry of a run started with files ham uploaded (`uploads-not-carried`), so the app says so in
        // place of the offer and starts nothing. The run's detail says it, or else its row of the list.
        let uploads = self
            .detail
            .as_ref()
            .filter(|d| d.summary.run_id == run)
            .and_then(|d| d.summary.uploads)
            .or_else(|| {
                self.runs
                    .iter()
                    .find(|r| r.run_id == run)
                    .and_then(|r| r.uploads)
            });
        if uploads.is_some_and(|n| n > 0) {
            self.panel = Some(Panel::not_run(
                "Nothing was sent",
                &ham_core::attachments::uploads_not_carried(&run, true, None),
            ));
            return vec![];
        }
        let target = self
            .detail
            .as_ref()
            .map(|d| ham_core::run_index::target_text(&d.summary.target));
        let has_text = self.chat_text().is_some_and(|t| !t.trim().is_empty());
        self.panel = Some(
            Panel::offer(
                retry::CONFIRM_TITLE,
                &retry::confirmation_for(
                    // The retry starts the blocked run's request again: the new run is on that run's engine.
                    Some(self.run_engine().id),
                    &run,
                    target.as_deref(),
                    has_text,
                    self.view().and_then(|v| v.saved).as_ref(),
                ),
            )
            .asking(),
        );
        self.send.confirm = Some(Confirm::Retry {
            shown_ms: self.key_ms,
        });
        self.asked();
        vec![]
    }

    /// `/retry`: the offer on a blocked run, the words of the refusal on any other. The line was sent, so the box is emptied.
    pub(crate) fn retry_word(&mut self, args: &[String]) -> Vec<Effect> {
        self.clear_chat();
        if !args.is_empty() {
            self.panel = Some(Panel::not_run(
                "ham /retry",
                "usage: /retry\n/retry starts the blocked run on screen again with the request it was started with.",
            ));
            return vec![];
        }
        if !self.run_is_blocked() {
            self.panel = Some(Panel::not_run("Nothing was sent", retry::NOT_BLOCKED));
            return vec![];
        }
        self.retry_offer()
    }

    /// `r` in browse mode (the key table's `Action::Retry`): the offer on a blocked run; on any other run `r` opens the Runs list, as it did.
    pub(crate) fn retry_action(&mut self) -> Vec<Effect> {
        if self.run_is_blocked() {
            return self.retry_offer();
        }
        self.screen = Screen::Runs;
        vec![Effect::LoadRuns]
    }

    /// A key while the offer waits. Enter (either mode) or `r` (browse mode) 300 ms or more after the offer started the retry; an earlier one
    /// is ignored and the offer stays. Esc withdraws it and the text stays. Any other key withdraws it and is the screen's own, except the
    /// keys that scroll a panel: the offer wraps its sentences, so a short screen shows a part of it, and PgUp and PgDn (in browse
    /// mode the arrow keys too; in typing mode they are the box's) bring the rest into view. Where the whole offer fits they do nothing and
    /// the offer stays.
    fn retry_confirm_key(
        &mut self,
        key: &KeyEvent,
        shown_ms: u64,
        browse: bool,
    ) -> Option<Vec<Effect>> {
        let scrolls = match key.code {
            KeyCode::PageUp | KeyCode::PageDown => true,
            KeyCode::Up | KeyCode::Down => browse,
            _ => false,
        };
        if scrolls && key.modifiers.is_empty() {
            if self.panel.as_ref().is_some_and(Panel::overflows) {
                return self.panel_key(key);
            }
            return Some(vec![]);
        }
        // A billable start needs the plain Enter: Shift-Enter (a new line) and Alt-Enter (the literal send) are keys of the box. In browse mode
        // Esc and `r` arriving together read as Alt-`r`, which is `r`.
        let confirms = match key.code {
            KeyCode::Enter => key.modifiers.is_empty(),
            KeyCode::Char('r') => {
                browse && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::ALT)
            }
            _ => false,
        };
        if confirms {
            if !self.calm || self.key_ms.saturating_sub(shown_ms) < CONFIRM_DELAY_MS {
                return Some(vec![]);
            }
            return Some(self.retry_start());
        }
        self.send.confirm = None;
        self.panel = None;
        (key.code == KeyCode::Esc).then(Vec::new)
    }

    /// The second Enter or `r`: the run is checked once more (it may have changed under the offer), and the service is asked to start it.
    fn retry_start(&mut self) -> Vec<Effect> {
        self.send.confirm = None;
        self.panel = None;
        if !self.run_is_blocked() {
            self.say("the run changed while you looked: it is not blocked now; nothing started");
            return vec![];
        }
        if self.send.retrying {
            self.say("the retry is being started: wait for the answer");
            return vec![];
        }
        self.send.retrying = true;
        self.say("starting the retry");
        let run_id = self.focused_run().unwrap_or_default().to_string();
        vec![Effect::Ext(Job::RetryRun { run_id })]
    }

    /// The answer to the retry. The new run opens when the blocked run is still on screen, with the text that was never sent in its box; a
    /// refusal leaves the run, the text and the service's words in a notice.
    fn retry_done(&mut self, blocked: &str, result: Result<String, String>) -> Vec<Effect> {
        // The call is over whatever is on screen now; the flag only stops a second press while it is out.
        self.send.retrying = false;
        match result {
            Ok(new_run) => {
                self.start_refusals.remove(blocked);
                if self.focused_run() != Some(blocked) {
                    self.say(&retry::started(blocked, &new_run, false));
                    return vec![];
                }
                let text = self.expanded_chat_text().unwrap_or_default();
                let kept = !text.trim().is_empty();
                // The service starts the blocked run's request again, so the new run is on its engine, when the screen knows it.
                if let Some(engine) = self.focused_engine() {
                    self.engine_started_as(&new_run, engine);
                }
                let effects = self.open_run(&new_run);
                if kept {
                    self.set_chat_text(&text);
                }
                self.say(&retry::started_here(blocked, kept));
                effects
            }
            Err(why) => {
                // The blocked run keeps the whole reason as a card; its screen says so in one row.
                let why = ham_core::sanitize::sanitize_line(&why);
                let here = self.focused_run() == Some(blocked);
                self.start_refused(blocked, Refused::Retry, vec![why.clone()], &why, here);
                vec![]
            }
        }
    }
}
