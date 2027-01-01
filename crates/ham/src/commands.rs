//! The commands beyond start, watch, pull, link, runs and doctor: `cancel` and `pr`, and the four that answer a run's "Cline
//! needs you" question: `say`, `new-session`, `try-model` and `finish`. Each writes a plain form or, with `--json`, one JSON
//! line; exit 0 on success, 1 on an error (the API's reason on stderr, prefixed `ham: `). API strings are sanitized before they are
//! written. Each writes to an [`Output`] (the shell's live one, or a captured one for the chat box) and returns the exit code.

use crate::api::Api;
use crate::api::ApiError;
use crate::http::ControlPlane;
use crate::json_error::JsonError;
use crate::message_routes::mint_message_id;
use crate::output::Output;
use ham_core::exit::ERROR;
use ham_core::input::{
    InputOutcome, InputRequest, InputView, REACHED_NO_SESSION, WAITING_FOR_SESSION, check_text_for,
    ignored_phrase, no_session_planned, outcome_phrase, resolve_offered, way_on_ended,
};
use ham_core::lost_session::{DELIVERS_NOTHING, THEN_END};
use ham_core::models::{self, Catalog};
use ham_core::render::model_name;
use ham_core::sanitize::sanitize_line;
use ham_core::saved_copy::{ClearedCopy, cleared_work};
use ham_core::session_end::{TEST_REPORT_ANSWER, TEST_REPORT_WORDS};
use ham_core::state::{RunState, RunView};
use harness_protocol::api::v1::{InputAccepted, InputAnswer};
use harness_protocol::direct::{
    DIRECT_AGENT_ID, InstructAction, PROGRESS_INPUT_CLOSED, PROGRESS_INPUT_IGNORED,
    PROGRESS_INPUT_RECEIVED,
};
use harness_protocol::direct_input::{
    AnswerState, CLOSED_SESSION_ENDED, CLOSED_SESSION_LOST, NeedsInputModel,
};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::goal::GoalStatus;
use harness_protocol::messages::{MessageMode, SendMessageRequest};
use harness_protocol::store::event_shard;
use harness_protocol::target::RunTarget;
use serde_json::json;
use std::time::Duration;
use tokio::time::Instant;

/// An error: `ham: <msg>` on standard error and exit 1; under `--json` also the object of [`crate::json_error`] with the code `error`
/// (issue 1367).
fn fail(out: &Output, msg: impl std::fmt::Display) -> i32 {
    fail_with(out, JsonError::error(sanitize_line(&msg.to_string())), msg)
}

/// A refusal that the command's JSON answer already carries (the result of a tag edit with its `status`): `ham: <msg>` on standard error
/// and exit 1, and no second object on standard output.
fn fail_answered(out: &Output, msg: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {}", sanitize_line(&msg.to_string())));
    ERROR
}

/// [`fail`] whose object under `--json` is `json`.
fn fail_with(out: &Output, json: JsonError, msg: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {}", sanitize_line(&msg.to_string())));
    crate::json_error::write(out, &json);
    ERROR
}

/// [`fail`] of a call that failed with `e`: under `--json` the object carries the stage's code and status when the stage answered.
fn fail_call(out: &Output, e: &ApiError, msg: impl std::fmt::Display) -> i32 {
    let words = sanitize_line(&msg.to_string());
    fail_with(out, JsonError::refused(e, &words), words)
}

fn word<T: serde::Serialize>(t: &T) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// What the service says about the saved copy of a run that was just cleared: one request to the snapshot route, which writes
/// nothing. The link in its answer is dropped unread.
async fn cleared_copy<P: ControlPlane>(api: &Api<P>, run_id: &str) -> ClearedCopy {
    match api.snapshot_download(run_id).await {
        Ok(d) => ClearedCopy::Saved { at: d.taken_at },
        Err(ApiError::Http { status: 404, error }) if error.code == "no-snapshot" => {
            ClearedCopy::None
        }
        Err(_) => ClearedCopy::Unknown,
    }
}

/// `ham tag <runId> <tag>...` (issue 1315): one edit of the person's tags on one run, through the route `/tag` uses (`POST /v1/tags/edit`,
/// [`Api::edit_tags`]); with several backends the plane sends it to the backend that holds the run. The words were read and checked by the
/// parser with the rules of `/tag`. It prints the run's tags after the edit as `/tag` says them (`tags now: ...`, `no change · tags now: ...`),
/// after the run id, and with `--json` the result of the edit. The exit code is 0 when the edit is stored or changed nothing, and 1 when the
/// stage refuses it: the rule of an invalid edit, a run it does not hold, a conflict, a stage without the route ([`crate::api::tags_failure`]).
/// With several backends a run that none of them holds is `run not found` with the plane's words ([`crate::api::run_on_no_backend`]).
pub async fn cmd_tag<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    add: &[String],
    remove: &[String],
    json: bool,
    out: &Output,
) -> i32 {
    use ham_core::runtag::wire::{EditStatus, TagEdit, TagEditRequest};
    let req = TagEditRequest {
        edits: vec![TagEdit {
            run_id: run_id.to_string(),
            add: add.to_vec(),
            remove: remove.to_vec(),
        }],
    };
    let id = sanitize_line(run_id);
    let answer = match api.edit_tags(&req).await {
        Ok(a) => a,
        // Review of issue 1315: with several backends a run that no backend holds is a 404 of the plane, which names the backends it asked;
        // it is a run not found, never a stage without the route.
        Err(e) => {
            return match crate::api::run_on_no_backend(&e, run_id) {
                Some(words) => fail_call(out, &e, format!("tag {id}: run not found: {words}")),
                None => {
                    let words = format!("tag {id}: {}", crate::api::tags_failure(&e));
                    let json = if crate::api::tags_route_missing(&e) {
                        JsonError::predates_route(&e, sanitize_line(&words))
                    } else {
                        JsonError::refused_as(&e, sanitize_line(&words))
                    };
                    fail_with(out, json, words)
                }
            };
        }
    };
    let Some(result) = answer.results.into_iter().find(|r| r.run_id == run_id) else {
        return fail(
            out,
            format!("tag {id}: the service answered without a result for this run"),
        );
    };
    if json {
        out.out_line(json!(result));
    }
    match result.status {
        EditStatus::Ok | EditStatus::Unchanged => {
            if !json {
                let now = if result.tags.is_empty() {
                    "none".to_string()
                } else {
                    result
                        .tags
                        .iter()
                        .map(|t| sanitize_line(t))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                let said = if result.status == EditStatus::Unchanged {
                    format!("no change \u{b7} tags now: {now}")
                } else {
                    format!("tags now: {now}")
                };
                out.out_line(format!("{id}  {said}"));
            }
            0
        }
        EditStatus::Invalid => {
            let why = result.message.unwrap_or_default();
            let why = if why.trim().is_empty() {
                "the service refused the tags".to_string()
            } else {
                why
            };
            fail_answered(out, format!("tag {id}: nothing was changed: {why}"))
        }
        // Issue 1367: with `--json` the result line above is the answer, with its `status`; no error object follows it.
        EditStatus::NotFound => fail_answered(
            out,
            format!("tag {id}: run not found: the service has no run with this id for you"),
        ),
        EditStatus::Conflict => fail_answered(
            out,
            format!("tag {id}: the tags changed while the edit was sent: try again"),
        ),
    }
}

/// `ham cancel <runId> [--discard]`: on the direct stage Cline is asked to stop and the work is kept. The exit code is 0 when the stage
/// accepted the cancel, whatever the run's status then is: 15 is the code of a start command or a `ham watch` that follows a cleared run.
/// The service records a cancel that keeps the work and answers what it recorded; the lines after the status line say it
/// (`ham_core::cancel_note::CancelNote::answer_lines`): the cancel stands whatever the run's session does, when a silent session is
/// called lost at the latest, and the command that downloads the newest saved copy. `--json` carries the record as `cancel`. An answer
/// without one (a service that predates it, a run that was cleared) prints the status line alone. `--discard` is the explicit clear:
/// the run is stopped now and delivers nothing, and the lines are the ones of a cleared run.
pub async fn cmd_cancel<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    discard: bool,
    json: bool,
    out: &Output,
) -> i32 {
    // Row R43: whether the cancel ended the waiting run of a series, which ends the series. Before the cancel the run must be the waiting run
    // of a series (`repeats_words`: active, held, with a schedule); after it, a read must find it cleared and still holding its condition (only
    // the write that launches a run takes it off): a run the hold launched between the first read and the cancel has held the next run, so its
    // cancel stops no series. A read that fails leaves the series unnamed.
    let waiting = api
        .get_run(run_id)
        .await
        .is_ok_and(|d| ham_core::series::repeats_words(&d.summary).is_some());
    match api.cancel_run_with(run_id, discard).await {
        Ok(r) => {
            let series = waiting
                && r.status == GoalStatus::Cleared
                && api.get_run(run_id).await.is_ok_and(|d| {
                    d.summary.status == GoalStatus::Cleared && d.summary.start_when.is_some()
                });
            cancel_answer(api, &r, series, json, out).await;
            0
        }
        Err(e) => fail_call(out, &e, format!("cancel {run_id}: {e}")),
    }
}

