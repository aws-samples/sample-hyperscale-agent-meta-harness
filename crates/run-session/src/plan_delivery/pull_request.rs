//! The pull request of a delivery: whether there is one, and the repository gateway's `push-pr` payload.

use super::*;

/// Issue 1161: a branch `harness/<runId>` is an earlier run's. The link of that run's pull request, from its `delivery.pr`
/// event, lets the gateway see a merge that left the branch in place (a squash). Only a run of the same principal on the
/// same repository: the gateway refuses the link of any other pull request, and the run would then open none, where without
/// the link it opens one into the branch. A store that cannot answer fails the op, which the machine retries.
async fn earlier_pull_request<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    asked: &Asked<'_>,
    branch: &str,
) -> Res<Option<String>>
where
    S: Store,
{
    let id = branch.strip_prefix("harness/");
    if let Some(earlier) = id.filter(|id| harness_protocol::common::is_ulid(id))
        && let Some(e) = deps.store.get_run(earlier).await?
        && e.owner_principal_arn == asked.run.owner_principal_arn
        && repo_name(&e.target) == repo_name(&asked.run.target)
    {
        return deps.store.delivery_pr_url(earlier).await;
    }
    Ok(None)
}

/// The payload, or why a repository run opens no pull request; neither for a run that delivers a zip. `several`: the number of sessions of a
/// run of more than one, and the last one's own time.
pub(super) async fn pull_request<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    asked: &Asked<'_>,
    decision: &EvidenceFile,
    head: &Delivered<'_>,
    judged: &Judged,
    ev: &DirectEvidence,
    several: Option<(u32, Option<u64>)>,
) -> Res<(Option<Value>, Option<String>)>
where
    S: Store,
{
    let (RunTarget::Repo { repo } | RunTarget::NewRepo { repo }) = &asked.run.target else {
        return Ok((None, None));
    };
    let run_id = asked.run_id;
    let summary = decision.summary.as_ref();
    // Agentd measures a run from the DOX starter commit it made on the head the repository had, and records that commit as `summary.git.baseSha`.
    // A run that ended on it changed nothing of its own, so it opens no pull request, as a run that ended on the original head never did. The record of
    // the delivery (`validate.baseSha`, `package.baseSha`) keeps naming the original head: the zip and a pull request hold the starter files against it.
    let measured_from = summary
        .and_then(|s| s.git.base_sha.as_deref())
        .filter(|b| sha_ok(b));
    if asked.base_sha() == Some(head.sha) || measured_from == Some(head.sha) {
        let engine = asked.engine();
        return Ok((
            None,
            Some(format!(
                "{} left the repository unchanged",
                engine.display_name()
            )),
        ));
    }
    let snapshot_words = decision.snapshot_at.as_deref().and_then(utc_words);
    // A follow-up run hands the gateway the run it continues, the commit that run delivered and the link of
    // its pull request, read from its `delivery.pr` event. A store that cannot answer fails the op, which the machine retries:
    // a missing link is never guessed.
    let follow_up = match &asked.request.continue_from {
        Some(c) if c.head_sha.is_some() => {
            let old_url = deps.store.delivery_pr_url(&c.run_id).await?;
            Some((c, old_url))
        }
        _ => None,
    };
    let started_branch = asked.started_branch();
    // Issue 1114: the pull request targets that branch unless the request keeps it on main (`run.pr_into_base = false`).
    let aimed = asked.request.pr_into_base != Some(false);
    let mut earlier_pr_url = None;
    if let Some(branch) = started_branch.filter(|_| follow_up.is_none() && aimed) {
        earlier_pr_url = earlier_pull_request(deps, asked, branch).await?;
    }
    // Issue 1114: a pull request that is no follow-up targets the branch the run started from, or `main` with the switch off.
    let started_from = match (&follow_up, started_branch, asked.base_sha()) {
        (None, Some(branch), Some(commit)) => Some(StartedFrom {
            branch,
            commit,
            aimed,
            earlier_pr: earlier_pr_url.is_some(),
        }),
        _ => None,
    };
    // The commit agentd measured the run from, when it is not the staged base. Issue 1095: for a first request it is the DOX starter
    // commit; issue 1111: for a follow-up it is the one that took the earlier request's records out of the work tree.
    let other_commit = match (measured_from, asked.base_sha()) {
        (Some(commit), Some(base)) if commit != base => Some(StarterCommit { commit, base }),
        _ => None,
    };
    let continued = asked.request.continue_from.is_some();
    let facts = PrFacts {
        run_id,
        engine: asked.engine(),
        outcome: decision.outcome,
        model_id: &asked.request.model,
        wall_s: ev.wall_s,
        sessions: several.map(|(sessions, _)| sessions),
        last_session_s: several.and_then(|(_, last_s)| last_s),
        message: ev.cline_message.as_deref(),
        message_before_review: ev.message_before_review.as_deref(),
        detail: decision.detail.as_deref(),
        from_snapshot: head.source == HeadSource::Snapshot,
        read_back: decision.read_back,
        snapshot_at: snapshot_words.as_deref(),
        continues: follow_up.as_ref().map(|(c, url)| Continues {
            run_id: &c.run_id,
            pull_request_url: url.as_deref(),
        }),
        starter: other_commit.filter(|_| !continued),
        started_from,
        records_commit: other_commit.filter(|_| continued),
        review: ev.review.as_ref(),
        // Issue 1131: the switches the summary records name the model the run ended on in the run line.
        switched: summary.and_then(text::switched),
        committed_by_harness: summary.is_some_and(|s| s.git.committed_by_harness),
    };
    let report = ev.test_report.as_ref();
    let push = push_payload(asked, repo, head, judged, &facts, report, earlier_pr_url)?;
    Ok((Some(push), None))
}

