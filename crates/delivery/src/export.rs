//! The flattened export of a run. A run that the delivery gate refused only for secret findings
//! gets one repair attempt; after it the bundle validator builds what leaves the harness itself, from the final tree of the head:
//!
//! - a pull request: ONE new commit by the harness identity, with a message the harness writes, whose only parent is the verified
//!   target base (`ValidateRequest.baseSha`, which the verified bundle holds);
//! - a zip: a bundle with ONE root commit of the same tree.
//!
//! The export is judged by the same rules as any delivery, the secret scan with its rules and flags unchanged, over exactly the export's
//! commits, and is published (as the run's verified bundle) only when it passed. Content that only an earlier commit held does not
//! leave; a credential in the final tree is found again and keeps the block. The answer's [`ExportRecord`] says the history was
//! flattened and names the validated base, the export commit and the bundle digest; it never carries a matched value. The state machine
//! writes the export commit (`headSha`) and its base (`baseSha`) into the pull request and package payloads of the plan.

use crate::checks::harness_ref;
use crate::error::DeliveryError;
use crate::files::sha256_file;
use crate::ports::{Blobs, PutMeta};
use crate::validator::{
    DeliveryTarget, Rule, SecretScanner, ValidateOutput, ValidateRequest, Validator, Violation,
};
use harness_protocol::store::s3::verified_bundle_key;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// `runs/<run>/deliverable/export.json`: the delivery record of a flattened export ([`ExportRecord`]).
pub fn export_key(run_id: &str) -> String {
    format!("runs/{run_id}/deliverable/export.json")
}

/// What kind of export left: always `flattened` (the run's history was replaced by one commit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportKind {
    Flattened,
}

/// The delivery record of a flattened export (`ValidateOutput.export`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRecord {
    pub kind: ExportKind,
    /// The verified target base the export commit sits on; `None` for a zip, whose bundle has one root commit.
    pub base_sha: Option<String>,
    /// The head of the run whose final tree the export holds; its commits do not leave.
    pub source_head_sha: String,
    /// The export commit.
    pub head_sha: String,
    /// The SHA-256 of the published bundle (the run's verified bundle from now on).
    pub bundle_sha256: String,
}

/// The message of the export commit. It names the run, the head whose tree it holds and the base, never a finding.
pub fn export_message(run_id: &str, source_head: &str, base: Option<&str>) -> String {
    let on = match base {
        Some(b) => format!("on the base {b}"),
        None => "as one root commit".to_string(),
    };
    format!(
        "Deliver the work of run {run_id} as one commit\n\nThe harness flattened the run's history: this commit holds the final tree of \
         {source_head} {on}. The secret scan refused content of earlier commits, so those commits do not leave the harness; the run's \
         snapshot keeps them.\n\n{EXPORT_TRAILER}{source_head}\n"
    )
}

