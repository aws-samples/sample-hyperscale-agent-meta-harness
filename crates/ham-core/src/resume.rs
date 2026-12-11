//! The resume of paused and stalled runs as the client words it.
//!
//! A run that stopped delivered, `paused` at the total time it was given or `stalled` after it lost its progress, keeps its status and its
//! delivered code. What continues is a new run (`POST /v1/runs/{runId}/resume`, the follow-up path). This module holds what the key `R` and
//! `ham resume` share: which runs of a list they take ([`plan`]), the one confirmation line ([`confirm_line`]), the Idempotency-Key, the words for
//! a refusal, and the report of what each run did. The client keeps no state: the plan is read from the list it was given, and the service
//! decides every run again when the call arrives (a run that ended `active` since, or was resumed since, is refused with its own words).

use crate::sanitize::sanitize_line;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::goal::{GoalStatus, ResumeMode};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The start of the Idempotency-Key of a resume.
pub const KEY_PREFIX: &str = "resume-";

/// The most resumes in flight at once: each starts a billable run.
pub const MAX_AT_ONCE: usize = 4;

/// The Idempotency-Key of the resume of `stopped_run`: the same for every press, so the service returns the run the first one started.
pub fn start_key(stopped_run: &str) -> String {
    format!("{KEY_PREFIX}{stopped_run}")
}

/// A paused or stalled run the plan leaves, and the plain reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub run_id: String,
    pub why: String,
}

/// What a resume of a list of runs would do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResumePlan {
    /// The runs that start a follow-up, in the order of the list.
    pub resume: Vec<String>,
    /// The paused and stalled runs the plan leaves, in the order of the list.
    pub skipped: Vec<Skipped>,
}

/// The plan for `runs`. Only paused and stalled runs take part (a running, complete, blocked or cleared run is nothing to resume and is not
/// listed). A run with no code to continue from is skipped, and so is a run that a run of the list already continues: the newest run of a line
/// is the one that goes on, so a second press never starts a second continuation of the same run.
pub fn plan(runs: &[RunSummary]) -> ResumePlan {
    let continued: BTreeMap<&str, &str> = runs
        .iter()
        .filter_map(|r| Some((r.continue_from.as_deref()?, r.run_id.as_str())))
        .collect();
    let mut plan = ResumePlan::default();
    for r in runs
        .iter()
        .filter(|r| matches!(r.status, GoalStatus::Paused | GoalStatus::Stalled))
    {
        let id = sanitize_line(&r.run_id);
        if r.resume_mode == Some(ResumeMode::None) {
            plan.skipped.push(Skipped {
                run_id: id,
                why: "nothing was delivered to continue from".to_string(),
            });
        } else if let Some(child) = continued.get(r.run_id.as_str()) {
            plan.skipped.push(Skipped {
                run_id: id,
                why: format!("already continued by run {}", sanitize_line(child)),
            });
        } else if r.uploads.is_some_and(|n| n > 0) {
            // Issue 1157: the service refuses the resume of a run started with files ham uploaded (`uploads-not-carried`).
            let why = crate::attachments::uploads_skip_reason(&id);
            plan.skipped.push(Skipped { run_id: id, why });
        } else {
            plan.resume.push(id);
        }
    }
    plan
}

/// The code and the sentence of the service's refusal of the resume of a run in `status` (`POST /v1/runs/{runId}/resume`), or `None` for
/// `paused` and `stalled`, the stops a resume continues. The service answers with these words (HTTP 409), and the dry run of a named run
/// leaves such a run with the same sentence, so the plan says what the real call would.
pub fn status_refusal(run_id: &str, status: GoalStatus) -> Option<(&'static str, String)> {
    Some(match status {
        GoalStatus::Paused | GoalStatus::Stalled => return None,
        GoalStatus::Active => (
            "run-active",
            format!("run {run_id} has not ended; there is nothing to resume yet"),
        ),
        // A blocked run delivered no zip and its work is kept; the refusal says where.
        GoalStatus::Blocked => (
            "run-not-resumable",
            format!(
                "run {run_id} is blocked and delivered no zip; a retry starts it again, and `ham pull {run_id} --snapshot` downloads the latest saved copy of its work"
            ),
        ),
        GoalStatus::Complete => (
            "run-not-resumable",
            format!(
                "run {run_id} is complete: the engine stopped it, and its label says how; a follow-up with a prompt of your own continues from the code it delivered"
            ),
        ),
        GoalStatus::Cleared => (
            "run-not-resumable",
            format!(
                "run {run_id} was cleared; it cannot be resumed. `ham pull {run_id} --snapshot` downloads the latest saved copy of its work"
            ),
        ),
        other @ (GoalStatus::UsageLimited | GoalStatus::BudgetLimited) => (
            "run-not-resumable",
            format!(
                "run {run_id} is {}; the limit that stopped it still holds, and a new run would meet it again",
                serde_json::to_value(other)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default()
            ),
        ),
    })
}

