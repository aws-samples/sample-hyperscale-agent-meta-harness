//! Issue 1325: the state of each message the user sent to a run, as `ham watch` and `ham runs --json` show it. Both read the control
//! plane's own record of each message (`GET /v1/runs/{runId}/messages`, [`crate::message_routes`]); the words are
//! `ham_core::messages::shown_line` and the JSON `ham_core::messages::shown_json`. `ham watch` also reads, from the run's events it holds
//! already, the run's end notice that the engine never reached a message it took behind its own rounds (`message-not-read`). The run's
//! end also marks the record of such a message (the outcome `not-read`: still delivered in its turn, the run's sentence as its
//! `detail`, `ham_core::messages::record_note`), so the record says never sent too. `ham runs --json` reads the records
//! alone, which the run list carries beside each row when it is asked with `messages=1` (`ham_core::run_index::MESSAGES_QUERY`). A run
//! whose messages cannot be read, and a run with no message, show nothing.

use crate::api::{Api, Retry};
use crate::http::ControlPlane;
use ham_core::messages::{EndNote, MessagesPage, as_told, shown_json, shown_line};
use ham_core::sanitize::sanitize_line;
use ham_core::state::RunView;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

/// How often a followed `ham watch` reads the run's messages again: a state that changes is told within this time, and a run that is
/// watched for an hour costs 720 reads, not 3,600.
pub const WATCH_EVERY: Duration = Duration::from_secs(5);
/// The longest one read of the messages may take in a followed watch; the watch goes on without it.
pub const READ_BOUND: Duration = Duration::from_secs(2);

/// The messages of `run_id`, or `None` when the read failed (an older stage, a run of another caller, no answer): nothing is shown then.
/// Two tries, because the caller reads again later or prints the rest without them.
pub async fn read<P: ControlPlane>(api: &Api<P>, run_id: &str) -> Option<MessagesPage> {
    api.clone()
        .with_retry(Retry {
            attempts: 2,
            base: Duration::from_millis(200),
        })
        .list_messages(run_id)
        .await
        .ok()
}

/// The run's end notices that name a message the engine never reached, or may not have reached (`message-not-read`), by message id: the
/// run's own sentence and its `read: unknown` mark.
pub fn not_reached(view: &RunView) -> HashMap<String, (String, bool)> {
    view.message_notices
        .iter()
        .filter(|n| n.reason == ham_core::notice::MESSAGE_NOT_READ && !n.message_id.is_empty())
        .map(|n| (n.message_id.clone(), (n.text.clone(), n.read_unknown)))
        .collect()
}

fn note_of<'a>(notes: &'a HashMap<String, (String, bool)>, id: &str) -> Option<EndNote<'a>> {
    notes.get(id).map(|(text, read_unknown)| EndNote {
        text,
        read_unknown: *read_unknown,
    })
}

/// One line for each message, in the control plane's order: `message <id> <words>`.
pub fn lines(engine: &str, page: &MessagesPage, view: Option<&RunView>) -> Vec<String> {
    let notes = view.map(not_reached).unwrap_or_default();
    let between = view.is_some_and(RunView::between_sessions);
    page.messages
        .iter()
        .map(|m| {
            format!(
                "message {} {}",
                sanitize_line(&m.message_id),
                shown_line(
                    Some(engine),
                    &as_told(m, between),
                    page.epoch_no,
                    note_of(&notes, &m.message_id)
                )
            )
        })
        .collect()
}

/// Issue 1396: the line of each message a controller of the stage sent to the run (`message <id> sent by the role <arn>`,
/// `ham_core::acting::message_line`), in the control plane's order; none for the run owner's messages.
pub fn acting_lines(page: &MessagesPage) -> Vec<String> {
    page.messages
        .iter()
        .filter_map(ham_core::acting::message_line)
        .collect()
}

/// The `messages` member: one object for each message, in the control plane's order; `None` for a run with no message.
pub fn json(engine: &str, page: &MessagesPage, view: Option<&RunView>) -> Option<Value> {
    if page.messages.is_empty() {
        return None;
    }
    let notes = view.map(not_reached).unwrap_or_default();
    let between = view.is_some_and(RunView::between_sessions);
    Some(Value::Array(
        page.messages
            .iter()
            .map(|m| {
                shown_json(
                    Some(engine),
                    &as_told(m, between),
                    page.epoch_no,
                    note_of(&notes, &m.message_id),
                )
            })
            .collect(),
    ))
}

/// What a followed `ham watch` has read and told of the run's messages: the newest page, when it was read, and the last line told of each
/// message. A line is printed when a message is new or its words change; a read that fails keeps the page before.
#[derive(Debug, Default)]
pub struct WatchMemo {
    page: Option<MessagesPage>,
    read_at: Option<tokio::time::Instant>,
    /// The read asked for when the run was finished has been made.
    final_read: bool,
    told: HashMap<String, String>,
}

impl WatchMemo {
    /// Reads the messages again when [`WATCH_EVERY`] has passed since the last read, or at once with `now` (once: a second `now` within
    /// [`WATCH_EVERY`] does not read again). The read is held to `bound`, and to [`READ_BOUND`] at most: a read that does not answer in
    /// time keeps the page before, so no read of the messages holds the watch past the bound of its wait for the end.
    pub async fn refresh<P: ControlPlane>(
        &mut self,
        api: &Api<P>,
        run_id: &str,
        now: bool,
        bound: Option<Duration>,
    ) {
        let due = self.read_at.is_none_or(|t| t.elapsed() >= WATCH_EVERY);
        if !due && !(now && !self.final_read) {
            return;
        }
        self.final_read |= now;
        self.read_at = Some(tokio::time::Instant::now());
        let limit = bound.map_or(READ_BOUND, |b| b.min(READ_BOUND));
        if let Ok(Some(p)) = tokio::time::timeout(limit, read(api, run_id)).await {
            self.page = Some(p);
        }
    }

    /// The lines of the messages that are new or whose words changed since they were last told.
    pub fn new_lines(&mut self, engine: &str, view: &RunView) -> Vec<String> {
        let Some(page) = &self.page else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (m, line) in page.messages.iter().zip(lines(engine, page, Some(view))) {
            if self.told.get(&m.message_id) != Some(&line) {
                // Issue 1396: the role that sent it, once, after the first line of the message.
                let first = !self.told.contains_key(&m.message_id);
                self.told.insert(m.message_id.clone(), line.clone());
                out.push(line);
                if first && let Some(acting) = ham_core::acting::message_line(m) {
                    out.push(acting);
                }
            }
        }
        out
    }

    /// The `messages` member of the view as JSON; `None` before a read answered and for a run with no message.
    pub fn json(&self, engine: &str, view: &RunView) -> Option<Value> {
        self.page.as_ref().and_then(|p| json(engine, p, Some(view)))
    }
}
