//! The steps of the end of a session that `finish` takes: the label, the commit's counts, the bundle, the summary and the last word to the
//! service.

use crate::direct::*;
use harness_protocol::direct::{DirectObservation, DirectSelfCheckNotRun, DirectSummary};

/// How the engine's end is labelled before the work is delivered. The engine's last message loses the run's secrets here, before anything
/// reads it.
pub fn classify_end(
    end: &mut DriverEnd,
    exit_note: Option<&str>,
    run: &str,
    secrets: &SecretSet,
) -> Classified {
    end.raw.message = secrets.redact(&end.raw.message);
    let mut classified: Classified = classify(&end.raw);
    // A prompt that ended on error -32603 while the session disk was short ended on the disk, not on the provider.
    classified = classify::with_off_list(classified, end.off_list.as_deref());
    classified = classify::with_disk(classified, end.disk_full.as_ref());
    // Issue 1397: a content filter with no model left to move to names the command that goes on from the run's code on another model.
    classified = classify::with_continue_hint(
        classified,
        end.off_list.as_deref(),
        end.content_filter_stop,
        run,
    );
    // The engine's own stop is worded with the facts of its last attempt (the loop guard or the mistake limit), not as a cut stream.
    if let Some(report) = &end.engine_stop {
        classified = classify::refine_engine_stop(classified, report);
    }
    if matches!(
        classified.outcome,
        DirectOutcome::StoppedEngineDied | DirectOutcome::StoppedSetupFailed
    ) && let Some(note) = exit_note
    {
        let base = classified.detail.take().unwrap_or_default();
        classified.detail = Some(scrub_detail(&format!("{base}; {note}")));
    }
    // Issue 1512: a cancel that came after a failure is named beside it, and so is a time limit that came between two tries.
    classified = classify::with_cancel_followed(classified, end.cancel_followed.as_deref());
    classified = classify::with_waiting(classified, end.waiting.as_deref());
    // A module of the seam ended the run: the row is "stopped" with its words, whatever the last prompt said.
    if let Some(detail) = &end.hook_stop {
        classified = classify::stopped_by_module(detail);
    }
    classified.detail = classified.detail.take().map(|d| secrets.redact(&d));
    classified
}

/// The file calls of the git settings' write and how it is repeated.
pub fn settings_writes(
    app: &App,
    storage: Option<&storage_watch::StorageWatch>,
) -> (
    Arc<dyn crate::checked_write::FileCalls>,
    git_settings::Repeat,
) {
    // The files are written with the host's calls. With the watch's test switch on, the first one is answered once as the
    // storage was seen to answer.
    // A test gives its own calls and its own repeat (`App::settings_write`); the product never does.
    if let Some((calls, repeat)) = app.settings_write.get() {
        return (calls.clone(), *repeat);
    }
    let calls = storage.map_or_else(
        || Arc::new(crate::checked_write::Host) as Arc<_>,
        |watch| watch.settings_calls(),
    );
    (calls, git_settings::Repeat::default())
}

/// The copy of the end before a wait on the storage; whether it was stored.
pub async fn copy_before_wait(app: &App, copies: &Copies) -> bool {
    let said = copies.save_final(None).await;
    app.log.line(&match &said {
        None => git_settings::COPIED_BEFORE_WAIT.to_string(),
        Some(e) => format!(
            "{}: {}",
            git_settings::NOT_COPIED_BEFORE_WAIT,
            scrub_detail(e)
        ),
    });
    let stored = said.is_none();
    if stored {
        copies.note_end_stored_before_commit();
    }
    stored
}

/// The delivered files outside the harness's own records, for the summary's `goalStop`; `set` is what differs from the base.
pub async fn count_work(
    wt: &Worktree,
    base: &str,
    records_folder: Option<&'static str>,
    set: BTreeSet<String>,
    scanned: &leave_out::Scanned,
) -> Option<u32> {
    // Issue 1174: the files of the work outside the harness's own records. The end commit staged the whole tree, so the set
    // holds what the engine left uncommitted; the untracked files the commit left out (issue 1148) are delivered by the copy of
    // the end and count too.
    let mut delivered: Vec<String> = set.into_iter().collect();
    delivered.extend_from_slice(left_out_files(scanned));
    // The records the run chose when it started: the folder of step 4a and its locator as the base commit holds it. A locator
    // the engine wrote or changed during the run does not move them; a base that cannot be read leaves the count out.
    let chosen = records_at_start(wt, base, records_folder?).await?;
    Some(records::work_files(&delivered, &chosen))
}

