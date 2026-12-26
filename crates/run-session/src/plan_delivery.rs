//! `plan-delivery`: after the session state ended (a result, a lost heartbeat or the
//! timeout), decide what is delivered and in what words, and build the payloads the unchanged delivery Lambdas take.
//!
//! The head comes from the session's final bundle, else from its last periodic snapshot; with neither nothing is
//! delivered and the machine ends blocked. The outcome and label are agentd's, read from `summary.json`; when the
//! session never wrote one they follow from how the state ended. No label says "verified" or "tested": the harness
//! delivers what Cline left and says how Cline stopped.
//!
//! The decision is written once to `runs/<run>/evidence/direct.json`, which the packager zips; a retry reads it back
//! and keeps its `plannedAtMs`, so the ids of the delivery events never change.
//!
//! A run whose keep-the-work cancel is recorded (`cancelRequestedAt` of the Run item) and whose session left no result ends in the
//! words of a run the harness ended: the outcome is `stopped_other`, the detail begins with [`HARNESS_STOP_PREFIX`] and says when the user
//! stopped the run, and the label carries that sentence as its reason. No engine stop was observed, so the label claims none. The op reads
//! the record itself, so a run whose `next-slice` failed ends the same way, and it stores the time with its decision
//! (`cancelRequestedAt` of the evidence file): a retry and `finalize` read what was decided. A refusal of the run's final files and a
//! session that left a summary keep their own outcome and detail.

use crate::error::RunSessionError;
use crate::events;
use crate::finalize::join_parts;
use crate::ops::{Deps, SessionState, StatesFailure};
use crate::pinned::{self, Read, Trust};
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use crate::prepare::{read_request, repo_name};
use crate::slices::{self, EndReason, LoopState};
use crate::text::{self, Continues, OBJECTIVE_MAX_CHARS, PrFacts, StartedFrom, StarterCommit};
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::common::{Engine, parse_utc_unix};
use harness_protocol::direct::{
    DIRECT_AGENT_ID, DirectEvidence, DirectGoalStop, DirectLeftOut, DirectObservation,
    DirectObservationKind, DirectOutcome, DirectRuleRef, DirectSummary, GOAL_NO_PROGRESS_RULES,
    HARNESS_STOP_PREFIX, HeadSource, MAX_DIRECT_DETAIL_CHARS, MAX_DIRECT_OBSERVATIONS,
    MAX_DIRECT_SUMMARY_BYTES, MAX_OBSERVATION_CHARS, MAX_REPORT_BYTES, MAX_SLICES,
    MAX_STATE_MESSAGE_BYTES, REPORT_SKIPPED_NO_TIME, TestReport, TestReportStatus,
    TestReportSummary, banned_claim_word, head_chars, message_preview, s3,
};
use harness_protocol::output_pins::OutputPins;
use harness_protocol::research::ThirdPartyMode;
use harness_protocol::runtime::TurnOutcome;
use harness_protocol::target::RunTarget;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use worker_api::handler::Minter;

/// The 40 lowercase hex characters of a git object id.
pub(crate) fn sha_ok(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `TimeoutSeconds` of the `StartSession` task in `statemachines/direct.asl.json`: the longest the machine waits for the session.
/// `tests/session_lost.rs` holds it to the file.
pub const SESSION_TASK_TIMEOUT_S: u64 = 28_500;
/// `HeartbeatSeconds` of the same task: agentd's flusher sends one every 60 s, and a session silent this long is gone.
pub const SESSION_HEARTBEAT_S: u64 = harness_protocol::direct::SESSION_LOST_AFTER_S;
/// The clock between the task's entry and the Turn item's start time, and between the limit and the plan: a `States.Timeout` this
/// close to [`SESSION_TASK_TIMEOUT_S`] is the limit.
const TIMEOUT_SLACK_S: u64 = 60;

/// Issue 1206: why nothing is delivered when the start of the run was refused for its machine. The refusal's own words follow in
/// brackets (`finalize::blocked_reason_raw`), so the reason names the file and why the machine cannot run it.
pub const REFUSED_START_REASON: &str =
    "the run was refused at its start, so no session ran and no work was saved";

/// Issue 1464: the first words of the reason of a run whose starts never ran (each failed before the runtime was invoked) until the run's
/// time ended. The run is a start that failed before the prompt ("Cline did not start"), never a lost session.
pub const NEVER_STARTED_TIME: &str = "no session of the run started within the run's time";

/// Issue 1464: the first words of the same reason when the run reached its most sessions ([`MAX_SLICES`]) instead.
pub fn never_started_cap() -> String {
    format!("no session of the run started in its {MAX_SLICES} sessions")
}

/// Issue 1464: the facts of a run whose starts never ran, read from the loop's own records: the last slice, whether the loop ended at the
/// session cap (else at the run's time), and the cause of the last start's failure ([`slices::start_failure`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeverStarted {
    pub slice: u32,
    pub cap: bool,
    pub cause: &'static str,
}

impl NeverStarted {
    /// The reason of the blocked run: what ended it and why the last start did not run.
    pub fn reason(&self) -> String {
        let head = if self.cap {
            never_started_cap()
        } else {
            NEVER_STARTED_TIME.to_string()
        };
        format!(
            "{head}; the start of session {} did not run: {}",
            self.slice, self.cause
        )
    }

    /// The detail of the outcome.
    pub fn detail(&self) -> String {
        format!(
            "no session of the run started; the start of session {} did not run: {}",
            self.slice, self.cause
        )
    }
}

/// The remark in the marker of a message preview: the package holds a start and an end, and the evidence file the whole text.
const STATE_PREVIEW_NOTE: &str = " (the whole text is in evidence/direct.json)";

/// What `plan-delivery` answers; every `Option` is left out when absent, so the machine's `IsPresent` tests work.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedDelivery {
    /// A head exists: validate, open the pull request, package, finalize. Otherwise the machine ends blocked.
    pub deliver: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub outcome: DirectOutcome,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The facts agentd recorded beside the label (its summary's `observations`); they go to `run.completed` as they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<DirectObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_source: Option<HeadSource>,
    /// The bundle-validator payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validate: Option<Value>,
    /// The repo-gateway `push-pr` payload; absent for `--s3-only` and for a head equal to the base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_pr: Option<Value>,
    /// The packager payload without `prUrl`; the machine merges it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<Value>,
    /// Why no pull request is opened, when a repository target has none (`Cline left the repository unchanged`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_pr_reason: Option<String>,
    /// A fault of the test report's own storage (the copy could not be saved, the worker's report could not be read), in plain words
    /// without the store's error text. `finalize` puts it in the detail of `run.completed`, so a missing grant shows in the run's events
    /// and not only in a log. It is beside the outcome: the label, the head and the delivery do not depend on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_note: Option<String>,
    pub planned_at_ms: u64,
    /// The run's last slice (the session the delivered work comes from); 1 for a run that never renewed its session.
    #[serde(default = "first_slice")]
    pub slice: u32,
    /// Why the slice loop ended, when it ended for a reason of its own (total time, lost sessions, no progress). `finalize` turns it into
    /// the status, the reason and the resume mode of the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<EndReason>,
    /// The sessions of the run that were invoked: `slice`, or one less when the last slice was planned and its start refused (a
    /// cancel recorded between the decision to go on and the start). `finalize` counts these in the card. Absent in a plan made before
    /// the member existed: `slice` then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<u32>,
    /// Issue 1174: the goal loop's stop the summary recorded (`summary.json` `goalStop`), when its brake ended the run. `finalize` reads it
    /// for the status: a stop for no progress that left no file outside the run's records ends `stalled`. Absent in a plan made before the
    /// member existed and for every run the goal loop did not stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_stop: Option<DirectGoalStop>,
    /// Issue 1390: the clause the `no_progress` reason adds for a stop of a no-progress rule ([`GOAL_NO_PROGRESS_RULES`]) whose summary
    /// lists the goal loop's rounds (`goalRounds`): the end words of the newest rounds and the engine's last non-blank line, quoted
    /// ([`goal_rounds_clause`]). Built at plan time from the same summary as `goal_stop`, and only when `goal_stop` is kept. Absent in a
    /// plan made before the member existed, for every other stop and for a summary with no rounds. Run-session's own member: the state
    /// machine passes the plan whole and reads none of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounds_clause: Option<String>,
    /// Issue 1286: the last session sent its turn-complete without the record of the files it saved at its end, on a run that requires the
    /// records. `finalize` ends such a run `stalled` with the reason code `no_end_record`, so the work it
    /// delivers (the last saved copy) never reads as a finished delivery. Left out when false; absent in a plan made before the member existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_end_record: bool,
    /// Issue 1362: the model the run ended on and how many switches its summary lists (`finalModel`, the number of `switches`), when the
    /// summary records a switch. `finalize` writes both on the run's search item, so `ham runs --json` names them. Absent for a run without
    /// a switch and in a plan made before the member existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_on: Option<EndedOn>,
}

/// Issue 1362: the model a run that switched ended on, and its switch count (at least 1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndedOn {
    pub model_id: String,
    pub switches: u32,
}

/// Issue 1362: the summary's ended-on model and switch count: `None` without a switch. A run whose switches all kept its model (issue 1198,
/// the lowered reasoning effort) has no `finalModel`; it ended on the model it started on, as the summary's own `Ran on` sentence says.
fn ended_on_of(summary: Option<&DirectSummary>) -> Option<EndedOn> {
    let s = summary?;
    if s.switches.is_empty() {
        return None;
    }
    Some(EndedOn {
        model_id: s.final_model.clone().unwrap_or_else(|| s.model.id.clone()),
        switches: u32::try_from(s.switches.len()).unwrap_or(u32::MAX),
    })
}

fn first_slice() -> u32 {
    1
}

/// `runs/<run>/evidence/direct.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceFile {
    pub schema_version: u32,
    pub run_id: String,
    pub outcome: DirectOutcome,
    pub label: String,
    pub detail: Option<String>,
    pub head_source: Option<HeadSource>,
    pub head_sha: Option<String>,
    pub base_sha: Option<String>,
    pub planned_at: String,
    pub planned_at_ms: u64,
    pub failure: Option<StatesFailure>,
    pub summary: Option<DirectSummary>,
    /// When the snapshot that was delivered was taken (RFC 3339, from `snapshot.json`); only for a delivery from a snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_at: Option<String>,
    /// The bucket key the delivered head is read from when it is neither this slice's bundle nor its snapshot (a slice that left nothing:
    /// the work it restored is delivered). Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    /// The run's last slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<u32>,
    /// The version records of the end-of-run objects this decision read (agentd's SHA-256 and version id for the bundle, `summary.json`
    /// and `test-report.json`), for a run that requires them. Absent for a run that does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_pins: Option<OutputPins>,
    /// The end-of-run object that did not match the harness's record (`bundle` or `summary.json`), when one did not. Nothing was
    /// delivered from that run's final files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity_refusal: Option<String>,
    /// When the user's keep-the-work cancel was recorded, for a run that ended because of it: no session answered the cancel (the
    /// detail then says so), or the slice loop ended with the reason `cancelled`. Absent for every other run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<String>,
    /// Issue 1135: the backend version the stage reported when it created the run (`RunItem.backendVersion`), when the item holds one in the
    /// form of a version. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_version: Option<String>,
    /// Issue 1122: the delivered head is the copy the service read back from the session's storage after the session ended, not a
    /// snapshot the worker saved; `headSource` is `snapshot` for both. Absent for every other delivery. The packager reads it for the
    /// `Delivered from` row of EVIDENCE.md.
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_back: bool,
    /// Issue 1100: the run's prompt, at most [`text::OBJECTIVE_RECORD_MAX_BYTES`] of JSON text, cut at a character; EVIDENCE.md quotes it.
    /// Absent in a record written before the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    /// Issue 1086: the length of the run's whole prompt in characters. The package request carries only its first
    /// [`text::OBJECTIVE_MAX_CHARS`]; the packager reads this to mark a quote that holds fewer. Absent in a record written before the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective_chars: Option<u64>,
    /// Issue 1344: the engine's earlier messages, read from the run's stored conversation ([`crate::earlier`]). Absent for a run with no
    /// stored conversation and in a record written before the member; never in the plan's answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_messages: Option<crate::earlier::EarlierMessages>,
}

