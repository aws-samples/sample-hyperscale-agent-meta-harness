//! `bundle-validator`.
//! It loads the verified bundle and returns pass or fail
//! with every violation:
//!
//! 0. With `sourceBundleUri` (a worker turn bundle in the harness bucket, full history, holding
//!    `headSha`), the validator first writes the verified bundle itself: a full-history bundle of
//!    `refs/heads/harness/<runId>` at `headSha` at `runs/<runId>/deliverable/verified.bundle`, with
//!    its SHA-256 metadata. A source that is missing, does not verify or lacks the head is a
//!    `bundle` violation and nothing is written. A source whose header names commits it needs (a saved copy of the work that
//!    leaves out what the run's base holds) is read after the bundle the run started from, `runs/<runId>/input/repo.bundle`; a base
//!    that is not there or does not verify is a `bundle` violation too.
//! 1. `bundle`, `branch`: the bundle verifies and holds `refs/heads/harness/<runId>` at `headSha`.
//! 2. `history`: `baseSha` is in the bundle and an ancestor of the head (absent base: empty tree).
//! 3. Per changed path of `base..head` (renames as delete plus add), in git's path order:
//!    a protected path fails (`workflow-file`, `buildspec`, `engine-config`); else the path must
//!    match the allowed globs, the last matching glob deciding and `!` negating (`path-glob`).
//!    A workflow file and the root build specification are protected for a repository; with the request's `target` set to `zip`
//!    such a change is held to the globs like any other path and, when the head holds the file, reported under `findings`.
//!    Issue 864: then the files the head holds under `.ham/held-back/` are reported under `findings` (`held-back`), never as a violation:
//!    at most `held_back::MOST_NAMES` with their paths, then one row without a path that counts the rest.
//! 4. `bundle-size`, `file-size`: the bundle and each added or modified blob within the limits.
//! 5. `secret`: gitleaks over the commits of `base..head` with the harness's rules file (`harness_protocol::secret_scan`: the default
//!    rules plus allowlists for API operation names and pagination cursors, for the generic rule only; issue 1342), `gitleaks:allow`
//!    comments ignored, and no repository-supplied config; findings carry rule, file, line and
//!    commit, never the secret.
//! 6. `third-party-copy`: a file the run delivers, or a blob anywhere in the history `base..head`, that
//!    equals a file the run stored through the research route (see [`crate::third_party`]). With the request's `thirdParty` set to
//!    `allow` the same findings are reported under `findings` and do not fail the validation.
//!
//! `engineConfig`: `all`, the default, protects every engine-configuration path; a direct run sends
//! `executable-only`, which protects only what an engine would execute (hooks, plugins, agents), because Cline writes
//! `.clinerules/*.md` and `.cline/rules/*.md` as ordinary project notes and a finished run must not be discarded for one.
//!
//! `target`: `pull-request`, the default, or `zip`. A git host runs a workflow file and the pull request check runs the root
//! `buildspec.yml`, so a delivery to a repository refuses a change to either. Nothing runs a zip, so a run that delivers a zip alone
//! delivers such a file, and the answer names it under `findings`. A request without the member is a pull request: that is what a caller
//! of an earlier release sends. The engine's executable configuration is refused for both, because a follow-up run starts an engine in
//! the delivered tree. The findings are what this run changed, not a list of every such file in the zip.
//!
//! `workflowFiles` (issue 1319): `true` lets a delivery to a repository take a change under `.github/workflows/`, reported under `findings`
//! as a zip reports it; the root `buildspec.yml` stays refused. Without it the refusal of a workflow file names the setting
//! ([`WORKFLOW_SETTING_WORDS`]) before its last words, which still end with the kind of change. The rules match `.github/workflows/` at the root of the tree only, so a copy the engine keeps under
//! `.ham/held-back/` is an ordinary path. Issue 864: the files the head holds below that folder are reported under `findings` with the rule
//! `held-back`, in path order after the findings of the changes, as information: it never fails a validation, and its detail says where
//! the delivery keeps them (the delivered branch, or the zip). At most `held_back::MOST_NAMES` rows name a path; one more row without a path
//! opens its detail with the exact count of the rest, so the answer stays small in the run machine's state. A head without the folder adds
//! nothing.

use crate::bundle::load_verified;
use crate::checks::{check_head_sha, harness_ref, run_object_key};
use crate::error::DeliveryError;
use crate::files::{scratch, sha256_file};
use crate::git::{Change, EMPTY_TREE, Git, Remote, TreeEntry};
use crate::glob::glob_match;
use crate::ports::{Blobs, PutMeta};
use crate::third_party;
use harness_protocol::common::is_ulid;
use harness_protocol::direct::REPOSITORY_REFUSES;
use harness_protocol::secret_scan::{RULES_FILE_NAME, RULES_TOML};
use harness_protocol::store::s3::{repo_bundle_key, verified_bundle_key};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Size limits. A file: 2 GB, the most CodeCommit takes over git. A bundle: 2 GiB, so the
/// bundle, its unpacked copy and the zip fit the 10,240 MB Lambda ephemeral storage; a file in a run that stays in S3 is bound by that alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_bundle_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_file_bytes: 2_000_000_000,
            max_bundle_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidateRequest {
    pub run_id: String,
    /// `None` for an empty base.
    #[serde(default)]
    pub base_sha: Option<String>,
    pub head_sha: String,
    /// The union of the run's task write globs.
    pub allowed_globs: Vec<String>,
    #[serde(default)]
    pub limits: Limits,
    /// A worker turn bundle to build the verified bundle from (`s3://<harness bucket>/runs/<runId>/...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bundle_uri: Option<String>,
    /// The version of the source bundle that agentd wrote (S3 version id). With it the validator reads that version and no other; a
    /// version that does not exist fails the bundle rule. Absent for a source the run's record names no version for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bundle_version_id: Option<String>,
    /// The lowercase hex SHA-256 of the source bundle as agentd wrote it. The validator hashes what it downloaded and refuses a bundle
    /// whose digest differs, so a source with no version id is held to the same bytes. Required when a version id is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bundle_sha256: Option<String>,
    /// Which engine-configuration paths are protected; the default (`all`) is left off the wire.
    #[serde(default, skip_serializing_if = "EngineConfigMode::is_all")]
    pub engine_config: EngineConfigMode,
    /// What a delivered copy of a stored third-party file does; the default (`block`) is left off the wire.
    #[serde(default, skip_serializing_if = "ThirdPartyMode::is_block")]
    pub third_party: ThirdPartyMode,
    /// What the run delivers to; the default (`pull-request`) is left off the wire. A request without the member keeps the
    /// repository rules: it is what a caller of an earlier release sends.
    #[serde(default, skip_serializing_if = "DeliveryTarget::is_pull_request")]
    pub target: DeliveryTarget,
    /// The runs this run continues whose commits are in the judged range (`baseSha..headSha`), the nearest first; empty and off
    /// the wire for a run judged from its own base. The copy rule reads the items these runs stored as well as the run's own: a
    /// follow-up of a run that was not delivered is judged with that run's commits and inherits none of its stored items. At most
    /// [`MAX_SOURCE_RUNS`] run ids. A request without the member reads the run's own items alone, which is what a caller of an earlier
    /// release sends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_run_ids: Vec<String>,
    /// Issue 470 (design record 0280): `true` once the run's repair attempt has ended. The validator then builds the export itself from
    /// the final tree (`crate::export`), judges exactly that export and publishes it only when it passed. `false`, the default, is left
    /// off the wire: the history `base..head` is judged and delivered as it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flatten: bool,
    /// Issue 1319: `true` lets a delivery to a repository take a change under `.github/workflows/`: it is held to the globs like any other
    /// path and, when the head holds the file, reported under `findings`, as a zip reports it. The root `buildspec.yml` stays refused (the
    /// pull request check runs it). run-session writes it when the stored request holds `deliveryWorkflowFiles: true`; `false`, the default,
    /// is left off the wire, and the refusal of such a change then names the setting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workflow_files: bool,
}

