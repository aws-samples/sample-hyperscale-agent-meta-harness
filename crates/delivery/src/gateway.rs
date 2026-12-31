//! `repo-gateway`, the only holder of git write access.
//! The Step Functions task input names one operation:
//!
//! - `stage`: check the target, fetch `baseRef` and write a full bundle (with `HEAD`)
//!   to `runs/<run>/input/repo.bundle`. For the `--s3-only` run target it makes no CodeCommit call and no
//!   allowlist read: the base is one empty-tree root commit on `main` at [`EMPTY_BASE_UNIX`].
//! - `new-repo`: `CreateRepository hamh-e2e-new-<yyyymmdd>` with the four project tags
//!   in the request, then an empty base commit on `main`. The role may not push `main`,
//!   so the commit is pushed to `refs/heads/harness/<runId>` and `main` is created on
//!   it with `CreateBranch`, which cannot move an existing branch.
//! - `pr-check` (issue 1471): the plan of the pull request check machine `hamh-<stage>-prcheck` (`crate::pr_check`): start the build
//!   of a source commit with a root `buildspec.yml`, try a build whose source fetch was busy again after a pause, or end.
//! - `push-pr` (P15, C5): push the verified bundle's head to `refs/heads/harness/<runId>` only,
//!   open one pull request to `main` and attach `hamh-prcheck-required` when the head has a root `buildspec.yml` for
//!   the check to run and the pull request targets `main`, the one destination the check starts for,
//!   then post the table comments, except on a
//!   pull request with no commits, which CodeCommit opens but takes no comment on.
//!
//! Target checks come first, in this order and before any repository read or push: scheme and
//! the stage's repository-name rule (default `hamh-e2e-*`), the allowlist item, then `GetRepository` and the ARN's account and Region.

use crate::bundle::{load_verified, whole_bundle};
use crate::checks::{
    BUILD_FILE, COMMENT_MAX_CHARS, DESTINATION_BRANCH, DESTINATION_REF, HARNESS_REF_PREFIX,
    HarnessRef, NO_CHECK_NOTE, NOT_MAIN_NOTE, PR_DESCRIPTION_MAX_CHARS, PRCHECK_RULE,
    check_allowlisted, check_comment, check_head_sha, check_new_repo_name, check_pr_text,
    check_repository_arn, codecommit_name_in, full_repository, harness_ref, is_build_file,
    normalize_base_ref, pr_console_url, prcheck_rule_content, pull_request_id_in,
    pull_requests_page, push_ref,
};
use crate::credential::rfc3339;
use crate::end_commit::EndCommit;
use crate::error::DeliveryError;
use crate::files::{scratch, sha256_file};
use crate::follow_up::{
    Aim, Facts, FollowUp, FollowUpIntent, FollowUpOpened, Landed, Plan, decide,
    intent_destination_gone, intent_mismatch, link_note, link_note_moved,
    retry_moved_branch_conflict, squash_description, target_note,
};
use crate::git::{Git, Remote};
use crate::git_tries::within_operation;
use crate::ports::{Allowlist, Blobs, FollowUpIntents, PutMeta};
use crate::repo_names::RepoNames;
use crate::risk_model::RecordRead;
use crate::throttle;
use harness_protocol::delivery_problem::{pushed_note, run_branch};
use harness_protocol::direct::{
    ReadRepo, check_fetch_base, check_fetch_run, check_read_repos, clone_base, fetch_branch_name,
    fetch_ref, is_commit_id, read_branch, required_base_sha_ok, tip_differs_sentence,
};
use harness_protocol::store::{RepoAllowItem, s3};
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION, RepoTarget, RunTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::path::{Path, PathBuf};

pub const PROJECT: &str = "hyperscale-agent-meta-harness";
/// `managed-by` on repositories the gateway creates (teardown deletes `hamh-e2e-*`).
pub const MANAGED_BY: &str = "repo-gateway";
/// 2020-01-01T00:00:00Z: author and committer time of the `--s3-only` empty base, so a rerun
/// writes the same bundle byte for byte.
pub const EMPTY_BASE_UNIX: u64 = 1_577_836_800;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoMeta {
    pub name: String,
    pub arn: Option<String>,
    pub account_id: Option<String>,
    pub default_branch: Option<String>,
    /// `new-repo` writes [`new_repo_description`]; it names the run that created the repository.
    pub description: Option<String>,
}

/// The description `new-repo` gives the repository it creates: how a retry recognizes its own.
pub fn new_repo_description(run_id: &str) -> String {
    format!("ham --new-repo for run {run_id}")
}

/// The message of the empty base commit `new-repo` and the `--s3-only` stage write.
fn empty_base_message(run_id: &str) -> String {
    format!("ham: empty base for run {run_id}")
}

/// Whether a create call made the resource or found it (a retry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Created {
    Created,
    Existed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPullRequest {
    pub repository: String,
    pub title: String,
    pub description: String,
    pub source_ref: String,
    pub destination_ref: String,
    /// The same token returns the first request's pull request (CodeCommit idempotency).
    pub client_request_token: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestInfo {
    pub pull_request_id: String,
    pub revision_id: String,
    pub source_commit: String,
    pub destination_commit: String,
    /// The repository the pull request belongs to (`GetPullRequest` takes only an id, so the caller checks it).
    pub repository: String,
    /// The full reference names of the first target, `refs/heads/<branch>`.
    pub source_ref: String,
    pub destination_ref: String,
    /// The most recent commit the two branches have in common.
    pub merge_base: String,
    /// `mergeMetadata.isMerged`: the pull request was merged, with any strategy.
    pub merged: bool,
    /// Issue 1403: `pullRequestStatus` is `OPEN` (a merged or closed pull request reads `CLOSED`).
    pub open: bool,
    /// `(name, content)` of every approval rule.
    pub approval_rules: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewComment {
    pub repository: String,
    pub pull_request_id: String,
    pub before_commit_id: String,
    pub after_commit_id: String,
    pub content: String,
    pub client_request_token: String,
}

/// Issue 1471: one file of a GetFolder listing: its path relative to the folder and its mode (`NORMAL`, `EXECUTABLE` or `SYMLINK`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderFile {
    pub relative_path: String,
    pub file_mode: String,
}

/// Issue 1471: what CodeCommit GetFolder lists in one folder of a commit. The files carry their mode; the subfolders, the symbolic links
/// and the submodules carry their relative paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderListing {
    pub files: Vec<FolderFile>,
    pub sub_folders: Vec<String>,
    pub symbolic_links: Vec<String>,
    pub sub_modules: Vec<String>,
}

/// The CodeCommit API calls the gateway makes (`crate::aws::CodeCommitApi`).
pub trait CodeCommit: Send + Sync {
    /// `None` when the repository does not exist.
    fn get_repository(
        &self,
        name: &str,
    ) -> impl Future<Output = Result<Option<RepoMeta>, DeliveryError>> + Send;
    fn create_repository(
        &self,
        name: &str,
        description: &str,
        tags: &[(String, String)],
    ) -> impl Future<Output = Result<Created, DeliveryError>> + Send;
    fn create_branch(
        &self,
        repository: &str,
        branch: &str,
        commit_id: &str,
    ) -> impl Future<Output = Result<Created, DeliveryError>> + Send;
    fn update_default_branch(
        &self,
        repository: &str,
        branch: &str,
    ) -> impl Future<Output = Result<(), DeliveryError>> + Send;
    fn create_pull_request(
        &self,
        pr: &NewPullRequest,
    ) -> impl Future<Output = Result<PullRequestInfo, DeliveryError>> + Send;
    fn get_pull_request(
        &self,
        pull_request_id: &str,
    ) -> impl Future<Output = Result<PullRequestInfo, DeliveryError>> + Send;
    fn create_approval_rule(
        &self,
        pull_request_id: &str,
        name: &str,
        content: &str,
    ) -> impl Future<Output = Result<Created, DeliveryError>> + Send;
    fn post_comment(
        &self,
        c: &NewComment,
    ) -> impl Future<Output = Result<(), DeliveryError>> + Send;
    /// Issue 1403: `UpdatePullRequestStatus` to `CLOSED`, the only status change the harness makes (the parent of a follow-up, after
    /// the follow-up's pull request links to it). CodeCommit refuses it for good (`Invalid`) for a pull request that is no longer open.
    fn close_pull_request(
        &self,
        pull_request_id: &str,
    ) -> impl Future<Output = Result<(), DeliveryError>> + Send;
    /// Issue 1471: GetFolder of `path` (`/` for the root) at `commit` of `repository`, the listing the op `pr-check` reads. A failed listing is
    /// an error, never an empty one: a throttle or a 5xx is `Unavailable`, a refusal (access denied, no such commit or repository) is not.
    fn get_folder(
        &self,
        repository: &str,
        commit: &str,
        path: &str,
    ) -> impl Future<Output = Result<FolderListing, DeliveryError>> + Send;
}

/// The git remote of a repository, with a freshly signed credential in AWS.
pub trait Remotes: Send + Sync {
    fn remote(
        &self,
        repository: &str,
    ) -> impl Future<Output = Result<Remote, DeliveryError>> + Send;
}

/// What `stage` reads: a repository target string (`cc:<name>`) or the run target of the run item
/// (`{"mode": "repo" | "new-repo", "repo": ...}` stages that repository; `{"mode": "s3-only"}` the
/// empty base).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum StageTarget {
    Repo(RepoTarget),
    Run(RunTarget),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageRequest {
    pub run_id: String,
    pub target: StageTarget,
    /// A branch; absent means the repository's default branch.
    #[serde(default)]
    pub base_ref: Option<String>,
    /// Start from the head an earlier run delivered (`ham continue`, the chat's follow-up): with the `s3-only` target and
    /// no `base_ref`, or with a repository target and no `base_ref` or `harness/<source run>`.
    #[serde(default)]
    pub from_run: Option<FromRun>,
    /// The container signals of the run (lines of `ham_core::container_signals`; `default` stands for the built-in list). run-session sends the
    /// member only when the run could end up on the Instances machine. Present, `stage` reads the tree of the base commit and answers
    /// `containerCheck`; absent, it checks nothing and adds no member.
    #[serde(default)]
    pub container_signals: Option<Vec<String>>,
    /// Issue 1082 (protocol 1.71.0): the repositories the run reads besides its own, the request's `readRepos` as run-session copies it. Each
    /// passes `check_read_repos` and the checks a target gets before the first fetch, and is staged as `runs/<run>/input/read/<name>.bundle`.
    /// Absent or empty: nothing else is staged and the output has no `readRepos`.
    #[serde(default)]
    pub read_repos: Vec<ReadRepo>,
    /// Issue 1193 (protocol 1.80.0): the branches of the run's own repository that the session's clone gets, the request's `fetchBranches` as
    /// run-session copies it. The list passes `check_fetch_run` with the target and the base branch before any call (a run without `baseRef` is
    /// checked against the repository's default branch once it is read), each branch is asked of the repository
    /// before anything is written, and each is staged as `runs/<run>/input/fetch/<i>.bundle`. Absent or empty: nothing else is staged and the
    /// output has no `fetchBranchCount`. Issue 1479: the run-session of this release sends the list as an object and [`Self::fetch_branch_count`]
    /// instead; the inline list is what a run-session of an earlier deploy sends, and is never sent beside a count.
    #[serde(default)]
    pub fetch_branches: Vec<String>,
    /// Issue 1479: the number of branches in `runs/<run>/input/fetch-branches.json` ([`s3::fetch_branches_key`] of the run id), which
    /// run-session's `prepare` writes so the names stay out of the run machine's state. Present, the stage reads that object, whose SHA-256
    /// must be [`Self::fetch_branches_sha256`] and whose JSON must be exactly `{"fetchBranches": [...]}` with this many names, before any
    /// other check ([`resolve_fetch_list`]).
    #[serde(default)]
    pub fetch_branch_count: Option<u32>,
    /// Issue 1479: the SHA-256 (lowercase hex) of the body of `runs/<run>/input/fetch-branches.json`; present exactly when
    /// [`Self::fetch_branch_count`] is.
    #[serde(default)]
    pub fetch_branches_sha256: Option<String>,
    /// Issue 1365 (protocol 1.89.0): the commit the tip of `base_ref` must be, the request's `requiredBaseSha` as run-session copies it. It
    /// must be 40 lowercase hex characters and needs a run of an existing repository with `base_ref` and no `from_run`; each is checked
    /// before any call. [`Gateway::stage`] compares the tip it fetched with it before anything is written, and a tip that differs ends the
    /// stage `Invalid` with [`tip_differs_sentence`]. Absent: the tip is staged as it is, as before.
    #[serde(default)]
    pub required_base_sha: Option<String>,
}

/// The source of a follow-up run: the verified bundle of `run_id` must hold `head_sha` on `refs/heads/harness/<run_id>`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FromRun {
    pub run_id: String,
    pub head_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRepoRequest {
    pub run_id: String,
    pub target: RepoTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPrRequest {
    pub run_id: String,
    pub target: RepoTarget,
    pub head_sha: String,
    pub title: String,
    pub description: String,
    /// The full PR-body tables, one comment each.
    #[serde(default)]
    pub comments: Vec<String>,
    /// Optional; anything but `refs/heads/harness/<runId>` is refused.
    #[serde(default)]
    pub source_ref: Option<String>,
    /// The earlier run this run continues. The pull request then points where `follow_up::decide` says, and the two pull
    /// requests link to each other.
    #[serde(default)]
    pub follow_up: Option<FollowUp>,
    /// Issue 1114: the branch a run that is no follow-up started from, with the commit it had then. The pull request targets that branch while it
    /// still holds that commit, so it lists only the run's own commits; otherwise it targets main and a comment says why. Never with `follow_up`.
    #[serde(default)]
    pub aim_base: Option<AimBase>,
    /// Issue 1319: the pull request takes files under `.github/workflows/` (`plan-delivery` writes `true` when the stored request holds
    /// `deliveryWorkflowFiles: true`). The description then names each such file the run changed since `workflowBase` and the head holds.
    /// `false`, the default, is what a caller of an earlier release sends.
    #[serde(default)]
    pub workflow_files: bool,
    /// Issue 1319: the commit the bundle validator judged the run from (`validate.baseSha` of the same plan), which the verified bundle holds;
    /// the workflow files the description names are the changes from it to the head. Absent: the empty tree, as the validator reads a
    /// request without a base.
    #[serde(default)]
    pub workflow_base: Option<String>,
    /// Issue 762: the commit the packager makes the risk report of this run from; absent from an earlier release, and then no line quotes it.
    #[serde(default)]
    pub risk_base: Option<String>,
}

/// Issue 1114: the branch a run started from (`refs/heads/<branch>`, a branch other than main) and the commit it had when the run started.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AimBase {
    #[serde(rename = "ref")]
    pub branch_ref: String,
    /// 40 lowercase hex characters.
    pub sha: String,
    /// Issue 1161: the console link of the pull request of the earlier run whose branch `harness/<runId>` the run started from, as that run's
    /// `delivery.pr` event kept it; absent when the branch is no run's or that run opened none. A merged pull request sends this pull request
    /// to main: a pull request into a branch whose work is merged would merge into that branch, never into main.
    #[serde(default)]
    pub pull_request_url: Option<String>,
}