impl EvidenceFile {
    /// Issue 1515: the plan of the delivery as far as the stored decision holds it, for an end that is written without the machine's state. What
    /// only that state held (the pull request, the packager's answer, the number of sessions, the goal loop's stop) is left out.
    pub(crate) fn known_plan(&self) -> PlannedDelivery {
        PlannedDelivery {
            deliver: true,
            reason: None,
            outcome: self.outcome,
            label: self.label.clone(),
            detail: self.detail.clone(),
            observations: observations_of(self.summary.as_ref(), &self.run_id),
            head_sha: self.head_sha.clone(),
            head_source: self.head_source,
            validate: None,
            push_pr: None,
            package: None,
            no_pr_reason: None,
            report_note: None,
            planned_at_ms: self.planned_at_ms,
            slice: first_slice(),
            end_reason: None,
            sessions: None,
            goal_stop: None,
            rounds_clause: None,
            no_end_record: false,
            ended_on: ended_on_of(self.summary.as_ref()),
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `snapshot.json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotJson {
    head_sha: String,
    #[serde(default)]
    at: Option<String>,
    /// The head of the base the run started from.
    #[serde(default)]
    base_sha: Option<String>,
    /// `true` on the copy agentd saves when the engine has stopped; absent on a copy made while the run worked.
    #[serde(default, rename = "final")]
    final_copy: bool,
}

/// The snapshot agentd saved last: the head its bundle holds and when it was taken.
pub(crate) struct Snapshot {
    pub(crate) head_sha: String,
    pub(crate) at: Option<String>,
    /// The copy of the session's end: it holds the work as the engine left it.
    pub(crate) final_copy: bool,
    /// The copy's head is the run's base: no file changed.
    pub(crate) unchanged: bool,
}

/// `2026-10-13T18:50:00Z` as `2026-10-13 18:50 UTC`; `None` for anything of another shape.
pub(crate) fn utc_words(at: &str) -> Option<String> {
    let b = at.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    let ok = b.len() == 20
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b'T'
        && digits(11..13)
        && b[13] == b':'
        && digits(14..16)
        && b[16] == b':'
        && digits(17..19)
        && b[19] == b'Z';
    ok.then(|| format!("{} {} UTC", &at[..10], &at[11..16]))
}

/// What the detail says when the delivered work is the copy the service read back from a stopped session's storage.
pub const READ_BACK_SENTENCE: &str =
    "The work is what the service read back from the session's storage after the session ended.";

/// What the detail says of a session whose wait ended on the worker's notice that the session was being ended.
pub const ENDED_FROM_OUTSIDE: &str = "the session was asked to end from outside";

/// What the detail says when the delivered work is the last snapshot and not the session's final bundle.
fn snapshot_sentence(at: Option<&str>) -> String {
    match at.and_then(utc_words) {
        Some(t) => format!("The work is the last saved snapshot, taken at {t}."),
        None => "The work is the last saved snapshot.".to_string(),
    }
}

/// `detail` (the cause) cut so that the snapshot sentence fits whole in [`MAX_DIRECT_DETAIL_CHARS`], then the sentence. A cause that ends
/// with a question mark or an exclamation mark keeps it and is followed by one space; any other is closed with a period.
fn with_snapshot_sentence(detail: Option<&str>, sentence: &str) -> String {
    let room = MAX_DIRECT_DETAIL_CHARS.saturating_sub(sentence.chars().count() + 2);
    match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => {
            let head = head_chars(d, room).trim_end();
            // A stop by the harness whose only sentence has no period keeps the period: the label rule ends its reason at ". ".
            let label_needs_period = head.starts_with(HARNESS_STOP_PREFIX) && !head.contains(". ");
            if head.ends_with(['?', '!']) && !label_needs_period {
                format!("{head} {sentence}")
            } else {
                format!("{}. {sentence}", head.trim_end_matches(['.', ' ']))
            }
        }
        None => sentence.to_string(),
    }
}

/// How the detail of a run begins that the harness ended for a recorded cancel that no session answered. It begins with
/// [`HARNESS_STOP_PREFIX`], which makes its first sentence the reason in the label.
const CANCEL_DETAIL_HEAD: &str = "The harness ended the run: you stopped it";

/// The detail of a run whose keep-the-work cancel was recorded at `at` and whose session left no result. The second sentence is
/// worded from the records: `started_after` names the run's last invoked session and whether it was invoked after the cancel was
/// recorded (the invoke was in flight, and that session never answered); `None` drops the sentence.
fn cancel_detail(at: Option<&str>, started_after: Option<(u32, bool)>) -> String {
    let first = match at.and_then(utc_words) {
        Some(t) => format!("{CANCEL_DETAIL_HEAD} at {t} while its session was not answering."),
        None => format!("{CANCEL_DETAIL_HEAD} while its session was not answering."),
    };
    match started_after {
        Some((n, true)) => format!(
            "{first} Session {n} was already starting when you stopped the run, and it did not answer."
        ),
        Some((_, false)) => format!("{first} No further session was started."),
        None => first,
    }
}

/// Whether `detail` is one [`cancel_detail`] made: how a decision that is read back says that no session answered the cancel.
fn is_cancel_detail(detail: Option<&str>) -> bool {
    detail.is_some_and(|d| d.starts_with(CANCEL_DETAIL_HEAD))
}

/// `detail` of a session that left a summary and got no successor because the cancel was recorded at `at`, with the sentence
/// that says so after it.
fn with_cancel_sentence(detail: Option<&str>, at: Option<&str>) -> String {
    let sentence = match at.and_then(utc_words) {
        Some(t) => format!("You stopped the run at {t}, so no further session was started."),
        None => "You stopped the run, so no further session was started.".to_string(),
    };
    with_snapshot_sentence(detail, &sentence)
}

/// Why nothing is delivered for a run whose cancel no session answered and that had saved no copy.
fn cancel_no_copy_reason(at: Option<&str>) -> String {
    let what = "while its session was not answering; no copy of its work had been saved, so there is nothing to deliver";
    match at.and_then(utc_words) {
        Some(t) => format!("you stopped the run at {t} {what}"),
        None => format!("you stopped the run {what}"),
    }
}

/// Whether a session of the run ran in slices 1 to `upto`: a Turn item that says it was invoked, or an end record of the slice
/// (`<k>-end.json`) that holds the session's own record that it ran, a heartbeat (`lastHeartbeatAt`) or the worker's notice of its end
/// (`endedAt`). `invokedAt` is written only after the invoke was accepted, so a session that ran unrecorded leaves only the end record.
/// Every slice is read, not only the last one's (root invariant 1).
async fn any_session_invoked<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    upto: u32,
) -> Res<bool>
where
    S: Store,
    B: Blobs,
{
    for k in 1..=upto {
        if deps
            .store
            .get_turn(run_id, DIRECT_AGENT_ID, k)
            .await?
            .is_some_and(|t| t.invoked_at.is_some())
        {
            return Ok(true);
        }
        if slices::read_end(&deps.blobs, run_id, k)
            .await?
            .is_some_and(|e| e.last_heartbeat_at.is_some() || e.ended_at.is_some())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The run's last invoked session, of `slice` or of the slice before it, and whether it was invoked after the cancel was recorded
/// at `cancel_at`. Both times are compared as UTC seconds. `None` when no session was invoked or a time is missing or does not read.
async fn started_after_cancel<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    slice: u32,
    cancel_at: Option<&str>,
) -> Res<Option<(u32, bool)>>
where
    S: Store,
{
    let Some(cancelled) = cancel_at.and_then(parse_utc_unix) else {
        return Ok(None);
    };
    for n in [slice, slice.saturating_sub(1)] {
        if n == 0 {
            continue;
        }
        let invoked = deps
            .store
            .get_turn(run_id, DIRECT_AGENT_ID, n)
            .await?
            .and_then(|t| t.invoked_at);
        if let Some(at) = invoked {
            return Ok(parse_utc_unix(&at).map(|at| (n, at > cancelled)));
        }
    }
    Ok(None)
}

/// Issue 1456: the rule id agentd records in `leftOut` for files that matched `.hamignore` at the run's base.
const COMMIT_IGNORE: &str = "commit-ignore";

/// Issue 1456: the `run.completed` sentence of a summary's `leftOut`. A record whose rules hold [`COMMIT_IGNORE`] says that the files
/// matched `.hamignore` (and, beside other rules, that the secret scan flags some of them, with the scanner's ids); every other record is
/// [`DirectObservation::untracked_files_left_out`], word for word. The copy sentence and the cut are that function's: rules that do not fit
/// are counted, a first name that does not fit ends `...`, and the text is never longer than [`MAX_OBSERVATION_CHARS`].
pub fn left_out_observation(run_id: &str, left: &DirectLeftOut) -> DirectObservation {
    if !left.rules.iter().any(|r| r == COMMIT_IGNORE) {
        return DirectObservation::untracked_files_left_out(run_id, left);
    }
    let scanner: Vec<&String> = left.rules.iter().filter(|r| *r != COMMIT_IGNORE).collect();
    let n = left.files.max(1);
    let (what, it, they) = if n == 1 {
        ("1 file".to_string(), "it", "it")
    } else {
        (format!("{n} files"), "them", "they")
    };
    let more = if n == 1 {
        String::new()
    } else {
        format!(" and {} more", n - 1)
    };
    let after = if left.copied {
        format!(" The copy of the run's end holds {it}: `ham pull {run_id} --snapshot`.")
    } else {
        format!(
            " The copy of the run's end was not saved; `ham pull {run_id} --snapshot` downloads the newest copy there is."
        )
    };
    let text_with = |rules: &str, first: &str| {
        if scanner.is_empty() {
            format!(
                "The harness did not commit {what} that the engine never added to git, because {they} matched .hamignore: {first}{more}.{after}"
            )
        } else {
            let flags = if n == 1 {
                "flags it as a possible secret"
            } else {
                "flags them as possible secrets"
            };
            format!(
                "The harness did not commit {what} that the engine never added to git, because {they} matched .hamignore or the secret scan {flags} ({rules}): {first}{more}.{after}"
            )
        }
    };
    let mut rules = scanner
        .iter()
        .map(|r| r.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if !scanner.is_empty() && text_with(&rules, "x").chars().count() > MAX_OBSERVATION_CHARS {
        rules = format!("{} rules", scanner.len());
    }
    let room = MAX_OBSERVATION_CHARS.saturating_sub(text_with(&rules, "").chars().count());
    let first = if left.first.chars().count() <= room {
        left.first.clone()
    } else {
        let cut: String = left.first.chars().take(room.saturating_sub(3)).collect();
        format!("{cut}...")
    };
    let text: String = text_with(&rules, &first)
        .chars()
        .take(MAX_OBSERVATION_CHARS)
        .collect();
    DirectObservation {
        kind: DirectObservationKind::UntrackedFilesLeftOut,
        text,
        command: None,
        exit: None,
        failed: None,
        message_id: None,
        message_state: None,
        message_reason: None,
    }
}

/// The facts agentd recorded beside the label, when there is a summary. Issue 1148: the files the end commit left out (the summary's
/// `leftOut`, when it keeps its rules) come first, as the sentence of [`left_out_observation`]. Issue 1240: then, for
/// a summary of a run the time limit ended (`stopped_timeout`), its `selfCheckNotRun` as the sentence of
/// [`DirectObservation::self_check_not_run`]. The worker's own observations follow; the list keeps at most [`MAX_DIRECT_OBSERVATIONS`].
fn observations_of(summary: Option<&DirectSummary>, run_id: &str) -> Vec<DirectObservation> {
    let Some(s) = summary else {
        return Vec::new();
    };
    let mut list: Vec<DirectObservation> = s
        .left_out
        .iter()
        .filter(|l| l.is_valid())
        .map(|l| left_out_observation(run_id, l))
        .collect();
    list.extend(
        s.self_check_not_run
            .iter()
            .filter(|_| s.outcome == DirectOutcome::StoppedTimeout)
            .map(DirectObservation::self_check_not_run),
    );
    list.extend(s.observations.iter().cloned());
    list.truncate(MAX_DIRECT_OBSERVATIONS);
    list
}

/// Issue 1174: the goal loop's stop of the summary, when it is a valid record and still describes what the run delivers and how it ended:
/// the delivered head is the final bundle at the head the summary counted (`git.headSha`), never a saved copy of another tree, and the turn
/// did not end `failed`. A stop of the goal loop completes its turn (`classify::stopped_by_module`); an end agentd put in its place after the
/// summary was stored (the clean-checkout report's create-only conflict, a hard failure) reaches run-session as a `failed` turn-complete.
fn goal_stop_of(
    summary: Option<&DirectSummary>,
    delivered: Option<(&str, HeadSource)>,
    turn: Option<&TurnCompleteRequest>,
) -> Option<DirectGoalStop> {
    let s = summary?;
    let counted = s.git.head_sha.as_deref()?;
    let same_tree = matches!(delivered, Some((head, HeadSource::Final)) if head == counted);
    let kept = turn.is_none_or(|t| t.outcome != Some(TurnOutcome::Failed));
    s.goal_stop
        .clone()
        .filter(DirectGoalStop::is_valid)
        .filter(|_| same_tree && kept)
}

fn cut(s: &str) -> String {
    head_chars(s, MAX_DIRECT_DETAIL_CHARS).to_string()
}

/// Issue 1390: the most rounds of the goal loop whose end words [`goal_rounds_clause`] names: the newest ones.
pub const ROUNDS_CLAUSE_ROUNDS: usize = 3;

/// Issue 1390: the most characters of the engine's last line that [`goal_rounds_clause`] quotes, the ellipsis included.
pub const ROUNDS_CLAUSE_QUOTE_CHARS: usize = 200;

/// The longest end word of a round the clause names as it is; a longer word, or one of another form, reads `unknown`.
const ROUND_WORD_CHARS: usize = 32;

/// A round's end word as the clause names it: the engine's own word when it is 1 to [`ROUND_WORD_CHARS`] of lower-case letters, digits,
/// `-` and `_` and no word the product never uses for a run, else `unknown`.
fn round_word(status: &str) -> &str {
    let plain = (1..=ROUND_WORD_CHARS).contains(&status.len())
        && status
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if plain && banned_claim_word(status).is_none() {
        status
    } else {
        "unknown"
    }
}

/// Issue 1390: the engine's last non-blank line as the clause quotes it, as agentd quotes a round's error
/// (`agentd::direct::goal::machine::round_error_words`): secret shapes hidden (`harness_core::refusal::redact`), on one line with its white
/// space joined, a sentence break inside it written `; ` and a double quote `'`, with no closing period, cut at a word with an ellipsis
/// (`fit_quote`) to [`ROUNDS_CLAUSE_QUOTE_CHARS`]. `None` for a message with no such line and for a line that holds a word the product
/// never uses for a run (`banned_claim_word`).
fn last_line_words(message: &str) -> Option<String> {
    let line = message.lines().rev().find(|l| !l.trim().is_empty())?;
    let redacted = harness_core::refusal::redact(line);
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
    if words.is_empty() || banned_claim_word(words).is_some() {
        return None;
    }
    Some(agentd::direct::goal::machine::fit_quote(
        words,
        ROUNDS_CLAUSE_QUOTE_CHARS,
    ))
}

/// Issue 1390: the clause the `no_progress` reason of a stop for no progress adds (`finalize::run_stop`), from the summary's rounds of the
/// goal loop (`goalRounds`) and the engine's last message (`clineMessage`): the end words of the newest [`ROUNDS_CLAUSE_ROUNDS`] rounds that
/// recorded one, whether none of them changed a file, and the engine's last non-blank line, quoted ([`last_line_words`]). For example
/// `the last 2 rounds of the goal loop ended completed and completed, none of them with a changed file, and Cline's last line was "I will
/// wait for the reviewer"`. `None` when the summary lists no round with an end word. The quote is the engine's text inside the harness's
/// words; no stop's detail is quoted.
pub fn goal_rounds_clause(summary: &DirectSummary, engine_name: &str) -> Option<String> {
    let ended: Vec<_> = summary
        .goal_rounds
        .as_ref()?
        .rounds
        .iter()
        .filter(|r| r.status.is_some())
        .collect();
    let newest = &ended[ended.len().saturating_sub(ROUNDS_CLAUSE_ROUNDS)..];
    let words: Vec<&str> = newest
        .iter()
        .map(|r| round_word(r.status.as_deref().unwrap_or_default()))
        .collect();
    let (last, before) = words.split_last()?;
    let none_changed = newest.iter().all(|r| r.changed_files == Some(0));
    let mut clause = if before.is_empty() {
        format!("the last round of the goal loop ended {last}")
    } else {
        format!(
            "the last {} rounds of the goal loop ended {} and {last}",
            words.len(),
            before.join(", ")
        )
    };
    if none_changed {
        clause.push_str(if before.is_empty() {
            ", with no changed file"
        } else {
            ", none of them with a changed file"
        });
    }
    if let Some(q) = summary.cline_message.as_deref().and_then(last_line_words) {
        clause.push_str(&format!(", and {engine_name}'s last line was \"{q}\""));
    }
    Some(clause)
}

/// How the session state ended, when `summary.json` says nothing.
///
/// Step Functions reports a missed heartbeat as `States.Timeout`, with no cause, the name it also gives the task's own limit (for
/// example `TaskTimedOut` 662 s after the task started). `session_age_s`, the seconds from the Turn item's start to now, tells
/// them apart: a name that comes well before [`SESSION_TASK_TIMEOUT_S`] is a session that stopped answering. An unknown age keeps the
/// name's old meaning, the time limit.
fn outcome_without_summary(
    session: &SessionState,
    turn: Option<&TurnCompleteRequest>,
    session_age_s: Option<u64>,
) -> (DirectOutcome, Option<String>) {
    let lost = || {
        (
            DirectOutcome::StoppedSessionLost,
            Some(format!("no heartbeat for {SESSION_HEARTBEAT_S} s")),
        )
    };
    // The wait for the session ended on the worker's notice. That is no result of the session: it is a lost session, and the
    // detail says what was known.
    if session.ended().is_some() {
        return (
            DirectOutcome::StoppedSessionLost,
            Some(ENDED_FROM_OUTSIDE.to_string()),
        );
    }
    match session.failure.as_ref().and_then(|f| f.error.as_deref()) {
        Some("States.HeartbeatTimeout") => lost(),
        Some("States.Timeout")
            if session_age_s.is_some_and(|a| a + TIMEOUT_SLACK_S < SESSION_TASK_TIMEOUT_S) =>
        {
            lost()
        }
        Some("States.Timeout") => (
            DirectOutcome::StoppedTimeout,
            Some("the session state reached its time limit".into()),
        ),
        Some(other) => (DirectOutcome::StoppedSessionLost, Some(cut(other))),
        None => (
            DirectOutcome::StoppedSessionLost,
            Some(match turn {
                Some(t) => {
                    // The parts are joined again by that rule, which leaves agentd's own join as it is, so no sentence end is
                    // followed by a semicolon.
                    let error = t.error.as_deref().map(|e| join_parts(e.split("; ")));
                    cut(&format!(
                        "the session wrote no summary ({})",
                        error.as_deref().unwrap_or(&t.finish_reason)
                    ))
                }
                None => "the session ended without a result".into(),
            }),
        ),
    }
}

/// The summary of the slice. A run that requires version records reads the version agentd recorded and checks its digest; the object at
/// the key is never read for such a run, so a newer version written with the session's credentials changes nothing.
async fn read_summary<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
    trust: &Trust,
) -> Res<Read<DirectSummary>> {
    let key = s3::summary_key_t(run_id, slice);
    let bytes = match trust {
        Trust::Legacy => match blobs.get(&key).await? {
            Some(b) => b,
            None => return Ok(Read::Absent),
        },
        Trust::Unattested => return Ok(Read::Absent),
        Trust::Pinned(p) => {
            match pinned::read(
                blobs,
                &key,
                p.summary.as_ref(),
                "summary.json",
                MAX_DIRECT_SUMMARY_BYTES,
            )
            .await?
            {
                Read::Found(b) => b,
                Read::Absent => return Ok(Read::Absent),
                Read::Refused(o) => return Ok(Read::Refused(o)),
            }
        }
    };
    Ok(
        match serde_json::from_slice::<DirectSummary>(&bytes)
            .ok()
            .filter(|s| s.validate().is_ok() && s.run_id == run_id)
        {
            Some(s) => Read::Found(s),
            None => Read::Absent,
        },
    )
}

/// The final bundle's key and head, when the session reported one that is the pinned key and exists.
async fn final_head<B: Blobs>(
    blobs: &B,
    bucket: &str,
    run_id: &str,
    slice: u32,
    turn: Option<&TurnCompleteRequest>,
    summary: Option<&DirectSummary>,
    trust: &Trust,
) -> Res<Read<String>> {
    let key = s3::bundle_key_t(run_id, slice);
    let want_uri = s3::uri(bucket, &key);
    let from_turn = turn.and_then(|t| Some((t.bundle_uri.clone()?, t.last_commit_sha.clone()?)));
    let from_summary =
        summary.and_then(|s| Some((s.git.bundle_uri.clone()?, s.git.head_sha.clone()?)));
    for (uri, sha) in [from_turn, from_summary].into_iter().flatten() {
        if uri != want_uri || !sha_ok(&sha) {
            continue;
        }
        // A run that requires version records finds the bundle by its record: the version agentd wrote, with the digest S3 stored for it.
        let there = match trust {
            Trust::Legacy => blobs.exists(&key).await?,
            Trust::Unattested => false,
            Trust::Pinned(p) => {
                match pinned::check(blobs, &key, p.bundle.as_ref(), "bundle").await? {
                    Read::Found(()) => true,
                    Read::Absent => false,
                    Read::Refused(o) => return Ok(Read::Refused(o)),
                }
            }
        };
        if there {
            return Ok(Read::Found(sha));
        }
    }
    Ok(Read::Absent)
}

/// Said in the detail of `run.completed` when the checked copy could not be written.
const NOTE_COPY: &str = "the test report could not be saved to the run's evidence";
/// Said when the worker's own report could not be read (an error, not an absent object).
const NOTE_READ: &str = "the test report could not be read from storage";
/// Said when the report object is not the one agentd recorded: it was not used.
const NOTE_UNMATCHED: &str =
    "the test report did not match the harness's record of it and was not used";
/// Said in the detail of a run whose final files do not match the harness's record; `HARNESS_STOP_PREFIX` makes it the reason in the label.
fn unmatched_detail(object: &str) -> String {
    format!(
        "{HARNESS_STOP_PREFIX} the {object} saved at the end of the run does not match the harness's record of it. It was not used"
    )
}
/// Said when a run that requires version records sent none with its end.
const NOTE_NO_RECORD: &str = "The harness ended the run: the session sent no record of the files it saved at its end. They were not used";
/// Issue 1286: said in place of [`NOTE_NO_RECORD`] when the turn's error holds the words of a full disk ([`DiskWords::Full`]). The first
/// sentence is the reason in the label.
const NOTE_NO_RECORD_DISK: &str = "The harness ended the run: the session sent no record of the files it saved at its end, and its error says the session's disk was full. They were not used";
/// Issue 1428: said in place of [`NOTE_NO_RECORD`] when the turn's error says the disk refused writes ([`DiskWords::Refused`]). The first
/// sentence is the reason in the label.
const NOTE_NO_RECORD_REFUSED: &str = "The harness ended the run: the session sent no record of the files it saved at its end, and its error says the session's disk refused writes. They were not used";
/// Issue 1286: added after [`NOTE_NO_RECORD_DISK`] (and, issue 1428, [`NOTE_NO_RECORD_REFUSED`]) for a run on the microVM, whose checkout
/// sits on about 1 GB of session storage.
const NOTE_LARGER_DISK: &str = "A microVM session keeps the checkout on about 1 GB of storage; --compute instances has a larger disk.";

/// Issues 1286 and 1428: which disk fault a turn's error names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiskWords {
    /// No space was left: `no space left on device`, `os error 28`, `ENOSPC`, or agentd's titles of a full disk.
    Full,
    /// The disk refused writes: `Read-only file system`, `os error 30`, `EROFS`, `Input/output error`, `os error 5`, `EIO`, or agentd's
    /// titles of a read-only disk and of storage that refused a write.
    Refused,
}

/// True when `needle` stands in `haystack` as a whole word: no letter, digit or underscore touches either end (`os error 5` is not in
/// `os error 50`, and `eio` is not in `eiomap`). The same test as agentd's own for its codes.
fn has_word(haystack: &str, needle: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    haystack.match_indices(needle).any(|(at, _)| {
        haystack[..at].chars().next_back().is_none_or(|c| !word(c))
            && haystack[at + needle.len()..]
                .chars()
                .next()
                .is_none_or(|c| !word(c))
    })
}

/// Issues 1286 and 1428: which disk fault a turn's error names, in any letter case, by agentd's own words (`agentd::direct::disk::signal_of`
/// and its disk-stop titles). An error that names both is [`DiskWords::Full`], as `signal_of` decides: a mount that is read-only because it
/// is full is full. `TITLE_ENGINE_FAULT` names no disk and matches nothing here.
fn disk_words(error: &str) -> Option<DiskWords> {
    use agentd::direct::disk::{self, Signal};
    let t = error.to_lowercase();
    let signal = disk::signal_of(error);
    let has = |title: &str| t.contains(&title.to_lowercase());
    // `signal_of` holds the words of issue 1286 (`no space left on device`, `os error 28`), each code as a whole word (not `os error 280`),
    // and so also reads `TITLE_ENGINE_NO_SPACE`, which holds `no space left on device`.
    if signal == Some(Signal::NoSpace) || has(disk::TITLE) {
        return Some(DiskWords::Full);
    }
    (signal == Some(Signal::ReadOnly)
        || t.contains("input/output error")
        || has_word(&t, "os error 5")
        || has_word(&t, "eio")
        || has(disk::TITLE_READ_ONLY)
        || has(disk::TITLE_STORAGE_REFUSED))
    .then_some(DiskWords::Refused)
}

/// A fault of the report's storage is logged with the store's own words (the Lambda log) and told to the run's events in a fixed sentence
/// that carries none of them. The line is a JSON object, like the other warnings of this crate.
fn report_fault(run_id: &str, step: &str, why: &RunSessionError, note: &'static str) -> String {
    println!(
        "{}",
        json!({ "warning": "test-report", "runId": run_id, "step": step, "reason": why.to_string() })
    );
    note.to_string()
}

/// The clean-checkout test report of the run: what the package and the pull request say about it, and the checked copy in the
/// evidence. It never changes the label, the outcome or whether the run is delivered: a report that is missing, about another run or head,
/// or over a bound gives `None` and the run goes on as it would without one. So does a report whose storage failed (a copy that cannot be
/// written, a worker object that cannot be read), and then the second answer is a fault note: `finalize` puts it in the detail of
/// `run.completed`, so a missing grant is visible in the run's events. The checked copy once failed silently in a deployed stage.
/// The summary is computed here from the steps; a summary the worker wrote is not read. `worker` is the protocol of the run's worker, as the
/// session's summary names it: an older one does not list its whole plan, and then no line counts it (issue 1516).
#[allow(clippy::too_many_arguments)]
async fn test_report_summary<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
    head_sha: &str,
    request: &StartDirectRunRequest,
    trust: &Trust,
    owed_skip: Option<TestReport>,
    one: Res<Option<(TestReport, Option<String>)>>,
    worker: Option<&str>,
) -> (Option<TestReportSummary>, Option<String>) {
    if request.report_tests == Some(false) {
        return (Some(TestReportSummary::off()), None);
    }
    let key = s3::test_report_key_t(run_id, slice);
    let read_fault = |e: &RunSessionError| {
        let note = report_fault(run_id, "read-report", e, NOTE_READ);
        (None, Some(note))
    };
    // Issue 1339: a report that went on over sessions is made already; every other one is the object of the last session. A store that does
    // not give one of its parts is said as any report that could not be read: half a report is not delivered. Each report is held once: the
    // bytes of a stored one are dropped when it is parsed, and one that is made already is never written out to be parsed again.
    let (made, made_in) = match one {
        Ok(Some((r, note))) => (Some(r), note),
        Ok(None) => (None, None),
        Err(e) => return read_fault(&e),
    };
    let report = if made.is_some() {
        made
    } else {
        let stored = match trust {
            Trust::Legacy => match blobs.get(&key).await {
                Ok(bytes) => bytes,
                Err(e) => return read_fault(&e),
            },
            // Issue 1339: no record of the report session's objects (it was lost): the engine session's owed report is said as skipped.
            Trust::Unattested => None,
            Trust::Pinned(p) => {
                let pin = p.test_report.as_ref();
                match pinned::read(blobs, &key, pin, "test-report.json", MAX_REPORT_BYTES).await {
                    Ok(Read::Found(bytes)) => Some(bytes),
                    Ok(Read::Absent) => None,
                    Ok(Read::Refused(_)) => return (None, Some(NOTE_UNMATCHED.to_string())),
                    Err(e) => return read_fault(&e),
                }
            }
        };
        match stored {
            Some(bytes) if bytes.len() <= MAX_REPORT_BYTES => serde_json::from_slice(&bytes).ok(),
            Some(_) => None,
            // A session that owed the report and stored none, and got no report session, is delivered with a report that says why, so the
            // detail and the pull request say it too.
            None => owed_skip,
        }
    };
    let Some(report) = report.filter(|r: &TestReport| r.validate(run_id, head_sha).is_ok()) else {
        return (None, None);
    };
    let mut report = report.bounded();
    // A report agentd skipped for lack of time before the session's deadline is said in the run's detail in agentd's own words; so is a
    // report that a report session ended before it made (review of issue 1339, finding 5) and one that no report session could make. `finalize` begins them with a capital letter
    // when a sentence stands before them in the detail.
    let skipped = (report.status == TestReportStatus::NotRun
        && report.reason.as_deref().is_some_and(|r| {
            r == REPORT_SKIPPED_NO_TIME || r.starts_with(crate::report_session::REPORT_NOT_MADE)
        }))
    .then(|| report.reason.clone().unwrap_or_default());
    let summary = report.summary_of_worker(worker);
    report.summary = Some(summary.clone());
    // Issue 1488: the copy is never over the bound `ham pull` reads from the zip.
    let Some((summary, body)) = encode_copy(report, summary, worker) else {
        return (None, None);
    };
    let key = s3::evidence_test_report_key(run_id);
    // Issue 470 review, finding 9: the checked copy is keyed by the head it describes. It is written once per head; a copy of another
    // head (the refused head of a run whose repair attempt ran) is replaced, so the zip holds the report of the head it delivers. The
    // role's grant on this one key allows the write; the bucket keeps the earlier version.
    let other_head = matches!(blobs.get(&key).await, Ok(Some(old))
        if serde_json::from_slice::<TestReport>(&old).is_ok_and(|o| o.head_sha != head_sha));
    let written = if other_head {
        blobs.put(&key, &body).await.map(|()| true)
    } else {
        blobs.put_if_absent(&key, &body).await
    };
    match written {
        Ok(_) => (Some(summary), skipped.or(made_in)),
        Err(e) => (None, Some(report_fault(run_id, "save-copy", &e, NOTE_COPY))),
    }
}