/// What [`Validator::judge`] found over one range.
pub(crate) struct Judged {
    pub changes: Vec<Change>,
    pub violations: Vec<Violation>,
    pub findings: Vec<Violation>,
    pub secret_findings: Vec<Finding>,
    /// Issue 1340: each secret finding with where its match is, in the scanner's order (the findings as scanned, before `name_as`).
    pub spans: Vec<SpanFinding>,
    /// Issue 1340: the wall time of the secret scan, in milliseconds.
    pub scan_ms: u64,
}

/// The most runs `ValidateRequest.sourceRunIds` may name. run-session follows a chain of follow-up runs this far back and judges
/// a longer chain from the empty tree (`run_session::plan_delivery::MAX_SOURCE_RUNS`, held equal by a test there).
pub const MAX_SOURCE_RUNS: usize = 32;

/// What the validator does with a delivered file that equals a file the run stored through the research route: the one type of
/// `harness_protocol::research` (the start request's `thirdParty` member carries the same words).
pub use harness_protocol::research::ThirdPartyMode;

/// How much of the engine-configuration tree a change may not touch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineConfigMode {
    /// All of `.cline/**`, `.clinerules/**`, `opencode.json` and `.opencode/**`.
    #[default]
    All,
    /// Only what an engine would execute: `.cline/hooks/`, `.cline/plugins/`, `.cline/agents/`, `.clinerules/hooks/`,
    /// `opencode.json` and `.opencode/`. Rule files such as `.clinerules/*.md` are ordinary project files.
    ExecutableOnly,
}

impl EngineConfigMode {
    pub fn is_all(&self) -> bool {
        *self == EngineConfigMode::All
    }
}

/// What a run delivers to. The two path rules that protect a repository (a workflow file, the root build specification) hold for a
/// pull request and not for a zip, which nothing runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeliveryTarget {
    /// A pull request in a repository, with the zip beside it. Also every request that names no target.
    #[default]
    PullRequest,
    /// A zip alone (a run with the zip target).
    Zip,
}