/// Writes the bundle of the end; where it is.
async fn write_bundle(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
    wt: &Worktree,
    head: Option<&str>,
) -> Result<PathBuf, workspace::WsError> {
    // Under agentd's own (root-owned) data directory, never under the worktree root the engine user owns: a `turns` link the
    // engine planted there would make root write the bundle where the model chose.
    let on_root = end_file(&hook_env.agent_data, "bundle");
    // Issue 1406: a root volume that refuses the bundle leaves the checkout's mount, which took the workspace test write: the bundle is
    // written once more in the run's own folder there (agentd's, beside the engine's folder and outside it), and the root volume's
    // error is named once with its path.
    let Err(e) = bundle_of_head(app, wt, head, &on_root, &hook_env.agent_data).await else {
        return Ok(on_root);
    };
    app.log.line(&format!(
        "direct turn bundle not written: {}: {}",
        on_root.display(),
        scrub_detail(&e.to_string())
    ));
    let other = end_files::checkout_bundle(&app.cfg.workspace_root, &req.run_id);
    if let Some(dir) = other.parent().filter(|d| d.is_dir()) {
        // The private repository of a bundle that names the head (issue 1230) goes beside it, off the root volume too.
        if bundle_of_head(app, wt, head, &other, dir).await.is_ok() {
            return Ok(other);
        }
    }
    Err(e)
}

/// Writes and uploads the bundle of `head`.
pub async fn deliver_bundle(
    session: Session<'_>,
    wt: &Worktree,
    head: Option<String>,
    end_creds: &mut EndCreds<'_>,
    git: &mut DirectGit,
    out: &mut Delivered,
    errors: &mut Vec<String>,
) {
    let Session {
        app, req, hook_env, ..
    } = session;
    let file = match write_bundle(session, wt, head.as_deref()).await {
        Ok(file) => file,
        Err(e) => return errors.push(format!("bundle: {e}")),
    };
    let uri = s3::uri(&hook_env.bucket, &s3::bundle_key_t(&req.run_id, req.turn));
    let stored = match end_creds.put_new("the bundle", &uri, &file).await {
        Ok((PutNew::Stored, pin)) => Ok(pin),
        // Another writer's object is under the one key worker-api accepts. agentd records the conflict, then writes its
        // own bundle over it (the versioned bucket keeps the foreign object as an earlier version). The run stays a
        // conflict; the head is delivered only when agentd's own bundle is the object under the key.
        // Issue 605: the conflict's sentence is the detail of `classify::upload_conflict` (`settle_label`), so the upload error does not
        // say it again; it says only why agentd's own bundle could not be written over the foreign one.
        Ok((PutNew::Exists, _)) => {
            out.conflict = Some(BUNDLE_OBJECT);
            let text = upload_conflict_text(BUNDLE_OBJECT);
            hook_env.rec.record(
                EventType::TurnProgress,
                upload_conflict_payload(BUNDLE_OBJECT),
            );
            app.log
                .line(&format!("direct turn upload conflict: {text}"));
            let replaced = end_creds.replace("bundle", &uri, Ok(&file)).await;
            replaced
                .map(Some)
                .map_err(|e| not_replaced_upload(BUNDLE_OBJECT, &e))
        }
        Err(e) => Err(format!("upload: {}", upload_detail(&e))),
    };
    match stored {
        Ok(pin) => {
            out.pins.bundle = pin;
            git.head_sha = head;
            git.bundle_uri = Some(uri);
            git.bundle_bytes = std::fs::metadata(&file).ok().map(|m| m.len());
        }
        Err(e) => out.upload_error = Some(e),
    }
    out.bundle_file = Some(file);
}

/// What the records in the work tree say beside the label.
pub async fn facts_of_records(
    Session { req, hook_env, .. }: Session<'_>,
    wt: Option<&Worktree>,
    folder: Option<&'static str>,
    classified: &Classified,
) -> (Vec<DirectObservation>, Option<DirectSelfCheckNotRun>) {
    // Facts to record beside the label: the last test run of the run log when it is red. Read from the work tree the engine
    // left, without following a link; nothing the engine wrote reaches the summary unless it is a plain token or a cleaned command.
    let observations: Vec<DirectObservation> =
        read_records(wt, folder, observe::last_log_observation_for)
            .await
            .into_iter()
            .map(|mut o| {
                o.text = scrub_detail(&hook_env.secrets.redact(&o.text));
                o.command = o
                    .command
                    .map(|c| scrub_detail(&hook_env.secrets.redact(&c)));
                o
            })
            .filter(DirectObservation::is_valid)
            .collect();
    // Issue 1240: a run the time limit ended before the engine ran the lifecycle self-check, and how many red records it holds; only for a run
    // that ends `stopped_timeout` and hands no slice over (a slice that hands over goes on in the next session). Read as the observation is.
    let self_check_not_run = if classified.outcome == DirectOutcome::StoppedTimeout
        && !slice::handoff(req, classified.outcome)
    {
        read_records(wt, folder, observe::self_check_not_run_for).await
    } else {
        None
    };
    (observations, self_check_not_run)
}