/// What `ham cancel` prints for the answer `r`: the JSON line (with `seriesStopped: true` when `series`), or the status line and the lines
/// after it.
async fn cancel_answer<P: ControlPlane>(
    api: &Api<P>,
    r: &harness_protocol::api::v1::RunControlResponse,
    series: bool,
    json: bool,
    out: &Output,
) {
    if json {
        let mut line = json!({"runId": r.run_id, "status": r.status});
        if let Some(c) = &r.cancel {
            line["cancel"] = json!(c);
        }
        // Row R43 (review): the cancel ended the waiting run of a series, and with it the series.
        if series {
            line["seriesStopped"] = json!(true);
        }
        out.out_line(line);
        return;
    }
    out.out_line(format!(
        "run {} {}",
        sanitize_line(&r.run_id),
        word(&r.status)
    ));
    // A cleared run delivers nothing, and clearing it deletes nothing: its saved copy stays. The line names the
    // snapshot command for a copy the service answers for, and says that there is nothing to download for a run that saved none.
    if r.status == GoalStatus::Cleared {
        let copy = cleared_copy(api, &r.run_id).await;
        out.out_line(cleared_work(&r.run_id, &copy));
    }
    // Row R43: the waiting run of a series was its only held run, so its end is the end of the series.
    if series {
        out.out_line(ham_core::series::stopped_line(&r.run_id));
    }
    // What the service recorded for a cancel that keeps the work.
    if let Some(note) = r
        .cancel
        .as_ref()
        .and_then(ham_core::cancel_note::CancelNote::of)
    {
        for line in note.answer_lines(&r.run_id) {
            out.out_line(line);
        }
    }
}

/// Why a run shows no PR link, in the words that are true for the state the run is in. A run that delivered (`complete`, or
/// `paused` or `stalled` with its work delivered) on the `--s3-only` target has none by design.
/// A delivered run on a repository target delivered a zip too and opened no pull request
/// (issue 1075: it changed no file, or the push failed): the line says so, then how the run ended and the run's own detail, which names
/// the reason. When the run's target cannot be read, the line claims no design and still says how the run ended. A run that ended
/// blocked or was cleared delivered nothing and opens none: the line says so and where the saved copy of its work is, and, for a run that
/// started from another run (a follow-up or a retry, issue 1108), where that run's work is, by its status. A zip-only run that still works has
/// none by design either. Any other run may still get one.
async fn no_pr_text<P: ControlPlane>(
    api: &Api<P>,
    v: &RunView,
    run_id: &str,
    status: &str,
) -> String {
    if matches!(v.status, Some(GoalStatus::Blocked | GoalStatus::Cleared)) {
        let line = format!(
            "run {run_id} has no PR and opens none (status {status}): the run ended without a delivery. {}",
            ham_core::saved_copy::blocked_work(run_id, v.saved.as_ref())
        );
        return match api.get_run(run_id).await.map(|d| d.summary.continue_from) {
            Ok(Some(earlier)) => {
                let status = api.get_run(&earlier).await.map(|d| d.summary.status).ok();
                format!("{line} {}", earlier_run_text(&earlier, status))
            }
            _ => line,
        };
    }
    if !v.status.is_some_and(GoalStatus::is_delivered) {
        // Issue 876: a zip-only run never opens a pull request, so "yet" is untrue while it works.
        if matches!(
            api.get_run(run_id).await.map(|d| d.summary.target),
            Ok(RunTarget::S3Only)
        ) {
            return format!(
                "run {run_id} has no PR by design (status {status}): this run delivers the zip and a local git repository, with no pull request; once it has delivered, get the code with `ham pull {run_id}` (the zip) or `ham clone {run_id}` (a git repository on this machine)"
            );
        }
        return format!("run {run_id} has no PR yet (status {status})");
    }
    let get_code = format!(
        "`ham pull {run_id}` (the zip) or `ham clone {run_id}` (a git repository on this machine)"
    );
    match api.get_run(run_id).await.map(|d| d.summary.target) {
        Ok(RunTarget::S3Only) => format!(
            "run {run_id} has no PR by design (status {status}): this run's delivery is the zip and a local git repository, with no pull request; get the code with {get_code}"
        ),
        Ok(_) => format!(
            "run {run_id} has no PR (status {status}): no pull request was opened for this repository run.{} Get the code with {get_code}",
            how_it_ended(v)
        ),
        Err(_) => format!(
            "run {run_id} has no PR (status {status}).{} Get the code with {get_code}",
            how_it_ended(v)
        ),
    }
}

/// The sentence for a run that delivered nothing and started from `earlier` (issue 1108), by that run's `status`: a run that delivered has
/// its pull request and zip; a blocked or cleared one (the earlier run of a retry) has at most a saved copy; a status that could not be read
/// names both commands with "if".
fn earlier_run_text(earlier: &str, status: Option<GoalStatus>) -> String {
    let e = sanitize_line(earlier);
    match status {
        Some(s) if s.is_delivered() => format!(
            "This run started from run {e}, which delivered its work: ham pr {e} shows its pull request if it opened one, and ham pull {e} \
             downloads its zip."
        ),
        Some(GoalStatus::Blocked | GoalStatus::Cleared) => format!(
            "This run started from run {e}, which delivered nothing either: ham pull {e} --snapshot downloads its last saved copy, if it \
             saved one."
        ),
        _ => format!(
            "This run started from run {e}: ham pr {e} shows that run's pull request if it opened one, and ham pull {e} downloads its zip \
             if it delivered one."
        ),
    }
}

/// ` How the run ended: <label>.` and ` <detail>.` from the run's `run.completed` event, each a sentence of its own (the detail's
/// first letter a capital); empty for a run whose events carry no outcome.
fn how_it_ended(v: &RunView) -> String {
    let sentence = |t: &str| {
        let t = t.trim();
        if t.ends_with(['.', '!', '?']) {
            format!(" {t}")
        } else {
            format!(" {t}.")
        }
    };
    let Some(r) = &v.result else {
        return String::new();
    };
    let mut s = sentence(&format!("How the run ended: {}", r.label));
    if let Some(d) = r.detail.as_deref().filter(|d| !d.trim().is_empty()) {
        // The detail is a sentence of its own: a detail that is only its no-pull-request part begins with a small letter.
        let mut c = d.trim().chars();
        let d: String = c
            .next()
            .map(|f| f.to_uppercase().chain(c).collect())
            .unwrap_or_default();
        s.push_str(&sentence(&d));
    }
    s
}