/// The plan of `ham resume <run_id>`: the named run is sent as it stands when its row could not be read, because the service decides. A
/// row that was read leaves the run, with the service's own sentence, when its status is one the service refuses
/// or when it says the run was started with files `ham` uploaded (issue 1157), with the same words as [`plan`].
pub fn named(run_id: &str, row: Option<&RunSummary>) -> ResumePlan {
    let id = sanitize_line(run_id);
    let why = row.filter(|r| r.run_id == run_id).and_then(|r| {
        status_refusal(&id, r.status)
            .map(|(_, text)| text)
            .or_else(|| {
                r.uploads
                    .is_some_and(|n| n > 0)
                    .then(|| crate::attachments::uploads_skip_reason(&id))
            })
    });
    match why {
        Some(why) => ResumePlan {
            resume: Vec::new(),
            skipped: vec![Skipped { why, run_id: id }],
        },
        None => ResumePlan {
            resume: vec![run_id.to_string()],
            skipped: Vec::new(),
        },
    }
}

/// The one line that asks before anything starts: the count, what each does and what is left out. `None` when the plan holds nothing at all.
pub fn confirm_line(plan: &ResumePlan) -> Option<String> {
    if plan.resume.is_empty() && plan.skipped.is_empty() {
        return None;
    }
    let n = plan.resume.len();
    let runs = if n == 1 { "run" } else { "runs" };
    let skipped = match plan.skipped.len() {
        0 => String::new(),
        k => format!(", {k} skipped"),
    };
    if n == 0 {
        return Some(format!(
            "Resume 0 runs{skipped}: nothing here can be resumed. Esc closes"
        ));
    }
    Some(format!(
        "Resume {n} {runs}: each starts a new billable run from the code it delivered{skipped}. Enter confirms · Esc cancels"
    ))
}

/// The words for a refusal of the resume route, in one line: the service's own message made safe, with what the person can do next. `status` is 0
/// when there was no answer.
pub fn explain(status: u16, code: &str, message: &str) -> String {
    let m = sanitize_line(message);
    let code_word = sanitize_line(code);
    match (status, code) {
        (404, "not-found") if m.contains("no such route") => {
            "this stage does not offer resume yet: it needs a newer backend (run ham update; ask the person who runs the stage if that is not you). Use ham continue instead".to_string()
        }
        (404, _)
        | (409, "run-active" | "run-not-resumable")
        | (422, "stored-request-unreadable")
        | (409 | 202, crate::attachments::UPLOADS_NOT_CARRIED) => m,
        (409, "no-delivered-head" | "head-mismatch") => {
            format!("{m}; start a new run instead")
        }
        // A stage that is being updated starts no new runs and says so in one sentence, which needs no word of ours.
        (409, crate::update::STAGE_UPDATING) => m,
        (422, "unknown-model") => format!("{m}; start a new run and pick another model"),
        (422, "idempotency-key-reused") => {
            "the key of this resume was already used for another request; start a new run instead".to_string()
        }
        (500..=599, _) => "the service did not answer: press the key again in a moment (a resume never starts a second run for the same run); if it keeps failing, use ham continue".to_string(),
        (0, _) => format!(
            "{m}; the resume may not have reached the service: press the key again (a resume never starts a second run for the same run)"
        ),
        _ => format!("{status} {code_word}: {m}"),
    }
}

/// What one resume call did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub run_id: String,
    /// The id of the run that started, or the plain words for why none did.
    pub result: Result<String, String>,
}

