//! The decision of a delivery: the head, the outcome and the detail. It is made once and written once to `runs/<run>/evidence/direct.json`.

use super::*;

/// The head a delivery takes and where it is stored.
struct Head {
    sha: String,
    source: HeadSource,
    /// When the snapshot was taken.
    at: Option<String>,
    /// The bucket key, when it is neither the session's own bundle nor its own snapshot.
    key: Option<String>,
    /// Issue 1122: the head is a copy the service read back ([`EvidenceFile::read_back`]).
    read_back: bool,
}

impl Head {
    fn of(sha: String, source: HeadSource) -> Self {
        Head {
            sha,
            source,
            at: None,
            key: None,
            read_back: false,
        }
    }

    fn copy_read_back(copy: slices::PlanRecovery) -> Self {
        Head {
            key: Some(copy.key),
            read_back: true,
            ..Head::of(copy.head, HeadSource::Snapshot)
        }
    }
}

/// What `read` found; an object that is not the one agentd recorded is noted in `refusal`.
fn found<T>(read: Read<T>, refusal: &mut Option<&'static str>) -> Option<T> {
    match read {
        Read::Found(value) => return Some(value),
        Read::Absent => {}
        Read::Refused(object) => *refusal = Some(object),
    }
    None
}

/// What the session left: its summary, the head to deliver, and what was not used.
struct Left {
    summary: Option<DirectSummary>,
    head: Option<Head>,
    /// The end-of-run object that is not the one agentd recorded. The run's final files are not delivered then.
    refusal: Option<&'static str>,
    /// Issue 864: the session whose read-back copy was skipped because its object was written over after the read's check.
    written_over: Option<u32>,
}

/// Reads what the session `work` left: the summary, then the final bundle, then the saved copies ([`saved_head`]).
async fn left_by<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    asked: &Asked<'_>,
    work: &Ended,
) -> Res<Left>
where
    S: Store,
    B: Blobs,
{
    let (blobs, bucket) = (&deps.blobs, &deps.cfg.bucket);
    let (run_id, slice, trust) = (asked.run_id, work.slice, &work.trust);
    // An end-of-run object that is not the one agentd recorded is not used, and the run's final files are not delivered.
    let mut refusal = None;
    let summary = found(
        read_summary(blobs, run_id, slice, trust).await?,
        &mut refusal,
    );
    let mut head = None;
    if refusal.is_none() {
        let bundle = final_head(
            blobs,
            bucket,
            run_id,
            slice,
            work.turn.as_ref(),
            summary.as_ref(),
            trust,
        )
        .await?;
        head = found(bundle, &mut refusal).map(|sha| Head::of(sha, HeadSource::Final));
    }
    let mut written_over = None;
    if refusal.is_none() && head.is_none() {
        head = saved_head(blobs, asked, slice, &mut written_over).await?;
    }
    // Issue 1504: the base is no work of a run whose engine never started.
    if let Some(h) = &head
        && never_prompted(deps, asked, slice, summary.as_ref(), Some(&h.sha)).await?
    {
        head = None;
    }
    Ok(Left {
        summary,
        head,
        refusal,
        written_over,
    })
}

/// The head when there is no final bundle: the copy the service read back from this slice's storage when next-slice chose it,
/// else the last snapshot, else (a slice after the first that left nothing of its own) the work it restored from an earlier
/// slice: the read-back copy its plan named, or the bundle or snapshot.
/// `written_over` takes the session of [`Left::written_over`].
async fn saved_head<B: Blobs>(
    blobs: &B,
    asked: &Asked<'_>,
    slice: u32,
    written_over: &mut Option<u32>,
) -> Res<Option<Head>> {
    let run_id = asked.run_id;
    let pick = read_back_pick(blobs, run_id, slice).await?;
    let mut head = noted(pick, written_over).map(Head::copy_read_back);
    if head.is_none() {
        head = snapshot_head(blobs, run_id, slice).await?.map(|s| Head {
            at: s.at,
            ..Head::of(s.head_sha, HeadSource::Snapshot)
        });
    }
    if head.is_none() {
        let chosen = asked.run.recovered_copy.as_deref().map(|c| c.session);
        head = restored_or_went_on_from(blobs, run_id, slice, chosen, written_over)
            .await?
            .map(Head::copy_read_back);
    }
    if head.is_none()
        && let Some(r) = restored_head(blobs, run_id, slice).await?
    {
        // When the restored work is the snapshot of an earlier session, its record names the time, and the detail
        // says it as for a snapshot of the last session.
        let at = slices::copy_time(blobs, run_id, slice.saturating_sub(1), &r).await?;
        head = r.head.map(|sha| Head {
            at,
            key: Some(r.key),
            ..Head::of(sha, HeadSource::Snapshot)
        });
    }
    Ok(head)
}