/// The bytes of the checked copy of the report (issue 1488), with its summary set, and that summary: pretty JSON when the bytes are within
/// [`MAX_REPORT_BYTES`], else compact JSON, measured again; when the compact bytes are still over the bound (the summary added bytes after
/// [`TestReport::bounded`]), the report is bounded again, its summary set again, and encoded once more. The bytes written are the bytes
/// measured, so the copy in the zip is never over the 16 MiB that `ham pull` reads. `None` when even those are over the bound.
fn encode_copy(
    report: TestReport,
    summary: TestReportSummary,
    worker: Option<&str>,
) -> Option<(TestReportSummary, Vec<u8>)> {
    if let Ok(pretty) = serde_json::to_vec_pretty(&report)
        && pretty.len() <= MAX_REPORT_BYTES
    {
        return Some((summary, pretty));
    }
    if let Ok(compact) = serde_json::to_vec(&report)
        && compact.len() <= MAX_REPORT_BYTES
    {
        return Some((summary, compact));
    }
    let mut again = report.bounded();
    let summary = again.summary_of_worker(worker);
    again.summary = Some(summary.clone());
    serde_json::to_vec(&again)
        .ok()
        .filter(|b| b.len() <= MAX_REPORT_BYTES)
        .map(|b| (summary, b))
}

