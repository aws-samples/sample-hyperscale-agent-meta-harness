//! `ham watch` in line mode: the run is rehydrated from the API alone,
//! by polling the event shards into `ham_core::state::RunState`. A session that has gone silent and a session the service lost are told in
//! a line each. A line is
//! printed when the view changes: the status line (plain) or the view as one JSON object
//! (`--json`), which carries only sanitized text. The watch ends on `run.completed`, `cleared`, or
//! a delivered completion; then the zip is downloaded and the final card printed. A run that is complete with its zip announced but
//! has no `run.completed` yet is read on for [`COMPLETED_SETTLE`] first, so the card carries the outcome label the harness writes
//! right after the zip. Transient read failures are reported on stderr and retried with backoff up to 30 s.
//!
//! Line mode has no status block: while the run works it says when a newer copy of the work was saved, at most once a minute
//! (`ham_core::saved_copy::WatchMemo`), the JSON view carries the newest copy as `savedCopy` and what the run said about its copies
//! since as `copyNotices`, and the card is printed for every run that
//! ended with something to say where its work is: a delivery, a pull request, a blocked run, or an ended run with a saved copy. It also
//! prints, once each, what the run says about a copy that is late or could not be saved since its newest stored copy:
//! the run screen shows those sentences in the conversation, which line mode does not have. After the
//! run's word that its session was asked to end it says what is true about the copies and an open question, and while such notices
//! stand no `saved:` line names the copy from before them; after any other notice about a copy it names that copy once, in words
//! that date it before the notice.

use crate::api::{Api, ApiError};
use crate::commands::now_unix;
use crate::http::{ControlPlane, redact_url};
use crate::pull::{PullError, Pulled, card, download, select};
use ham_core::chat::{Block, BlockKind, ChatInputs, ChatModel, FinalMessage};
use ham_core::command::PullArtifact;
use ham_core::exit::exit_code;
use ham_core::poll::PollPlan;
use ham_core::render::{FinalCard, final_card, status_line, wait_text};
use ham_core::run_index::{RowFacts, RunDetailRow};
use ham_core::state::{RunState, RunView};
use harness_protocol::api::v1::RunDetail;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

/// Longest wait between reads while the API keeps failing.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// How long the watch keeps reading once the run is complete with its zip announced and the harness's `run.completed` has not come.
/// It waits for that one record, which carries the outcome label. The harness writes `goal.status` complete, `delivery.ready` and
/// `run.completed` in that order from one step, so the label normally follows the zip within a second or two; 30 s is a sanity bound,
/// not a tuned timeout. A run that ends without
/// the record (`cleared`, `run.aborted`) is not waited for.
pub const COMPLETED_SETTLE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchOptions {
    /// 1 s for the run in focus.
    pub interval: Duration,
    pub json: bool,
    /// Where the zip goes on delivery; `None` skips the download.
    pub download_dir: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct WatchOutcome {
    pub view: RunView,
    pub detail: Option<RunDetail>,
    pub pulled: Option<Pulled>,
}

#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    #[error(transparent)]
    Api(ApiError),
    #[error(transparent)]
    Pull(PullError),
    #[error("output: {0}")]
    Io(String),
}

/// What the client does with a run after `ham watch` or a start line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    /// The terminal app's dashboard (a terminal on both ends and no `--json`); it downloads the zip when the run delivers.
    Dashboard,
    /// Line output until the run has ended; `download` is false for `--no-download` (issue 1068).
    Lines { download: bool },
    /// `ham watch --once` (issues 1079, 1125): one read of the run, one line, nothing downloaded.
    Once,
    /// A start with `--no-follow` (issue 1068): nothing after the start line.
    Detach,
}

/// [`Follow`] of `ham watch`: `--once` wins; `--no-download` follows in lines on a terminal too, because the dashboard downloads the zip.
pub fn follow_of_watch(no_download: bool, once: bool, json: bool, terminal: bool) -> Follow {
    if once {
        Follow::Once
    } else if no_download {
        Follow::Lines { download: false }
    } else if terminal && !json {
        Follow::Dashboard
    } else {
        Follow::Lines { download: true }
    }
}

/// [`Follow`] of a start line (a new run and `ham continue`): `--no-follow` returns after the line, otherwise the run is watched as by
/// `ham watch`.
pub fn follow_of_start(no_follow: bool, json: bool, terminal: bool) -> Follow {
    if no_follow {
        Follow::Detach
    } else {
        follow_of_watch(false, false, json, terminal)
    }
}

/// `ham watch <runId> --once` (issues 1079, 1125): the owner check, one read of every event shard, and the line a follow prints first,
/// the view as JSON (`{"run": ...}`, with `savedCopy` and each agent's `turns`) or the status line. Nothing is followed and nothing is
/// downloaded; the caller returns with the code of the view's status. The service writes a run's first status event when it creates the
/// run, so the view of a run that has not started has its status too. With `json` (issue 1363) the view gains the members of the run's own row
/// of the list ([`with_row`]), which the detail holds (issue 1548), so one read gives what `ham runs --json` says of the run too.
pub async fn watch_once<P: ControlPlane, O: Write>(
    api: &Api<P>,
    run_id: &str,
    json: bool,
    out: &mut O,
) -> Result<RunView, WatchError> {
    watch_once_to(api, run_id, json, out, &mut std::io::stderr()).await
}

/// The most characters of the engine's final message that `ham watch <runId> --once --json` carries in `finalMessage.text` (issue
/// 1366): the bound of the pull request description, `run_session::text::DESCRIPTION_MESSAGE_CHARS`. The whole message is in
/// EVIDENCE.md of the run's evidence zip (`ham pull <runId> --artifact evidence`).
pub const FINAL_MESSAGE_CHARS: usize = 6_000;

/// [`watch_once`] with the warnings on `err`. Issue 1366: with `json`, a view of a run that works no more (`RunView::has_ended`) and shows
/// a delivery (a zip or a pull request) reads `GET /v1/runs/{runId}/head` once and carries the engine's final message as `finalMessage`
/// ([`final_message_json`]); a read that fails leaves the member out, says `ham: reading the final message: <error>` on `err` (a warning
/// that cannot be written is dropped), and changes neither the line nor the code.
pub async fn watch_once_to<P: ControlPlane, O: Write, E: Write>(
    api: &Api<P>,
    run_id: &str,
    json: bool,
    out: &mut O,
    err: &mut E,
) -> Result<RunView, WatchError> {
    let read = read_once(api, run_id).await?;
    print_once(api, run_id, &read, json, out, err).await?;
    Ok(read.view)
}

/// One read of a run, as `--once` and `--events` make it: the run's detail (the owner check), its events from one read of every shard,
/// the view of them and the state of each message the user sent.
struct OnceRead {
    detail: RunDetail,
    row: Option<RowFacts>,
    state: RunState,
    view: RunView,
    page: Option<ham_core::messages::MessagesPage>,
}

async fn read_once<P: ControlPlane>(api: &Api<P>, run_id: &str) -> Result<OnceRead, WatchError> {
    let RunDetailRow { detail, row } = api.get_run_row(run_id).await.map_err(WatchError::Api)?;
    let mut state = RunState::new(run_id);
    api.poll_all(&mut state, true)
        .await
        .map_err(WatchError::Api)?;
    // Issue 1151: the reason the summary stores; no event carries it. Issue 1470: the count of uploaded files, for the goal-loop card.
    // Issue 1466: the hold of a run the stage holds, from the same summary.
    let view = state
        .view_at(Some(now_unix()))
        .with_status_reason(detail.summary.status_reason.as_deref())
        .with_uploads(detail.summary.uploads)
        .with_held(&detail.summary);
    // Issue 1325: the state of each message the user sent, from the control plane's own record.
    let page = crate::message_states::read(api, run_id).await;
    Ok(OnceRead {
        detail,
        row,
        state,
        view,
        page,
    })
}