/// The outcome and the detail of a session that left no summary: what the records say, else how the state ended.
async fn outcome_of_records<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    asked: &Asked<'_>,
    session: &SessionState,
    start: &FailedStart,
    work: &Ended,
    age_s: Option<u64>,
) -> Res<(DirectOutcome, Option<String>)>
where
    S: Store,
{
    let (run_id, slice) = (asked.run_id, work.slice);
    Ok(
        match (&start.refused, asked.cancel_at(), &start.never_started) {
            // Issue 1420: "an earlier one ran" is a record of an invoked slice, never the slice's number alone.
            (Some(r), ..) if start.ran_before => (
                DirectOutcome::StoppedOther,
                Some(refused_later_start(slice, r)),
            ),
            // Issue 1206: a start refused for its machine: no session ran, so the outcome is the one of a start that failed
            // before the prompt, in the refusal's own words.
            (Some(r), ..) => (DirectOutcome::StoppedSetupFailed, Some(cut(r))),
            // The session ended with a turn-complete, but a run that requires version records got none: its files are not the harness's.
            _ if work.turn.is_some() && work.trust == Trust::Unattested => {
                let error = work.turn.as_ref().and_then(|t| t.error.as_deref());
                let detail = no_record_detail(deps, run_id, error).await?;
                (DirectOutcome::StoppedOther, Some(detail))
            }
            // The cancel is recorded and the session left no result. No engine stop was observed, so the outcome is the
            // harness's own end of the run, and the detail says what the user did and what became of the sessions.
            (_, at @ Some(_), _) => {
                let started_after = started_after_cancel(deps, run_id, slice, at).await?;
                let detail = cancel_detail(at, started_after);
                (DirectOutcome::StoppedOther, Some(detail))
            }
            // Issue 1464: every start of the run failed before the runtime was invoked until the loop ended it: no session ran,
            // so the outcome is the one of a start that failed before the prompt, with what ended the run and the cause.
            (.., Some(n)) => (DirectOutcome::StoppedSetupFailed, Some(cut(&n.detail()))),
            _ => outcome_without_summary(session, work.turn.as_ref(), age_s),
        },
    )
}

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
        || agentd::direct::disk::has_word(&t, "os error 5")
        || agentd::direct::disk::has_word(&t, "eio")
        || has(disk::TITLE_READ_ONLY)
        || has(disk::TITLE_STORAGE_REFUSED))
    .then_some(DiskWords::Refused)
}

/// Issue 1286: when the turn's error names a full disk, the first sentence says so, and a microVM run is told of the larger disk.
/// Issue 1428: a disk that refused writes (read-only, I/O error) is named the same way in its own words.
async fn no_record_detail<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    error: Option<&str>,
) -> Res<String>
where
    S: Store,
{
    let mut detail = match error.and_then(disk_words) {
        Some(DiskWords::Full) => NOTE_NO_RECORD_DISK,
        Some(DiskWords::Refused) => NOTE_NO_RECORD_REFUSED,
        None => NOTE_NO_RECORD,
    }
    .to_string();
    if detail != NOTE_NO_RECORD {
        let agent = deps.store.get_agent(run_id, DIRECT_AGENT_ID).await?;
        let machine = agent.and_then(|a| crate::compute::recorded(&a));
        if machine == Some(crate::compute::Compute::Microvm) {
            detail.push_str(". ");
            detail.push_str(NOTE_LARGER_DISK);
        }
    }
    Ok(detail)
}

/// What the detail says of a head that is a copy, or of the one copy that could not be delivered. The card, `run.completed` and EVIDENCE.md
/// carry it.
fn copy_sentence(run_id: &str, slice: u32, left: &Left) -> Option<String> {
    match &left.head {
        // Issue 864: nothing is delivered, and the one copy there was is a read-back copy written over after its check.
        None => left
            .written_over
            .map(|n| written_over_nothing_sentence(run_id, n)),
        Some(h) if h.source == HeadSource::Final => None,
        // A copy read back is not worded as a saved snapshot. Issue 864: when the read-back copy of the ending session
        // was skipped because its object was written over, and the files delivered were read back from an earlier session, the
        // detail says both, before the sentence of a copy read back.
        Some(h) if h.read_back => {
            let from = (1..=slice).find(|k| Some(s3::recovery_bundle_key(run_id, *k)) == h.key);
            Some(match left.written_over.zip(from) {
                Some((n, m)) => format!(
                    "{} {READ_BACK_SENTENCE}",
                    written_over_read_back_sentence(n, m)
                ),
                None => READ_BACK_SENTENCE.to_string(),
            })
        }
        Some(h) => {
            let sentence = snapshot_sentence(h.at.as_deref());
            // Issue 864: a read-back copy that was skipped because its object was written over is said, before what was delivered.
            Some(match left.written_over {
                Some(n) => format!("{} {sentence}", written_over_sentence(n)),
                None => sentence,
            })
        }
    }
}

/// Issue 470 review, finding 7: the session of the repair attempt was told only to remove what the scan flagged; its outcome
/// is the run's label, and the detail says so. Second review, N5: so is a session that replaced a lost repair session (the
/// repair session is the run's last, so a later slice is only ever its replacement). Issue 1226 (F1): only when that session
/// was invoked; a repair slice whose start was refused ran nothing.
async fn with_repair_sentence<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    slice: u32,
    detail: Option<String>,
) -> Res<Option<String>>
where
    S: Store,
    B: Blobs,
{
    Ok(
        if crate::repair::repair_slice(&deps.blobs, run_id)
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
        },
    )
}