/// `ham pr <runId>`: the PR link from the harness's delivery events (invariant 4).
pub async fn cmd_pr<P: ControlPlane>(api: &Api<P>, run_id: &str, json: bool, out: &Output) -> i32 {
    let mut state = RunState::new(run_id);
    if let Err(e) = api.poll(&mut state).await {
        return fail_call(out, &e, format!("reading events: {e}"));
    }
    let v = state.view();
    let status = v
        .status
        .map(|s| word(&s))
        .unwrap_or_else(|| "unknown".into());
    let Some(url) = v.pr_url.clone() else {
        return fail(out, no_pr_text(api, &v, run_id, &status).await);
    };
    if json {
        out.out_line(json!({"runId": run_id, "prUrl": url, "status": status}));
    } else {
        out.out_line(format!("PR {url} (run {run_id} {status})"));
    }
    0
}

/// How long a command waits for Cline's acknowledgement of an answer.
pub const ACK_WAIT: Duration = Duration::from_secs(20);
/// Issue 1375: how often `ham say` and the terminal app send an answer again while the run's events show it accepted and not taken (the control
/// path is at-least-once; the request id makes a repeat one answer). The service queues an answer again when it was handed out 12 s ago or
/// more, and a worker fetches it some seconds after it was accepted, so a repeat after 12 s comes too early. One repeat can still come too early.
pub const RESEND_EVERY: Duration = Duration::from_secs(15);
/// The pause between reads of the acknowledgement.
pub const ACK_POLL: Duration = Duration::from_secs(1);

/// What the user answers with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    /// A message into the same Cline session.
    Say(String),
    /// A fresh Cline session on the same files, with the user's words if any.
    NewSession(Option<String>),
    /// Another model (an id or an alias), with the user's words if any.
    TryModel { model: String, text: Option<String> },
    /// Finish the run with what exists.
    Finish,
}

impl Want {
    pub fn action(&self) -> InstructAction {
        match self {
            Want::Say(_) => InstructAction::ContinueWithPrompt,
            Want::NewSession(_) => InstructAction::NewSessionWithPrompt,
            Want::TryModel { .. } => InstructAction::TryModel,
            Want::Finish => InstructAction::Finish,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Want::Say(t) => Some(t),
            Want::NewSession(t) | Want::TryModel { text: t, .. } => t.as_deref(),
            Want::Finish => None,
        }
    }
}

/// The waits of an answer. The defaults are the three constants above; tests shorten them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub ack_wait: Duration,
    pub resend_after: Duration,
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ack_wait: ACK_WAIT,
            resend_after: RESEND_EVERY,
            poll: ACK_POLL,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnswerOptions {
    /// `--request <id>`: answer this question instead of the run's open one.
    pub request_id: Option<String>,
    /// `--no-wait`: return when the answer is queued.
    pub no_wait: bool,
    pub timing: Timing,
    /// Issue 1281: `ham say --model <id|alias>`: the message asks for the run's next turn to run on this model.
    pub model: Option<String>,
    /// Issue 1393: `ham say --fetch-branch <branch>`: the message brings this branch of the run's own repository into the session.
    pub fetch_branch: Option<String>,
    /// Issue 1354: `ham say --check-result <file>`: the file whose check result the message carries.
    pub check_result: Option<String>,
}

/// Why an answer was not sent or not accepted.
#[derive(Debug)]
pub enum AnswerError {
    /// The run's events could not be read.
    Read(ApiError),
    /// The run has no open question; the sentence says what happened to the last one.
    NotWaiting(String),
    /// The answer cannot be right for this question (not offered, a bad message, a model the run cannot switch to).
    Refused(String),
    /// The control plane refused the answer or failed; the server's own words.
    Api(ApiError),
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnswerError::Read(e) => write!(f, "reading events: {e}"),
            AnswerError::NotWaiting(s) | AnswerError::Refused(s) => f.write_str(s),
            AnswerError::Api(ApiError::Http { error, .. }) => f.write_str(&error.message),
            AnswerError::Api(e) => write!(f, "{e}"),
        }
    }
}

/// What came back after the answer was queued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ack {
    /// `input-received`: Cline took it. `text_bytes` is the length of the user's text (0 for none).
    Received { text_bytes: u64 },
    /// `input-ignored`: Cline did not take it; `why` is the event's code.
    Ignored { why: String },
    /// `input-closed` before any `input-received`: the question ended without taking the answer.
    Closed { how: String },
    /// Nothing came within [`ACK_WAIT`], and the run's events do not say where the answer is (an earlier stage or worker).
    Unacknowledged,
    /// Issue 1375: nothing acknowledged it within [`ACK_WAIT`], and the run's events say where it is: waiting for the session to take it, taken
    /// by the session, or the run ended before a session took it.
    At(AnswerState),
    /// Issue 1375: the run's events hold no new acknowledgement and say that the question is over: how it closed, what follows a lost session,
    /// and the words of every reader. `used`: the answer was used (the same answer sent again). `taken`: the session had it.
    Over {
        how: String,
        then: Option<String>,
        phrase: String,
        used: bool,
        taken: bool,
    },
    /// `--no-wait`.
    NotWaited,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answered {
    /// The id of the engine the run is on (an id of `ham_core::engines`), for the words that name it.
    pub engine: String,
    pub run_id: String,
    pub request_id: String,
    pub action: InstructAction,
    /// The route id of a model switch.
    pub model: Option<String>,
    /// `queued`, `already-queued` or `re-queued`: the server's word.
    pub state: String,
    pub ack: Ack,
}

pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn action_word(a: InstructAction) -> &'static str {
    match a {
        InstructAction::ContinueWithPrompt => "continue_with_prompt",
        InstructAction::NewSessionWithPrompt => "new_session_with_prompt",
        InstructAction::TryModel => "try_model",
        InstructAction::Finish => "finish",
    }
}

fn action_name(a: InstructAction) -> &'static str {
    match a {
        InstructAction::ContinueWithPrompt => "a message to the same session",
        InstructAction::NewSessionWithPrompt => "a fresh session",
        InstructAction::TryModel => "another model",
        InstructAction::Finish => "finish",
    }
}

/// The sentence for a run that waits for nobody: what became of its last question, if it had one. Issue 1375: when no session can take an
/// answer any more (the run has ended, its session was lost and the run ends with it, or it makes only its test report) the sentence names
/// the way on.
fn not_waiting(v: &RunView) -> String {
    let id = sanitize_line(&v.run_id);
    match v.input.history.last() {
        last if v.makes_test_report() => {
            let last = last.filter(|h| h.closed).map_or_else(String::new, |h| {
                format!(" Its last question was {}.", h.phrase)
            });
            format!("run {id} is not waiting for you: {TEST_REPORT_ANSWER}.{last}")
        }
        // The run ends also when the question's own session was followed by another one (then its words do not say so).
        Some(last)
            if !v.has_ended()
                && (last.then.as_deref() == Some(THEN_END)
                    || (session_over(&last.how) && v.run_ends())) =>
        {
            let nothing = v
                .lost
                .last()
                .is_some_and(|l| l.delivers.as_deref() == Some(DELIVERS_NOTHING));
            format!(
                "run {id} is not waiting for you: {}. Its last question was {}.",
                no_session_planned(&id, v.cancel.is_some(), nothing),
                last.phrase
            )
        }
        Some(last) => {
            let way = v
                .status
                .filter(|s| *s != GoalStatus::Active)
                .map(|s| format!(" {}.", way_on_ended(&id, s)))
                .unwrap_or_default();
            format!(
                "run {id} is not waiting for you. Its last question was {}.{way}",
                last.phrase
            )
        }
        None => format!(
            "run {id} is not waiting for you. {} has not asked it a question.",
            ham_core::engines::of_view(v).name
        ),
    }
}