/// What `--once` prints for `read`: the view as one JSON line, or the status line and the line of each message. With `json` it reads the
/// run's own row of the list (issue 1363) through `api`, so `--events --json` ends with the same members as `--once --json`, and the
/// engine's final message (issue 1366, [`insert_final_message`]), whose warning goes to `err`.
async fn print_once<P: ControlPlane, O: Write, E: Write>(
    api: &Api<P>,
    run_id: &str,
    read: &OnceRead,
    json: bool,
    out: &mut O,
    err: &mut E,
) -> Result<(), WatchError> {
    let (view, page, detail) = (&read.view, &read.page, &read.detail);
    let engine = ham_core::engines::of_view(view).id;
    if json {
        // Issue 1363: the run's own row of the list. Issue 1548: the detail holds it; a stage that predates the member is asked for its
        // list, filtered to the run ([`list_row`]), and a read that fails gives no row.
        let row = match &read.row {
            Some(facts) => Some(facts.clone().on(detail.summary.clone())),
            None => list_row(api, run_id, &detail.summary.created_at).await,
        };
        // Issue 1325: the view with its `messages`, written as every view line is.
        let view_json = |v: &RunView| {
            with_row(
                with_messages(
                    view_json(v),
                    page.as_ref()
                        .and_then(|p| crate::message_states::json(engine, p, Some(v))),
                ),
                row.as_ref(),
                &detail.summary,
            )
        };
        let mut run = view_json(view);
        // Issue 763: the people's decisions on the run's risk report, as the detail holds them; a run without any has no member.
        if let (Some(h), Some(o)) = (&detail.risk_decisions, run.as_object_mut()) {
            o.insert("riskDecisions".into(), json!(h));
        }
        // Issue 1503: what a review of a later commit is bound to; no other run has the member.
        if let (Some(r), Some(o)) = (ham_core::review::later_review(detail), run.as_object_mut()) {
            o.insert("review".into(), r.json());
        }
        // Issue 1366: only a view that shows a delivery of a run that works no more reads the head (the route answers 409 `run-active`
        // while the run is active), so every other view is unchanged.
        insert_final_message(api, run_id, view, &mut run, err).await;
        let line = json!({ "run": run }).to_string();
        writeln!(out, "{line}").map_err(out_err)?;
    } else {
        writeln!(out, "{}", status_line(view)).map_err(out_err)?;
        // Issue 1503: the base and the head a review of a later commit is bound to.
        if let Some(r) = ham_core::review::later_review(detail) {
            writeln!(out, "{}", r.line()).map_err(out_err)?;
        }
        write_held_next(out, view)?;
        if let Some(why) = reason_of(view).filter(|_| not_started(view)) {
            writeln!(out, "{why}").map_err(out_err)?;
        }
        // Issue 1470: the next step the detail of `--json` carries, alone on the line after the status line, as that detail holds it.
        if let Some(next) = view
            .result
            .as_ref()
            .and_then(|r| r.detail.as_deref())
            .and_then(ham_core::goal_card::next_step_sentence)
        {
            writeln!(out, "{next}").map_err(out_err)?;
        }
        // Issue 1396: the role that started the run from its owner's run, the role whose cancel was recorded, and each message a role
        // sent, in one line each; nothing for the run owner's.
        let acting = ham_core::acting::started_line(&detail.summary)
            .into_iter()
            .chain(view.cancel.as_ref().and_then(|c| c.acting_line()));
        for l in acting {
            writeln!(out, "{l}").map_err(out_err)?;
        }
        for l in page
            .iter()
            .flat_map(|p| crate::message_states::lines(engine, p, Some(view)))
        {
            writeln!(out, "{l}").map_err(out_err)?;
        }
        for l in page.iter().flat_map(crate::message_states::acting_lines) {
            writeln!(out, "{l}").map_err(out_err)?;
        }
        // Issue 763: one line per decision on the run's risk report, newest first, and one more when the stage left some out.
        for l in detail
            .risk_decisions
            .iter()
            .flat_map(ham_core::risk_decision::history_lines)
        {
            writeln!(out, "{l}").map_err(out_err)?;
        }
    }
    Ok(())
}

/// `ham watch <runId> --events [--tail <n>]` (issue 1364): the one read of [`watch_once`], the run's progress feed built from it
/// (`ham_core::chat::ChatModel::from_progress_feed` with the run's prompt and no final message: nothing is downloaded), its blocks
/// oldest first (the newest `tail` of them when given) as [`event_lines`] or [`event_json`], then what `--once` prints for the same read.
/// Text mode says once on `err` that this is the progress feed. Nothing is followed and nothing is downloaded; the caller returns with
/// the code of the view's status.
pub async fn watch_events<P: ControlPlane, O: Write, E: Write>(
    api: &Api<P>,
    run_id: &str,
    json: bool,
    tail: Option<usize>,
    out: &mut O,
    err: &mut E,
) -> Result<RunView, WatchError> {
    let read = read_once(api, run_id).await?;
    let inputs = ChatInputs {
        prompt: read.detail.objective.as_deref(),
        final_message: FinalMessage::NotLoaded,
        zip_path: None,
    };
    let model = ChatModel::from_progress_feed(&read.state, &inputs);
    let skip = model
        .blocks
        .len()
        .saturating_sub(tail.unwrap_or(usize::MAX));
    if !json && let Some(label) = model.label() {
        writeln!(err, "ham: {label}").map_err(out_err)?;
    }
    for b in &model.blocks[skip..] {
        if json {
            writeln!(out, "{}", json!({ "event": event_json(&model, b) })).map_err(out_err)?;
        } else {
            for l in event_lines(&model, b) {
                writeln!(out, "{l}").map_err(out_err)?;
            }
        }
    }
    print_once(api, run_id, &read, json, out, err).await?;
    Ok(read.view)
}

/// The lower-case word of a block's kind in `ham watch --events --json` (issue 1364).
pub fn event_kind(kind: &BlockKind) -> &'static str {
    match kind {
        BlockKind::Message => "message",
        BlockKind::Thought => "thought",
        BlockKind::ToolCall => "tool-call",
        BlockKind::Diff => "diff",
        BlockKind::Plan => "plan",
        BlockKind::Usage => "usage",
        BlockKind::Notice(_) => "notice",
        BlockKind::Delivery => "delivery",
        BlockKind::Gap(_) => "gap",
        BlockKind::Unknown => "unknown",
    }
}

/// The text lines of one block of `ham watch --events` (issue 1364): the role word and the block's first line (its head when it has
/// one, else the first line of its body), with a tool call's status in brackets after it; then, for a block that is not folded, the
/// rest of its body, each line indented by two spaces. A folded block (a tool call, a thought, a diff) prints its first line only. The
/// text was made terminal safe and redacted when the block was built.
pub fn event_lines(model: &ChatModel, b: &Block) -> Vec<String> {
    let role = model.role_word(b);
    let mut body = b.body.lines();
    let first = if b.head.is_empty() {
        body.next().unwrap_or("")
    } else {
        b.head.as_str()
    };
    let mut head = if first.is_empty() {
        role
    } else {
        format!("{role} {first}")
    };
    if let Some(s) = &b.status {
        head.push_str(&format!(" ({s})"));
    }
    let mut lines = vec![head];
    if !b.folded {
        lines.extend(body.map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("  {l}")
            }
        }));
    }
    lines
}

/// The object of one block in `ham watch --events --json` (issue 1364): `id`, `role` (the role word), `kind` ([`event_kind`]), `head`
/// and `body`, and `toolKind`, `status` and `truncated` only for a block that has them.
pub fn event_json(model: &ChatModel, b: &Block) -> Value {
    let mut v = json!({
        "id": b.id,
        "role": model.role_word(b),
        "kind": event_kind(&b.kind),
        "head": b.head,
        "body": b.body,
    });
    if let Some(o) = v.as_object_mut() {
        if let Some(k) = &b.tool_kind {
            o.insert("toolKind".into(), json!(k));
        }
        if let Some(s) = &b.status {
            o.insert("status".into(), json!(s));
        }
        if b.truncated {
            o.insert("truncated".into(), json!(true));
        }
    }
    v
}

/// Issue 1366: the member `finalMessage` for the engine's final message as `DeliveredHead::message` gives it (terminal controls and
/// escape sequences gone, bidirectional and invisible marks shown, token-shaped strings hidden): `{"text", "chars", "cut"}`, the text cut
/// to its first [`FINAL_MESSAGE_CHARS`] characters at a character boundary, `chars` the count of the whole cleaned message and `cut`
/// whether it was cut; `null` for no message or a blank one.
pub fn final_message_json(message: Option<&str>) -> Value {
    let Some(m) = message else {
        return Value::Null;
    };
    let text = harness_protocol::direct::head_chars(m, FINAL_MESSAGE_CHARS);
    json!({"text": text, "chars": m.chars().count(), "cut": text.len() < m.len()})
}

/// Issue 1366, and issue 1385 for the last line of a follow: for a view that shows a delivery (a zip or a pull request) of a run that
/// works no more (`RunView::has_ended`), one `GET /v1/runs/{runId}/head` and `finalMessage` ([`final_message_json`]) in `run`, the view
/// as JSON. Every other view reads nothing and `run` stays. A read that fails leaves the member out and says
/// `ham: reading the final message: <error>` on `err`; a warning that cannot be written is dropped, so the line and the code stay.
async fn insert_final_message<P: ControlPlane, E: Write>(
    api: &Api<P>,
    run_id: &str,
    view: &RunView,
    run: &mut Value,
    err: &mut E,
) {
    if !((view.zip.is_some() || view.pr_url.is_some()) && view.has_ended()) {
        return;
    }
    match api.delivered_head(run_id).await {
        Ok(head) => {
            if let Some(o) = run.as_object_mut() {
                o.insert(
                    "finalMessage".into(),
                    final_message_json(head.message().as_deref()),
                );
            }
        }
        Err(e) => {
            let _ = writeln!(err, "ham: reading the final message: {e}");
        }
    }
}

/// Issue 864: `c` with the `Tests` line of a blocked run; every other card as it was.
async fn with_blocked_tests<P: ControlPlane>(api: &Api<P>, v: &RunView, c: FinalCard) -> FinalCard {
    if v.status != Some(GoalStatus::Blocked) || c.tests.is_some() {
        return c;
    }
    FinalCard {
        tests: crate::report::tests_of_blocked(api, &v.run_id).await,
        ..c
    }
}

fn out_err(e: std::io::Error) -> WatchError {
    WatchError::Io(e.to_string())
}

/// The run has stopped moving: `run.completed`, `cleared`, or `complete` with its zip announced.
/// A run that is blocked, paused or out of budget is not finished until the harness says the run completed.
pub fn finished(v: &RunView) -> bool {
    v.completed
        || v.status == Some(GoalStatus::Cleared)
        || (v.status == Some(GoalStatus::Complete) && v.zip.is_some())
}

/// Issue 1151: whether the follow reads the run's reason now: the view shows a stalled run in its delivery phase, the one case whose status
/// line the reason changes (the codes `provider_error` and, issue 1286, `no_end_record`; `ham_core::render::phase_listed_for`). No event carries the reason; run-session stores it in the same write as
/// the stalled status, so one read then holds it.
pub fn reason_due(v: &RunView) -> bool {
    v.status == Some(GoalStatus::Stalled) && v.phase == Some(GoalPhase::Delivering)
}

/// The run is [`finished`] but the harness's `run.completed` (the outcome label) has not been read, and it may still come: complete with
/// its zip announced. A cleared or aborted run ends without the record, so it never waits for it.
pub fn awaiting_completed(v: &RunView) -> bool {
    finished(v) && !v.completed && v.status != Some(GoalStatus::Cleared) && v.aborted.is_none()
}