/// What the snapshot bundle of a session says of itself.
pub(crate) enum BundleSays {
    /// No bundle is at the key: the session has no copy.
    Nothing,
    /// The commit its header names for `refs/heads/snapshot`: the work the bundle holds.
    Commit(String),
    /// An object whose header cannot be read as a bundle's: the record names its commit and the validator judges it, as before.
    Unread,
}

/// Reads the header of the snapshot bundle of session `slice` (its first 8 KiB). agentd stores the bundle and then the record, so a
/// session that is stopped between the two leaves the bundle of its newest copy beside the record of the copy before it, or beside no
/// record. The bundle is the work, and it names its own commit: every reader takes that commit, as the download route does, and the
/// record says what the bundle is only when it names the same one.
pub(crate) async fn bundle_says<B: Blobs>(blobs: &B, run_id: &str, slice: u32) -> Res<BundleSays> {
    let key = s3::snapshot_bundle_key_t(run_id, slice);
    if !blobs.exists(&key).await? {
        return Ok(BundleSays::Nothing);
    }
    Ok(
        match blobs
            .get_prefix(&key, ham_core::snapshot::HEADER_BYTES)
            .await?
        {
            Some(prefix) => match ham_core::snapshot::bundle_head(&prefix) {
                Ok(commit) => BundleSays::Commit(commit),
                Err(_) => BundleSays::Unread,
            },
            None => BundleSays::Nothing,
        },
    )
}

pub(crate) async fn snapshot_head<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
) -> Res<Option<Snapshot>> {
    let record = match blobs.get(&s3::snapshot_json_key_t(run_id, slice)).await? {
        Some(bytes) => serde_json::from_slice::<SnapshotJson>(&bytes)
            .ok()
            .filter(|snap| sha_ok(&snap.head_sha)),
        None => None,
    };
    let of_record = |snap: SnapshotJson| Snapshot {
        unchanged: snap.base_sha.as_deref() == Some(snap.head_sha.as_str()),
        head_sha: snap.head_sha,
        at: snap.at,
        final_copy: snap.final_copy,
    };
    Ok(match bundle_says(blobs, run_id, slice).await? {
        BundleSays::Nothing => None,
        BundleSays::Commit(head) => Some(match record.filter(|snap| snap.head_sha == head) {
            Some(snap) => of_record(snap),
            // The record is missing or names the copy before this one: its time and its `final` are not this bundle's.
            None => Snapshot {
                head_sha: head,
                at: None,
                final_copy: false,
                unchanged: false,
            },
        }),
        BundleSays::Unread => record.map(of_record),
    })
}

/// The snapshot that `ham pull <run> --snapshot` downloads, when there is one. The route of control-api takes the newest session
/// of the run that has a bundle, the current one first, and the commit that bundle names; a record without its bundle is no
/// snapshot to download, and the session before it is asked. `slices` is the number of the run's current session. Only
/// [`finalize`](crate::finalize) calls this, for the sentence of a blocked reason; a delivery is built from `snapshot_head` too.
///
/// Agentd saves a copy when the engine stops (the record's `final`). Only the one of the run's current session is the work as the
/// engine left it; the copy of the end of an earlier session is the newest copy there is and no more, because the run worked on after it.
pub(crate) async fn newest_snapshot<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slices: u32,
) -> Res<Option<Snapshot>> {
    let newest = slices.max(1);
    for slice in (1..=newest).rev() {
        if let Some(mut found) = snapshot_head(blobs, run_id, slice).await? {
            found.final_copy = found.final_copy && slice == newest;
            return Ok(Some(found));
        }
        // The route stops at the newest session that has a bundle. A bundle whose header cannot be read and that has no record is no copy
        // it serves (it answers that the snapshot cannot be read), and no session before it is asked.
        if blobs
            .exists(&s3::snapshot_bundle_key_t(run_id, slice))
            .await?
        {
            return Ok(None);
        }
    }
    Ok(None)
}

/// Whether a session that ended with no result ended because its heartbeat stopped, read as [`outcome_without_summary`] reads it:
/// `States.HeartbeatTimeout`, or `States.Timeout` well before the limit of the task. Every other end without a result (a start that
/// failed, a state that failed) is no silence.
pub(crate) fn heartbeat_stopped(session: &SessionState, session_age_s: Option<u64>) -> bool {
    match session.failure.as_ref().and_then(|f| f.error.as_deref()) {
        Some("States.HeartbeatTimeout") => true,
        Some("States.Timeout") => {
            session_age_s.is_some_and(|a| a + TIMEOUT_SLACK_S < SESSION_TASK_TIMEOUT_S)
        }
        _ => false,
    }
}

/// Seconds from the start of the session task (the Turn item `start-session` wrote) to `now_ms`; `None` when no Turn or no start time exists.
pub(crate) async fn session_age_s<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    slice: u32,
    now_ms: u64,
) -> Res<Option<u64>>
where
    S: Store,
{
    let turn = deps.store.get_turn(run_id, DIRECT_AGENT_ID, slice).await?;
    Ok(turn
        .and_then(|t| t.started_at_ms)
        .map(|started| now_ms.saturating_sub(started) / 1000))
}

/// Issue 1359: the whole run's wall time, in seconds from the start of session 1 (its Turn item's `startedAtMs`, else its `startedAt`) to
/// `planned_at_ms`, the time of the plan's decision, which a retry reads back. `None` when session 1 has no Turn item or no start time.
pub(crate) async fn whole_wall_s<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    planned_at_ms: u64,
) -> Res<Option<u64>>
where
    S: Store,
{
    let turn = deps.store.get_turn(run_id, DIRECT_AGENT_ID, 1).await?;
    Ok(turn
        .and_then(|t| {
            t.started_at_ms
                .or_else(|| crate::run_ended::parse_rfc3339_ms(&t.started_at))
        })
        .map(|started| planned_at_ms.saturating_sub(started) / 1000))
}

fn rule_refs(request: &StartDirectRunRequest) -> Vec<DirectRuleRef> {
    request
        .rules
        .iter()
        .map(|f| DirectRuleRef {
            name: f.path.clone(),
            sha256: f.sha256.clone(),
            bytes: Some(f.content.len() as u64),
        })
        .collect()
}

/// What the packager renders: agentd's summary when there is one, else what the state and the request tell.
fn evidence(
    summary: Option<&DirectSummary>,
    head_source: HeadSource,
    outcome: DirectOutcome,
    detail: Option<&String>,
    request: &StartDirectRunRequest,
    turn: Option<&TurnCompleteRequest>,
) -> DirectEvidence {
    // The engine of the run is the request's; a run that named none is a Cline run.
    let engine = Engine::or_default(request.engine);
    match summary {
        Some(s) => s.to_evidence(head_source),
        None => DirectEvidence {
            refused_storage_writes: 0,
            message_before_review: None,
            copies: None,
            // Set by `plan_delivery` from the Run item (issue 1135).
            backend_version: None,
            outcome,
            label: outcome.label_for_engine(engine, detail.map(String::as_str)),
            detail: detail.cloned(),
            stop_reason: turn.map(|t| t.finish_reason.clone()),
            cline_message: turn.and_then(|t| t.summary.clone()),
            model_id: request.model.clone(),
            engine_version: None,
            rules: rule_refs(request),
            usage: turn.and_then(|t| t.usage),
            wall_s: None,
            head_source,
            final_model_id: None,
            model_switches: 0,
            test_report: None,
            review: None,
            flow: None,
            engine: request.engine.filter(|e| *e != Engine::DEFAULT),
            // What the engine was told about the delivery is the worker's record; a run with no summary has none.
            delivery_note: None,
            placed_attachments: Vec::new(),
        },
    }
}

/// What `plan-delivery` decided, as `evidence/direct.json` stores it.
struct Decision {
    outcome: DirectOutcome,
    detail: Option<String>,
    head_sha: Option<String>,
    head_source: Option<HeadSource>,
    summary: Option<DirectSummary>,
    snapshot_at: Option<String>,
    planned_at_ms: u64,
    source_key: Option<String>,
    integrity_refusal: Option<String>,
    cancel_requested_at: Option<String>,
    /// Issue 1122: the head is a copy the service read back ([`EvidenceFile::read_back`]).
    read_back: bool,
}

impl From<EvidenceFile> for Decision {
    fn from(e: EvidenceFile) -> Self {
        Decision {
            outcome: e.outcome,
            detail: e.detail,
            head_sha: e.head_sha,
            head_source: e.head_source,
            summary: e.summary,
            snapshot_at: e.snapshot_at,
            planned_at_ms: e.planned_at_ms,
            source_key: e.source_key,
            integrity_refusal: e.integrity_refusal,
            cancel_requested_at: e.cancel_requested_at,
            read_back: e.read_back,
        }
    }
}