impl DeliveryTarget {
    pub fn is_pull_request(&self) -> bool {
        *self == DeliveryTarget::PullRequest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rule {
    Bundle,
    Branch,
    History,
    WorkflowFile,
    Buildspec,
    EngineConfig,
    PathGlob,
    BundleSize,
    FileSize,
    Secret,
    ThirdPartyCopy,
    /// Issue 864: a file the head holds under `.ham/held-back/` (`crate::held_back::FOLDER`), reported under `findings` as information;
    /// never a violation. A row without a path counts the files past `crate::held_back::MOST_NAMES`.
    HeldBack,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Violation {
    pub rule: Rule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidateOutput {
    pub pass: bool,
    pub run_id: String,
    pub base_sha: Option<String>,
    pub head_sha: String,
    pub changed_files: u64,
    pub violations: Vec<Violation>,
    /// What the validator found and let through because the request allowed it: a workflow file or the root build specification that a
    /// zip holds, then the files the head holds under `.ham/held-back/`,
    /// then the third-party copies
    /// of `thirdParty: allow`; empty and off the wire otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Violation>,
    /// Issue 470: each finding of the `secret` rule, typed (rule id, path, start line, full commit id), in the scanner's order; the
    /// `secret` violations say the same in words. Never the matched text, the line or a fingerprint. Empty and off the wire otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_findings: Vec<Finding>,
    /// Issue 470: the flattened export the validator built, judged and published; present only when it passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<crate::export::ExportRecord>,
    /// The verified bundle that was validated (the one `push-pr` and `packager` read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_bundle_uri: Option<String>,
}

/// Paths no agent may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protected {
    /// `.github/workflows/**`: GitHub Actions on the production path.
    Workflow,
    /// The root `buildspec.yml` the PR check runs.
    Buildspec,
    /// `.cline/**`, `.clinerules/**`, `opencode.json`, `.opencode/**`.
    EngineConfig,
}

pub fn protected(path: &str) -> Option<Protected> {
    protected_in(EngineConfigMode::All, path)
}

/// [`protected`] for a request's `engineConfig` mode. Workflow files and the PR-check buildspec are protected in both. Their two paths
/// come from the one list [`REPOSITORY_REFUSES`], which the worker's words to the engine and the default rules name too: every
/// path under the folder, and the file at the root.
pub fn protected_in(mode: EngineConfigMode, path: &str) -> Option<Protected> {
    let [workflows, buildspec] = REPOSITORY_REFUSES;
    if path.starts_with(workflows) {
        Some(Protected::Workflow)
    } else if path == buildspec {
        Some(Protected::Buildspec)
    } else if engine_config_path(mode, path) {
        Some(Protected::EngineConfig)
    } else {
        None
    }
}

fn engine_config_path(mode: EngineConfigMode, path: &str) -> bool {
    match mode {
        EngineConfigMode::All => {
            path.starts_with(".cline/")
                || path.starts_with(".clinerules/")
                || path == "opencode.json"
                || path == "opencode.jsonc"
                || path.starts_with(".opencode/")
        }
        EngineConfigMode::ExecutableOnly => {
            path.starts_with(".cline/hooks/")
                || path.starts_with(".cline/plugins/")
                || path.starts_with(".cline/agents/")
                || path.starts_with(".clinerules/hooks/")
                || path == "opencode.json"
                || path == "opencode.jsonc"
                || path.starts_with(".opencode/")
        }
    }
}

/// The last glob that matches decides; `!glob` excludes; no glob allows nothing.
pub fn path_allowed(globs: &[String], path: &str) -> bool {
    let mut allowed = false;
    for g in globs {
        match g.strip_prefix('!') {
            Some(neg) if glob_match(neg, path) => allowed = false,
            Some(_) => {}
            None if glob_match(g, path) => allowed = true,
            None => {}
        }
    }
    allowed
}

fn violation(rule: Rule, path: Option<&str>, detail: String) -> Violation {
    Violation {
        rule,
        path: path.map(str::to_string),
        detail,
    }
}

/// The per-path rules (3 and the file half of 4) over a diff and the head tree.
pub fn evaluate(
    changes: &[Change],
    tree: &BTreeMap<String, TreeEntry>,
    globs: &[String],
    limits: &Limits,
) -> Vec<Violation> {
    evaluate_in(EngineConfigMode::All, changes, tree, globs, limits)
}

/// [`evaluate`] with the request's `engineConfig` mode: the rules of a pull request target.
pub fn evaluate_in(
    mode: EngineConfigMode,
    changes: &[Change],
    tree: &BTreeMap<String, TreeEntry>,
    globs: &[String],
    limits: &Limits,
) -> Vec<Violation> {
    evaluate_for(
        DeliveryTarget::PullRequest,
        mode,
        changes,
        tree,
        globs,
        limits,
    )
    .violations
}

/// What the per-path rules found: what fails the delivery, and what was let through and is reported.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evaluated {
    pub violations: Vec<Violation>,
    pub findings: Vec<Violation>,
}

/// The per-path rules for a delivery to `target`. A pull request refuses a change to a workflow file and to the root build
/// specification; a zip takes it like any other path (the globs still decide) and, when the head holds the file, reports it. The
/// engine's configuration is refused for both. A pull request that takes workflow files is [`evaluate_with`] (issue 1319).
pub fn evaluate_for(
    target: DeliveryTarget,
    mode: EngineConfigMode,
    changes: &[Change],
    tree: &BTreeMap<String, TreeEntry>,
    globs: &[String],
    limits: &Limits,
) -> Evaluated {
    evaluate_with(target, false, mode, changes, tree, globs, limits)
}

/// The setting that lets a delivery to a repository take files under `.github/workflows/` (issue 1319): the one text of the protocol, which
/// the refusal of a workflow file says before its last words, so the blocked reason that quotes the refusal names it.
pub use harness_protocol::direct::WORKFLOW_SETTING_WORDS;

/// [`evaluate_for`] with the request's `workflowFiles` (issue 1319): `true` lets a delivery to a repository take a change under
/// `.github/workflows/` as a zip takes it (the globs decide, and a file the head holds is reported). The root build specification stays
/// refused for a repository, and the engine's configuration for both.
#[allow(clippy::too_many_arguments)] // the request's two delivery facts and the judged range are named by the caller; a struct would only rename them
pub fn evaluate_with(
    target: DeliveryTarget,
    workflow_files: bool,
    mode: EngineConfigMode,
    changes: &[Change],
    tree: &BTreeMap<String, TreeEntry>,
    globs: &[String],
    limits: &Limits,
) -> Evaluated {
    let mut found = Evaluated::default();
    let out = &mut found.violations;
    for c in changes {
        let p = c.path.as_str();
        let at_head = tree.get(p);
        let kind = protected_in(mode, p);
        // Nothing runs a zip: the two rules that protect a repository do not refuse it. Issue 1319: a repository run with `workflowFiles`
        // takes a workflow file too; the root build specification stays refused, because the pull request check runs it.
        let zip_takes_it = target == DeliveryTarget::Zip
            && matches!(kind, Some(Protected::Workflow | Protected::Buildspec));
        let pull_request_takes_it = target == DeliveryTarget::PullRequest
            && workflow_files
            && kind == Some(Protected::Workflow);
        match kind {
            Some(kind) if !zip_takes_it && !pull_request_takes_it => {
                let (rule, detail) = match kind {
                    Protected::Workflow => (
                        Rule::WorkflowFile,
                        format!(
                            "{p} is a workflow file, which a git host runs; {WORKFLOW_SETTING_WORDS}, and until then a delivery to a repository refuses the change ({})",
                            c.status
                        ),
                    ),
                    Protected::Buildspec => (
                        Rule::Buildspec,
                        format!(
                            "{p} is the build specification that the pull request check runs; a delivery to a repository refuses the change ({})",
                            c.status
                        ),
                    ),
                    Protected::EngineConfig => (
                        Rule::EngineConfig,
                        format!(
                            "{p} is engine configuration; the change ({}) is refused",
                            c.status
                        ),
                    ),
                };
                out.push(violation(rule, Some(p), detail));
            }
            _ if !path_allowed(globs, p) => {
                out.push(violation(
                    Rule::PathGlob,
                    Some(p),
                    format!("{p} ({}) is outside the allowed globs", c.status),
                ));
            }
            // Review of issue 1319: a pull request that takes workflow files removes such a file from the repository when the run deletes
            // it, so the removal is reported like a file it holds.
            Some(Protected::Workflow) if c.status == 'D' && pull_request_takes_it => {
                found.findings.push(violation(
                    Rule::WorkflowFile,
                    Some(p),
                    format!(
                        "{p} is a workflow file; the pull request removes it, and a git host that runs such files no longer runs it once the branch is merged there"
                    ),
                ));
            }
            // A deletion puts nothing in the zip, so there is nothing to report.
            Some(kind) if c.status != 'D' => {
                let (rule, detail) = match kind {
                    Protected::Buildspec => (
                        Rule::Buildspec,
                        format!(
                            "{p} is a build specification; the zip holds it, and a build service runs it only if a build project builds this code"
                        ),
                    ),
                    _ if pull_request_takes_it => (
                        Rule::WorkflowFile,
                        format!(
                            "{p} is a workflow file; the pull request holds it, and a git host that runs such files runs it once the branch is pushed there"
                        ),
                    ),
                    _ => (
                        Rule::WorkflowFile,
                        format!(
                            "{p} is a workflow file; the zip holds it, and it runs only if the code is pushed to a git host that runs such files"
                        ),
                    ),
                };
                found.findings.push(violation(rule, Some(p), detail));
            }
            _ => {}
        }
        if c.status != 'D'
            && let Some(size) = at_head.and_then(|e| e.size)
            && size > limits.max_file_bytes
        {
            out.push(violation(
                Rule::FileSize,
                Some(p),
                format!(
                    "{p} is {size} bytes; the limit is {} bytes",
                    limits.max_file_bytes
                ),
            ));
        }
    }
    // Issue 864: each file the head keeps under `.ham/held-back/`, in path order (the tree is a sorted map), after the findings of the
    // changes. Information only: it never fails a validation. A head without the folder adds nothing. The answer sits in the run machine's
    // state (`$.validated`), whose payload quota a row per file would pass for a large folder, and a catch of `States.ALL` does not catch
    // that error. The words say where the delivery keeps a file, never that this run held it back: the head can hold files an earlier run
    // kept there.
    let held: Vec<&String> = tree
        .iter()
        .filter(|(p, e)| e.kind == "blob" && p.starts_with(crate::held_back::FOLDER))
        .map(|(p, _)| p)
        .collect();
    let folder = crate::held_back::FOLDER;
    let (it, them) = if target.is_pull_request() {
        (
            "the delivered branch keeps it as an ordinary file",
            "the delivered branch keeps them as ordinary files",
        )
    } else {
        (
            "the zip holds it as an ordinary file",
            "the zip holds them as ordinary files",
        )
    };
    for p in held.iter().take(crate::held_back::MOST_NAMES) {
        // The engine chose the name: the detail names it as the harness shows a path (cut at 120 characters), so a row stays small
        // whatever its length; `path` keeps the whole name.
        let shown = harness_protocol::direct::shown_path(p);
        let detail = format!(
            "{shown} is under {folder}, where changes held back from a delivery are kept; {it}"
        );
        found
            .findings
            .push(violation(Rule::HeldBack, Some(p.as_str()), detail));
    }
    let rest = held.len().saturating_sub(crate::held_back::MOST_NAMES);
    if rest > 0 {
        let files = if rest == 1 { "file" } else { "files" };
        found.findings.push(violation(
            Rule::HeldBack,
            None,
            format!(
                "{rest} more {files} under {folder}, where changes held back from a delivery are kept; {them}"
            ),
        ));
    }
    found
}

/// One gitleaks finding, without the secret: the rule id, the path, the start line and the full commit id. It carries no
/// matched text, no line content and no fingerprint, so it may be shown, stored and named in a repair prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub rule_id: String,
    #[serde(rename = "path")]
    pub file: String,
    pub line: u64,
    pub commit: String,
}

pub trait SecretScanner: Send + Sync {
    /// Scans the commits `range` selects (`git log` syntax) in a bare repository.
    fn scan(
        &self,
        repo: &Path,
        range: &str,
    ) -> impl Future<Output = Result<Vec<Finding>, DeliveryError>> + Send;