fn not_offered(q: &InputRequest, a: InstructAction) -> String {
    let offered: Vec<&str> = q
        .options
        .iter()
        .filter(|o| q.offers(**o))
        .map(|o| action_name(*o))
        .collect();
    let why = if !q.can_continue
        && matches!(
            a,
            InstructAction::ContinueWithPrompt | InstructAction::TryModel
        ) {
        format!("its {} session cannot take another prompt", q.engine)
    } else {
        "this question does not offer it".to_string()
    };
    format!(
        "cannot answer with {}: {why}. It offers: {}",
        action_name(a),
        if offered.is_empty() {
            "nothing".to_string()
        } else {
            offered.join("; ")
        }
    )
}

/// The acknowledgement of `request_id` among `events` (the `input-received`, `input-ignored` and `input-closed` events of the direct
/// agent), whatever order the page lists them in: an `input-received` wins over an `input-ignored`, which wins over an `input-closed`.
///
/// Ids are read in order, but two events of one moment can come in either order (a finish is received and then its question closed
/// in the same millisecond; a page that listed the close first made the command exit 1 for a finish that
/// had been taken). A close with no receipt is still the end of the question without the answer, and stays an error.
fn find_ack(events: &[Envelope], request_id: &str) -> Option<Ack> {
    let mut ignored = None;
    let mut closed = None;
    for e in events {
        if e.event_type != EventType::TurnProgress {
            continue;
        }
        let Payload::Inline { value } = &e.payload else {
            continue;
        };
        if value.get("requestId").and_then(|v| v.as_str()) != Some(request_id) {
            continue;
        }
        let str_of = |k: &str| value.get(k).and_then(|v| v.as_str()).map(sanitize_line);
        match value.get("kind").and_then(|v| v.as_str()) {
            Some(PROGRESS_INPUT_RECEIVED) => {
                return Some(Ack::Received {
                    text_bytes: value.get("textBytes").and_then(|v| v.as_u64()).unwrap_or(0),
                });
            }
            Some(PROGRESS_INPUT_IGNORED) => {
                ignored.get_or_insert_with(|| Ack::Ignored {
                    why: str_of("why").unwrap_or_default(),
                });
            }
            Some(PROGRESS_INPUT_CLOSED) => {
                closed.get_or_insert_with(|| Ack::Closed {
                    how: str_of("how").unwrap_or_default(),
                });
            }
            _ => {}
        }
    }
    ignored.or(closed)
}

/// Issue 1375: where the answer to `request_id` is, when the run's events say it; `None` for a stage or a worker that does not.
fn answer_state(state: &RunState, request_id: &str) -> Option<Ack> {
    let view = state.view_at(Some(now_unix()));
    let answered = view
        .input
        .history
        .iter()
        .rev()
        .find(|h| h.request_id == request_id)?;
    let answer = answered.answer.as_ref()?;
    let at = answer.state;
    // Once the run is over, an answer that no session took reads as one that reached no session.
    let over = session_over(&answered.how) && view.has_ended();
    let reached_none = at == AnswerState::NotTaken && (answered.how == "ended" || over);
    let used = answered.used();
    // Issue 1519: the session said that it does not use the answer, and its question is still open.
    if let Some(why) = answer.ignored.as_ref().filter(|_| !answered.closed) {
        return Some(Ack::Ignored { why: why.clone() });
    }
    if used || (answered.unused_answer && !reached_none) {
        return Some(Ack::Over {
            used,
            taken: at == AnswerState::Taken
                && answer.ignored.is_none()
                && ["ended", CLOSED_SESSION_ENDED].contains(&answered.how.as_str()),
            how: answered.how.clone(),
            then: answered.then.clone(),
            phrase: answered.phrase.clone(),
        });
    }
    (at != AnswerState::Answered).then_some(Ack::At(at))
}

/// Whether the question closed because its session is over.
fn session_over(how: &str) -> bool {
    [CLOSED_SESSION_LOST, CLOSED_SESSION_ENDED].contains(&how)
}

/// Issue 1375: whether an answer that waits is sent again, by the run's events: each time while they show it accepted and not taken, once
/// ([`Repeat::Once`]) when nothing will say that a session took it (an earlier stage or worker), and not at all once a session has it or its
/// question closed. The one rule of `ham say` and of the terminal app, but for a typed answer of the app that the service has not confirmed
/// (issue 1519), which goes out until the service replies; on a stage that writes no word of an accepted answer the question stays
/// open, where the app gives its keys back and only `ham say` sends the answer once more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Repeat {
    Again,
    Once,
    No,
}

/// [`Repeat`] for the answer to `request_id` in this view.
pub(crate) fn repeat_of(view: &RunView, request_id: &str) -> Repeat {
    if let Some(h) = view.input.answered().filter(|h| h.request_id == request_id) {
        return match h.answer.as_ref().map(|a| a.state) {
            Some(AnswerState::Waiting) => Repeat::Again,
            Some(AnswerState::Answered) => Repeat::Once,
            _ => Repeat::No,
        };
    }
    // A stage that writes no word of an accepted answer leaves the question open.
    let open = view.input.waiting();
    if open.is_some_and(|q| q.request_id == request_id) {
        Repeat::Once
    } else {
        Repeat::No
    }
}

/// Whether the service refused an answer, so that sending it again changes nothing. A throttle does not, and neither does a 401 or a 403:
/// it is about who calls (the gateway's refusal of the sign-in, or a request without a caller) and not about the answer, which works once the
/// person has signed in again. Every other failure leaves open whether
/// the answer was stored.
pub(crate) fn refused_for_good(status: Option<u16>) -> bool {
    status.is_some_and(|s| (400..500).contains(&s) && ![401, 403, 429].contains(&s))
}

/// Reads the direct agent's shard after `after` until Cline acknowledges `answer`, sending it again every `resend_after` by the rule of
/// [`Repeat`]: the run is read before each repeat, and nothing is sent from a read that failed.
async fn wait_for_ack<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    answer: &InputAnswer,
    after: &str,
    timing: &Timing,
    state: &mut RunState,
) -> Ack {
    let shard = event_shard(Authority::Agent, Some(DIRECT_AGENT_ID));
    let started = Instant::now();
    let mut sent_at = started;
    let mut settled = false;
    loop {
        // A failed read is tried again until the bound; the answer is already queued.
        if let Ok(page) = api.events(run_id, shard, Some(after)).await
            && let Some(ack) = find_ack(&page.events, &answer.request_id)
        {
            return ack;
        }
        let elapsed = started.elapsed();
        if elapsed >= timing.ack_wait {
            return Ack::Unacknowledged;
        }
        if !settled && sent_at.elapsed() >= timing.resend_after && api.poll(state).await.is_ok() {
            let repeat = repeat_of(&state.view_at(Some(now_unix())), &answer.request_id);
            if repeat == Repeat::No {
                settled = true;
            } else {
                sent_at = Instant::now();
                // The same answer again is one answer (the request id is the nonce); a refusal here changes nothing the reads will not show.
                settled = match api.answer_input(run_id, answer).await {
                    Ok(_) => repeat == Repeat::Once,
                    Err(e) => refused_for_good(e.status()),
                };
            }
        }
        tokio::time::sleep(timing.poll.min(timing.ack_wait.saturating_sub(elapsed))).await;
    }
}

/// The full id of the model `want` names: of the routes `offered` by the question, else of the model list.
fn asked_model(want: &Want, offered: Option<&[NeedsInputModel]>) -> Result<Option<String>, String> {
    let Want::TryModel { model, .. } = want else {
        return Ok(None);
    };
    Ok(Some(match offered {
        Some(models) => resolve_offered(model, models)?.id.clone(),
        None => models::builtin()
            .find(model)
            .map_or_else(|| model.trim().to_string(), |m| m.id.clone()),
    }))
}