/// The reason of a view (`code: sentence`): the stored one, else, for a run that did not start (issue 1504), the one its events give.
fn reason_of(v: &RunView) -> Option<String> {
    let b = v.blocked.as_ref().filter(|_| not_started(v));
    let told = || b.map(|b| format!("blocked: {}", b.reason));
    v.status_reason.clone().or_else(told)
}

fn not_started(v: &RunView) -> bool {
    ham_core::render::did_not_start(v.status, v.phase)
}

/// The process exit code with `v` on screen: the status's own code (`ham_core::exit`).
pub fn exit_of(v: &RunView) -> i32 {
    exit_code(v.status)
}

/// Issue 1325: the view as JSON with the member `messages` ([`crate::message_states::json`]) when there is one.
fn with_messages(mut view: Value, messages: Option<Value>) -> Value {
    if let (Some(m), Some(o)) = (messages, view.as_object_mut()) {
        o.insert("messages".into(), m);
    }
    view
}

/// Issue 1503: the view as JSON with the member `review` when the run reviews a later commit than the reviewed run delivered.
fn with_review(mut view: Value, review: Option<&ham_core::review::ReviewHeader>) -> Value {
    if let (Some(r), Some(o)) = (review, view.as_object_mut()) {
        o.insert("review".into(), r.json());
    }
    view
}

/// Issue 1363: the members of the run's row of the list that `ham watch <runId> --once --json` adds to the view, as `ham runs --json`
/// writes them ([`crate::cli::run_json`]).
const ROW_MEMBERS: [&str; 8] = [
    "lastActivity",
    "createdAt",
    "session",
    "name",
    "nameSource",
    "tags",
    "baseRef",
    "target",
];

/// Issue 1363: the members of [`ROW_MEMBERS`] that the run's own summary holds too: the view takes them from the summary when no row was read.
const SUMMARY_MEMBERS: [&str; 4] = ["createdAt", "session", "baseRef", "target"];

/// Issue 1363: the row of `run_id` in the list, read once with the server filter `q` set to the run id and `since` set to the run's own
/// `createdAt` ([`Api::every_backend_rows_matching`], the read of `ham runs --q`; on the backend that holds the run when the client knows
/// it). The list is newest first, so `since` stops the stage's scan at the run's own page instead of every older page. The filter also passes
/// a run whose prompt, name or tags hold the id, so only the row whose run id is `run_id` is kept. Two tries, as the read of the messages.
/// `None` when the read fails or holds no such row.
async fn list_row<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    created_at: &str,
) -> Option<ham_core::run_index::RunRow> {
    let filter = ham_core::run_index::RunFilter {
        q: Some(run_id.to_string()),
        since: harness_protocol::common::is_utc_timestamp(created_at)
            .then(|| created_at.to_string()),
        ..ham_core::run_index::RunFilter::default()
    };
    api.owner_of(run_id)
        .with_retry(crate::api::Retry {
            attempts: 2,
            base: Duration::from_millis(200),
        })
        .every_backend_rows_matching(&filter)
        .await
        .ok()?
        .rows
        .into_iter()
        .find(|r| r.summary.run_id == run_id)
}

/// Issue 1363: the view with the members of [`ROW_MEMBERS`] that the run's row has, written by [`crate::cli::run_json`]; without a row,
/// those of [`SUMMARY_MEMBERS`] that the run's summary has. A member the view already has is kept, and the row's `outcome` (the label) is
/// never taken: the view's `outcome` is the outcome word.
fn with_row(
    mut view: Value,
    row: Option<&ham_core::run_index::RunRow>,
    summary: &harness_protocol::api::v1::RunSummary,
) -> Value {
    let (source, members): (Value, &[&str]) = match row {
        Some(r) => (crate::cli::run_json(r), &ROW_MEMBERS),
        None => (
            serde_json::to_value(summary).unwrap_or_default(),
            &SUMMARY_MEMBERS,
        ),
    };
    if let Some(o) = view.as_object_mut() {
        for m in members {
            if let Some(v) = source.get(*m) {
                o.entry(*m).or_insert_with(|| v.clone());
            }
        }
    }
    view
}

fn enum_str<T: serde::Serialize>(t: &T) -> Value {
    serde_json::to_value(t).unwrap_or(Value::Null)
}

/// Issue 1466: the members of a view of a run the stage holds (`ham_core::render::held_shown`), as `ham runs --json` writes the row of such
/// a run: `status` `active` (also before an event gave one), `phase` `held`, the summary's `startWhen` and `updateWaitSince` as it carries
/// them, and `held` with the words of the status line (`words`) and the sentence of the `Next:` line (`next`). A view without a hold is
/// left as it is.
fn insert_held(o: &mut serde_json::Map<String, Value>, v: &RunView) {
    let Some(h) = ham_core::render::held_shown(v) else {
        return;
    };
    o.insert("status".into(), enum_str(&GoalStatus::Active));
    o.insert("phase".into(), json!(ham_core::held::HELD_PHASE));
    if let Some(w) = &h.start_when {
        o.insert("startWhen".into(), json!(w));
    }
    if let Some(since) = &h.update_wait_since {
        o.insert("updateWaitSince".into(), json!(since));
    }
    o.insert("held".into(), json!({"words": h.words, "next": h.next}));
}

/// Issue 1466: the `Next:` line of a view of a run the stage holds, after its status line: what happens next and the command that follows
/// the run it waits for. Nothing for a view without a hold.
fn write_held_next<O: Write>(out: &mut O, v: &RunView) -> Result<(), WatchError> {
    match ham_core::render::held_shown(v) {
        Some(h) => writeln!(out, "{}", h.next).map_err(out_err),
        None => Ok(()),
    }
}

/// The run has ended and line mode has a card for it: the run is complete, a pull request or a zip exists, the run is blocked (it
/// delivered nothing, and the card says where its work is and what it used), or it ended in any other way with a saved copy of its work.
pub fn card_due(v: &RunView) -> bool {
    v.status == Some(GoalStatus::Complete)
        || v.pr_url.is_some()
        || v.zip.is_some()
        || v.status == Some(GoalStatus::Blocked)
        || (v.saved.is_some() && v.has_ended())
}