/// Where the pull request of a run started from another branch points, and why (issue 1114).
#[derive(Clone, Debug, PartialEq, Eq)]
enum BaseAim {
    /// The branch still holds the commit the run started from.
    Branch,
    /// The branch no longer exists in the repository.
    Gone,
    /// The branch exists and no longer holds the commit the run started from.
    Rewritten,
    /// Issue 1161: the pull request of the earlier run whose branch the run started from is merged (its link); `squash` when the commit the
    /// run started from is not in the history of main, so this pull request lists the earlier run's changes again.
    Merged { url: String, squash: bool },
}

/// The comment of a pull request that targets main because the branch the run started from is gone or was rewritten (issue 1114), or because
/// the earlier run's pull request is merged (issue 1161).
fn base_note(branch: &str, sha: &str, aim: &BaseAim) -> Option<String> {
    let short = sha.get(..12).unwrap_or(sha);
    match aim {
        BaseAim::Branch => None,
        BaseAim::Gone => Some(format!(
            "This run started from the branch `{branch}` at `{short}`, which no longer exists in the repository, so this pull request targets `main`. It also lists the commits of `{branch}` that `main` does not have."
        )),
        BaseAim::Rewritten => Some(format!(
            "This run started from the branch `{branch}` at `{short}`, which that branch no longer holds, so this pull request targets `main`. It also lists the commits under `{short}` that `main` does not have."
        )),
        BaseAim::Merged { url, squash: true } => Some(format!(
            "This run started from the branch `{branch}` at `{short}`. The pull request of that branch, {url}, is merged by a squash, so this pull request targets `main`: a pull request into `{branch}` would merge into a branch whose work is already in `main`. The commits of `{branch}` are not in the history of `main`, so their changes are listed again in this pull request; their content is already in `main`."
        )),
        BaseAim::Merged { url, squash: false } => Some(format!(
            "This run started from the branch `{branch}` at `{short}`. The pull request of that branch, {url}, is merged, so this pull request targets `main`: a pull request into `{branch}` would merge into a branch whose work is already in `main`."
        )),
    }
}

/// The checks of an `aimBase` before anything is read or pushed: a branch other than main, a commit id, no follow-up beside it, and (issue
/// 1161) a pull request link only beside a branch `harness/<runId>` and only as the console link of a pull request of the target repository.
/// Returns the id of that pull request.
fn check_aim_base(
    a: &AimBase,
    follow_up: bool,
    target: &RepoTarget,
    names: &RepoNames,
) -> Result<Option<String>, DeliveryError> {
    if follow_up {
        return Err(DeliveryError::invalid(
            "aimBase and followUp together: a follow-up's pull request points where its earlier run says",
        ));
    }
    let is_branch = a
        .branch_ref
        .strip_prefix("refs/heads/")
        .and_then(|b| normalize_base_ref(b).ok())
        .is_some_and(|n| n == a.branch_ref);
    if !is_branch || a.branch_ref == DESTINATION_REF {
        return Err(DeliveryError::invalid(format!(
            "aimBase {:?} is not a branch other than main",
            a.branch_ref
        )));
    }
    if !is_commit_id(&a.sha) {
        return Err(DeliveryError::invalid(format!(
            "aimBase sha {:?} is not a commit id",
            a.sha
        )));
    }
    let Some(url) = &a.pull_request_url else {
        return Ok(None);
    };
    let earlier_run = a
        .branch_ref
        .strip_prefix("refs/heads/harness/")
        .is_some_and(|id| harness_ref(id).is_ok());
    if !earlier_run {
        return Err(DeliveryError::invalid(format!(
            "aimBase.pullRequestUrl beside {:?}: only the branch of an earlier run, harness/<runId>, has a pull request of a run",
            a.branch_ref
        )));
    }
    let name = codecommit_name_in(target, names)?;
    pull_request_id_in(url, name).map(Some).ok_or_else(|| {
        DeliveryError::invalid(format!(
            "aimBase.pullRequestUrl is not the link of a pull request in cc:{name}"
        ))
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case")]
pub enum GatewayRequest {
    Stage(StageRequest),
    NewRepo(NewRepoRequest),
    PushPr(PushPrRequest),
    /// Issue 1527: the run machine posts the result of a report that ran after the delivery.
    PostReport(PostReportRequest),
    /// Issue 1336: control-api's start check asks whether a base branch exists; read only.
    BaseExists(BaseExistsRequest),
    /// Issue 1393: control-api stages the branch a message brings in for a running session.
    FetchBranch(FetchBranchRequest),
    /// Protocol 1.90.0 (issue 1393): the same stage, off the request path: control-api invokes it asynchronously and the
    /// gateway writes the bundle, or the failure text, at the message's key.
    StageMessageBranch(StageMessageBranchRequest),
    /// Issue 1471: the state `Plan` of the pull request check machine (`statemachines/prcheck.asl.json`) asks whether to start the build,
    /// pause and try it again, or end (`crate::pr_check`). Internal to the delivery Lambda: no wire member.
    PrCheck(crate::pr_check::PrCheckRequest),
}

/// Issue 1527 (operation `post-report`): the comment with the result of the clean-checkout test report on the pull request the run opened.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostReportRequest {
    pub run_id: String,
    pub target: RepoTarget,
    pub pull_request_id: String,
    /// The commit `push-pr` pushed, which the report is of.
    pub head_sha: String,
    pub comment: String,
}

/// Protocol 1.90.0 (issue 1393, operation `stage-message-branch`): the branch of a message, staged within the gateway's own
/// 900 s after control-api answered. `baseSha` is the commit the session's clone holds (the run's staged base); the bundle leaves out what it
/// reaches when the repository holds it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StageMessageBranchRequest {
    pub run_id: String,
    pub message_id: String,
    pub target: RepoTarget,
    pub branch: String,
    #[serde(default)]
    pub base_sha: Option<String>,
}

/// Protocol 1.90.0 (issue 1393): what `stage-message-branch` wrote at the message's key: the bundle (`staged`), or the
/// failure text (`failed` with its reason).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageStageOutput {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Issue 1393 (operation `fetch-branch`): the branch of the run's own `cc:` repository that a message (`ham say <runId> '<text>'
/// --fetch-branch <branch>`) brings into a running session. The target gets the checks of every operation before the read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FetchBranchRequest {
    pub run_id: String,
    pub message_id: String,
    pub target: RepoTarget,
    /// The branch as the user wrote it (`direct::fetch_branch_name`).
    pub branch: String,
}

/// Issue 1336 (operation `base-exists`): the question of control-api's start check, whether `refs/heads/<baseRef>` exists in the `cc:`
/// repository. The target gets the checks of every operation (the repository-name rule, the allowlist, the repository's ARN) before the read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BaseExistsRequest {
    pub target: RepoTarget,
    pub base_ref: String,
}