/// One line per run: what it did, in the order the plan lists them (the runs that started or failed first, then the skipped).
pub fn report_lines(plan: &ResumePlan, outcomes: &[Outcome]) -> Vec<String> {
    let mut lines: Vec<String> = outcomes
        .iter()
        .map(|o| match &o.result {
            Ok(new) => format!(
                "run {}: follow-up run {} started from the code it delivered",
                sanitize_line(&o.run_id),
                sanitize_line(new)
            ),
            Err(why) => format!(
                "run {}: not started: {}",
                sanitize_line(&o.run_id),
                sanitize_line(why)
            ),
        })
        .collect();
    lines.extend(plan.skipped.iter().map(|s| {
        format!(
            "run {}: skipped: {}",
            sanitize_line(&s.run_id),
            sanitize_line(&s.why)
        )
    }));
    lines
}

/// The ids of the runs whose resume started, read back from what `ham resume` wrote: the "started" lines of [`report_lines`], or the
/// `resumed` objects of [`report_json`], one to a line. Every other line is ignored: a run that did not start or was skipped, a dry run, and a
/// line that only holds the words of a start inside a reason. The terminal app uses it to take the card of a resume that did not start away
/// from a run whose later resume started by the command.
pub fn started_run_ids(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter_map(|l| started_run_id(l.trim()))
        .collect()
}

fn started_run_id(line: &str) -> Option<String> {
    if line.starts_with('{') {
        let v: Value = serde_json::from_str(line).ok()?;
        if v.get("result")?.as_str()? != "resumed" {
            return None;
        }
        return Some(sanitize_line(v.get("runId")?.as_str()?));
    }
    let (id, tail) = line.strip_prefix("run ")?.split_once(": ")?;
    (!id.is_empty()
        && !id.contains(' ')
        && tail.starts_with("follow-up run ")
        && tail.ends_with(" started from the code it delivered"))
    .then(|| id.to_string())
}

/// The same report as one JSON object per run (`ham resume --json`).
pub fn report_json(plan: &ResumePlan, outcomes: &[Outcome]) -> Vec<Value> {
    let mut out: Vec<Value> = outcomes
        .iter()
        .map(|o| match &o.result {
            Ok(new) => json!({
                "runId": o.run_id, "result": "resumed", "mode": "follow_up", "newRunId": new
            }),
            Err(why) => json!({"runId": o.run_id, "result": "failed", "reason": why}),
        })
        .collect();
    out.extend(
        plan.skipped
            .iter()
            .map(|s| json!({"runId": s.run_id, "result": "skipped", "reason": s.why})),
    );
    out
}

/// Issue 1115: what the delivery events of a run that a dry run would resume name, read as `ham pr` reads them (links come only from
/// those events, invariant 4), or the words of a read that failed. A failed read is not "nothing delivered", and the dry run says which.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryRead {
    /// The events were read: the pull request and the zip they name, each when it is there.
    Read {
        pr_url: Option<String>,
        zip: Option<crate::state::ZipLink>,
    },
    /// The events could not be read: the error's words.
    Unread(String),
}

/// The lines of `ham resume --dry-run` for a run it would resume: what the run delivered (the pull request, the zip, or that the read
/// failed), then that it would start a follow-up run, which is a new run billed like any run (issue 1115). The delivered work is named
/// first, so a person who reads the plan sees that the work is already in a pull request before anything billable starts.
pub fn dry_run_lines(run_id: &str, read: &DeliveryRead) -> Vec<String> {
    dry_run_lines_on(run_id, read, None)
}

/// Issue 1273: where a run of the dry run is, for a client with two backends or more. `None` in place of it is a client with one backend,
/// whose lines and objects keep the bytes of before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendOf<'a> {
    /// The alias of the backend that listed the run.
    Known(&'a str),
    /// The client cannot place the run (its id was not listed by exactly one backend).
    Unknown,
}

/// The run as the head of a dry-run line: `run <id>`, then ` on <alias>` or ` (its backend is not known)` (issue 1273).
fn run_head(id: &str, backend: Option<BackendOf<'_>>) -> String {
    match backend {
        None => format!("run {id}"),
        Some(BackendOf::Known(alias)) => format!("run {id} on {}", sanitize_line(alias)),
        Some(BackendOf::Unknown) => format!("run {id} (its backend is not known)"),
    }
}