/// Issue 1502: why the run cannot switch to the model that `typed` names, on any of its routes ([`RunView::switch_refusal`]). `None` for a model that the
/// question offers (`offered`): it is a route of the run, whatever `catalog` says.
fn no_route(
    catalog: &Catalog,
    view: &RunView,
    typed: &str,
    offered: Option<&[NeedsInputModel]>,
) -> Option<String> {
    if offered.is_some_and(|m| resolve_offered(typed, m).is_ok()) {
        return None;
    }
    let list = models::builtin();
    let row = list.find(typed).or_else(|| list.find_route(typed.trim()))?;
    let others = row.alternate_routes.iter().map(|a| &a.id);
    let refused: Option<Vec<String>> = std::iter::once(&row.id)
        .chain(others)
        .map(|id| view.switch_refusal(catalog, id))
        .collect();
    refused?.into_iter().next()
}

/// `request` asking for `model` (`--model`), or the words that refuse it before anything is sent: a name the model list does not know, or (issue 1502) a
/// model with no record in the Region of the run.
fn on_model(
    catalog: &Catalog,
    view: &RunView,
    request: SendMessageRequest,
    model: Option<&str>,
) -> Result<SendMessageRequest, String> {
    let Some(model) = model else {
        return Ok(request);
    };
    let request = ham_core::messages::with_model(request, model)
        .map_err(|e| format!("{e}; the message was not sent"))?;
    let refused = request.model.as_deref();
    match refused.and_then(|id| view.switch_refusal(catalog, id)) {
        Some(why) => Err(why),
        None => Ok(request),
    }
}

/// Answers the run's open question with `want`: finds the question from the run's events, checks the answer against what the question
/// offers, sends it, and (unless `--no-wait`) waits for Cline's acknowledgement.
pub async fn answer<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    want: &Want,
    opts: &AnswerOptions,
) -> Result<Answered, AnswerError> {
    let action = want.action();
    let mut state = RunState::new(run_id);
    api.poll(&mut state).await.map_err(AnswerError::Read)?;
    let view = state.view_at(Some(now_unix()));
    // A message is required for `say`; the other actions take one only if given. The text is checked after the one read of the run and
    // before anything is sent, so that its refusal names the engine the run is on.
    if let Some(t) = want
        .text()
        .filter(|t| matches!(want, Want::Say(_)) || !t.trim().is_empty())
    {
        check_text_for(Some(ham_core::engines::of_view(&view).id), t)
            .map_err(AnswerError::Refused)?;
    }
    let open = view.input.waiting();
    // Issue 1375: the same kind of answer to a question whose answer no session is known to have goes to the service again: the same answer is one
    // answer, which the service queues again when the session lost it, and another one is refused with the words of the state.
    let again = || {
        view.input
            .answered()
            .filter(|h| h.how == format!("answered:{}", action_word(action)))
            .filter(|h| {
                h.answer
                    .as_ref()
                    .is_some_and(|a| a.state != AnswerState::Taken)
            })
            .map(|h| h.request_id.clone())
    };
    let request_id = match (&opts.request_id, open) {
        (Some(id), _) => id.clone(),
        (None, Some(q)) => q.request_id.clone(),
        (None, None) => again().ok_or_else(|| AnswerError::NotWaiting(not_waiting(&view)))?,
    };
    let question = open.filter(|q| q.request_id == request_id);
    // The routes of the question, also of one that has an answer already: a repeated switch must name the route the first one named.
    let offered = question.map(|q| &q.models).or_else(|| {
        view.input
            .answered()
            .filter(|h| h.request_id == request_id)
            .map(|h| &h.models)
    });
    let offered = offered.map(Vec::as_slice);
    if let Want::TryModel { model, .. } = want
        && let Some(why) = no_route(models::builtin_catalog(), &view, model, offered)
    {
        return Err(AnswerError::Refused(why));
    }
    if let Some(q) = question
        && !q.offers(action)
    {
        return Err(AnswerError::Refused(not_offered(q, action)));
    }
    let model = asked_model(want, offered).map_err(AnswerError::Refused)?;
    let answer = InputAnswer {
        request_id: request_id.clone(),
        action,
        text: want
            .text()
            .filter(|t| !t.trim().is_empty())
            .map(str::to_string),
        model: model.clone(),
    };
    // Only events after everything read so far can acknowledge this answer (an older `input-ignored` of the same question is not it).
    // The direct agent's events share one clock (agentd's), so its own newest event is the safe mark; another writer's clock may differ.
    let after = state
        .accepted()
        .filter(|e| {
            e.agent_id.as_deref() == Some(DIRECT_AGENT_ID) && e.authority == Authority::Agent
        })
        .map(|e| e.event_id.clone())
        .max()
        .unwrap_or_else(|| request_id.clone());
    let InputAccepted { state: queued, .. } = api
        .answer_input(run_id, &answer)
        .await
        .map_err(AnswerError::Api)?;
    let ack = if opts.no_wait {
        Ack::NotWaited
    } else {
        match wait_for_ack(api, run_id, &answer, &after, &opts.timing, &mut state).await {
            Ack::Unacknowledged => {
                // Issue 1375: where the answer is, by the run's own events. A read that fails leaves the words of before.
                let _ = api.poll(&mut state).await;
                answer_state(&state, &request_id).unwrap_or(Ack::Unacknowledged)
            }
            ack => ack,
        }
    };
    Ok(Answered {
        engine: ham_core::engines::of_view(&view).id.to_string(),
        run_id: run_id.to_string(),
        request_id,
        action,
        model,
        state: queued,
        ack,
    })
}

/// The text, then the exit code, of an answered command: success on stdout, anything else on stderr.
pub fn answered_text(a: &Answered) -> (String, i32) {
    let model = a.model.as_deref().map(model_name);
    let who = ham_core::engines::find(&a.engine)
        .unwrap_or_else(ham_core::engines::default_engine)
        .name;
    match &a.ack {
        Ack::Received { text_bytes } => (
            match a.action {
                InstructAction::ContinueWithPrompt => {
                    format!("{who} took your message (same session).")
                }
                InstructAction::NewSessionWithPrompt => {
                    format!("{who} took your request: a fresh session starts on the same files.")
                }
                InstructAction::TryModel => format!(
                    "Switched to {}. {who} took {}.",
                    model.as_deref().unwrap_or("the other model"),
                    if *text_bytes > 0 {
                        "your message"
                    } else {
                        "the fixed continue message"
                    }
                ),
                InstructAction::Finish => "The run will finish with what exists.".to_string(),
            },
            0,
        ),
        Ack::NotWaited => (
            format!(
                "Queued {} for {who}; not waiting for its acknowledgement. ham watch {} shows what it does.",
                action_name(a.action),
                a.run_id
            ),
            0,
        ),
        Ack::Ignored { why } => (
            format!(
                "{who} did not take {}: {}.",
                action_name(a.action),
                ignored_phrase(why)
            ),
            ERROR,
        ),
        Ack::Closed { how } => (
            format!(
                "The question closed before {who} took your answer ({}).",
                outcome_phrase(how)
            ),
            ERROR,
        ),
        // A session that took the answer uses it at its next step; the other two are no success.
        Ack::At(at) => (
            format!(
                "{} was {}; run: ham watch {}",
                action_name(a.action),
                match at {
                    AnswerState::Taken => format!(
                        "queued and the session took it; {who} has not said yet what it does with it"
                    ),
                    AnswerState::NotTaken =>
                        format!("queued, and the run ended: {REACHED_NO_SESSION}"),
                    AnswerState::Waiting | AnswerState::Answered =>
                        format!("queued: {WAITING_FOR_SESSION}"),
                },
                a.run_id
            ),
            if *at == AnswerState::Taken { 0 } else { ERROR },
        ),
        Ack::Over {
            phrase,
            used,
            taken,
            ..
        } => (
            format!("The question was {phrase}; run: ham watch {}", a.run_id),
            if *used || *taken { 0 } else { ERROR },
        ),
        Ack::Unacknowledged => (
            format!(
                "queued, not acknowledged yet: the run may have ended; run: ham watch {}",
                a.run_id
            ),
            ERROR,
        ),
    }
}