/// The `push-pr` payload. `earlier_pr_url`: the link of [`earlier_pull_request`].
fn push_payload(
    asked: &Asked<'_>,
    repo: &RepoTarget,
    head: &Delivered<'_>,
    judged: &Judged,
    facts: &PrFacts<'_>,
    report: Option<&TestReportSummary>,
    earlier_pr_url: Option<String>,
) -> Res<Value> {
    let target = serde_json::to_value(repo).map_err(|e| RunSessionError::Invalid(e.to_string()))?;
    let report_sentence = report
        .filter(|s| s.status != TestReportStatus::Off && !s.not_ready())
        .map(TestReportSummary::sentence);
    // Issue 1373: whether the report was made, not made, or is not named, for the description and the comments alike.
    let report_case = text::ReportCase::of(report);
    let mut comments = text::comments_for_case(
        facts.engine,
        facts.message_before_review,
        facts.message,
        report_sentence.as_deref(),
        report_case,
    );
    // Issue 1196: a description cut for length keeps the whole failure of the last switch in a comment of its own.
    comments.extend(text::switch_comment_for(facts, report_case));
    let mut push = json!({
        "operation": "push-pr", "runId": facts.run_id, "target": target, "headSha": head.sha,
        "title": text::title_for(&asked.request.prompt, facts.outcome),
        "description": text::description_for(facts, report_case),
        "comments": comments,
    });
    if let (Some(c), Some(of)) = (&facts.continues, &asked.request.continue_from) {
        let mut member = json!({"runId": c.run_id, "headSha": of.head_sha});
        if let Some(u) = c.pull_request_url {
            member["pullRequestUrl"] = json!(u);
        }
        push["followUp"] = member;
    }
    // Issue 1319: the description names each workflow file the pull request holds, the changes from the base the validator
    // judged the run from.
    if asked.workflow_files() {
        push["workflowFiles"] = json!(true);
        if let Some(b) = &judged.base {
            push["workflowBase"] = json!(b);
        }
    }
    // Issue 762: the gateway quotes the risk report of the zip, so it makes it from the packager's base (`package_payload`).
    let of_judged = judged.base.as_deref().filter(|_| asked.workflow_files());
    push["riskBase"] = json!(of_judged.or(asked.base_sha()));
    // Issue 1114: the gateway aims the pull request at the branch the run started from while that branch holds the commit it had.
    if let Some(s) = facts.started_from.filter(|s| s.aimed) {
        push["aimBase"] = json!({"ref": format!("refs/heads/{}", s.branch), "sha": s.commit});
        if let Some(u) = earlier_pr_url {
            push["aimBase"]["pullRequestUrl"] = json!(u);
        }
    }
    Ok(push)
}