    /// Issue 1340: [`Self::scan`] with where each match is ([`Position`]), so that the validator can find the flagged value's bytes. The
    /// default calls `scan` and gives no position: every finding of such a scanner is unresolved, and a later flatten call flattens.
    fn scan_spans(
        &self,
        repo: &Path,
        range: &str,
    ) -> impl Future<Output = Result<Vec<SpanFinding>, DeliveryError>> + Send {
        async move {
            Ok(self
                .scan(repo, range)
                .await?
                .into_iter()
                .map(|finding| SpanFinding {
                    finding,
                    position: None,
                })
                .collect())
        }
    }
}

/// Issue 1340: where a match of the pinned gitleaks is, as its report gives it: the lines of the new file, the columns (bytes; see
/// [`value_span`] for their origin, end inclusive) and the match with the secret replaced by `REDACTED` (`--redact`), which holds no
/// value. A report without columns or without a match gives `None` for them, never 0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Position {
    pub start_line: u64,
    pub end_line: u64,
    pub start_column: Option<u64>,
    pub end_column: Option<u64>,
    pub redacted: Option<String>,
}

/// Issue 1340: a finding and where its match is (`None`: the scanner gave no position).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanFinding {
    pub finding: Finding,
    pub position: Option<Position>,
}

/// The text gitleaks puts in place of the secret in a redacted match.
const REDACTED: &str = "REDACTED";

/// Issue 1340: every byte interval of `blob` that the match at `pos` can hold the value at, each split exactly against the redacted
/// match. gitleaks reads `git log -p -U0` and counts the columns of a match over the text of its hunk, in bytes: on the first line of a
/// hunk the first byte is column 1, on every later line column 2 (the hunk text holds the line break before it), and the end column is
/// the match's last byte. So the match is the `end - start + 1` bytes of line `startLine` at offset `start - 1` or `start - 2`. A window
/// splits when the redacted match is prefix + `REDACTED` + suffix (`REDACTED` once) and the window is prefix + value + suffix with a
/// value that is not empty; the interval of the value is answered. `first_line_of_hunk` picks one offset; `None` tries both.
fn value_candidates(
    blob: &[u8],
    pos: &Position,
    first_line_of_hunk: Option<bool>,
) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    let (Some(start), Some(end), Some(redacted)) =
        (pos.start_column, pos.end_column, pos.redacted.as_deref())
    else {
        return out;
    };
    if pos.start_line == 0 || pos.end_line != pos.start_line || start == 0 || end < start {
        return out;
    }
    let mut parts = redacted.split(REDACTED);
    let (Some(prefix), Some(suffix), None) = (parts.next(), parts.next(), parts.next()) else {
        return out;
    };
    let (prefix, suffix) = (prefix.as_bytes(), suffix.as_bytes());
    let (Ok(start), Ok(len), Ok(index)) = (
        usize::try_from(start),
        usize::try_from(end - start + 1),
        usize::try_from(pos.start_line - 1),
    ) else {
        return out;
    };
    // The offset of line `startLine` in the blob, and its bytes up to its line break.
    let mut line_start = 0usize;
    for _ in 0..index {
        match blob[line_start..].iter().position(|b| *b == b'\n') {
            Some(nl) => line_start += nl + 1,
            None => return out,
        }
    }
    let rest = &blob[line_start..];
    let line = &rest[..rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len())];
    let offsets: &[usize] = match first_line_of_hunk {
        Some(true) => &[1],
        Some(false) => &[2],
        None => &[1, 2],
    };
    for back in offsets {
        let Some(at) = start.checked_sub(*back) else {
            continue;
        };
        let Some(window) = line.get(at..at + len) else {
            continue;
        };
        if window.len() > prefix.len() + suffix.len()
            && window.starts_with(prefix)
            && window.ends_with(suffix)
        {
            let value = line_start + at + prefix.len()..line_start + at + len - suffix.len();
            if !out.contains(&value) {
                out.push(value);
            }
        }
    }
    out
}