/// Step 5: the summary of the session, before the end and the modules add to it.
#[allow(clippy::too_many_arguments)]
pub fn summary(
    Session { req, hook_env, .. }: Session<'_>,
    st: &State,
    end: &DriverEnd,
    classified: &Classified,
    git: &DirectGit,
    packages: DirectPackages,
    observations: Vec<DirectObservation>,
    error: Option<String>,
    started_unix: i64,
    received: Instant,
) -> DirectSummary {
    let snapshots = locked(&st.snapshots).clone();

    let now = now_unix();
    let wall_s = received.elapsed().as_secs();
    let inputs = SummaryInputs {
        run_id: req.run_id.clone(),
        classified: classified.clone(),
        stop_reason: classify::stop_reason(&end.raw),
        message: Some(end.raw.message.clone()),
        model: req.model.clone(),
        pinned: end.pinned.clone(),
        engine_name: req.engine.clone(),
        engine_version: st.engine_version.clone(),
        engine_binary_sha256: st.engine_binary_sha256.clone(),
        reasoning_effort: st.reasoning_effort.clone(),
        reasoning_source: st.reasoning_source.clone(),
        engine_identity: st.engine_identity.clone(),
        rules: st.rules.clone(),
        rules_preflight: st.rules_preflight.unwrap_or(DirectRulesPreflight {
            ran: false,
            ms: None,
        }),
        request_sha256: st.request_sha.clone(),
        prompt_bytes: st.prompt_bytes,
        nudge: DirectNudge {
            // Asked for and not used: the goal loop ran in its place.
            honored: !st.nudge_off_by_loop && nudge_note(st.nudge_max).honored,
            ..nudge_note(st.nudge_max)
        },
        usage: end.usage,
        tool_calls: st.tool_calls,
        timing: DirectTiming {
            started_at: format_rfc3339(started_unix),
            ended_at: format_rfc3339(now),
            wall_s,
            prompt_s: st.prompt_s,
            max_silent_gap_s: end.max_silent_gap_s,
            timed_out_s: end.timed_out_s,
        },
        git: git.clone(),
        snapshots,
        packages,
        error,
        attempts: end.attempts.clone(),
        switches: end.switches.clone(),
        final_model: end.final_model.clone(),
        failover: end.failover.clone(),
        outage_s: end.outage_s,
    };
    let mut summary = build_summary_with(
        inputs,
        SummaryExtras {
            interventions: end.interventions.clone(),
            fresh_sessions: end.fresh_sessions.clone(),
            input_notes: end.input_note.into_iter().collect(),
            observations,
        },
    );
    // The summary names the slice it belongs to (turn n of the run).
    summary.turn = req.turn;
    // What the review round did, or why it did not run: a fact the driver recorded, not a part of the classification.
    summary.review = end.review.clone();
    // The engine's last message of the turn before the review round (protocol 1.69.0): its own words; `fit_summary` cuts it as it
    // cuts the last message.
    summary.message_before_review = end.message_before_review.clone();
    // What the harness told the engine about the delivery: its own block, as it was written before the first prompt.
    summary.delivery_note = st.delivery_note.clone();
    // Issue 1354: the check of the delivered head, only for a run whose request carries `checkWaitS`; a run with no head names none.
    if let (Some(hold), Some(head)) = (
        hook_env.checks.as_ref().filter(|h| h.asked()),
        &git.head_sha,
    ) {
        summary.check = Some(hold.summary(head));
    }
    summary
}

