//! The pull request of a follow-up run: where it points, why, and the words that link it to the pull request of the
//! run it continues.
//!
//! A follow-up run starts from the commit an earlier run delivered (`stage` with `fromRun`), so its branch `harness/<newRunId>` holds that
//! commit and the new work on top of it. Its pull request must show only the new work. Where it points depends on what became of the old run's
//! branch `harness/<oldRunId>`, which the user may have merged, deleted or pushed to since:
//!
//! - the branch still points at the commit the old run delivered and the work is not merged: the pull request targets the destination of
//!   the old run's pull request (issue 1403: one open pull request per line of work; a `harness/` destination an older gateway stacked on
//!   is walked to the first other branch), lists the whole line since that branch, and the old pull request is closed after the link; when
//!   that destination is gone it targets the old branch (a stacked pull request) and the old one stays open;
//! - the old work was merged, or the branch was deleted: it targets the destination branch of the old run's pull request (`main` when the old
//!   run opened none);
//! - the branch is alive and points somewhere else: a delivery conflict. No pull request is opened, because any list of changes against a
//!   moved branch would be wrong. The run still ends with its zip.

use serde::{Deserialize, Serialize};

/// The earlier run a follow-up run continues, as `push-pr` takes it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowUp {
    /// The earlier run (a ULID, not the run itself).
    pub run_id: String,
    /// The commit that run delivered, the one the follow-up run started from (40 lowercase hex characters).
    pub head_sha: String,
    /// The console link of the earlier run's pull request, as its `delivery.pr` event kept it; absent when it opened none.
    #[serde(default)]
    pub pull_request_url: Option<String>,
}

/// Why the pull request points where it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Aim {
    /// The old run's branch still holds the commit it delivered and its work is not merged (issue 1403: the pull request then targets the
    /// destination of the old pull request, or the old branch itself when that destination is gone).
    OldBranch,
    /// The old run's work is merged.
    Merged,
    /// The old run's branch no longer exists.
    Deleted,
}

/// What the gateway knows about the old run's branch and pull request when the follow-up run delivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts<'a> {
    pub old_run: &'a str,
    pub recorded_head: &'a str,
    /// The tip of `refs/heads/harness/<old run>` in the repository; `None` when the branch does not exist.
    pub old_branch_tip: Option<&'a str>,
    /// The destination ref of the old run's pull request, or `refs/heads/main` when it opened none.
    pub destination_ref: &'a str,
    /// The tip of that destination branch; `None` when the branch does not exist.
    pub destination_tip: Option<&'a str>,
    /// The old pull request reports a merge, or the recorded head is in the history of the destination branch.
    pub merged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Open the pull request against `destination_ref`.
    Open { destination_ref: String, aim: Aim },
    /// Open none; the message is the reason the run reports.
    Conflict(String),
}

/// `refs/heads/main` as `main`.
fn branch_of(r: &str) -> &str {
    r.strip_prefix("refs/heads/").unwrap_or(r)
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The decision of the three cases.
///
/// Merged work goes first: once the old run's pull request is merged, a pull request stacked on its branch could only merge into that
/// branch, never into the destination the user chose. A branch that is gone (deleted, or never pushed because no pull request was
/// opened) and merged work both aim at the destination of the old run's pull request, which must still exist. A branch that is alive and
/// holds exactly the delivered commit also aims at that destination (issue 1403), or stacks on the branch when the destination is gone.
/// Any other tip is a conflict.
pub fn decide(f: &Facts<'_>) -> Plan {
    let retarget = |aim: Aim| match f.destination_tip {
        Some(_) => Plan::Open {
            destination_ref: f.destination_ref.to_string(),
            aim,
        },
        None => Plan::Conflict(format!(
            "delivery conflict: the destination branch {} of the pull request of run {} no longer exists in the repository. No pull request was opened. The zip holds this run's code.",
            branch_of(f.destination_ref),
            f.old_run
        )),
    };
    if f.merged {
        return retarget(Aim::Merged);
    }
    match f.old_branch_tip {
        None => retarget(Aim::Deleted),
        // Issue 1403: the work is not merged and the branch holds it, so the new pull request replaces the old run's: it targets the
        // destination of the old pull request (the gateway walks a `harness/` destination further) and lists the whole line since that
        // branch. When that destination is gone it stacks on the old run's branch, as before, and the old pull request stays open.
        Some(tip) if tip == f.recorded_head => Plan::Open {
            destination_ref: match f.destination_tip {
                Some(_) => f.destination_ref.to_string(),
                None => format!("refs/heads/harness/{}", f.old_run),
            },
            aim: Aim::OldBranch,
        },
        Some(tip) => Plan::Conflict(format!(
            "delivery conflict: branch harness/{old} was moved after run {old} delivered {head}; it now points at {tip}. No pull request was opened, because its list of changes would be wrong. The zip holds this run's code.",
            old = f.old_run,
            head = short(f.recorded_head),
            tip = short(tip)
        )),
    }
}

/// How the old run's work reached the destination branch, as far as the gateway could tell: the old pull request reports a merge, and/or the
/// recorded commit is in the history of the destination branch. A squash merge reports the first and not the second: the old commits are not in
/// the destination's history, so the new pull request, which is built on them, lists them again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Landed {
    pub pr_merged: bool,
    pub in_history: bool,
}