/// The `--json` line of an answered command.
pub fn answered_json(a: &Answered) -> serde_json::Value {
    let (result, extra) = match &a.ack {
        Ack::Received { text_bytes } => ("received", json!({"textBytes": text_bytes})),
        Ack::Ignored { why } => ("ignored", json!({"why": why})),
        Ack::Closed { how } => ("closed", json!({"how": how})),
        Ack::Over {
            how, then, used, ..
        } => (
            if *used { "received" } else { "closed" },
            match then {
                Some(then) => json!({"how": how, "then": then}),
                None => json!({"how": how}),
            },
        ),
        Ack::Unacknowledged => ("unacknowledged", json!({})),
        // The word a script knows stays, and `answer` says where the answer is.
        Ack::At(at) => ("unacknowledged", json!({"answer": at})),
        Ack::NotWaited => ("queued", json!({})),
    };
    let mut v = json!({"runId": a.run_id, "requestId": a.request_id, "action": action_word(a.action),
        "state": a.state, "result": result});
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        for (k, val) in e {
            o.insert(k.clone(), val.clone());
        }
        if let Some(m) = &a.model {
            o.insert("model".into(), json!(m));
        }
    }
    v
}

/// Runs [`answer`] and writes its result: the plain sentence (stdout on success, stderr with `ham: ` otherwise) or one JSON line.
pub async fn cmd_answer<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    want: &Want,
    opts: &AnswerOptions,
    json: bool,
    out: &Output,
) -> i32 {
    // The answer and its wait are a large future: boxed so the future of the command does not carry it.
    write_answered(Box::pin(answer(api, run_id, want, opts)).await, json, out)
}

/// Writes the result of [`answer`]: the plain sentence (stdout on success, stderr with `ham: ` otherwise) or one JSON line.
fn write_answered(result: Result<Answered, AnswerError>, json: bool, out: &Output) -> i32 {
    match result {
        Ok(a) => {
            let (text, code) = answered_text(&a);
            if json {
                out.out_line(answered_json(&a));
            } else if code == 0 {
                out.out_line(text);
            } else {
                out.err_line(format!("ham: {}", sanitize_line(&text)));
            }
            code
        }
        Err(e) => {
            let json = match &e {
                AnswerError::Read(a) | AnswerError::Api(a) => {
                    JsonError::refused(a, sanitize_line(&e.to_string()))
                }
                _ => JsonError::error(sanitize_line(&e.to_string())),
            };
            fail_with(out, json, e)
        }
    }
}

/// `ham say <runId> '<text>' [--next | --now]`. Without a switch the text answers the run's open question, or the one `--request` names,
/// exactly as before: with no open question the command exits 1 with the sentence of [`not_waiting`], so a repeated answer and a say after
/// `ham finish` send nothing (issue 1123). That sentence names the switches ([`message_hint`]) when the run's session takes messages. With
/// `send` (`--next` or `--now`) the text goes to the run as a message, after the current turn or as an interrupt ([`say_message`]).
pub async fn cmd_say<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    text: &str,
    send: Option<MessageMode>,
    opts: &AnswerOptions,
    json: bool,
    out: &Output,
) -> i32 {
    if let Some(mode) = send {
        return Box::pin(say_message(api, run_id, text, mode, opts, json, out)).await;
    }
    let want = Want::Say(text.to_string());
    // Boxed as in [`cmd_answer`].
    let result = match Box::pin(answer(api, run_id, &want, opts)).await {
        Err(AnswerError::NotWaiting(s)) => Err(AnswerError::NotWaiting(
            match message_hint(api, run_id).await {
                Some(hint) => format!("{s} {hint}"),
                None => s,
            },
        )),
        other => other,
    };
    write_answered(result, json, out)
}

/// The sentence a plain `ham say` that found no question adds (issue 1123): the switches that send the text as a message. Only for a run
/// that is active, whose newest closed question did not end it (`RunView::close_that_ended_the_run`), and whose session record offers `message.next`;
/// `--now` is named when the record offers it too. `None` when the run cannot be read, nothing is known of its session, or the session takes
/// no message: the sentence stays the one of before.
async fn message_hint<P: ControlPlane>(api: &Api<P>, run_id: &str) -> Option<&'static str> {
    let mut state = RunState::new(run_id);
    api.poll(&mut state).await.ok()?;
    let view = state.view_at(Some(now_unix()));
    if view.status.is_some_and(|s| s != GoalStatus::Active)
        || view.input.waiting().is_some()
        // Issue 1375: the question has an answer the session has not acted on.
        || view.input.answered().is_some()
        || view.close_that_ended_the_run().is_some()
        // The run's last session makes only the test report: the service refuses a message then.
        || view.makes_test_report()
        // Issue 1375: so does it once the run ends or its cancel is recorded, and while the start of the session could not open the run (1507).
        || view.run_ends()
        || view.cancel_recorded().is_some()
        || view.messages_closed.is_some()
    {
        return None;
    }
    let caps = ham_core::engines::Capabilities::from_state(&state);
    if !caps.is_known() || !caps.offers(ham_core::engines::NEXT_CONTROL) {
        return None;
    }
    Some(if caps.offers(ham_core::engines::NOW_CONTROL) {
        "To send the text as a message, add --next (after the current turn) or --now (an interrupt)."
    } else {
        "To send the text as a message after the current turn, add --next."
    })
}