/// The view as JSON. Every string in it is harness data or text `RunState` already sanitized. The phase is written as the line writes it:
/// a run that delivered (`complete`, `paused` or `stalled`) whose stored phase is `delivering`
/// reads `delivered`, every other phase as
/// stored. `ham runs --json` writes the same word.
pub fn view_json(v: &RunView) -> Value {
    let agents: Vec<Value> = v
        .agents
        .values()
        .map(|a| {
            let mut agent = json!({"agentId": ham_core::sanitize::sanitize_line(&a.agent_id), "engine": a.engine,
                   "modelId": a.model_id, "turns": a.turns, "lastSummary": a.last_summary});
            // Only a session that reports its window carries it, so other views are unchanged.
            if let (Some(t), Some(o)) = (a.context_tokens, agent.as_object_mut()) {
                o.insert("contextTokens".into(), json!(t));
            }
            agent
        })
        .collect();
    let mut out = json!({
        "runId": v.run_id,
        "status": v.status.as_ref().map(enum_str),
        "phase": v.phase.map(|p| ham_core::render::phase_listed(v.status, Some(p))),
        "prUrl": v.pr_url,
        "zip": v.zip.as_ref().map(|z| json!({"artifactId": z.artifact_id, "sha256": z.sha256, "sizeBytes": z.size_bytes})),
        "agents": agents,
        "blocked": v.blocked.as_ref().map(|b| json!({"reason": b.reason})),
        "untrusted": v.untrusted,
        "completed": v.completed && !not_started(v),
    });
    // Only a run whose summary stores a reason carries it (issue 1151): the service's `code: sentence`, as `ham runs --json` writes it.
    if let (Some(r), Some(o)) = (reason_of(v), out.as_object_mut()) {
        o.insert("statusReason".into(), json!(r));
    }
    if let Some(o) = out.as_object_mut() {
        insert_held(o, v);
    }
    // Only a run whose repository delivery failed carries it (issue 1413), as its `delivery.ready` event names it.
    if let (Some(p), Some(o)) = (&v.delivery_problem, out.as_object_mut()) {
        o.insert("deliveryProblem".into(), json!(p));
    }
    // Only a run the harness has finished carries its label: the harness's own words, as delivered.
    if let Some(o) = out.as_object_mut() {
        insert_result(o, v);
    }
    // Issue 1362: a run whose session recorded a switch names the model it is on (`modelInUseId`) while it goes on, or ended on
    // (`endedOnModelId`) once it has ended, and the switch count, from its `provider-switch` events; `model` and `modelId` stay the chosen model.
    if let (Some((model, switches)), Some(o)) = (v.switched_route(), out.as_object_mut()) {
        let key = if v.has_ended() {
            "endedOnModelId"
        } else {
            "modelInUseId"
        };
        o.insert(key.into(), json!(model));
        o.insert("modelSwitches".into(), json!(switches));
    }
    // Only a run that asked a question or restarted carries them, so every other view is unchanged.
    if let Some(o) = out.as_object_mut() {
        insert_input(o, v);
    }
    // Only a run that lost a session, or whose session is silent at the view's clock, carries them: the service's own records of
    // the lost sessions, and the time of the newest event of a session that has missed two beats.
    if let Some(o) = out.as_object_mut() {
        if !v.lost.is_empty() {
            // Issue 1375: neither list names a next session that never started, as no line does.
            o.insert("lostSessions".into(), json!(v.lost_list_as_it_went()));
        }
        // Issue 1368: only a view that holds the end of a session carries the list of sessions: each one's number, start and end, why it
        // ended and what followed. `sessions` stays the count of the engine's fresh sessions.
        if v.session_list
            .iter()
            .any(ham_core::session_end::SessionRow::has_ended)
        {
            o.insert("sessionList".into(), json!(v.session_list_as_it_went()));
        }
        if let Some(quiet) = v.silence() {
            o.insert("silentSince".into(), json!(quiet.since));
        }
        // Issue 883: a run whose cancel the service recorded carries the time of that cancel, also after it ended: the last
        // object of an ended run says when it was cancelled (a cancel during delivery left its time only in the line of `ham watch`).
        if let Some(note) = &v.cancel {
            o.insert("cancelRequestedAt".into(), json!(note.requested_at));
        }
        // Only a run whose session said that it was asked to end carries the time of that word. A copy stored afterwards does not
        // take it away (it empties `copyNotices`); the service's word that the session was lost, and a later session's start, do.
        if let Some(at) = &v.end_asked {
            o.insert("endRequestedAt".into(), json!(at));
        }
    }
    // Only a view that holds what the run said about its copies since its newest stored copy carries it: each notice with its
    // time, the worker's sentence, and whether it is the word that the session was asked to end. Line mode prints these sentences; a
    // script that follows the JSON view learned of the trouble only with `silentSince`, minutes later.
    if let (false, Some(o)) = (v.copy_notices.is_empty(), out.as_object_mut()) {
        let notices: Vec<Value> = v
            .copy_notices
            .iter()
            .map(|n| {
                json!({"at": ham_core::sanitize::sanitize_line(&n.ts), "text": n.text,
                       "endRequest": ham_core::notice::is_end_request(&n.text)})
            })
            .collect();
        o.insert("copyNotices".into(), Value::Array(notices));
    }
    // Issue 864: every view carries `copyLate`: null, or while the run says that a copy is late or could not be saved and nothing
    // cleared it since, the time of the newest such notice and when the newest stored copy was stored (null for a run that saved none).
    // While it is not null, a session that dies can lose everything since that copy. A notice that the session was asked to end alone
    // is no late copy. The member is in every view so that a copy notice adds no member but `copyNotices`.
    if let Some(o) = out.as_object_mut() {
        let late = v.copy_late().map_or(
            Value::Null,
            |late| json!({"since": late.since, "lastSaved": late.last_saved}),
        );
        o.insert("copyLate".into(), late);
    }
    // Only a view that holds what the run said about the disks of its session carries it: each notice with its time,
    // its reason (`disk_low`: a disk is running low; `disk_note`: the note about a large workspace folder) and the worker's
    // sentence. Line mode prints these sentences; a script that follows the JSON view had no way to learn of them.
    if let (false, Some(o)) = (v.disk_notices.is_empty(), out.as_object_mut()) {
        let notices: Vec<Value> = v
            .disk_notices
            .iter()
            .map(|n| {
                json!({"at": ham_core::sanitize::sanitize_line(&n.ts), "reason": n.reason, "text": n.text})
            })
            .collect();
        o.insert("diskNotices".into(), Value::Array(notices));
    }
    // Issue 876: only a view that holds a stop of the engine's own guards carries it: each with its time, the guard's word (`hint`,
    // `loop-guard` for the repeat guard) and the sentence the run screen shows. Line mode prints these sentences.
    if let (false, Some(o)) = (v.engine_stops.is_empty(), out.as_object_mut()) {
        let stops: Vec<Value> = v
            .engine_stops
            .iter()
            .map(|n| {
                json!({"at": ham_core::sanitize::sanitize_line(&n.ts), "hint": n.hint, "text": n.text})
            })
            .collect();
        o.insert("engineStops".into(), Value::Array(stops));
    }
    // Only a view that holds what the run said about the memory of its session machine carries it: each entry with its time and
    // the worker's sentences one by one (`lines`, once: issue 1369). A folded entry (issue 1369) adds its `count`, the time of its newest
    // notice (`lastAt`) and the lowest MiB left (`lowestMib`). Line mode prints these sentences, each on a line of its own.
    if let (false, Some(o)) = (v.memory_notices.is_empty(), out.as_object_mut()) {
        let notices: Vec<Value> = v
            .memory_notices
            .iter()
            .map(|n| {
                let mut j =
                    json!({"at": ham_core::sanitize::sanitize_line(&n.ts), "lines": n.lines});
                if n.count > 1
                    && let Some(m) = j.as_object_mut()
                {
                    m.insert(
                        "lastAt".into(),
                        json!(ham_core::sanitize::sanitize_line(&n.last_ts)),
                    );
                    m.insert("count".into(), json!(n.count));
                    m.insert("lowestMib".into(), json!(n.lowest_mib));
                }
                j
            })
            .collect();
        o.insert("memoryNotices".into(), Value::Array(notices));
    }
    // Issue 1369: how many memory notices the view dropped (the notices its dropped entries stood for), only when it dropped any.
    if let (true, Some(o)) = (v.memory_notices_dropped > 0, out.as_object_mut()) {
        o.insert(
            "memoryNoticesDropped".into(),
            json!(v.memory_notices_dropped),
        );
    }
    // Issue 885: only a view that holds what the run said about a message of the user carries it: each notice with its time, its
    // reason (`message-not-interrupted`, `message-not-read`), the message's id and the worker's sentence. Line mode prints these
    // sentences; a script that follows the JSON view had no way to learn that a `/now` message did not interrupt.
    if let (false, Some(o)) = (v.message_notices.is_empty(), out.as_object_mut()) {
        let notices: Vec<Value> = v
            .message_notices
            .iter()
            .map(|n| {
                let mut j = json!({"at": ham_core::sanitize::sanitize_line(&n.ts), "reason": n.reason, "messageId": n.message_id,
                       "text": n.text});
                // Issue 1233: the state and the reason the control plane stored, only on a notice that names them.
                if let Some(o) = j.as_object_mut() {
                    if let Some(state) = &n.state {
                        o.insert("state".into(), json!(state));
                    }
                    if let Some(why) = &n.message_reason {
                        o.insert("messageReason".into(), json!(why));
                    }
                }
                j
            })
            .collect();
        o.insert("messageNotices".into(), Value::Array(notices));
    }
    // Only a view that holds a notice that the session's storage refused a write carries it: each of the newest notices the
    // view keeps, with its time, its id (which `ham pull <run> --before-refusal` takes when the notice names a copy), its number
    // within its session, its first line and the copy it names. Line mode prints the lines of each notice; a script that follows
    // the JSON view learned of a refusal only from the card after the run.
    if let (false, Some(o)) = (v.storage.recent.is_empty(), out.as_object_mut()) {
        let notices: Vec<Value> = v
            .storage
            .recent
            .iter()
            .map(|r| ham_core::storage_notice::json_entry(&r.notice))
            .collect();
        o.insert("storageNotices".into(), Value::Array(notices));
    }
    // Only a run that ended early carries it, so every other view is unchanged.
    if let (Some(a), Some(o)) = (&v.aborted, out.as_object_mut()) {
        o.insert(
            "aborted".into(),
            json!({"status": a.status, "error": a.error, "cause": a.cause, "stoppedAt": a.stopped_at}),
        );
    }
    // Only a run that was given skills lists them: name, digest, files and bytes, and whether the engine's own list showed them.
    if let (Some(s), Some(o)) = (&v.skills, out.as_object_mut()) {
        let rows: Vec<Value> = s
            .rows
            .iter()
            .map(
                |r| json!({"name": r.name, "sha256": r.digest, "files": r.files, "bytes": r.bytes}),
            )
            .collect();
        o.insert("skills".into(), Value::Array(rows));
        o.insert(
            "skillsPreflight".into(),
            json!({"ran": s.preflight_ms.is_some(), "ms": s.preflight_ms}),
        );
    }
    // Only a run that was given engine settings lists them (the configuration program): the engine, the settings hash and each placed key.
    if let (Some(c), Some(o)) = (&v.engine_config, out.as_object_mut()) {
        let rows: Vec<Value> = c
            .rows
            .iter()
            .map(|r| json!({"key": r.key, "value": r.value}))
            .collect();
        o.insert(
            "engineConfig".into(),
            json!({"engine": c.engine, "sha256": c.sha256, "keys": c.keys, "settings": rows}),
        );
    }
    // Only a run that saved a copy of its work carries it: when the newest copy was stored, which one it is, and whether it is the
    // copy of the end.
    if let (Some(c), Some(o)) = (&v.saved, out.as_object_mut()) {
        o.insert(
            "savedCopy".into(),
            json!({"at": c.at, "count": c.count, "headSha": c.head_sha, "session": c.session, "final": c.final_copy}),
        );
    }
    // Each model's effective window, only while a session reports one.
    let windows: serde_json::Map<String, Value> = v
        .windows()
        .into_iter()
        .map(|(m, t)| (m, json!(t)))
        .collect();
    if let (false, Some(o)) = (windows.is_empty(), out.as_object_mut()) {
        o.insert("windows".into(), Value::Object(windows));
    }
    out
}