/// Issue 457: the sentence of a follow-up whose earlier pull request is merged by a squash (`pr_merged` and not `in_history`), else `None`.
/// The squash commit holds the earlier tree, not the earlier commits, so the new pull request, which is built on those commits, lists their
/// changes again. The gateway keeps that limit and says so: it does not look for the squash commit to stack on, because which earlier
/// commits a squash commit holds is not in git's history and a wrong guess would leave work out of the list. The sentence stands in the
/// comment ([`target_note`]) and at the end of the description ([`squash_description`]).
pub fn squash_sentence(
    old_run: &str,
    destination_ref: &str,
    aim: Aim,
    landed: Landed,
) -> Option<String> {
    let branch = branch_of(destination_ref);
    match (aim, landed.pr_merged, landed.in_history) {
        (Aim::Merged, true, false) => Some(format!(
            "The pull request of run {old_run} is merged by a squash: its commits are not in the history of {branch}, so this pull request, which is built on them, targets {branch}, and run {old_run}'s changes are listed again in it. They are already in {branch}."
        )),
        _ => None,
    }
}

/// Issue 457: the description of a follow-up's pull request with the squash sentence after it, when there is one and the whole fits in
/// `max_chars`; otherwise the description as it is (the comment still carries the sentence).
pub fn squash_description(
    description: &str,
    old_run: &str,
    destination_ref: &str,
    aim: Aim,
    landed: Landed,
    max_chars: usize,
) -> String {
    match squash_sentence(old_run, destination_ref, aim, landed) {
        Some(s) => {
            let whole = format!("{description}\n\n{s}");
            if whole.chars().count() <= max_chars {
                whole
            } else {
                description.to_string()
            }
        }
        None => description.to_string(),
    }
}

/// The comment on the new pull request: which run and pull request it continues, where it points and why.
pub fn target_note(
    old_run: &str,
    old_url: Option<&str>,
    destination_ref: &str,
    aim: Aim,
    recorded_head: &str,
    landed: Landed,
) -> String {
    let branch = branch_of(destination_ref);
    let continues = match old_url {
        Some(u) => format!("Follow-up of run {old_run}, which continues its pull request {u}."),
        None => format!("Follow-up of run {old_run}, which opened no pull request."),
    };
    let why = match aim {
        Aim::OldBranch if destination_ref == format!("refs/heads/harness/{old_run}") => format!(
            "This pull request targets {branch} because that branch still holds {}, the commit run {old_run} delivered, so the changes listed start at that commit. The pull request of run {old_run} stays open.",
            short(recorded_head)
        ),
        Aim::OldBranch => format!(
            "Branch harness/{old_run} still holds {}, the commit run {old_run} delivered, and that work is not merged, so this pull request targets {branch}, where the line of work is aimed, and lists the changes of run {old_run} with this run's. It replaces the pull request of run {old_run}, which is closed after the link to this one is posted while it is still open and branch harness/{old_run} still holds that commit.",
            short(recorded_head)
        ),
        Aim::Merged => match (landed.pr_merged, landed.in_history) {
            (true, false) => {
                squash_sentence(old_run, destination_ref, aim, landed).unwrap_or_default()
            }
            (true, true) => format!(
                "The pull request of run {old_run} is merged and its commits are in the history of {branch}, so this pull request targets {branch}, the branch it was aimed at."
            ),
            _ => format!(
                "The work of run {old_run} is already in {branch}: its commits are in the history of that branch. This pull request targets {branch}, the branch the pull request of run {old_run} was aimed at."
            ),
        },
        Aim::Deleted => format!(
            "Branch harness/{old_run} no longer exists, so this pull request targets {branch}, the branch the pull request of run {old_run} was aimed at. Work of run {old_run} that was never merged is part of this pull request."
        ),
    };
    format!("{continues}\n{why}")
}

/// The comment on the old pull request: the run that continued its work and the link to that run's pull request.
pub fn link_note(new_run: &str, new_url: &str) -> String {
    format!("Run {new_run} continues the work of this pull request. Its pull request: {new_url}")
}

/// Review of issue 1403: the link comment when this pull request, the old run's, reports `source` as its source commit and not
/// `recorded_head`, the commit that run delivered: someone pushed to branch `harness/<old run>` (which may be gone since). It stays open,
/// because the new pull request does not list those commits and CodeCommit cannot reopen a closed pull request.
pub fn link_note_moved(
    new_run: &str,
    new_url: &str,
    old_run: &str,
    recorded_head: &str,
    source: &str,
) -> String {
    format!(
        "{} Run {old_run} delivered {}, and this pull request now reports {} as its source commit: commits were pushed to branch harness/{old_run} after that run. So this pull request stays open: the pull request of run {new_run} does not list those commits.",
        link_note(new_run, new_url),
        short(recorded_head),
        short(source)
    )
}