pub async fn plan_delivery<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    staged: &Value,
    session: &SessionState,
    loop_state: &LoopState,
) -> Res<PlannedDelivery>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let bucket = deps.cfg.bucket.as_str();
    let slice = loop_state.slice.max(1);
    let run = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))?;
    // The record of the user's keep-the-work cancel. It is read here and not taken from the loop state, so a run whose `next-slice`
    // failed (the machine then comes here with the loop state of a slice that was never decided) still ends as a cancelled run.
    let cancel_at = run.cancel_requested_at.clone();
    // Issue 1135: the backend version the stage reported when it created the run, for the evidence; a value of another form is not carried.
    let started_on = run
        .backend_version
        .clone()
        .filter(|v| harness_protocol::store::backend_version_ok(v));
    let (request, _) = read_request(&deps.store, &deps.blobs, run_id).await?;
    // The engine of the run is the request's; a request that named none is a Cline run.
    let engine = Engine::or_default(request.engine);
    let base_sha = staged
        .get("baseSha")
        .and_then(Value::as_str)
        .filter(|s| sha_ok(s))
        .map(str::to_string);
    let turn: Option<TurnCompleteRequest> = session
        .turn
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    // How far the end-of-run objects of the slice can be trusted. A run that requires version records reads only the versions agentd wrote.
    let trust = pinned::trust_of(&deps.store, run_id, turn.as_ref()).await?;

    // Issue 1507: a session that handed over sealed nothing, and neither did one that could not restore the work. The run is delivered, so
    // no session takes what waits: it is closed here when `next-slice` failed before it could. A failed session may have sealed nothing
    // either. Issue 1510: a ledger that fails keeps no finished work back.
    let failed = session.failure.as_ref().is_some_and(StatesFailure::is_set);
    let several_sessions = slice > 1 || turn.as_ref().is_some_and(|t| t.handoff == Some(true));
    if failed || several_sessions {
        crate::messages::close_before_delivery(&deps.store, run_id).await;
    }
    // A session whose state failed (a lost heartbeat, the time limit) may still be running Cline: stop it before its
    // bucket is read, so the head chosen below is the last one it will ever write and the validator reads the same
    // bundle (review S2). A stop that fails fails the op; the machine retries it.
    if failed {
        crate::finalize::end_closed_session(deps, run_id).await?;
    }

    // Issue 1206: a start refused for its machine before anything of the session was written (the stored request, the stage's policy
    // and the staged check give the same refusal again). No session ran. A recorded cancel keeps its own end. Issue 1404: a first start the
    // invocation check refused (`slices::invocation_refused`) ran no session either, and ends the same way with the refusal's words.
    let refused = match session.failure.as_ref() {
        Some(f) if turn.is_none() && cancel_at.is_none() => crate::compute::refused_start(
            f.error.as_deref(),
            &crate::ops::failure_reason(f),
            deps.store
                .get_agent(run_id, DIRECT_AGENT_ID)
                .await?
                .is_some(),
            request.compute.as_ref(),
            deps.cfg.compute.policy,
            staged,
        )
        .or(slices::invocation_refused(deps, run_id, slice, f).await?),
        _ => None,
    };
    // Review of issue 1247 part B (finding 2): the start of the repair slice was refused because the run's worker does not read the findings
    // (`slices::older_worker_refused`). No repair session ran, so the run is delivered as it was before the attempt: the decision the attempt set
    // aside comes back (written once, so a retry finds the same), and the plan is of the slice before the repair, with the trust of that decision.
    let older = match session.failure.as_ref() {
        // Issue 1339: a report session refused the same way is delivered by the path of the report session below (the engine session's
        // work and the skip sentence), not by this one, which brings back the decision a repair set aside.
        Some(f) if turn.is_none() && cancel_at.is_none() && slice > 1 => {
            let plan = slices::read_plan(&deps.blobs, run_id, slice).await?;
            !plan.as_ref().is_some_and(|p| p.report_only)
                && slices::older_worker_refused(deps, run_id, slice, f, plan.as_ref())
                    .await?
                    .is_some()
        }
        _ => false,
    };
    // Review of issue 1402 (finding 1): a start refused before any invoke (`slices::never_invoked_refusal`) ends the run as the refusal of
    // issue 1206 does, with its own words; the run delivers what the loop left (the work the refused slice was to restore). The stored
    // decision of `next-slice` says so (`refusedStart`), so a plan after a `next-slice` that failed keeps the end of a lost session. The
    // refusal of an older worker above keeps its own path.
    let refused = match (refused, session.failure.as_ref()) {
        (Some(r), _) => Some(r),
        (None, Some(f)) if !older && turn.is_none() && cancel_at.is_none() => {
            let decided = slices::read_end(&deps.blobs, run_id, slice)
                .await?
                .is_some_and(|e| e.refused_start);
            let plan = slices::read_plan(&deps.blobs, run_id, slice).await?;
            if decided {
                slices::never_invoked_refusal(deps, run_id, slice, f, plan.as_ref()).await?
            } else {
                None
            }
        }
        _ => None,
    };
    // Issue 1420 (the review of the fix of issue 1402, finding 3): whether a session of the run ran before the slice whose start was
    // refused: an earlier slice whose Turn item says that it was invoked, or whose end record holds a heartbeat or an end notice (issue
    // 1464, `any_session_invoked`). Only then did the engine start; a run whose earlier starts never ran (throttled, paused) is a start that
    // failed before the prompt, whatever the slice's number.
    let ran_before = match refused.as_ref() {
        Some(_) => any_session_invoked(deps, run_id, slice - 1).await?,
        None => false,
    };
    // Issue 1464: a run whose starts never ran (each failed before the runtime was invoked: throttled, no EC2 capacity, the vCPU limit)
    // until the loop itself ended it at the run's time or its session cap. No session ran and the engine never got the prompt, so it is
    // a start that failed before the prompt, never a lost session. Only the loop's own end record says so: a direct call of the op without
    // a loop decision, a missed heartbeat or the task's time limit (names that come only after the invoke) keep their old path. A heartbeat
    // or the worker's notice of its end in that record is the session's own record that it ran,
    // so such a slice keeps its old path too.
    let never_started = match session.failure.as_ref() {
        Some(f)
            if refused.is_none()
                && !older
                && turn.is_none()
                && cancel_at.is_none()
                && session.ended().is_none()
                && f.error
                    .as_deref()
                    .is_some_and(|e| e != "States.HeartbeatTimeout" && e != "States.Timeout") =>
        {
            let end = slices::read_end(&deps.blobs, run_id, slice)
                .await?
                .filter(|e| {
                    e.kind == slices::EndKind::Lost
                        && !e.cont
                        && !e.refused_start
                        && e.last_heartbeat_at.is_none()
                        && e.ended_at.is_none()
                        && matches!(
                            e.loop_end.as_deref(),
                            Some(
                                ham_core::lost_session::END_TIME
                                    | ham_core::lost_session::END_SESSION_CAP
                            )
                        )
                });
            match end {
                Some(e) if !any_session_invoked(deps, run_id, slice).await? => Some(NeverStarted {
                    slice,
                    cap: e.loop_end.as_deref() == Some(ham_core::lost_session::END_SESSION_CAP),
                    cause: slices::start_failure(Some(f)),
                }),
                _ => None,
            }
        }
        _ => None,
    };
    let (slice, trust) = if older {
        if let Some(bytes) = deps
            .blobs
            .get(&crate::repair::before_repair_key(run_id))
            .await?
        {
            deps.blobs
                .put_if_absent(&s3::evidence_key(run_id), &bytes)
                .await?;
        }
        let pins = deps
            .blobs
            .get(&s3::evidence_key(run_id))
            .await?
            .and_then(|b| serde_json::from_slice::<EvidenceFile>(&b).ok())
            .and_then(|e| e.output_pins);
        let trust = match pins {
            Some(p) => Trust::Pinned(p),
            None => pinned::trust_of(&deps.store, run_id, None).await?,
        };
        (slice - 1, trust)
    } else {
        (slice, trust)
    };
    // Issue 1339: the run's last session is the report session. The run delivers the work, the outcome, the label and the summary of the
    // engine session before it, read with the version records of that session's turn-complete (kept in the decision); the clean-checkout
    // test report is the report session's, of the same head. The last slice stays the one `finalize` and the session count read.
    let last_slice = slice;
    let report_trust = trust.clone();
    // Review of issue 1339 (finding 5): the turn-complete of the report session, when the last session is one that ran (its Turn item
    // was invoked): a report it left none of is said with its end reason, not as a skip for time.
    let mut report_session_turn: Option<Option<TurnCompleteRequest>> = None;
    let report_turn = turn.clone();
    let (slice, turn, trust) =
        match crate::report_session::delivered(&deps.blobs, run_id, slice).await? {
            Some(d) => {
                let invoked = deps
                    .store
                    .get_turn(run_id, DIRECT_AGENT_ID, slice)
                    .await?
                    .is_some_and(|t| t.invoked_at.is_some());
                if invoked {
                    report_session_turn = Some(turn.clone());
                }
                let trust = pinned::trust_of(&deps.store, run_id, d.engine_turn.as_ref()).await?;
                (d.engine_slice, d.engine_turn, trust)
            }
            None => (slice, turn, trust),
        };
    let report_slice = last_slice;
    // Issue 1339: the turn-complete of the last session, from which the one report of a report that went on is made.
    let last_turn = report_turn;

    // The decision is made once and written once: a retry (or a second attempt that raced this one) returns the stored
    // head, outcome, label and time, whatever the session wrote to the bucket in between.
    let key = s3::evidence_key(run_id);
    let stored = |bytes: Vec<u8>| {
        serde_json::from_slice::<EvidenceFile>(&bytes)
            .ok()
            .filter(|e| e.run_id == run_id)
            .map(Decision::from)
    };
    let existing = deps.blobs.get(&key).await?.and_then(stored);
    let Decision {
        outcome,
        detail,
        head_sha,
        head_source,
        summary,
        snapshot_at,
        planned_at_ms,
        source_key,
        integrity_refusal,
        cancel_requested_at,
        read_back,
    } = match existing {
        Some(d) => d,
        None => {
            // An end-of-run object that is not the one agentd recorded is not used, and the run's final files are not delivered.
            let mut refusal: Option<&'static str> = None;
            let summary = match read_summary(&deps.blobs, run_id, slice, &trust).await? {
                Read::Found(s) => Some(s),
                Read::Absent => None,
                Read::Refused(o) => {
                    refusal = Some(o);
                    None
                }
            };
            let found = if refusal.is_some() {
                Read::Absent
            } else {
                final_head(
                    &deps.blobs,
                    bucket,
                    run_id,
                    slice,
                    turn.as_ref(),
                    summary.as_ref(),
                    &trust,
                )
                .await?
            };
            let found = match found {
                Read::Found(sha) => Some(sha),
                Read::Absent => None,
                Read::Refused(o) => {
                    refusal = Some(o);
                    None
                }
            };
            // The head: the final bundle, else the copy the service read back from this slice's storage when next-slice chose it,
            // else the last snapshot, else (a slice after the first that left nothing of its own) the work it restored from an earlier
            // slice: the read-back copy its plan named, or the bundle or snapshot. `read_back` says that the work is a copy read back.
            // Issue 864: the session whose read-back copy this choice skipped because its object was written over after the read's check.
            let mut written_over: Option<u32> = None;
            let (head_sha, head_source, snapshot_at, source_key, read_back) = if refusal.is_some() {
                (None, None, None, None, false)
            } else {
                match found {
                    Some(sha) => (Some(sha), Some(HeadSource::Final), None, None, false),
                    None => match noted(
                        read_back_pick(&deps.blobs, run_id, slice).await?,
                        &mut written_over,
                    ) {
                        Some(r) => (
                            Some(r.head),
                            Some(HeadSource::Snapshot),
                            None,
                            Some(r.key),
                            true,
                        ),
                        None => match snapshot_head(&deps.blobs, run_id, slice).await? {
                            Some(s) => (
                                Some(s.head_sha),
                                Some(HeadSource::Snapshot),
                                s.at,
                                None,
                                false,
                            ),
                            None => match restored_or_went_on_from(
                                &deps.blobs,
                                run_id,
                                slice,
                                run.recovered_copy.as_deref().map(|c| c.session),
                                &mut written_over,
                            )
                            .await?
                            {
                                Some(r) => (
                                    Some(r.head),
                                    Some(HeadSource::Snapshot),
                                    None,
                                    Some(r.key),
                                    true,
                                ),
                                None => match restored_head(&deps.blobs, run_id, slice).await? {
                                    Some(r) => {
                                        // When the restored work is the snapshot of an earlier session, its record names the
                                        // time, and the detail says it as for a snapshot of the last session.
                                        let at = slices::copy_time(
                                            &deps.blobs,
                                            run_id,
                                            slice.saturating_sub(1),
                                            &r,
                                        )
                                        .await?;
                                        (r.head, Some(HeadSource::Snapshot), at, Some(r.key), false)
                                    }
                                    None => (None, None, None, None, false),
                                },
                            },
                        },
                    },
                }
            };
            let ms = deps.cfg.now_ms();
            // The outcome and label: agentd's, else from how the state ended. The age of the session is read only when the name of
            // the failure needs it.
            let timed_out = session
                .failure
                .as_ref()
                .and_then(|f| f.error.as_deref())
                .is_some_and(|e| e == "States.Timeout");
            let age_s = if summary.is_none() && timed_out {
                session_age_s(deps, run_id, slice, ms).await?
            } else {
                None
            };
            let by_loop = loop_state.end_reason == Some(EndReason::Cancelled);
            let mut unanswered_cancel = false;
            let (outcome, detail) = match (&summary, refusal) {
                (_, Some(object)) => (DirectOutcome::StoppedOther, Some(unmatched_detail(object))),
                // Review of the fix of issue 1402 (finding B): the start of a later session was refused after an earlier one ran. The
                // engine did start, so this is no start that failed before the prompt: the harness ended the run, and its label names
                // the session whose start was refused, in the refusal's own words. Issue 1420: "an earlier one ran" is a record of an
                // invoked slice, never the slice's number alone.
                (None, None) if refused.is_some() && ran_before => (
                    DirectOutcome::StoppedOther,
                    refused.as_deref().map(|r| {
                        cut(&format!(
                            "{HARNESS_STOP_PREFIX} the start of session {slice} was refused. {r}"
                        ))
                    }),
                ),
                // Issue 1206: a start refused for its machine: no session ran, so the outcome is the one of a start that failed
                // before the prompt, in the refusal's own words.
                (None, None) if refused.is_some() => (
                    DirectOutcome::StoppedSetupFailed,
                    refused.as_deref().map(cut),
                ),
                // A session that left a summary and got no successor because the cancel was recorded keeps its outcome and
                // detail, and one sentence says why no further session was started.
                (Some(s), None) if by_loop => (
                    s.outcome,
                    Some(with_cancel_sentence(
                        s.detail.as_deref(),
                        cancel_at.as_deref(),
                    )),
                ),
                (Some(s), None) => (s.outcome, s.detail.clone()),
                // The session ended with a turn-complete, but a run that requires version records got none: its files are not the harness's.
                // Issue 1286: when the turn's error names a full disk, the first sentence says so, and a microVM run is told of the larger disk.
                // Issue 1428: a disk that refused writes (read-only, I/O error) is named the same way in its own words.
                (None, None) if turn.is_some() && trust == Trust::Unattested => {
                    let disk = turn
                        .as_ref()
                        .and_then(|t| t.error.as_deref())
                        .and_then(disk_words)
                        .map(|w| match w {
                            DiskWords::Full => NOTE_NO_RECORD_DISK,
                            DiskWords::Refused => NOTE_NO_RECORD_REFUSED,
                        });
                    let detail = if let Some(head) = disk {
                        let microvm = deps
                            .store
                            .get_agent(run_id, DIRECT_AGENT_ID)
                            .await?
                            .is_some_and(|a| {
                                crate::compute::recorded(&a)
                                    == Some(crate::compute::Compute::Microvm)
                            });
                        if microvm {
                            format!("{head}. {NOTE_LARGER_DISK}")
                        } else {
                            head.to_string()
                        }
                    } else {
                        NOTE_NO_RECORD.to_string()
                    };
                    (DirectOutcome::StoppedOther, Some(detail))
                }
                // The cancel is recorded and the session left no result. No engine stop was observed, so the outcome is the
                // harness's own end of the run, and the detail says what the user did and what became of the sessions.
                (None, None) if cancel_at.is_some() => {
                    unanswered_cancel = true;
                    let started_after =
                        started_after_cancel(deps, run_id, slice, cancel_at.as_deref()).await?;
                    (
                        DirectOutcome::StoppedOther,
                        Some(cancel_detail(cancel_at.as_deref(), started_after)),
                    )
                }
                // Issue 1464: every start of the run failed before the runtime was invoked until the loop ended it: no session ran, so
                // the outcome is the one of a start that failed before the prompt, with what ended the run and the cause.
                (None, None) if never_started.is_some() => (
                    DirectOutcome::StoppedSetupFailed,
                    never_started.as_ref().map(|n| cut(&n.detail())),
                ),
                (None, None) => outcome_without_summary(session, turn.as_ref(), age_s),
            };
            // A delivery from a snapshot says so in the detail, which the card, `run.completed` and EVIDENCE.md carry.
            let detail = match head_source {
                // A copy read back is not worded as a saved snapshot. Issue 864: when the read-back copy of the ending session
                // was skipped because its object was written over, and the files delivered were read back from an earlier session, the
                // detail says both, before the sentence of a copy read back.
                Some(HeadSource::Snapshot) if read_back => {
                    let from = source_key.as_deref().and_then(|key| {
                        (1..=slice).find(|k| s3::recovery_bundle_key(run_id, *k) == key)
                    });
                    let sentence = match written_over.zip(from) {
                        Some((n, m)) => format!(
                            "{} {READ_BACK_SENTENCE}",
                            written_over_read_back_sentence(n, m)
                        ),
                        None => READ_BACK_SENTENCE.to_string(),
                    };
                    Some(with_snapshot_sentence(detail.as_deref(), &sentence))
                }
                Some(HeadSource::Snapshot) => {
                    let sentence = snapshot_sentence(snapshot_at.as_deref());
                    // Issue 864: a read-back copy that was skipped because its object was written over is said, before what was delivered.
                    let sentence = match written_over {
                        Some(n) => format!("{} {sentence}", written_over_sentence(n)),
                        None => sentence,
                    };
                    Some(with_snapshot_sentence(detail.as_deref(), &sentence))
                }
                // Issue 864: nothing is delivered, and the one copy there was is a read-back copy written over after its check.
                None => match written_over {
                    Some(n) => Some(with_snapshot_sentence(
                        detail.as_deref(),
                        &written_over_nothing_sentence(run_id, n),
                    )),
                    None => detail,
                },
                _ => detail,
            };
            // Issue 470 review, finding 7: the session of the repair attempt was told only to remove what the scan flagged; its outcome
            // is the run's label, and the detail says so. Second review, N5: so is a session that replaced a lost repair session (the
            // repair session is the run's last, so a later slice is only ever its replacement). Issue 1226 (F1): only when that session
            // was invoked; a repair slice whose start was refused ran nothing.
            let detail = if crate::repair::repair_slice(&deps.blobs, run_id)
                .await?
                .is_some_and(|r| slice >= r)
                && crate::repair::attempted(&deps.store, &deps.blobs, run_id).await?
            {
                Some(with_snapshot_sentence(
                    detail.as_deref(),
                    crate::repair::REPAIR_OUTCOME_SENTENCE,
                ))
            } else {
                detail
            };
            let file = EvidenceFile {
                schema_version: 1,
                run_id: run_id.to_string(),
                outcome,
                label: outcome.label_for_engine(engine, detail.as_deref()),
                detail: detail.clone(),
                head_source,
                head_sha: head_sha.clone(),
                base_sha: base_sha.clone(),
                planned_at: dispatcher::items::rfc3339(ms / 1000),
                planned_at_ms: ms,
                failure: session.failure.clone().filter(StatesFailure::is_set),
                summary: summary.clone(),
                snapshot_at: snapshot_at.clone(),
                source_key: source_key.clone(),
                slice: Some(slice),
                output_pins: match &trust {
                    Trust::Pinned(p) => Some(p.clone()),
                    Trust::Legacy | Trust::Unattested => None,
                },
                integrity_refusal: refusal.map(str::to_string),
                // The time of the cancel is part of the decision when the run ends because of it.
                cancel_requested_at: cancel_at.clone().filter(|_| unanswered_cancel || by_loop),
                backend_version: started_on.clone(),
                read_back: read_back && head_source == Some(HeadSource::Snapshot),
                objective: Some(
                    harness_protocol::direct::head_json_bytes(
                        &request.prompt,
                        text::OBJECTIVE_RECORD_MAX_BYTES,
                    )
                    .to_string(),
                ),
                objective_chars: Some(
                    u64::try_from(request.prompt.chars().count()).unwrap_or(u64::MAX),
                ),
                earlier_messages: crate::earlier::best_effort(
                    deps,
                    run_id,
                    &crate::earlier::quoted(summary.as_ref(), turn.as_ref()),
                )
                .await,
            };
            let body = serde_json::to_vec_pretty(&file)
                .map_err(|e| RunSessionError::Invalid(format!("evidence/direct.json: {e}")))?;
            if deps.blobs.put_if_absent(&key, &body).await? {
                Decision::from(file)
            } else {
                // Another attempt wrote it between our read and our write: its decision stands.
                match deps.blobs.get(&key).await?.and_then(stored) {
                    Some(winner) => winner,
                    None => Decision::from(file),
                }
            }
        }
    };

    // Why the loop ended, as `finalize` reads it. A decision (new or read back) that holds the time of a cancel ends the run for
    // the cancel, whatever the loop state says: the state of a failed `next-slice` names no reason. The run's total time and a run that
    // someone else ended keep their own reason.
    let end_reason = match loop_state.end_reason {
        Some(EndReason::TotalTime | EndReason::RunEnded) => loop_state.end_reason,
        _ if cancel_requested_at.is_some() => Some(EndReason::Cancelled),
        other => other,
    };
    // The sessions that were invoked. A slice whose start was refused never ran and is not counted.
    let sessions = if deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, last_slice)
        .await?
        .is_some_and(|t| t.invoked_at.is_some())
    {
        last_slice
    } else {
        last_slice.saturating_sub(1)
    };

    // Issue 1286: the typed fact of a session that ended with a turn-complete and no record of its end-of-run files, on a run that requires
    // them. It is read from the same inputs on a retry (the turn decides the trust, and such a run reads no summary), never from the detail.
    // The review of issue 1286: a cancel the Run item records wins, also when the loop ended for another reason (`finalize` would otherwise
    // end the run `stalled` with `no_end_record`, as if the user had not cancelled it).
    let no_end_record = turn.is_some()
        && trust == Trust::Unattested
        && summary.is_none()
        && integrity_refusal.is_none()
        && cancel_at.is_none();
    // Issue 1507: the run names every message its end rejected: the summary speaks of its own session only, and of the messages that
    // session had been told of.
    let named = observations_of(summary.as_ref(), run_id);
    let observations = crate::messages::not_delivered(&deps.store, run_id, named).await;

    let (Some(head_sha), Some(head_source)) = (head_sha, head_source) else {
        return Ok(PlannedDelivery {
            sessions: Some(sessions),
            deliver: false,
            reason: Some(match &integrity_refusal {
                Some(object) => format!(
                    "the {object} saved at the end of the run does not match the harness's record of it; nothing was delivered"
                ),
                // No session answered the cancel and no copy had been saved.
                None if cancel_requested_at.is_some() && is_cancel_detail(detail.as_deref()) => {
                    cancel_no_copy_reason(cancel_requested_at.as_deref())
                }
                // Issue 1206: no session ran, so none ended.
                None if refused.is_some() && outcome == DirectOutcome::StoppedSetupFailed => {
                    REFUSED_START_REASON.into()
                }
                // Issue 1464: no session started, so none ended before its work was saved.
                None if outcome == DirectOutcome::StoppedSetupFailed && never_started.is_some() => {
                    never_started
                        .as_ref()
                        .map(NeverStarted::reason)
                        .unwrap_or_default()
                }
                None => "the session ended before any work was saved".into(),
            }),
            outcome,
            label: outcome.label_for_engine(engine, detail.as_deref()),
            detail,
            observations,
            head_sha: None,
            head_source: None,
            validate: None,
            push_pr: None,
            package: None,
            no_pr_reason: None,
            report_note: None,
            planned_at_ms,
            slice: last_slice,
            end_reason,
            // No head is delivered, so no count describes what the user receives.
            goal_stop: None,
            rounds_clause: None,
            no_end_record,
            // Issue 1362: the summary still says which model the session ended on.
            ended_on: ended_on_of(summary.as_ref()),
        });
    };

    let source_bundle = match (head_source, source_key) {
        (_, Some(key)) => key,
        (HeadSource::Final, None) => s3::bundle_key_t(run_id, slice),
        (HeadSource::Snapshot, None) => s3::snapshot_bundle_key_t(run_id, slice),
    };
    // The pin of the final bundle: the validator is told it below, and the artifact-ready event names it.
    let bundle_pin = match (&trust, head_source) {
        (Trust::Pinned(p), HeadSource::Final) => p.bundle.as_ref(),
        _ => None,
    };
    // Issue 1350: the head that is delivered is stored. One harness event, before the run is delivering, so a coordinator can start its own
    // checks of the head while the run's delivery goes on; it is no delivery, and the validator can still refuse it.
    let ready = ham_core::artifact_ready::ArtifactReady {
        kind: ham_core::artifact_ready::KIND.to_string(),
        session: slice,
        head_sha: head_sha.clone(),
        source: match head_source {
            HeadSource::Final => ham_core::artifact_ready::SOURCE_FINAL,
            HeadSource::Snapshot => ham_core::artifact_ready::SOURCE_SNAPSHOT,
        }
        .to_string(),
        object: source_bundle.clone(),
        sha256: bundle_pin.map(|p| p.sha256.clone()),
        version_id: bundle_pin.and_then(|p| p.version_id.clone()),
    };
    // From here the machine delivers. Both words hold only while the run is active (issue 1515): a plan that comes after the run's end, because
    // another op ended it meanwhile, tells nobody that the run is at work. The ops behind this one read the end.
    let words = [
        events::artifact_ready(run_id, planned_at_ms, slice, &ready),
        events::goal_delivering(run_id, planned_at_ms),
    ];
    deps.store.set_delivering(run_id, &words).await?;
    let mut validate = json!({
        "runId": run_id, "headSha": head_sha, "allowedGlobs": ["**", "!.git/**"],
        "sourceBundleUri": s3::uri(bucket, &source_bundle),
        "engineConfig": "executable-only",
    });
    // The commit the validator judges from. For a follow-up of a run whose head no delivery check passed, that is further back
    // than the staged base; without one the validator judges every file of the head.
    let judged = judged_base(deps, &run.target, &request, base_sha.as_deref()).await?;
    if let Some(b) = &judged.base {
        validate["baseSha"] = json!(b);
    }
    // The runs whose commits are judged with this run's. The validator reads the items they stored for the copy rule; a run judged
    // from its own base names none, and the member stays off the payload.
    if !judged.sources.is_empty() {
        validate["sourceRunIds"] = json!(judged.sources);
    }
    // A run that delivers a zip alone says so, and the validator then delivers a workflow file or a root build specification
    // and reports it. A repository run sends no member, which the validator reads as a pull request, as it reads an earlier release.
    if matches!(run.target, RunTarget::S3Only) {
        validate["target"] = json!("zip");
    }
    // Issue 1319: a repository run whose stored request takes workflow files says so, and the validator then delivers a change under
    // `.github/workflows/` and reports it; the root build specification stays refused. A run without the member sends the payload it had.
    let workflow_files =
        request.delivery_workflow_files == Some(true) && !matches!(run.target, RunTarget::S3Only);
    if workflow_files {
        validate["workflowFiles"] = json!(true);
    }
    // The validator reads the version agentd recorded for the bundle and checks its digest, not the object at the key.
    if let Some(pin) = bundle_pin {
        validate["sourceBundleSha256"] = json!(pin.sha256);
        if let Some(v) = &pin.version_id {
            validate["sourceBundleVersionId"] = json!(v);
        }
    }
    // The user's per-run setting: a delivered copy of a stored third-party file is reported as
    // a finding and the run passes. The default (`block`, or no member) stays off the payload.
    if request.third_party == Some(ThirdPartyMode::Allow) {
        validate["thirdParty"] = json!("allow");
    }
    // Issue 470 (design record 0280 item 2): after the run's repair attempt, and for a follow-up of a run the delivery gate refused for
    // secret findings alone, the validator builds the export itself from the final tree and judges exactly that export: content that
    // only an earlier commit held does not leave with it.
    if crate::repair::attempted(&deps.store, &deps.blobs, run_id).await?
        || crate::repair::continues_secret_block(&deps.blobs, &judged.sources).await?
    {
        validate["flatten"] = json!(true);
    }

    let mut ev = evidence(
        summary.as_ref(),
        head_source,
        outcome,
        detail.as_ref(),
        &request,
        turn.as_ref(),
    );
    if head_source == HeadSource::Snapshot {
        // agentd's own detail, with the sentence about the snapshot after it.
        ev.detail = detail.clone();
    }
    ev.backend_version = started_on.clone();
    // Issue 1359: a run of more than one session shows the whole run's time (EVIDENCE.md's Wall time row reads `wallS`); the last
    // session's own time stays beside it in the pull request, labelled as such. A run of one session keeps the session's time.
    let last_session_s = ev.wall_s;
    let whole_s = if sessions > 1 {
        whole_wall_s(deps, run_id, planned_at_ms).await?
    } else {
        None
    };
    if whole_s.is_some() {
        ev.wall_s = whole_s;
    }
    // The message sits in the state twice (the turn result and the evidence the packager gets), so the package carries a preview inside the state
    // budget. The whole message is in `evidence/direct.json`, which the zip holds.
    // A run whose summary kept the message before the review round (protocol 1.69.0) carries two messages: they share the budget of one, so
    // the state holds no more than it held before.
    let (room_last, room_before) = text::share_room(
        ev.cline_message
            .as_deref()
            .map_or(0, harness_protocol::direct::json_len),
        ev.message_before_review
            .as_deref()
            .map_or(0, harness_protocol::direct::json_len),
        MAX_STATE_MESSAGE_BYTES,
    );
    ev.cline_message = ev
        .cline_message
        .take()
        .map(|m| message_preview(&m, room_last, STATE_PREVIEW_NOTE));
    ev.message_before_review = ev
        .message_before_review
        .take()
        .map(|m| message_preview(&m, room_before, STATE_PREVIEW_NOTE));
    // The clean-checkout test report: a summary beside the label, never a part of it.
    // Issue 1339: the report is the report session's when one ran; a session that owed the report and got no report session (the user's
    // cancel, the run's own time) is delivered with today's sentence, and one for another cause (an image that cannot make one, a bundle that did
    // not match) with that cause. `turn` is the engine
    // session's turn-complete. Review finding 5: a report session that ran and left no report of its own (it refused its head, was lost,
    // or stored none) is delivered with a reason that names its end, never as a skip for time.
    // A report session the user's recorded cancel ended keeps today's sentence (it stays for the time and the cancel).
    let owed_skip = match &report_session_turn {
        Some(rt) if cancel_at.is_none() => {
            crate::report_session::not_made_report(run_id, &head_sha, turn.as_ref(), rt.as_ref())
        }
        _ => {
            // A report session that was planned and whose start was refused has its own cause.
            let refused = if report_session_turn.is_none() && report_slice != slice {
                crate::report_session::cause_of(&deps.blobs, run_id, report_slice).await?
            } else {
                None
            };
            let cause = match refused {
                Some(cause) => Some(cause),
                None => crate::report_session::cause_of(&deps.blobs, run_id, slice).await?,
            };
            crate::report_session::skipped_report(run_id, &head_sha, turn.as_ref(), cause)
        }
    };
    // Only a report whose engine session owed it can have gone on; every other delivery reads the one object below, as before.
    let one = if request.report_tests == Some(false) || !crate::report_session::owed(turn.as_ref())
    {
        Ok(None)
    } else {
        let chain = crate::report_session::Chain {
            run_id,
            head_sha: &head_sha,
            engine: (slice, turn.as_ref()),
            last: (report_slice, last_turn.as_ref()),
            invoked: report_session_turn.is_some(),
            cancelled: cancel_at.is_some(),
        };
        crate::report_session::one_report(&deps.store, &deps.blobs, &chain).await
    };
    let (test_report, report_note) = test_report_summary(
        &deps.blobs,
        run_id,
        report_slice,
        &head_sha,
        &request,
        &report_trust,
        owed_skip,
        one,
        summary.as_ref().map(|s| s.versions.protocol.as_str()),
    )
    .await;
    ev.test_report = test_report;
    let report_sentence = ev
        .test_report
        .as_ref()
        .filter(|s| s.status != TestReportStatus::Off)
        .map(TestReportSummary::sentence);
    // Issue 1373: whether the report was made, not made, or is not named, for the description and the comments alike.
    let report_case = text::ReportCase::of(ev.test_report.as_ref());
    let mut package = json!({
        "runId": run_id, "repo": repo_name(&run.target), "headSha": head_sha,
        "objective": head_chars(&request.prompt, OBJECTIVE_MAX_CHARS),
        "direct": ev,
    });
    if let Some(b) = &base_sha {
        package["baseSha"] = json!(b);
    }
    // A run that delivers a zip alone says so to the packager as it does to the validator. The packager then names in EVIDENCE.md
    // a workflow file or a root build specification the zip holds, in the words the run card shows. It reads the changes from the commit
    // the validator judges from, so both name
    // the same files; without one both read every file of the head. A repository run sends neither member.
    if matches!(run.target, RunTarget::S3Only) {
        package["target"] = json!("zip");
        if let Some(b) = &judged.base {
            package["judgedBaseSha"] = json!(b);
        }
    }
    // Issue 1319: the packager names each workflow file such a pull request holds, read from the commit the validator judges from (as
    // push-pr reads it from `workflowBase`), which can be further back than the staged base.
    if workflow_files {
        package["workflowFiles"] = json!(true);
        if let Some(b) = &judged.base {
            package["judgedBaseSha"] = json!(b);
        }
    }

    // Agentd measures a run from the DOX starter commit it made on the head the repository had, and records that commit as `summary.git.baseSha`.
    // A run that ended on it changed nothing of its own, so it opens no pull request, as a run that ended on the original head never did. The record of
    // the delivery (`validate.baseSha`, `package.baseSha`) keeps naming the original head: the zip and a pull request hold the starter files against it.
    let measured_from = summary
        .as_ref()
        .and_then(|s| s.git.base_sha.as_deref())
        .filter(|b| sha_ok(b));
    let (push_pr, no_pr_reason) = match &run.target {
        RunTarget::S3Only => (None, None),
        RunTarget::Repo { repo } | RunTarget::NewRepo { repo } => {
            if base_sha.as_deref() == Some(head_sha.as_str())
                || measured_from == Some(head_sha.as_str())
            {
                (
                    None,
                    Some(format!(
                        "{} left the repository unchanged",
                        engine.display_name()
                    )),
                )
            } else {
                let message = ev.cline_message.as_deref();
                let snapshot_words = snapshot_at.as_deref().and_then(utc_words);
                // A follow-up run hands the gateway the run it continues, the commit that run delivered and the link of
                // its pull request, read from its `delivery.pr` event. A store that cannot answer fails the op, which the machine retries:
                // a missing link is never guessed.
                let follow_up = match &request.continue_from {
                    Some(c) if c.head_sha.is_some() => {
                        let old_url = deps.store.delivery_pr_url(&c.run_id).await?;
                        Some((c, old_url))
                    }
                    _ => None,
                };
                // Issue 1114: the branch the run started from, when it is not the branch every pull request that is no follow-up targets.
                let started_branch = staged
                    .get("baseRef")
                    .and_then(Value::as_str)
                    .map(|r| r.strip_prefix("refs/heads/").unwrap_or(r))
                    .filter(|b| !b.is_empty() && *b != text::PR_DESTINATION_BRANCH);
                // Issue 1114: the pull request targets that branch unless the request keeps it on main (`run.pr_into_base = false`).
                let aimed = request.pr_into_base != Some(false);
                // Issue 1161: a branch `harness/<runId>` is an earlier run's. The link of that run's pull request, from its `delivery.pr`
                // event, lets the gateway see a merge that left the branch in place (a squash). Only a run of the same principal on the
                // same repository: the gateway refuses the link of any other pull request, and the run would then open none, where without
                // the link it opens one into the branch. A store that cannot answer fails the op, which the machine retries.
                let earlier_pr_url = match (&follow_up, started_branch, aimed) {
                    (None, Some(branch), true) => match branch
                        .strip_prefix("harness/")
                        .filter(|id| harness_protocol::common::is_ulid(id))
                    {
                        Some(earlier) => match deps.store.get_run(earlier).await? {
                            Some(e)
                                if e.owner_principal_arn == run.owner_principal_arn
                                    && repo_name(&e.target) == repo_name(&run.target) =>
                            {
                                deps.store.delivery_pr_url(earlier).await?
                            }
                            _ => None,
                        },
                        None => None,
                    },
                    _ => None,
                };
                let facts = PrFacts {
                    run_id,
                    engine,
                    outcome,
                    model_id: &request.model,
                    wall_s: ev.wall_s,
                    sessions: whole_s.map(|_| sessions),
                    last_session_s: whole_s.and(last_session_s),
                    message,
                    message_before_review: ev.message_before_review.as_deref(),
                    detail: detail.as_deref(),
                    from_snapshot: head_source == HeadSource::Snapshot,
                    read_back: read_back && head_source == HeadSource::Snapshot,
                    snapshot_at: snapshot_words.as_deref(),
                    continues: follow_up.as_ref().map(|(c, url)| Continues {
                        run_id: &c.run_id,
                        pull_request_url: url.as_deref(),
                    }),
                    // Issue 1095: a first request that agentd measured from another commit than the staged base was measured from the DOX
                    // starter commit; the other commit of a follow-up is the one that took the earlier records out: `records_commit`.
                    starter: match (&request.continue_from, measured_from, base_sha.as_deref()) {
                        (None, Some(commit), Some(base)) if commit != base => {
                            Some(StarterCommit { commit, base })
                        }
                        _ => None,
                    },
                    // Issue 1114: a pull request that is no follow-up targets the branch the run started from, or `main` with the switch off.
                    started_from: match (&follow_up, started_branch, base_sha.as_deref()) {
                        (None, Some(branch), Some(commit)) => Some(StartedFrom {
                            branch,
                            commit,
                            aimed,
                            earlier_pr: earlier_pr_url.is_some(),
                        }),
                        _ => None,
                    },
                    // Issue 1111: a follow-up that agentd measured from another commit than the staged base was measured from the commit that
                    // took the earlier request's records out of the work tree.
                    records_commit: match (
                        &request.continue_from,
                        measured_from,
                        base_sha.as_deref(),
                    ) {
                        (Some(_), Some(commit), Some(base)) if commit != base => {
                            Some(StarterCommit { commit, base })
                        }
                        _ => None,
                    },
                    review: ev.review.as_ref(),
                    // Issue 1131: the switches the summary records name the model the run ended on in the run line.
                    switched: summary.as_ref().and_then(text::switched),
                    committed_by_harness: summary
                        .as_ref()
                        .is_some_and(|s| s.git.committed_by_harness),
                };
                let target = serde_json::to_value(repo)
                    .map_err(|e| RunSessionError::Invalid(e.to_string()))?;
                let mut comments = text::comments_for_case(
                    engine,
                    ev.message_before_review.as_deref(),
                    message,
                    report_sentence.as_deref(),
                    report_case,
                );
                // Issue 1196: a description cut for length keeps the whole failure of the last switch in a comment of its own.
                comments.extend(text::switch_comment_for(&facts, report_case));
                let mut push = json!({
                    "operation": "push-pr", "runId": run_id, "target": target, "headSha": head_sha,
                    "title": text::title_for(&request.prompt, outcome),
                    "description": text::description_for(&facts, report_case),
                    "comments": comments,
                });
                if let Some((c, old_url)) = &follow_up {
                    let mut member = json!({"runId": c.run_id, "headSha": c.head_sha});
                    if let Some(u) = old_url {
                        member["pullRequestUrl"] = json!(u);
                    }
                    push["followUp"] = member;
                }
                // Issue 1319: the description names each workflow file the pull request holds, the changes from the base the validator
                // judged the run from.
                if workflow_files {
                    push["workflowFiles"] = json!(true);
                    if let Some(b) = &judged.base {
                        push["workflowBase"] = json!(b);
                    }
                }
                // Issue 1114: the gateway aims the pull request at the branch the run started from while that branch holds the commit it had.
                if let (None, Some(branch), Some(commit), true) =
                    (&follow_up, started_branch, base_sha.as_deref(), aimed)
                {
                    push["aimBase"] = json!({"ref": format!("refs/heads/{branch}"), "sha": commit});
                    if let Some(u) = &earlier_pr_url {
                        push["aimBase"]["pullRequestUrl"] = json!(u);
                    }
                }
                (Some(push), None)
            }
        }
    };

    // Issue 1174: read before the head moves into the plan.
    let goal_stop = goal_stop_of(
        summary.as_ref(),
        Some((head_sha.as_str(), head_source)),
        turn.as_ref(),
    );
    // Issue 1390: the rounds and the last line, for the reason of a stop for no progress that the plan keeps.
    let rounds_clause = goal_stop
        .as_ref()
        .filter(|g| GOAL_NO_PROGRESS_RULES.contains(&g.rule.as_str()))
        .and(summary.as_ref())
        .and_then(|s| goal_rounds_clause(s, engine.display_name()));
    Ok(PlannedDelivery {
        sessions: Some(sessions),
        deliver: true,
        reason: None,
        outcome,
        label: outcome.label_for_engine(engine, detail.as_deref()),
        detail,
        observations,
        head_sha: Some(head_sha),
        head_source: Some(head_source),
        validate: Some(validate),
        push_pr,
        package: Some(package),
        no_pr_reason,
        report_note,
        planned_at_ms,
        slice: last_slice,
        end_reason,
        goal_stop,
        rounds_clause,
        no_end_record,
        ended_on: ended_on_of(summary.as_ref()),
    })
}