/// The question a run waits on, the last that ended, and the sessions of the run, for a view that has any.
fn insert_input(o: &mut serde_json::Map<String, Value>, v: &RunView) {
    if !v.input.is_empty() {
        let open = v.input.open.as_ref().map(|q| {
            json!({"requestId": q.request_id, "n": q.n, "reason": q.reason, "title": q.title, "blocking": q.blocking,
                   "options": q.options, "models": q.models, "canContinue": q.can_continue, "waitS": q.wait_s,
                   "expiresAt": q.expires_at, "lastMessage": q.last_message,
                   "files": q.files, "filesTotal": q.files_total, "evidence": q.evidence})
        });
        let history: Vec<Value> = v
            .input
            .history
            .iter()
            .map(|h| {
                let mut row = json!({"requestId": h.request_id, "n": h.n, "reason": h.reason, "how": h.how, "ts": h.ts});
                // Issue 1375: the answer from the moment the service accepted it, where it is, and the words of every reader; and what follows a
                // lost session.
                if let Some(o) = row.as_object_mut() {
                    if let Some(a) = &h.answer {
                        o.insert("answer".into(), json!(a));
                        o.insert("status".into(), json!(h.phrase));
                    }
                    if let Some(then) = &h.then {
                        o.insert("then".into(), json!(then));
                    }
                }
                row
            })
            .collect();
        o.insert("input".into(), json!({"open": open, "history": history}));
    }
    if v.sessions > 1 {
        o.insert("sessions".into(), json!(v.sessions));
    }
}

/// A direct run's own fields: `model` and `modelId` once the session has started (the name the model list gives the id, and the id as
/// the harness wrote it), and `outcome`, `label`, `detail` and the `observations` of its end (`kind` and `text`, when it has some) once its
/// `run.completed` is read, as the harness wrote them; nothing for any other run.
pub fn insert_result(o: &mut serde_json::Map<String, Value>, v: &RunView) {
    if let Some(id) = v.direct_model_id() {
        o.insert("model".into(), json!(ham_core::render::model_name(id)));
        o.insert("modelId".into(), json!(id));
    }
    if let Some(r) = &v.result {
        o.insert("outcome".into(), json!(r.outcome));
        o.insert("label".into(), json!(r.label));
        o.insert("detail".into(), json!(r.detail));
        // Issue 1235: the goal loop's stop, as the service wrote it on `run.completed`, only when the event carries one.
        if let Some(g) = &r.goal_stop {
            o.insert("goalStop".into(), json!(g));
        }
    }
    // Issue 1539: what the card shows as `Observed`, for a run without a label too.
    if !v.observations.is_empty() {
        o.insert("observations".into(), json!(v.observations));
    }
}

/// A downloaded artifact as JSON (P16: path, SHA-256, URL and its true expiry).
pub fn pulled_json(p: &Pulled) -> Value {
    json!({
        "path": p.path.display().to_string(),
        "artifactId": p.artifact.artifact_id,
        "sha256": p.artifact.sha256,
        "sizeBytes": p.artifact.size_bytes,
        "url": p.url.url,
        "expiresAt": p.url.expires_at,
        "resumedFrom": p.resumed_from,
        "ranges": p.ranges,
    })
}

/// The zip `delivery.ready` announced, downloaded into `dir`. Its SHA-256 must equal the one in
/// the harness event as well as the artifact item.
pub async fn download_delivery<P: ControlPlane>(
    api: &Api<P>,
    view: &RunView,
    dir: &std::path::Path,
) -> Result<Option<Pulled>, PullError> {
    let Some(zip) = &view.zip else {
        return Ok(None);
    };
    let list = api.list_artifacts(&view.run_id).await?;
    let artifact = match list.iter().find(|a| a.artifact_id == zip.artifact_id) {
        Some(a) => a.clone(),
        None => select(&list, &PullArtifact::Zip)?,
    };
    if artifact.sha256 != zip.sha256 {
        return Err(PullError::NoArtifact(format!(
            "artifact {} has SHA-256 {}, but delivery.ready announced {}",
            artifact.artifact_id, artifact.sha256, zip.sha256
        )));
    }
    download(api, &view.run_id, &artifact, dir).await.map(Some)
}

/// What `ham watch` has already told the user about the run's questions and sessions (line mode).
#[derive(Debug, Default)]
pub struct InputMemo {
    shown: std::collections::BTreeSet<String>,
    /// The questions told as closed, each with what was said to follow it.
    closed: std::collections::BTreeMap<String, Option<String>>,
    sessions: u32,
    /// The silence this watch has told (the time nothing was heard since).
    silent: Option<i64>,
    /// This watch told a silence, or a lost session whose next session had not started or that a later read brought, and has not
    /// said since that a session answers again.
    awaiting: bool,
    /// A first read has been told. What the first read brings is history: a lost session whose next session works already is
    /// told, and no sentence follows that a session answers again.
    read_before: bool,
}

impl InputMemo {
    pub fn new() -> Self {
        Self {
            sessions: 1,
            ..Self::default()
        }
    }

    /// The lines to print now for what is new in `v`: a question that opened (its card and the commands that answer it), a question
    /// this watch saw open that has ended, a fresh session, a notice of the run about a copy of its work, a lost session and a silence.
    pub fn lines(&mut self, v: &RunView) -> Vec<String> {
        self.lines_marked(v).0
    }