/// The decision, made from what the session left and the records say.
async fn new_decision<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    asked: &Asked<'_>,
    session: &SessionState,
    start: &FailedStart,
    work: &Ended,
    by_loop: bool,
) -> Res<EvidenceFile>
where
    S: Store,
    B: Blobs,
{
    let (run_id, slice) = (asked.run_id, work.slice);
    let left = left_by(deps, asked, work).await?;
    let ms = deps.cfg.now_ms();
    // The outcome and label: agentd's, else from how the state ended. The age of the session is read only when the name of
    // the failure needs it.
    let timed_out = session
        .failure
        .as_ref()
        .and_then(|f| f.error.as_deref())
        .is_some_and(|e| e == "States.Timeout");
    let age_s = if left.summary.is_none() && timed_out {
        session_age_s(deps, run_id, slice, ms).await?
    } else {
        None
    };
    let (outcome, detail) = match (&left.summary, left.refusal) {
        (_, Some(object)) => (DirectOutcome::StoppedOther, Some(unmatched_detail(object))),
        // A session that left a summary and got no successor because the cancel was recorded keeps its outcome and
        // detail, and one sentence says why no further session was started.
        (Some(s), None) if by_loop => {
            let detail = with_cancel_sentence(s.detail.as_deref(), asked.cancel_at());
            (s.outcome, Some(detail))
        }
        (Some(s), None) => (s.outcome, s.detail.clone()),
        (None, None) => outcome_of_records(deps, asked, session, start, work, age_s).await?,
    };
    let unanswered_cancel = left.summary.is_none() && is_cancel_detail(detail.as_deref());
    let detail = match copy_sentence(run_id, slice, &left) {
        Some(sentence) => Some(with_snapshot_sentence(detail.as_deref(), &sentence)),
        None => detail,
    };
    let detail = with_repair_sentence(deps, run_id, slice, detail).await?;
    let earlier_messages = crate::earlier::best_effort(
        deps,
        run_id,
        &crate::earlier::quoted(left.summary.as_ref(), work.turn.as_ref()),
    )
    .await;
    let head = left.head.as_ref();
    Ok(EvidenceFile {
        schema_version: 1,
        run_id: run_id.to_string(),
        outcome,
        label: outcome.label_for_engine(asked.engine(), detail.as_deref()),
        detail,
        head_source: head.map(|h| h.source),
        read_back: head.is_some_and(|h| h.read_back),
        snapshot_at: head.and_then(|h| h.at.clone()),
        source_key: head.and_then(|h| h.key.clone()),
        head_sha: head.map(|h| h.sha.clone()),
        base_sha: asked.base_sha().map(str::to_string),
        planned_at: dispatcher::items::rfc3339(ms / 1000),
        planned_at_ms: ms,
        failure: session.failure.clone().filter(StatesFailure::is_set),
        summary: left.summary,
        slice: Some(slice),
        output_pins: match &work.trust {
            Trust::Pinned(p) => Some(p.clone()),
            Trust::Legacy | Trust::Unattested => None,
        },
        integrity_refusal: left.refusal.map(str::to_string),
        // The time of the cancel is part of the decision when the run ends because of it.
        cancel_requested_at: asked
            .run
            .cancel_requested_at
            .clone()
            .filter(|_| unanswered_cancel || by_loop),
        backend_version: asked.backend_version(),
        objective: Some(
            harness_protocol::direct::head_json_bytes(
                &asked.request.prompt,
                text::OBJECTIVE_RECORD_MAX_BYTES,
            )
            .to_string(),
        ),
        objective_chars: Some(
            u64::try_from(asked.request.prompt.chars().count()).unwrap_or(u64::MAX),
        ),
        earlier_messages,
    })
}

/// The stored decision, else a new one, stored: a retry (or a second attempt that raced this one) returns the stored head, outcome, label
/// and time, whatever the session wrote to the bucket in between. `by_loop`: the slice loop ended for the user's cancel.
pub(super) async fn decide<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    asked: &Asked<'_>,
    session: &SessionState,
    start: &FailedStart,
    work: &Ended,
    by_loop: bool,
) -> Res<EvidenceFile>
where
    S: Store,
    B: Blobs,
{
    let key = s3::evidence_key(asked.run_id);
    let stored = |bytes: Vec<u8>| {
        serde_json::from_slice::<EvidenceFile>(&bytes)
            .ok()
            .filter(|e| e.run_id == asked.run_id)
    };
    if let Some(decision) = deps.blobs.get(&key).await?.and_then(stored) {
        return Ok(decision);
    }
    let file = new_decision(deps, asked, session, start, work, by_loop).await?;
    let body = serde_json::to_vec_pretty(&file)
        .map_err(|e| RunSessionError::Invalid(format!("evidence/direct.json: {e}")))?;
    if deps.blobs.put_if_absent(&key, &body).await? {
        return Ok(file);
    }
    // Another attempt wrote it between our read and our write: its decision stands.
    let winner = deps.blobs.get(&key).await?.and_then(stored);
    Ok(winner.unwrap_or(file))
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