/// The most runs [`judged_base`] follows back from a follow-up run. A chain that is longer is judged from the empty tree. It is also the
/// most run ids the validator takes as `sourceRunIds` (`delivery::validator::MAX_SOURCE_RUNS`; `tests/b821_zip_delivery.rs` holds the two
/// equal).
pub const MAX_SOURCE_RUNS: usize = 32;

/// What the bundle validator judges for this run.
struct Judged {
    /// The commit the validator judges from; `None` for the empty tree (every file of the head).
    base: Option<String>,
    /// The runs this run continues whose commits are judged with its own, the nearest first. The validator reads the items they stored
    /// for the copy rule (`sourceRunIds`): a follow-up inherits no stored item, so without them a copy that an earlier run committed
    /// would pass unseen.
    sources: Vec<String>,
}

/// The commit the bundle validator judges this run's delivery from, and the runs whose commits that range holds.
///
/// The validator judges `base..head`. A run that continues nothing is judged from its staged base. A follow-up run was staged on the head
/// of the run it continues, and that head is only a safe place to start judging from when a delivery check passed it under the rules this
/// run is held to:
///
/// - the source run was delivered (`GoalStatus::is_delivered`: `complete`, `paused` or `stalled`, which only `finalize` sets, after the
///   validation passed), and
/// - for a repository run, the source was a repository run too (what a zip run was allowed as a zip was never judged as a repository
///   delivery; control-api refuses such a follow-up today, and this does not rely on it).
///
/// Otherwise the source's commits are judged with this run's: the base moves to the commit the source itself started from (the `baseSha`
/// of its `evidence/direct.json`), the source is named in [`Judged::sources`], and the same is asked of the run the source continued. A
/// run that ended blocked keeps the bundle the validator wrote before it refused the head, and a follow-up starts from it; judged from
/// that head, the follow-up would deliver what the blocked run was refused for. A source whose records cannot be read, or a chain longer
/// than [`MAX_SOURCE_RUNS`], is judged from the empty tree; such a source is still named, because items may be stored under its id. A
/// store that cannot answer fails the op, which the machine retries: a base is never guessed.
async fn judged_base<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    target: &RunTarget,
    request: &StartDirectRunRequest,
    staged_base: Option<&str>,
) -> Res<Judged>
where
    S: Store,
    B: Blobs,
{
    let repository_run = !matches!(target, RunTarget::S3Only);
    let mut base = staged_base.map(str::to_string);
    let mut sources: Vec<String> = Vec::new();
    let mut next = request.continue_from.as_ref().map(|c| c.run_id.clone());
    let empty_tree = |sources: Vec<String>| Judged {
        base: None,
        sources,
    };
    for _ in 0..MAX_SOURCE_RUNS {
        let Some(source) = next.take() else {
            return Ok(Judged { base, sources });
        };
        let Some(run) = deps.store.get_run(&source).await? else {
            sources.push(source);
            return Ok(empty_tree(sources));
        };
        let delivered = run.status.is_delivered();
        let same_rules = !repository_run || !matches!(run.target, RunTarget::S3Only);
        if delivered && same_rules {
            return Ok(Judged { base, sources });
        }
        sources.push(source.clone());
        let Some(source_base) = source_base(&deps.blobs, &source).await? else {
            return Ok(empty_tree(sources));
        };
        base = Some(source_base);
        next = match read_request(&deps.store, &deps.blobs, &source).await {
            Ok((r, _)) => r.continue_from.map(|c| c.run_id),
            // The stored request is gone or is not the one the run was created with: whether the source continued a run is not known.
            Err(RunSessionError::Invalid(_)) => return Ok(empty_tree(sources)),
            Err(e) => return Err(e),
        };
    }
    Ok(if next.is_none() {
        Judged { base, sources }
    } else {
        empty_tree(sources)
    })
}

