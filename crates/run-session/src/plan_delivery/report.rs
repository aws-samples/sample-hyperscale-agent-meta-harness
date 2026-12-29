//! The clean-checkout test report of a delivery: a summary beside the label, never a part of it.

use super::*;

/// Said in the detail of `run.completed` when the checked copy could not be written.
const NOTE_COPY: &str = "the test report could not be saved to the run's evidence";
/// Said when the worker's own report could not be read (an error, not an absent object).
const NOTE_READ: &str = "the test report could not be read from storage";
/// Said when the report object is not the one agentd recorded: it was not used.
const NOTE_UNMATCHED: &str =
    "the test report did not match the harness's record of it and was not used";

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
async fn test_report_summary<B: Blobs>(
    blobs: &B,
    run_id: &str,
    last: &Ended,
    head_sha: &str,
    owed_skip: Option<TestReport>,
    one: Res<Option<(TestReport, Option<String>)>>,
    worker: Option<&str>,
) -> (Option<TestReportSummary>, Option<String>) {
    let key = s3::test_report_key_t(run_id, last.slice);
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
        let stored = match &last.trust {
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
pub(crate) fn encode_copy(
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

/// The report of the delivered head and the note about a fault of its storage.
///
/// Issue 1339: the report is the report session's when one ran; a session that owed the report and got no report session (the user's
/// cancel, the run's own time) is delivered with today's sentence, and one for another cause (an image that cannot make one, a bundle that did
/// not match) with that cause. Review finding 5: a report session that ran and left no report of its own (it refused its head, was lost,
/// or stored none) is delivered with a reason that names its end, never as a skip for time. A report session the user's recorded cancel ended keeps today's sentence (it stays for the time and the cancel).
pub(super) async fn test_report<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    asked: &Asked<'_>,
    head_sha: &str,
    summary: Option<&DirectSummary>,
    last: &Ended,
    work: &Ended,
    report_ran: bool,
) -> Res<(Option<TestReportSummary>, Option<String>)>
where
    S: Store,
    B: Blobs,
{
    let run_id = asked.run_id;
    let Ended { slice, turn, .. } = work;
    let owed_skip = if report_ran && asked.cancel_at().is_none() {
        let report_turn = last.turn.as_ref();
        crate::report_session::not_made_report(run_id, head_sha, turn.as_ref(), report_turn)
    } else {
        // A report session that was planned and whose start was refused has its own cause.
        let mut cause = None;
        if !report_ran && last.slice != *slice {
            cause = crate::report_session::cause_of(&deps.blobs, run_id, last.slice).await?;
        }
        if cause.is_none() {
            cause = crate::report_session::cause_of(&deps.blobs, run_id, *slice).await?;
        }
        crate::report_session::skipped_report(run_id, head_sha, turn.as_ref(), cause)
    };
    if asked.request.report_tests == Some(false) {
        return Ok((Some(TestReportSummary::off()), None));
    }
    let follows = turn.as_ref().is_some_and(|t| t.report_follows);
    // Only a report whose engine session owed it can have gone on; every other delivery reads the one object, as before.
    let one = if follows {
        // Issue 1527: the report is not there yet. The copy in the evidence says so until `add-report` replaces it.
        let why = Some(report_not_ready_reason(run_id));
        let status = TestReportStatus::NotRun;
        Ok(Some((
            TestReport::without_steps(run_id, head_sha, status, why),
            None,
        )))
    } else if crate::report_session::owed(turn.as_ref()) {
        let chain = crate::report_session::Chain {
            run_id,
            head_sha,
            engine: (*slice, turn.as_ref()),
            last: (last.slice, last.turn.as_ref()),
            invoked: report_ran,
            cancelled: asked.cancel_at().is_some(),
        };
        crate::report_session::one_report(&deps.store, &deps.blobs, &chain).await
    } else {
        Ok(None)
    };
    let worker = summary.map(|s| s.versions.protocol.as_str());
    Ok(test_report_summary(&deps.blobs, run_id, last, head_sha, owed_skip, one, worker).await)
}