/// Writes and uploads `summary.json`; the record of the write. A conflict and a summary that was not made change the label.
pub async fn store_summary(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
    end_creds: &mut EndCreds<'_>,
    summary: &mut DirectSummary,
    classified: &mut Classified,
    conflict: &mut Option<&'static str>,
    upload_error: &mut Option<String>,
    errors: &[String],
) -> Option<OutputPin> {
    let summary_file = end_file(&hook_env.agent_data, "summary.json");
    // Issue 1406: a root volume that refuses the file leaves memory, which holds the same bytes for the same create-only put and receipt.
    let wrote = end_files::SummaryFile::write(
        &summary_file,
        &serde_json::to_vec_pretty(&*summary).unwrap_or_default(),
    );
    if let Ok((_, Some(e))) = &wrote {
        app.log.line(&format!(
            "direct turn summary not written: {}: {e}; it is stored from memory",
            summary_file.display()
        ));
    }
    match wrote {
        Ok((mut written, _)) => {
            let uri = s3::uri(&hook_env.bucket, &s3::summary_key_t(&req.run_id, req.turn));
            match end_creds
                .put_new("summary.json", &uri, written.path())
                .await
            {
                Ok((PutNew::Stored, pin)) => return pin,
                // agentd's summary cannot be stored: the key holds another writer's object. The run is reclassified as a conflict
                // (turn.ended, turn-complete, `result.json`, the log), the conflict is recorded, and agentd writes its own summary over
                // the foreign one, reclassified the same way so that what run-session reads names the conflict. The versioned bucket
                // keeps the foreign object as an earlier version.
                // Issue 605: the detail of `classify::upload_conflict` says the summary's conflict, so the upload error does not. A
                // bundle conflict before it was said by the detail until now: its sentence moves to the upload error, once.
                Ok((PutNew::Exists, _)) => {
                    if *conflict == Some(BUNDLE_OBJECT) {
                        *upload_error = Some(bundle_conflict_kept(upload_error.take()));
                    }
                    *conflict = Some(SUMMARY_OBJECT);
                    *classified = classify::upload_conflict(SUMMARY_OBJECT);
                    hook_env.rec.record(
                        EventType::TurnProgress,
                        upload_conflict_payload(SUMMARY_OBJECT),
                    );
                    app.log.line(&format!(
                        "direct turn summary upload conflict: {}",
                        upload_conflict_text(SUMMARY_OBJECT)
                    ));
                    reclassify(
                        summary,
                        classified,
                        compose_error(classified, upload_error, errors, &hook_env.secrets),
                    );
                    let rewritten =
                        written.rewrite(&serde_json::to_vec_pretty(&*summary).unwrap_or_default());
                    match end_creds
                        .replace("summary", &uri, rewritten.map(|()| written.path()))
                        .await
                    {
                        Ok(pin) => return Some(pin),
                        Err(e) => {
                            let not_replaced = not_replaced_upload(SUMMARY_OBJECT, &e);
                            *upload_error = Some(match upload_error.take() {
                                Some(earlier) => format!(
                                    "{earlier}; {}",
                                    not_replaced.trim_start_matches("upload: ")
                                ),
                                None => not_replaced,
                            });
                        }
                    }
                }
                Err(e) => {
                    app.log.line(&format!(
                        "direct turn summary not uploaded: {}",
                        upload_detail(&e)
                    ));
                    upload_error.get_or_insert_with(|| format!("upload: {}", upload_detail(&e)));
                }
            }
        }
        Err(e) => {
            app.log.line(&format!(
                "direct turn summary not written: {}: {e}",
                summary_file.display()
            ));
            // The harness owns the end state of the run: a done it could not record is not one it claims. An end that was not a
            // done keeps its label and carries the failure in its error text.
            let why = scrub_detail(&e.to_string());
            upload_error.get_or_insert_with(|| format!("write: summary.json: {why}"));
            if classified.outcome == DirectOutcome::ReportedDone {
                *classified = classify::summary_not_written(&why);
            }
        }
    }
    None
}

/// Step 6: `turn.ended`; the label it says.
pub fn record_ended(
    Session { req, hook_env, .. }: Session<'_>,
    classified: &Classified,
    stop_reason: Option<&str>,
    head_sha: Option<&str>,
) -> String {
    let mut ended = turn_ended_payload(
        req.turn,
        outcome_word(classified.turn_outcome),
        stop_reason,
        head_sha,
    );
    ended["directOutcome"] = serde_json::json!(classified.outcome.as_str());
    let end_engine = Engine::new(&req.engine).unwrap_or(Engine::DEFAULT);
    let end_label = classified
        .outcome
        .label_for_engine(end_engine, classified.detail.as_deref());
    ended["label"] = serde_json::json!(end_label);
    hook_env.rec.record(EventType::TurnEnded, ended);
    end_label
}