/// Issue 1340: the byte interval of the flagged value in `blob` (start inclusive, end exclusive), when the match at `pos` splits
/// exactly at one place ([`value_candidates`]); `None` when it splits nowhere or at two places.
pub fn value_span(blob: &[u8], pos: &Position) -> Option<std::ops::Range<usize>> {
    let mut c = value_candidates(blob, pos, None);
    (c.len() == 1).then(|| c.remove(0))
}

/// [`value_span`] for a match whose line the commit's patch shows to be (`true`) or not to be (`false`) the first line of its hunk:
/// the one offset that fits that line.
pub fn value_span_in_hunk(
    blob: &[u8],
    pos: &Position,
    first_line_of_hunk: bool,
) -> Option<std::ops::Range<usize>> {
    let mut c = value_candidates(blob, pos, Some(first_line_of_hunk));
    (c.len() == 1).then(|| c.remove(0))
}

/// The pinned gitleaks binary.
#[derive(Clone, Debug)]
pub struct Gitleaks {
    pub bin: PathBuf,
    pub home: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GitleaksFinding {
    #[serde(rename = "RuleID")]
    rule_id: String,
    file: String,
    start_line: u64,
    /// The last line of the match; a report without it is read as one line.
    #[serde(default)]
    end_line: u64,
    commit: String,
    /// Issue 1340: the columns of the match and the match itself (with `--redact`, the secret replaced by `REDACTED`); absent members
    /// are `None`, never 0.
    #[serde(default)]
    start_column: Option<u64>,
    #[serde(default)]
    end_column: Option<u64>,
    #[serde(default, rename = "Match")]
    matched: Option<String>,
}

impl SecretScanner for Gitleaks {
    async fn scan(&self, repo: &Path, range: &str) -> Result<Vec<Finding>, DeliveryError> {
        let log_opts = format!("--log-opts={range}");
        self.report("git", &[log_opts.as_str()], repo).await
    }

    async fn scan_spans(
        &self,
        repo: &Path,
        range: &str,
    ) -> Result<Vec<SpanFinding>, DeliveryError> {
        let log_opts = format!("--log-opts={range}");
        Ok(self
            .report_positions("git", &[log_opts.as_str()], repo)
            .await?
            .into_iter()
            .map(|(finding, position)| SpanFinding {
                finding,
                position: Some(position),
            })
            .collect())
    }
}

impl Gitleaks {
    /// Runs the pinned binary with the flags of every scan (`--redact`, `--ignore-gitleaks-allow`, the harness's rules file) as `mode`
    /// (`git` or `dir`) over `target`, in an empty scratch directory with an empty environment, and reads its JSON report. An empty or
    /// unreadable report says the scan did not finish, which is an error and never a clean scan.
    pub(crate) async fn report(
        &self,
        mode: &str,
        extra: &[&str],
        target: &Path,
    ) -> Result<Vec<Finding>, DeliveryError> {
        Ok(self
            .report_spans(mode, extra, target)
            .await?
            .into_iter()
            .map(|(f, _)| f)
            .collect())
    }

    /// [`Gitleaks::report`] with the last line of each match (never before its start line), so that a match over several lines can be
    /// left out whole.
    pub(crate) async fn report_spans(
        &self,
        mode: &str,
        extra: &[&str],
        target: &Path,
    ) -> Result<Vec<(Finding, u64)>, DeliveryError> {
        Ok(self
            .report_positions(mode, extra, target)
            .await?
            .into_iter()
            .map(|(f, p)| (f, p.end_line))
            .collect())
    }

