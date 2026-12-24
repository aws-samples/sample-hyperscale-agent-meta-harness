//! `ham pull <runId> --artifact findings` (issue 1209): the report of a review run, and a record that binds it to the commits it reviewed.
//!
//! A review run is a follow-up that `ham continue <runId> --review` started: its stored prompt (`RunDetail.objective`) begins with the header of
//! `ham_core::review`, which names the reviewed run `R`, its base `B` and its delivered head `P`, and `RunSummary.continueFrom` is `R`. The
//! pull reads three things and writes two files into the download directory, beside the zip:
//! - the run (`GET /v1/runs/{runId}`): the header and `continueFrom`;
//! - its head route (`GET /v1/runs/{runId}/head`): the head the review run delivered and its change record, which compares from the review
//!   run's staged base `P` to the head it delivered (a start on the harness's commit shows there as `R`'s records taken out); every changed
//!   path outside `review/` and `.ham/` is named;
//! - its zip, else its partial zip: `src/review/FINDINGS.md`, `evidence/direct.json` (the engine, the model, the request's SHA-256 and the
//!   commit the review run started on, `git.baseSha`, of the summary) and the test report when there is one.
//!
//! Issue 1437: the record's `startedOnSha` is that commit: `P`, or the one commit the harness made on `P` that took `R`'s records out of
//! the work tree (agentd's `continue_from` tripwire lets a fresh review start on no other; a later slice descends from it). Without `--json` the first line names it and
//! says why, and that the review is bound to `git diff B P`; a summary that names none is a gap.
//!
//! The record (`<runId>-findings.json`, schema `ham-review-findings` version 1) and the report (`<runId>-FINDINGS.md`) carry no download link
//! and no signed query. `--json` prints the record. The record is evidence for the coordinator's own review and is no approval
//! ([`ham_core::review::NOT_APPROVAL`]); nothing here calls a change accepted.
//!
//! Exit codes: 0 when the report exists, holds the four headings and nothing outside the report and the records changed; 1 (`ERROR`) when the
//! report is missing, lacks a heading, the run changed another path, the change record or the start commit cannot be read, or a read failed;
//! 2 (`USAGE`) when the run is no review run (its prompt has no header, or names another run than the one it continues), and for a run id
//! that is not one (26 letters and digits, as `ham runs` prints it; the id names the local files). Once the header is read the record is
//! written, with a null member for what could not be read; a run that cannot be read or has no header gets no record.

use crate::api::Api;
use crate::http::ControlPlane;
use crate::output::Output;
use crate::pull::{PullError, Pulled, pull_with, sha256_file};
use ham_core::command::PullArtifact;
use ham_core::exit::{ERROR, USAGE};
use ham_core::head::Changes;
use ham_core::review::{self, ReviewHeader};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The most bytes of the report read from the zip.
pub const MAX_FINDINGS_BYTES: u64 = 4 * 1024 * 1024;

/// What the pull found that makes the record no complete report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gap {
    /// The run's prompt has no header, or the header names another run than the one the run continues.
    NotReview(String),
    /// The zip holds no `review/FINDINGS.md`.
    NoFile,
    /// The report lacks these headings.
    Headings(Vec<&'static str>),
    /// The run changed these paths outside the report and the records.
    Outside(Vec<String>),
    /// The change record of the review run cannot be read: the paths it changed are not known.
    NoChanges(String),
    /// The zip could not be read or downloaded.
    NoZip(String),
    /// Issue 1437: the summary in the zip names no commit the review run started on (`git.baseSha`).
    NoStart,
}