/// Step 7: the answer of the invocation.
pub fn response(
    req: &DirectInvocationRequest,
    st: &State,
    end: &DriverEnd,
    classified: &Classified,
    stop_reason: Option<String>,
    git: &DirectGit,
    error: Option<String>,
) -> InvocationResponse {
    InvocationResponse {
        summary: summary_of(&end.raw.message),
        run_id: req.run_id.clone(),
        agent_id: DIRECT_AGENT_ID.to_string(),
        turn: req.turn,
        outcome: classified.turn_outcome,
        stop_reason,
        last_commit_sha: git.head_sha.clone(),
        bundle_uri: git.bundle_uri.clone(),
        usage: end.usage,
        error,
        quarantined: st.quarantined.clone(),
        reverted: Vec::new(),
        refused: Vec::new(),
        system_prompt_sha256: None,
        rules_digest: st.digest.clone(),
        rules_manifest: st.manifest.clone(),
        fault_hint: classified.fault_hint.clone(),
        max_silent_gap_s: end.max_silent_gap_s,
    }
}

/// Issue 1527: whether the turn ends before its clean-checkout test report runs: the invocation allows it, the report step will make one, and what
/// the delivery reads is stored with its records. A report session's turn is its report. A foreign object at the report's key must still end the
/// run as a conflict, so the key is looked at now; one that cannot be looked at keeps the earlier order.
pub async fn turn_ends_first(
    Session {
        app,
        req,
        hooks,
        hook_env,
    }: Session<'_>,
    outcome: DirectOutcome,
    work: Option<&Work<'_>>,
    pins: &OutputPins,
    time_left: Duration,
) -> bool {
    let time = time_left.saturating_sub(report::DEADLINE_MARGIN) >= report::MIN_BUDGET;
    if !req.report_after
        || work.is_none()
        || report::skips(outcome)
        || req.slice.as_ref().is_some_and(|s| s.report_only)
        || pins.bundle.is_none()
        || pins.summary.is_none()
        || !time
        || !hooks.is_live(report::NAME)
    {
        return false;
    }
    let key = harness_protocol::direct::s3::test_report_key_t(&req.run_id, req.turn);
    let found = match hook_env.creds.current().await {
        Ok(creds) => {
            let objects = S3Objects::new(hook_env.region.clone(), hook_env.s3_endpoint.clone());
            let listed = objects.key_listed(&hook_env.bucket, &key, &creds).await;
            listed.map_err(|e| e.error)
        }
        Err(e) => Err(e.to_string()),
    };
    let why = match found {
        Ok(false) => return true,
        Ok(true) => "an object is at the report's key".to_string(),
        Err(e) => format!("the report's key was not looked at: {}", scrub_detail(&e)),
    };
    app.log
        .line(&format!("direct turn report before turn-complete: {why}"));
    false
}

/// Posts a word of the end to the service, again after a pause that doubles when it was not taken; whether it was.
pub async fn tell<F, Fut>(app: &App, what: &str, post: F) -> bool
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    for attempt in 0..=UPLOAD_RETRIES {
        match post().await {
            Ok(()) => return true,
            Err(e) if attempt == UPLOAD_RETRIES => {
                app.log
                    .line(&format!("direct turn {what} failed: {}", scrub_detail(&e)));
            }
            Err(_) => {
                tokio::time::sleep(app.cfg.direct.upload_retry_pause * 2u32.pow(attempt)).await;
            }
        }
    }
    false
}

/// Step 7: the request turn-complete, with the modules' last word.
pub async fn turn_complete(
    Session {
        req,
        hooks,
        hook_env,
        ..
    }: Session<'_>,
    resp: &InvocationResponse,
    classified: &Classified,
    report_owed: bool,
    pins: OutputPins,
    report_follows: bool,
) -> TurnCompleteRequest {
    let mut complete: TurnCompleteRequest = crate::turn::turn_complete_request(resp);
    complete.finish_reason = resp
        .stop_reason
        .clone()
        .unwrap_or_else(|| outcome_word(classified.turn_outcome).to_string());
    // The modules' last word, before turn-complete: a flush, fields they add to the request. Bounded; delivery never waits longer.
    hooks.finalize(hook_env, classified, &mut complete).await;
    // A slice that is not the last and ended on its prompt deadline hands the run over; the service starts the next slice.
    if slice::handoff(req, classified.outcome) {
        complete.handoff = Some(true);
    }
    // Issue 1339: the clean-checkout test report of this head is owed; the service starts one more session of the run that makes it.
    if report_owed {
        complete.report_owed = Some(true);
    }
    // The records of the objects agentd stored. A run whose Agent item requires them reads nothing else.
    if !pins.is_empty() {
        complete.output_pins = Some(pins);
    }
    complete.report_follows = report_follows;
    complete.usage_by_model = hook_env.rec.usage_by_model();
    complete
}