    /// [`Gitleaks::report_spans`] with the whole [`Position`] of each match (issue 1340): its lines, its columns and the redacted match.
    pub(crate) async fn report_positions(
        &self,
        mode: &str,
        extra: &[&str],
        target: &Path,
    ) -> Result<Vec<(Finding, Position)>, DeliveryError> {
        let cwd = scratch(&self.home, "gitleaks-")?;
        // Issue 1342: the harness's rules file, written into the scan's own empty directory; the scanned source cannot change it.
        let rules = write_rules_file(cwd.path())?;
        let config = format!("--config={}", rules.display());
        let out = tokio::process::Command::new(&self.bin)
            .current_dir(cwd.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                mode,
                "--no-banner",
                "--no-color",
                "--log-level=error",
                "--redact",
                "--ignore-gitleaks-allow",
                "--exit-code=0",
                "--report-format=json",
                "--report-path=-",
            ])
            .arg(&config)
            .args(extra)
            .arg(target)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| {
                DeliveryError::unavailable(format!("gitleaks {}: {e}", self.bin.display()))
            })?;
        if !out.status.success() {
            return Err(DeliveryError::unavailable(format!(
                "gitleaks exited {:?}: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        // Issue 470: the report is a JSON list (`[]` when nothing was found). An empty or unreadable report says the scan did not finish,
        // which is an error and never a clean scan.
        let text = String::from_utf8_lossy(&out.stdout);
        let json = text.trim();
        if json.is_empty() {
            return Err(DeliveryError::unavailable(
                "gitleaks wrote no report; the scan is not counted as clean",
            ));
        }
        let findings: Vec<GitleaksFinding> = serde_json::from_str(json).map_err(|e| {
            DeliveryError::unavailable(format!(
                "the gitleaks report cannot be read ({e}); the scan is not counted as clean"
            ))
        })?;
        Ok(findings
            .into_iter()
            .map(|f| {
                let end = f.end_line.max(f.start_line);
                (
                    Finding {
                        rule_id: f.rule_id,
                        file: f.file,
                        line: f.start_line,
                        commit: f.commit,
                    },
                    Position {
                        start_line: f.start_line,
                        end_line: end,
                        start_column: f.start_column,
                        end_column: f.end_column,
                        redacted: f.matched,
                    },
                )
            })
            .collect())
    }
}

/// Writes the harness's rules file into the scan's own empty working directory `dir` and returns its path (issue 1342). A file that cannot
/// be written is an error that says so, and no scan runs: the scan never falls back to gitleaks' default rules alone.
fn write_rules_file(dir: &Path) -> Result<PathBuf, DeliveryError> {
    let rules = dir.join(RULES_FILE_NAME);
    std::fs::write(&rules, RULES_TOML).map_err(|e| {
        DeliveryError::unavailable(format!("the rules file of the secret scan: {e}"))
    })?;
    Ok(rules)
}

#[derive(Debug)]
pub struct Validator<B, S> {
    pub blobs: B,
    pub scanner: S,
    pub git: Git,
    pub bucket: String,
    pub work_root: PathBuf,
    /// Issue 1340: what the validation after a secret repair does with the run's commits (the stage setting
    /// `HAMH_SECRET_REPAIR_HISTORY`; [`crate::rewrite`]).
    pub secret_repair_history: crate::rewrite::RepairHistory,
}

fn check_request(r: &ValidateRequest) -> Result<(), DeliveryError> {
    harness_ref(&r.run_id)?;
    check_head_sha(&r.head_sha)?;
    if let Some(b) = &r.base_sha {
        check_head_sha(b)?;
    }
    // The source runs are run ids, and no more than run-session can name. Their ids become key prefixes of the listing the copy
    // rule makes, so anything else is a request that was built wrong.
    if r.source_run_ids.len() > MAX_SOURCE_RUNS {
        return Err(DeliveryError::invalid(format!(
            "sourceRunIds names {} runs; the most is {MAX_SOURCE_RUNS}",
            r.source_run_ids.len()
        )));
    }
    if let Some(bad) = r.source_run_ids.iter().find(|id| !is_ulid(id)) {
        return Err(DeliveryError::invalid(format!(
            "sourceRunIds: {bad:?} is not a ULID"
        )));
    }
    // The record of the source bundle is one digest and, optionally, the version it belongs to; a version without a digest, or either
    // of them without a source bundle, is a request that was built wrong.
    match (
        &r.source_bundle_uri,
        &r.source_bundle_version_id,
        &r.source_bundle_sha256,
    ) {
        (_, None, None) => {}
        (Some(_), version_id, Some(sha256)) => {
            harness_protocol::output_pins::OutputPin {
                sha256: sha256.clone(),
                version_id: version_id.clone(),
            }
            .validate()
            .map_err(|e| DeliveryError::invalid(format!("the source bundle record: {e}")))?;
        }
        _ => {
            return Err(DeliveryError::invalid(
                "the source bundle record needs a source bundle and its SHA-256",
            ));
        }
    }
    Ok(())
}

/// Whether the bundle at `source` names a commit it needs and does not hold: the first bytes of the file are read and its
/// header is asked ([`harness_protocol::bundle_header::needs`]). A file whose header cannot be read needs nothing here; `git bundle
/// verify` says what is wrong with it.
fn source_needs_base(source: &Path) -> Result<bool, DeliveryError> {
    use std::io::Read as _;
    let mut prefix = Vec::new();
    std::fs::File::open(source)?
        .take(harness_protocol::bundle_header::HEADER_BYTES_MAX)
        .read_to_end(&mut prefix)?;
    Ok(harness_protocol::bundle_header::needs(&prefix).is_ok_and(|commits| !commits.is_empty()))
}

impl<B: Blobs, S: SecretScanner> Validator<B, S> {
    /// Writes the verified bundle from the source bundle; the inner error is the violation text.
    ///
    /// A source that names commits it needs (a saved copy that leaves out what the run's base holds) is fetched after the
    /// bundle the run started from, `runs/<run>/input/repo.bundle`; the verified bundle holds the whole history either way.
    async fn build_verified(
        &self,
        work: &Path,
        r: &ValidateRequest,
        uri: &str,
    ) -> Result<Result<(), String>, DeliveryError> {
        let key = run_object_key(uri, &self.bucket, &r.run_id)?;
        let dir = work.join("source");
        let repo = dir.join("repo.git");
        self.git.init_bare(&repo).await?;
        let source = dir.join("source.bundle");
        // The version agentd wrote, when the run's record names one. The object at the key is not read then.
        let got = match &r.source_bundle_version_id {
            Some(version) => {
                self.blobs
                    .get_version_to_file(&key, version, &source)
                    .await?
            }
            None => self.blobs.get_to_file(&key, &source).await?,
        };
        if got.is_none() {
            return Ok(Err(match &r.source_bundle_version_id {
                Some(_) => format!(
                    "the version of the source bundle {uri} that the harness recorded does not exist"
                ),
                None => format!("no source bundle at {uri}"),
            }));
        }
        if let Some(want) = &r.source_bundle_sha256
            && sha256_file(&source)?.0 != *want
        {
            return Ok(Err(format!(
                "the source bundle {uri} is not the object the harness recorded (its SHA-256 differs)"
            )));
        }
        // A source may hold what the run changed and leave out what the bundle the run started from holds (a saved copy of the
        // work); git names the commits it left out in the source's header. The base is then taken first, so that the source verifies
        // against a repository that holds what it needs. A source that names no such commit reads no base.
        if source_needs_base(&source)? {
            let base_key = repo_bundle_key(&r.run_id);
            let base = dir.join("base.bundle");
            let unreadable = |why: String| {
                format!(
                    "the source bundle {uri} needs the run's base bundle, which could not be read: {why}"
                )
            };
            if self.blobs.get_to_file(&base_key, &base).await?.is_none() {
                return Ok(Err(unreadable(format!(
                    "no object at s3://{}/{base_key}",
                    self.bucket
                ))));
            }
            if let Err(e) = self.git.bundle_verify(&repo, &base).await {
                return Ok(Err(unreadable(format!("it does not verify: {e}"))));
            }
            self.git
                .fetch(&repo, &Remote::local(&base), &["+refs/*:refs/base/*"])
                .await?;
        }
        if let Err(e) = self.git.bundle_verify(&repo, &source).await {
            return Ok(Err(format!("the source bundle {uri} does not verify: {e}")));
        }
        self.git
            .fetch(&repo, &Remote::local(&source), &["+refs/*:refs/source/*"])
            .await?;
        if self.git.rev_parse(&repo, &r.head_sha).await?.as_deref() != Some(r.head_sha.as_str()) {
            return Ok(Err(format!(
                "headSha {} is not in the source bundle {uri}",
                r.head_sha
            )));
        }
        let hr = harness_ref(&r.run_id)?;
        self.git.update_ref(&repo, hr.as_str(), &r.head_sha).await?;
        let out = dir.join("verified.bundle");
        self.git.bundle_create(&repo, &out, &[hr.as_str()]).await?;
        let (sha256_hex, _) = sha256_file(&out)?;
        self.blobs
            .put_file(
                &verified_bundle_key(&r.run_id),
                &out,
                &PutMeta {
                    content_type: "application/octet-stream",
                    sha256_hex,
                },
            )
            .await?;
        Ok(Ok(()))
    }

    pub async fn validate(&self, r: &ValidateRequest) -> Result<ValidateOutput, DeliveryError> {
        self.validate_by(r, None).await
    }

    /// [`Self::validate`] with the deadline of the function's invocation (issue 1340): the validation after a secret repair keeps the
    /// run's commits only when the time left is at least twice the recorded scan time. `None` (the tests) skips that condition.
    pub async fn validate_by(
        &self,
        r: &ValidateRequest,
        deadline: Option<std::time::SystemTime>,
    ) -> Result<ValidateOutput, DeliveryError> {
        check_request(r)?;
        if let Some(uri) = &r.source_bundle_uri {
            run_object_key(uri, &self.bucket, &r.run_id)?;
        }
        let done = |changed_files: u64,
                    violations: Vec<Violation>,
                    findings: Vec<Violation>,
                    verified: bool| ValidateOutput {
            pass: violations.is_empty(),
            run_id: r.run_id.clone(),
            base_sha: r.base_sha.clone(),
            head_sha: r.head_sha.clone(),
            changed_files,
            violations,
            findings,
            secret_findings: Vec::new(),
            export: None,
            verified_bundle_uri: verified
                .then(|| format!("s3://{}/{}", self.bucket, verified_bundle_key(&r.run_id))),
        };
        let work = scratch(&self.work_root, "validate-")?;
        if let Some(uri) = &r.source_bundle_uri
            && let Err(detail) = self.build_verified(work.path(), r, uri).await?
        {
            return Ok(done(
                0,
                vec![violation(Rule::Bundle, None, detail)],
                Vec::new(),
                false,
            ));
        }
        let loaded = match load_verified(
            &self.git,
            &self.blobs,
            &self.bucket,
            work.path(),
            &r.run_id,
            &r.head_sha,
        )
        .await?
        {
            Ok(l) => l,
            Err(p) => {
                use crate::bundle::BundleProblem::{Missing, Verify};
                let rule = if matches!(p, Missing { .. } | Verify { .. }) {
                    Rule::Bundle
                } else {
                    Rule::Branch
                };
                return Ok(done(
                    0,
                    vec![violation(rule, None, p.to_string())],
                    Vec::new(),
                    false,
                ));
            }
        };
        let repo = loaded.repo.as_path();
        let mut violations = Vec::new();
        if loaded.size_bytes > r.limits.max_bundle_bytes {
            violations.push(violation(
                Rule::BundleSize,
                None,
                format!(
                    "the bundle is {} bytes; the limit is {} bytes",
                    loaded.size_bytes, r.limits.max_bundle_bytes
                ),
            ));
        }
        let base = match &r.base_sha {
            Some(b) => {
                if self.git.rev_parse(repo, b).await?.is_none() {
                    violations.push(violation(
                        Rule::History,
                        None,
                        format!("base {b} is not in the verified bundle"),
                    ));
                    return Ok(done(0, violations, Vec::new(), true));
                }
                if !self.git.is_ancestor(repo, b, &r.head_sha).await? {
                    violations.push(violation(
                        Rule::History,
                        None,
                        format!("head {} does not descend from base {b}", r.head_sha),
                    ));
                }
                b.as_str()
            }
            None => EMPTY_TREE,
        };
        let base_sha = (base != EMPTY_TREE).then_some(base);
        if r.flatten {
            // Issue 470 (design record 0280 item 2): the export is built from the final tree and judged alone. Issue 1223 (first
            // review, finding 11): the rules that read the original range are not run for it, the secret scan of every original commit
            // above all, whose result the export never used; inside the one Lambda timeout of the validation that scan could double
            // the time and its failure stopped an export that was never going to carry those commits. The verified bundle's own checks
            // above (bundle size, base, ancestry) still refuse it. Every other rule is a property of the final tree and is judged on the
            // export.
            if !violations.is_empty() {
                let changed = self.git.diff_tree(repo, base, &r.head_sha).await?.len() as u64;
                return Ok(done(changed, violations, Vec::new(), true));
            }
            // Issue 1340: the run's commits are kept, each flagged value replaced, when the conditions of `crate::rewrite` hold; else the
            // flattened export above, whose record names the reason.
            return crate::rewrite::after_repair(self, repo, work.path(), r, deadline).await;
        }
        let judged = self
            .judge(repo, work.path(), r, base_sha, &r.head_sha, base_sha)
            .await?;
        violations.extend(judged.violations);
        let mut out = done(
            judged.changes.len() as u64,
            violations,
            judged.findings,
            true,
        );
        out.secret_findings = judged.secret_findings;
        // Issue 1340: a refusal for secret findings records where each flagged value is, for the validation after the repair.
        if !out.pass && !judged.spans.is_empty() {
            self.publish_spans(repo, work.path(), r, &judged.spans, judged.scan_ms)
                .await;
        }
        if out.pass {
            self.publish_changes(work.path(), r, &r.head_sha, base_sha, &judged.changes)
                .await;
            self.publish_risk(repo, work.path(), r, &r.head_sha, base_sha)
                .await;
        }
        Ok(out)
    }

    /// The rules that read the judged range: the per-path rules and the third-party copies over `base..head` (`base` `None`: the empty
    /// tree), the secret scan over the commits of `scan_base..head` (`None`: every commit of `head`). The two differ only for the zip
    /// export, one root commit judged by path from the run's base. The verified bundle's own checks (bundle, branch, history,
    /// bundle size) are the caller's.
    pub(crate) async fn judge(
        &self,
        repo: &Path,
        work: &Path,
        r: &ValidateRequest,
        base_sha: Option<&str>,
        head: &str,
        scan_base: Option<&str>,
    ) -> Result<Judged, DeliveryError> {
        self.judge_scan(repo, work, r, base_sha, head, scan_base, head, None)
            .await
    }

    /// [`Self::judge`] with the secret scan over `scan_base..scan_head`, where `scan_head` holds the same tree as `head`.
    /// `name_as` (issue 1223, finding 15):
    /// the commit a finding in `scan_head` is reported in, for an export whose commit no repository of the run holds: the run's own head,
    /// whose tree is the same, so the place a finding names (path and line) is the same place there.
    #[allow(clippy::too_many_arguments)] // the judged range, the scanned range and the commit findings are named by
    pub(crate) async fn judge_scan(
        &self,
        repo: &Path,
        work: &Path,
        r: &ValidateRequest,
        base_sha: Option<&str>,
        head: &str,
        scan_base: Option<&str>,
        scan_head: &str,
        name_as: Option<&str>,
    ) -> Result<Judged, DeliveryError> {
        let changes = self
            .git
            .diff_tree(repo, base_sha.unwrap_or(EMPTY_TREE), head)
            .await?;
        let tree: BTreeMap<String, TreeEntry> = self
            .git
            .ls_tree(repo, head)
            .await?
            .into_iter()
            .map(|e| (e.path.clone(), e))
            .collect();
        let judged = evaluate_with(
            r.target,
            r.workflow_files,
            r.engine_config,
            &changes,
            &tree,
            &r.allowed_globs,
            &r.limits,
        );
        let mut violations = judged.violations;
        let range = match scan_base {
            Some(b) => format!("{b}..{scan_head}"),
            None => scan_head.to_string(),
        };
        // Issue 1340: the scan with where each match is; the findings are the same list without the positions.
        let started = std::time::Instant::now();
        let spans = self.scanner.scan_spans(repo, &range).await?;
        let scan_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut secret_findings: Vec<Finding> = spans.iter().map(|s| s.finding.clone()).collect();
        if let Some(name) = name_as {
            for f in &mut secret_findings {
                if f.commit == scan_head {
                    f.commit = name.to_string();
                }
            }
        }
        for f in &secret_findings {
            let commit = &f.commit[..f.commit.len().min(12)];
            violations.push(violation(
                Rule::Secret,
                Some(&f.file),
                format!(
                    "gitleaks rule {} at {} line {} in commit {commit}",
                    f.rule_id, f.file, f.line
                ),
            ));
        }
        // The runs whose stored items the copy rule reads: this run, then the runs it continues whose commits are judged with its
        // own, each once.
        let mut item_runs: Vec<&str> = vec![r.run_id.as_str()];
        for id in &r.source_run_ids {
            if !item_runs.contains(&id.as_str()) {
                item_runs.push(id);
            }
        }
        let copies = third_party::check(
            &self.blobs,
            &self.git,
            repo,
            work,
            &item_runs,
            base_sha,
            head,
            &tree,
            r.limits.max_file_bytes,
        )
        .await?;
        // What was found and let through: the files a zip target takes and the files under `.ham/held-back/`, then
        // the third-party copies the user allowed.
        let mut findings = judged.findings;
        match r.third_party {
            ThirdPartyMode::Block => violations.extend(copies),
            ThirdPartyMode::Allow => findings.extend(copies),
        }
        Ok(Judged {
            changes,
            violations,
            findings,
            secret_findings,
            spans,
            scan_ms,
        })
    }

    /// Writes `runs/<run>/deliverable/changes.json` beside the verified bundle: the changes this validation checked, for
    /// the follow-up digest. It describes a delivery that passed and is an aid to the person's next prompt, so a write that fails is logged and
    /// never fails the delivery.
    pub(crate) async fn publish_changes(
        &self,
        work: &Path,
        r: &ValidateRequest,
        head: &str,
        base_sha: Option<&str>,
        changes: &[Change],
    ) {
        let bytes = crate::changes::record(&r.run_id, head, base_sha, changes);
        let file = work.join("changes.json");
        let Ok(()) = std::fs::write(&file, &bytes) else {
            return;
        };
        let Ok((sha256_hex, _)) = sha256_file(&file) else {
            return;
        };
        let meta = PutMeta {
            content_type: "application/json",
            sha256_hex,
        };
        if let Err(e) = self
            .blobs
            .put_file(&crate::changes::changes_key(&r.run_id), &file, &meta)
            .await
        {
            eprintln!(
                "bundle-validator: run {}: the change record was not written: {e}",
                r.run_id
            );
        }
    }

    /// Issue 761: writes `runs/<run>/deliverable/risk.json` beside the change record ([`crate::risk`]): the advisory risk report of
    /// `base..head`, scored by the policy of the base commit. It is computed after every check passed and describes the delivery, never
    /// decides it: a report that cannot be computed or written is logged and the delivery goes on as it would without one, and
    /// `report = "off"` at the base writes nothing. The secret scan passed, so its finding count is 0.
    pub(crate) async fn publish_risk(
        &self,
        repo: &Path,
        work: &Path,
        r: &ValidateRequest,
        head: &str,
        base_sha: Option<&str>,
    ) {
        // Issue 762: the record also carries the redacted excerpt of the added lines that `run-session`'s op `score-risk` reads.
        let report = match crate::risk::compute_with_model_input(
            &self.git,
            repo,
            &r.run_id,
            base_sha,
            head,
            &crate::risk::Verification::default(),
            Some(0),
        )
        .await
        {
            Ok(Some(report)) => report,
            Ok(None) => return,
            Err(e) => {
                eprintln!(
                    "bundle-validator: run {}: the risk report was not computed: {e}",
                    r.run_id
                );
                return;
            }
        };
        let file = work.join("risk.json");
        let Ok(()) = std::fs::write(&file, report.to_json()) else {
            return;
        };
        let Ok((sha256_hex, _)) = sha256_file(&file) else {
            return;
        };
        let meta = PutMeta {
            content_type: "application/json",
            sha256_hex,
        };
        if let Err(e) = self
            .blobs
            .put_file(&crate::risk::risk_key(&r.run_id), &file, &meta)
            .await
        {
            eprintln!(
                "bundle-validator: run {}: the risk report was not written: {e}",
                r.run_id
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rules file of the secret scan, written in process: its bytes in the directory, and a directory it cannot be written into (one
    /// that does not exist) is the error that names the rules file, never a scan without it (issue 1342, the coverage of its error).
    #[test]
    fn d1342fix_cov_the_rules_file_is_written_or_the_scan_is_unavailable() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("scratch: {e}"));
        let written = write_rules_file(dir.path()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(written, dir.path().join(RULES_FILE_NAME));
        assert_eq!(
            std::fs::read_to_string(&written).unwrap_or_default(),
            RULES_TOML
        );
        let missing = dir.path().join("no-such-folder");
        match write_rules_file(&missing) {
            Err(DeliveryError::Unavailable(msg)) => assert!(
                msg.starts_with("the rules file of the secret scan: "),
                "{msg}"
            ),
            other => panic!("a rules file that cannot be written is unavailable: {other:?}"),
        }
        assert!(!missing.exists());
    }
}