    /// [`InputMemo::lines`], and the place in them right after the last notice about a copy that this read printed, when that notice
    /// is no request to end: where [`LineMemo::lines`] names the last saved copy, which is from before the notice.
    fn lines_marked(&mut self, v: &RunView) -> (Vec<String>, Option<usize>) {
        let mut out = Vec::new();
        let mut after_notice = None;
        if let Some(q) = &v.input.open
            && self.shown.insert(q.request_id.clone())
        {
            // The head names the engine of the run, as the card's lines do.
            let head = if q.blocking {
                format!("{} needs you:", q.engine)
            } else {
                "Notice:".to_string()
            };
            out.push(format!("{head} {}", q.title.trim_end_matches('.')));
            out.extend(q.card_lines().into_iter().skip(1).map(|l| format!("  {l}")));
            if let Some(left) = q.left_text() {
                out.push(format!("  {left}"));
            }
            if q.blocking {
                out.push("  Answer with one of:".to_string());
                out.extend(
                    q.commands(&v.run_id)
                        .into_iter()
                        .map(|c| format!("    {c}")),
                );
            } else {
                out.push(format!(
                    "  No answer is needed. ham cancel {} stops the run and delivers what exists.",
                    v.run_id
                ));
            }
        }
        // Issue 1439: why the goal loop went on after rounds without a changed file, once for each note, in the worker's sentence.
        for (id, text) in &v.goal_go_on {
            if self.shown.insert(format!("go-on:{id}")) {
                out.push(text.clone());
            }
        }
        // The card of a goal-loop brake: the run is over, so it names the follow-up command and not a question to answer.
        if let Some(b) = &v.goal_brake
            && self.shown.insert(b.request_id.clone())
        {
            out.push("Goal loop stopped by the harness:".to_string());
            out.extend(b.lines(&v.run_id, 76).into_iter().map(|l| format!("  {l}")));
        }
        // The skills the run was given: their names, short digests and sizes, once.
        if let Some(sk) = &v.skills
            && self.shown.insert(sk.request_id.clone())
        {
            out.push("Skills placed for this run:".to_string());
            out.extend(sk.lines(76).into_iter().map(|l| format!("  {l}")));
        }
        // The engine settings placed for the run (the configuration program): the hash and each key, once.
        if let Some(c) = &v.engine_config
            && self.shown.insert(c.request_id.clone())
        {
            out.push(format!(
                "Engine settings placed for this run ({}, settings hash {}):",
                c.engine,
                c.short_hash()
            ));
            out.extend(c.lines(76).into_iter().map(|l| format!("  {l}")));
        }
        // Issue 1375: a question that has an answer and is not closed says where the answer is, once for each state.
        if let Some(h) = v.input.answered()
            && self.shown.contains(&h.request_id)
            && self
                .shown
                .insert(format!("answer:{}:{}", h.request_id, h.phrase))
        {
            out.push(format!("Question {}: {}.", h.n, h.phrase));
        }
        for h in v.input.history.iter().filter(|h| h.closed) {
            if !self.shown.contains(&h.request_id) {
                continue;
            }
            // Issue 1375: told again when the session that was said to follow does not start and the run ends.
            let ends =
                |then: &Option<String>| then.as_deref() == Some(ham_core::lost_session::THEN_END);
            let told = self.closed.get(&h.request_id);
            if told.is_none_or(|t| t.is_some() && !ends(t) && ends(&h.then)) {
                self.closed.insert(h.request_id.clone(), h.then.clone());
                out.push(format!("Question {} closed: {}.", h.n, h.phrase));
            } else if !v.between_sessions() && !v.run_ends() {
                // The next session works: what was said to follow did.
                self.closed.insert(h.request_id.clone(), None);
            }
        }
        if v.sessions > self.sessions {
            self.sessions = v.sessions;
            if let Some(r) = &v.restarted {
                out.push(r.watch_line());
            }
        }
        // The service's word that the user's cancel is recorded is told once: the run starts no further session, and what follows.
        if let Some(note) = &v.cancel
            && self.shown.insert(format!("cancel:{}", note.requested_at))
        {
            out.push(note.notice_line(&v.run_id));
            // Issue 1396: the role whose cancel was recorded, when it is not the run's owner.
            out.extend(note.acting_line());
        }
        // A session the service lost is told once, with the session that starts and the copy it starts from.
        for lost in &v.lost {
            if self
                .shown
                .insert(format!("lost:{}:{}", lost.session, lost.decided_at))
            {
                // Issue 1375: a session that was announced and does not start any more is not told as one that starts.
                let lost = v.lost_as_it_went(lost);
                out.push(lost.sentence());
                if lost.restart().is_some() && (self.read_before || !v.session_open) {
                    self.awaiting = true;
                }
            }
        }
        // Issue 1368: a session that handed over at the session time limit is told once, with the session that starts and what it starts
        // from. A lost session keeps its own sentence above and gets no second line.
        for row in &v.session_list {
            if let Some(ended) = row.handed_over()
                && self
                    .shown
                    .insert(format!("ended:{}:{}", ended.session, ended.decided_at))
            {
                out.push(v.ended_as_it_went(ended).sentence());
            }
        }
        // A session that has gone silent is told once per silence: since when, and what the service does when that lasts. A
        // session that is heard again after it is told too. So is the session that starts after a lost one, in whichever read
        // shows it: the sentence was printed only when one read brought the service's word and the start of the next session together.
        // The lines of one read follow the order of what happened: the lost session above, then that a session answers again, then
        // what the session in progress says about its copies, and a new silence last.
        let quiet = v.silence();
        if quiet.is_none() {
            self.silent = None;
            if v.has_ended() {
                self.awaiting = false;
            } else if self.awaiting && v.session_open {
                self.awaiting = false;
                out.push("The run's session answers again.".to_string());
            }
        }
        // With: what the run says about a copy of its work (a copy that is late, a copy that could not be saved) is told
        // once, in the worker's own sentence. The run screen shows it in the conversation; line mode has none, and the lines below
        // name the last saved copy as what a new session starts from. The view keeps what the run said since its newest stored copy,
        // so a watch that starts later is not told of trouble that is over.
        // After the run's word that its session was asked to end, what is true about the copies (the last saved copy is from
        // before that request, or there was none) and, for an open question, whose question it is.
        for n in &v.copy_notices {
            if self.shown.insert(format!("copy:{}", n.event_id)) {
                out.push(n.text.clone());
                if ham_core::notice::is_end_request(&n.text) {
                    out.push(ham_core::saved_copy::before_end_request(
                        v.saved.as_ref(),
                        &v.run_id,
                        v.copies_failed_before_end_request(),
                    ));
                    // Issue 885: the service's read of the stopped session's storage, when it makes one for this run.
                    if v.reads_back {
                        out.push(ham_core::saved_copy::READS_STORAGE_BACK.to_string());
                    }
                    // Issue 1375: also while the question has an answer the session has not used.
                    out.extend(ham_core::input::question_of_ending_session(
                        &v.input,
                        v.cancel.is_some(),
                    ));
                } else {
                    after_notice = Some(out.len());
                }
            }
        }
        // Issue 864, point N3: the worker's word that its session was asked to end and that the work as it was then is kept, once, in
        // its own sentence, and then what holds that work. It is no notice about trouble with a copy, so no sentence dates a copy before it.
        if let Some(n) = &v.end_work_saved
            && self.shown.insert(format!("kept:{}", n.event_id))
        {
            out.push(n.text.clone());
            out.push(ham_core::saved_copy::work_kept_at_request(
                v.saved.as_ref(),
                v.read_back_in_use(),
                &v.run_id,
            ));
            out.extend(ham_core::input::question_of_ending_session(
                &v.input,
                v.cancel.is_some(),
            ));
        }
        // What the run said about the disks of its session (a disk that is running low, the note about a large
        // workspace folder) is told once for each notice, in event order and in the worker's own sentence. The run screen shows
        // these in the conversation; line mode printed none of them.
        for n in &v.disk_notices {
            if self.shown.insert(format!("disk:{}", n.event_id)) {
                out.push(n.text.clone());
            }
        }
        // Issue 876: a stop of the engine's own guards (its repeat guard, its mistake limit) is told once for each stop, in the sentence
        // the run screen shows; line mode printed none of them.
        for n in &v.engine_stops {
            if self.shown.insert(format!("engine-stop:{}", n.event_id)) {
                out.push(n.text.clone());
            }
        }
        // What the run said about the memory of its session machine (a command the memory guard ended, a crossing at which
        // it ended nothing, a guard that is off) is told once for each notice, in event order and in the worker's own sentences, each
        // on a line of its own, so that no sentence and no command is cut.
        // Issue 1369: that the view keeps only the newest notices is said once per watch, when it first drops one, before the ones it
        // keeps; a folded entry adds one line with its count, its last time and the lowest MiB left when it grew after it was printed.
        if v.memory_notices_dropped > 0 && self.shown.insert("memory-dropped".to_string()) {
            out.push(MEMORY_DROPPED_LINE.to_string());
        }
        for n in &v.memory_notices {
            if self.shown.insert(format!("memory:{}", n.event_id)) {
                out.extend(n.lines.iter().cloned());
            }
            if n.count > 1
                && self
                    .shown
                    .insert(format!("memory:{}:{}", n.event_id, n.count))
            {
                out.push(memory_fold_line(n));
            }
        }
        // Issue 885: what the run said about a message of the user (a `/now` message that could not interrupt, a message that was not
        // read) is told once for each notice, in event order and in the worker's own sentence, as the run screen shows it.
        for n in &v.message_notices {
            if self.shown.insert(format!("message:{}", n.event_id)) {
                // Issue 1233: a message the run's end rejected is named by its id, which the worker's sentence does not hold.
                if n.reason == ham_core::notice::MESSAGE_NOT_DELIVERED && !n.message_id.is_empty() {
                    out.push(format!("message {} {}", n.message_id, n.text));
                } else {
                    out.push(n.text.clone());
                }
            }
        }
        // What the run said about its session's storage refusing a write is told once for each notice, in the client's own
        // lines (the fact with the size of the files, what ham does not know, and both commands, none of them cut).
        for recent in &v.storage.recent {
            if self
                .shown
                .insert(format!("storage:{}", recent.notice.event_id))
            {
                out.extend(recent.lines.iter().cloned());
            }
        }
        if let Some(quiet) = quiet
            && self.silent != Some(quiet.since_unix)
        {
            self.silent = Some(quiet.since_unix);
            self.awaiting = true;
            out.push(quiet.sentence());
        }
        self.read_before = true;
        (out, after_notice)
    }
}

/// What line mode has told about one run: the questions, sessions and notices ([`InputMemo`]) and the saved copies
/// (`ham_core::saved_copy::WatchMemo`), in the order the watch loop prints them.
#[derive(Debug)]
pub struct LineMemo {
    input: InputMemo,
    saved: ham_core::saved_copy::WatchMemo,
    /// The session and the number of the copy that a sentence dated before the notices about copies that stand
    /// (`ham_core::saved_copy::before_notice`, or the sentence after a request to end). `None` while no such notice stands.
    dated: Option<(u32, u32)>,
}

impl Default for LineMemo {
    fn default() -> Self {
        Self::new()
    }
}

impl LineMemo {
    pub fn new() -> Self {
        Self {
            input: InputMemo::new(),
            saved: ham_core::saved_copy::WatchMemo::default(),
            dated: None,
        }
    }

    /// The lines to print now for `v`: what [`InputMemo::lines`] says, then the line of a newer saved copy, at most once a minute.
    /// While the run's notices about a copy stand, the copy the view holds
    /// is from before them. It gets no `saved:` line then or later: the line read as a copy saved after the notice. The sentence after
    /// a request to end names that copy. After any other notice about a copy (a copy that is late or could not be saved, a session
    /// that cannot save copies) the copy is named once, under the notice, in words that date it before the notice
    /// (`ham_core::saved_copy::before_notice`): a reader who is told that the work may not be kept learns where the last kept copy
    /// is, also when the watch started after that copy was stored.
    pub fn lines(&mut self, v: &RunView, elapsed_s: u64) -> Vec<String> {
        let (mut out, after_notice) = self.input.lines_marked(v);
        // Issue 864, point N3: after the worker's word that the work at a request to end is kept, the line under it named the copy that
        // holds the work; a `saved:` line for that copy would read as a copy saved after the request. A copy stored later is news.
        let kept = v.end_work_saved.is_some() && !v.saved_after_end_asked;
        if v.copy_notices.is_empty() && !kept {
            self.dated = None;
            out.extend(self.saved.line(v.saved.as_ref(), &v.run_id, elapsed_s));
            return out;
        }
        if v.copy_notices.is_empty() {
            self.dated = None;
            self.saved.hold(v.saved.as_ref());
            return out;
        }
        let held = v.saved.as_ref().map(|c| (c.session, c.count));
        let end_request = v
            .copy_notices
            .iter()
            .any(|n| ham_core::notice::is_end_request(&n.text));
        if end_request {
            // The sentence after the request to end named the copy.
            self.dated = held;
        } else if let (Some(at), Some(c)) = (after_notice, v.saved.as_ref())
            && self.dated != held
        {
            self.dated = held;
            out.insert(at, ham_core::saved_copy::before_notice(c, &v.run_id));
        }
        self.saved.hold(v.saved.as_ref());
        out
    }
}

/// The line on stderr when the wait for `run.completed` ran out.
fn note_label_missing<E: Write>(err: &mut E, settle: Duration) -> Result<(), WatchError> {
    writeln!(
        err,
        "ham: run.completed did not arrive within {}; the card has no outcome label",
        wait_text(settle)
    )
    .map_err(out_err)
}

/// The end of the wait for `run.completed` at its bound: a view that still waits for the label says so on `err` and gives the bound for
/// the card's Outcome line; a view whose label came and that waited only for the run's reason says nothing.
fn label_missing_at_bound<E: Write>(
    view: &RunView,
    err: &mut E,
    settle: Duration,
) -> Result<Option<Duration>, WatchError> {
    if !awaiting_completed(view) {
        return Ok(None);
    }
    note_label_missing(err, settle)?;
    Ok(Some(settle))
}

/// Watches `run_id` until it is [`finished`] and has its label (or [`COMPLETED_SETTLE`] has passed without it), printing to `out`,
/// reporting retries on `err`.
pub async fn watch<P: ControlPlane, O: Write, E: Write>(
    api: &Api<P>,
    run_id: &str,
    opts: &WatchOptions,
    out: &mut O,
    err: &mut E,
) -> Result<WatchOutcome, WatchError> {
    watch_settled(api, run_id, opts, COMPLETED_SETTLE, out, err).await
}