/// The commit run `source` started from, as its `plan-delivery` recorded it in `evidence/direct.json`; `None` when the file is absent,
/// is not that run's or names no commit.
async fn source_base<B: Blobs>(blobs: &B, source: &str) -> Res<Option<String>> {
    let Some(bytes) = blobs.get(&s3::evidence_key(source)).await? else {
        return Ok(None);
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if v.get("runId").and_then(Value::as_str) != Some(source) {
        return Ok(None);
    }
    Ok(v.get("baseSha")
        .and_then(Value::as_str)
        .filter(|s| sha_ok(s))
        .map(str::to_string))
}

/// Issue 864: what is at the key of a read-back copy now, measured against the S3 version the read checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AtKey {
    /// The copy the read checked: the current version is the one named, or no version is named and an object is there ([`copy_at_key`]);
    /// [`copy_intact`] also needs, with no version named, an object whose header still names the copy's commit.
    Checked,
    /// Another object is current at the key: a version is named and the current object is not that version, or ([`copy_intact`]) no
    /// version is named and the object's header names another commit or none.
    WrittenOver,
    /// No object at the key.
    Gone,
}

/// Issue 864: [`AtKey`] for `key`. With a `version_id` the current object is read by HEAD (`head_version(key, None)`) and must be
/// that version; with none, an object at the key is the copy (the rule before versions were stored).
pub(crate) async fn copy_at_key<B: Blobs>(
    blobs: &B,
    key: &str,
    version_id: Option<&str>,
) -> Res<AtKey> {
    Ok(match version_id {
        Some(version) => match blobs.head_version(key, None).await? {
            None => AtKey::Gone,
            Some(facts) if facts.version_id.as_deref() == Some(version) => AtKey::Checked,
            Some(_) => AtKey::WrittenOver,
        },
        None if blobs.exists(key).await? => AtKey::Checked,
        None => AtKey::Gone,
    })
}