impl Gap {
    /// The one sentence `ham` prints for it.
    pub fn sentence(&self, run_id: &str) -> String {
        match self {
            Gap::NotReview(why) => format!(
                "run {run_id} is not a review run ({why}); start one with ham continue <runId> --review"
            ),
            Gap::NoFile => format!(
                "run {run_id} delivered no {}: there is no report to fetch; ham pull {run_id} --snapshot downloads the latest saved copy of its work",
                review::FINDINGS_PATH
            ),
            Gap::Headings(missing) => format!(
                "the report of run {run_id} lacks the heading{} {}",
                if missing.len() == 1 { "" } else { "s" },
                missing.join(", ")
            ),
            Gap::Outside(paths) => format!(
                "run {run_id} changed paths outside {} and {}: {}",
                review::FINDINGS_DIR,
                review::RECORDS_DIR,
                // The paths are a worker's text: no escape sequence reaches the terminal.
                ham_core::sanitize::sanitize_line(&paths.join(", "))
            ),
            Gap::NoChanges(why) => format!(
                "the change record of run {run_id} cannot be read ({why}), so whether it changed anything outside its report is not known"
            ),
            Gap::NoZip(why) => format!("the zip of run {run_id} cannot be read: {why}"),
            Gap::NoStart => format!(
                "the commit review run {run_id} started on is not known: its summary names no git.baseSha"
            ),
        }
    }

    fn code(&self) -> i32 {
        match self {
            Gap::NotReview(_) => USAGE,
            _ => ERROR,
        }
    }
}

/// The entry `<top>/<rel>` of the zip at `path`, at most `limit` bytes; `None` when the zip has none or it cannot be read.
fn zip_entry(path: &Path, rel: &str, limit: u64) -> Option<Vec<u8>> {
    zip_entry_or_why(path, rel, limit).ok()
}

/// [`zip_entry`] with the reason when there is no entry to give: the zip cannot be read, holds no such entry, or the entry is over `limit`.
pub(crate) fn zip_entry_or_why(path: &Path, rel: &str, limit: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("the zip cannot be opened: {e}"))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|e| format!("the zip cannot be read: {e}"))?;
    let name = (0..zip.len())
        .find_map(|i| {
            let entry = zip.by_index_raw(i).ok()?;
            let name = entry.name().ok()?;
            let (top, inner) = name.split_once('/')?;
            (!top.is_empty() && inner == rel).then(|| name.into_owned())
        })
        .ok_or_else(|| format!("the zip holds no {rel}"))?;
    let entry = zip
        .by_name(&name)
        .map_err(|e| format!("{rel} cannot be read: {e}"))?;
    let over = || format!("{rel} is over the limit of {limit} bytes");
    if entry.size() > limit {
        return Err(over());
    }
    let mut body = Vec::new();
    entry
        .take(limit + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("{rel} cannot be read: {e}"))?;
    if u64::try_from(body.len()).map_err(|_| over())? > limit {
        return Err(over());
    }
    Ok(body)
}

/// The zip of the run: the delivered zip, else the partial zip.
pub(crate) async fn pull_zip<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    dir: &Path,
    chunk: u64,
) -> Result<Pulled, PullError> {
    match pull_with(api, run_id, &PullArtifact::Zip, dir, chunk).await {
        Err(PullError::NoArtifact(_)) => {
            pull_with(api, run_id, &PullArtifact::Partial, dir, chunk).await
        }
        other => other,
    }
}

/// The header of the run, checked against the run it continues.
fn header_of(detail: &harness_protocol::api::v1::RunDetail) -> Result<ReviewHeader, Gap> {
    let header = detail
        .objective
        .as_deref()
        .and_then(review::parse_header)
        .ok_or_else(|| {
            Gap::NotReview("its prompt does not start with the header of a review run".into())
        })?;
    match detail.summary.continue_from.as_deref() {
        Some(from) if from == header.run_id => Ok(header),
        Some(from) => Err(Gap::NotReview(format!(
            "its prompt names run {} but it continues run {from}",
            header.run_id
        ))),
        None => Err(Gap::NotReview("it continues no run".into())),
    }
}