/// `ham say <runId> '<text>' --next | --now` (issue 1123): the text as a message to an active run with no open question, through
/// `Api::send_message` with a minted id, as the app's chat sends it. Nothing is sent, and the command exits 1, while a question is open (the
/// text would be its answer), on a run that has ended, after a close that ends the run (`RunView::close_that_ended_the_run`: no turn follows to take the
/// message), and for `--now` when the session's record does not offer an interrupt. A refusal of the message route is the message's
/// refusal: nothing falls back to the answer path. A send whose answer never came back names the message id: the service may hold it.
async fn say_message<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    text: &str,
    mode: MessageMode,
    opts: &AnswerOptions,
    json: bool,
    out: &Output,
) -> i32 {
    let model = opts.model.as_deref();
    let flag = match mode {
        MessageMode::Next => "--next",
        MessageMode::Now => "--now",
    };
    let id = sanitize_line(run_id);
    let mut state = RunState::new(run_id);
    if let Err(e) = api.poll(&mut state).await {
        return fail_call(
            out,
            &e,
            format!("reading run {id}: {e}; the message was not sent"),
        );
    }
    let view = state.view_at(Some(now_unix()));
    let engine = ham_core::engines::of_view(&view);
    if view.input.waiting().is_some() {
        return fail(
            out,
            format!(
                "{} is waiting for your answer to a question; without {flag}, ham say answers it",
                engine.name
            ),
        );
    }
    if view.status.is_some_and(|s| s != GoalStatus::Active) {
        return fail(
            out,
            match mode {
                MessageMode::Now => format!("run {id} has ended: there is no turn to interrupt"),
                MessageMode::Next => {
                    format!("run {id} has ended: no turn follows to take the message")
                }
            },
        );
    }
    if let Some(why) = view.no_further_turn() {
        // The words of the message route and of the box while the run makes its test report.
        return fail(
            out,
            if view.makes_test_report() {
                format!("{TEST_REPORT_WORDS}; the message was not sent")
            } else {
                format!("run {id} {why}; the message was not sent")
            },
        );
    }
    if let Err(e) = check_text_for(Some(engine.id), text) {
        return fail(out, e);
    }
    // Issue 1257: a run the stage holds has no session yet. Its `--next` message waits for the run's first prompt; it has no turn to
    // interrupt. Only a run whose events show no session is asked, and a read that fails leaves the message to the service's checks.
    let held = view.engine_started_unix.is_none() && held_run(api, run_id).await;
    if held && mode == MessageMode::Now {
        return fail(
            out,
            format!(
                "run {id} has not started yet: there is no turn to interrupt; --next queues the text for the run's first prompt"
            ),
        );
    }
    if mode == MessageMode::Now
        && !ham_core::engines::Capabilities::from_state(&state)
            .offers(ham_core::engines::NOW_CONTROL)
    {
        return fail(
            out,
            "this session does not take --now, an interrupt; --next sends the text as a message for after the turn",
        );
    }
    let message_id = mint_message_id();
    let request = ham_core::messages::plain(message_id.clone(), text, mode);
    // Issue 1281: `--model` asks for the next turn on that model, named by its full id. The stage holds it to the run's routes and its approved list.
    let request = match on_model(models::builtin_catalog(), &view, request, model) {
        Ok(r) => r,
        Err(e) => return fail(out, e),
    };
    // Issue 1393: `--fetch-branch` brings a branch of the run's own repository into the session before the text; a name that is no branch
    // is refused here and nothing is sent. The stage stages the branch and refuses one the repository does not hold.
    let request = match opts.fetch_branch.as_deref() {
        Some(b) => match ham_core::messages::with_fetch_branch(request, b) {
            Ok(r) => r,
            Err(e) => return fail(out, format!("{e}; the message was not sent")),
        },
        None => request,
    };
    // Issue 1354: `--check-result` reads its file, and the shared validator refuses a bad result here: nothing is sent.
    let request = match &opts.check_result {
        Some(file) => {
            let read = std::fs::read_to_string(file)
                .map_err(|e| format!("reading the check result {}: {e}", sanitize_line(file)))
                .and_then(|body| ham_core::messages::with_check(request, &body));
            match read {
                Ok(r) => r,
                Err(e) => return fail(out, format!("{e}; the message was not sent")),
            }
        }
        None => request,
    };
    match api.send_message(run_id, &request).await {
        Ok(sent) => {
            let m = &*ham_core::messages::as_told(&sent.message, view.between_sessions());
            if json {
                let mut line = json!({"runId": run_id, "messageId": m.message_id, "mode": m.mode.word(),
                    "state": m.state, "outcome": sent.outcome});
                // Issue 1393: the branch the stage staged for the message, as the stage answered it.
                if let (Some(b), Some(o)) = (&sent.fetch_branch, line.as_object_mut()) {
                    o.insert("fetchBranch".into(), json!(b));
                }
                // Protocol 1.90.0 (issue 1393): the stage of a branch the stage stages off the request path, pending at first.
                if let (Some(s), Some(o)) = (&sent.fetch_stage, line.as_object_mut()) {
                    o.insert("fetchStage".into(), json!(s));
                }
                // Issue 1257: the line of a message to a held run says, in the words of `ham say --status`, that it waits for the run's
                // first prompt.
                if held && let Some(o) = line.as_object_mut() {
                    o.insert(
                        "status".into(),
                        json!(ham_core::messages::held_status_line(
                            Some(engine.id),
                            m,
                            m.epoch_no
                        )),
                    );
                }
                out.out_line(line);
            } else if held {
                out.out_line(format!(
                    "message {} for run {id} is {}: {}",
                    m.message_id,
                    m.state.word(),
                    ham_core::messages::held_status_line(Some(engine.id), m, m.epoch_no)
                ));
            } else {
                // Issue 1233: a `--next` message that waits while the run's turn retries after a provider failure names the retry chain;
                // issue 1281: one that names a model waits for the turn end, and says so.
                out.out_line(format!(
                    "message {} for run {id} is {}: {}",
                    m.message_id,
                    m.state.word(),
                    ham_core::messages::status_line_during_retry_for(
                        Some(engine.id),
                        m,
                        m.epoch_no,
                        view.retry_now(),
                        model.is_some()
                    )
                ));
            }
            // Protocol 1.90.0 (issue 1393): the branch the message brings in, staged off the request path: the user reads that it is
            // pending, not that it is there.
            if !json && let Some(s) = &sent.fetch_stage {
                out.out_line(ham_core::messages::stage_words(s));
            }
            0
        }
        // The service answered: the message was refused, with its words. For a question that opened after the read above, the sentence
        // adds that `ham say` without the switch answers it.
        Err(e @ ApiError::Http { .. }) => {
            let open = matches!(&e, ApiError::Http { error, .. }
                if error.code == harness_protocol::messages::codes::QUESTION_OPEN);
            fail_call(
                out,
                &e,
                if open {
                    format!(
                        "run {id} did not take the message: {e}. Without {flag}, ham say answers it."
                    )
                } else {
                    format!("run {id} did not take the message: {e}")
                },
            )
        }
        Err(e) => fail_call(
            out,
            &e,
            format!(
                "it is not known whether run {id} stored message {message_id} ({e}); sending the text again makes a second message"
            ),
        ),
    }
}

/// Issue 1257: whether the stage holds run `run_id` (`crate::cli::is_held` of its summary). A read that fails is no hold: the service's
/// own checks answer the message then.
async fn held_run<P: ControlPlane>(api: &Api<P>, run_id: &str) -> bool {
    api.get_run(run_id)
        .await
        .is_ok_and(|d| crate::cli::is_held(&d.summary))
}

/// The questions of a run for [`say_answers`]: the closed and answered ones, then the open one, which can be past its window with nothing
/// that closed it yet. The outage notice asks nothing.
fn questions_of(input: InputView) -> Vec<InputOutcome> {
    let open = input.waiting().map(|q| InputOutcome {
        request_id: q.request_id.clone(),
        n: q.n,
        reason: q.reason.clone(),
        how: String::new(),
        ts: String::new(),
        then: None,
        phrase: match q.secs_left {
            Some(0) => "open, but its time is over",
            _ => "still open",
        }
        .into(),
        answer: None,
        unused_answer: false,
        closed: false,
        models: vec![],
    });
    let asked = input.history.into_iter();
    asked
        .filter(|h| h.reason != "provider_outage")
        .chain(open)
        .collect()
}

/// Issue 1375: an answer to a question of the run is something the user said to it too: each question with where its answer is and, once it
/// closed, how, in the words of every reader. The service stores no answer it refused, so a question without one says so (issue 1538).
fn say_answers(history: &[InputOutcome], run_id: &str, json: bool, out: &Output) {
    let id = sanitize_line(run_id);
    let none = format!(
        "the run's events hold no answer to it and the service keeps none it refused; see ham watch {id} --events"
    );
    for h in history {
        let words = if h.answer.is_some() || h.used() {
            h.phrase.clone()
        } else {
            format!("{}; {none}", h.phrase)
        };
        if json {
            let mut line = json!({"runId": run_id, "requestId": h.request_id, "n": h.n, "answer": h.answer, "status": words});
            if h.closed
                && let Some(o) = line.as_object_mut()
            {
                o.insert("how".into(), json!(h.how));
                if let Some(then) = &h.then {
                    o.insert("then".into(), json!(then));
                }
            }
            out.out_line(line);
        } else {
            out.out_line(format!("question {} of run {id} was {words}", h.n));
        }
    }
}