/// Issue 864: the one integrity rule for the read-back copy the service chose, which the delivery
/// ([`restored_or_went_on_from`]) and the blocked reason (`finalize::read_back_intact`) both apply. [`copy_at_key`]; with no
/// `version_id`, the object's header must also name `head`: an object whose header names another commit or none is not that copy
/// ([`AtKey::WrittenOver`]), and one that is gone by the time its header is read is [`AtKey::Gone`].
pub(crate) async fn copy_intact<B: Blobs>(
    blobs: &B,
    key: &str,
    version_id: Option<&str>,
    head: &str,
) -> Res<AtKey> {
    let at = copy_at_key(blobs, key, version_id).await?;
    if at != AtKey::Checked || version_id.is_some() {
        return Ok(at);
    }
    let header = blobs
        .get_prefix(key, ham_core::snapshot::HEADER_BYTES)
        .await?;
    Ok(
        header.map_or(AtKey::Gone, |h| match ham_core::snapshot::bundle_head(&h) {
            Ok(named) if named == head => AtKey::Checked,
            _ => AtKey::WrittenOver,
        }),
    )
}

/// Issue 864: what a delivery finds of a read-back copy it would take: the copy, a copy whose object was written over after the read
/// checked it (with the session whose storage was read), or nothing to take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReadBackPick {
    Use(slices::PlanRecovery),
    WrittenOver(u32),
    Absent,
}

impl ReadBackPick {
    fn from_at_key(at: AtKey, copy: slices::PlanRecovery, session: Option<u32>) -> Self {
        match (at, session) {
            (AtKey::Checked, _) => Self::Use(copy),
            (AtKey::WrittenOver, Some(n)) => Self::WrittenOver(n),
            (AtKey::WrittenOver, None) | (AtKey::Gone, _) => Self::Absent,
        }
    }

    fn used(self) -> Option<slices::PlanRecovery> {
        match self {
            Self::Use(copy) => Some(copy),
            Self::WrittenOver(_) | Self::Absent => None,
        }
    }
}

/// [`ReadBackPick::used`], noting in `skipped` the first session whose copy was skipped because its object was written over.
fn noted(pick: ReadBackPick, skipped: &mut Option<u32>) -> Option<slices::PlanRecovery> {
    if let ReadBackPick::WrittenOver(n) = pick {
        skipped.get_or_insert(n);
    }
    pick.used()
}

/// Issue 864: the sentence of a delivery detail when the read-back copy of session `n` was skipped because its object was written over.
pub(crate) fn written_over_sentence(n: u32) -> String {
    format!(
        "The read-back copy of session {n} was written over after its check, so the run's saved copy was delivered."
    )
}

/// Issue 864: [`written_over_sentence`] when the work delivered in its place is the files read back from the storage of session `m`.
pub(crate) fn written_over_read_back_sentence(n: u32, m: u32) -> String {
    format!(
        "The read-back copy of session {n} was written over after its check, so the files read back from session {m} were delivered."
    )
}

/// Issue 864: [`written_over_sentence`] when no other copy is there to deliver. The object at the key is not removed:
/// `ham pull --read-back <n>` downloads it as it is now.
pub(crate) fn written_over_nothing_sentence(run_id: &str, n: u32) -> String {
    format!(
        "The read-back copy of session {n} was written over after its check, and no other copy is there to deliver, so nothing was delivered; \
         `ham pull {run_id} --read-back {n}` downloads the object that is there now."
    )
}

/// The copy the service read back from the storage of slice `slice`, when `next-slice` chose to go on from it (the end record
/// says `used`) and the object is still in the bucket. A copy that is missing at delivery is no refusal: the delivery takes what it
/// would have taken without it. Issue 864: the copy also takes the S3 version the read checked (`CopyFacts.version_id` of the result
/// record) and is used only while that version is current at the key, or, with none, while the object's header names its commit
/// ([`copy_intact`]).
pub(crate) async fn read_back_head<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
) -> Res<Option<slices::PlanRecovery>> {
    Ok(read_back_pick(blobs, run_id, slice).await?.used())
}

/// [`read_back_head`], saying whether a copy was skipped because its object was written over.
pub(crate) async fn read_back_pick<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
) -> Res<ReadBackPick> {
    let Some(decision) = slices::read_end(blobs, run_id, slice)
        .await?
        .and_then(|end| end.recovery)
        .filter(|d| d.used)
    else {
        return Ok(ReadBackPick::Absent);
    };
    let (Some(key), Some(head)) = (decision.key, decision.head) else {
        return Ok(ReadBackPick::Absent);
    };
    if !sha_ok(&head) {
        return Ok(ReadBackPick::Absent);
    }
    let version_id = crate::recover::read_result(blobs, run_id, slice)
        .await?
        .and_then(|r| r.copy)
        .filter(|c| c.key == key)
        .and_then(|c| c.version_id);
    // Review of the sixth follow-up: the rule of the chosen copy ([`copy_intact`]): with no version, the header must name the commit
    // the read checked, so an object written over with another commit is not delivered as this copy.
    let at = copy_intact(blobs, &key, version_id.as_deref(), &head).await?;
    let copy = slices::PlanRecovery {
        key,
        head,
        version_id,
    };
    Ok(ReadBackPick::from_at_key(at, copy, Some(slice)))
}

/// The read-back copy slice `slice` restored, when that is all there is to deliver: its plan names one, the slice worked on it
/// (it did not end as a start that failed on that copy) and the object is still there, or the reason it is not taken (written over, or
/// absent). Otherwise the delivery takes the saved copy the plan names ([`restored_head`]).
pub(crate) async fn restored_read_back_pick<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
) -> Res<ReadBackPick> {
    let Some(named) = slices::read_plan(blobs, run_id, slice)
        .await?
        .and_then(|plan| plan.recovery)
    else {
        return Ok(ReadBackPick::Absent);
    };
    let never_worked = slices::read_end(blobs, run_id, slice)
        .await?
        .is_some_and(|end| {
            end.lost_cause.as_deref() == Some(ham_core::lost_session::CAUSE_RESTORE_FAILED)
        });
    if never_worked || !sha_ok(&named.head) {
        return Ok(ReadBackPick::Absent);
    }
    // Issue 864: a plan that names the version the read checked delivers the copy only while the object at the key is still that
    // version (a start refused for a replaced object and then cancelled ends without the cause that says so). Without a version, as before.
    let at = copy_at_key(blobs, &named.key, named.version_id.as_deref()).await?;
    let session = (1..=slice)
        .rev()
        .find(|k| s3::recovery_bundle_key(run_id, *k) == named.key);
    Ok(ReadBackPick::from_at_key(at, named, session))
}

/// Issue 864: the read-back copy the run went on from when the copy the service chose (the Run item's `recoveredCopy`,
/// of session `chosen`) was written over or is gone: the copy the chosen session's own plan names, by [`restored_read_back_pick`] (with
/// a version named, it must still be current), with the session `m` whose storage it was read from, while no session after `m` up to
/// `newest` saved a copy of its own. The blocked reason (`finalize::newest_copy_read_back`) and the delivery both take it, so the
/// reason names what the delivery delivers.
pub(crate) async fn went_on_from<B: Blobs>(
    blobs: &B,
    run_id: &str,
    chosen: u32,
    newest: u32,
) -> Res<Option<(u32, slices::PlanRecovery)>> {
    let ReadBackPick::Use(named) = restored_read_back_pick(blobs, run_id, chosen).await? else {
        return Ok(None);
    };
    let Some(m) = (1..chosen)
        .rev()
        .find(|k| s3::recovery_bundle_key(run_id, *k) == named.key)
    else {
        return Ok(None);
    };
    for later in m.saturating_add(1)..=newest {
        if blobs
            .exists(&s3::snapshot_bundle_key_t(run_id, later))
            .await?
        {
            return Ok(None);
        }
    }
    Ok(Some((m, named)))
}

/// [`restored_read_back_pick`] for the ending slice `slice`; when the copy its plan names is the one the service chose (the Run item's
/// `recoveredCopy`, of session `chosen`) and that copy was written over or is gone, the copy the run went on from ([`went_on_from`]),
/// so the delivery takes what the blocked reason names. A plan that names an earlier session's copy keeps its rule.
///
/// Issue 864: the chosen copy is judged by [`copy_intact`], the rule of the blocked reason: with no version stored, its
/// header must still name the plan's commit before it is used. A chosen copy that fails it is not used, and the delivery takes
/// [`went_on_from`]. So does a slice whose start failed on the chosen copy (`restore-failed`, which [`restored_read_back_pick`] never
/// takes); a copy written over is noted in `skipped` on that path too, so the detail says so as on every other path.
async fn restored_or_went_on_from<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
    chosen: Option<u32>,
    skipped: &mut Option<u32>,
) -> Res<Option<slices::PlanRecovery>> {
    let chosen_key = chosen.map(|c| s3::recovery_bundle_key(run_id, c));
    let pick = match restored_read_back_pick(blobs, run_id, slice).await? {
        ReadBackPick::Use(copy)
            if copy.version_id.is_none() && chosen_key.as_deref() == Some(copy.key.as_str()) =>
        {
            let at = copy_intact(blobs, &copy.key, None, &copy.head).await?;
            ReadBackPick::from_at_key(at, copy, chosen)
        }
        pick => pick,
    };
    if let Some(copy) = noted(pick, skipped) {
        return Ok(Some(copy));
    }
    let (Some(chosen), Some(chosen_key)) = (chosen, chosen_key) else {
        return Ok(None);
    };
    let Some(named) = slices::read_plan(blobs, run_id, slice)
        .await?
        .and_then(|plan| plan.recovery)
        .filter(|r| r.key == chosen_key)
    else {
        return Ok(None);
    };
    match copy_intact(blobs, &named.key, named.version_id.as_deref(), &named.head).await? {
        AtKey::Checked => return Ok(None),
        AtKey::WrittenOver => {
            skipped.get_or_insert(chosen);
        }
        AtKey::Gone => {}
    }
    Ok(went_on_from(blobs, run_id, chosen, slice)
        .await?
        .map(|(_, copy)| copy))
}

/// Issue 864 (R1): the read-back copy the delivery takes for the ending slice `slice` when no copy of its own storage and no snapshot of
/// its own are there: [`restored_or_went_on_from`] with the session of the Run item's `recoveredCopy`, the delivery's own chooser.
/// `slices::announce_lost` calls it, so the event's `readBackSession` names what the delivery delivers.
pub(crate) async fn delivered_read_back<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
    recovered_copy: Option<u32>,
) -> Res<Option<slices::PlanRecovery>> {
    let mut skipped = None;
    restored_or_went_on_from(blobs, run_id, slice, recovered_copy, &mut skipped).await
}

/// The work slice `slice` restored, when that is all there is to deliver: the bundle or snapshot of an earlier slice that its plan names, if it
/// still exists. The staged base is no work.
pub(crate) async fn restored_head<B: Blobs>(
    blobs: &B,
    run_id: &str,
    slice: u32,
) -> Res<Option<slices::Restore>> {
    let Some(plan) = slices::read_plan(blobs, run_id, slice).await? else {
        return Ok(None);
    };
    if plan.restore.kind == slices::RestoreKind::Base
        || !plan.restore.head.as_deref().is_some_and(sha_ok)
        || !blobs.exists(&plan.restore.key).await?
    {
        return Ok(None);
    }
    Ok(Some(plan.restore))
}