/// [`watch`] with the bound of the wait for `run.completed` given: the time from the first read that shows the run complete with its zip
/// announced. When it passes without the record, the watch ends, `err` says so and the card has an Outcome line that says so. The same bound
/// holds the reads again of a stalled run's reason that failed in the cycle in which the run finished.
pub async fn watch_settled<P: ControlPlane, O: Write, E: Write>(
    api: &Api<P>,
    run_id: &str,
    opts: &WatchOptions,
    settle: Duration,
    out: &mut O,
    err: &mut E,
) -> Result<WatchOutcome, WatchError> {
    let card = CardOutput {
        signed: true,
        lines: ham_core::config::DEFAULT_FAILED_OUTPUT_LINES as usize,
    };
    watch_inner(api, run_id, opts, settle, card, out, err).await
}

/// [`watch`] with `ui.signed_links` given (issue 1236): `signed` false prints the zip's link of the card and the `download.url` of
/// `--json` without its signed query and says once on `err` that `ham link <runId>` prints the whole link. The zip is downloaded and
/// checked either way; `signed` true is [`watch`]. `lines` is `ui.failed_output_lines` (issue 1475): how many of the last lines of each
/// failed step's output the card prints under its `Tests` line.
pub async fn watch_with_links<P: ControlPlane, O: Write, E: Write>(
    api: &Api<P>,
    run_id: &str,
    opts: &WatchOptions,
    signed: bool,
    lines: usize,
    out: &mut O,
    err: &mut E,
) -> Result<WatchOutcome, WatchError> {
    let card = CardOutput { signed, lines };
    watch_inner(api, run_id, opts, COMPLETED_SETTLE, card, out, err).await
}

/// The line `ham pull` and `ham watch` write on standard error when `ui.signed_links` is off and the output had a link (issue 1236).
pub fn signed_part_left_out(run_id: &str) -> String {
    format!(
        "ham: the signed part of the download link is left out (ui.signed_links is off); ham link {run_id} prints the whole link"
    )
}

/// What the end card of a watch prints from settings: the zip's link with its signed query or not (`ui.signed_links`, issue 1236), and how
/// many of the last lines of each failed step's output stand under its `Tests` line (`ui.failed_output_lines`, issue 1475).
#[derive(Clone, Copy)]
struct CardOutput {
    signed: bool,
    lines: usize,
}

/// Issue 1466: what a follow knows of the hold of the run it follows. No event carries the hold, so it is seeded from the owner check's
/// summary and, while the view is held, read again once a cycle ([`HoldWatch::refresh`], `GET /v1/runs/{runId}`) before the line is built.
/// A summary without the condition (the stage launched the run) and a view whose events say the run ended take the hold off for good: no
/// read is made for it after that. A read that fails keeps the last hold and is made again next cycle; its warning goes out once per run
/// of failures. In line mode the `Next:` line follows the first status line of each distinct hold ([`HoldWatch::tell_next`]).
struct HoldWatch {
    /// The newest summary that holds the run; `None` once the hold is off (and from the start for a run that is not held).
    summary: Option<Box<harness_protocol::api::v1::RunSummary>>,
    /// A read failed since the last read that answered: its warning was written.
    warned: bool,
    /// The words of the hold whose `Next:` line was written last.
    told: Option<String>,
}

impl HoldWatch {
    fn of(first: &harness_protocol::api::v1::RunSummary) -> Self {
        Self {
            summary: ham_core::held::HeldView::of(first).map(|_| Box::new(first.clone())),
            warned: false,
            told: None,
        }
    }

    /// One read of the run for its hold in each cycle while `view` is held: one try, bounded by [`crate::message_states::READ_BOUND`]
    /// (2 s) per held cycle, so a read that fails never delays the event reads or the end of the follow.
    async fn refresh<P: ControlPlane, E: Write>(
        &mut self,
        api: &Api<P>,
        run_id: &str,
        view: &RunView,
        err: &mut E,
    ) -> Result<(), WatchError> {
        if self.summary.is_none() {
            return Ok(());
        }
        if view.has_ended() {
            self.summary = None;
            return Ok(());
        }
        let once = api.clone().with_retry(crate::api::Retry {
            attempts: 1,
            base: Duration::from_millis(1),
        });
        let read = tokio::time::timeout(crate::message_states::READ_BOUND, once.get_run(run_id));
        let failed = match read.await {
            Ok(Ok(d)) => {
                self.summary =
                    ham_core::held::HeldView::of(&d.summary).map(|_| Box::new(d.summary));
                self.warned = false;
                return Ok(());
            }
            Ok(Err(e)) => e.to_string(),
            Err(_) => format!(
                "no answer within {}",
                wait_text(crate::message_states::READ_BOUND)
            ),
        };
        if !self.warned {
            self.warned = true;
            writeln!(err, "ham: reading the run: {failed}").map_err(out_err)?;
        }
        Ok(())
    }

    /// `view` with the hold this follow knows of.
    fn apply(&self, view: RunView) -> RunView {
        match &self.summary {
            Some(s) => view.with_held(s),
            None => view,
        }
    }

    /// After the status line of `view` was written: its `Next:` line, once for each distinct hold.
    fn tell_next<O: Write>(&mut self, out: &mut O, view: &RunView) -> Result<(), WatchError> {
        let Some(h) = ham_core::render::held_shown(view) else {
            return Ok(());
        };
        if self.told.as_deref() == Some(h.words.as_str()) {
            return Ok(());
        }
        self.told = Some(h.words.clone());
        write_held_next(out, view)
    }
}