/// `ham pull <runId> --artifact findings`: see the module doc.
pub async fn pull_findings<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    json_out: bool,
    dir: &Path,
    chunk: u64,
    out: &Output,
) -> i32 {
    // The id names the two local files, so it is a run id and nothing else (no folder, no dot).
    if !harness_protocol::common::is_ulid(run_id) {
        out.err_line(format!(
            "usage: ham pull <runId> --artifact findings takes the id of a run (26 characters, as ham runs shows it), got {run_id:?}"
        ));
        return USAGE;
    }
    let detail = match api.get_run(run_id).await {
        Ok(d) => d,
        Err(e) => {
            out.err_line(format!("ham: GET /v1/runs/{run_id}: {e}"));
            return ERROR;
        }
    };
    let header = match header_of(&detail) {
        Ok(h) => h,
        Err(gap) => {
            out.err_line(format!("ham: {}", gap.sentence(run_id)));
            return gap.code();
        }
    };
    let mut gaps: Vec<Gap> = Vec::new();
    // The head the review run delivered and the paths it changed.
    let (review_head, outside) = match api.delivered_head(run_id).await {
        Ok(h) => match &h.changes {
            Changes::Recorded(list) => {
                let mut outside: Vec<String> = list
                    .files
                    .iter()
                    .map(|f| f.path.clone())
                    .filter(|p| !review::is_review_path(p))
                    .collect();
                if list.omitted > 0 {
                    gaps.push(Gap::NoChanges(format!(
                        "it leaves out {} of {} changed paths",
                        list.omitted, list.total
                    )));
                }
                outside.sort();
                (Some(h.head_sha.clone()), Some(outside))
            }
            Changes::Unavailable => {
                gaps.push(Gap::NoChanges("the delivery has none".into()));
                (Some(h.head_sha.clone()), None)
            }
        },
        Err(e) => {
            gaps.push(Gap::NoChanges(format!("GET /v1/runs/{run_id}/head: {e}")));
            (None, None)
        }
    };
    if let Some(paths) = outside.as_ref().filter(|p| !p.is_empty()) {
        gaps.push(Gap::Outside(paths.clone()));
    }
    let zip = match pull_zip(api, run_id, dir, chunk).await {
        Ok(p) => Some(p),
        Err(e) => {
            gaps.push(Gap::NoZip(e.to_string()));
            None
        }
    };
    let record = build_record(
        run_id,
        &header,
        review_head.as_deref(),
        outside.as_deref(),
        zip.as_ref(),
        dir,
        &mut gaps,
    );
    let path = dir.join(format!("{run_id}-findings.json"));
    let mut text = serde_json::to_string_pretty(&record).unwrap_or_default();
    text.push('\n');
    if let Err(e) = std::fs::write(&path, &text) {
        out.err_line(format!("ham: {}: {e}", path.display()));
        return ERROR;
    }
    if json_out {
        out.out_line(record.to_string());
    } else {
        out.out_line(started_line(
            run_id,
            &header,
            record["startedOnSha"].as_str(),
            review::later_review(&detail).is_some(),
        ));
        out.out_line(format!("findings record: {}", path.display()));
        if let Some(f) = record["findingsFile"].as_str() {
            out.out_line(format!("findings: {f}"));
        }
        out.out_line(review::NOT_APPROVAL);
    }
    match gaps.first() {
        None => 0,
        Some(first) => {
            for g in &gaps {
                out.err_line(format!("ham: {}", g.sentence(run_id)));
            }
            first.code()
        }
    }
}

/// Issue 1437: the first line of the pull without `--json`, from the record's values: the commit the review run started on and why, and
/// the diff the review is bound to. A review run starts only on the proposed head or on the one commit the harness makes on it that takes
/// the reviewed run's records out (agentd's `continue_from` tripwire refuses any other), so another commit is that one.
/// Issue 1503: `later` says that the reviewed commit is a later one than the run delivered.
fn started_line(
    run_id: &str,
    header: &ReviewHeader,
    started_on: Option<&str>,
    later: bool,
) -> String {
    let (reviewed, base, head) = (&header.run_id, &header.base, &header.head);
    let bound = format!("the review is bound to git diff {base} {head}");
    match started_on {
        Some(s) if s == head && later => {
            format!(
                "review run {run_id} started on {s}, a later commit than run {reviewed} delivered; {bound}"
            )
        }
        Some(s) if s == head => {
            format!(
                "review run {run_id} started on {s}, the proposed head of run {reviewed}; {bound}"
            )
        }
        Some(s) => format!(
            "review run {run_id} started on {s}, not on the proposed head {head}: it is the harness's commit on {head} that took run {reviewed}'s records out of the work tree; {bound}"
        ),
        None => format!("review run {run_id}: the commit it started on is not known; {bound}"),
    }
}

