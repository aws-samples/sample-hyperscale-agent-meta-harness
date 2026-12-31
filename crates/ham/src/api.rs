//! Typed `/v1` calls over a [`ControlPlane`]. Calls that are safe to
//! repeat are retried on network errors, 429 and 5xx with exponential backoff; `POST /v1/direct/runs` is
//! one of them because every retry carries the same `Idempotency-Key`. Event reads are
//! single attempts: the polling loop is itself the retry.

use crate::http::{ControlPlane, Response, RetentionAnswer, TransportError};
use ham_core::poll::PollPlan;
use ham_core::run_index::percent_encode;
use ham_core::runfilter::{IndexEntry, IndexedRead, Pages, Refresh, RunsRead};
use ham_core::runtag::wire::{TagEditRequest, TagEditResponse};
use ham_core::settings::Key;
use ham_core::state::RunState;
use ham_core::throttle::{Tries, asked_to_slow_down, is_throttle_code, later_status};
use harness_protocol::api::ApiError as WireError;
use harness_protocol::api::v1::{
    ArtifactView, DownloadUrlResponse, EventsPage, InputAccepted, InputAnswer,
    ListArtifactsResponse, ListReposResponse, ListRunsResponse, ModelsResponse, RepoAdminRequest,
    RepoAdminResponse, RepoAllowView, RunControlResponse, RunDetail, RunSummary,
    StartDirectRunRequest, StartRunResponse, WhoAmIResponse,
};
use harness_protocol::api::v1::{PromptHelpRequest, PromptHelpResponse};
use harness_protocol::direct::{AttachmentError, AttachmentProblem};
use harness_protocol::envelope::{Envelope, EventType};
use harness_protocol::store::EVENT_SHARDS;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How far back the name read looks for the run's row (ten minutes): a run the screen follows is seconds old.
const NAME_WINDOW_SECS: i64 = 600;

/// Unix seconds as an RFC 3339 UTC time (`2030-01-01T00:00:00Z`); a time before 1970 reads as 1970.
pub(crate) fn utc_rfc3339(unix: i64) -> String {
    harness_protocol::common::rfc3339_of_unix(unix.max(0))
}

/// An events page as the server sent it, each event still JSON. `EventType` has no catch-all, so an
/// older client decoding `EventsPage` whole failed on one event of a newer type: `ApiError::Decode`
/// is not retried, the shard's cursor never moved, and the shard's `run.completed` stayed hidden
/// behind it. The server skips the items it cannot parse so
/// they cannot stall a cursor; this does the same for a type the client has no name for. Binaries
/// built before this change still stall, so deploy the new `ham` before relying on a new event type.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEventsPage {
    events: Vec<serde_json::Value>,
    #[serde(default)]
    next_after: Option<String>,
}

impl RawEventsPage {
    /// The events this client knows, in the server's order, and the cursor past everything sent: the
    /// server's `nextAfter`, else the largest `eventId` read (skipped events included). An event of
    /// a known type that does not decode is corrupt data and stays an error.
    fn into_page(self) -> Result<EventsPage, ApiError> {
        let mut events = Vec::with_capacity(self.events.len());
        let mut last: Option<String> = None;
        for v in self.events {
            if let Some(id) = v.get("eventId").and_then(serde_json::Value::as_str)
                && last.as_deref().is_none_or(|l| id > l)
            {
                last = Some(id.to_string());
            }
            match serde_json::from_value::<Envelope>(v.clone()) {
                Ok(e) => events.push(e),
                Err(_) if has_unknown_type(&v) => {}
                Err(e) => {
                    return Err(ApiError::Decode {
                        what: "EventsPage".into(),
                        msg: e.to_string(),
                    });
                }
            }
        }
        Ok(EventsPage {
            events,
            next_after: self.next_after.or(last),
        })
    }
}

/// Whether `v` names an event type this client does not know.
fn has_unknown_type(v: &serde_json::Value) -> bool {
    v.get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|t| serde_json::from_value::<EventType>(serde_json::json!(t)).is_err())
}

/// The API's page size for event reads (`control_api::handler::EVENTS_PAGE`): a page this full
/// may have more behind it, so the shard is read again at once.
pub const FULL_PAGE: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retry {
    /// Tries in total, the first included.
    pub attempts: u32,
    /// Wait before the second try; doubled for each later one.
    pub base: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 5,
            base: Duration::from_millis(500),
        }
    }
}

/// Whether the next start settles this answer to a PUT: the object is stored, was there already, or the URL expired.
fn put_settled(r: &Response) -> bool {
    match r.status {
        403 => String::from_utf8_lossy(&r.body).contains("expired"),
        s => (200..300).contains(&s) || s == 412,
    }
}

/// True for the answer of a stage that does not know the `engineConfig` member: control-api's `400 bad-request` wrapping serde's "unknown field
/// `engineConfig`" of its strict request type. Any other 400 (an empty prompt, a refused setting) is not this.
fn names_engine_config(error: &WireError) -> bool {
    error.code == "bad-request" && error.message.contains("unknown field `engineConfig`")
}

/// True for the answer of a stage that does not know the `engine` member of a start: the same strict request type, the same wrapping.
fn names_engine_member(error: &WireError) -> bool {
    error.code == "bad-request" && error.message.contains("unknown field `engine`")
}

/// The fixed phrase of a stage for a body with a member its strict request type does not know (control-api `body`): the message is the request
/// type, this phrase and the place, `(line L, column C)`. The phrase names no member, on purpose: nothing the caller wrote is in the answer.
const UNKNOWN_MEMBER_PHRASE: &str = "the body has a member this API does not know (line 1, column ";

/// True for the answer of a stage that does not know the `snapshotEveryS` member of the start `body` this client sent: a stage of a release
/// before the copy interval of a run. Such a stage answers `400 bad-request` in one of two ways. A stage before the fixed phrases wraps serde's own
/// words, which name the member. A stage with them names the place only: the column counts the bytes of the line up to the end of the name of the
/// member the type does not know, so the bytes of the body before that column end with the member's name in quotes. `ham` sends the body on one
/// line. A place that points anywhere else is another member, or another problem, and is not this.
fn names_copy_interval_member(error: &WireError, body: &[u8]) -> bool {
    names_member(error, body, "snapshotEveryS")
}

/// True for the answer of a stage that does not know `member` of the start `body` this client sent, read as
/// [`names_copy_interval_member`] says: serde's own words name the member, and the fixed phrase names the place where the body holds it.
fn names_member(error: &WireError, body: &[u8], member: &str) -> bool {
    if error.code != "bad-request" {
        return false;
    }
    if error.message.contains(&format!("unknown field `{member}`")) {
        return true;
    }
    let quoted = format!("\"{member}\"");
    error
        .message
        .split_once(UNKNOWN_MEMBER_PHRASE)
        .and_then(|(_, place)| place.strip_suffix(')'))
        .and_then(|column| column.parse::<usize>().ok())
        .and_then(|column| body.get(..column))
        .is_some_and(|sent| sent.ends_with(quoted.as_bytes()))
}

// The texts below say that the stage is older than this `ham`. Each keeps its direction, "update the stage", and names the command and
// who can run it: `(run ham update; ask the person who runs the stage if that is not you)`. `ham update` updates a stage with the caller's own
// AWS identity, so a person who uses a stage that someone else runs cannot update it. Each sentence stays one string literal: the documents
// quote it whole, and a test of the documents reads two of them from this file.