async fn watch_inner<P: ControlPlane, O: Write, E: Write>(
    api: &Api<P>,
    run_id: &str,
    opts: &WatchOptions,
    settle: Duration,
    card_output: CardOutput,
    out: &mut O,
    err: &mut E,
) -> Result<WatchOutcome, WatchError> {
    let CardOutput { signed, lines } = card_output;
    // The owner check: another caller's run, or no run, is a 404 here.
    let first = api.get_run(run_id).await.map_err(WatchError::Api)?;
    // Issue 1396: the role that started the run from its owner's run, once, before the run's lines.
    if !opts.json
        && let Some(l) = ham_core::acting::started_line(&first.summary)
    {
        writeln!(out, "{l}").map_err(out_err)?;
    }
    // Issue 1503: the base and the head a review of a later commit is bound to: a line before the run's lines, and the member `review` of
    // every view of `--json`.
    let review = ham_core::review::later_review(&first);
    if let Some(r) = review.as_ref().filter(|_| !opts.json) {
        writeln!(out, "{}", r.line()).map_err(out_err)?;
    }
    let mut state = RunState::new(run_id);
    let mut last: Option<String> = None;
    let mut last_blocked: Option<String> = None;
    let mut memo = LineMemo::new();
    let mut msgs = crate::message_states::WatchMemo::default();
    let mut aborted_shown = false;
    let mut failures: u32 = 0;
    // Adaptive polling (client polish B2): every shard on the first cycle, then the shards that matter, and a longer wait while
    // nothing arrives.
    let mut plan = PollPlan::new(opts.interval);
    let began = std::time::Instant::now();
    // Set at the first read that shows the run complete with its zip announced and no `run.completed`.
    let mut settling: Option<std::time::Instant> = None;
    // Set when the wait for `run.completed` ran out.
    let mut label_missing_after: Option<Duration> = None;
    // Issue 1151: the run's reason, read once the view is due for it ([`reason_due`]); `None` until a read has answered.
    let mut status_reason: Option<Option<String>> = None;
    // The reads of the run's reason that failed in a row; the waits between them grow as the waits of the event reads do.
    let mut reason_failures: u32 = 0;
    // The status line held while the reason is read again; printed after the loop when the bound ends the follow first.
    let mut held: Option<String> = None;
    // Issue 1470: the count of files `ham` uploaded for the run (`RunSummary.uploads`), as the last read of the run that answered says it,
    // and whether the one read for the goal-loop card was made.
    let mut uploads: Option<u32> = None;
    let mut brake_read = false;
    // Issue 1470: the reason that read found, shown until the read that is due for the reason answers.
    let mut early_reason: Option<String> = None;
    // Issue 1466: the hold of a run the stage holds, seeded from the owner check.
    let mut waiting = HoldWatch::of(&first.summary);
    let view = loop {
        // After a failed read during the wait for `run.completed` the loop goes on with the view it has, so the bound still counts.
        let mut pause = None;
        let polled = match settling {
            None => api.poll_with(&mut state, &mut plan, began.elapsed()).await,
            // During the wait the read itself is held to the bound too: a slow read cannot stretch it.
            Some(since) => {
                let left = settle.saturating_sub(since.elapsed());
                let read = api.poll_with(&mut state, &mut plan, began.elapsed());
                match tokio::time::timeout(left, read).await {
                    Ok(r) => r,
                    Err(_) => {
                        let view = state.view();
                        label_missing_after = label_missing_at_bound(&view, err, settle)?;
                        break view;
                    }
                }
            }
        };
        match polled {
            Ok(_) => failures = 0,
            Err(e) if e.is_retryable() => {
                failures += 1;
                let wait = opts
                    .interval
                    .saturating_mul(2u32.saturating_pow(failures.min(8)))
                    .min(MAX_BACKOFF);
                writeln!(
                    err,
                    "ham: reading events: {e}; retrying in {} s or later",
                    wait.as_secs_f32()
                )
                .map_err(out_err)?;
                if settling.is_none() {
                    tokio::time::sleep(wait).await;
                    continue;
                }
                pause = Some(wait);
            }
            Err(e) => return Err(WatchError::Api(e)),
        }
        let view = state.view_at(Some(now_unix()));
        // Issue 1470: the count of uploaded files is read once, when the view first holds a goal-loop card that names the resume, before its
        // lines are printed (the card is printed once per brake, and a brake can come before the run's reason is due); the read of the
        // reason below is the same read when it is due; an earlier read fills the reason only until the read that is due for it answers.
        // The read for the card counts as made only when it answers, so a read that fails is made again at the next cycle.
        let brake_open = !brake_read && view.goal_brake.as_ref().is_some_and(|b| b.resumable());
        // A read that fails is made again on the next cycle. When the run finishes in the cycle whose read failed (the stalled status and
        // `run.completed` in one poll), the follow holds the line and reads again, with growing waits, until a read answers or the bound
        // of the wait for the end (`settle`) has passed; then it prints the line it has and the card reads the run once more.
        let reason_read = status_reason.is_none() && reason_due(&view);
        if brake_open || reason_read {
            let read = api.get_run(run_id);
            // During the wait for the end the read is held to the bound too.
            let answer = match settling {
                None => Some(read.await),
                Some(since) => tokio::time::timeout(settle.saturating_sub(since.elapsed()), read)
                    .await
                    .ok(),
            };
            match answer {
                Some(Ok(d)) => {
                    uploads = d.summary.uploads;
                    brake_read |= brake_open;
                    if reason_read {
                        status_reason = Some(d.summary.status_reason);
                        reason_failures = 0;
                    } else if status_reason.is_none() {
                        early_reason = d.summary.status_reason;
                    }
                }
                Some(Err(e)) => {
                    // Only a failed read of the reason that was due grows the waits of the reason reads.
                    if reason_read {
                        reason_failures += 1;
                    }
                    writeln!(err, "ham: reading the run: {e}").map_err(out_err)?;
                }
                None => {}
            }
        }
        // Issue 1466: while the view is held, one read of the run for its hold, before the line is built.
        waiting.refresh(api, run_id, &view, err).await?;
        let reason_open = status_reason.is_none() && reason_due(&view);
        let hold_line = reason_open && finished(&view) && {
            let since = *settling.get_or_insert_with(std::time::Instant::now);
            !settle.saturating_sub(since.elapsed()).is_zero()
        };
        let view = view
            .with_status_reason(
                status_reason
                    .as_ref()
                    .map_or(early_reason.as_deref(), |r| r.as_deref()),
            )
            .with_uploads(uploads);
        let view = waiting.apply(view);
        // Issue 1325: the control plane's record of each message, read at most every few seconds and once more when the run has ended, so
        // the last state of each message is told before the card.
        // Once the run is finished the read is held to what is left of the bound of the wait for the end (the whole bound when the wait
        // starts with this cycle), as every read of the wait is.
        let left = finished(&view)
            .then(|| settling.map_or(settle, |since| settle.saturating_sub(since.elapsed())));
        msgs.refresh(api, run_id, finished(&view), left).await;
        let engine = ham_core::engines::of_view(&view).id;
        let line = if opts.json {
            // Issue 1325: the view with its `messages`, written as every view line is.
            let view_json = |v: &RunView| {
                with_review(
                    with_messages(view_json(v), msgs.json(engine, v)),
                    review.as_ref(),
                )
            };
            json!({ "run": view_json(&view) }).to_string()
        } else {
            status_line(&view)
        };
        if hold_line {
            held = Some(line);
        } else if last.as_deref() != Some(line.as_str()) {
            writeln!(out, "{line}").map_err(out_err)?;
            last = Some(line);
            held = None;
            // Issue 1466: the `Next:` line goes only with a status line written here, never with a line held back.
            if !opts.json {
                waiting.tell_next(out, &view)?;
            }
        }
        if !opts.json
            && let Some(b) = &view.blocked
            && last_blocked.as_deref() != Some(b.reason.as_str())
        {
            writeln!(out, "blocked: {}", b.reason).map_err(out_err)?;
            last_blocked = Some(b.reason.clone());
        }
        // The questions, sessions and notices, then a newer copy of the work, at most once a minute; the copy of the end is on
        // the card.
        if !opts.json {
            for l in memo.lines(&view, began.elapsed().as_secs()) {
                writeln!(out, "{}", l).map_err(out_err)?;
            }
            // Issue 1325: each message that is new or whose state changed.
            for l in msgs.new_lines(engine, &view) {
                writeln!(out, "{l}").map_err(out_err)?;
            }
        }
        if !opts.json
            && !aborted_shown
            && let Some(a) = &view.aborted
        {
            writeln!(out, "ended early: {}", a.line()).map_err(out_err)?;
            aborted_shown = true;
        }
        if finished(&view) {
            if !awaiting_completed(&view) && !reason_open {
                break view;
            }
            let since = *settling.get_or_insert_with(std::time::Instant::now);
            let left = settle.saturating_sub(since.elapsed());
            if left.is_zero() {
                label_missing_after = label_missing_at_bound(&view, err, settle)?;
                break view;
            }
            // The harness is about to write the label: read at the base interval, not the grown one, and never past the bound. A read of
            // the reason that failed waits as a failed read of the events does.
            let wait = if reason_open {
                opts.interval
                    .saturating_mul(2u32.saturating_pow(reason_failures.min(8)))
                    .min(MAX_BACKOFF)
            } else {
                pause.unwrap_or(opts.interval)
            };
            tokio::time::sleep(wait.min(left)).await;
            continue;
        }
        tokio::time::sleep(plan.interval()).await;
    };
    if let Some(line) = held.filter(|l| last.as_deref() != Some(l.as_str())) {
        writeln!(out, "{line}").map_err(out_err)?;
    }
    let pulled = match &opts.download_dir {
        Some(dir) => download_delivery(api, &view, dir)
            .await
            .map_err(WatchError::Pull)?,
        None => None,
    };
    let detail = api.get_run(run_id).await.ok();
    // Issue 1151: the card says why the run stopped with the reason the summary stores; no event carries it. Issue 1470: the count of
    // uploaded files of this read, or of the loop's read when this one failed.
    let view = view
        .with_status_reason(
            detail
                .as_ref()
                .and_then(|d| d.summary.status_reason.as_deref()),
        )
        .with_uploads(detail.as_ref().map_or(uploads, |d| d.summary.uploads));
    // The `Tests` line of the zip's test report and the last lines of each failed step (issue 1475).
    let mut c = crate::report::with_tests(
        card(detail.as_ref(), pulled.as_ref()),
        pulled.as_ref(),
        lines,
    );
    // The flow the run declared, from the same zip.
    c = crate::flow::with_flow(c, pulled.as_ref());
    c.label_missing_after = label_missing_after;
    // Issue 1236: with `ui.signed_links` off the link loses its signed query here, in the card and in `download.url`; the zip above was
    // downloaded with the whole link. The notice goes out only when the output holds the link.
    let cut = !signed && pulled.is_some() && (opts.json || card_due(&view));
    if cut {
        c.presigned_url = c.presigned_url.as_deref().map(redact_url);
    }
    if opts.json {
        let mut download = pulled.as_ref().map(pulled_json);
        if cut && let Some(o) = download.as_mut().and_then(Value::as_object_mut) {
            let whole = o.get("url").and_then(Value::as_str).map(redact_url);
            if let Some(u) = whole {
                o.insert("url".into(), json!(u));
            }
        }
        // Issue 1325: the last state of each message the user sent, as the lines before it carried it.
        let view_json = |v: &RunView| {
            with_review(
                with_messages(view_json(v), msgs.json(ham_core::engines::of_view(v).id, v)),
                review.as_ref(),
            )
        };
        let mut last = json!({
            "run": view_json(&view),
            "exitCode": exit_of(&view),
            "download": download,
        });
        // Issue 1385: the last line of a run that delivered carries the `finalMessage` of `--once`; no earlier line reads the head.
        if let Some(run) = last.get_mut("run") {
            insert_final_message(api, run_id, &view, run, err).await;
        }
        // The usage the stage reported; a run it reported none for has neither member (never a fake 0). A range gives `usd` as its low end
        // and `usdHigh` beside it, and `outsidePrompts` is the card's `Outside` row when it has one (`pull::insert_usage_json`,
        // `pull::insert_outside_json`).
        if let (Some(u), Some(o)) = (c.usage, last.as_object_mut()) {
            crate::pull::insert_usage_json(o, &u);
            crate::pull::insert_outside_json(o, &u, c.outside_prompts);
        }
        writeln!(out, "{last}").map_err(out_err)?;
    } else if card_due(&view) {
        let c = with_blocked_tests(api, &view, c).await;
        writeln!(out, "{}", final_card(&view, &c)).map_err(out_err)?;
        // Issue 763: the card names the newest decision on the run's risk report, when the run has one.
        if let Some(newest) = detail
            .as_ref()
            .and_then(|d| d.risk_decisions.as_ref())
            .and_then(|h| h.decisions.first())
        {
            writeln!(out, "{}", ham_core::risk_decision::line(newest)).map_err(out_err)?;
        }
    }
    if cut {
        writeln!(err, "{}", signed_part_left_out(run_id)).map_err(out_err)?;
    }
    Ok(WatchOutcome {
        view,
        detail,
        pulled,
    })
}

/// Issue 1369: the sentence of line mode, printed once per watch, when the run view has dropped memory notices: it says what the view
/// keeps, since a live watch may already have printed the notices that were dropped. The JSON view's `memoryNoticesDropped` carries the
/// count.
pub const MEMORY_DROPPED_LINE: &str = "The run view keeps only the newest memory notices of this run; older ones are no longer in it.";

/// Issue 1369: the sentence of line mode for a folded entry of memory notices: how many, until when, and the lowest MiB left.
pub fn memory_fold_line(n: &ham_core::notice::MemoryNotice) -> String {
    let lowest = n
        .lowest_mib
        .map_or_else(String::new, |m| format!(", at least {m} MiB left"));
    format!(
        "The same notice came {} times until {}{lowest}.",
        n.count,
        ham_core::sanitize::sanitize_line(&n.last_ts)
    )
}