/// What `push-pr` answers for a follow-up run, beside the usual members.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowUpOpened {
    /// The ref the new pull request points at.
    pub destination_ref: String,
    pub aim: Aim,
    /// The old run's pull request, when it opened one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_pull_request_id: Option<String>,
    /// The old pull request carries a comment that links to the new one.
    pub old_pull_request_linked: bool,
    /// Issue 1403: this delivery closed the old pull request (`UpdatePullRequestStatus`, `CLOSED`) after it linked it.
    pub old_pull_request_closed: bool,
}

/// The partition key of a run's follow-up intent record: `FOLLOWUP#<runId>`, with the sort key `META`. A family of its own, so
/// the repo-gateway's grant (`FollowUpIntents` in `infra/lib/stacks/delivery.ts`) names these records and no Run item.
pub fn intent_pk(run_id: &str) -> String {
    format!("FOLLOWUP#{run_id}")
}

/// Issue 455: what the first delivery attempt of a follow-up run decided, written once before anything is pushed or opened, so a retry
/// opens the same pull request. `CreatePullRequest`'s token is the run's: a retry that decided again after the repository changed (the
/// earlier pull request merged, a branch moved or deleted) would ask for another destination under the same token, which CodeCommit refuses
/// for good, and leave the first attempt's pull request open without the rest of the delivery. The repo-gateway is the only writer and
/// reader; the item lives in the harness table (its stored form also carries `PK` and `SK`, so unknown members are not refused).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowUpIntent {
    /// The follow-up run.
    pub run_id: String,
    /// The earlier run it continues.
    pub old_run_id: String,
    /// The commit the earlier run delivered.
    pub recorded_head: String,
    /// The console link of the earlier run's pull request; absent when it opened none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_pull_request_url: Option<String>,
    /// The head of the request that wrote the record.
    pub head_sha: String,
    /// The decision: the destination of the pull request, why, and how the earlier work had landed (the squash sentence reads it).
    pub destination_ref: String,
    pub aim: Aim,
    pub pr_merged: bool,
    pub in_history: bool,
    /// RFC 3339, UTC.
    pub written_at: String,
}

impl FollowUpIntent {
    /// `None` when the record names the same run, earlier run, earlier commit, earlier link and head as the request; otherwise the first
    /// member that differs, as `(name, recorded value, the request's value)`. The decision members may differ: they are what a retry takes.
    pub fn differs_from(&self, other: &FollowUpIntent) -> Option<(&'static str, String, String)> {
        let shown = |v: &Option<String>| v.clone().unwrap_or_else(|| "none".into());
        [
            ("runId", self.run_id.clone(), other.run_id.clone()),
            (
                "oldRunId",
                self.old_run_id.clone(),
                other.old_run_id.clone(),
            ),
            (
                "recordedHead",
                self.recorded_head.clone(),
                other.recorded_head.clone(),
            ),
            (
                "oldPullRequestUrl",
                shown(&self.old_pull_request_url),
                shown(&other.old_pull_request_url),
            ),
            ("headSha", self.head_sha.clone(), other.head_sha.clone()),
        ]
        .into_iter()
        .find(|(_, a, b)| a != b)
    }

    /// How the earlier work had landed when the record was written.
    pub fn landed(&self) -> Landed {
        Landed {
            pr_merged: self.pr_merged,
            in_history: self.in_history,
        }
    }
}

/// The refusal of a record whose facts are not the request's: no pull request is opened, because the record was written for
/// another delivery and a decision made again could ask for another pull request under the run's token.
pub fn intent_mismatch(run_id: &str, member: &str, recorded: &str, requested: &str) -> String {
    format!(
        "delivery conflict: the follow-up record of run {run_id} names {member} {recorded}, and this delivery names {requested}. No pull request was opened. The zip holds this run's code."
    )
}

/// The refusal of a retry whose record aims at the earlier run's branch when that branch no longer holds the recorded commit.
/// The words of the moved-branch conflict of [`decide`], except the claim that no pull request was opened: an earlier
/// attempt of this delivery may have opened it before it failed, and that pull request stays open.
pub fn retry_moved_branch_conflict(old_run: &str, recorded_head: &str, tip: &str) -> String {
    format!(
        "delivery conflict: branch harness/{old} was moved after run {old} delivered {head}; it now points at {tip}. This attempt opened no pull request, because its list of changes would be wrong; a pull request an earlier attempt of this delivery opened stays open. The zip holds this run's code.",
        old = old_run,
        head = short(recorded_head),
        tip = short(tip)
    )
}

/// The refusal of a retry whose recorded destination no longer exists in the repository: the first attempt's choice stands,
/// so no other destination is taken.
pub fn intent_destination_gone(run_id: &str, destination_ref: &str) -> String {
    format!(
        "delivery conflict: the follow-up record of run {run_id} names the destination branch {}, which no longer exists in the repository. No pull request was opened. The zip holds this run's code.",
        branch_of(destination_ref)
    )
}