/// What `ham` says when the stage predates the switch of the delivery note: the key that put the member into the request, with
/// its value, and the two ways out. Such a stage either writes the block on how the run delivers in every run or knows no block at all,
/// and cannot be told to leave it out.
pub fn predates_delivery_note_words() -> String {
    "this stage predates the switch of the delivery note, so it cannot start a run with run.delivery_note = false; run `ham config unset run.delivery_note` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the switch of reading a stopped session's storage back: the key that put the member
/// into the request, with its value, and the two ways out. Such a stage reads no storage back at all, so the run would behave as the key
/// asks; the request is still not sent again without the member, because the stage that refused it is not the one the key was written for.
pub fn predates_recover_after_stop_words() -> String {
    "this stage predates the switch of reading a stopped session's storage back, so it cannot start a run with run.recover_after_stop = false; run `ham config unset run.recover_after_stop` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the switch for the earlier run's records: such a stage takes no records out of a
/// follow-up's work tree at all, so the run would behave as the key asks, and the words say so with the two ways out. The request is
/// still not sent again without the member, because the stage that refused it is not the one the key was written for.
pub fn predates_remove_earlier_records_words() -> String {
    "this stage predates the switch for the earlier run's records, so it leaves them in place anyway; run `ham config unset run.remove_earlier_records` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the switch of the goal text: the key that put the member into the request, with its
/// value, and the two ways out. Such a stage gives every run the fixed goal text, so the run would behave as the key asks; the request
/// is still not sent again without the member, because the stage that refused it is not the one the key was written for.
pub fn predates_prompt_as_goal_words() -> String {
    "this stage predates the switch of the goal text, so it gives every run the fixed goal text anyway; run `ham config unset run.prompt_as_goal` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the settings of the worker's memory guard: the keys that put the member into
/// the request (`keys`, one to three of them) and the two ways out. Such a stage runs no guard at all. The request is not sent
/// again without the member, because the stage that refused it is not the one the keys were written for.
pub fn predates_memory_guard_words(keys: &[&str]) -> String {
    let named = match keys {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    format!(
        "this stage predates the memory guard's settings, so it cannot start a run with {named} set; run `ham config unset` for each of them or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    )
}

/// What `ham` says when the stage predates the switch of the move to the same vendor's next model after a content filter (issue 1151):
/// the key that put the member into the request, with its value, and the two ways out. The request is not sent again without the member,
/// because the run must not look as if it had taken the setting.
pub fn predates_content_filter_switch_words() -> String {
    "this stage predates the switch of the move to the same vendor's next model after a content filter, so it cannot start a run with run.content_filter_switch = false; run `ham config unset run.content_filter_switch` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the step to the next vendor's model after a content filter: the key that put the
/// member into the request, with its value, and the two ways out. The request is not sent again without the member.
pub fn predates_content_filter_other_vendor_words() -> String {
    "this stage predates the step to the next vendor's model after a content filter, so it cannot start a run with run.content_filter_other_vendor = false; run `ham config unset run.content_filter_other_vendor` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the setting that lets a delivery to a repository take workflow files (issue 1319): the key that
/// put the member into the request, with its value, and the two ways out. The request is not sent again without the member.
pub fn predates_delivery_workflow_files_words() -> String {
    "this stage predates the setting that lets a pull request take workflow files, so it cannot start a run with run.delivery_workflow_files = true; run `ham config unset run.delivery_workflow_files` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates a run's own silence limit (issue 1355): the value in minutes that put the member into the
/// request, under both of its names (`run.silence_minutes` and `--silence-minutes`, because the request does not say which one set it), and
/// the ways out. The request is not sent again without the member, because the run must not look as if it had taken the limit.
pub fn predates_run_silence_words(minutes: u32) -> String {
    format!(
        "this stage predates a per-run silence limit, so it cannot start a run with run.silence_minutes = {minutes} (or --silence-minutes {minutes}); run `ham config unset run.silence_minutes`, drop --silence-minutes, or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    )
}

/// What `ham` says when the stage predates the switch of the one more try at `high` after a content filter (issue 1198): the key that put
/// the member into the request, with its value, and the two ways out. The request is not sent again without the member.
pub fn predates_content_filter_lower_effort_words() -> String {
    "this stage predates the switch of the one more try at high after a content filter, so it cannot start a run with run.content_filter_lower_effort = false; run `ham config unset run.content_filter_lower_effort` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the switch of where the pull request of a run started from another branch points (issue 1114): the
/// key that put the member into the request, with its value, and the two ways out. The request is not sent again without the member, because the
/// run must not look as if it had taken the setting.
pub fn predates_pr_into_base_words() -> String {
    "this stage predates the switch of where the pull request of a run started from another branch points, so it cannot start a run with run.pr_into_base = false; run `ham config unset run.pr_into_base` or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the retries after the engine's idle timeout (issues 1130 and 1138): the key that put the member
/// into the request, with its value, and the two ways out. Such a stage keeps its own count of resumes on the chosen route, and the
/// request is not sent again without the member, because the run must not look as if it had taken the setting.
pub fn predates_idle_timeout_retries_words(retries: u32) -> String {
    format!(
        "this stage predates the retries after the engine's idle timeout, so it cannot start a run with run.idle_timeout_retries = {retries}; run `ham config unset run.idle_timeout_retries` or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    )
}

/// What `ham` says when the stage predates held runs (issue 1145): what the run was to wait for (`condition`) and the two ways out. The
/// request is not sent again without the member: a run that was meant to wait must not start at once.
pub fn predates_held_runs_words(condition: &str) -> String {
    format!(
        "this stage predates held runs, so it cannot hold this run until {condition}; start the run without --start-at and --after, or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    )
}

/// Row R43: what `ham` says when the stage cannot start a run again on a clock: it predates the `schedule` member (its strict request type
/// refuses it), or it declares the member and does not serve it (422 `schedule-not-served`). The request is not sent again without the
/// member: a run that was meant to repeat must not start once.
pub fn predates_schedule_words() -> String {
    "this stage predates repeating runs, so it cannot start this run again on a clock; start the run without --every, or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates attachments that are not text (protocol 1.69.0): the files the request carried as base64
/// (`names`, their plain file names) and the two ways out. Such a stage cannot place a file's bytes, so the request is not sent again
/// without them.
pub fn predates_binary_attachments_words(names: &[&str]) -> String {
    let named = match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    format!(
        "this stage predates attachments that are not text, so it cannot start a run with {named} attached; attach text files only or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    )
}

/// The code of the answer `ham` gives itself when the stage predates empty attachments (issue 1432, protocol 1.91.0): it names the stage, and
/// `ham update` is the remedy (it updates a stage the caller runs).
pub const EMPTY_ATTACHMENTS_NEEDS_UPDATE: &str = "empty-attachments-needs-update";

/// What `ham` says when the stage predates empty attachments (issue 1432): the first empty file of the request (`names`, cut as
/// `AttachmentError::new` cuts a name: 40 characters at most, every character that is not printable ASCII as `?`) and the two ways out. Such a
/// stage refuses a file of no byte, so the request is not sent again without it. More than one empty file names the first and no count, so
/// the sentence stays within the 240 characters of `ham_core::update::needs_update_sentence_ok`.
pub fn predates_empty_attachments_words(names: &[&str]) -> String {
    let first = names
        .first()
        .and_then(|n| AttachmentError::new(Some(n), AttachmentProblem::Empty).name)
        .unwrap_or_default();
    if names.len() > 1 {
        format!(
            "this stage predates empty attachments, so it cannot take {first} and the other empty files; give the files a byte or update the stage (run ham update; ask the person who runs the stage if that is not you)"
        )
    } else {
        format!(
            "this stage predates empty attachments, so it cannot take {first}; give the file a byte or update the stage (run ham update; ask the person who runs the stage if that is not you)"
        )
    }
}

/// Issue 1432: a stage before protocol 1.91.0 refuses a file of no byte with 400 `invalid-attachments` and the words of
/// `AttachmentProblem::Empty` for that file. When `req` carries such an item and `result` is that refusal, the answer is `ham`'s own 409
/// [`EMPTY_ATTACHMENTS_NEEDS_UPDATE`] with [`predates_empty_attachments_words`] and the stage's request id. The stage refuses before it
/// writes anything, and uploads are PUT only after a 202, so nothing was uploaded. Every other answer keeps the stage's own words.
pub fn older_stage_refused_empty<T>(
    req: &StartDirectRunRequest,
    result: Result<T, ApiError>,
) -> Result<T, ApiError> {
    let empty: Vec<&str> = req
        .attachments
        .iter()
        .filter(|a| a.content.is_empty())
        .map(|a| a.name.as_str())
        .chain(
            req.uploads
                .iter()
                .filter(|u| u.size == 0)
                .map(|u| u.name.as_str()),
        )
        .collect();
    match result {
        Err(ApiError::Http { status: 400, error })
            if error.code == "invalid-attachments"
                && empty.iter().any(|n| {
                    error.message
                        == AttachmentError::new(Some(n), AttachmentProblem::Empty).to_string()
                }) =>
        {
            Err(ApiError::Http {
                status: 409,
                error: WireError {
                    code: EMPTY_ATTACHMENTS_NEEDS_UPDATE.into(),
                    message: predates_empty_attachments_words(&empty),
                    request_id: error.request_id,
                },
            })
        }
        other => other,
    }
}

/// What `ham` says when the stage predates the run's own test command file (`--test-command`): the option that put the member into the request
/// and the two ways out. Such a stage would run the repository's own commands, so the request is not sent again without the member.
pub fn predates_test_command_words() -> String {
    "this stage predates the test commands sent with a run, so it cannot start a run with --test-command; start the run without it or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the repositories a run reads (`--read`, protocol 1.71.0): the option that put the member into the
/// request and the two ways out. Such a stage would start the run without the copies, so the request is not sent again without the member.
pub fn predates_read_repos_words() -> String {
    "this stage predates repositories read by a run, so it cannot start a run with --read; start the run without it or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// What `ham` says when the stage predates the branches a run fetches into its clone (`--fetch-branch`, protocol 1.80.0, issue 1193): one
/// sentence that names the option and `ham update`. Such a stage would start the run without the branches the prompt may count on, so the
/// request is not sent again without the member.
pub fn predates_fetch_branches_words() -> String {
    "this stage predates branches fetched into a run, so it cannot start a run with --fetch-branch; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run without it".to_string()
}

/// What `ham` says when the stage predates a pinned start commit (`--base <branch>@<commit>`, the `requiredBaseSha` member, protocol 1.89.0,
/// issue 1365): one sentence that names the option and `ham update`. Such a stage would start the run from the branch tip as it is, which
/// may be another commit, so the request is not sent again without the member.
pub fn predates_required_base_words() -> String {
    "this stage predates a pinned start commit, so it cannot start a run with --base <branch>@<commit>; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run with --base <branch> alone".to_string()
}

/// What `ham` says when the stage predates a review of a later commit (`ham continue <runId> --review --head <commit>`, issue 1503): one
/// sentence that names the option and `ham update`. The members the start carries are older than the option, and a stage before it refuses
/// them together before it writes anything, so nothing was started.
pub fn predates_review_head_words() -> String {
    "this stage predates a review of a later commit, so it cannot start a review with --head; nothing was started. Update the stage with ham update (ask the person who runs the stage if that is not you), or review the head the run delivered without --head".to_string()
}

/// What `ham` says when the stage predates the scan of attached files (`--allow-attached-secrets`, the `allowAttachedSecrets` member, protocol
/// 1.90.0, issue 1400): one sentence that names the option and `ham update`. Such a stage has no scan of the files of `--attach` to allow, so
/// the request is not sent again without the member.
pub fn predates_allow_attached_secrets_words() -> String {
    "this stage predates the scan of attached files, so it cannot start a run with --allow-attached-secrets; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run without it".to_string()
}

/// What `ham` says when the stage predates test-account access:
/// one sentence that names the option and `ham update`. Such a stage would start the run without the access it
/// asked for, so the request is not sent again without the member.
pub fn predates_test_account_words() -> String {
    "this stage predates test-account access, so it cannot start a run with --test-account; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run without --test-account".to_string()
}

/// What `ham` says when the stage predates session watches (issue 1245, protocol 1.82.0): a start with `--session` (the `watchSession` member)
/// and the ack route of `ham watch --session <name> --ack`. A stage that predates the member would start a run nobody watches, so the request
/// is not sent again without the member.
pub fn predates_session_watch_words() -> String {
    "this stage predates session watches, so it cannot register a run with --session or record an acknowledgment; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run without --session".to_string()
}

/// What `ham` says when the stage predates risk decisions: `ham risk record` and `ham risk calibration` on a stage
/// that answers their routes with 404 `no such route`. One sentence that names the update of the stage; nothing was recorded.
pub fn predates_risk_decisions_words() -> String {
    "this stage predates risk decisions, so it cannot record a decision or count them; update the stage with setup.sh --update (or ham update; ask the person who runs the stage if that is not you); nothing was recorded".to_string()
}

/// The 404 of a stage that predates the routes of `ham risk` as the code `stage-predates-risk-decisions` with
/// [`predates_risk_decisions_words`]; any other answer (another caller's run is a 404 with other words) stays as it is.
fn risk_route_missing<T>(r: Result<T, ApiError>) -> Result<T, ApiError> {
    match r {
        Err(ApiError::Http { status: 404, error }) if error.message == "no such route" => {
            Err(ApiError::Http {
                status: 404,
                error: WireError {
                    code: "stage-predates-risk-decisions".into(),
                    message: predates_risk_decisions_words(),
                    request_id: error.request_id,
                },
            })
        }
        other => other,
    }
}

/// What `ham` says when the stage does not serve ticket keys: a start with `--ref` (the `externalRef` member) on a stage that
/// predates protocol 1.84.0, whose strict request type does not know the member, or on a stage of 1.84.0 that declares it and answers 422
/// `external-ref-not-served`. One sentence that names the option and `ham update`. Such a stage would start a run that no list of the ticket
/// finds, so the request is not sent again without the member.
pub fn predates_ticket_keys_words() -> String {
    "this stage predates ticket keys, so it cannot start a run with --ref; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run without --ref".to_string()
}

/// What `ham` says when the stage predates tags at start (issue 1315): a start with `--tag` (the `tags` member) on a stage whose strict request
/// type does not know the member, or on a stage that declares it and answers 422 `tags-not-served`. One sentence that names the option and
/// both ways out: a start without `--tag` and the tags added afterwards with `ham tag` (or `/tag`), or the stage updated. Such a stage would
/// start a run without the tags the person asked for, so the request is not sent again without the member.
pub fn predates_start_tags_words() -> String {
    "this stage predates tags at start, so it cannot start a run with --tag; start the run without --tag and add the tags afterwards with ham tag <runId> <tag>... (or /tag in the terminal app), or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// [`predates_start_tags_words`] for a client with several backends (issue 1315): the backend the start went to and the version it reported,
/// in the form of the older-stage sentence of `--check`, and `ham update`, which updates every backend. `version` is `None` when the backend
/// reported none this client can read.
pub fn predates_start_tags_words_of(alias: &str, version: Option<&str>) -> String {
    let opening = version.map_or_else(
        || format!("backend {alias} reports no version and may predate"),
        |v| format!("backend {alias} is v{v}, which predates"),
    );
    format!(
        "{opening} tags at start, so it cannot start a run with --tag; start the run without --tag and add the tags afterwards with ham tag <runId> <tag>... (or /tag in the terminal app), or update it with ham update, which updates every backend, or ask the person who runs that stage"
    )
}

/// What `ham` says when the stage predates files uploaded before a run starts (issue 1146, protocol 1.74.0): a file of `--attach` that does
/// not fit in one request, and the two ways out. Such a stage would start the run without the file, so the request is not sent again without
/// the member.
pub fn predates_uploads_words() -> String {
    "this stage predates files uploaded before a run starts, so it cannot take a file of --attach that does not fit in one request; attach smaller files or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string()
}

/// An end of a start that the client makes itself while it uploads a file (issue 1146): `status` is the answer that led to it.
fn upload_end(status: u16, code: &str, message: String) -> ApiError {
    ApiError::Http {
        status,
        error: WireError {
            code: code.into(),
            message,
            request_id: None,
        },
    }
}

/// Issue 1146: an answer of the retry or the resume route that waits for a file to upload (`upload`, a `202`) started nothing: the new run
/// waits for files `ham` uploaded for the earlier run, which neither route brings. A stage of this build refuses such a call itself (409
/// [`ham_core::attachments::UPLOADS_NOT_CARRIED`]); for a stage that answers `202`, `ham` ends the call with the same code and words, which
/// name the run the stage recorded, and uploads nothing.
fn no_start_for_uploads(
    source: &str,
    retry: bool,
    resp: StartRunResponse,
) -> Result<StartRunResponse, ApiError> {
    if resp.upload.is_none() {
        return Ok(resp);
    }
    Err(upload_end(
        202,
        ham_core::attachments::UPLOADS_NOT_CARRIED,
        ham_core::attachments::uploads_not_carried(source, retry, Some(&resp.run_id)),
    ))
}

/// The `<Code>` of an S3 error answer, when the body has one.
fn s3_code(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let start = text.find("<Code>")? + "<Code>".len();
    let end = text[start..].find("</Code>")? + start;
    Some(text[start..end].to_string())
}

/// How S3's answer `r` failed, for a person: the sentence of a throttle (HTTP 429, or `SlowDown` whatever status carries it), else its status.
pub(crate) fn s3_said(r: &Response) -> String {
    match r.status == 429 || s3_code(&r.body).as_deref() == Some("SlowDown") {
        true => asked_to_slow_down("S3"),
        false => format!("HTTP {}", r.status),
    }
}

/// The bytes `start` to `end` of the object of `size` bytes at `url`, from S3's answer `r` to the GET of that range; else why it is not them.
pub(crate) fn ranged_bytes(
    r: Response,
    url: &str,
    (start, end): (u64, u64),
    size: u64,
) -> Result<Vec<u8>, String> {
    let want = format!("bytes {start}-{end}/{size}");
    let got = r.headers.get("content-range").cloned().unwrap_or_default();
    let (len, all) = (r.body.len() as u64, end - start + 1);
    let why = match r.status {
        206 if got != want => format!("Content-Range {got:?}, expected {want:?}"),
        206 if len != all => format!("{len} bytes, expected {all}"),
        206 => return Ok(r.body),
        412 => "the object changed during the download; run the command again".into(),
        _ => s3_said(&r),
    };
    let url = crate::http::redact_url(url);
    Err(format!("GET {url} bytes={start}-{end}: {why}"))
}

/// The keys of the file behind the members of a request's `memoryGuard`, in registry order.
fn memory_guard_keys(m: &harness_protocol::direct::MemoryGuardOptions) -> Vec<&'static str> {
    [
        (m.enabled.is_some(), "run.memory_guard"),
        (m.floor_mib.is_some(), "run.memory_guard_floor_mib"),
        (m.interval_ms.is_some(), "run.memory_guard_every_ms"),
    ]
    .into_iter()
    .filter_map(|(set, key)| set.then_some(key))
    .collect()
}

/// What `ham` says when the stage predates the copy interval of a run: the key that put the member into the request, with its value, and
/// the two ways out.
///
/// The member comes from `run.copy_every_seconds` or from `run.copy_every_minutes`, and the request does not say which. `set_by` is the key
/// of the config file that set it, from a caller that resolved the run (`ResolvedRun::copy_interval_key`): the words name that key alone, so the
/// `ham config unset` they print changes the file. A caller that does not know the key passes `None`: seconds that are no whole minutes can only
/// come from the seconds key, and whole minutes name the minutes key first and the seconds key beside it.
pub fn predates_copy_interval_words(snapshot_every_s: u32, set_by: Option<Key>) -> String {
    let seconds = || {
        format!(
            "this stage predates the copy interval of a run, so it cannot start a run with run.copy_every_seconds = {snapshot_every_s}; run `ham config unset run.copy_every_seconds` or update the stage (run ham update; ask the person who runs the stage if that is not you)"
        )
    };
    match set_by {
        Some(Key::RunCopyEveryMinutes) => format!(
            "this stage predates the copy interval of a run, so it cannot start a run with run.copy_every_minutes = {}; run `ham config unset run.copy_every_minutes` or update the stage (run ham update; ask the person who runs the stage if that is not you)",
            snapshot_every_s / 60
        ),
        Some(_) => seconds(),
        None if snapshot_every_s.is_multiple_of(60) => format!(
            "this stage predates the copy interval of a run, so it cannot start a run with run.copy_every_minutes = {} (or run.copy_every_seconds = {snapshot_every_s}, whichever your config sets); run `ham config unset run.copy_every_minutes` (or `ham config unset run.copy_every_seconds`) or update the stage (run ham update; ask the person who runs the stage if that is not you)",
            snapshot_every_s / 60
        ),
        None => seconds(),
    }
}

/// True for the answer of a stage whose copy interval starts at one minute to a request that names
/// fewer seconds: its control-api answers `400 bad-request` with the member, the number and its own range, "snapshotEveryS is <n> seconds; it
/// must be 60 to 3600...". Only `run.copy_every_seconds` can name fewer than 60 seconds.
fn refuses_short_copy_interval(error: &WireError, snapshot_every_s: u32) -> bool {
    snapshot_every_s < 60
        && error.code == "bad-request"
        && error.message.starts_with(&format!(
            "snapshotEveryS is {snapshot_every_s} seconds; it must be 60 to "
        ))
}

/// What `ham` says when the stage takes no copy interval under one minute: the key with its value, and the ways out.
pub fn predates_short_copy_interval_words(snapshot_every_s: u32) -> String {
    format!(
        "this stage predates copy intervals under one minute, so it cannot start a run with run.copy_every_seconds = {snapshot_every_s}; set it to 60 or more, run `ham config unset run.copy_every_seconds` or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    )
}

/// What `ham` says when the stage predates the choice of an engine.
pub fn predates_engine_choice_words(engine: &str) -> String {
    format!(
        "this stage predates the choice of an engine, so it cannot run on {engine}; run without --engine (or set default_engine to the default) or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    )
}

/// What `ham` says when the stage predates engine settings: the stage is older than this `ham`, the keys the user set are named and so is the
/// command that removes each one.
pub fn predates_words(cfg: &harness_protocol::direct::EngineConfig) -> String {
    let keys: Vec<&str> = harness_protocol::direct::keys_for(&cfg.engine)
        .unwrap_or(&[])
        .iter()
        .filter(|row| cfg.get(row.path).is_some())
        .map(|row| row.path)
        .collect();
    format!(
        "this stage predates engine settings; run `ham engine {} unset <key>` or update the stage (run ham update; ask the person who runs the stage if that is not you) (keys set: {})",
        cfg.engine,
        if keys.is_empty() {
            "none".to_string()
        } else {
            keys.join(", ")
        }
    )
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum ApiError {
    #[error("HTTP {status}: {} ({})", error.message, error.code)]
    Http { status: u16, error: WireError },
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("decode {what}: {msg}")]
    Decode { what: String, msg: String },
}

impl ApiError {
    pub fn is_retryable(&self) -> bool {
        match self {
            ApiError::Http { status, .. } => later_status(*status),
            ApiError::Transport(t) => t.is_retryable(),
            ApiError::Decode { .. } => false,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            ApiError::Http { status, .. } => Some(*status),
            _ => None,
        }
    }
}

/// Whether a failed start is the refusal of a stage that is being updated: 409 with the code [`ham_core::update::STAGE_UPDATING`]. A deploy holds the
/// stage then, and the stage starts no new runs until it ends.
pub fn stage_updating(e: &ApiError) -> bool {
    matches!(e, ApiError::Http { status: 409, error } if error.code == ham_core::update::STAGE_UPDATING)
}

/// The stage's sentence when a start was refused because the stage has not allowed its repository (issue 1164): 422 with the code
/// [`ham_core::allowlist::REPO_NOT_ALLOWED`], made safe for the terminal. No run exists for such a start.
pub fn repo_not_allowed(e: &ApiError) -> Option<String> {
    match e {
        ApiError::Http { status: 422, error }
            if error.code == ham_core::allowlist::REPO_NOT_ALLOWED =>
        {
            Some(ham_core::sanitize::sanitize_line(&error.message))
        }
        _ => None,
    }
}

/// Issue 1276: whether a failed start (or check of a start) is the refusal of a stage whose tokens-per-minute quota of the model is 0 in its account: 422
/// with the code [`ham_core::backends::MODEL_QUOTA_ZERO`]. No run exists for such a start.
pub fn model_quota_zero(e: &ApiError) -> bool {
    matches!(e, ApiError::Http { status: 422, error } if error.code == ham_core::backends::MODEL_QUOTA_ZERO)
}

/// Issue 1201: whether the check of a start was answered by a stage that predates the route: 404 `not-found` whose message holds `no such route`, as
/// the handler answers a path it does not know. The 404 of a check whose `--after` names no run of the caller holds another message.
pub fn check_route_missing(e: &ApiError) -> bool {
    matches!(e, ApiError::Http { status: 404, error } if error.code == "not-found" && error.message.contains("no such route"))
}

/// The words for a start that failed (`POST /v1/direct/runs`, a follow-up included). The refusal of a stage that is being updated, and the refusal of a
/// repository the stage has not allowed, are the service's one sentence, shown alone and made safe for the terminal: the route and the status say nothing a
/// person can act on. Every other failure reads as the client words every API failure.
pub fn start_failure(e: &ApiError) -> String {
    match e {
        ApiError::Http { error, .. } if stage_updating(e) => {
            ham_core::sanitize::sanitize_line(&error.message)
        }
        _ => repo_not_allowed(e).unwrap_or_else(|| e.to_string()),
    }
}

/// The two ways out that end the sentence of [`older_backend_line`]. A sentence that asks for an update names the product's own update command,
/// and the list to pick from is the stage's, which `ham models --server` prints.
const OLDER_BACKEND_WAYS_OUT: &str = "Update the stage (run ham update), or pick a model it lists (ham models --server shows the stage's list).";

/// The sentence `ham` adds when a stage refuses a start because its model list lacks a model this client lists, or because it
/// predates issue 1278 and refuses a test command file this client's check let through ([`older_file_bounds_line`]). The list is compiled
/// into each binary, so a client that is newer than the stage can offer a model the stage does not know yet; the stage answers 422
/// `unknown-model` (or `model-not-smoked`) with its own list of ids, which does not say why a model that `ham models` shows is refused.
///
/// `e` is the failure of the start and `req` the request that was sent. `client` is this client's version and `backend` the version the
/// refusing answer carried in its version header, `None` when it carried none. Besides the 400 `invalid-test-command` of a file over the
/// earlier stages' bounds, the sentence is made only when all of this holds:
/// the answer is 422 with one of the two codes; this client's own list holds the request's model as selectable for the request's engine
/// (an id the client does not offer gets the service's words alone); and the backend is older than the client, or sent no version, which
/// only a backend that predates the version header does. A backend of the client's version or a newer one has the client's rows or later
/// ones, so updating the stage would not help and nothing is added; a value that is no version (the word a client with several backends
/// reads while their versions differ) names no backend, so nothing is added either. Nothing is substituted and nothing is sent again.
///
/// The model's name comes from this client's list and the version passed [`crate::version::compare`], which takes digits and one dot only,
/// so no text of the answer reaches the sentence.
pub fn older_backend_line(
    e: &ApiError,
    req: &StartDirectRunRequest,
    client: &str,
    backend: Option<&str>,
) -> Option<String> {
    if let ApiError::Http { status: 400, error } = e
        && error.code == "invalid-test-command"
    {
        return older_file_bounds_line(req, client, backend);
    }
    let ApiError::Http { status: 422, error } = e else {
        return None;
    };
    if !matches!(error.code.as_str(), "unknown-model" | "model-not-smoked") {
        return None;
    }
    let engine = req
        .engine
        .unwrap_or(harness_protocol::common::Engine::DEFAULT);
    let model = ham_core::models::builtin_catalog()
        .check(engine, &req.model)
        .ok()?;
    let runs = older_backend_words(client, backend)?;
    Some(format!(
        "This stage runs {runs}, which does not list {}. {OLDER_BACKEND_WAYS_OUT}",
        model.name
    ))
}

/// The words that name a backend older than `client`: `backend v<N.NN>`, or `an older backend` when the answer carried no version header;
/// `None` for a backend of the client's version or newer, and for a value that is no version.
fn older_backend_words(client: &str, backend: Option<&str>) -> Option<String> {
    match backend {
        None => Some("an older backend".to_string()),
        Some(v) if crate::version::compare(v, client) == Some(std::cmp::Ordering::Less) => {
            Some(format!("backend v{v}"))
        }
        Some(_) => None,
    }
}

/// The most test commands of one test command file that stages before issue 1278 run; this client's check has no such bound.
pub const EARLIER_STAGE_MAX_TEST_COMMANDS: usize = 12;
/// The most commands in all of one test command file that stages before issue 1278 run; this client's check allows
/// [`harness_protocol::direct::MAX_REPORT_STEPS`].
pub const EARLIER_STAGE_MAX_FILE_COMMANDS: usize = 32;

/// The sentence of [`older_backend_line`] for a test command file an older stage refused with 400 `invalid-test-command` (issue 1278): made
/// only when the request's file holds more than [`EARLIER_STAGE_MAX_TEST_COMMANDS`] test commands or more than
/// [`EARLIER_STAGE_MAX_FILE_COMMANDS`] commands, which this client's check lets through and such a stage refuses, and the backend is older
/// than the client or sent no version. A file within both bounds was refused for another reason, which the service's words name.
fn older_file_bounds_line(
    req: &StartDirectRunRequest,
    client: &str,
    backend: Option<&str>,
) -> Option<String> {
    let text = req.test_command.as_deref()?;
    let (mut tests, mut commands) = (0usize, 0usize);
    for (role, _) in text
        .lines()
        .filter_map(harness_protocol::direct::test_command_line)
    {
        commands += 1;
        if role == harness_protocol::direct::TestStepRole::Test {
            tests += 1;
        }
    }
    if tests <= EARLIER_STAGE_MAX_TEST_COMMANDS && commands <= EARLIER_STAGE_MAX_FILE_COMMANDS {
        return None;
    }
    let runs = older_backend_words(client, backend)?;
    Some(format!(
        "This stage runs {runs}, which takes at most {EARLIER_STAGE_MAX_TEST_COMMANDS} test commands and {EARLIER_STAGE_MAX_FILE_COMMANDS} commands from a test command file. Update the stage (run ham update; ask the person who runs the stage if that is not you), or shorten the file."
    ))
}

/// [`older_backend_line`] for the answer this client just got: its own version, and the backend's version as the refusing answer's header
/// reported it (the transport hands every answer of the control plane to [`crate::version`], errors included).
pub fn older_backend_note(e: &ApiError, req: &StartDirectRunRequest) -> Option<String> {
    older_backend_line(
        e,
        req,
        crate::version::CLIENT,
        crate::version::backend().as_deref(),
    )
}

/// [`start_failure`] for a start whose request is at hand, as one message for a screen (the New run screen, a follow-up). When
/// [`older_backend_note`] has a sentence it comes first and the service's words follow: the message area of the New run screen holds two
/// or three lines, and the service's list of ids alone fills them.
pub fn start_failure_for(e: &ApiError, req: &StartDirectRunRequest) -> String {
    let words = start_failure(e);
    match older_backend_note(e, req) {
        Some(line) => format!("{line} {words}"),
        None => words,
    }
}

/// What the screen says when the stage has no tag edit route (an older backend answers 404): the edits cannot be made, nothing is broken, and
/// a newer backend is the way out.
pub const TAGS_UNSUPPORTED: &str = "this stage cannot edit tags yet: it needs a newer backend (run ham update; ask the person who runs the stage if that is not you)";

/// Whether a failed tag edit is the answer of a stage without the route of tag edits: a 404 ([`tags_failure`] then says [`TAGS_UNSUPPORTED`]).
pub fn tags_route_missing(e: &ApiError) -> bool {
    e.status() == Some(404)
}

/// The words for a failed tag edit: [`TAGS_UNSUPPORTED`] for a 404, else the error as the client words every API failure.
pub fn tags_failure(e: &ApiError) -> String {
    if tags_route_missing(e) {
        TAGS_UNSUPPORTED.to_string()
    } else {
        e.to_string()
    }
}

/// Issue 1459: the shortest step of the lookup window between two tries: a policy whose longest wait is shorter steps by this.
pub const LOOKUP_STEP_FLOOR: Duration = Duration::from_millis(500);

/// Issue 569: what the tag explorer says while its find line holds text and the stage has no route of tag synonyms (an older backend answers
/// 404): the find line matches the tag text only, nothing is broken, and a newer backend is the way out, in the words of [`TAGS_UNSUPPORTED`].
pub const SYNONYMS_UNSUPPORTED: &str = "this stage cannot search tags by meaning yet: it needs a newer backend (run ham update; ask the person who runs the stage if that is not you)";

/// Issue 569: why the synonyms of the tag explorer could not be read: the stage has no route (a 404, [`SYNONYMS_UNSUPPORTED`]), or a
/// failure in the words the client gives every API failure. With several backends, a read that some
/// backends served and others did not is `Partial`: the explorer matches with the synonyms it got and the note names the backends that
/// gave none ([`partial_words`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SynonymsFailure {
    Unsupported,
    Failed(String),
    Partial(String),
}

impl SynonymsFailure {
    /// The words of the explorer's note.
    pub fn words(&self) -> String {
        match self {
            SynonymsFailure::Unsupported => SYNONYMS_UNSUPPORTED.to_string(),
            SynonymsFailure::Failed(text) | SynonymsFailure::Partial(text) => text.clone(),
        }
    }
}

/// Issue 569, review finding 1: what one read of the synonyms of every backend gave. `entries` holds the merged synonyms of the backends
/// that answered (one entry per comparison key of a tag, `runtag::grammar::key_of`); `partial` names the backends that gave none, when some did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SynonymsRead {
    pub entries: Vec<(String, Vec<String>)>,
    pub partial: Option<SynonymsFailure>,
}

/// The note of a read that some backends served, and the failure of a read that none served while one failed: `older` are the backends
/// that answered 404 (a stage before the route), `failed` the ones whose read failed, each with the error as the client words it. The
/// words of [`SYNONYMS_UNSUPPORTED`] belong to a read that every backend answered 404, so this note names the backends instead.
pub fn partial_words(older: &[String], failed: &[(String, String)]) -> String {
    let mut parts = Vec::new();
    match older {
        [] => {}
        [one] => parts.push(format!(
            "the backend {one} cannot search tags by meaning yet: it needs a newer backend (run ham update; ask the person who runs it if that is not you)"
        )),
        many => parts.push(format!(
            "the backends {} cannot search tags by meaning yet: they need a newer backend (run ham update; ask the person who runs them if that is not you)",
            many.join(", ")
        )),
    }
    for (alias, why) in failed {
        parts.push(format!("the synonyms of {alias} could not be read: {why}"));
    }
    parts.join("; ")
}

/// Merges the synonym reads of several backends, in config order, by the comparison key of a tag: the first backend's text of a tag
/// names it and every phrase is kept once, the first backend's first.
pub fn merge_synonyms(reads: Vec<Vec<(String, Vec<String>)>>) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (tag, phrases) in reads.into_iter().flatten() {
        let key = ham_core::runtag::grammar::key_of(&tag);
        let i = *at.entry(key).or_insert_with(|| {
            out.push((tag, Vec::new()));
            out.len() - 1
        });
        for p in phrases {
            if !out[i].1.contains(&p) {
                out[i].1.push(p);
            }
        }
    }
    out
}

/// Issue 569: the most pages one read of the synonyms follows; a stage that hands out more is read no further and the read fails.
pub const SYNONYM_PAGES_MAX: usize = 1_000;

/// Review of issue 1315: the words of the plane of several backends when none of them holds `run_id`
/// ([`ham_core::backends::not_found_message`], issue 1273), or `None` for every other error. That answer is a 404 `not-found` as well, and only
/// its message tells it from a stage without the route of tag edits ([`TAGS_UNSUPPORTED`]): it starts with the message's own opening for this
/// run, which the function of the message makes.
pub fn run_on_no_backend<'e>(e: &'e ApiError, run_id: &str) -> Option<&'e str> {
    let ApiError::Http { status: 404, error } = e else {
        return None;
    };
    let none = ham_core::backends::not_found_message(run_id, &[]);
    let opening = none.strip_suffix(')').unwrap_or(&none);
    (error.code == "not-found" && error.message.starts_with(opening)).then_some(&error.message)
}

pub struct Api<P> {
    pub(crate) plane: Arc<P>,
    retry: Retry,
    /// The backend every call of this Api is aimed at; `None` leaves the choice to the plane.
    pub(crate) target: Option<Arc<str>>,
    /// The deadline of one page of a list read on the timer and of one the person asked for, when the plane holds several backends.
    pub(crate) list_deadlines: (Duration, Duration),
    /// The rows of each backend's last good list read, in memory only: what stays on screen when a backend fails.
    pub(crate) seen: Arc<Mutex<BTreeMap<String, Vec<ham_core::run_index::RunRow>>>>,
    /// A start asks the stage to queue it while the stage is being updated (the query word `duringUpdate=wait`); the user's
    /// `run.wait_for_stage_update`, on by default.
    pub(crate) wait_during_update: bool,
    /// Issue 1527: a start asks for the delivery before the test report (the query word `reportAfter=1`): `cli::connect` sets it from the
    /// user's `run.report_after_delivery`.
    pub(crate) report_after_delivery: bool,
    /// Issue 1325: a read of the run list asks for each run's messages (`messages=1`, `ham_core::run_index::MESSAGES_QUERY`): `ham runs
    /// --json` alone.
    pub(crate) rows_with_messages: bool,
    /// Issue 1459: how long a call that is safe to repeat keeps trying while every try fails its lookup of the stage address, counted from the
    /// first try ([`Api::with_lookup_wait`]). Zero (the default of [`Api::new`] and of [`Api::with_retry`]) keeps the tries of [`Api::retry`].
    lookup_wait: Duration,
    /// Issue 1459: the line that says once that a command waits for the stage address; `None` says nothing.
    lookup_notice: Option<Arc<LookupNotice>>,
    /// Issue 1459: set when a call ended on a window that passed with no try connecting; a later call of this Api or a clone then makes the
    /// tries of [`Api::retry`] only. Any try that does not fail its lookup clears it.
    lookup_spent: Arc<AtomicBool>,
}

/// Issue 1459: the line a command says once on standard error when it keeps trying a call while the stage address does not resolve. The
/// sink takes the line; the flag lets it speak once, so one notice made for the process says it once per process.
pub struct LookupNotice {
    sink: Box<dyn Fn(&str) + Send + Sync>,
    said: AtomicBool,
}

impl LookupNotice {
    /// A notice that hands its one line to `sink` (a test collects it).
    pub fn new(sink: impl Fn(&str) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            sink: Box::new(sink),
            said: AtomicBool::new(false),
        })
    }

    /// The notice of a line command: the line goes to standard error, never to standard output.
    pub fn stderr() -> Arc<Self> {
        Self::new(|line| eprintln!("{line}"))
    }

    /// Says `line` unless this notice has spoken before.
    fn say_once(&self, line: &str) {
        if !self.said.swap(true, Ordering::SeqCst) {
            (self.sink)(line);
        }
    }
}

impl std::fmt::Debug for LookupNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LookupNotice")
            .field("said", &self.said.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

/// The lock of [`Api::seen`]; a poisoned lock still holds rows that are fine to read.
pub(crate) fn lock_seen(
    m: &Mutex<BTreeMap<String, Vec<ham_core::run_index::RunRow>>>,
) -> MutexGuard<'_, BTreeMap<String, Vec<ham_core::run_index::RunRow>>> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<P> Clone for Api<P> {
    fn clone(&self) -> Self {
        Self {
            plane: self.plane.clone(),
            retry: self.retry,
            target: self.target.clone(),
            list_deadlines: self.list_deadlines,
            seen: Arc::clone(&self.seen),
            wait_during_update: self.wait_during_update,
            report_after_delivery: self.report_after_delivery,
            rows_with_messages: self.rows_with_messages,
            lookup_wait: self.lookup_wait,
            lookup_notice: self.lookup_notice.clone(),
            lookup_spent: Arc::clone(&self.lookup_spent),
        }
    }
}

impl<P> std::fmt::Debug for Api<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api")
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

/// The longest the New run form waits for the answer of prompt help. The service's own limits are shorter.
pub const PROMPT_HELP_WAIT: Duration = Duration::from_secs(10);

pub(crate) fn json_headers(key: Option<&str>) -> Vec<(String, String)> {
    let mut h = vec![("content-type".to_string(), "application/json".to_string())];
    if let Some(k) = key {
        h.push(("idempotency-key".to_string(), k.to_string()));
    }
    h
}

/// `read`, ended as a timeout after `limit`.
async fn within<T>(
    limit: Duration,
    read: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    tokio::time::timeout(limit, read)
        .await
        .map_err(|_| TransportError::Timeout(format!("no answer in {} s", limit.as_secs())))?
}

impl<P: ControlPlane> Api<P> {
    pub fn new(plane: Arc<P>) -> Self {
        Self {
            plane,
            retry: Retry::default(),
            target: None,
            list_deadlines: (
                crate::api_multi::TIMER_DEADLINE,
                crate::api_multi::MANUAL_DEADLINE,
            ),
            seen: Arc::default(),
            wait_during_update: true,
            report_after_delivery: false,
            rows_with_messages: false,
            lookup_wait: Duration::ZERO,
            lookup_notice: None,
            lookup_spent: Arc::default(),
        }
    }

    /// Issue 1459: a call that is safe to repeat keeps trying for up to `wait` from its first try while every try fails its lookup of the
    /// stage address (`api_endpoint_lookup_wait_seconds`). The tries of [`Api::retry`] are a floor: a `wait` within their waits adds no try.
    #[must_use]
    pub fn with_lookup_wait(mut self, wait: Duration) -> Self {
        self.lookup_wait = wait;
        self
    }

    /// Issue 1459: this Api with no lookup window and no notice: the tries of [`Api::retry`] only, and nothing said on standard error. The
    /// terminal app that a line command opens (the dashboard of `ham watch`, a start or `ham continue` on a terminal) takes it, because the
    /// terminal app keeps the tries of before and a line on standard error would land on its screen.
    #[must_use]
    pub fn without_lookup_wait(mut self) -> Self {
        self.lookup_wait = Duration::ZERO;
        self.lookup_notice = None;
        self
    }

    /// Issue 1459: the line that says once that a command keeps trying while the stage address does not resolve.
    #[must_use]
    pub fn with_lookup_notice(mut self, notice: Arc<LookupNotice>) -> Self {
        self.lookup_notice = Some(notice);
        self
    }

    /// Issue 1325: whether a read of the run list asks the stage for each run's messages (`ham runs --json`).
    #[must_use]
    pub fn with_list_messages(mut self, on: bool) -> Self {
        self.rows_with_messages = on;
        self
    }

    /// Whether a start asks the stage to queue it while the stage is being updated (`run.wait_for_stage_update`).
    pub fn waiting_during_update(mut self, on: bool) -> Self {
        self.wait_during_update = on;
        self
    }

    /// Issue 1527: whether a start asks for the delivery before the test report (`run.report_after_delivery`).
    pub fn reporting_after_delivery(mut self, on: bool) -> Self {
        self.report_after_delivery = on;
        self
    }

    /// The path of a start with the query words of the user's settings. A stage that does not know a word ignores it.
    fn start_path(&self) -> String {
        use harness_protocol::direct::{
            DURING_UPDATE_QUERY, DURING_UPDATE_WAIT, REPORT_AFTER_ON, REPORT_AFTER_QUERY,
        };
        let words = [
            (
                self.wait_during_update,
                DURING_UPDATE_QUERY,
                DURING_UPDATE_WAIT,
            ),
            (
                self.report_after_delivery,
                REPORT_AFTER_QUERY,
                REPORT_AFTER_ON,
            ),
        ];
        let mut path = "/v1/direct/runs".to_string();
        for (i, (_, word, value)) in words.iter().filter(|w| w.0).enumerate() {
            let mark = if i == 0 { '?' } else { '&' };
            path.push_str(&format!("{mark}{word}={value}"));
        }
        path
    }

    /// A call site with a policy of its own: these tries and no lookup window (issue 1459), so it keeps exactly that policy.
    pub fn with_retry(mut self, retry: Retry) -> Self {
        self.retry = retry;
        self.lookup_wait = Duration::ZERO;
        self
    }

    pub fn retry(&self) -> Retry {
        self.retry
    }

    pub fn plane(&self) -> &Arc<P> {
        &self.plane
    }

    /// `call`, asked again while `again` says so: the tries and the first pause of [`Api::retry`], in the loop and with the jitter of the one
    /// policy (issue 1525).
    async fn asked<T, C: Future<Output = T>>(
        &self,
        again: impl Fn(&T) -> bool,
        call: impl FnMut() -> C,
    ) -> T {
        let now = std::time::Instant::now;
        let sleep = tokio::time::sleep;
        self.tries().run(now(), now, sleep, again, call).await.0
    }

    fn tries(&self) -> Tries {
        Tries {
            tries: self.retry.attempts,
            first_pause: self.retry.base,
            max_pause: Duration::MAX,
            bound: Duration::MAX,
        }
    }

    /// A ranged GET of a presigned URL, asked again after a network error, a throttle and a 5xx. Its waits are whole (0.5, 1, 2 and 4 s by
    /// default) and not drawn: one person waits for one file, so there is no crowd to spread, and a fault of up to 7.5 s costs no download.
    pub(crate) async fn fetched(
        &self,
        url: &str,
        range: (u64, u64),
        etag: Option<&str>,
    ) -> Result<Response, TransportError> {
        let tries = self.tries();
        let mut failed = 0;
        loop {
            let answer = self.plane.fetch(url, Some(range), etag).await;
            let later = match &answer {
                Ok(r) => later_status(r.status),
                Err(e) => e.is_retryable(),
            };
            failed += 1;
            if !later || failed >= tries.tries {
                return answer;
            }
            tokio::time::sleep(tries.ceiling(failed)).await;
        }
    }

    /// The read of Bedrock's data retention mode ([`ControlPlane::data_retention`]), asked again while Bedrock throttles it.
    pub(crate) async fn data_retention(&self) -> Option<Result<RetentionAnswer, TransportError>> {
        let slow = |a: &Option<Result<RetentionAnswer, _>>| matches!(a, Some(Ok(a)) if a.response.status == 429);
        self.asked(slow, || self.plane.data_retention(self.target()))
            .await
    }

    /// One CodeCommit operation ([`ControlPlane::codecommit`]), asked again after a throttle, a 5xx and a network error.
    pub(crate) async fn codecommit(
        &self,
        operation: &str,
        input: &serde_json::Value,
    ) -> Option<Result<Response, TransportError>> {
        let later = |a: &Option<Result<Response, TransportError>>| {
            a.as_ref().is_some_and(|a| match a {
                Ok(r) => {
                    later_status(r.status) || is_throttle_code(&crate::pull_requests::error_code(r))
                }
                Err(e) => e.is_retryable(),
            })
        };
        let call = || self.plane.codecommit(self.target(), operation, input);
        self.asked(later, call).await
    }

    pub(crate) async fn once<T: DeserializeOwned>(
        &self,
        what: &str,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<T, ApiError> {
        let r = self
            .plane
            .call_on(self.target.as_deref(), method, path, headers, body.to_vec())
            .await?;
        if !(200..300).contains(&r.status) {
            let error = wire_error(r.status, &r.body);
            return Err(ApiError::Http {
                status: r.status,
                error,
            });
        }
        serde_json::from_slice(&r.body).map_err(|e| ApiError::Decode {
            what: what.into(),
            msg: e.to_string(),
        })
    }

    pub(crate) async fn retried<T: DeserializeOwned>(
        &self,
        what: &str,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<T, ApiError> {
        self.tried(move || self.once(what, method, path, headers, body))
            .await
    }

    /// The tries of one call that is safe to repeat: [`Api::retried`] and the retried event reads. After a failed try:
    /// 1. while the error is retryable and tries of [`Api::retry`] are left, today's schedule (wait `base`, then twice as long each time);
    /// 2. else, when the try failed its lookup of the stage address, every try so far failed its lookup, a window is set
    ///    ([`Api::with_lookup_wait`]), it is not spent and less than the window has passed since the first try (issue 1459), wait the
    ///    smaller of the step and the time left, then try again. The step is the larger of the longest wait of the call's own policy
    ///    (`base` doubled `attempts - 2` times: 4 s for `Retry::default()`) and [`LOOKUP_STEP_FLOOR`] (500 ms);
    /// 3. else the call ends.
    ///
    /// The time is read when a try ends, so the time a lookup takes counts. Today's tries are a floor: a window up to the sum of today's
    /// waits adds no try.
    ///
    /// Why a try that ended in [`TransportError::Unresolved`] may be repeated without limit inside the window: no byte of that try left
    /// the client. The name lookup runs in hyper-util's connector before the TCP connect; a request is written only on an open
    /// connection; a pooled connection needs no lookup, so a try on one never ends this way; hyper-util sends a request again only when it
    /// was cancelled before it was written; and `ham` follows no redirects. A try that may have reached the stage (an answer of any
    /// status, a network error, a timeout, any other error, or a success) ends the window for the call, which then has only the tries
    /// of today's policy that are left: nothing the stage may have received is sent more often than before, and no POST is sent twice
    /// because of the window.
    ///
    /// When two or more tries failed their lookup and the last one did too, the error is [`TransportError::UnresolvedAfter`] with the
    /// count and the time since the first try, whether a window was set or not; otherwise it is the last error unchanged. A call that
    /// ends on a window that passed with no try connecting marks the window spent (`lookup_spent`): a later call of this Api makes
    /// today's tries only, until a try does not fail its lookup. At the first failed lookup of a call whose window can add a try, the
    /// notice ([`Api::with_lookup_notice`]) says once that the command keeps trying.
    async fn tried<T, F, Fut>(&self, mut call: F) -> Result<T, ApiError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, ApiError>>,
    {
        let attempts = self.retry.attempts.max(1);
        let base = self.retry.base;
        let longest = base.saturating_mul(2u32.saturating_pow(attempts.saturating_sub(2)));
        // The step of the window: the policy's longest wait, and never under 500 ms, so a policy of its own with short waits does not
        // turn the window into a tight loop of lookups (issue 1459).
        let step = longest.max(LOOKUP_STEP_FLOOR);
        let todays: Duration = (0..attempts.saturating_sub(1))
            .map(|i| base.saturating_mul(2u32.saturating_pow(i)))
            .sum();
        let window = !self.lookup_wait.is_zero() && !self.lookup_spent.load(Ordering::SeqCst);
        let start = tokio::time::Instant::now();
        let mut wait = base;
        let mut attempt = 1;
        let mut lookups: u32 = 0;
        let mut every_try_unresolved = true;
        loop {
            let e = match call().await {
                Ok(v) => {
                    self.lookup_spent.store(false, Ordering::SeqCst);
                    return Ok(v);
                }
                Err(e) => e,
            };
            let unresolved = match &e {
                ApiError::Transport(TransportError::Unresolved(host)) => Some(host.clone()),
                _ => None,
            };
            match &unresolved {
                Some(host) => {
                    lookups += 1;
                    if lookups == 1
                        && every_try_unresolved
                        && window
                        && self.lookup_wait > todays
                        && let Some(notice) = &self.lookup_notice
                    {
                        notice.say_once(&format!(
                            "ham: the stage address does not resolve yet ({host}); trying again for up to {} s ({}). Ctrl-C to stop.",
                            self.lookup_wait.as_secs(),
                            Key::ApiEndpointLookupWaitSeconds.row().name
                        ));
                    }
                }
                None => {
                    every_try_unresolved = false;
                    self.lookup_spent.store(false, Ordering::SeqCst);
                }
            }
            if e.is_retryable() && attempt < attempts {
                tokio::time::sleep(wait).await;
                wait = wait.saturating_mul(2);
                attempt += 1;
                continue;
            }
            let spent = start.elapsed();
            let Some(host) = unresolved else {
                return Err(e);
            };
            if every_try_unresolved && window {
                if spent < self.lookup_wait {
                    tokio::time::sleep(step.min(self.lookup_wait - spent)).await;
                    attempt += 1;
                    continue;
                }
                self.lookup_spent.store(true, Ordering::SeqCst);
            }
            if lookups < 2 {
                return Err(e);
            }
            return Err(ApiError::Transport(TransportError::UnresolvedAfter {
                host,
                lookups,
                over: spent,
            }));
        }
    }

    /// `POST /v1/direct/runs`: safe to repeat because every retry sends the same `Idempotency-Key`, so the
    /// API returns one run.
    ///
    /// A stage that was deployed before the `engineConfig` member existed refuses the request with `400 bad-request` ("unknown field"); that one
    /// answer, for a request that carries the member, becomes the code `stage-predates-engine-settings` and the words of [`predates_words`]. The
    /// request is not sent again without the member: a setting the run did not get must not look as if it did.
    ///
    /// The same holds for the copy interval of a run:
    /// the answer of a stage that
    /// does not know that member becomes the code `stage-predates-copy-interval` and the words of [`predates_copy_interval_words`].
    ///
    /// And for the switch of the delivery note: the code
    /// `stage-predates-delivery-note` and the words of [`predates_delivery_note_words`].
    ///
    /// And for the switch of the goal text: the code
    /// `stage-predates-prompt-as-goal` and the words of [`predates_prompt_as_goal_words`].
    ///
    /// And for the setting that lets a pull request take workflow files (issue 1319, the `deliveryWorkflowFiles` member of
    /// `run.delivery_workflow_files = true`): the code `stage-predates-delivery-workflow-files` and the words of
    /// [`predates_delivery_workflow_files_words`].
    ///
    /// And for a run's own silence limit (issue 1355, the `providerSilenceS` member of `run.silence_minutes` or `--silence-minutes`): the code
    /// `stage-predates-run-silence` and the words of [`predates_run_silence_words`].
    ///
    /// And for a pinned start commit (issue 1365, the `requiredBaseSha` member of `--base <branch>@<commit>`): the code
    /// `stage-predates-required-base` and the words of [`predates_required_base_words`].
    ///
    /// And for the switch of the scan of attached files (issue 1400, the `allowAttachedSecrets` member of `--allow-attached-secrets`): the
    /// code `stage-predates-allow-attached-secrets` and the words of [`predates_allow_attached_secrets_words`].
    /// And for the ask for the stage's test-account access:
    /// the code `stage-predates-test-account` and the words of [`predates_test_account_words`].
    pub async fn start_direct_run(
        &self,
        req: &StartDirectRunRequest,
        idempotency_key: &str,
    ) -> Result<StartRunResponse, ApiError> {
        self.start_direct_run_set_by(req, idempotency_key, None)
            .await
    }

    /// [`Api::start_direct_run`] for a caller that resolved the run from the config file and knows which key of it set the copy interval of the
    /// request: the words for a stage that predates the member then name that key alone.
    pub async fn start_direct_run_set_by(
        &self,
        req: &StartDirectRunRequest,
        idempotency_key: &str,
        copy_key: Option<Key>,
    ) -> Result<StartRunResponse, ApiError> {
        self.start_direct_run_with_files(req, idempotency_key, copy_key, &[])
            .await
    }

    /// Issue 1146: [`Api::start_direct_run_set_by`] for a request that lists files to upload; `files` says where each one is. While the stage
    /// answers with the one file it waits for (`upload`, a `202`), `ham` PUTs that file with exactly the headers the stage named and sends the
    /// same start again with the same key and body, until the run starts. A PUT that S3 refuses because the object is there (412, an answer
    /// that was lost), because the URL expired, or with a fault of its own, is settled by the next start, which names the file again when it is
    /// missing. A file the stage asks for more often than the retry count allows, a file the start did not list, and a file S3 refuses because
    /// its bytes are not the ones `ham` hashed end the start with a sentence that names the file.
    pub async fn start_direct_run_with_files(
        &self,
        req: &StartDirectRunRequest,
        idempotency_key: &str,
        copy_key: Option<Key>,
        files: &[ham_core::attachments::LocalUpload],
    ) -> Result<StartRunResponse, ApiError> {
        let mut asked: BTreeMap<String, u32> = BTreeMap::new();
        // How S3 answered the last PUT that a later one may change.
        let mut said = String::new();
        // Issue 1157: a stage that predates `keepUploads` keeps every upload until its teardown, which is what the member asks for, so a start
        // it refuses for that member alone goes again without it, with the same key (the refusal comes before any claim).
        let without_keep: StartDirectRunRequest;
        let mut req = req;
        let mut resp = match self
            .start_direct_run_once(req, idempotency_key, copy_key)
            .await
        {
            Err(ApiError::Http { status: 400, error })
                if req.keep_uploads.is_some()
                    && names_member(
                        &error,
                        &serde_json::to_vec(req).unwrap_or_default(),
                        "keepUploads",
                    ) =>
            {
                without_keep = StartDirectRunRequest {
                    keep_uploads: None,
                    ..req.clone()
                };
                req = &without_keep;
                self.start_direct_run_once(req, idempotency_key, copy_key)
                    .await?
            }
            other => other?,
        };
        while let Some(target) = resp.upload.take() {
            let tries = asked.entry(target.name.clone()).or_insert(0);
            *tries += 1;
            if *tries > self.retry.attempts.max(1) {
                return Err(upload_end(
                    202,
                    "upload-not-taken",
                    format!(
                        "the stage still waits for the file {} after ham uploaded it {} times{said}; start the run again",
                        target.name,
                        *tries - 1
                    ),
                ));
            }
            let Some(file) = files.iter().find(|f| f.item.name == target.name) else {
                return Err(upload_end(
                    202,
                    "upload-unknown",
                    format!(
                        "the stage waits for a file {} that this start did not list; start the run again",
                        target.name
                    ),
                ));
            };
            said.clear();
            match self
                .plane
                .put_file(&target.url, &target.headers, &file.path)
                .await
            {
                Ok(r) if put_settled(&r) => {}
                Ok(r) if later_status(r.status) => said = format!(" ({})", s3_said(&r)),
                Ok(r) if s3_code(&r.body).as_deref() == Some("BadDigest") => {
                    return Err(upload_end(
                        r.status,
                        "upload-changed",
                        format!(
                            "the file {} changed after ham read it (its SHA-256 is no longer the one ham listed); start the run again",
                            file.path.display()
                        ),
                    ));
                }
                Ok(r) => {
                    return Err(upload_end(
                        r.status,
                        "upload-refused",
                        format!(
                            "the stage's bucket refused the upload of {} with HTTP {} {}",
                            file.path.display(),
                            r.status,
                            s3_code(&r.body).unwrap_or_default()
                        ),
                    ));
                }
                Err(e) if e.is_retryable() => {}
                Err(e) => return Err(e.into()),
            }
            resp = self
                .start_direct_run_once(req, idempotency_key, copy_key)
                .await?;
        }
        Ok(resp)
    }

    /// Issue 1315: the sentence for a stage that predates tags at start, for the backend this Api is aimed at: with several backends it names
    /// the backend and the version it reported ([`predates_start_tags_words_of`]), with one it is [`predates_start_tags_words`].
    fn predates_start_tags_sentence(&self) -> String {
        match (self.target(), self.plane().backend_view()) {
            (Some(alias), Some(view)) => predates_start_tags_words_of(
                alias,
                view.info(alias).and_then(|b| b.version.as_deref()),
            ),
            _ => predates_start_tags_words(),
        }
    }

    /// One `POST /v1/direct/runs` of [`Api::start_direct_run_set_by`], with the words for a stage that predates a member.
    async fn start_direct_run_once(
        &self,
        req: &StartDirectRunRequest,
        idempotency_key: &str,
        copy_key: Option<Key>,
    ) -> Result<StartRunResponse, ApiError> {
        let body = serde_json::to_vec(req).map_err(|e| ApiError::Decode {
            what: "StartDirectRunRequest".into(),
            msg: e.to_string(),
        })?;
        // The one limit of a request: what the platform takes in one call. A request over it is refused here, before a byte is sent, with
        // the words the service would use; the platform's own answer to it names nothing.
        if let Err(e) = harness_protocol::direct::check_request_body(&body, req) {
            return Err(ApiError::Http {
                status: 413,
                error: WireError {
                    code: "payload-too-large".into(),
                    message: e.to_string(),
                    request_id: None,
                },
            });
        }
        let path = self.start_path();
        let result = self
            .retried(
                "StartRunResponse",
                "POST",
                &path,
                &json_headers(Some(idempotency_key)),
                &body,
            )
            .await;
        // Issue 1432: a stage before protocol 1.91.0 refuses an empty file; the request is not sent again without it.
        let result = older_stage_refused_empty(req, result);
        let result = match (result, req.snapshot_every_s) {
            (Err(ApiError::Http { status: 400, error }), Some(snapshot_every_s))
                if names_copy_interval_member(&error, &body) =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-copy-interval".into(),
                        message: predates_copy_interval_words(snapshot_every_s, copy_key),
                        request_id: error.request_id,
                    },
                });
            }
            (Err(ApiError::Http { status: 400, error }), Some(snapshot_every_s))
                if refuses_short_copy_interval(&error, snapshot_every_s) =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-copy-interval".into(),
                        message: predates_short_copy_interval_words(snapshot_every_s),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // The switch of the delivery note, the `deliveryNote` member of `run.delivery_note = false`. The request is not sent again
        // without the member: a stage that predates it cannot leave the block out, and the run must not look as if it had.
        let result = match (result, req.delivery_note) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "deliveryNote") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-delivery-note".into(),
                        message: predates_delivery_note_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // The switch of reading a stopped session's storage back, the `recoverAfterStop` member of `run.recover_after_stop = false`.
        let result = match (result, req.recover_after_stop) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "recoverAfterStop") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-recover-after-stop".into(),
                        message: predates_recover_after_stop_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 888: the switch for the earlier run's records, the `removeEarlierRecords` member of `run.remove_earlier_records =
        // false`. A follow-up and a first request carry it; a user who keeps the default sends neither and never meets this refusal.
        let result = match (result, req.remove_earlier_records) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "removeEarlierRecords") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-remove-earlier-records".into(),
                        message: predates_remove_earlier_records_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // The switch of the goal text, `promptAsGoal` in the `goal` member of `run.prompt_as_goal = false`.
        let result = match (result, req.goal.and_then(|g| g.prompt_as_goal)) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "promptAsGoal") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-prompt-as-goal".into(),
                        message: predates_prompt_as_goal_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // The settings of the worker's memory guard, the `memoryGuard` member. The request is not sent again without the
        // member: a stage that predates it runs no guard, and the run must not look as if it had taken the settings.
        let result = match (result, req.memory_guard) {
            (Err(ApiError::Http { status: 400, error }), Some(m))
                if names_member(&error, &body, "memoryGuard") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-memory-guard".into(),
                        message: predates_memory_guard_words(&memory_guard_keys(&m)),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issues 1130 and 1138: the retries after the engine's idle timeout, the `idleTimeoutRetries` member. The request is not sent again
        // without the member.
        let result = match (result, req.idle_timeout_retries) {
            (Err(ApiError::Http { status: 400, error }), Some(n))
                if names_member(&error, &body, "idleTimeoutRetries") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-idle-timeout-retries".into(),
                        message: predates_idle_timeout_retries_words(n),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1145: a held run, the `startWhen` member. The request is not sent again without the member.
        let result = match (result, req.schedule.as_ref()) {
            // Row R43: a stage that predates the `schedule` member (its strict type refuses it), or one that declares it and does not serve
            // it. The request is not sent again without the member.
            (Err(ApiError::Http { status, error }), Some(_))
                if (status == 400 && names_member(&error, &body, "schedule"))
                    || (status == harness_protocol::planned::NOT_SERVED_STATUS
                        && error.code == harness_protocol::planned::SCHEDULE_NOT_SERVED) =>
            {
                return Err(ApiError::Http {
                    status,
                    error: WireError {
                        code: "stage-predates-schedules".into(),
                        message: predates_schedule_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        let result = match (result, req.start_when.as_ref()) {
            (Err(ApiError::Http { status: 400, error }), Some(w))
                if names_member(&error, &body, "startWhen") =>
            {
                let condition = match (&w.at, &w.after_run) {
                    (Some(at), _) => at.clone(),
                    (None, Some(run)) => format!("run {run} delivers"),
                    _ => String::new(),
                };
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-held-runs".into(),
                        message: predates_held_runs_words(&condition),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1151: the switch of the move to the same vendor's next model after a content filter, the `contentFilterSwitch` member of
        // `run.content_filter_switch = false`. The request is not sent again without the member.
        let result = match (result, req.content_filter_switch) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "contentFilterSwitch") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-content-filter-switch".into(),
                        message: predates_content_filter_switch_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1198: the switch of the one more try at `high` after a content filter, the `contentFilterLowerEffort` member of
        // `run.content_filter_lower_effort = false`. The request is not sent again without the member.
        let result = match (result, req.content_filter_lower_effort) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "contentFilterLowerEffort") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-content-filter-lower-effort".into(),
                        message: predates_content_filter_lower_effort_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 277: the step to the next vendor's model after a content filter, the `contentFilterOtherVendor` member of
        // `run.content_filter_other_vendor = false`. The request is not sent again without the member.
        let result = match (result, req.content_filter_other_vendor) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "contentFilterOtherVendor") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-content-filter-other-vendor".into(),
                        message: predates_content_filter_other_vendor_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1319: the setting that lets a delivery to a repository take workflow files, the `deliveryWorkflowFiles` member of
        // `run.delivery_workflow_files = true`. The request is not sent again without the member.
        let result = match (result, req.delivery_workflow_files) {
            (Err(ApiError::Http { status: 400, error }), Some(true))
                if names_member(&error, &body, "deliveryWorkflowFiles") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-delivery-workflow-files".into(),
                        message: predates_delivery_workflow_files_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1355: a run's own silence limit, the `providerSilenceS` member of `run.silence_minutes` or `--silence-minutes`. The request is
        // not sent again without the member.
        let result = match (result, req.provider_silence_s) {
            (Err(ApiError::Http { status: 400, error }), Some(seconds))
                if names_member(&error, &body, "providerSilenceS") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-run-silence".into(),
                        message: predates_run_silence_words(seconds / 60),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1114: the switch of where the pull request of a run started from another branch points, the `prIntoBase` member of
        // `run.pr_into_base = false`. The request is not sent again without the member.
        let result = match (result, req.pr_into_base) {
            (Err(ApiError::Http { status: 400, error }), Some(false))
                if names_member(&error, &body, "prIntoBase") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-pr-into-base".into(),
                        message: predates_pr_into_base_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Protocol 1.69.0: an attachment that is not text, the `encoding` member of an item of `attachments`. The request is not sent
        // again without the member: a stage that predates it cannot place the file's bytes.
        let binary: Vec<&str> = req
            .attachments
            .iter()
            .filter(|a| a.is_binary())
            .map(|a| a.name.as_str())
            .collect();
        let result = match result {
            Err(ApiError::Http { status: 400, error })
                if !binary.is_empty() && names_member(&error, &body, "encoding") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-binary-attachments".into(),
                        message: predates_binary_attachments_words(&binary),
                        request_id: error.request_id,
                    },
                });
            }
            other => other,
        };
        // The run's own test command file, the `testCommand` member. The request is not sent again without the member: a stage that
        // predates it would run the repository's own commands, and the run must not look as if it had taken the user's.
        let result = match (result, req.test_command.is_some()) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "testCommand") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-test-command".into(),
                        message: predates_test_command_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // The repositories the run reads, the `readRepos` member (protocol 1.71.0). The request is not sent again without the member: a stage
        // that predates it would start the run without the copies the prompt may count on.
        let result = match (result, !req.read_repos.is_empty()) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "readRepos") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-read-repos".into(),
                        message: predates_read_repos_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1193: the branches the session's clone gets, the `fetchBranches` member (protocol 1.80.0). The request is not sent again
        // without the member: a stage that predates it would start the run without the branches the prompt may count on.
        let result = match (result, !req.fetch_branches.is_empty()) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "fetchBranches") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-fetch-branches".into(),
                        message: predates_fetch_branches_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1503: a review of a later commit names a pinned branch beside `continueFrom`. A stage before the option refuses the two
        // together (400 `invalid-base`, in the words below), and one before protocol 1.89.0 does not know the pin.
        let result = match (
            result,
            req.required_base_sha.is_some() && req.continue_from.is_some(),
        ) {
            (Err(ApiError::Http { status: 400, error }), true)
                if (error.code == "invalid-base"
                    && error.message.contains("does not go with continueFrom"))
                    || names_member(&error, &body, "requiredBaseSha") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-review-head".into(),
                        message: predates_review_head_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1365: the commit the run must start from, the `requiredBaseSha` member of `--base <branch>@<commit>` (protocol 1.89.0). The
        // request is not sent again without the member: a stage that predates it would start the run from whatever the branch holds.
        let result = match (result, req.required_base_sha.is_some()) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "requiredBaseSha") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-required-base".into(),
                        message: predates_required_base_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1400: the switch of the scan of attached files, the `allowAttachedSecrets` member of `--allow-attached-secrets` (protocol
        // 1.90.0). The request is not sent again without the member: a stage that predates it has no scan to allow.
        let result = match (result, req.allow_attached_secrets) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "allowAttachedSecrets") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-allow-attached-secrets".into(),
                        message: predates_allow_attached_secrets_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 773: the ask for the stage's test-account access, the `testAccount` member (protocol 1.90.0). The request is not sent again
        // without the member: a stage that predates it would start the run without the access it asked for.
        let result = match (result, req.test_account == Some(true)) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "testAccount") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-test-account".into(),
                        message: predates_test_account_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1245: the watch session of the run, the `watchSession` member (protocol 1.82.0). The request is not sent again without the
        // member: a stage that predates it would start a run that no watch of the session reports.
        let result = match (result, req.watch_session.is_some()) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "watchSession") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-session-watch".into(),
                        message: predates_session_watch_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 757: the ticket of the run, the `externalRef` member (protocol 1.84.0). A stage before 1.84.0 does not know the member; the
        // stage of the raise declares it and answers 422 `external-ref-not-served`. The request is not sent again without the member.
        let result = match (result, req.external_ref.is_some()) {
            (Err(ApiError::Http { status, error }), true)
                if (status == 400 && names_member(&error, &body, "externalRef"))
                    || (status == 422
                        && error.code == harness_protocol::planned::EXTERNAL_REF_NOT_SERVED) =>
            {
                return Err(ApiError::Http {
                    status,
                    error: WireError {
                        code: "stage-predates-ticket-keys".into(),
                        message: predates_ticket_keys_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1315: the person's tags of the start, the `tags` member. A stage before tags at start does not know the member; a stage that
        // declares it and does not serve it answers 422 `tags-not-served`. The request is not sent again without the member: the run would start
        // without the tags the person asked for.
        let result = match (result, !req.tags.is_empty()) {
            (Err(ApiError::Http { status, error }), true)
                if (status == 400 && names_member(&error, &body, "tags"))
                    || (status == 422
                        && error.code == harness_protocol::planned::TAGS_NOT_SERVED) =>
            {
                return Err(ApiError::Http {
                    status,
                    error: WireError {
                        code: "stage-predates-start-tags".into(),
                        message: self.predates_start_tags_sentence(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        // Issue 1146: the files that do not fit in one request, the `uploads` member (protocol 1.74.0). The request is not sent again without
        // the member: a stage that predates it would start the run without the files the prompt may count on.
        let result = match (result, !req.uploads.is_empty()) {
            (Err(ApiError::Http { status: 400, error }), true)
                if names_member(&error, &body, "uploads") =>
            {
                return Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-uploads".into(),
                        message: predates_uploads_words(),
                        request_id: error.request_id,
                    },
                });
            }
            (other, _) => other,
        };
        match (result, &req.engine_config, req.engine) {
            (Err(ApiError::Http { status: 400, error }), _, Some(engine))
                if names_engine_member(&error) =>
            {
                Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-engine-choice".into(),
                        message: predates_engine_choice_words(engine.as_str()),
                        request_id: error.request_id,
                    },
                })
            }
            (Err(ApiError::Http { status: 400, error }), Some(cfg), _)
                if names_engine_config(&error) =>
            {
                Err(ApiError::Http {
                    status: 400,
                    error: WireError {
                        code: "stage-predates-engine-settings".into(),
                        message: predates_words(cfg),
                        request_id: error.request_id,
                    },
                })
            }
            (other, _, _) => other,
        }
    }

    /// One page of the caller's runs, newest first: the first when `next` is `None`. The page token is percent-encoded in the query.
    async fn runs_page(&self, next: Option<&str>) -> Result<ListRunsResponse, ApiError> {
        let path = match next {
            Some(t) => format!("/v1/runs?nextToken={}", percent_encode(t)),
            None => "/v1/runs".to_string(),
        };
        self.retried("ListRunsResponse", "GET", &path, &[], &[])
            .await
    }

    /// The pages of the caller's runs, newest first, one after the other, until `enough` accepts the page just read or the list ends: the
    /// runs of every page read, in order. This is the one page loop of the plain list: [`Api::list_runs`] never has enough, and a caller
    /// that needs less of the list stops it. A page that fails fails the read: the pages read so far are never the result.
    async fn runs_until(
        &self,
        enough: impl Fn(&[RunSummary]) -> bool + Send,
    ) -> Result<Vec<RunSummary>, ApiError> {
        let mut out = Vec::new();
        let mut next: Option<String> = None;
        loop {
            let page = self.runs_page(next.as_deref()).await?;
            let stop = enough(&page.runs);
            out.extend(page.runs);
            match page.next_token {
                Some(t) if !stop && next.as_deref() != Some(t.as_str()) => next = Some(t),
                _ => return Ok(out),
            }
        }
    }

    /// Every page of the caller's runs, newest first.
    pub async fn list_runs(&self) -> Result<Vec<RunSummary>, ApiError> {
        if let Some(aliases) = self.multi_aliases() {
            let (rows, _) = self.multi_rows(aliases, true, false).await?;
            return Ok(rows.into_iter().map(|r| r.summary).collect());
        }
        self.runs_until(|_| false).await
    }

    /// The newest of the caller's runs that `want` accepts, `None` when the list holds none. The list
    /// comes newest first, so the read stops at the first page that holds such a run and asks for a later page only while every run read
    /// so far was refused. With several backends the merged list is read whole, as [`Api::list_runs`] reads it.
    pub async fn newest_run(
        &self,
        want: impl Fn(&RunSummary) -> bool + Send + Sync,
    ) -> Result<Option<RunSummary>, ApiError> {
        let runs = if self.multi_aliases().is_some() {
            self.list_runs().await?
        } else {
            self.runs_until(|page| page.iter().any(&want)).await?
        };
        Ok(runs.into_iter().find(want))
    }

    /// One answer of the run list and no more: the newest page is asked for and its runs are not kept. For a caller that needs what
    /// every answer of the backend carries and not the runs: `ham update` reads the backend's version from the header of the answer. With
    /// several backends every backend is read, as [`Api::list_runs`] reads them.
    pub async fn runs_answer(&self) -> Result<(), ApiError> {
        if self.multi_aliases().is_some() {
            return self.list_runs().await.map(|_| ());
        }
        self.runs_until(|_| true).await.map(|_| ())
    }

    /// Every page of the caller's runs as rows, newest first: the summaries with what the run index adds.
    /// A stage without the index sends bare summaries, and the rows then carry nothing more.
    pub async fn list_run_rows(&self) -> Result<Vec<ham_core::run_index::RunRow>, ApiError> {
        if let Some(aliases) = self.multi_aliases() {
            return self
                .multi_rows(aliases, true, false)
                .await
                .map(|(rows, _)| rows);
        }
        self.run_rows_within(Duration::MAX).await
    }

    /// Every page of the run list of the one backend this Api is aimed at. Each page has `page_limit`, its tries included.
    pub(crate) async fn run_rows_within(
        &self,
        page_limit: Duration,
    ) -> Result<Vec<ham_core::run_index::RunRow>, ApiError> {
        let filter = ham_core::run_index::RunFilter::default();
        let mut out = Vec::new();
        let mut next: Option<String> = None;
        loop {
            let page = within(page_limit, self.run_rows(&filter, next.as_deref())).await?;
            out.extend(page.runs);
            match page.next_token {
                Some(t) if next.as_deref() != Some(t.as_str()) => next = Some(t),
                _ => return Ok(out),
            }
        }
    }

    /// The name and its source (`ai`, `seed`) in the row of `run_id`, read the way the run screen follows a new run: one page of
    /// `GET /v1/runs?q=<run id>&since=<ten minutes ago>`, whose scan the server stops after that page, and one attempt, because the screen
    /// asks again every few seconds. `None` when the page holds no row of the run (an older run is outside the window) or its row has no name.
    pub async fn run_name_of(
        &self,
        run_id: &str,
    ) -> Result<Option<(String, Option<String>)>, ApiError> {
        let api = self.owner_of(run_id);
        let this = &api;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let filter = ham_core::run_index::RunFilter {
            q: Some(run_id.to_string()),
            since: Some(utc_rfc3339(now - NAME_WINDOW_SECS)),
            ..ham_core::run_index::RunFilter::default()
        };
        let path = format!("/v1/runs?{}", filter.to_query());
        let page: ham_core::run_index::RunRowsPage =
            this.once("RunRowsPage", "GET", &path, &[], &[]).await?;
        Ok(page
            .runs
            .into_iter()
            .find(|r| r.summary.run_id == run_id)
            .and_then(|r| r.name.map(|n| (n, r.name_source))))
    }

    /// One read of the Runs list for the screen: the timer ([`Refresh::Timer`]) reads the newest page only, so a long history does
    /// not load the server every second; `r` ([`Refresh::Manual`]) reads every page. The result is applied with [`RunsRead::apply`]
    /// against the list held at that moment, so two reads in flight cannot overwrite each other with a stale copy. On an error the
    /// caller keeps its list.
    pub async fn read_runs(&self, how: Refresh) -> Result<RunsRead, ApiError> {
        if let Some(aliases) = self.multi_aliases() {
            let all = how.pages() == Pages::All;
            let (rows, has_more) = self.multi_rows(aliases, all, how == Refresh::Timer).await?;
            let runs: Vec<RunSummary> = rows.into_iter().map(|r| r.summary).collect();
            return Ok(if all {
                RunsRead::All(runs)
            } else {
                RunsRead::First { runs, has_more }
            });
        }
        match how.pages() {
            Pages::All => self.list_runs().await.map(RunsRead::All),
            Pages::First => {
                let page = self.runs_page(None).await?;
                let has_more = page.next_token.is_some();
                Ok(RunsRead::First {
                    runs: page.runs,
                    has_more,
                })
            }
        }
    }

    /// A read of every page of the list ([`Refresh::Manual`]) that hands its newest page to `newest` as soon as it has it: when the first
    /// page carries a next token, `newest` is called once with that page ([`RunsRead::First`] with `has_more`) and its index entries,
    /// before the second page is asked for. A first page without a next token calls nothing, and neither does a client with several
    /// backends: the read is then one answer. A later page that fails fails the read; the pages read so far are never the result.
    pub async fn read_runs_whole(
        &self,
        newest: &mut (dyn FnMut(IndexedRead) + Send),
    ) -> Result<IndexedRead, ApiError> {
        self.read_runs_paged(Refresh::Manual, newest).await
    }

    /// [`Api::read_runs`] with what the run index holds about each row: the same route, read as rows that carry a title, a model and,
    /// the run's name with its source. A stage without the index sends bare summaries and gives no entries.
    pub async fn read_runs_indexed(&self, how: Refresh) -> Result<IndexedRead, ApiError> {
        self.read_runs_paged(how, &mut |_| {}).await
    }

    /// The read behind [`Api::read_runs_indexed`] and [`Api::read_runs_whole`]. Only a read of every page from one backend calls `newest`.
    async fn read_runs_paged(
        &self,
        how: Refresh,
        newest: &mut (dyn FnMut(IndexedRead) + Send),
    ) -> Result<IndexedRead, ApiError> {
        if let Some(aliases) = self.multi_aliases() {
            let all = how.pages() == Pages::All;
            let (rows, has_more) = self.multi_rows(aliases, all, how == Refresh::Timer).await?;
            let mut runs: Vec<RunSummary> = Vec::with_capacity(rows.len());
            let mut index: Vec<IndexEntry> = Vec::new();
            for r in rows {
                if r.title.is_some()
                    || r.model.is_some()
                    || r.name.is_some()
                    || r.tags.is_some()
                    || r.provider_detail.is_some()
                {
                    index.push(IndexEntry {
                        run_id: r.summary.run_id.clone(),
                        title: r.title.clone(),
                        model: r.model.clone(),
                        name: r.name.clone(),
                        name_source: r.name_source.clone(),
                        tags: r.tags.clone(),
                        provider_detail: r.provider_detail.clone(),
                        tags_from_parent: r.tags_from_parent.clone().unwrap_or_default(),
                    });
                }
                runs.push(r.summary);
            }
            return Ok(IndexedRead {
                read: if all {
                    RunsRead::All(runs)
                } else {
                    RunsRead::First { runs, has_more }
                },
                index,
            });
        }
        let filter = ham_core::run_index::RunFilter::default();
        let mut runs: Vec<RunSummary> = Vec::new();
        let mut index: Vec<IndexEntry> = Vec::new();
        let take = |rows: Vec<ham_core::run_index::RunRow>,
                    runs: &mut Vec<RunSummary>,
                    index: &mut Vec<IndexEntry>| {
            for r in rows {
                if r.title.is_some()
                    || r.model.is_some()
                    || r.name.is_some()
                    || r.tags.is_some()
                    || r.provider_detail.is_some()
                {
                    index.push(IndexEntry {
                        run_id: r.summary.run_id.clone(),
                        title: r.title.clone(),
                        model: r.model.clone(),
                        name: r.name.clone(),
                        name_source: r.name_source.clone(),
                        tags: r.tags.clone(),
                        provider_detail: r.provider_detail.clone(),
                        tags_from_parent: r.tags_from_parent.clone().unwrap_or_default(),
                    });
                }
                runs.push(r.summary);
            }
        };
        let mut first = true;
        match how.pages() {
            Pages::All => {
                let mut next: Option<String> = None;
                loop {
                    let page = self.run_rows(&filter, next.as_deref()).await?;
                    take(page.runs, &mut runs, &mut index);
                    match page.next_token {
                        Some(t) if next.as_deref() != Some(t.as_str()) => next = Some(t),
                        _ => break,
                    }
                    // More pages follow: the newest page goes to the caller before the second page is asked for.
                    if std::mem::take(&mut first) {
                        newest(IndexedRead {
                            read: RunsRead::First {
                                runs: runs.clone(),
                                has_more: true,
                            },
                            index: index.clone(),
                        });
                    }
                }
                Ok(IndexedRead {
                    read: RunsRead::All(runs),
                    index,
                })
            }
            Pages::First => {
                let page = self.run_rows(&filter, None).await?;
                let has_more = page.next_token.is_some();
                take(page.runs, &mut runs, &mut index);
                Ok(IndexedRead {
                    read: RunsRead::First { runs, has_more },
                    index,
                })
            }
        }
    }

    /// `POST /v1/tags/edit`: one batch of at most 40 edits, one result for each in request order. An edit
    /// is a set operation, so it is retried like the other state-idempotent POSTs: sent again it ends the same and answers `unchanged`. The caller
    /// judges success by the tags a result carries, not by the status alone. A stage without the route answers 404; see [`tags_failure`].
    pub async fn edit_tags(&self, req: &TagEditRequest) -> Result<TagEditResponse, ApiError> {
        req.validate().map_err(|e| ApiError::Decode {
            what: "TagEditRequest".into(),
            msg: e.to_string(),
        })?;
        let body = serde_json::to_vec(req).map_err(|e| ApiError::Decode {
            what: "TagEditRequest".into(),
            msg: e.to_string(),
        })?;
        self.retried(
            "TagEditResponse",
            "POST",
            "/v1/tags/edit",
            &json_headers(None),
            &body,
        )
        .await
    }

    /// `GET /v1/tags/synonyms`: every page of the caller's tag synonyms, each tag with its search phrases, in the stage's order.
    /// A page that fails fails the read: a part of the dictionary is never the result. A 404 is a stage before the route
    /// ([`SynonymsFailure::Unsupported`]). A token the stage hands out twice in a row, or more than [`SYNONYM_PAGES_MAX`] pages, ends the read
    /// as a failure.
    pub async fn tag_synonyms(&self) -> Result<Vec<(String, Vec<String>)>, SynonymsFailure> {
        let mut out = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..SYNONYM_PAGES_MAX {
            let path = match &next {
                Some(t) => format!("/v1/tags/synonyms?nextToken={}", percent_encode(t)),
                None => "/v1/tags/synonyms".to_string(),
            };
            let page: ham_core::runtag::wire::TagSynonymsResponse = self
                .retried("TagSynonymsResponse", "GET", &path, &[], &[])
                .await
                .map_err(|e| {
                    if e.status() == Some(404) {
                        SynonymsFailure::Unsupported
                    } else {
                        SynonymsFailure::Failed(e.to_string())
                    }
                })?;
            out.extend(page.synonyms);
            match page.next_token {
                Some(t) if next.as_deref() != Some(t.as_str()) => next = Some(t),
                Some(_) => {
                    return Err(SynonymsFailure::Failed(
                        "the stage sent the same page token twice".to_string(),
                    ));
                }
                None => return Ok(out),
            }
        }
        Err(SynonymsFailure::Failed(
            "the stage sent more pages of tag synonyms than ham reads".to_string(),
        ))
    }

    /// `GET /v1/tags/synonyms` of every backend, the way the run list reads every backend: each backend is
    /// asked at once with the deadline of a read the person asked for (`api_multi::MANUAL_DEADLINE`) and the answers are merged by the
    /// comparison key of a tag ([`merge_synonyms`]). A 404 is judged per backend: when every backend answers 404 the read is
    /// [`SynonymsFailure::Unsupported`]; when some do, the read holds their synonyms and `partial` names the others ([`partial_words`]).
    /// When none serves and one failed, the failure names each backend ([`partial_words`]). With one backend, or with this Api aimed at
    /// one, it is [`Api::tag_synonyms`].
    pub async fn tag_synonyms_of_every_backend(&self) -> Result<SynonymsRead, SynonymsFailure> {
        let Some(aliases) = self.multi_aliases() else {
            return self.tag_synonyms().await.map(|entries| SynonymsRead {
                entries,
                partial: None,
            });
        };
        self.plane.retry_down();
        let deadline = self.list_deadlines.1;
        let mut set = tokio::task::JoinSet::new();
        for (i, alias) in aliases.iter().cloned().enumerate() {
            let api = self.on(&alias);
            set.spawn(async move {
                let r = match tokio::time::timeout(deadline, api.tag_synonyms()).await {
                    Ok(r) => r,
                    Err(_) => {
                        api.plane.note_slow(&alias);
                        Err(SynonymsFailure::Failed(format!(
                            "no answer in {} s",
                            deadline.as_secs().max(1)
                        )))
                    }
                };
                (i, r)
            });
        }
        type Read = Result<Vec<(String, Vec<String>)>, SynonymsFailure>;
        let mut results: Vec<Option<Read>> = (0..aliases.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
                results[i] = Some(r);
            }
        }
        let mut read = Vec::new();
        let mut older = Vec::new();
        let mut failed = Vec::new();
        for (alias, r) in aliases.into_iter().zip(results) {
            match r {
                Some(Ok(entries)) => read.push(entries),
                Some(Err(SynonymsFailure::Unsupported)) => older.push(alias),
                Some(Err(e)) => failed.push((alias, e.words())),
                None => failed.push((alias, "the read ended without an answer".to_string())),
            }
        }
        // No backend served: every one answered 404 is the original sentence; any failure names each backend, the older ones and the
        // failed ones with why.
        if read.is_empty() {
            return Err(if failed.is_empty() {
                SynonymsFailure::Unsupported
            } else {
                SynonymsFailure::Failed(partial_words(&older, &failed))
            });
        }
        let partial = (!older.is_empty() || !failed.is_empty())
            .then(|| SynonymsFailure::Partial(partial_words(&older, &failed)));
        Ok(SynonymsRead {
            entries: merge_synonyms(read),
            partial,
        })
    }

    /// `POST /v1/prompt-help`: a clearer wording of `prompt` from the helper model, or none, with a state word. One attempt and no
    /// retry, because a person waits for the answer, and [`PROMPT_HELP_WAIT`] at the most. A stage of a release before the route answers
    /// 404 ([`ApiError::status`]). Only the New run form of the terminal app calls this; no command does.
    pub async fn prompt_help(&self, prompt: &str) -> Result<PromptHelpResponse, ApiError> {
        self.prompt_help_within(prompt, PROMPT_HELP_WAIT).await
    }

    /// [`Api::prompt_help`] with another limit (tests). An answer that does not come within `limit` is an error.
    pub async fn prompt_help_within(
        &self,
        prompt: &str,
        limit: Duration,
    ) -> Result<PromptHelpResponse, ApiError> {
        let body = serde_json::to_vec(&PromptHelpRequest {
            prompt: prompt.to_string(),
        })
        .map_err(|e| ApiError::Decode {
            what: "PromptHelpRequest".into(),
            msg: e.to_string(),
        })?;
        let headers = json_headers(None);
        let call = self.once(
            "PromptHelpResponse",
            "POST",
            "/v1/prompt-help",
            &headers,
            &body,
        );
        match tokio::time::timeout(limit, call).await {
            Ok(answer) => answer,
            Err(_) => Err(ApiError::Decode {
                what: "PromptHelpResponse".into(),
                msg: "no answer in time".into(),
            }),
        }
    }

    pub async fn get_run(&self, run_id: &str) -> Result<RunDetail, ApiError> {
        self.retried("RunDetail", "GET", &format!("/v1/runs/{run_id}"), &[], &[])
            .await
    }

    /// `GET /v1/runs/{runId}/test-report`: the summary of the run's test report; 404 for a run without one and on a stage
    /// before the route.
    pub async fn test_report(
        &self,
        run_id: &str,
    ) -> Result<harness_protocol::direct::TestReportSummary, ApiError> {
        let path = format!("/v1/runs/{run_id}/test-report");
        self.retried("TestReportSummary", "GET", &path, &[], &[])
            .await
    }

    /// Issue 1245: every event of one shard from its start, page after page: what a session watch reads of a run's harness shard on each
    /// read (EVT1: a cursor cannot return an event committed later with a smaller id). Each page is retried like [`Api::get_run`].
    pub async fn events_all(&self, run_id: &str, shard: u8) -> Result<Vec<Envelope>, ApiError> {
        self.drain_with(run_id, shard, None, true)
            .await
            .map(|p| p.events)
    }

    /// The caller's runs, newest first, page after page until a page holds a run created before `mark` (Unix seconds of the stage's own
    /// `createdAt`), the list ends, or `max_pages` pages were read (issue 1245: a session watch's look for runs registered since its last
    /// read). `None` reads every page. The flag is true when the page bound stopped the read before it reached the mark. With several
    /// backends the merged list is read whole, as [`Api::list_runs`] reads it.
    pub async fn runs_back_to(
        &self,
        mark: Option<i64>,
        max_pages: usize,
    ) -> Result<(Vec<RunSummary>, bool), ApiError> {
        let Some(mark) = mark.filter(|_| self.multi_aliases().is_none()) else {
            return self.list_runs().await.map(|r| (r, false));
        };
        let older = |r: &RunSummary| {
            harness_protocol::common::parse_utc_unix(&r.created_at).is_some_and(|t| t < mark)
        };
        let pages = std::sync::atomic::AtomicUsize::new(0);
        let runs = self
            .runs_until(|page| {
                let n = pages.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                n >= max_pages.max(1) || page.iter().any(older)
            })
            .await?;
        let bounded = !runs.iter().any(older)
            && pages.load(std::sync::atomic::Ordering::SeqCst) >= max_pages.max(1);
        Ok((runs, bounded))
    }

    /// `POST /v1/runs/{runId}/watch/ack` (issue 1245, `ham watch --session <name> --ack`): records one acknowledgment on the stage. The same
    /// id again is recorded once, so the call is retried like the reads. A stage that predates the route answers 404 `no such route`, which
    /// becomes the code `stage-predates-session-watch` and the words of [`predates_session_watch_words`]; another caller's run is a 404 with
    /// other words and stays as it is.
    pub async fn ack_watch(
        &self,
        run_id: &str,
        session: &str,
        transition_id: &str,
    ) -> Result<harness_protocol::session_watch::WatchAckResponse, ApiError> {
        let body = serde_json::to_vec(&harness_protocol::session_watch::WatchAckRequest {
            session: session.to_string(),
            transition_id: transition_id.to_string(),
        })
        .map_err(|e| ApiError::Decode {
            what: "WatchAckRequest".into(),
            msg: e.to_string(),
        })?;
        let key = crate::start::new_nonce();
        match self
            .retried(
                "WatchAckResponse",
                "POST",
                &format!("/v1/runs/{run_id}/watch/ack"),
                &json_headers(Some(&key)),
                &body,
            )
            .await
        {
            Err(ApiError::Http { status: 404, error }) if error.message == "no such route" => {
                Err(ApiError::Http {
                    status: 404,
                    error: WireError {
                        code: "stage-predates-session-watch".into(),
                        message: predates_session_watch_words(),
                        request_id: error.request_id,
                    },
                })
            }
            other => other,
        }
    }

    /// `POST /v1/runs/{runId}/decision`: one reviewer's decision on the run's risk report. The `decisionId` of
    /// `request` is the idempotency key: the same id with the same request is recorded once, so the call is retried like a read and every
    /// retry sends the same body. A stage that predates the route is the code `stage-predates-risk-decisions`.
    pub async fn record_risk_decision(
        &self,
        run_id: &str,
        request: &harness_protocol::risk_decision::RiskDecisionRequest,
    ) -> Result<harness_protocol::risk_decision::RiskDecisionResponse, ApiError> {
        let body = serde_json::to_vec(request).map_err(|e| ApiError::Decode {
            what: "RiskDecisionRequest".into(),
            msg: e.to_string(),
        })?;
        risk_route_missing(
            self.retried(
                "RiskDecisionResponse",
                "POST",
                &format!("/v1/runs/{run_id}/decision"),
                &json_headers(None),
                &body,
            )
            .await,
        )
    }

    /// `GET /v1/risk/calibration`: the counts of the caller's runs with a risk decision. A read, retried
    /// like the others; a stage that predates the route is the code `stage-predates-risk-decisions`.
    pub async fn risk_calibration(
        &self,
    ) -> Result<harness_protocol::risk_decision::RiskCalibrationResponse, ApiError> {
        risk_route_missing(
            self.retried(
                "RiskCalibrationResponse",
                "GET",
                "/v1/risk/calibration",
                &[],
                &[],
            )
            .await,
        )
    }

    /// One page of one shard after the cursor (a single attempt). An event of a type this client has
    /// no name for (a newer harness wrote it) is left out and the cursor moves past it; see
    /// [`RawEventsPage::into_page`].
    pub async fn events(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
    ) -> Result<EventsPage, ApiError> {
        self.events_counted(run_id, shard, after)
            .await
            .map(|(page, _)| page)
    }

    /// [`Api::events`] with the number of events the server sent, skipped ones included: a page is
    /// full by what the server sent.
    async fn events_counted(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
    ) -> Result<(EventsPage, usize), ApiError> {
        let mut path = format!("/v1/runs/{run_id}/events?shard={shard}");
        if let Some(a) = after {
            path.push_str("&after=");
            path.push_str(a);
        }
        let raw: RawEventsPage = self.once("EventsPage", "GET", &path, &[], &[]).await?;
        let sent = raw.events.len();
        raw.into_page().map(|page| (page, sent))
    }

    /// Every event of one shard after the cursor: full pages are followed at once.
    async fn drain(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<String>,
    ) -> Result<EventsPage, ApiError> {
        self.drain_with(run_id, shard, after, false).await
    }

    /// [`Api::events_counted`], with `retried` asked again like [`Api::retried`] asks a call again.
    async fn events_counted_with(
        &self,
        run_id: &str,
        shard: u8,
        after: Option<&str>,
        retried: bool,
    ) -> Result<(EventsPage, usize), ApiError> {
        if !retried {
            return self.events_counted(run_id, shard, after).await;
        }
        self.tried(move || self.events_counted(run_id, shard, after))
            .await
    }

    /// [`Api::drain`], each page retried when `retried` is set.
    async fn drain_with(
        &self,
        run_id: &str,
        shard: u8,
        mut after: Option<String>,
        retried: bool,
    ) -> Result<EventsPage, ApiError> {
        let mut events = Vec::new();
        loop {
            let (page, sent) = self
                .events_counted_with(run_id, shard, after.as_deref(), retried)
                .await?;
            let full = sent >= FULL_PAGE;
            let advanced = page.next_after.is_some() && page.next_after != after;
            events.extend(page.events);
            after = page.next_after.or(after);
            if !(full && advanced) {
                return Ok(EventsPage {
                    events,
                    next_after: after,
                });
            }
        }
    }

    /// One read of each listed shard after its cursor, all shards at once. The pages that arrived
    /// are returned with the first error, so a partial cycle still makes progress.
    pub async fn fetch_pages(
        &self,
        run_id: &str,
        cursors: &[(u8, Option<String>)],
    ) -> (Vec<(u8, EventsPage)>, Option<ApiError>) {
        let mut set = tokio::task::JoinSet::new();
        for (shard, after) in cursors.iter().cloned() {
            let api = self.clone();
            let run_id = run_id.to_string();
            set.spawn(async move { (shard, api.drain(&run_id, shard, after).await) });
        }
        let mut pages = Vec::new();
        let mut first_error = None;
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((shard, Ok(page))) => pages.push((shard, page)),
                Ok((_, Err(e))) => {
                    first_error.get_or_insert(e);
                }
                Err(e) => {
                    first_error.get_or_insert(ApiError::Transport(TransportError::Network(
                        format!("event read task: {e}"),
                    )));
                }
            }
        }
        pages.sort_by_key(|(s, _)| *s);
        (pages, first_error)
    }

    /// One polling cycle over all 32 shards into `state`; returns the events it accepted.
    pub async fn poll(&self, state: &mut RunState) -> Result<usize, ApiError> {
        let before = state.view().events;
        let (pages, error) = self.fetch_pages(state.run_id(), &cursors(state)).await;
        let run_id = state.run_id().to_string();
        for (shard, page) in pages {
            // An envelope of another run is refused by the state; the API never sends one.
            debug_assert!(page.events.iter().all(|e| e.run_id == run_id));
            state.apply_page(shard, page);
        }
        match error {
            Some(e) => Err(e),
            None => Ok(state.view().events.saturating_sub(before)),
        }
    }

    /// One cycle of an adaptive watcher: reads the shards `plan` chooses at `now` (every shard on the first cycle, then the harness
    /// shard, the shards of the started agents, the shards that gave an event lately, and a cold sweep now and then), applies what
    /// arrived, tells the plan what was found, and returns the events accepted. `now` is the time since the watch began; the
    /// caller waits `plan.interval()` before the next cycle. A one-shot read of a run uses [`Api::poll`], which reads every shard.
    pub async fn poll_with(
        &self,
        state: &mut RunState,
        plan: &mut PollPlan,
        now: Duration,
    ) -> Result<usize, ApiError> {
        let before = state.event_count();
        let cursors = plan.cursors(state, now);
        let (pages, error) = self.fetch_pages(state.run_id(), &cursors).await;
        plan.record(now, &pages);
        let run_id = state.run_id().to_string();
        for (shard, page) in pages {
            debug_assert!(page.events.iter().all(|e| e.run_id == run_id));
            state.apply_page(shard, page);
        }
        match error {
            Some(e) => Err(e),
            None => Ok(state.event_count().saturating_sub(before)),
        }
    }

    pub async fn list_artifacts(&self, run_id: &str) -> Result<Vec<ArtifactView>, ApiError> {
        let r: ListArtifactsResponse = self
            .retried(
                "ListArtifactsResponse",
                "GET",
                &format!("/v1/runs/{run_id}/artifacts"),
                &[],
                &[],
            )
            .await?;
        Ok(r.artifacts)
    }

    /// A presigned GET of one artifact and its true expiry. The call writes nothing; it carries a
    /// fresh `Idempotency-Key` as every POST does.
    pub async fn download_url(
        &self,
        run_id: &str,
        artifact_id: &str,
    ) -> Result<DownloadUrlResponse, ApiError> {
        let key = crate::start::new_nonce();
        self.retried(
            "DownloadUrlResponse",
            "POST",
            &format!("/v1/runs/{run_id}/artifacts/{artifact_id}/download-url"),
            &json_headers(Some(&key)),
            b"{}",
        )
        .await
    }

    /// `POST /v1/runs/{runId}/retry`: the service starts the run again with the request it
    /// was started with, linked to the blocked run, and answers like a start. The body is empty and the client sends none of the request
    /// (`ham` keeps no copy of it). The key is `retry-<blocked run id>` (`ham_core::retry::start_key`), so a repeat, or a send that got no
    /// answer, returns the run the first one started; the call is retried like the reads for that reason.
    /// An answer that waits for a file to upload started nothing and comes back as an error (issue 1146, [`no_start_for_uploads`]).
    pub async fn retry_run(&self, run_id: &str) -> Result<StartRunResponse, ApiError> {
        let r = self
            .retried(
                "StartRunResponse",
                "POST",
                &format!("/v1/runs/{run_id}/retry"),
                &json_headers(Some(&ham_core::retry::start_key(run_id))),
                b"{}",
            )
            .await?;
        no_start_for_uploads(run_id, true, r)
    }

    /// `POST /v1/runs/{runId}/resume`: the service starts a follow-up run from the code a paused or
    /// stalled run delivered, with the request that run was started with, and answers like a start. The key is `resume-<stopped run id>`
    /// (`ham_core::resume::start_key`), so a repeat, a second press or a send that got no answer returns the run the first one started; the call is
    /// retried like the reads for that reason.
    /// An answer that waits for a file to upload started nothing and comes back as an error (issue 1146, [`no_start_for_uploads`]).
    pub async fn resume_run(&self, run_id: &str) -> Result<StartRunResponse, ApiError> {
        let r = self
            .retried(
                "StartRunResponse",
                "POST",
                &format!("/v1/runs/{run_id}/resume"),
                &json_headers(Some(&ham_core::resume::start_key(run_id))),
                b"{}",
            )
            .await?;
        no_start_for_uploads(run_id, false, r)
    }

    /// `POST /v1/runs/{runId}/cancel` (`ham cancel`, the dashboard's `c` twice): on the direct stage it asks Cline to stop and
    /// keeps the work. A cancel is state-idempotent, so it is retried like the reads and carries a fresh `Idempotency-Key`.
    pub async fn cancel_run(&self, run_id: &str) -> Result<RunControlResponse, ApiError> {
        self.cancel_run_with(run_id, false).await
    }

    /// [`Api::cancel_run`], or with `discard` the explicit clear: the same route with
    /// `?discard=true`, which stops the run now and delivers nothing. The copies the run saved stay. Row R43: every cancel says that this
    /// client knows schedules (`schedule=1`, `planned::SCHEDULE_QUERY`), so the stage ends the series of a waiting run of one in place of
    /// the 409 it gives an older client.
    pub async fn cancel_run_with(
        &self,
        run_id: &str,
        discard: bool,
    ) -> Result<RunControlResponse, ApiError> {
        let key = crate::start::new_nonce();
        let schedule = format!(
            "{}={}",
            harness_protocol::planned::SCHEDULE_QUERY,
            harness_protocol::planned::SCHEDULE_QUERY_VALUE
        );
        let query = if discard {
            format!("?discard=true&{schedule}")
        } else {
            format!("?{schedule}")
        };
        self.retried(
            "RunControlResponse",
            "POST",
            &format!("/v1/runs/{run_id}/cancel{query}"),
            &json_headers(Some(&key)),
            b"{}",
        )
        .await
    }

    /// `POST /v1/runs/{runId}/input` (`ham say`, `new-session`, `try-model`, `finish`, the dashboard's keys): the user's answer to the
    /// question a run waits on. The request id inside the answer is its nonce, so the same answer sent again is one answer: the call is
    /// retried like the reads and is sent again by the commands when Cline has not acknowledged it. A 200 or 202 means queued, not
    /// applied: the acknowledgement is an event.
    pub async fn answer_input(
        &self,
        run_id: &str,
        answer: &InputAnswer,
    ) -> Result<InputAccepted, ApiError> {
        let body = serde_json::to_vec(answer).map_err(|e| ApiError::Decode {
            what: "InputAnswer".into(),
            msg: e.to_string(),
        })?;
        let key = crate::start::new_nonce();
        self.retried(
            "InputAccepted",
            "POST",
            &format!("/v1/runs/{run_id}/input"),
            &json_headers(Some(&key)),
            &body,
        )
        .await
    }

    pub async fn models(&self) -> Result<ModelsResponse, ApiError> {
        self.retried("ModelsResponse", "GET", "/v1/models", &[], &[])
            .await
    }

    /// `GET /v1/direct/models`: the models a direct run may name, the default marked.
    pub async fn direct_models(&self) -> Result<ham_core::models::ModelList, ApiError> {
        self.retried("ModelList", "GET", "/v1/direct/models", &[], &[])
            .await
    }

    /// `POST /v1/direct/runs/check` (issue 1201): the body a start would send, and the stage's answer of every repository refusal that start would get.
    /// The stage writes nothing for it, so a retry is safe and no Idempotency-Key is sent. A stage of a release before the route answers 404
    /// `not-found` "no such route" ([`check_route_missing`]). Issue 1336: the query word `baseRef=1` (`api::v1::CHECK_BASE_QUERY`) says this
    /// client reads the rule `base-ref` of a missing base branch.
    pub async fn check_direct_run(
        &self,
        req: &StartDirectRunRequest,
    ) -> Result<ham_core::rust_machine::StartCheckAnswer, ApiError> {
        let body = serde_json::to_vec(req).map_err(|e| ApiError::Decode {
            what: "StartDirectRunRequest".into(),
            msg: e.to_string(),
        })?;
        let result = self
            .retried(
                "StartCheckResponse",
                "POST",
                &format!(
                    "/v1/direct/runs/check?{}={}",
                    harness_protocol::api::v1::CHECK_BASE_QUERY,
                    harness_protocol::api::v1::CHECK_BASE_QUERY_VALUE
                ),
                &json_headers(None),
                &body,
            )
            .await;
        // Issue 1432: the check answers an empty file on a stage before protocol 1.91.0 as the start does.
        older_stage_refused_empty(req, result)
    }

    pub async fn whoami(&self) -> Result<WhoAmIResponse, ApiError> {
        self.retried("WhoAmIResponse", "GET", "/v1/whoami", &[], &[])
            .await
    }

    /// `GET /v1/decisions` (issue 1262, `ham decisions`): the open decision records of the caller's runs. A read, retried like the others. A stage
    /// that predates the route answers 404 `no such route` ([`check_route_missing`]). Every `nextToken` is followed (issue 1536), so what stays
    /// `partial` is a run whose records could not be read, or what a stage without the token left out. Each page has `page_limit`, its tries
    /// included.
    pub async fn list_decisions(
        &self,
        page_limit: Duration,
    ) -> Result<harness_protocol::decisions::DecisionsResponse, ApiError> {
        let mut all = harness_protocol::decisions::DecisionsResponse::default();
        let mut path = "/v1/decisions".to_string();
        loop {
            let read = self.retried("DecisionsResponse", "GET", &path, &[], &[]);
            let page: ham_core::decisions::DecisionsAnswer = within(page_limit, read).await?;
            all.decisions.extend(page.rows.decisions);
            let next = page
                .next_token
                .map(|t| format!("/v1/decisions?nextToken={}", percent_encode(&t)));
            match next {
                Some(next) if next != path => path = next,
                _ => {
                    all.partial |= page.rows.partial;
                    harness_protocol::decisions::sort_rows(&mut all.decisions);
                    return Ok(all);
                }
            }
            all.partial |= page.runs_unread;
        }
    }

    /// `GET /v1/limits` (issue 1283, `ham doctor` and the terminal app): the session quotas of the stage's account with the sessions in use, and
    /// the caller's active runs a throttled retry holds back. A read, retried like the others. A stage that predates the route answers 404
    /// `no such route`.
    pub async fn limits(&self) -> Result<harness_protocol::limits::LimitsResponse, ApiError> {
        self.retried("LimitsResponse", "GET", "/v1/limits", &[], &[])
            .await
    }

    /// `GET /v1/limits?only=throttled` (review of issue 1283, the terminal app): the caller's active runs a throttled retry holds back and `updating`; the
    /// stage reads no account quota and no metric for it. A stage that predates the route answers 404 `no such route`.
    pub async fn throttled_limits(
        &self,
    ) -> Result<harness_protocol::limits::LimitsResponse, ApiError> {
        let path = format!(
            "/v1/limits?{}={}",
            harness_protocol::limits::LIMITS_ONLY_QUERY,
            harness_protocol::limits::ONLY_THROTTLED
        );
        self.retried("LimitsResponse", "GET", &path, &[], &[]).await
    }

    /// `GET /v1/costs` (issue 21, `ham costs`): the caller's cost totals by run, model and UTC day, for the runs created from `since` to
    /// `until` (`YYYY-MM-DD`), from the backend this Api is aimed at. A read, retried like the others. A stage that predates the route
    /// answers 404 `no such route` ([`check_route_missing`]); one of the protocol raise that declared it answers 422 `costs-not-served`. The
    /// answer is read as [`ham_core::costs::CostsAnswer`]: a stage of 1.84.0 without the members beside the totals gives them their
    /// defaults. [`Api::costs_of_every_backend`] reads every backend.
    pub async fn list_costs(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<ham_core::costs::CostsAnswer, ApiError> {
        let query: Vec<String> = [("since", since), ("until", until)]
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| format!("{k}={}", percent_encode(v))))
            .collect();
        let path = if query.is_empty() {
            "/v1/costs".to_string()
        } else {
            format!("/v1/costs?{}", query.join("&"))
        };
        self.retried("CostsResponse", "GET", &path, &[], &[]).await
    }

    /// Review of issue 21: `GET /v1/costs` of every backend, the way `ham runs` reads every backend: each is asked at once with the deadline
    /// of a read the person asked for (15 s, `api_multi::MANUAL_DEADLINE`), and their answers are merged ([`ham_core::costs::merge`]). A backend that fails or is down is named in `unread` and makes the answer partial.
    /// With one backend, or with this Api aimed at one (`--backend`), it is [`Api::list_costs`]. The first error of a backend is returned
    /// when no backend answered.
    pub async fn costs_of_every_backend(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<ham_core::costs::CostsAnswer, ApiError> {
        let Some(aliases) = self.multi_aliases() else {
            return self.list_costs(since, until).await;
        };
        self.plane.retry_down();
        // Each backend has the deadline of a read the person asked for, as `ham runs` gives it (`list_deadlines.1`): one that does not
        // answer in time is named as not read and holds up no other.
        let deadline = self.list_deadlines.1;
        let mut set = tokio::task::JoinSet::new();
        for (i, alias) in aliases.iter().cloned().enumerate() {
            let api = self.on(&alias);
            let (since, until) = (since.map(str::to_string), until.map(str::to_string));
            set.spawn(async move {
                let read = api.list_costs(since.as_deref(), until.as_deref());
                let r = match tokio::time::timeout(deadline, read).await {
                    Ok(r) => r,
                    Err(_) => {
                        api.plane.note_slow(&alias);
                        Err(ApiError::Transport(TransportError::Timeout(format!(
                            "no answer in {} s",
                            deadline.as_secs().max(1)
                        ))))
                    }
                };
                (i, r)
            });
        }
        let mut results: Vec<Option<Result<ham_core::costs::CostsAnswer, ApiError>>> =
            (0..aliases.len()).map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
                results[i] = Some(r);
            }
        }
        let mut read = Vec::new();
        let mut unread = Vec::new();
        let mut first_error = None;
        for (alias, r) in aliases.into_iter().zip(results) {
            match r {
                Some(Ok(a)) => read.push((alias, a)),
                Some(Err(e)) => {
                    unread.push(ham_core::costs::UnreadBackend {
                        alias,
                        reason: e.to_string(),
                    });
                    first_error.get_or_insert(e);
                }
                None => unread.push(ham_core::costs::UnreadBackend {
                    alias,
                    reason: "the read ended without an answer".to_string(),
                }),
            }
        }
        match (read.is_empty(), first_error) {
            (true, Some(e)) => Err(e),
            _ => Ok(ham_core::costs::merge(read, unread)),
        }
    }

    /// The repository allowlist.
    pub async fn list_repos(&self) -> Result<Vec<RepoAllowView>, ApiError> {
        let r: ListReposResponse = self
            .retried("ListReposResponse", "GET", "/v1/repos", &[], &[])
            .await?;
        Ok(r.repos)
    }

    /// `ham-admin repos allow|deny` (operator principals only). An allow or deny is the same
    /// entry again on a repeat, so it is retried like the reads.
    pub async fn admin_repos(&self, req: &RepoAdminRequest) -> Result<RepoAdminResponse, ApiError> {
        let body = serde_json::to_vec(req).map_err(|e| ApiError::Decode {
            what: "RepoAdminRequest".into(),
            msg: e.to_string(),
        })?;
        let key = crate::start::new_nonce();
        self.retried(
            "RepoAdminResponse",
            "POST",
            "/v1/admin/repos",
            &json_headers(Some(&key)),
            &body,
        )
        .await
    }

    /// Issue 1361: one page of `GET /v1/admin/runs` (`ham-admin runs list`, operator principals only): the runs of every owner of the
    /// stage, each with its owner, in the store's order; the first page when `next` is `None`. A read, retried like [`Api::list_repos`].
    pub async fn admin_runs_page(&self, next: Option<&str>) -> Result<ListRunsResponse, ApiError> {
        let path = match next {
            Some(t) => format!("/v1/admin/runs?nextToken={}", percent_encode(t)),
            None => "/v1/admin/runs".to_string(),
        };
        self.retried("ListRunsResponse", "GET", &path, &[], &[])
            .await
    }

    /// Issue 1361: `GET /v1/admin/runs/{runId}` (`ham-admin runs show`, operator principals only): the detail the run's owner reads, whoever
    /// owns the run. A read, retried like [`Api::list_repos`].
    pub async fn admin_run(&self, run_id: &str) -> Result<RunDetail, ApiError> {
        self.retried(
            "RunDetail",
            "GET",
            &format!("/v1/admin/runs/{}", percent_encode(run_id)),
            &[],
            &[],
        )
        .await
    }
}

/// The API's error body; API Gateway's own `{"message": ...}` answers (an IAM refusal, a throttle)
/// keep their message.
fn wire_error(status: u16, body: &[u8]) -> WireError {
    if let Ok(e) = serde_json::from_slice::<WireError>(body) {
        return e;
    }
    if status == 429 {
        return WireError {
            code: "http".into(),
            message: asked_to_slow_down("the stage's API gateway"),
            request_id: None,
        };
    }
    let gateway = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("Message"))
                .and_then(|m| m.as_str().map(str::to_string))
        });
    WireError {
        code: "http".into(),
        message: gateway
            .unwrap_or_else(|| format!("the API answered HTTP {status} without an error body")),
        request_id: None,
    }
}

/// The state's cursor for every shard.
pub fn cursors(state: &RunState) -> Vec<(u8, Option<String>)> {
    (0..EVENT_SHARDS)
        .map(|s| (s, state.cursor(s).map(str::to_string)))
        .collect()
}