/// Issue 1233: `ham say <runId> --status`: each message the user sent to the run, as the control plane holds it (`GET
/// /v1/runs/{runId}/messages`), with its state, the reason the control plane stored with it and the client's words for that state (the
/// words of the TUI's row). It works on a run that has ended, which `--next` refuses: a message the run's end rejected shows here as
/// `rejected (run-sealed)`. One line per message in the control plane's order, or one JSON line per message with `--json`; a run with no
/// message and no question says so. The questions follow ([`say_answers`]). It sends nothing.
pub async fn cmd_message_status<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    json: bool,
    out: &Output,
) -> i32 {
    let id = sanitize_line(run_id);
    let page = match api.list_messages(run_id).await {
        Ok(p) => p,
        Err(e) => {
            return fail_call(out, &e, format!("reading the messages of run {id}: {e}"));
        }
    };
    // The run's engine names the words; a run whose events cannot be read names the default engine.
    let mut state = RunState::new(run_id);
    let mut unread = None;
    let (engine, started, between, questions) = match api.poll(&mut state).await {
        Ok(_) => {
            let view = state.view_at(Some(now_unix()));
            (
                ham_core::engines::of_view(&view).id,
                view.engine_started_unix.is_some(),
                view.between_sessions(),
                questions_of(view.input),
            )
        }
        Err(e) => {
            unread = Some(e);
            (ham_core::engines::default_engine().id, true, false, vec![])
        }
    };
    // Issue 1257: a run the stage holds says of its waiting messages that they go out with its first prompt.
    let held = !started && held_run(api, run_id).await;
    if page.messages.is_empty() && questions.is_empty() && unread.is_none() {
        if json {
            out.out_line(json!({"runId": run_id, "messages": []}));
        } else {
            out.out_line(format!("run {id} has no message"));
        }
        return 0;
    }
    for m in &page.messages {
        let m = &*ham_core::messages::as_told(m, between);
        let words = if held {
            ham_core::messages::held_status_line(Some(engine), m, page.epoch_no)
        } else if ham_core::messages::record_note(m).is_some() {
            // Issue 1325: a delivered message the run's end marked not read (the outcome `not-read`) says never sent with the run's
            // sentence, as `ham watch` and `ham runs --json` say it.
            ham_core::messages::shown_line(Some(engine), m, page.epoch_no, None)
        } else {
            // Protocol 1.90.0 (issue 1393): and what became of the branch the message brings in.
            ham_core::messages::with_stage(
                m,
                ham_core::messages::status_line_for(Some(engine), m, page.epoch_no),
            )
        };
        if json {
            let mut line = json!({"runId": run_id, "messageId": m.message_id, "mode": m.mode.word(),
                "state": m.state, "status": words});
            if let (Some(why), Some(o)) = (m.reason, line.as_object_mut()) {
                o.insert("reason".into(), json!(why));
            }
            // Protocol 1.90.0 (issue 1393): the stage of the branch the message brings in.
            if let (Some(s), Some(o)) = (&m.fetch_stage, line.as_object_mut()) {
                o.insert("fetchStage".into(), json!(s));
            }
            out.out_line(line);
        } else {
            let held = match m.reason {
                Some(why) => format!("{} ({})", m.state.word(), why.word()),
                None => m.state.word().to_string(),
            };
            out.out_line(format!(
                "message {} for run {id} is {held}: {words}",
                sanitize_line(&m.message_id)
            ));
        }
    }
    say_answers(&questions, run_id, json, out);
    // The answers are told by the run's events: without them the command cannot say that there is none.
    if let Some(e) = unread {
        return fail_call(
            out,
            &e,
            format!("reading the answers you gave to the questions of run {id}: {e}"),
        );
    }
    0
}

/// `ham new-session <runId> ['<text>']`.
pub async fn cmd_new_session<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    text: Option<&str>,
    opts: &AnswerOptions,
    json: bool,
    out: &Output,
) -> i32 {
    let want = Want::NewSession(text.map(str::to_string));
    cmd_answer(api, run_id, &want, opts, json, out).await
}

/// `ham try-model <runId> <model> ['<text>']`.
pub async fn cmd_try_model<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    model: &str,
    text: Option<&str>,
    opts: &AnswerOptions,
    json: bool,
    out: &Output,
) -> i32 {
    let want = Want::TryModel {
        model: model.to_string(),
        text: text.map(str::to_string),
    };
    cmd_answer(api, run_id, &want, opts, json, out).await
}

/// `ham finish <runId>`.
pub async fn cmd_finish<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    opts: &AnswerOptions,
    json: bool,
    out: &Output,
) -> i32 {
    cmd_answer(api, run_id, &Want::Finish, opts, json, out).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod model_region_tests {
    //! Issue 1502: the Region of a run stays, so ham refuses a model with no record there before it sends the message or the answer. No shipped row has a
    //! second Region, so the list of these tests gives Claude Opus 5.5 one.
    use super::*;

    const RUN: &str = "01M88EMAFQ41X2S6X4YFVRNTG2";
    const OPUS: &str = "us.anthropic.claude-opus-5-5";
    const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

    fn catalog() -> Catalog {
        let text = include_str!("../../../engine/catalog/models.json");
        let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
        let rows = v["models"].as_array_mut().unwrap();
        for row in rows.iter_mut() {
            row.as_object_mut().unwrap().remove("moreRegions");
        }
        let row = rows.iter_mut().find(|m| m["id"] == OPUS).unwrap();
        row["moreRegions"] = json!([{"region": "us-west-2", "smokeRecordId": "test:west"}]);
        Catalog::parse(&v.to_string()).unwrap()
    }

    /// The view of a run on Claude Opus 5.5 whose session names `region`.
    fn view(region: &str) -> RunView {
        let session = json!({
            "schemaVersion": 1, "eventId": "01M5A2R7K3C9XJ4D8E6F000001", "runId": RUN, "agentId": "direct", "seq": 1, "ts": "2026-12-10T04:20:45Z",
            "type": "session.started", "authority": "harness",
            "payload": {"kind": "inline", "value": {"modelId": OPUS, "region": region}}
        });
        let mut state = RunState::new(RUN);
        state.apply(serde_json::from_value(session).unwrap());
        state.view()
    }

    fn message(view: &RunView, model: &str) -> Result<Option<String>, String> {
        let plain = ham_core::messages::plain("m".into(), "go on", MessageMode::Next);
        on_model(&catalog(), view, plain, Some(model)).map(|r| r.model)
    }

    #[test]
    fn i1502_a_model_with_no_record_in_the_region_of_the_run_is_refused_before_it_is_sent() {
        let want = format!(
            "Model {SONNET} is not one of the models this run can switch to in us-west-2 ({OPUS}), so the run stays on its model."
        );
        let west = view("us-west-2");
        assert_eq!(message(&west, "sonnet"), Err(want.clone()));
        assert_eq!(
            no_route(&catalog(), &west, "sonnet", None),
            Some(want.clone())
        );
        assert_eq!(no_route(&catalog(), &west, "sonnet", Some(&[])), Some(want));
    }

    #[test]
    fn i1502_a_model_that_the_question_offers_is_not_refused() {
        let sonnet: NeedsInputModel = serde_json::from_value(json!({"id": SONNET})).unwrap();
        let west = view("us-west-2");
        assert_eq!(no_route(&catalog(), &west, "sonnet", Some(&[sonnet])), None);
    }

    /// The run's own model, a model of its Region, and a run in a Region that this list does not have for its model: the stage decides.
    #[test]
    fn i1502_what_the_list_cannot_refuse_goes_to_the_stage() {
        for (region, model, id) in [
            ("us-west-2", "opus", OPUS),
            ("us-east-1", "sonnet", SONNET),
            ("us-east-2", "sonnet", SONNET),
        ] {
            let run = view(region);
            assert_eq!(message(&run, model), Ok(Some(id.to_string())), "{region}");
            assert_eq!(no_route(&catalog(), &run, model, None), None, "{region}");
        }
    }
}