/// The record. It reads the report, the evidence file and the test report out of `zip` and writes the report beside the record; what cannot
/// be read is a [`Gap`] added to `gaps` and a null member of the record.
fn build_record(
    run_id: &str,
    header: &ReviewHeader,
    review_head: Option<&str>,
    outside: Option<&[String]>,
    zip: Option<&Pulled>,
    dir: &Path,
    gaps: &mut Vec<Gap>,
) -> Value {
    let evidence: Option<Value> = zip
        .and_then(|z| {
            zip_entry(
                &z.path,
                "evidence/direct.json",
                crate::flow::MAX_EVIDENCE_BYTES,
            )
        })
        .and_then(|b| serde_json::from_slice(&b).ok());
    let summary_str = |pointer: &str| {
        evidence
            .as_ref()
            .and_then(|e| e.pointer(pointer))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let report = zip.and_then(|z| {
        zip_entry(
            &z.path,
            &format!("src/{}", review::FINDINGS_PATH),
            MAX_FINDINGS_BYTES,
        )
    });
    // Issue 1437: the commit the review run started on is the summary's `git.baseSha`, the commit agentd measured the run's work from: the
    // proposed head, or the harness's commit on it that took the reviewed run's records out. The base of the review run's own change
    // record is no such source: the validator writes it from the staged base, which is the proposed head in both cases.
    let started_on =
        summary_str("/summary/git/baseSha").filter(|s| ham_core::snapshot::is_object_id(s));
    if zip.is_some() && started_on.is_none() {
        gaps.push(Gap::NoStart);
    }
    let mut findings_file: Option<PathBuf> = None;
    let (present, missing) = match &report {
        Some(bytes) => {
            let file = dir.join(format!("{run_id}-FINDINGS.md"));
            if std::fs::write(&file, bytes).is_ok() {
                findings_file = Some(file);
            }
            let (present, missing) = review::headings_in(&String::from_utf8_lossy(bytes));
            if !missing.is_empty() {
                gaps.push(Gap::Headings(missing.clone()));
            }
            (present, missing)
        }
        None => {
            if zip.is_some() {
                gaps.push(Gap::NoFile);
            }
            (Vec::new(), review::HEADINGS.to_vec())
        }
    };
    let sha = ham_core::download::sha256_hex;
    let tests = zip.and_then(|z| crate::report::summary_of_zip(&z.path));
    // Gaps first in the order found; a missing file is said before a missing heading.
    gaps.sort_by_key(|g| match g {
        Gap::NoZip(_) | Gap::NoFile => 0,
        Gap::Headings(_) => 1,
        Gap::Outside(_) => 2,
        _ => 3,
    });
    let gap_lines: Vec<String> = gaps.iter().map(|g| g.sentence(run_id)).collect();
    json!({
        "schema": review::FINDINGS_SCHEMA,
        "schemaVersion": review::FINDINGS_SCHEMA_VERSION,
        "reviewer": {
            "runId": run_id,
            "engine": summary_str("/summary/engine/name"),
            "model": summary_str("/summary/model/id"),
        },
        "reviewedRunId": header.run_id,
        "baseSha": header.base,
        "proposedHeadSha": header.head,
        "startedOnSha": started_on,
        "reviewHeadSha": review_head,
        "digests": {
            "requestSha256": summary_str("/summary/request/sha256"),
            "findingsSha256": report.as_deref().map(sha),
            "zipSha256": zip.and_then(|z| sha256_file(&z.path).ok()),
        },
        "zip": zip.map(|z| json!({
            "file": z.path.display().to_string(),
            "kind": if z.artifact.kind == harness_protocol::store::ArtifactKind::Partial { "partial" } else { "zip" },
        })),
        "findingsFile": findings_file.map(|f| f.display().to_string()),
        "headings": {"present": present, "missing": missing},
        "changedOutsideFindings": outside,
        "testReport": tests,
        "coverage": if tests.is_none() {
            Some("no clean-checkout test report ran for the review run; the coordinator's own test rerun is the only test evidence")
        } else {
            None
        },
        "complete": gaps.is_empty(),
        "gaps": gap_lines,
        "note": review::NOT_APPROVAL,
    })
}