/// Issue 1336: the answer of `base-exists`. `message` is the sentence the stage step gives a branch that is not there (`baseRef <ref> does
/// not exist in cc:<name>`); left out when the branch exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseExistsOutput {
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The sentence of a base branch that the repository does not hold: the stage step's and the start check's (issue 1336).
pub fn missing_base_sentence(base_ref: &str, name: &str) -> String {
    format!("baseRef {base_ref} does not exist in cc:{name}")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageOutput {
    pub bundle_key: String,
    pub bundle_uri: String,
    pub base_sha: String,
    pub base_ref: String,
    pub size_bytes: u64,
    pub sha256: String,
    /// The answer to the request's `containerSignals`. Its presence says the check ran; `found` names the first signal that matched and the
    /// path it matched. Absent when the request carried no list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container_check: Option<ham_core::container_signals::Check>,
    /// Issue 1082: the copies written for the request's `readRepos`, in its order. Left out when the request named none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_repos: Vec<StagedRead>,
    /// Issue 1193: the number of bundles written for the request's branches, `runs/<run>/input/fetch/<i>.bundle` for `i` below it, each
    /// with its SHA-256 in its S3 metadata. Issue 1479: a count in place of one entry per branch, so the run machine's state holds no list;
    /// left out when the request named none.
    #[serde(skip_serializing_if = "is_zero")]
    pub fetch_branch_count: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Issue 1193: one bundle written for a branch: the answer of [`Gateway::fetch_branch`] (a message's branch, issue 1393), and what
/// [`Gateway::stage`] writes for each branch of the request's list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedBranch {
    /// The branch as the session sees it under `refs/remotes/origin/` (the name without `refs/heads/`).
    pub branch: String,
    /// The full ref that was fetched (`refs/heads/<branch>`).
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The commit of that ref.
    pub sha: String,
    /// `runs/<run>/input/fetch/<i>.bundle`; the bundle names the branch at `refs/hamh/fetch/<i>`.
    pub key: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Issue 1082: one copy that `stage` wrote for a repository of the request's `readRepos`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedRead {
    /// `cc:<name>`.
    pub repo: String,
    /// The full ref that was fetched (`refs/heads/<branch>`).
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The commit of that ref.
    pub sha: String,
    /// `runs/<run>/input/read/<name>.bundle`.
    pub key: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Issue 1082: the full ref a repository of `readRepos` is read at: the branch after `@`, or the repository's default branch when the
/// item names none. An empty repository has none and is refused.
fn read_ref(item: &ReadRepo, name: &str, meta: &RepoMeta) -> Result<String, DeliveryError> {
    match &item.branch {
        Some(b) => read_branch(b).ok_or_else(|| {
            DeliveryError::invalid(format!("--read cc:{name}@{b}: {b:?} is not a branch name"))
        }),
        None => normalize_base_ref(meta.default_branch.as_deref().ok_or_else(|| {
            DeliveryError::Refused(format!(
                "refused: --read cc:{name} has no default branch (an empty repository); name a branch with @<branch>"
            ))
        })?),
    }
}

/// Issue 1193: the refusal of a branch of `fetchBranches` that the run's repository does not hold; `branch` as the user wrote it.
/// What git writes before the full ref of a refspec the remote does not advertise (`fatal: couldn't find remote ref refs/heads/<branch>`).
const MISSING_REMOTE_REF: &str = "couldn't find remote ref ";

/// Issue 1479: the body of `runs/<run>/input/fetch-branches.json`, exactly: one member, a list of strings.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchList {
    #[serde(rename = "fetchBranches")]
    fetch_branches: Vec<String>,
}

/// Issue 1479: why the list object of a stage cannot be used, in one sentence that names the key.
fn bad_fetch_list(key: &str, why: &str) -> DeliveryError {
    DeliveryError::invalid(format!("fetchBranchCount: the list object {key} {why}"))
}

fn missing_fetch_branch(name: &str, branch: &str) -> DeliveryError {
    DeliveryError::invalid(format!(
        "--fetch-branch {branch}: {branch} does not exist in cc:{name}"
    ))
}

/// Issue 1365: the stage member `requiredBaseSha` is a full lowercase commit beside `baseRef` of a run of an existing repository that is no
/// follow-up: a `--new-repo` run, an `--s3-only` run and a follow-up start from no branch tip that could be compared.
fn check_required_base(r: &StageRequest, sha: &str) -> Result<(), DeliveryError> {
    if !required_base_sha_ok(sha) {
        return Err(DeliveryError::invalid(
            "requiredBaseSha is not a full commit: 40 lowercase hex characters",
        ));
    }
    let repo_run = matches!(
        &r.target,
        StageTarget::Repo(_) | StageTarget::Run(RunTarget::Repo { .. })
    );
    if !repo_run || r.base_ref.is_none() || r.from_run.is_some() {
        return Err(DeliveryError::invalid(
            "requiredBaseSha needs baseRef on a run of an existing repository that continues no earlier run",
        ));
    }
    Ok(())
}

/// Issue 1193: the run target a stage request stands for, for the target check of `fetchBranches`.
fn run_target_of(t: &StageTarget) -> RunTarget {
    match t {
        StageTarget::Repo(repo) => RunTarget::Repo { repo: repo.clone() },
        StageTarget::Run(rt) => rt.clone(),
    }
}

/// Issue 1082: the refusal of a branch that the repository to read does not hold.
fn missing_read_branch(name: &str, git_ref: &str) -> DeliveryError {
    let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
    DeliveryError::invalid(format!(
        "--read cc:{name}@{branch}: {branch} does not exist in cc:{name}"
    ))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRepoOutput {
    pub repository_arn: String,
    pub base_sha: String,
    pub default_branch: String,
    /// False when a retry found the repository (and its `main`) in place.
    pub created: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPrOutput {
    pub pull_request_id: String,
    /// The PR link (`delivery.pr` `url`).
    pub url: String,
    pub revision_id: String,
    pub source_ref: String,
    pub head_sha: String,
    /// The check rule the pull request carries: `hamh-prcheck-required`, or none when the head has no root `buildspec.yml` or the pull
    /// request targets another branch than `main`.
    pub approval_rules: Vec<String>,
    /// The comments posted, the no-check note included: 0 on a pull request with no commits.
    pub comments: usize,
    /// Only for a follow-up run: where the pull request points and whether the old one links back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<FollowUpOpened>,
    /// Review of issue 1403: only for a follow-up whose old pull request was left open because commits were pushed to the old
    /// run's branch after that run delivered: the source commit `GetPullRequest` reports for the old pull request, which is not the
    /// delivered head ([`moved_tip`]). Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_branch_moved_to: Option<String>,
    /// Issue 1226 (F2): what the scan of the description and the comments left out (the count of the places and their fields, never a
    /// value); absent when nothing was. The run machine hands the answer to `finalize`, which says it in `run.completed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_out: Option<crate::outgoing::LeftOutSummary>,
}

/// Issue 1226 (F3): the last line of a description that the harness sentence made longer than CodeCommit allows, after it is cut.
pub const DESCRIPTION_CONTINUED: &str = "The rest of this description is in the first comment: the harness sentence that stands where flagged text was left out made it longer than CodeCommit allows.";

/// Issue 1226 (F3): the first line of each comment that carries the rest of such a description.
pub const DESCRIPTION_REST: &str = "The rest of the pull request description:";

/// `text` in pieces of at most `limit` characters, cut at the end of a line where one fits and inside a longer line otherwise.
fn pieces(text: &str, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0usize;
    for line in text.split_inclusive('\n') {
        let len = line.chars().count();
        if n + len <= limit {
            cur.push_str(line);
            n += len;
            continue;
        }
        if n > 0 {
            out.push(std::mem::take(&mut cur));
        }
        let mut rest = line;
        while rest.chars().count() > limit {
            let cut = rest
                .char_indices()
                .nth(limit)
                .map_or(rest.len(), |(i, _)| i);
            out.push(rest[..cut].to_string());
            rest = &rest[cut..];
        }
        cur.push_str(rest);
        n = rest.chars().count();
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Issue 1226 (F3): the description and comments of a pull request whose flagged text the harness left out, fitted to CodeCommit's
/// limits. The sentence that stands where flagged text was is longer than a short flagged line, so a description near
/// [`PR_DESCRIPTION_MAX_CHARS`] could pass it, and the pull request would not open. Such a description is cut at a line with
/// [`DESCRIPTION_CONTINUED`] after it, and the rest goes, headed [`DESCRIPTION_REST`], into comments before the others; a comment past
/// [`COMMENT_MAX_CHARS`] is split in the same way. Every piece is text the scan already cleaned. A pull request with no commits takes no
/// comment (CodeCommit refuses them), so there the rest of such a description stays in the run's events and record only.
fn fit_cleaned(description: &str, comments: &[String]) -> (String, Vec<String>) {
    let mut moved: Vec<String> = Vec::new();
    let description = if description.chars().count() <= PR_DESCRIPTION_MAX_CHARS {
        description.to_string()
    } else {
        let room = PR_DESCRIPTION_MAX_CHARS - DESCRIPTION_CONTINUED.chars().count() - 2;
        let mut parts = pieces(description, room).into_iter();
        let first = parts.next().unwrap_or_default();
        let rest: String = parts.collect();
        let head_room = COMMENT_MAX_CHARS - DESCRIPTION_REST.chars().count() - 2;
        moved.extend(
            pieces(&rest, head_room)
                .into_iter()
                .map(|p| format!("{DESCRIPTION_REST}\n\n{p}")),
        );
        format!("{}\n\n{DESCRIPTION_CONTINUED}", first.trim_end())
    };
    for c in comments {
        if c.chars().count() <= COMMENT_MAX_CHARS {
            moved.push(c.clone());
        } else {
            moved.extend(pieces(c, COMMENT_MAX_CHARS));
        }
    }
    moved.retain(|c| !c.trim().is_empty());
    (description, moved)
}

pub struct Gateway<C, A, B, R> {
    pub codecommit: C,
    pub allowlist: A,
    pub blobs: B,
    pub remotes: R,
    pub git: Git,
    /// The stage word (`direct`): the stage tag and the PR-check build role `hamh-<stage>-prcheck-build`.
    pub stage: String,
    /// The value of the `owner` tag of the repositories the gateway creates: the stage's owner (`HAMH_OWNER`, which the CDK app sets from the account file), the value the stack's IAM condition
    /// `aws:RequestTag/owner` requires.
    pub owner: String,
    pub bucket: String,
    /// Parent of the per-invocation scratch directories.
    pub work_root: PathBuf,
    /// Issue 470 review: the pinned gitleaks (`GITLEAKS_BIN`) that scans the engine's text before it leaves (`crate::outgoing`).
    pub gitleaks_bin: PathBuf,
    /// Unix seconds.
    pub clock: fn() -> u64,
    /// The stage's repository-name rule (`HAMH_REPO_NAMES`; default `hamh-e2e-*`): a target must be covered by it, besides being on the allowlist.
    pub repo_names: RepoNames,
    /// Issue 1413: the tries of a throttled CreatePullRequest inside one `push-pr` call (`HAMH_DELIVERY_THROTTLE_WAIT_S`); the push is
    /// tried again by the git layer alone (`git_tries`, issue 1430).
    pub throttle: crate::throttle::ThrottleWait,
}

impl<C, A, B, R> std::fmt::Debug for Gateway<C, A, B, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gateway")
            .field("stage", &self.stage)
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

fn to_value<T: Serialize>(v: &T) -> Result<Value, DeliveryError> {
    serde_json::to_value(v).map_err(|e| DeliveryError::unavailable(e.to_string()))
}

/// Issue 1544: a pushed run whose repository holds the most open pull requests CodeCommit allows is answered, not failed: the machine then hands
/// the packager the `url`, so the zip says it too, and `finalize` reads the `problem`. Any other error stays the answer.
fn no_room(r: &PushPrRequest, e: DeliveryError) -> Result<Value, DeliveryError> {
    let note = pushed_note(&run_branch(&r.run_id));
    match (&r.target, &e) {
        (RepoTarget::CodeCommit { name }, DeliveryError::Invalid(m))
            if m.strip_prefix(&note).is_some_and(|m| {
                m.starts_with(
                    "CodeCommit CreatePullRequest: MaximumOpenPullRequestsExceededException",
                )
            }) =>
        {
            Ok(serde_json::json!({
                "url": pull_requests_page(name),
                "problem": format!("{note}{}", full_repository(name, &r.run_id)),
            }))
        }
        _ => Err(e),
    }
}

fn same_rule(a: &str, b: &str) -> bool {
    match (
        serde_json::from_str::<Value>(a),
        serde_json::from_str::<Value>(b),
    ) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

impl<C: CodeCommit, A: Allowlist + FollowUpIntents, B: Blobs, R: Remotes> Gateway<C, A, B, R> {
    /// [`Self::handle_by`] with a deadline of the call's start plus the function's timeout ([`crate::throttle::FUNCTION_TIMEOUT_S`]).
    pub async fn handle(&self, req: GatewayRequest) -> Result<Value, DeliveryError> {
        let deadline_ms = self
            .throttle
            .now()
            .saturating_add(crate::throttle::FUNCTION_TIMEOUT_S * 1_000);
        self.handle_by(req, deadline_ms).await
    }

    /// One gateway operation for an invocation that ends at `deadline_ms` (Unix milliseconds, the Lambda context's `deadline`). Every
    /// operation, `push-pr` too, runs inside one [`within_operation`]: the git calls of the operation that reach a remote share one
    /// bound of their tries, counted from here (issue 1430), whichever entry point the Lambda uses (`handle`, `handle_by`,
    /// `lambda::gateway_event_by`). `push-pr` makes no try of a throttled CreatePullRequest that would end past the deadline (issue 1413).
    pub async fn handle_by(
        &self,
        req: GatewayRequest,
        deadline_ms: u64,
    ) -> Result<Value, DeliveryError> {
        let start = self.git.now();
        within_operation(start, async {
            match req {
                // Boxed: the operation futures nest deep enough to overflow the layout query depth
                // of the Lambda main future.
                GatewayRequest::Stage(r) => to_value(&Box::pin(self.stage(&r)).await?),
                GatewayRequest::NewRepo(r) => to_value(&Box::pin(self.new_repo(&r)).await?),
                GatewayRequest::PushPr(r) => Box::pin(self.push_pr_by(&r, deadline_ms))
                    .await
                    .map_or_else(|e| no_room(&r, e), |o| to_value(&o)),
                GatewayRequest::PostReport(r) => Box::pin(self.post_report(&r)).await,
                // Line 1 (issues 1336 and 1393): the read-only base check, the branch of a message and its stage off the request path share
                // the one bound of the operation (issue 1430).
                GatewayRequest::BaseExists(r) => to_value(&Box::pin(self.base_exists(&r)).await?),
                GatewayRequest::FetchBranch(r) => to_value(&Box::pin(self.fetch_branch(&r)).await?),
                GatewayRequest::StageMessageBranch(r) => {
                    to_value(&Box::pin(self.stage_message_branch(&r)).await?)
                }
                // Issue 1471: the pull request check machine's plan; it reads GetFolder alone and writes nothing.
                GatewayRequest::PrCheck(r) => to_value(
                    &Box::pin(crate::pr_check::pr_check(
                        &self.codecommit,
                        &self.repo_names,
                        &self.throttle,
                        &r,
                    ))
                    .await?,
                ),
            }
        })
        .await
    }

    /// Protocol 1.90.0 (issue 1393): the stage of a message's branch, off the request path. The run and
    /// the message ids are checked first (a bad id writes nothing, and is the invocation's error). Then the branch is fetched and bundled as
    /// [`Self::fetch_branch`] does, with `^<baseSha>` when that commit is present after the fetch (`-1`, the tip alone, when the base already
    /// reaches it; the whole history when there is no base or the repository does not hold it), verified and written at the message's key.
    /// A stage that fails after the ids passed writes [`harness_protocol::messages::stage_failure_text`] at the key instead, and answers
    /// `failed`: agentd delivers the message's text with the reason.
    pub async fn stage_message_branch(
        &self,
        r: &StageMessageBranchRequest,
    ) -> Result<MessageStageOutput, DeliveryError> {
        harness_ref(&r.run_id)?;
        if !harness_protocol::common::is_ulid(&r.message_id) {
            return Err(DeliveryError::invalid(format!(
                "messageId {:?} is not a ULID",
                r.message_id
            )));
        }
        let key = s3::message_fetch_bundle_key(&r.run_id, &r.message_id);
        let fetch = FetchBranchRequest {
            run_id: r.run_id.clone(),
            message_id: r.message_id.clone(),
            target: r.target.clone(),
            branch: r.branch.clone(),
        };
        let base = r.base_sha.as_deref().filter(|b| is_commit_id(b));
        match self.bundle_branch(&fetch, base).await {
            Ok(s) => Ok(MessageStageOutput {
                key,
                sha: Some(s.sha),
                failed: false,
                reason: None,
            }),
            // A transient failure (git or the network) is the invocation's error: Lambda tries again, and the last try is the on-failure
            // destination's (control-api writes the text then). Only a refusal or input that is invalid writes the text here.
            Err(e @ (DeliveryError::Unavailable(_) | DeliveryError::AccessDenied(_))) => Err(e),
            Err(e) => {
                let reason = match &e {
                    DeliveryError::Invalid(m) | DeliveryError::Refused(m) => m.clone(),
                    other => other.to_string(),
                };
                let work = scratch(&self.work_root, "message-stage-")?;
                let text = work.path().join("failed.txt");
                std::fs::write(
                    &text,
                    harness_protocol::messages::stage_failure_text(&reason),
                )?;
                let (sha256, _) = sha256_file(&text)?;
                self.blobs
                    .put_file(
                        &key,
                        &text,
                        &PutMeta {
                            content_type: "text/plain",
                            sha256_hex: sha256,
                        },
                    )
                    .await?;
                Ok(MessageStageOutput {
                    key,
                    sha: None,
                    failed: true,
                    reason: Some(reason),
                })
            }
        }
    }

    /// Issue 1393: the branch a message brings into a running session, written the way `stage` writes the start's fetch bundles
    /// ([`Self::stage_branches`]): after the target's checks ([`Self::resolve`]) the branch is asked of the repository (a branch it lacks is
    /// [`missing_fetch_branch`], and nothing is written), fetched into a scratch repository at `refs/hamh/fetch/m-<messageId>`
    /// (`messages::message_fetch_ref`), bundled alone, verified, and written to `runs/<run>/input/fetch/m-<messageId>.bundle` with its
    /// SHA-256 in the metadata. The bundle holds the branch's whole history: a running session's base is not known here, and the branch
    /// fetched into the clone needs every commit the clone lacks.
    pub async fn fetch_branch(
        &self,
        r: &FetchBranchRequest,
    ) -> Result<StagedBranch, DeliveryError> {
        self.bundle_branch(r, None).await
    }

    /// [`Self::fetch_branch`] with the base the session's clone holds (`base`): the bundle leaves out what it reaches when the repository
    /// holds it after the fetch.
    async fn bundle_branch(
        &self,
        r: &FetchBranchRequest,
        base: Option<&str>,
    ) -> Result<StagedBranch, DeliveryError> {
        harness_ref(&r.run_id)?;
        if !harness_protocol::common::is_ulid(&r.message_id) {
            return Err(DeliveryError::invalid(format!(
                "messageId {:?} is not a ULID",
                r.message_id
            )));
        }
        let full = read_branch(&r.branch).ok_or_else(|| {
            DeliveryError::invalid(format!(
                "--fetch-branch {b}: {b:?} is not a branch name",
                b = r.branch
            ))
        })?;
        let (name, _) = self.resolve(&r.target).await?;
        let work = scratch(&self.work_root, "message-fetch-")?;
        let repo = work.path().join("repo.git");
        self.git.init_bare(&repo).await?;
        let remote = self.remotes.remote(&name).await?;
        if self.git.ls_remote(&repo, &remote, &full).await?.is_none() {
            return Err(missing_fetch_branch(&name, &r.branch));
        }
        let at = harness_protocol::messages::message_fetch_ref(&r.message_id);
        let refspec = format!("+{full}:{at}");
        if let Err(e) = self.git.fetch(&repo, &remote, &[refspec.as_str()]).await {
            return Err(if e.to_string().contains("couldn't find remote ref") {
                missing_fetch_branch(&name, &r.branch)
            } else {
                e
            });
        }
        let sha = self.git.rev_parse(&repo, &at).await?.ok_or_else(|| {
            DeliveryError::unavailable(format!("{full} of cc:{name} fetched but absent"))
        })?;
        // Protocol 1.90.0 (issue 1393): the history the session's clone holds is left out when the scratch repository holds the base. The branch
        // fetch has brought it in when the branch descends from it, which needs no want by id (a server may refuse a want for a commit it does
        // not advertise); only when it is absent is the base fetched by its id, and a repository that lacks it gives the whole history.
        let mut left_out: Option<String> = None;
        if let Some(b) = base
            && (self.git.rev_parse(&repo, b).await?.is_some()
                || (self.git.fetch(&repo, &remote, &[b]).await.is_ok()
                    && self.git.rev_parse(&repo, b).await?.is_some()))
        {
            left_out = Some(if self.git.is_ancestor(&repo, &sha, b).await? {
                "-1".to_string()
            } else {
                format!("^{b}")
            });
        }
        let bundle = work.path().join("message-fetch.bundle");
        let mut spec = vec![at.as_str()];
        if let Some(l) = &left_out {
            spec.push(l.as_str());
        }
        self.git.bundle_create(&repo, &bundle, &spec).await?;
        self.git.bundle_verify(&repo, &bundle).await?;
        let (sha256, size_bytes) = sha256_file(&bundle)?;
        let key = s3::message_fetch_bundle_key(&r.run_id, &r.message_id);
        self.blobs
            .put_file(
                &key,
                &bundle,
                &PutMeta {
                    content_type: "application/octet-stream",
                    sha256_hex: sha256.clone(),
                },
            )
            .await?;
        Ok(StagedBranch {
            branch: fetch_branch_name(&r.branch).unwrap_or_else(|| r.branch.clone()),
            git_ref: full,
            sha,
            key,
            size_bytes,
            sha256,
        })
    }

    /// Issue 1336: whether `refs/heads/<baseRef>` exists in the `cc:` repository, read as the stage step reads a branch (the checks of
    /// [`Self::resolve`], then the remote's advertisement of the full ref in a scratch repository that goes when this returns). Nothing is
    /// written to the bucket or the repository.
    pub async fn base_exists(
        &self,
        r: &BaseExistsRequest,
    ) -> Result<BaseExistsOutput, DeliveryError> {
        let base_ref = normalize_base_ref(&r.base_ref)?;
        let (name, _) = self.resolve(&r.target).await?;
        let work = scratch(&self.work_root, "base-")?;
        let repo = work.path().join("repo.git");
        self.git.init_bare(&repo).await?;
        let remote = self.remotes.remote(&name).await?;
        let found = self.git.ls_remote(&repo, &remote, &base_ref).await?;
        Ok(BaseExistsOutput {
            exists: found.is_some(),
            message: found
                .is_none()
                .then(|| missing_base_sentence(&base_ref, &name)),
        })
    }

    /// Issue 1395: [`Self::resolve`] at planning (`stage`): a GetRepository that CodeCommit still throttles is `Throttled`, naming it.
    async fn resolve_at_planning(
        &self,
        target: &RepoTarget,
    ) -> Result<(String, RepoMeta), DeliveryError> {
        self.resolve(target)
            .await
            .map_err(|e| match codecommit_name_in(target, &self.repo_names) {
                Ok(name) => throttle::at_planning("GetRepository", name, e),
                Err(_) => e,
            })
    }

    /// Scheme and prefix, allowlist, then the repository's ARN; nothing reads the repository first.
    async fn resolve(&self, target: &RepoTarget) -> Result<(String, RepoMeta), DeliveryError> {
        let name = codecommit_name_in(target, &self.repo_names)?;
        check_allowlisted(target, self.allowlist.repo_allow(target).await?.as_ref())?;
        let meta = self.codecommit.get_repository(name).await?.ok_or_else(|| {
            DeliveryError::Refused(format!(
                "refused: cc:{name} does not exist in {E2E_ACCOUNT} {E2E_REGION}"
            ))
        })?;
        check_repository_arn(name, meta.arn.as_deref(), meta.account_id.as_deref())?;
        Ok((name.to_string(), meta))
    }

    pub async fn stage(&self, r: &StageRequest) -> Result<StageOutput, DeliveryError> {
        harness_ref(&r.run_id)?;
        // Issue 1479: the branches to fetch, inline or from the run's list object, resolved into one list before any other check reads them.
        let fetch_list = self.resolve_fetch_list(r).await?;
        let r = &StageRequest {
            fetch_branches: fetch_list,
            fetch_branch_count: None,
            fetch_branches_sha256: None,
            ..r.clone()
        };
        // A bad line of the list is refused before any read, like every other check of the request.
        if let Some(list) = &r.container_signals {
            ham_core::container_signals::resolve(Some(list.as_slice()))
                .map_err(DeliveryError::invalid)?;
        }
        // Issue 1082: the repositories the run reads pass the protocol's one check, then the checks a target gets, all before any fetch.
        // Then each one's branch (the default branch when the item names none) is asked of the repository, before anything is written to
        // the bucket.
        check_read_repos(&r.read_repos).map_err(|e| DeliveryError::invalid(e.to_string()))?;
        // Issue 1193: the branches of the run's own repository pass the protocol's one check with the target, before any call too; issue 1217:
        // with the base branch the request names (`main` for a follow-up). A run without `baseRef` is checked against the repository's default
        // branch once `GetRepository` names it ([`Self::check_fetch_branches`]).
        check_fetch_run(
            &run_target_of(&r.target),
            clone_base(r.base_ref.as_deref(), r.from_run.is_some()),
            &r.fetch_branches,
        )
        .map_err(|e| DeliveryError::invalid(e.to_string()))?;
        // Issue 1365: the commit the run must start from is a full commit beside a branch of an existing repository, checked before any call.
        if let Some(sha) = &r.required_base_sha {
            check_required_base(r, sha)?;
        }
        // Issue 1357: every read is resolved and each refusal is kept, so a run whose reads the stage does not admit is blocked with one
        // reason that names all of them in the request's order: `refused: <why>` of each becomes one `refused for --read: <why 1> | <why 2>`
        // (`ham_core::allowlist::refused_for_read`). Any other error ends the stage at once, as before. Still before any fetch.
        let mut resolved = Vec::with_capacity(r.read_repos.len());
        let mut refused = Vec::new();
        for item in &r.read_repos {
            match self.resolve_at_planning(&item.repo).await {
                Ok((name, meta)) => resolved.push((item, name, meta)),
                Err(DeliveryError::Refused(why)) => refused.push(why),
                Err(other) => return Err(other),
            }
        }
        if !refused.is_empty() {
            return Err(DeliveryError::Refused(
                ham_core::allowlist::refused_for_read(&refused),
            ));
        }
        let mut reads = Vec::with_capacity(resolved.len());
        if !resolved.is_empty() {
            let check = scratch(&self.work_root, "read-check-")?;
            let repo = check.path().join("repo.git");
            self.git.init_bare(&repo).await?;
            for (item, name, meta) in resolved {
                let git_ref = read_ref(item, &name, &meta)?;
                let remote = self.remotes.remote(&name).await?;
                if self
                    .git
                    .ls_remote(&repo, &remote, &git_ref)
                    .await
                    .map_err(throttle::planning("git ls-remote", &name))?
                    .is_none()
                {
                    return Err(missing_read_branch(&name, &git_ref));
                }
                reads.push((name, git_ref));
            }
        }
        // Issue 1193: each branch to fetch is asked of the run's own repository, still before anything is written; a branch it lacks ends
        // the stage here, so the run is blocked before a session starts.
        let branches = self.check_fetch_branches(r).await?;
        let mut out = if let Some(from) = &r.from_run {
            self.stage_from_run(r, from, &branches).await?
        } else {
            match &r.target {
                StageTarget::Repo(t)
                | StageTarget::Run(RunTarget::Repo { repo: t })
                | StageTarget::Run(RunTarget::NewRepo { repo: t }) => {
                    self.stage_repo(r, t, &branches).await?
                }
                StageTarget::Run(RunTarget::S3Only) => self.stage_empty(r).await?,
            }
        };
        for (name, git_ref) in reads {
            out.read_repos
                .push(self.stage_read(&r.run_id, &name, git_ref).await?);
        }
        Ok(out)
    }

    /// (`ham continue`) and: the new run starts from the head an earlier run delivered. The `s3-only` target takes it with no
    /// `baseRef`; a repository target (`cc:`, allowlisted, not `--new-repo`) takes it with no `baseRef` or with `harness/<source run>`, the
    /// branch that run delivered on. Every request check comes before the first read. The source run's verified bundle is then loaded as
    /// `push-pr` loads it (it must verify and hold `from.head_sha` at `refs/heads/harness/<source>`), `refs/heads/main` is set to that head and
    /// the usual base bundle is published: the new run's base is the old head, with the full history behind it, whatever has become of the
    /// source run's branch in the repository, and that branch does not travel. A repository target is checked (allowlist, then the
    /// repository) and otherwise untouched: no branch is read from it and nothing is written to it.
    async fn stage_from_run(
        &self,
        r: &StageRequest,
        from: &FromRun,
        branches: &[(String, String)],
    ) -> Result<StageOutput, DeliveryError> {
        harness_ref(&from.run_id)?;
        if from.run_id == r.run_id {
            return Err(DeliveryError::invalid(
                "fromRun names the run itself; a follow-up starts from an earlier run",
            ));
        }
        check_head_sha(&from.head_sha)?;
        let source_branch = format!("harness/{}", from.run_id);
        let mut target_name = None;
        match &r.target {
            StageTarget::Run(RunTarget::S3Only) => {
                if r.base_ref.is_some() {
                    return Err(DeliveryError::invalid(
                        "fromRun starts an s3-only run with no baseRef (a repository run may name only its source run's branch as baseRef)",
                    ));
                }
            }
            StageTarget::Run(RunTarget::NewRepo { .. }) => {
                return Err(DeliveryError::invalid(
                    "fromRun does not start a --new-repo run: a follow-up targets the repository itself",
                ));
            }
            StageTarget::Repo(t) | StageTarget::Run(RunTarget::Repo { repo: t }) => {
                if let Some(b) = &r.base_ref
                    && normalize_base_ref(b)? != format!("refs/heads/{source_branch}")
                {
                    return Err(DeliveryError::invalid(format!(
                        "fromRun starts a repository run from the head of {source_branch}; baseRef {b} is not accepted (name {source_branch} or none)"
                    )));
                }
                // The scheme and prefix, the allowlist and the repository's ARN: the same checks as any stage, before the bucket is read.
                target_name = Some(self.resolve_at_planning(t).await?.0);
            }
        }
        let work = scratch(&self.work_root, "stage-")?;
        let loaded = load_verified(
            &self.git,
            &self.blobs,
            &self.bucket,
            work.path(),
            &from.run_id,
            &from.head_sha,
        )
        .await?
        .map_err(|p| DeliveryError::invalid(p.to_string()))?;
        let base_ref = format!("refs/heads/{DESTINATION_BRANCH}");
        self.git
            .update_ref(&loaded.repo, &base_ref, &from.head_sha)
            .await?;
        let mut out = self
            .publish_base(
                &r.run_id,
                work.path(),
                &loaded.repo,
                base_ref,
                from.head_sha.clone(),
                r.container_signals.as_deref(),
            )
            .await?;
        if let Some(name) = target_name {
            out.fetch_branch_count = self
                .stage_branches(
                    &r.run_id,
                    work.path(),
                    &loaded.repo,
                    &name,
                    &out.base_sha,
                    branches,
                )
                .await?;
        }
        Ok(out)
    }

    /// `--s3-only`: one empty-tree root commit by the harness identity at a fixed time on `main`.
    async fn stage_empty(&self, r: &StageRequest) -> Result<StageOutput, DeliveryError> {
        let base_ref = format!("refs/heads/{DESTINATION_BRANCH}");
        if let Some(b) = &r.base_ref
            && normalize_base_ref(b)? != base_ref
        {
            return Err(DeliveryError::invalid(format!(
                "an s3-only run starts from an empty {base_ref}, not baseRef {b}"
            )));
        }
        let work = scratch(&self.work_root, "stage-")?;
        let repo = work.path().join("repo.git");
        self.git.init_bare(&repo).await?;
        let message = empty_base_message(&r.run_id);
        let sha = self
            .git
            .empty_commit(&repo, &message, EMPTY_BASE_UNIX)
            .await?;
        self.git.update_ref(&repo, &base_ref, &sha).await?;
        self.publish_base(
            &r.run_id,
            work.path(),
            &repo,
            base_ref,
            sha,
            r.container_signals.as_deref(),
        )
        .await
    }

    async fn stage_repo(
        &self,
        r: &StageRequest,
        target: &RepoTarget,
        branches: &[(String, String)],
    ) -> Result<StageOutput, DeliveryError> {
        let (name, meta) = self.resolve_at_planning(target).await?;
        let base_ref = match &r.base_ref {
            Some(b) => normalize_base_ref(b)?,
            None => normalize_base_ref(meta.default_branch.as_deref().ok_or_else(|| {
                DeliveryError::Refused(format!(
                    "refused: cc:{name} has no default branch (an empty repository); start it with --new-repo"
                ))
            })?)?,
        };
        let work = scratch(&self.work_root, "stage-")?;
        let repo = work.path().join("repo.git");
        self.git.init_bare(&repo).await?;
        let remote = self.remotes.remote(&name).await?;
        let refspec = format!("+{base_ref}:{base_ref}");
        if let Err(e) = self.git.fetch(&repo, &remote, &[refspec.as_str()]).await {
            return Err(if e.to_string().contains("couldn't find remote ref") {
                DeliveryError::invalid(missing_base_sentence(&base_ref, &name))
            } else {
                throttle::at_planning("git fetch", &name, e)
            });
        }
        let base_sha =
            self.git.rev_parse(&repo, &base_ref).await?.ok_or_else(|| {
                DeliveryError::unavailable(format!("{base_ref} fetched but absent"))
            })?;
        // Issue 1365: the run must start from this commit. The tip is compared before the bundle and the tree listing are written, so a branch
        // that moved leaves no bundle and no tree listing in the bucket and the run is blocked before any session starts.
        if let Some(required) = &r.required_base_sha
            && *required != base_sha
        {
            return Err(DeliveryError::invalid(tip_differs_sentence(
                &base_ref,
                &format!("cc:{name}"),
                &base_sha,
                required,
            )));
        }
        let mut out = self
            .publish_base(
                &r.run_id,
                work.path(),
                &repo,
                base_ref,
                base_sha,
                r.container_signals.as_deref(),
            )
            .await?;
        out.fetch_branch_count = self
            .stage_branches(
                &r.run_id,
                work.path(),
                &repo,
                &name,
                &out.base_sha,
                branches,
            )
            .await?;
        Ok(out)
    }

    /// Bundles `base_ref` with `HEAD` on it, then writes the bundle and the base tree listing (blobs
    /// only, by path), each with its SHA-256 in the metadata.
    async fn publish_base(
        &self,
        run_id: &str,
        work: &Path,
        repo: &Path,
        base_ref: String,
        base_sha: String,
        container_signals: Option<&[String]>,
    ) -> Result<StageOutput, DeliveryError> {
        let bundle = work.join("repo.bundle");
        whole_bundle(&self.git, repo, &bundle, &base_ref, &base_sha).await?;
        self.git.bundle_verify(repo, &bundle).await?;
        let (sha256, size_bytes) = sha256_file(&bundle)?;
        // The check reads the object database before anything is uploaded, so a failed read leaves nothing behind.
        let container_check = match container_signals {
            Some(list) => Some(self.container_check(repo, &base_sha, list).await?),
            None => None,
        };
        let key = s3::repo_bundle_key(run_id);
        self.blobs
            .put_file(
                &key,
                &bundle,
                &PutMeta {
                    content_type: "application/octet-stream",
                    sha256_hex: sha256.clone(),
                },
            )
            .await?;
        Ok(StageOutput {
            bundle_uri: format!("s3://{}/{key}", self.bucket),
            bundle_key: key,
            base_sha,
            base_ref,
            size_bytes,
            sha256,
            container_check,
            read_repos: Vec::new(),
            fetch_branch_count: 0,
        })
    }

    /// Issue 1479: the branches of the stage as one list, before any other check or call. Without `fetchBranchCount` it is the inline
    /// `fetchBranches` (a run-session of an earlier deploy). With it, the object at [`s3::fetch_branches_key`] of the run id (never a key of
    /// the payload) is read into the stage's scratch; its SHA-256 must be `fetchBranchesSha256`, its JSON exactly `{"fetchBranches": [...]}` of
    /// strings and its length the count. Inline names beside a count, only one of count and digest, a count of 0, an object that is not there
    /// or that the bucket refuses, and any other difference end the stage `Invalid` with the key named; a transient S3 failure is
    /// `Unavailable`, which the run machine's Retry covers.
    async fn resolve_fetch_list(&self, r: &StageRequest) -> Result<Vec<String>, DeliveryError> {
        let key = s3::fetch_branches_key(&r.run_id);
        let (count, digest) = match (r.fetch_branch_count, r.fetch_branches_sha256.as_deref()) {
            (None, None) => return Ok(r.fetch_branches.clone()),
            (Some(count), Some(digest)) => (count, digest),
            (Some(_), None) => {
                return Err(bad_fetch_list(
                    &key,
                    "is named by a count without fetchBranchesSha256",
                ));
            }
            (None, Some(_)) => {
                return Err(bad_fetch_list(
                    &key,
                    "is named by fetchBranchesSha256 without fetchBranchCount",
                ));
            }
        };
        if !r.fetch_branches.is_empty() {
            return Err(bad_fetch_list(
                &key,
                "is named beside inline fetchBranches; a stage takes one of the two",
            ));
        }
        if count == 0 {
            return Err(bad_fetch_list(
                &key,
                "is named with a fetchBranchCount of 0; a stage without branches names none",
            ));
        }
        let work = scratch(&self.work_root, "fetch-list-")?;
        let path = work.path().join("fetch-branches.json");
        match self.blobs.get_to_file(&key, &path).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(bad_fetch_list(
                    &key,
                    "cannot be read: there is no object at the key",
                ));
            }
            Err(DeliveryError::AccessDenied(m)) => {
                return Err(bad_fetch_list(
                    &key,
                    &format!("cannot be read: the bucket refused the read ({m})"),
                ));
            }
            Err(other) => return Err(other),
        }
        let (sha256, _) = sha256_file(&path)?;
        if !sha256.eq_ignore_ascii_case(digest) {
            return Err(bad_fetch_list(
                &key,
                "has a SHA-256 that differs from fetchBranchesSha256",
            ));
        }
        let body = std::fs::read(&path)?;
        let list: FetchList = serde_json::from_slice(&body).map_err(|_| {
            bad_fetch_list(&key, "is not the JSON {\"fetchBranches\": [<branch>, ...]}")
        })?;
        if list.fetch_branches.len() != usize::try_from(count).unwrap_or(usize::MAX) {
            return Err(bad_fetch_list(
                &key,
                &format!(
                    "holds {} branches; fetchBranchCount says {count}",
                    list.fetch_branches.len()
                ),
            ));
        }
        Ok(list.fetch_branches)
    }

    /// Issue 1193: the branches of `fetchBranches`, each asked of the run's own repository before anything is written: `(as the user wrote it,
    /// full ref)` in the order of the request. A branch the repository lacks is [`missing_fetch_branch`]. Empty, nothing is asked. The target was
    /// checked to be a repository by `check_fetch_run`, and a run without `baseRef` is checked here against the default branch (issue 1217); a follow-up's repository is the same one ([`Self::stage_from_run`]).
    async fn check_fetch_branches(
        &self,
        r: &StageRequest,
    ) -> Result<Vec<(String, String)>, DeliveryError> {
        if r.fetch_branches.is_empty() {
            return Ok(Vec::new());
        }
        let (StageTarget::Repo(t) | StageTarget::Run(RunTarget::Repo { repo: t })) = &r.target
        else {
            // `check_fetch_run` refused every other target before this point.
            return Err(DeliveryError::invalid(
                "--fetch-branch brings in a branch of the run's own repository",
            ));
        };
        let (name, meta) = self.resolve_at_planning(t).await?;
        // Issue 1217: a run without `baseRef` starts from the default branch, which only this read names; the list is checked against it
        // before any fetch. A follow-up's base is `main`, which `stage` checked before any call.
        if r.base_ref.is_none() && r.from_run.is_none() {
            check_fetch_base(meta.default_branch.as_deref(), &r.fetch_branches)
                .map_err(|e| DeliveryError::invalid(e.to_string()))?;
        }
        let check = scratch(&self.work_root, "fetch-check-")?;
        let repo = check.path().join("repo.git");
        self.git.init_bare(&repo).await?;
        let remote = self.remotes.remote(&name).await?;
        // Issue 1479: one listing of the repository's branches answers the whole list; each branch is looked up by its exact full ref, and
        // no branch name goes on the command line.
        let heads = self
            .git
            .ls_remote_heads(&repo, &remote)
            .await
            .map_err(throttle::planning("git ls-remote", &name))?;
        let mut out = Vec::with_capacity(r.fetch_branches.len());
        for b in &r.fetch_branches {
            let full = read_branch(b).ok_or_else(|| {
                DeliveryError::invalid(format!("--fetch-branch {b}: {b:?} is not a branch name"))
            })?;
            if !heads.contains(&full) {
                return Err(missing_fetch_branch(&name, b));
            }
            out.push((b.clone(), full));
        }
        Ok(out)
    }

    /// Issue 1193: the branches [`Self::check_fetch_branches`] found, fetched in one call into `repo`, the scratch repository the base bundle
    /// was just written from (so no object is fetched or kept twice), each to [`fetch_ref`] of its place. Each is bundled alone: with what the
    /// base reaches left out (`^<base>`), or, for a branch the base already reaches, with its tip's parents left out (`-1`; a root commit is
    /// bundled whole), since git refuses a bundle with nothing in it. Each bundle is verified and written to
    /// `runs/<run>/input/fetch/<i>.bundle` with its SHA-256 in the metadata. The bundles live in the stage's scratch, which goes with it.
    /// Answers the number of bundles written (issue 1479: the stage output's `fetchBranchCount`).
    async fn stage_branches(
        &self,
        run_id: &str,
        work: &Path,
        repo: &Path,
        name: &str,
        base_sha: &str,
        branches: &[(String, String)],
    ) -> Result<usize, DeliveryError> {
        if branches.is_empty() {
            return Ok(0);
        }
        let remote = self.remotes.remote(name).await?;
        let refspecs: Vec<String> = branches
            .iter()
            .enumerate()
            .map(|(i, (_, full))| format!("+{full}:{}", fetch_ref(i)))
            .collect();
        let specs: Vec<&str> = refspecs.iter().map(String::as_str).collect();
        // Issue 1479: the refspecs go on standard input, so no list meets the kernel's limit on a command line.
        if let Err(e) = self.git.fetch_stdin(repo, &remote, &specs).await {
            // A branch that was deleted between the check and the fetch: git names its full ref, which is compared whole (`feat` is not
            // `feat-2`).
            let text = e.to_string();
            if let Some(at) = text.find(MISSING_REMOTE_REF) {
                let named = text[at + MISSING_REMOTE_REF.len()..]
                    .split(|c: char| c.is_whitespace() || c == '|')
                    .next()
                    .unwrap_or_default();
                let gone = branches
                    .iter()
                    .find(|(_, full)| full == named)
                    .map_or("a branch", |(b, _)| b.as_str());
                return Err(missing_fetch_branch(name, gone));
            }
            return Err(throttle::at_planning("git fetch", name, e));
        }
        for (i, (_, full)) in branches.iter().enumerate() {
            let at = fetch_ref(i);
            let sha = self.git.rev_parse(repo, &at).await?.ok_or_else(|| {
                DeliveryError::unavailable(format!("{full} of cc:{name} fetched but absent"))
            })?;
            let below = format!("^{base_sha}");
            let left_out = if self.git.is_ancestor(repo, &sha, base_sha).await? {
                "-1"
            } else {
                below.as_str()
            };
            let bundle = work.join(format!("fetch-{i}.bundle"));
            self.git
                .bundle_create(repo, &bundle, &[at.as_str(), left_out])
                .await?;
            self.git.bundle_verify(repo, &bundle).await?;
            let (sha256, _) = sha256_file(&bundle)?;
            let key = s3::fetch_bundle_key(run_id, i);
            self.blobs
                .put_file(
                    &key,
                    &bundle,
                    &PutMeta {
                        content_type: "application/octet-stream",
                        sha256_hex: sha256,
                    },
                )
                .await?;
            let _ = std::fs::remove_file(&bundle);
        }
        Ok(branches.len())
    }

    /// Issue 1082: one repository of `readRepos`, which [`Self::resolve`] has checked and which holds `git_ref` ([`read_ref`]): that
    /// branch is fetched into a scratch of its own, bundled with `HEAD` on it, verified and written to `runs/<run>/input/read/<name>.bundle`
    /// with its SHA-256 in the metadata. The scratch goes when this returns.
    async fn stage_read(
        &self,
        run_id: &str,
        name: &str,
        git_ref: String,
    ) -> Result<StagedRead, DeliveryError> {
        let work = scratch(&self.work_root, "read-")?;
        let repo = work.path().join("repo.git");
        self.git.init_bare(&repo).await?;
        let remote = self.remotes.remote(name).await?;
        let refspec = format!("+{git_ref}:{git_ref}");
        if let Err(e) = self.git.fetch(&repo, &remote, &[refspec.as_str()]).await {
            return Err(if e.to_string().contains("couldn't find remote ref") {
                missing_read_branch(name, &git_ref)
            } else {
                throttle::at_planning("git fetch", name, e)
            });
        }
        let sha = self.git.rev_parse(&repo, &git_ref).await?.ok_or_else(|| {
            DeliveryError::unavailable(format!("{git_ref} of cc:{name} fetched but absent"))
        })?;
        let bundle = work.path().join("read.bundle");
        whole_bundle(&self.git, &repo, &bundle, &git_ref, &sha).await?;
        self.git.bundle_verify(&repo, &bundle).await?;
        let (sha256, size_bytes) = sha256_file(&bundle)?;
        let key = s3::read_bundle_key(run_id, name);
        self.blobs
            .put_file(
                &key,
                &bundle,
                &PutMeta {
                    content_type: "application/octet-stream",
                    sha256_hex: sha256.clone(),
                },
            )
            .await?;
        Ok(StagedRead {
            repo: format!("cc:{name}"),
            git_ref,
            sha,
            key,
            size_bytes,
            sha256,
        })
    }

    /// The first signal of `list` that the tree of `rev` matches. The tree is read from the object database (`ls-tree`, `cat-file`), never
    /// from a checkout. The signals are taken in order and the files a signal asks for are read in batches of [`READ_BATCH`](ham_core::container_signals::READ_BATCH),
    /// nothing is kept from one batch to the next, and a signal that matches by name is decided without reading a file. A failed read is the answer:
    /// the stage fails, and a failure is never reported as "nothing found".
    async fn container_check(
        &self,
        repo: &Path,
        rev: &str,
        list: &[String],
    ) -> Result<ham_core::container_signals::Check, DeliveryError> {
        use ham_core::container_signals::{Check, READ_BATCH, resolve, sorted_paths};
        let signals = resolve(Some(list)).map_err(DeliveryError::invalid)?;
        let entries = self.git.ls_tree(repo, rev).await?;
        let blobs: std::collections::BTreeMap<&str, &str> = entries
            .iter()
            .filter(|e| e.kind == "blob")
            .map(|e| (e.path.as_str(), e.sha.as_str()))
            .collect();
        let paths: Vec<String> = blobs.keys().map(|p| (*p).to_string()).collect();
        let sorted = sorted_paths(&paths);
        for signal in &signals {
            let candidates = signal.candidates(&sorted);
            if signal.text().is_none() {
                if let Some(first) = candidates.first() {
                    return Ok(Check {
                        found: Some(signal.found(first)),
                    });
                }
                continue;
            }
            for batch in candidates.chunks(READ_BATCH) {
                let shas: Vec<&str> = batch
                    .iter()
                    .filter_map(|p| blobs.get(*p).copied())
                    .collect();
                let bodies = self.git.blobs(repo, &shas).await?;
                if bodies.len() != batch.len() {
                    return Err(DeliveryError::unavailable(
                        "the container check asked git for a number of files and got another",
                    ));
                }
                for (path, body) in batch.iter().zip(&bodies) {
                    if let Some(line) = signal.line_in(body) {
                        return Ok(Check {
                            found: Some(signal.found_on(path, line)),
                        });
                    }
                }
            }
        }
        Ok(Check { found: None })
    }

    fn tags(&self) -> Vec<(String, String)> {
        [
            ("project", PROJECT),
            ("stage", self.stage.as_str()),
            ("owner", self.owner.as_str()),
            ("managed-by", MANAGED_BY),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    /// `CreateRepository` of exactly the named repository, then the harness's allowlist entry for
    /// it and the empty base on `main`. A repository this run did not create (another description,
    /// or a `main` that is not this run's empty base) is refused before any allowlist write,
    /// branch or push.
    pub async fn new_repo(&self, r: &NewRepoRequest) -> Result<NewRepoOutput, DeliveryError> {
        // Issue 1395: `new-repo` is planning too (CreateRepo): a CodeCommit call or a git remote call that is still throttled is
        // `Throttled`, naming the call.
        let name = codecommit_name_in(&r.target, &self.repo_names)?.to_string();
        self.new_repo_once(r).await.map_err(|e| {
            [
                "CreateRepository",
                "GetRepository",
                "CreateBranch",
                "UpdateDefaultBranch",
                "git ls-remote",
                "git fetch",
                "git push",
            ]
            .into_iter()
            .fold(e, |e, call| throttle::at_planning(call, &name, e))
        })
    }

    async fn new_repo_once(&self, r: &NewRepoRequest) -> Result<NewRepoOutput, DeliveryError> {
        let hr = harness_ref(&r.run_id)?;
        let name = codecommit_name_in(&r.target, &self.repo_names)?;
        check_new_repo_name(name)?;
        // An existing entry must name this target (the key could hold another's body).
        if let Some(item) = self.allowlist.repo_allow(&r.target).await? {
            check_allowlisted(&r.target, Some(&item))?;
        }
        let description = new_repo_description(&r.run_id);
        let created = self
            .codecommit
            .create_repository(name, &description, &self.tags())
            .await?;
        let meta = self.codecommit.get_repository(name).await?.ok_or_else(|| {
            DeliveryError::unavailable(format!("cc:{name} was created but reads as absent"))
        })?;
        check_repository_arn(name, meta.arn.as_deref(), meta.account_id.as_deref())?;
        if meta.description.as_deref() != Some(description.as_str()) {
            return Err(DeliveryError::Refused(format!(
                "refused: cc:{name} already exists and run {} did not create it; name a new repository",
                r.run_id
            )));
        }
        let repository_arn = meta.arn.unwrap_or_default();
        let work = scratch(&self.work_root, "new-repo-")?;
        let repo = work.path().join("repo.git");
        self.git.init_bare(&repo).await?;
        let remote = self.remotes.remote(name).await?;
        let message = empty_base_message(&r.run_id);
        let existing_main = self.git.ls_remote(&repo, &remote, DESTINATION_REF).await?;
        if let Some(sha) = &existing_main {
            self.check_own_base(&repo, &remote, name, sha, &message, &r.run_id)
                .await?;
        }
        let item = RepoAllowItem {
            target: r.target.clone(),
            added_by: format!("hamh-{}-repo-gateway run {}", self.stage, r.run_id),
            added_at: rfc3339((self.clock)()),
        };
        if let Some(existing) = self.allowlist.add_repo_allow(&item).await? {
            check_allowlisted(&r.target, Some(&existing))?;
        }
        let out = |base_sha: String| NewRepoOutput {
            repository_arn: repository_arn.clone(),
            base_sha,
            default_branch: DESTINATION_BRANCH.into(),
            created: created == Created::Created,
        };
        if let Some(sha) = existing_main {
            return Ok(out(sha));
        }
        let sha = self
            .git
            .empty_commit(&repo, &message, (self.clock)())
            .await?;
        self.git.push(&repo, &remote, &sha, &hr).await?;
        let base = match self
            .codecommit
            .create_branch(name, DESTINATION_BRANCH, &sha)
            .await?
        {
            Created::Created => sha,
            Created::Existed => {
                let main = self
                    .git
                    .ls_remote(&repo, &remote, DESTINATION_REF)
                    .await?
                    .ok_or_else(|| DeliveryError::unavailable("main exists but reads as absent"))?;
                self.check_own_base(&repo, &remote, name, &main, &message, &r.run_id)
                    .await?;
                main
            }
        };
        self.codecommit
            .update_default_branch(name, DESTINATION_BRANCH)
            .await?;
        Ok(out(base))
    }

    /// `main` at `sha` must be the empty-tree root commit this run wrote.
    async fn check_own_base(
        &self,
        repo: &Path,
        remote: &Remote,
        name: &str,
        sha: &str,
        message: &str,
        run_id: &str,
    ) -> Result<(), DeliveryError> {
        let refspec = format!("+{DESTINATION_REF}:refs/hamh/main");
        self.git.fetch(repo, remote, &[refspec.as_str()]).await?;
        if !self.git.is_empty_root(repo, sha, message).await? {
            return Err(DeliveryError::Refused(format!(
                "refused: cc:{name} main is {sha}, which is not the empty base of run {run_id}"
            )));
        }
        Ok(())
    }

    /// `push-pr` as one operation of its own (its git calls share one bound, [`within_operation`]) with a deadline of the call's start
    /// plus the function's timeout ([`crate::throttle::FUNCTION_TIMEOUT_S`]).
    pub async fn push_pr(&self, r: &PushPrRequest) -> Result<PushPrOutput, DeliveryError> {
        let deadline_ms = self
            .throttle
            .now()
            .saturating_add(crate::throttle::FUNCTION_TIMEOUT_S * 1_000);
        within_operation(self.git.now(), self.push_pr_by(r, deadline_ms)).await
    }

    /// `push-pr` for an invocation that ends at `deadline_ms` (Unix milliseconds); the caller stamps the operation
    /// ([`Self::handle_by`], [`Self::push_pr`]). Issue 1413: a throttled CreatePullRequest is tried again inside the call
    /// ([`crate::throttle`]); the push is tried again only by the git layer (issue 1430, `git_tries`), never by the throttle wait. Every
    /// error after the push answered keeps its variant and starts with the note that the branch was pushed ([`DeliveryError::after_push`]).
    pub async fn push_pr_by(
        &self,
        r: &PushPrRequest,
        deadline_ms: u64,
    ) -> Result<PushPrOutput, DeliveryError> {
        let hr = push_ref(&r.run_id, r.source_ref.as_deref())?;
        check_head_sha(&r.head_sha)?;
        check_pr_text(&r.title, &r.description)?;
        for c in &r.comments {
            check_comment(c)?;
        }
        let earlier_pr = match &r.aim_base {
            Some(a) => check_aim_base(a, r.follow_up.is_some(), &r.target, &self.repo_names)?,
            None => None,
        };
        let follow = r
            .follow_up
            .as_ref()
            .map(|f| CheckedFollowUp::new(r, f, &self.repo_names))
            .transpose()?;
        let (name, _) = self.resolve(&r.target).await?;
        // Issue 470 review, second review N1: the description and the comments carry the engine's own words. They are scanned with the
        // pinned gitleaks before anything is pushed or opened; what the scan flags is left out, with the harness sentence in its place,
        // and the code is delivered. A scan that cannot run is an error, never a clean scan.
        let mut texts = vec![crate::outgoing::Outgoing::text(
            "pull request description",
            r.description.as_str(),
        )];
        for (i, c) in r.comments.iter().enumerate() {
            texts.push(crate::outgoing::Outgoing::text(
                format!("pull request comment {}", i + 1),
                c.as_str(),
            ));
        }
        let left =
            crate::outgoing::leave_out_flagged(&self.gitleaks_bin, &self.work_root, &texts).await?;
        let left_out = crate::outgoing::summary(&texts, &left);
        let cleaned;
        let r = if left.iter().any(Option::is_some) {
            if let Some(line) = crate::outgoing::log_line("repo-gateway", &r.run_id, &left) {
                eprintln!("{line}");
            }
            let mut copy = r.clone();
            for (i, l) in left.into_iter().enumerate() {
                let Some(l) = l else { continue };
                let body = String::from_utf8_lossy(&l.body).into_owned();
                match i {
                    0 => copy.description = body,
                    n => copy.comments[n - 1] = body,
                }
            }
            // Issue 1226 (F3): the sentence can make a text longer than CodeCommit allows; the texts are fitted, never refused.
            (copy.description, copy.comments) = fit_cleaned(&copy.description, &copy.comments);
            check_pr_text(&copy.title, &copy.description)?;
            for c in &copy.comments {
                check_comment(c)?;
            }
            cleaned = copy;
            &cleaned
        } else {
            r
        };
        let work = scratch(&self.work_root, "push-pr-")?;
        // Issue 470: a run whose history the validator flattened pushes the export it published: one commit whose only parent is the
        // verified target base. Issue 1340: a run whose commits the validator kept pushes the rewritten tip, on the plan's base.
        // Issue 1223: the verified bundle is downloaded once; the probe for an export and the load read the same file.
        let downloaded =
            crate::bundle::download_verified(&self.blobs, &self.bucket, work.path(), &r.run_id)
                .await?;
        let (head, export) = crate::export::delivered_head(
            &self.git,
            &downloaded,
            work.path(),
            &r.run_id,
            &r.head_sha,
        )
        .await?;
        let mut r = r.clone();
        r.head_sha = head;
        // The report of a flattened export is made from its parent, as the packager makes it.
        if let Some(crate::export::Delivered::Flattened(Some(parent))) = export {
            r.risk_base = Some(parent);
        }
        let r = &r;
        let loaded = crate::bundle::load_downloaded(
            &self.git,
            &downloaded,
            work.path(),
            &r.run_id,
            &r.head_sha,
        )
        .await?
        .map_err(|p| DeliveryError::invalid(p.to_string()))?;
        // The check runs the source commit's root buildspec.yml. The committed tree of the head decides, before anything is pushed:
        // a failed lookup is an error and never "no build file" (the machine retries it).
        let has_build_file = self
            .git
            .root_entry(&loaded.repo, &r.head_sha, BUILD_FILE)
            .await?
            .as_ref()
            .is_some_and(is_build_file);
        let remote = self.remotes.remote(&name).await?;
        // A follow-up run decides where its pull request points before anything is pushed; a conflict leaves the repository untouched.
        // Issue 455: the first attempt writes its decision before the push, and a retry reads it instead of deciding again.
        // Issue 1347: every follow-up check reads `r.head_sha`, the head pushed below (for a flattened run the export commit).
        let aim = match &follow {
            Some(f) => Some(
                self.aim_follow_up_once(f, &r.run_id, &r.head_sha, &name, &remote, &loaded.repo)
                    .await?,
            ),
            None => None,
        };
        // Issue 1114: a run that is no follow-up and started from another branch than main aims at that branch while it holds the commit the run
        // started from. Issue 1161: and while the pull request of the earlier run whose branch it is is not merged.
        let base = match &r.aim_base {
            Some(a) if follow.is_none() => Some((
                a,
                self.aim_base(a, earlier_pr.as_deref(), &name, &remote, &loaded.repo)
                    .await?,
            )),
            _ => None,
        };
        let destination_ref = match (&aim, &base) {
            (Some(a), _) => a.destination_ref.as_str(),
            (None, Some((a, BaseAim::Branch))) => a.branch_ref.as_str(),
            _ => DESTINATION_REF,
        };
        // Issue 1259: the description names what the end commit took in when the delivered head is one, read before anything is pushed.
        let description = self.with_end_commit(r, &loaded.repo, follow.as_ref()).await;
        // Issue 1319: the description names what the run kept under `.ham/held-back/`, and the workflow files a pull request that takes
        // them holds; both read from the head before anything is pushed.
        let description = self.with_held_back(r, &loaded.repo, &description).await;
        // Issue 301: then the lockfiles of the head that name the session's package proxy. Issue 762: and the line of the risk report.
        let repo = loaded.repo.as_path();
        let description = self.with_proxy_lockfiles(r, repo, &description).await;
        let description = self
            .with_risk_line(r, repo, work.path(), description)
            .await?;
        // Issue 457: after a squash merge of the earlier pull request the description says that the list repeats its changes; every input is
        // the request's or the aim's, so a retry that reads the same aim writes the same description.
        let description = match (&follow, &aim) {
            (Some(f), Some(a)) => squash_description(
                &description,
                &f.run_id,
                &a.destination_ref,
                a.aim,
                a.landed,
                PR_DESCRIPTION_MAX_CHARS,
            ),
            _ => description,
        };
        // Issue 1430: the push is tried again by the git layer alone (`git_tries`, inside the operation's bound); the throttle wait of
        // issue 1413 tries only CreatePullRequest, so one push has one layer of tries. The push's time, its tries included, still counts as
        // the call's longest try so far: a CreatePullRequest pause is made only when it and twice that time end before the deadline.
        let push_started = self.throttle.now();
        self.git
            .push(&loaded.repo, &remote, &r.head_sha, &hr)
            .await?;
        let push_ms = self.throttle.now().saturating_sub(push_started);
        // Issue 1413: from here on the branch is in the repository; every error says so and keeps its variant.
        let after = async {
            let mut budget = crate::throttle::Budget {
                longest_try_ms: push_ms,
                ..Default::default()
            };
            let at = |step| crate::throttle::Where {
                step,
                run_id: r.run_id.as_str(),
                repository: name.as_str(),
                deadline_ms,
            };
            // One request under one token on every try: CreatePullRequest returns the first request's pull request.
            let new_pr = NewPullRequest {
                repository: name.clone(),
                title: r.title.clone(),
                description,
                source_ref: hr.as_str().into(),
                destination_ref: destination_ref.into(),
                client_request_token: format!("hamh-pr-{}", r.run_id),
            };
            let pr = self
                .throttle
                .run(at(crate::throttle::Step::PullRequest), &mut budget, || {
                    self.codecommit.create_pull_request(&new_pr)
                })
                .await?;
            self.after_pull_request(Opened {
                r,
                name: &name,
                hr: &hr,
                pr,
                destination_ref,
                has_build_file,
                follow: &follow,
                aim: &aim,
                base: &base,
                left_out,
            })
            .await
        };
        after.await.map_err(|e| e.after_push(hr.branch()))
    }

    /// What `push-pr` does once its pull request exists: the check rule, the comments, the notes and the link of a follow-up.
    async fn after_pull_request(&self, o: Opened<'_>) -> Result<PushPrOutput, DeliveryError> {
        let Opened {
            r,
            name,
            hr,
            pr,
            destination_ref,
            has_build_file,
            follow,
            aim,
            base,
            left_out,
        } = o;
        // The body below is the one `push_pr` had before issue 1413 moved it here; its names keep the types they had there.
        let (name, hr) = (name.clone(), hr.clone());
        if pr.source_commit != r.head_sha {
            return Err(DeliveryError::unavailable(format!(
                "pull request {} has source commit {}, not {}",
                pr.pull_request_id, pr.source_commit, r.head_sha
            )));
        }
        // Without a build file no rule is attached: nothing could satisfy it. Nor into another branch than main: the PR check
        // starts only for a pull request into main. A rule that an earlier delivery of this pull request attached (an older gateway, a
        // retry) is never taken away, so it is kept and reported.
        let into_main = destination_ref == DESTINATION_REF;
        let checked =
            (has_build_file && into_main) || self.has_check_rule(&pr.pull_request_id).await?;
        let no_check_note = if has_build_file {
            NOT_MAIN_NOTE
        } else {
            NO_CHECK_NOTE
        };
        let rules: Vec<(&str, String)> = if checked {
            vec![(PRCHECK_RULE, prcheck_rule_content(&self.stage))]
        } else {
            Vec::new()
        };
        for (rule, content) in &rules {
            let made = self
                .codecommit
                .create_approval_rule(&pr.pull_request_id, rule, content)
                .await?;
            if made == Created::Existed {
                let current = self
                    .codecommit
                    .get_pull_request(&pr.pull_request_id)
                    .await?;
                let same = current
                    .approval_rules
                    .iter()
                    .any(|(n, c)| n == rule && same_rule(c, content));
                if !same {
                    return Err(DeliveryError::Refused(format!(
                        "refused: approval rule {rule} on pull request {} differs from the harness rule",
                        pr.pull_request_id
                    )));
                }
            }
        }
        // A pull request with no commits (source and destination commit equal: a run that
        // committed nothing) takes no comment: CodeCommit refuses every one with
        // BeforeCommitIdAndAfterCommitIdAreSameException. The returned commits decide, so a retry that gets the first request's pull
        // request decides the same way.
        let has_commits = pr.source_commit != pr.destination_commit;
        let comments = if has_commits {
            &r.comments[..]
        } else {
            &[][..]
        };
        for (i, content) in comments.iter().enumerate() {
            self.post(&name, &pr, content, format!("hamh-pr-{}-c{i}", r.run_id))
                .await?;
        }
        // Issue 1114: why the pull request of a run started from another branch targets main, with a token of its own.
        let based = base.as_ref().and_then(|(a, aim)| {
            base_note(
                a.branch_ref
                    .strip_prefix("refs/heads/")
                    .unwrap_or(&a.branch_ref),
                &a.sha,
                aim,
            )
        });
        if let (Some(text), true) = (&based, has_commits) {
            check_comment(text)?;
            self.post(&name, &pr, text, format!("hamh-pr-{}-base", r.run_id))
                .await?;
        }
        // The note follows the tables, with a token of its own; like them it needs a pull request with commits.
        let note = usize::from(!checked && has_commits);
        if note == 1 {
            self.post(
                &name,
                &pr,
                no_check_note,
                format!("hamh-pr-{}-nocheck", r.run_id),
            )
            .await?;
        }
        let url = pr_console_url(&name, &pr.pull_request_id);
        let mut old_branch_moved_to = None;
        let follow_up = match (&follow, &aim) {
            (Some(f), Some(a)) => {
                if has_commits {
                    let note = target_note(
                        &f.run_id,
                        f.f.pull_request_url.as_deref(),
                        &a.destination_ref,
                        a.aim,
                        &f.f.head_sha,
                        a.landed,
                    );
                    check_comment(&note)?;
                    self.post(&name, &pr, &note, format!("hamh-pr-{}-follow-up", r.run_id))
                        .await?;
                }
                // Last: the old pull request is the only thing here that is not this run's own. A pair of commits CodeCommit refuses for good never stops the new one;
                // a transient failure fails the whole delivery, which the machine retries (every call above is idempotent).
                // Review of issue 1403: an old pull request whose branch moved after the old run delivered is not closed, and its link says why.
                let moved = a
                    .old_pr
                    .as_ref()
                    .and_then(|old| moved_tip(old, &a.destination_ref, &f.old_ref, &f.f.head_sha));
                let linked = match &a.old_pr {
                    Some(old) => {
                        let content = match moved {
                            Some(tip) => {
                                link_note_moved(&r.run_id, &url, &f.run_id, &f.f.head_sha, tip)
                            }
                            None => link_note(&r.run_id, &url),
                        };
                        self.link_old(&name, old, &r.run_id, &content).await?
                    }
                    None => false,
                };
                // Issue 1403: then the old pull request is closed, so one pull request per line of work stays open.
                let closed = match &a.old_pr {
                    Some(old) => {
                        self.close_old(old, linked, &a.destination_ref, &f.old_ref, &f.f.head_sha)
                            .await?
                    }
                    None => false,
                };
                old_branch_moved_to = moved.map(str::to_string);
                Some(FollowUpOpened {
                    destination_ref: a.destination_ref.clone(),
                    aim: a.aim,
                    old_pull_request_id: a.old_pr.as_ref().map(|p| p.pull_request_id.clone()),
                    old_pull_request_linked: linked,
                    old_pull_request_closed: closed,
                })
            }
            _ => None,
        };
        Ok(PushPrOutput {
            url,
            pull_request_id: pr.pull_request_id,
            revision_id: pr.revision_id,
            source_ref: hr.as_str().into(),
            head_sha: r.head_sha.clone(),
            approval_rules: rules.iter().map(|(n, _)| (*n).to_string()).collect(),
            comments: comments.len() + note + usize::from(based.is_some() && has_commits),
            follow_up,
            old_branch_moved_to,
            left_out,
        })
    }

    /// Issue 1259: the description with the section on what the end commit took in ([`EndCommit`]) after it, when the delivered head is
    /// an end commit (`harness: turn <n>`) with changes on top of the commit below it. The gateway has no record of the session and does
    /// not know the engine's name, so the text says "the engine". The commit below counts as the run's start when it has a start subject or
    /// is (an ancestor of) the head a follow-up continues or the commit of `aimBase`; every input is the request's or the bundle's, so a
    /// retried request opens the pull request with the same description (CodeCommit refuses a retry whose parameters differ). The
    /// description is the request's own, unchanged, when the head is no end commit, when any read fails (logged), when the scan flags the
    /// section or cannot run, and when the section would pass [`PR_DESCRIPTION_MAX_CHARS`]: nothing is guessed and the pull request opens
    /// as before.
    async fn with_end_commit(
        &self,
        r: &PushPrRequest,
        repo: &Path,
        follow: Option<&CheckedFollowUp<'_>>,
    ) -> String {
        let starts: Vec<&str> = [
            follow.map(|f| f.f.head_sha.as_str()),
            r.aim_base.as_ref().map(|a| a.sha.as_str()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let read = EndCommit::read(&self.git, repo, &r.head_sha, &starts);
        let section = match read.await {
            Ok(Some(end)) => end.section("the engine"),
            Ok(None) => return r.description.clone(),
            Err(e) => {
                eprintln!(
                    "repo-gateway: run {}: what the end commit took in was not read, so the description names no file of it: {e}",
                    r.run_id
                );
                return r.description.clone();
            }
        };
        self.with_text(
            r,
            &r.description,
            &section,
            "the section on what the end commit took in",
        )
        .await
    }

    /// Issue 1319: `description` with the sentence on the workflow files the pull request holds or removes (a run with `workflowFiles`) and the
    /// section on what the run kept under `.ham/held-back/` ([`crate::held_back`]) after it. The paths are the engine's names: the added text
    /// is scanned like the description, and text the scan flags, or text that would pass CodeCommit's limit, is left out whole. A read that
    /// fails adds nothing; the delivery goes on.
    async fn with_held_back(&self, r: &PushPrRequest, repo: &Path, description: &str) -> String {
        let mut added: Vec<String> = Vec::new();
        if r.workflow_files {
            let base = r.workflow_base.as_deref().unwrap_or(crate::git::EMPTY_TREE);
            match self.git.diff_tree(repo, base, &r.head_sha).await {
                Ok(changes) => {
                    // Review of issue 1319: the files the pull request holds, and the ones it removes.
                    let workflows = |removed: bool| -> Vec<String> {
                        changes
                            .iter()
                            .filter(|c| {
                                (c.status == 'D') == removed
                                    && crate::validator::protected(&c.path)
                                        == Some(crate::validator::Protected::Workflow)
                            })
                            .map(|c| c.path.clone())
                            .collect()
                    };
                    added.extend(harness_protocol::direct::pull_request_workflows(
                        &workflows(false),
                        &workflows(true),
                    ));
                }
                Err(e) => eprintln!(
                    "repo-gateway: run {}: the workflow files of the pull request were not read, so the description names none: {e}",
                    r.run_id
                ),
            }
        }
        match crate::held_back::HeldBack::read(&self.git, repo, &r.head_sha).await {
            Ok(Some(h)) => added.push(h.section()),
            Ok(None) => {}
            Err(e) => eprintln!(
                "repo-gateway: run {}: the files under {} were not read, so the description names none: {e}",
                r.run_id,
                crate::held_back::FOLDER
            ),
        }
        if added.is_empty() {
            return description.to_string();
        }
        let what = "the text on what the run held back";
        self.with_text(r, description, &added.join("\n\n"), what)
            .await
    }

    /// Issue 301: `description` with the section on the lockfiles of the head that name the session's package proxy
    /// ([`crate::proxy_lockfiles`]) after it. The section is its own text: scanned like the description, and left out alone when the scan
    /// flags it or it would pass CodeCommit's limit, so the sections before it stay. A read that fails adds nothing; the delivery goes on.
    async fn with_proxy_lockfiles(
        &self,
        r: &PushPrRequest,
        repo: &Path,
        description: &str,
    ) -> String {
        let section = match crate::proxy_lockfiles::ProxyLockfiles::read(
            &self.git,
            repo,
            &r.head_sha,
        )
        .await
        {
            Ok(Some(p)) => p.section(),
            Ok(None) => return description.to_string(),
            Err(e) => {
                eprintln!(
                    "repo-gateway: run {}: the lockfiles were not read for the session's package proxy, so the description names none: {e}",
                    r.run_id
                );
                return description.to_string();
            }
        };
        let what = "the section on the lockfiles that name the package proxy";
        self.with_text(r, description, &section, what).await
    }

    /// Issue 762: `description` with the one line of the risk report ([`crate::risk::Report::line`]), made as the packager makes `RISK.md`:
    /// from the same bundle, base, test report and model's record. No report (the policy switches it off, or it cannot be made) is no line.
    /// A read of the bucket that can pass on a retry is the call's error, before the push: a retried request must send the same description.
    async fn with_risk_line(
        &self,
        r: &PushPrRequest,
        repo: &Path,
        work: &Path,
        description: String,
    ) -> Result<String, DeliveryError> {
        let Some(base) = r.risk_base.as_deref() else {
            return Ok(description);
        };
        let report = self.evidence(r, work, crate::packager::TEST_REPORT).await?;
        let report = report.map(std::fs::read).transpose()?;
        let model = self.evidence(r, work, crate::risk_model::RECORD).await?;
        let model = model.map_or(RecordRead::Absent, |f| RecordRead::of_file(&f));
        let made = crate::risk::compute(
            &self.git,
            repo,
            &r.run_id,
            Some(base),
            &r.head_sha,
            report.as_deref(),
            &model,
        );
        Ok(match made.await {
            Ok(Some(report)) => {
                self.with_text(
                    r,
                    &description,
                    &report.line(),
                    "the line on the risk report",
                )
                .await
            }
            Ok(None) => description,
            Err(e) => {
                eprintln!(
                    "repo-gateway: run {}: the risk report was not made, so the description has no line of it: {e}",
                    r.run_id
                );
                description
            }
        })
    }

    /// The run's evidence object `rel` as a file in `work`; `None` when it is not there, for which S3 answers `AccessDenied`: the role may
    /// not list the bucket.
    async fn evidence(
        &self,
        r: &PushPrRequest,
        work: &Path,
        rel: &str,
    ) -> Result<Option<PathBuf>, DeliveryError> {
        let file = work.join(rel.replace('/', "-"));
        let key = format!("runs/{}/{rel}", r.run_id);
        match self.blobs.get_to_file(&key, &file).await {
            Err(DeliveryError::AccessDenied(_)) => Ok(None),
            read => Ok(read?.map(|_| file)),
        }
    }

    /// `description` with `text`, which `what` names in the log, after it. The text can hold the engine's names: it is scanned like the
    /// description, and left out whole when the scan flags it or cannot run, or when it would pass CodeCommit's limit.
    async fn with_text(
        &self,
        r: &PushPrRequest,
        description: &str,
        text: &str,
        what: &str,
    ) -> String {
        let texts = [crate::outgoing::Outgoing::text(
            "pull request description",
            text,
        )];
        let scan = crate::outgoing::leave_out_flagged(&self.gitleaks_bin, &self.work_root, &texts);
        let why = match scan.await {
            Ok(left) if left.iter().any(Option::is_some) => "is flagged by the scan".to_string(),
            Ok(_) => {
                let whole = format!("{description}\n\n{text}");
                if whole.chars().count() <= PR_DESCRIPTION_MAX_CHARS {
                    return whole;
                }
                "would make the description longer than CodeCommit allows".to_string()
            }
            Err(e) => format!("was not scanned ({e})"),
        };
        eprintln!(
            "repo-gateway: run {}: {what} {why}, so the description leaves it out",
            r.run_id
        );
        description.to_string()
    }

    /// Whether the pull request already carries the check rule (`GetPullRequest`).
    async fn has_check_rule(&self, pull_request_id: &str) -> Result<bool, DeliveryError> {
        let current = self.codecommit.get_pull_request(pull_request_id).await?;
        Ok(current
            .approval_rules
            .iter()
            .any(|(n, _)| n == PRCHECK_RULE))
    }

    /// One comment on the new pull request, between its two commits.
    async fn post(
        &self,
        repository: &str,
        pr: &PullRequestInfo,
        content: &str,
        token: String,
    ) -> Result<(), DeliveryError> {
        self.codecommit
            .post_comment(&NewComment {
                repository: repository.to_string(),
                pull_request_id: pr.pull_request_id.clone(),
                before_commit_id: pr.destination_commit.clone(),
                after_commit_id: pr.source_commit.clone(),
                content: content.to_string(),
                client_request_token: token,
            })
            .await
    }

    /// Issue 1527: one comment with the report's result, scanned as every text of the harness's delivery is. CodeCommit refuses a pair of equal
    /// commits, which a merged pull request can report, so such a comment compares with the merge base. The comment has one token whatever it
    /// compares with: CodeCommit's word that the token was used says that an earlier try, whose answer was lost, posted the comment.
    async fn post_report(&self, r: &PostReportRequest) -> Result<Value, DeliveryError> {
        let hr = harness_ref(&r.run_id)?;
        let (name, _) = self.resolve(&r.target).await?;
        let id = r.pull_request_id.as_str();
        let mut pr = self.codecommit.get_pull_request(id).await?;
        if pr.repository != name || pr.source_ref != hr.as_str() {
            return Err(DeliveryError::Refused(format!(
                "refused: pull request {id} is not the run's"
            )));
        }
        let mut comment = r.comment.clone();
        if pr.source_commit != r.head_sha {
            comment.push_str(&format!(
                "\nThe report is of commit {}; the branch has moved since.",
                r.head_sha
            ));
        }
        let texts = [crate::outgoing::Outgoing::text(
            "test report comment",
            &comment,
        )];
        let left =
            crate::outgoing::leave_out_flagged(&self.gitleaks_bin, &self.work_root, &texts).await?;
        if let Some(Some(l)) = left.into_iter().next() {
            comment = String::from_utf8_lossy(&l.body).into_owned();
        }
        check_comment(&comment)?;
        if pr.destination_commit == pr.source_commit {
            pr.destination_commit = pr.merge_base.clone();
        }
        let token = format!("hamh-pr-{}-report", r.run_id);
        match self.post(&name, &pr, &comment, token).await {
            Err(DeliveryError::Invalid(m)) if m.contains("IdempotencyParameterMismatch") => {}
            said => said?,
        }
        Ok(serde_json::json!({ "posted": true }))
    }

    /// Issue 455: where the pull request of a follow-up run points, decided once. The run's record `FOLLOWUP#<runId>` is read first: a
    /// retry takes its destination, aim and landing instead of deciding again from the repository as it is now, so `CreatePullRequest`
    /// is asked for the same pull request under the run's token. A record that names another earlier run, earlier commit, earlier link or
    /// head is refused before anything is pushed. Without a record the facts are read and decided ([`Self::aim_follow_up`]) and the
    /// decision is written with a write that succeeds only when the run has none; a write that fails is returned (`Unavailable`: the
    /// machine retries the delivery), before anything is pushed or opened, and a record another attempt wrote meanwhile is compared and
    /// taken. A conflict writes no record.
    async fn aim_follow_up_once(
        &self,
        f: &CheckedFollowUp<'_>,
        run_id: &str,
        head_sha: &str,
        name: &str,
        remote: &Remote,
        repo: &Path,
    ) -> Result<Aimed, DeliveryError> {
        let mut own = FollowUpIntent {
            run_id: run_id.to_string(),
            old_run_id: f.run_id.clone(),
            recorded_head: f.f.head_sha.clone(),
            old_pull_request_url: f.f.pull_request_url.clone(),
            head_sha: head_sha.to_string(),
            destination_ref: String::new(),
            aim: Aim::OldBranch,
            pr_merged: false,
            in_history: false,
            written_at: rfc3339((self.clock)()),
        };
        let stored = match self.allowlist.follow_up_intent(run_id).await? {
            Some(stored) => stored,
            None => {
                let aimed = self.aim_follow_up(f, head_sha, name, remote, repo).await?;
                own.destination_ref = aimed.destination_ref.clone();
                own.aim = aimed.aim;
                own.pr_merged = aimed.landed.pr_merged;
                own.in_history = aimed.landed.in_history;
                match self.allowlist.put_follow_up_intent(&own).await? {
                    None => return Ok(aimed),
                    Some(stored) => stored,
                }
            }
        };
        if let Some((member, recorded, requested)) = stored.differs_from(&own) {
            return Err(DeliveryError::Refused(intent_mismatch(
                run_id, member, &recorded, &requested,
            )));
        }
        let is_branch = stored
            .destination_ref
            .strip_prefix("refs/heads/")
            .and_then(|b| normalize_base_ref(b).ok())
            .is_some_and(|n| n == stored.destination_ref);
        if !is_branch {
            return Err(DeliveryError::Refused(intent_mismatch(
                run_id,
                "destinationRef",
                &stored.destination_ref,
                "a branch",
            )));
        }
        // The branch the first attempt chose can be gone by now (deleted by the user): `CreatePullRequest` would answer that as a missing
        // reference, which is retried until the machine gives up. It is the conflict the first attempt would have reported.
        let Some(tip) = self
            .git
            .ls_remote(repo, remote, &stored.destination_ref)
            .await?
        else {
            return Err(DeliveryError::Refused(intent_destination_gone(
                run_id,
                &stored.destination_ref,
            )));
        };
        // A pull request stacked on the earlier run's branch lists its changes from the recorded commit, so the branch must still hold it:
        // a push between the attempts is the moved-branch conflict of a first attempt. A pull request the first attempt
        // may already have opened stays open, and the words say so. Issue 457: a moved tip that lies between the recorded commit and this
        // run's head (the recorded commit is in its history, and it is in the history of this run's head: a fast-forward merge of the first
        // attempt's pull request, or a push of part of this run) holds nothing but the recorded commit and this run's work, so the retry goes
        // on. Any other tip is the conflict, also one reset to a commit before the recorded one. Issue 1403: only a record aimed at the
        // earlier run's branch itself (written by an older gateway) lists its changes from the recorded commit; one aimed at the
        // destination of the line lists them from that branch, which a push to the earlier run's branch does not change.
        if stored.aim == Aim::OldBranch
            && stored.destination_ref == f.old_ref.as_str()
            && tip != stored.recorded_head
            && !self
                .tip_on_this_head(
                    repo,
                    remote,
                    &stored.destination_ref,
                    &tip,
                    &stored.recorded_head,
                    head_sha,
                )
                .await?
        {
            return Err(DeliveryError::Refused(retry_moved_branch_conflict(
                &stored.old_run_id,
                &stored.recorded_head,
                &tip,
            )));
        }
        let old_pr = self.old_pull_request(f, head_sha, name, repo).await?;
        Ok(Aimed {
            destination_ref: stored.destination_ref.clone(),
            aim: stored.aim,
            old_pr,
            landed: stored.landed(),
        })
    }

    /// Issue 457: whether the moved tip `tip` of `destination_ref` lies between `recorded_head`, the earlier run's commit the record names,
    /// and `head_sha`, the head this run delivers: `recorded_head` is in the history of `tip`, and `tip` is in the history of `head_sha`. The
    /// branch is fetched first, so the tip is a commit of `repo`; a tip that is not there after the fetch is not between them.
    async fn tip_on_this_head(
        &self,
        repo: &Path,
        remote: &Remote,
        destination_ref: &str,
        tip: &str,
        recorded_head: &str,
        head_sha: &str,
    ) -> Result<bool, DeliveryError> {
        let refspec = format!("+{destination_ref}:refs/hamh/follow-up-moved");
        self.git.fetch(repo, remote, &[refspec.as_str()]).await?;
        Ok(self.git.rev_parse(repo, tip).await?.is_some()
            && self.git.rev_parse(repo, recorded_head).await?.is_some()
            && self.git.is_ancestor(repo, recorded_head, tip).await?
            && self.git.is_ancestor(repo, tip, head_sha).await?)
    }

    /// The checks of a follow-up's earlier run that every attempt makes: the recorded commit is in the history of `head_sha`, the head being
    /// delivered (issue 1347: for a flattened run the export commit `push_pr` pushes, never the request's own head, which the verified
    /// bundle does not hold), and the earlier pull request, when there is one, is that run's in this repository (read with `GetPullRequest`).
    async fn old_pull_request(
        &self,
        f: &CheckedFollowUp<'_>,
        head_sha: &str,
        name: &str,
        repo: &Path,
    ) -> Result<Option<PullRequestInfo>, DeliveryError> {
        // The changes of the new pull request are listed since the recorded commit, so that commit must be in the history of the head being delivered.
        let recorded = self.git.rev_parse(repo, &f.f.head_sha).await?;
        let descends = match recorded {
            Some(_) => self.git.is_ancestor(repo, &f.f.head_sha, head_sha).await?,
            None => false,
        };
        if !descends {
            return Err(DeliveryError::invalid(format!(
                "followUp.headSha {} is not in the history of the head {} being delivered",
                short_sha(&f.f.head_sha),
                short_sha(head_sha)
            )));
        }
        match &f.old_pr_id {
            Some(id) => {
                let info = self.codecommit.get_pull_request(id).await?;
                // `GetPullRequest` takes only an id, and ids are shared by every repository of the account.
                if info.repository != name || info.source_ref != f.old_ref.as_str() {
                    return Err(DeliveryError::invalid(format!(
                        "pull request {id} is not the pull request of run {} in cc:{name} (it is {} of {})",
                        f.run_id, info.source_ref, info.repository
                    )));
                }
                Ok(Some(info))
            }
            None => Ok(None),
        }
    }

    /// Where the pull request of a follow-up run points: the facts are read from the repository and from the old run's pull
    /// request, `follow_up::decide` chooses, and a conflict is a `Refused` that the run reports as "pull request not opened".
    async fn aim_follow_up(
        &self,
        f: &CheckedFollowUp<'_>,
        head_sha: &str,
        name: &str,
        remote: &Remote,
        repo: &Path,
    ) -> Result<Aimed, DeliveryError> {
        let old_pr = self.old_pull_request(f, head_sha, name, repo).await?;
        let destination_ref = match &old_pr {
            Some(p) => {
                // A destination read back from AWS is a branch of this repository before it is used as a ref.
                let is_branch = p
                    .destination_ref
                    .strip_prefix("refs/heads/")
                    .and_then(|b| normalize_base_ref(b).ok())
                    .is_some_and(|n| n == p.destination_ref);
                if !is_branch {
                    return Err(DeliveryError::invalid(format!(
                        "pull request {} has the destination {:?}, which is not a branch",
                        p.pull_request_id, p.destination_ref
                    )));
                }
                p.destination_ref.clone()
            }
            None => DESTINATION_REF.to_string(),
        };
        let old_tip = self.git.ls_remote(repo, remote, f.old_ref.as_str()).await?;
        let destination_tip = self.git.ls_remote(repo, remote, &destination_ref).await?;
        // Work that reached the destination by git alone (a merge outside the pull request) counts as merged as well.
        let merged_in_git = match &destination_tip {
            Some(tip) => {
                let refspec = format!("+{destination_ref}:refs/hamh/follow-up-destination");
                self.git.fetch(repo, remote, &[refspec.as_str()]).await?;
                self.git.rev_parse(repo, &f.f.head_sha).await?.is_some()
                    && self.git.is_ancestor(repo, &f.f.head_sha, tip).await?
            }
            None => false,
        };
        let merged = merged_in_git || old_pr.as_ref().is_some_and(|p| p.merged);
        let plan = decide(&Facts {
            old_run: &f.run_id,
            recorded_head: &f.f.head_sha,
            old_branch_tip: old_tip.as_deref(),
            destination_ref: &destination_ref,
            destination_tip: destination_tip.as_deref(),
            merged,
        });
        // Issue 1403: an unmerged earlier run whose own pull request an older gateway stacked on `harness/<X>` is walked to the first
        // destination of the line that is not a run's branch; when the branch the walk ends on is gone, the pull request stacks on the
        // earlier run's branch, as before. Merged and deleted earlier work keeps the destination of the earlier pull request.
        let plan = match plan {
            Plan::Open {
                destination_ref: d,
                aim: Aim::OldBranch,
            } if destination_ref.starts_with(HARNESS_REF_PREFIX) => {
                let walked = self
                    .walk_destination(&f.run_id, &destination_ref, name)
                    .await?;
                let destination_ref = if walked == destination_ref {
                    d
                } else if self.git.ls_remote(repo, remote, &walked).await?.is_some() {
                    walked
                } else {
                    f.old_ref.as_str().to_string()
                };
                Plan::Open {
                    destination_ref,
                    aim: Aim::OldBranch,
                }
            }
            other => other,
        };
        match plan {
            Plan::Open {
                destination_ref,
                aim,
            } => Ok(Aimed {
                destination_ref,
                aim,
                landed: Landed {
                    pr_merged: old_pr.as_ref().is_some_and(|p| p.merged),
                    in_history: merged_in_git,
                },
                old_pr,
            }),
            Plan::Conflict(message) => Err(DeliveryError::Refused(message)),
        }
    }

    /// Issue 1114: where the pull request of a run started from `a` points. The branch's tip is read from the repository; when it exists it is
    /// fetched, and the branch is aimed at only when it still holds the commit the run started from. Issue 1161: and only while the pull
    /// request of the earlier run whose branch it is (`earlier_pr`, the id from `aimBase.pullRequestUrl`) is not merged: once it is, a pull
    /// request into the branch would merge into a branch whose work is in main, so it targets main. A squash merge leaves the branch where it
    /// was and reports the merge only on the pull request, which `GetPullRequest` reads; it is checked to be that branch's in this repository.
    async fn aim_base(
        &self,
        a: &AimBase,
        earlier_pr: Option<&str>,
        name: &str,
        remote: &Remote,
        repo: &Path,
    ) -> Result<BaseAim, DeliveryError> {
        let Some(tip) = self.git.ls_remote(repo, remote, &a.branch_ref).await? else {
            return Ok(BaseAim::Gone);
        };
        let refspec = format!("+{}:refs/hamh/base-destination", a.branch_ref);
        self.git.fetch(repo, remote, &[refspec.as_str()]).await?;
        let holds = self.git.rev_parse(repo, &a.sha).await?.is_some()
            && self.git.is_ancestor(repo, &a.sha, &tip).await?;
        if !holds {
            return Ok(BaseAim::Rewritten);
        }
        if let (Some(id), Some(url)) = (earlier_pr, &a.pull_request_url) {
            let info = self.codecommit.get_pull_request(id).await?;
            // `GetPullRequest` takes only an id, and ids are shared by every repository of the account.
            if info.repository != name || info.source_ref != a.branch_ref {
                return Err(DeliveryError::invalid(format!(
                    "pull request {id} is not the pull request of {} in cc:{name} (it is {} of {})",
                    a.branch_ref, info.source_ref, info.repository
                )));
            }
            if info.merged {
                let in_main = match self.git.ls_remote(repo, remote, DESTINATION_REF).await? {
                    Some(main_tip) => {
                        let refspec = format!("+{DESTINATION_REF}:refs/hamh/main");
                        self.git.fetch(repo, remote, &[refspec.as_str()]).await?;
                        self.git.is_ancestor(repo, &a.sha, &main_tip).await?
                    }
                    None => false,
                };
                return Ok(BaseAim::Merged {
                    url: url.clone(),
                    squash: !in_main,
                });
            }
        }
        Ok(BaseAim::Branch)
    }

    /// Issue 1403: the destination of a line of work whose pull requests an older gateway stacked, starting at `dest`, the destination
    /// `refs/heads/harness/<X>` of run `run`'s pull request. Run `run`'s follow-up record `FOLLOWUP#<run>` names its earlier run X and
    /// the link of X's pull request; that pull request is read (`GetPullRequest`), checked to be X's in this repository, and its
    /// destination taken, until a destination is no run's branch. The walk stops on a record or link that is missing or names another
    /// run, on a pull request of another repository or source, on a run seen before and on a destination that is no branch, and then
    /// keeps the last `harness/` destination reached. A failed read is returned (`Unavailable`: the machine retries the delivery).
    async fn walk_destination(
        &self,
        run: &str,
        dest: &str,
        name: &str,
    ) -> Result<String, DeliveryError> {
        let mut seen = vec![run.to_string()];
        let mut run = run.to_string();
        let mut dest = dest.to_string();
        while let Some(x) = dest.strip_prefix(HARNESS_REF_PREFIX).map(str::to_string) {
            if seen.contains(&x) {
                break;
            }
            let Some(record) = self.allowlist.follow_up_intent(&run).await? else {
                break;
            };
            let id = match (&record.old_pull_request_url, record.old_run_id == x) {
                (Some(url), true) => pull_request_id_in(url, name),
                _ => None,
            };
            let Some(id) = id else {
                break;
            };
            let info = self.codecommit.get_pull_request(&id).await?;
            let is_branch = info
                .destination_ref
                .strip_prefix("refs/heads/")
                .and_then(|b| normalize_base_ref(b).ok())
                .is_some_and(|n| n == info.destination_ref);
            if info.repository != name
                || info.source_ref != format!("{HARNESS_REF_PREFIX}{x}")
                || !is_branch
            {
                break;
            }
            seen.push(x.clone());
            run = x;
            dest = info.destination_ref;
        }
        Ok(dest)
    }

    /// Issue 1403: closes the old pull request `old` (`UpdatePullRequestStatus`, `CLOSED`) after the new pull request linked to it, when the
    /// new pull request does not merge into the old run's branch (`destination_ref` is not `old_ref`), `old` read OPEN and, review of issue
    /// 1403, its source commit is `recorded_head`, the commit the old run delivered ([`moved_tip`]); a read that reports no source
    /// commit closes nothing either. `true` when it closed. A close CodeCommit refuses for good (`Invalid`: closed or merged meanwhile)
    /// is `false`; a transient failure is returned.
    async fn close_old(
        &self,
        old: &PullRequestInfo,
        linked: bool,
        destination_ref: &str,
        old_ref: &HarnessRef,
        recorded_head: &str,
    ) -> Result<bool, DeliveryError> {
        if !linked
            || !old.open
            || destination_ref == old_ref.as_str()
            || old.source_commit != recorded_head
        {
            return Ok(false);
        }
        match self
            .codecommit
            .close_pull_request(&old.pull_request_id)
            .await
        {
            Ok(()) => Ok(true),
            Err(DeliveryError::Invalid(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// A comment on the old pull request that links to the new one (`content`, [`link_note`] or [`link_note_moved`]). CodeCommit takes a
    /// comment only between two different commits, so the
    /// pair is the destination commit and the source commit, else the merge base and the source commit; a pair CodeCommit refuses for good
    /// (`Invalid`) is followed by the next, and `false` means no pair took it. A transient failure is returned, so the whole delivery is retried.
    async fn link_old(
        &self,
        name: &str,
        old: &PullRequestInfo,
        new_run: &str,
        content: &str,
    ) -> Result<bool, DeliveryError> {
        let content = content.to_string();
        check_comment(&content)?;
        // CreatePullRequest's destination commit is the pair the harness has proven on new pull requests; the merge base is the fallback (a merged
        // pull request can report a destination commit equal to its source commit). Each pair has its own token, so a pair CodeCommit takes is
        // asked again with the same arguments on a retry and one it refused for good does not poison the next.
        for (before, token) in [
            (&old.destination_commit, format!("hamh-pr-{new_run}-link")),
            (&old.merge_base, format!("hamh-pr-{new_run}-link-mb")),
        ] {
            if before.is_empty() || old.source_commit.is_empty() || *before == old.source_commit {
                continue;
            }
            let sent = self
                .codecommit
                .post_comment(&NewComment {
                    repository: name.to_string(),
                    pull_request_id: old.pull_request_id.clone(),
                    before_commit_id: before.clone(),
                    after_commit_id: old.source_commit.clone(),
                    content: content.clone(),
                    client_request_token: token,
                })
                .await;
            match sent {
                Ok(()) => return Ok(true),
                Err(DeliveryError::Invalid(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// Review of issue 1403: the source commit of the old pull request `old` when it is not `recorded_head`, the commit the old run delivered,
/// and `old` would otherwise be closed (it reads OPEN and the new pull request does not target `old_ref`). CodeCommit moves the source
/// commit of an open pull request with each push to its branch (API reference, PullRequestTarget), so another commit there means commits
/// were pushed after the old run delivered. The new pull request does not list them and a closed pull request cannot be reopened, so the
/// old one stays open. `None` otherwise, also when the read reports no source commit.
fn moved_tip<'a>(
    old: &'a PullRequestInfo,
    destination_ref: &str,
    old_ref: &HarnessRef,
    recorded_head: &str,
) -> Option<&'a str> {
    (old.open
        && !old.source_commit.is_empty()
        && destination_ref != old_ref.as_str()
        && old.source_commit != recorded_head)
        .then_some(old.source_commit.as_str())
}

/// A follow-up member whose own fields are right, before anything is read. It holds no head of this run: the checks that compare the
/// earlier commit with this run's head take the head `push_pr` delivers, which for a flattened run is the export commit (issue 1347).
struct CheckedFollowUp<'a> {
    f: &'a FollowUp,
    run_id: String,
    old_ref: HarnessRef,
    old_pr_id: Option<String>,
}

impl<'a> CheckedFollowUp<'a> {
    fn new(r: &PushPrRequest, f: &'a FollowUp, names: &RepoNames) -> Result<Self, DeliveryError> {
        let old_ref = harness_ref(&f.run_id)?;
        if f.run_id == r.run_id {
            return Err(DeliveryError::invalid(
                "followUp names the run itself; a follow-up continues an earlier run",
            ));
        }
        check_head_sha(&f.head_sha)?;
        let old_pr_id = match &f.pull_request_url {
            None => None,
            Some(url) => {
                let name = codecommit_name_in(&r.target, names)?;
                Some(pull_request_id_in(url, name).ok_or_else(|| {
                    DeliveryError::invalid(format!(
                        "followUp.pullRequestUrl is not the link of a pull request in cc:{name}"
                    ))
                })?)
            }
        };
        Ok(Self {
            f,
            run_id: f.run_id.clone(),
            old_ref,
            old_pr_id,
        })
    }
}

/// Issue 1413: what `push-pr` hands to the part that follows its pull request.
struct Opened<'a> {
    r: &'a PushPrRequest,
    name: &'a String,
    hr: &'a HarnessRef,
    pr: PullRequestInfo,
    destination_ref: &'a str,
    has_build_file: bool,
    follow: &'a Option<CheckedFollowUp<'a>>,
    aim: &'a Option<Aimed>,
    base: &'a Option<(&'a AimBase, BaseAim)>,
    left_out: Option<crate::outgoing::LeftOutSummary>,
}

/// What `aim_follow_up` decided.
struct Aimed {
    destination_ref: String,
    aim: Aim,
    old_pr: Option<PullRequestInfo>,
    landed: Landed,
}