/// Adds `backend` to a dry-run object (issue 1273): the alias, or null for a run the client cannot place; nothing for one backend.
fn with_backend(mut v: Value, backend: Option<BackendOf<'_>>) -> Value {
    if let (Some(b), Some(o)) = (backend, v.as_object_mut()) {
        let alias = match b {
            BackendOf::Known(alias) => json!(sanitize_line(alias)),
            BackendOf::Unknown => Value::Null,
        };
        o.insert("backend".into(), alias);
    }
    v
}

/// [`dry_run_lines`] with the backend of the run after its id in every line (issue 1273); `None` gives the lines of [`dry_run_lines`].
pub fn dry_run_lines_on(
    run_id: &str,
    read: &DeliveryRead,
    backend: Option<BackendOf<'_>>,
) -> Vec<String> {
    let id = sanitize_line(run_id);
    let head = run_head(&id, backend);
    let first = match read {
        DeliveryRead::Read { pr_url, zip } => {
            match (pr_url.as_deref().map(sanitize_line), zip.is_some()) {
                (Some(url), true) => Some(format!(
                    "{head}: delivered pull request {url}; `ham pull {id}` gets the zip"
                )),
                (Some(url), false) => Some(format!("{head}: delivered pull request {url}")),
                (None, true) => Some(format!("{head}: delivered a zip; `ham pull {id}` gets it")),
                (None, false) => None,
            }
        }
        DeliveryRead::Unread(why) => Some(format!(
            "{head}: what it delivered could not be read ({}); `ham pr {id}` names its pull request if it has one, `ham pull {id}` gets its zip",
            sanitize_line(why)
        )),
    };
    first
        .into_iter()
        .chain(std::iter::once(format!(
            "{head}: would start a follow-up run, a new run billed like any run"
        )))
        .collect()
}

/// The line of `ham resume --dry-run` for a run the plan leaves: `run <id>: skipped: <why>`, with the backend after the id as in
/// [`dry_run_lines_on`] (issue 1273).
pub fn skipped_line(s: &Skipped, backend: Option<BackendOf<'_>>) -> String {
    format!("{}: skipped: {}", run_head(&s.run_id, backend), s.why)
}

/// The object of `ham resume --dry-run --json` for a run the plan leaves (`runId`, `result` `skipped`, `reason`), with `backend` as in
/// [`dry_run_json_on`] (issue 1273).
pub fn skipped_json(s: &Skipped, backend: Option<BackendOf<'_>>) -> Value {
    with_backend(
        json!({"runId": s.run_id, "result": "skipped", "reason": s.why}),
        backend,
    )
}

/// [`dry_run_json`] with `backend` (issue 1273); `None` gives the object of [`dry_run_json`].
pub fn dry_run_json_on(run_id: &str, read: &DeliveryRead, backend: Option<BackendOf<'_>>) -> Value {
    with_backend(dry_run_json(run_id, read), backend)
}

/// The object of `ham resume --dry-run --json` for a run it would resume: the object (`runId`, `result` `would-resume`, `mode`),
/// with `prUrl` and `zip` when the run's events name them, or `deliveryUnread` with the error's words when they could not be read
/// (issue 1115). Events that name no delivery give the object as it was.
pub fn dry_run_json(run_id: &str, read: &DeliveryRead) -> Value {
    let mut v = json!({"runId": run_id, "result": "would-resume", "mode": "follow_up"});
    if let Some(o) = v.as_object_mut() {
        match read {
            DeliveryRead::Read { pr_url, zip } => {
                if let Some(url) = pr_url {
                    o.insert("prUrl".into(), json!(sanitize_line(url)));
                }
                if let Some(z) = zip {
                    o.insert(
                        "zip".into(),
                        json!({"artifactId": z.artifact_id, "sha256": z.sha256, "sizeBytes": z.size_bytes}),
                    );
                }
            }
            DeliveryRead::Unread(why) => {
                o.insert("deliveryUnread".into(), json!(sanitize_line(why)));
            }
        }
    }
    v
}