/// Builds, judges and (when it passed) publishes the flattened export of the run in `repo` (the verified bundle, loaded and checked).
pub(crate) async fn flatten<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    work: &Path,
    r: &ValidateRequest,
) -> Result<ValidateOutput, DeliveryError> {
    let parent = match r.target {
        DeliveryTarget::PullRequest => r.base_sha.as_deref(),
        DeliveryTarget::Zip => None,
    };
    // The final tree of the head, named as git names it (`commit-tree` reads the revision).
    let tree = format!("{}^{{tree}}", r.head_sha);
    let when = v.git.commit_time(repo, &r.head_sha).await?;
    let message = export_message(&r.run_id, &r.head_sha, parent);
    let head = v
        .git
        .commit_tree(repo, &tree, parent, &message, when)
        .await?;
    // The same rules over exactly the export: by path from the run's base, the secret scan over the export's commits. A zip export is a
    // root commit, whose commits would be the whole tree; on a run with a base it is scanned as a normal zip is, over `base..T`, T a
    // scratch commit of the same tree on the base that never leaves (review finding 3). Without a base the root commit is the range.
    let scratch_on_base = match (r.target, r.base_sha.as_deref()) {
        (DeliveryTarget::Zip, Some(base)) => Some(
            v.git
                .commit_tree(repo, &tree, Some(base), &message, when)
                .await?,
        ),
        _ => None,
    };
    let (scan_head, scan_base) = match &scratch_on_base {
        Some(t) => (t.as_str(), r.base_sha.as_deref()),
        None => (head.as_str(), parent),
    };
    let judged = v
        .judge_scan(
            repo,
            work,
            r,
            r.base_sha.as_deref(),
            &head,
            scan_base,
            scan_head,
        )
        .await?;
    let mut out = ValidateOutput {
        pass: judged.violations.is_empty(),
        run_id: r.run_id.clone(),
        base_sha: r.base_sha.clone(),
        head_sha: r.head_sha.clone(),
        changed_files: judged.changes.len() as u64,
        violations: judged.violations,
        findings: judged.findings,
        secret_findings: judged.secret_findings,
        export: None,
        verified_bundle_uri: Some(format!(
            "s3://{}/{}",
            v.bucket,
            verified_bundle_key(&r.run_id)
        )),
    };
    if !out.pass {
        return Ok(out);
    }
    let hr = harness_ref(&r.run_id)?;
    v.git.update_ref(repo, hr.as_str(), &head).await?;
    let bundle = work.join("export.bundle");
    v.git.bundle_create(repo, &bundle, &[hr.as_str()]).await?;
    let (sha256_hex, size) = sha256_file(&bundle)?;
    if size > r.limits.max_bundle_bytes {
        out.pass = false;
        out.violations.push(Violation {
            rule: Rule::BundleSize,
            path: None,
            detail: format!(
                "the export bundle is {size} bytes; the limit is {} bytes",
                r.limits.max_bundle_bytes
            ),
        });
        return Ok(out);
    }
    v.blobs
        .put_file(
            &verified_bundle_key(&r.run_id),
            &bundle,
            &PutMeta {
                content_type: "application/octet-stream",
                sha256_hex: sha256_hex.clone(),
            },
        )
        .await?;
    v.publish_changes(work, r, &head, r.base_sha.as_deref(), &judged.changes)
        .await;
    let record = ExportRecord {
        kind: ExportKind::Flattened,
        base_sha: parent.map(str::to_string),
        source_head_sha: r.head_sha.clone(),
        head_sha: head.clone(),
        bundle_sha256: sha256_hex,
    };
    // The delivery record beside the bundle it describes. Unlike the change record it is part of the delivery: a write that fails is an
    // error, and the machine retries the validation.
    let file = work.join("export.json");
    std::fs::write(&file, serde_json::to_vec(&record).unwrap_or_default())?;
    let (record_sha, _) = sha256_file(&file)?;
    v.blobs
        .put_file(
            &export_key(&r.run_id),
            &file,
            &PutMeta {
                content_type: "application/json",
                sha256_hex: record_sha,
            },
        )
        .await?;
    out.export = Some(record);
    Ok(out)
}

/// The trailer of an export commit's message that names the head whose final tree it holds (`Harness-Export-Of: <sha>`), read back by
/// [`delivered_head`].
pub const EXPORT_TRAILER: &str = "Harness-Export-Of: ";

/// The head a delivery Lambda that reads the verified bundle (repo-gateway `push-pr`, the packager) delivers for the plan's `head`: the
/// export commit when the bundle's harness branch is a commit of the harness whose trailer names exactly that head, else `head`. It
/// reads only the verified bundle (`bundle list-heads` and the commit's message), which both Lambdas may read. A bundle that is missing,
/// does not verify or cannot be listed answers no export, and the caller's `load_verified` refuses it with its own reason; an export
/// that the bundle names is then held to the same checks. The base of the export is its parent (`None`: a root commit, or no export).
pub async fn delivered_head<B: Blobs>(
    git: &crate::git::Git,
    blobs: &B,
    work: &Path,
    run_id: &str,
    head: &str,
) -> Result<(String, Option<Option<String>>), DeliveryError> {
    let dir = work.join("export-probe");
    std::fs::create_dir_all(&dir)?;
    let bundle = dir.join("verified.bundle");
    if blobs
        .get_to_file(&verified_bundle_key(run_id), &bundle)
        .await?
        .is_none()
    {
        return Ok((head.to_string(), None));
    }
    let repo = dir.join("repo.git");
    git.init_bare(&repo).await?;
    let branch = harness_ref(run_id)?;
    // A bundle that does not verify or cannot be listed is the caller's to refuse (`load_verified` reads it next and says why): the probe
    // answers no export then, so a corrupt bundle stays `Invalid` and is never retried as unavailable.
    if git.bundle_verify(&repo, &bundle).await.is_err() {
        return Ok((head.to_string(), None));
    }
    let Ok(heads) = git.bundle_heads(&repo, &bundle).await else {
        return Ok((head.to_string(), None));
    };
    let tip = heads
        .into_iter()
        .find(|(_, r)| r == branch.as_str())
        .map(|(sha, _)| sha);
    let Some(tip) = tip.filter(|t| t != head) else {
        return Ok((head.to_string(), None));
    };
    let refspec = format!("+{}:{}", branch.as_str(), branch.as_str());
    git.fetch(
        &repo,
        &crate::git::Remote::local(&bundle),
        &[refspec.as_str()],
    )
    .await?;
    let (message, parent) = git.message_and_parent(&repo, &tip).await?;
    let names_head = message
        .lines()
        .any(|l| l.strip_prefix(EXPORT_TRAILER) == Some(head));
    if !names_head {
        return Ok((head.to_string(), None));
    }
    Ok((tip, Some(parent)))
}
