//! `packager`. From the
//! verified bundle it builds `runs/<run>/deliverable/<repo>-<runId>-<sha7>.zip`:
//!
//! ```text
//! <repo>-<runId>-<sha7>/
//!   src/              git archive of the head, verbatim: in-tree export and conversion attributes are
//!                     ignored (bytes equal the committed blobs) and a symbolic link is a link entry
//!                     (Unix mode 0120777) holding its target, as `git archive` wrote it
//!   repo.bundle       full history of refs/heads/harness/<runId>, with HEAD
//!   EVIDENCE.md       what Cline reported and what the harness did (`PackageRequest.direct`)
//!   evidence/         every object under runs/<run>/evidence/; the plan's record evidence/direct.json holds the session summary
//!                     when the session wrote one
//!   MANIFEST.sha256   `sha256sum -c` lines for every other file except the links of src/, sorted by path
//! ```
//!
//! An unzip program makes a link entry a link, which `sha256sum -c` reads through, so a link has no manifest line: LINKS.json, a
//! regular file the manifest lists, carries its target, and `sha256sum -c --strict MANIFEST.sha256` passes after unzip.
//!
//! EVIDENCE.md shows what Cline reported and what the harness did: the harness checked nothing about the work and says
//! so. A delivery from a saved copy of the work tree (a lost session) also says which files of the copy differ from the engine's last
//! commit. Every package also writes the evidence archive (`<top>-evidence/`: EVIDENCE.md, `evidence/`, MANIFEST.sha256;
//! `s3::evidence_archive_key`), each with its `ART#` item, so `ham pull --artifact evidence` finds it. Each zip has its own
//! EVIDENCE.md, whose `## Contents` lists what that zip holds (issue 1116, [`ZipKind`]).
//!
//! Entries carry the head's commit time in UTC on a machine in any time zone (those of `src/` are written by the sandbox's git,
//! whose zone is UTC), so the same inputs give the same bytes; the artifact id
//! derives from the zip SHA-256, so a retried invocation rewrites the same object and item. The
//! object goes up with bucket-default SSE-KMS and its SHA-256 in `x-amz-meta-sha256`; the
//! `ART#<artifactId>` item records it; the return value is the `delivery.ready` payload.

use crate::checks::{check_head_sha, harness_ref};
use crate::copy_differs::{CopyAnswer, CopyDiffers, HEADING};
use crate::credential::civil;
use crate::end_commit::EndCommit;
use crate::error::DeliveryError;
use crate::files::{scratch, sha256_file, sha256_hex};
use crate::git::EMPTY_TREE;
use crate::git::Git;
use crate::held_back::HeldBack;
use crate::ports::{Artifacts, Blobs, PutMeta};
use crate::validator::{DeliveryTarget, Protected, protected};
use harness_protocol::common::Usage;
use harness_protocol::direct::{
    DirectAttempt, DirectEvidence, DirectGoalRounds, DirectObservation, DirectObservationKind,
    DirectSwitch, HeadSource, TestReportStatus,
};
use harness_protocol::orchestration::DeliveryReadyPayload;
use harness_protocol::store::{ArtifactItem, ArtifactKind, s3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageRequest {
    pub run_id: String,
    /// The `<repo>` of the zip name: the CodeCommit name, or the name `--s3-only` chose.
    pub repo: String,
    #[serde(default)]
    pub base_sha: Option<String>,
    /// The commit the bundle validator judged the delivery from (`validate.baseSha` of the same plan). It is further back than
    /// `baseSha` for a follow-up of a run that was not delivered.
    /// Read for a zip (`target`) and for a pull request with `workflowFiles` (issue 1319): the packager names the workflow files and the root build specification that changed between it and
    /// the head, which are the paths the validator reported and the run card shows. Absent means the empty tree, as the validator reads a
    /// request without a base: every file of the head. `plan-delivery` writes it for a zip run and for a repository run with `workflowFiles`
    /// (issue 1319).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judged_base_sha: Option<String>,
    pub head_sha: String,
    pub objective: String,
    /// What the run delivers to, as the bundle validator is told (`plan-delivery` writes `zip` for a run with the zip target and no
    /// member otherwise; the default, a pull request, is left off the wire). For a zip the packager names a workflow file or a root build
    /// specification the zip holds, in EVIDENCE.md and in the zip's copy of `evidence/direct.json` (`zipHolds`).
    #[serde(default, skip_serializing_if = "DeliveryTarget::is_pull_request")]
    pub target: DeliveryTarget,
    /// Issue 1319: the pull request of this run takes files under `.github/workflows/` (`plan-delivery` writes `true` when the stored
    /// request holds `deliveryWorkflowFiles: true`, as it writes `workflowFiles` for the validator). The packager then names each such file
    /// the run changed and the head holds, at the end of the Detail row, in the words of the pull request description. `false`, the default,
    /// is left off the wire.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workflow_files: bool,
    #[serde(default)]
    pub pr_url: Option<String>,
    /// What Cline said about its own stop: the outcome label, Cline's last
    /// message, the model, the rules, the wall time and the tokens.
    pub direct: DirectEvidence,
}

#[derive(Debug)]
pub struct Packager<B, T> {
    pub blobs: B,
    pub artifacts: T,
    pub git: Git,
    pub bucket: String,
    pub work_root: PathBuf,
    /// Issue 470 review: the pinned gitleaks (`GITLEAKS_BIN`) that scans the engine's text before it leaves (`crate::outgoing`).
    pub gitleaks_bin: PathBuf,
}

/// `<repo>-<runId>-<sha7>`.
pub fn top_dir(repo: &str, run_id: &str, head_sha: &str) -> String {
    format!("{repo}-{run_id}-{}", &head_sha[..7.min(head_sha.len())])
}

/// Content-derived, so a retry names the same artifact.
pub fn artifact_id(sha256: &str) -> String {
    format!("zip-{}", &sha256[..20.min(sha256.len())])
}

fn zip_err(e: zip::result::ZipError) -> DeliveryError {
    DeliveryError::unavailable(format!("zip: {e}"))
}

/// A Markdown table cell: pipes escaped, line breaks folded.
fn cell(s: &str) -> String {
    let one_line: Vec<&str> = s.split(['\n', '\r']).filter(|l| !l.is_empty()).collect();
    one_line.join(" ").replace('|', "\\|").trim().to_string()
}

/// `3731` as `1h 2m 11s`; the units that are zero at the front are left out.
pub fn wall_time(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m {s}s"),
        _ => format!("{h}h {m}m {s}s"),
    }
}

/// The `Tokens` row: the total, then the four kinds of token it adds up, each by name. `input` counts only the tokens the model read
/// without a cache, so a run that mostly re-read its prompt cache shows a small input and a large `cache read`. The total is the sum the run
/// card prints (control-api `total_tokens`) with the saturating addition agentd uses for the same counters. Plain digits: the live gate reads the
/// row by its labels.
fn tokens_row(u: &Usage) -> String {
    let total = u
        .input_tokens
        .saturating_add(u.output_tokens)
        .saturating_add(u.cache_read_input_tokens)
        .saturating_add(u.cache_write_input_tokens);
    format!(
        "| Tokens | total {total} = input {} (not cached) + output {} + cache read {} + cache write {} |",
        u.input_tokens, u.output_tokens, u.cache_read_input_tokens, u.cache_write_input_tokens
    )
}

/// `text` as a Markdown block quote: every line, an empty one as a bare `>`, so nothing in it starts a heading or a
/// table of its own.
fn quote(text: &str) -> String {
    text.trim_end_matches(['\n', '\r'])
        .lines()
        .map(|l| {
            let l = l.trim_end_matches('\r');
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// EVIDENCE.md of a direct run, from the request alone (deterministic). It states what Cline reported and what the harness
/// did, and claims nothing about the work: no word of a check the harness does not make
/// (`harness_protocol::direct::banned_claim_word`).
pub fn render_evidence(r: &PackageRequest) -> String {
    render_evidence_with(r, None)
}

/// The Detail row: the run's own detail, then what the zip holds that a repository would have refused, as the run card puts the
/// two together. `None` when there is neither.
fn detail_row(detail: Option<&str>, zip_holds: Option<&str>) -> Option<String> {
    match (
        detail.map(str::trim_end).filter(|d| !d.is_empty()),
        zip_holds,
    ) {
        (Some(d), Some(h)) if d.ends_with(['.', '!', '?']) => Some(format!("{d} {h}")),
        (Some(d), Some(h)) => Some(format!("{d}. {h}")),
        (Some(d), None) => Some(d.to_string()),
        (None, Some(h)) => Some(h.to_string()),
        (None, None) => None,
    }
}

/// [`render_evidence`] with the sentence on what the zip holds that a repository would have refused,
/// which the packager reads from the bundle it packages. The sentence ends the Detail row, as it ends the Detail of the run card.
pub fn render_evidence_with(r: &PackageRequest, zip_holds: Option<&str>) -> String {
    render_evidence_for(r, zip_holds, None, &PlanFacts::default())
}

/// What EVIDENCE.md takes from the plan's own record ([`PLAN_RECORD`], written by run-session's `plan-delivery` before the packager runs,
/// and zipped). Every member has the value of a record that says nothing of it, so a record that is missing, larger than
/// [`MAX_PLAN_RECORD_BYTES`], no JSON, or of another run gives the file EVIDENCE.md was before.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanFacts {
    /// Issue 1122: the head is the copy the service read back from the session's storage after the session ended (`readBack`).
    pub read_back: bool,
    /// Issue 1111: the commit the session summary counts its changed files from (`summary.git.baseSha`), when it is a commit id.
    pub measured_from: Option<String>,
    /// Issue 1100: the run's prompt as the record holds it (`objective`, at most 256 KiB of JSON text).
    pub objective: Option<String>,
    /// Issue 1086: the length of the run's whole prompt in characters (`objectiveChars`).
    pub objective_chars: Option<u64>,
    /// Issue 1344: the engine's earlier messages (`earlierMessages`), quoted after its last message.
    pub earlier: Option<crate::earlier::EarlierMessages>,
}

/// A commit id: 40 or 64 lowercase hexadecimal characters.
fn is_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl PlanFacts {
    /// The facts of `record`, the bytes of the plan's record, for run `run_id`.
    pub fn from_record(record: &[u8], run_id: &str) -> PlanFacts {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(record) else {
            return PlanFacts::default();
        };
        if v.get("runId").and_then(serde_json::Value::as_str) != Some(run_id) {
            return PlanFacts::default();
        }
        PlanFacts {
            read_back: v.get("readBack").and_then(serde_json::Value::as_bool) == Some(true),
            measured_from: v
                .pointer("/summary/git/baseSha")
                .and_then(serde_json::Value::as_str)
                .filter(|s| is_commit(s))
                .map(str::to_string),
            objective: v
                .get("objective")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            objective_chars: v.get("objectiveChars").and_then(serde_json::Value::as_u64),
            earlier: crate::earlier::EarlierMessages::of_record(&v),
        }
    }
}

/// [`render_evidence_with`] with the section on a delivered copy of the work tree: which of its files differ from the
/// engine's last commit, as the packager read it from the bundle it packages ([`CopyDiffers`]). The section stands before "What the
/// harness did". Without `copy` (every run that is delivered from its final bundle) the file is the one [`render_evidence_with`] writes.
/// `plan` holds what the plan's own record says ([`PlanFacts`]).
pub fn render_evidence_for(
    r: &PackageRequest,
    zip_holds: Option<&str>,
    copy: Option<&CopyDiffers>,
    plan: &PlanFacts,
) -> String {
    render_evidence_all(r, zip_holds, copy, plan, None, ZipKind::Source)
}

/// Which of the two zips an EVIDENCE.md is written for (issue 1116): its `## Contents` lists what that zip holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZipKind {
    /// `<top>.zip`: `src/`, `repo.bundle`, EVIDENCE.md, `evidence/` and the manifest.
    Source,
    /// `<top>-evidence.zip`: EVIDENCE.md, `evidence/` and the manifest, no source; the list names the source zip.
    Evidence,
}

/// [`render_evidence_for`] with what the zip's own copy of the plan's record says about the session ([`RecordFacts`], issue 1112), as the
/// packager read it: the sentence of "What the harness did" names a commit of the harness's own only when the summary says the end of the
/// session made one. `None` (no record the packager could read, and a caller that read none) names no commit there; the rest of the file
/// is the one [`render_evidence_for`] always wrote. `zip` is the zip the file goes into (issue 1116): the list under `## Contents` names what that zip holds, and the
/// session summary only when the record holds one.
pub fn render_evidence_read(
    r: &PackageRequest,
    zip_holds: Option<&str>,
    copy: Option<&CopyDiffers>,
    record: Option<&RecordFacts>,
    zip: ZipKind,
) -> String {
    render_evidence_all(r, zip_holds, copy, &PlanFacts::default(), record, zip)
}

/// [`render_evidence_read`] with what the plan's own record says as well ([`PlanFacts`], as [`render_evidence_for`] takes it): the
/// packager reads both from the zip's copy of the record, so its EVIDENCE.md keeps the facts of each.
pub fn render_evidence_all(
    r: &PackageRequest,
    zip_holds: Option<&str>,
    copy: Option<&CopyDiffers>,
    plan: &PlanFacts,
    record: Option<&RecordFacts>,
    zip: ZipKind,
) -> String {
    render_evidence_flat(r, zip_holds, copy, plan, record, zip, None, None, false)
}

/// Issue 1223 (first review, finding 14): what EVIDENCE.md says of a flattened export, which the packager read from the
/// bundle it packages: the run's own head whose final tree the export holds, the base the export was judged from, and whether
/// `repo.bundle` holds that base and the commit of the Base row (it does for a pull-request export, whose only parent is the judged
/// base; a zip export is one root commit). The judged base can differ from the Base row: a zip-only follow-up of a run that ended
/// blocked is judged from the base the earlier run started from (`PackageRequest.judgedBaseSha`), and a chain whose base could not be
/// read is judged from the empty tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flattened {
    /// The run's own head (the plan's `headSha`); its commits are not in `repo.bundle`.
    pub source_head: String,
    /// Whether the export commit has a parent (`false`: a root commit).
    pub has_parent: bool,
    /// Whether `repo.bundle` holds the commit of the Base row.
    pub base_in_bundle: bool,
    /// The commit the export was judged from: the parent of a pull-request export, `judgedBaseSha` of a zip; `None` for the empty tree.
    pub judged_base: Option<String>,
    /// Whether `repo.bundle` holds [`Self::judged_base`].
    pub judged_in_bundle: bool,
    /// Issue 1340: the run's commits were kept, each flagged string replaced (`kind: rewritten`); `None` for a flattened export.
    pub kept: Option<Kept>,
    /// Issue 1340: for a flattened export, the reason word the delivery record names for the run's commits that were not kept
    /// (`historyNotKept`); `None` when it names none or could not be read.
    pub not_kept: Option<String>,
}

/// Issue 1340: what EVIDENCE.md says of a rewritten export: the counts of the delivery record and one row per delivered commit, read
/// from the trailers in the bundle being packaged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// How many distinct flagged strings were replaced (`replaced` of the record), when the record could be read.
    pub replaced: Option<u64>,
    /// How many commits had their tree changed (`changedCommits`), when the record could be read.
    pub changed_commits: Option<u64>,
    /// The delivered commits from the base up: the new commit, the commit it was rewritten from, the subject.
    pub rows: Vec<(String, String, String)>,
    /// How many delivered commits the rows leave out (past [`MOST_KEPT_ROWS`]).
    pub more: usize,
}

/// The most rows `## Rewritten history` lists.
pub const MOST_KEPT_ROWS: usize = 200;

/// Issue 1340: the section `## Rewritten history` of a rewritten export.
fn kept_lines(r: &PackageRequest, f: &Flattened, k: &Kept) -> Vec<String> {
    let on = match &r.base_sha {
        Some(b) => format!("on Base `{b}`"),
        None => "from the empty tree".to_string(),
    };
    let strings = match k.replaced {
        Some(1) => "1 string".to_string(),
        Some(n) => format!("{n} strings"),
        None => "the strings".to_string(),
    };
    let commits = match k.changed_commits {
        Some(1) => " in 1 commit".to_string(),
        Some(n) => format!(" in {n} commits"),
        None => String::new(),
    };
    let mut out = vec![
        format!(
            "The harness kept the run's commits: it replaced {strings} that the secret scan flagged with `REDACTED`{commits} and \
             delivered every commit in order {on}, scanned again. The final tree of `{}` is the tree of `{}`, the head the run's tests ran \
             on. Each commit names the commit it was rewritten from in its trailer `Harness-Rewritten-From`; the run's snapshot keeps the \
             originals (`ham pull {} --snapshot`).",
            r.head_sha, f.source_head, r.run_id
        ),
        String::new(),
        "| Commit | Rewritten from | Subject |".to_string(),
        "| --- | --- | --- |".to_string(),
    ];
    for (new, old, subject) in &k.rows {
        out.push(format!(
            "| `{}` | `{}` | {} |",
            &new[..new.len().min(12)],
            &old[..old.len().min(12)],
            cell(subject)
        ));
    }
    if k.more > 0 {
        out.push(String::new());
        out.push(format!("{} more commits are not listed.", k.more));
    }
    out
}

/// The section `## Flattened history` of a flattened export ([`Flattened`]).
fn flattened_lines(r: &PackageRequest, f: &Flattened) -> Vec<String> {
    let as_what = if f.has_parent {
        match &r.base_sha {
            Some(b) => format!(
                "one commit `{}` whose only parent is Base `{b}`",
                r.head_sha
            ),
            None => format!("one commit `{}`", r.head_sha),
        }
    } else {
        format!("one root commit `{}`", r.head_sha)
    };
    let mut first = format!(
        "The harness flattened the run's history: this zip holds the final tree of `{}` as {as_what}",
        f.source_head
    );
    let holds = |yes: bool| if yes { "is in" } else { "is not in" };
    match (&r.base_sha, &f.judged_base) {
        (Some(_), Some(_)) if f.has_parent && f.base_in_bundle => {
            first.push_str(", which `repo.bundle` holds.");
        }
        // The Base row names the commit the export was judged from.
        (Some(b), Some(j)) if b == j => match f.base_in_bundle {
            true => first.push_str(&format!(". Base `{b}` is in `repo.bundle`.")),
            false => first.push_str(&format!(
                ". Base `{b}` is not in `repo.bundle`: it names the commit the export was judged from, which the repository the run started from holds."
            )),
        },
        (b, Some(j)) => {
            first.push_str(&format!(
                ". The export was judged from `{j}`, which {} `repo.bundle`.",
                holds(f.judged_in_bundle)
            ));
            if let Some(b) = b {
                first.push_str(&format!(
                    " Base `{b}` names the commit the run started from, which was not the base of that judgement, and {} `repo.bundle`.",
                    holds(f.base_in_bundle)
                ));
            }
        }
        (b, None) => {
            first.push_str(
                ". The export was judged from the empty tree: no commit was its base, so every file of its tree was judged.",
            );
            if let Some(b) = b {
                first.push_str(&format!(
                    " Base `{b}` names the commit the run started from, which was not the base of that judgement, and {} `repo.bundle`.",
                    holds(f.base_in_bundle)
                ));
            }
        }
    }
    vec![
        first,
        String::new(),
        format!(
            "The secret scan refused content of earlier commits, so `repo.bundle` holds none of the run's own commits, and no comparison \
             with them is made here; the run's snapshot keeps them (`ham pull {} --snapshot`).{}",
            r.run_id,
            // Issue 1340: why the run's commits were not kept, when the delivery record names a reason.
            f.not_kept
                .as_deref()
                .map(|w| format!(" {}", crate::rewrite::reason_sentence(w)))
                .unwrap_or_default()
        ),
    ]
}

/// [`render_evidence_all`] with the section on a flattened export ([`Flattened`], issue 1223), which stands before "What the harness did",
/// and the section on what the end commit took in ([`EndCommit`], issue 1259), which stands after it. The packager passes `end` only when
/// the zip's record says the end of the session made the delivered head ([`Packager::end_commit`]); `None` adds nothing. `links` says that
/// the zip holds [`LINKS_FILE`], which `## Contents` then names.
#[allow(clippy::too_many_arguments)] // the request and each fact the packager read are named by the callers; a struct would only rename them
pub fn render_evidence_flat(
    r: &PackageRequest,
    zip_holds: Option<&str>,
    copy: Option<&CopyDiffers>,
    plan: &PlanFacts,
    record: Option<&RecordFacts>,
    zip: ZipKind,
    flat: Option<&Flattened>,
    end: Option<&EndCommit>,
    links: bool,
) -> String {
    render_evidence_risk(
        r, zip_holds, copy, plan, record, zip, flat, end, links, false,
    )
}

/// [`render_evidence_flat`] for a zip that holds the risk report: `risk` adds the two lines of `RISK.md` and
/// `evidence/risk.json` to `## Contents`, before the manifest line, after the `LINKS.json` line that `links` adds. Nothing else of the file changes.
#[allow(clippy::too_many_arguments)] // the request and each fact the packager read are named by the callers; a struct would only rename them
pub fn render_evidence_risk(
    r: &PackageRequest,
    zip_holds: Option<&str>,
    copy: Option<&CopyDiffers>,
    plan: &PlanFacts,
    record: Option<&RecordFacts>,
    zip: ZipKind,
    flat: Option<&Flattened>,
    end: Option<&EndCommit>,
    links: bool,
    risk: bool,
) -> String {
    render_evidence_held(
        r, zip_holds, copy, plan, record, zip, flat, end, links, risk, None,
    )
}

/// [`render_evidence_risk`] with what the run kept under `.ham/held-back/` (issue 1319, [`HeldBack`]): the section
/// [`crate::held_back::HEADING`] stands after the engine's last message, before the clean-checkout test report. `None` adds nothing.
#[allow(clippy::too_many_arguments)] // the request and each fact the packager read are named by the callers; a struct would only rename them
pub fn render_evidence_held(
    r: &PackageRequest,
    zip_holds: Option<&str>,
    copy: Option<&CopyDiffers>,
    plan: &PlanFacts,
    record: Option<&RecordFacts>,
    zip: ZipKind,
    flat: Option<&Flattened>,
    end: Option<&EndCommit>,
    links: bool,
    risk: bool,
    held_back: Option<&HeldBack>,
) -> String {
    render_evidence_lockfiles(
        r, zip_holds, copy, plan, record, zip, flat, end, links, risk, held_back, None,
    )
}

/// [`render_evidence_held`] with the lockfiles of the head that name the session's package proxy:
/// the section [`crate::proxy_lockfiles::HEADING`] stands after the held-back section. `None` adds nothing.
#[allow(clippy::too_many_arguments)] // the request and each fact the packager read are named by the callers; a struct would only rename them
pub fn render_evidence_lockfiles(
    r: &PackageRequest,
    zip_holds: Option<&str>,
    copy: Option<&CopyDiffers>,
    plan: &PlanFacts,
    record: Option<&RecordFacts>,
    zip: ZipKind,
    flat: Option<&Flattened>,
    end: Option<&EndCommit>,
    links: bool,
    risk: bool,
    held_back: Option<&HeldBack>,
    lockfiles: Option<&crate::proxy_lockfiles::ProxyLockfiles>,
) -> String {
    let d = &r.direct;
    // The engine that ran the session: every line that says who reported, left, stopped or worked takes its name from here.
    let name = d.engine_or_default().display_name().to_string();
    let mut md = String::new();
    let mut line = |s: String| {
        md.push_str(&s);
        md.push('\n');
    };
    line(format!("# EVIDENCE: {} run {}", cell(&r.repo), r.run_id));
    line(String::new());
    line("| Field | Value |".into());
    line("| --- | --- |".into());
    line(format!("| Run | `{}` |", r.run_id));
    line(format!("| Repository | `{}` |", cell(&r.repo)));
    line(match &r.base_sha {
        Some(b) => format!("| Base | `{b}` |"),
        None => "| Base | empty |".into(),
    });
    // Issue 1111: the commit the session summary counts its changed files from, when it is not Base (the commit the harness made on Base
    // before the first prompt: the DOX starter, or the removal of a follow-up's earlier records).
    if let Some(m) = plan
        .measured_from
        .as_deref()
        .filter(|m| r.base_sha.as_deref() != Some(*m))
    {
        line(format!(
            "| Measured from | `{m}`: the session summary counts its changed files from this commit, not from Base |"
        ));
    }
    line(format!("| Head | `{}` |", r.head_sha));
    line(format!(
        "| Pull request | {} |",
        r.pr_url.as_deref().map_or("none".to_string(), cell)
    ));
    line(format!("| Outcome | {} |", cell(&d.label)));
    if let Some(detail) = detail_row(d.detail.as_deref(), zip_holds) {
        line(format!("| Detail | {} |", cell(&detail)));
    }
    if let Some(reason) = &d.stop_reason {
        line(format!("| {name} stop reason | `{}` |", cell(reason)));
    }
    line(format!("| Model | {} |", cell(&d.model_id)));
    // A run that switched route or model: the Model row stays the model the user chose.
    if let Some(final_model) = &d.final_model_id {
        line(format!(
            "| Ran on | {} after {} {} |",
            cell(final_model),
            d.model_switches,
            if d.model_switches == 1 {
                "switch"
            } else {
                "switches"
            }
        ));
    }
    if let Some(v) = &d.engine_version {
        line(format!("| {name} version | {} |", cell(v)));
    }
    // Issue 1135: the backend version the stage reported when it created the run (the Run item's, carried by run-session).
    if let Some(v) = &d.backend_version {
        line(format!(
            "| Backend version when the run started | {} |",
            cell(v)
        ));
    }
    line(format!(
        "| Rules | {} |",
        if d.rules.is_empty() {
            "none".to_string()
        } else {
            d.rules
                .iter()
                .map(|x| {
                    format!(
                        "{} ({})",
                        cell(&x.name),
                        &x.sha256[..12.min(x.sha256.len())]
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
    ));
    if let Some(w) = d.wall_s {
        line(format!("| Wall time | {} |", wall_time(w)));
    }
    if let Some(u) = &d.usage {
        line(tokens_row(u));
    }
    // The flow the run declared: a fact read from the newest of the run's own commits that declares one, beside the
    // others and never in the label.
    if let Some(flow) = d.flow {
        line(format!("| Flow | {} |", flow.word()));
    }
    line(format!(
        "| Delivered from | {} |",
        match d.head_source {
            HeadSource::Final => "final bundle",
            // Issue 1122: the files the service read back are not a snapshot the worker saved.
            HeadSource::Snapshot if plan.read_back => "files read back",
            HeadSource::Snapshot => "last snapshot",
        }
    ));
    line(String::new());
    line("## Objective".into());
    line(String::new());
    // Issue 1100: the prompt as the plan's record holds it, when it begins with the package's own copy (its first 8,000 characters).
    let objective = plan
        .objective
        .as_deref()
        .filter(|o| o.starts_with(r.objective.as_str()))
        .unwrap_or(r.objective.as_str());
    line(quote(objective));
    // Issue 1086: a quote that holds less than the whole prompt says so, with both counts, and where the whole prompt is.
    let held = u64::try_from(objective.chars().count()).unwrap_or(u64::MAX);
    if let Some(total) = plan.objective_chars.filter(|t| *t > held) {
        line(format!(
            "> … (cut here: the quote holds the first {held} of {total} characters of the prompt; the chat that `ham watch {}` opens in a \
             terminal starts with the whole prompt)",
            r.run_id
        ));
    }
    line(String::new());
    // What the harness told the engine about the delivery at the start of the session: its own block, word for word, as the worker
    // recorded it. A run that was told nothing (the user switched the block off, or the run has no summary) has no section.
    if let Some(note) = d.delivery_note.as_deref().filter(|n| !n.trim().is_empty()) {
        line(format!(
            "## What the harness told {name} about the delivery"
        ));
        line(String::new());
        line(quote(note));
        line(String::new());
    }
    // The engine's last message of the turn before the review round, when the summary kept one (protocol 1.69.0): the work turn's report,
    // under its own heading and before the last message, which is then a later turn's. A run without it has no section.
    if let Some(before) = d
        .message_before_review
        .as_deref()
        .filter(|m| !m.trim().is_empty())
    {
        line(format!("## {name}'s message before the review round"));
        line(String::new());
        line(quote(before));
        line(String::new());
    }
    line(format!("## {name}'s last message"));
    line(String::new());
    match d.cline_message.as_deref().filter(|m| !m.trim().is_empty()) {
        Some(m) => line(quote(m)),
        None => line(format!("{name} left no final message.")),
    }
    line(String::new());
    // Issue 1344: the engine's earlier messages from the run's stored conversation, which a last message can point back to.
    for l in plan
        .earlier
        .iter()
        .flat_map(|e| e.lines(&name, &r.run_id, quote))
    {
        line(l);
    }
    // Issue 1319: what the run kept under `.ham/held-back/`, the changes it held back from a delivery to a repository.
    if let Some(h) = held_back {
        line(crate::held_back::HEADING.into());
        line(String::new());
        for l in h.lines(true) {
            line(l);
        }
        line(String::new());
    }
    // Issue 301: the lockfiles of the head that name the session's package proxy, which an install outside the session cannot reach.
    if let Some(p) = lockfiles {
        line(crate::proxy_lockfiles::HEADING.into());
        line(String::new());
        for l in p.lines(true) {
            line(l);
        }
        line(String::new());
    }
    // The clean-checkout test report: one sentence from the summary, which holds the one allowed wording. It sits beside the label
    // and never in it.
    let report = d.test_report.as_ref();
    if let Some(s) = report {
        line("## Clean-checkout test report".into());
        line(String::new());
        line(s.sentence().replace(['\n', '\r'], " "));
        line(String::new());
        // A command the harness chose from the manifest of a Cargo workspace, and one stopped at its limit with the settings that change it.
        if let Some(note) = s.plan_note() {
            line(note.replace(['\n', '\r'], " "));
            line(String::new());
        }
        if let Some(note) = s.limit_note() {
            line(note.replace(['\n', '\r'], " "));
            line(String::new());
        }
        // What each service step and each test step did and needed: the lines the report derived from its steps, with the exit codes and
        // counts as the commands gave them.
        if !s.details.is_empty() {
            line("What the report did, step by step:".into());
            line(String::new());
            for d in &s.details {
                line(format!("- {}", d.replace(['\n', '\r'], " ")));
            }
            line(String::new());
        }
        // Issue 1373: only a report that ran test commands records what they did; one that was not made has no steps.
        if matches!(s.status, TestReportStatus::Ran | TestReportStatus::TimedOut) {
            line("It records what the repository's own test commands did in a clean checkout of this head, step by step, in `evidence/test-report.json`. It does not say the tests are meaningful.".into());
            line(String::new());
        }
    }
    // Issue 1196: every try of the prompt that the summary in the zip's record lists, with the model it ran on.
    if let Some(rec) = record {
        for l in tries_lines(rec, &d.model_id) {
            line(l);
        }
    }
    // Issue 1110: the rounds of the goal loop that the summary in the zip's record lists, the ones the goal plugin started by itself among
    // them (they have no prompt and no try of their own). The engine's own numbers, times and words.
    if let Some(g) = record
        .and_then(|f| f.goal_rounds.as_ref())
        .filter(|g| !g.rounds.is_empty())
    {
        line("## Goal-loop rounds".into());
        line(String::new());
        line(format!(
            "The runs of {name} in the goal loop, as the loop's rounds log recorded them, with {name}'s own times (UTC) and words. Rounds the goal plugin started by itself, if any, are among them; they have no prompt of the harness. The last column is how many files of the work changed between the end of the round before and the end of this one, the lifecycle records left out, as the worker counted them when it read the round's end; `not measured` when it could not count them."
        ));
        line(String::new());
        line(
            "| Process | Round | Started | Ended | Ended as | Model calls | Files changed |".into(),
        );
        line("| --- | --- | --- | --- | --- | --- | --- |".into());
        for r in &g.rounds {
            let started = r.started_at.as_deref().map_or("unknown".to_string(), cell);
            let ended = match (&r.ended_at, &r.status) {
                (Some(t), _) => cell(t),
                (None, None) => "no end line".to_string(),
                (None, Some(_)) => "unknown".to_string(),
            };
            let word = r.status.as_deref().map_or("-".to_string(), |s| {
                format!("`{}`", cell(&s.replace('`', "'")))
            });
            let calls = r.iterations.map_or("-".to_string(), |i| i.to_string());
            let files = r
                .changed_files
                .map_or("not measured".to_string(), |n| n.to_string());
            line(format!(
                "| {} | {} | {started} | {ended} | {word} | {calls} | {files} |",
                r.process, r.n
            ));
        }
        if g.left_out > 0 {
            line(String::new());
            line(format!(
                "{} rounds in the middle of the loop are left out of this list.",
                g.left_out
            ));
        }
        line(String::new());
    }
    // Issue 1196: the model of each of those rounds, in a section of its own after the table.
    if let Some(rec) = record {
        for l in round_model_lines(rec, &d.model_id) {
            line(l);
        }
    }
    // Issue 1233: the messages of the user that the run ended before they went out, as the summary in the zip's record names them, with the
    // state and the reason the control plane stored.
    if let Some(list) = record
        .map(|f| f.not_delivered.as_slice())
        .filter(|l| !l.is_empty())
    {
        line("## Messages not delivered".into());
        line(String::new());
        line(format!(
            "Messages you sent to the run that {name} never received: the run ended before each went out. The state and the reason are the ones the control plane stored; `ham say {} --status` shows them too.",
            r.run_id
        ));
        line(String::new());
        for m in list {
            let held = match &m.reason {
                Some(why) => format!("{} ({why})", m.state),
                None => m.state.clone(),
            };
            line(format!("- `{}`: {held}", cell(&m.message_id)));
        }
        line(String::new());
    }
    // The review round: one sentence from the summary's record, which holds the allowed wording. It sits beside the label and never in it.
    if let Some(rv) = &d.review {
        // The sentence about the delivered head describes the session's final head: a delivered snapshot leaves it out, as the pull
        // request's line does (issue 1102).
        let mut rv = rv.clone();
        if matches!(d.head_source, HeadSource::Snapshot) {
            rv.delivered_changed_path_count = None;
            rv.delivered_changed_paths = None;
        }
        line("## Review round".into());
        line(String::new());
        line(rv.sentence_for(&name).replace(['\n', '\r'], " "));
        line(String::new());
    }
    // A delivery from a saved copy of the work tree says which files of the copy differ from the engine's last commit.
    if let Some(copy) = copy {
        line(HEADING.into());
        line(String::new());
        for l in copy.lines(&name) {
            line(l);
        }
        line(String::new());
    }
    if let Some(f) = flat {
        // Issue 1340: a rewritten export keeps the run's commits and says so in its own section.
        let (heading, lines) = match &f.kept {
            Some(k) => ("## Rewritten history", kept_lines(r, f, k)),
            None => ("## Flattened history", flattened_lines(r, f)),
        };
        line(heading.into());
        line(String::new());
        for l in lines {
            line(l);
        }
        line(String::new());
    }
    let ran_tests = report
        .is_some_and(|s| matches!(s.status, TestReportStatus::Ran | TestReportStatus::TimedOut));
    // Issue 1112: the sentence names a commit of the harness's own at the end only when the summary in the zip's record says the end of the
    // session made one, says so when the summary says it made none, and names no commit when the record holds no summary or when there is
    // no record the packager could read (nothing then says whether the end made a commit).
    let did = match record.and_then(|f| f.committed_by_harness) {
        Some(true) => format!("committed what {name} left in the tree, "),
        Some(false) => "made no commit at the end of the session, ".to_string(),
        None => String::new(),
    };
    line("## What the harness did".into());
    line(String::new());
    if ran_tests {
        line(format!(
            "The harness hosted the session, {did}scanned the commits for secrets and packaged this zip. It made no judgment on the work. It also ran the repository's own test commands in a clean checkout of the delivered head and recorded what they did in the section above."
        ));
    } else {
        line(format!(
            "The harness hosted the session, {did}scanned the commits for secrets and packaged this zip. It ran no test and made no judgment on the work."
        ));
    }
    line(String::new());
    // Issue 1129: the copies of the work that could not be saved in the session, when one could not.
    if let Some(c) = d.copies.as_ref().filter(|c| c.failures > 0) {
        line(copies_sentence(c, &r.run_id));
        line(String::new());
    }
    // Issue 1259: the files the end commit took in after the engine's last commit, when the record says the end made the delivered head;
    // after every paragraph of "What the harness did".
    if let Some(end) = end {
        line(crate::end_commit::HEADING.into());
        line(String::new());
        for l in end.lines(&name) {
            line(l);
        }
        line(String::new());
    }
    // Issue 1116: each zip lists what it holds. The evidence zip holds no source and names the zip that does; the session summary is
    // named only when the zip's record holds one (without a record the list names it, as earlier releases did).
    line("## Contents".into());
    line(String::new());
    let src = format!(
        "`src/`: `git archive` of `{}`, verbatim (in-tree export attributes are ignored)",
        r.head_sha
    );
    let history = match flat {
        Some(Flattened { kept: Some(_), .. }) => format!(
            "`repo.bundle`: full history of `refs/heads/harness/{}`, the run's commits with each flagged string replaced",
            r.run_id
        ),
        Some(_) => format!(
            "`repo.bundle`: `refs/heads/harness/{}`, the one commit of the flattened export",
            r.run_id
        ),
        None => format!(
            "`repo.bundle`: full history of `refs/heads/harness/{}`",
            r.run_id
        ),
    };
    match zip {
        ZipKind::Source => {
            line(format!("- {src}"));
            line(format!("- {history}"));
        }
        ZipKind::Evidence => line("- `EVIDENCE.md`: this file".into()),
    }
    if record.is_none_or(|f| f.summary) {
        line("- `evidence/`: the run's evidence objects, among them the session summary".into());
    } else {
        line("- `evidence/`: the run's evidence objects".into());
    }
    // Issue 1373: a report that was not made (`not_run`, `no_command`) ran no command, so its file is the record of that, not a list of steps.
    match report.map(|s| s.status) {
        None | Some(TestReportStatus::Off) => {}
        Some(TestReportStatus::NotRun | TestReportStatus::NoCommand) => line(
            "- `evidence/test-report.json`: the record of the clean-checkout test report: no command ran".into(),
        ),
        Some(TestReportStatus::Ran | TestReportStatus::TimedOut) => {
            line("- `evidence/test-report.json`: the clean-checkout test report, step by step".into())
        }
    }
    if links {
        line(format!(
            "- `{LINKS_FILE}`: the symbolic links of `src/` and their targets; `MANIFEST.sha256` lists this file and not the links"
        ));
    }
    if risk {
        line(format!(
            "- `{}`: {}",
            crate::risk::RISK_MD,
            crate::risk::RISK_MD_LINE
        ));
        line(format!(
            "- `{}`: {}",
            crate::risk::RISK_JSON,
            crate::risk::RISK_JSON_LINE
        ));
    }
    line("- `MANIFEST.sha256`: SHA-256 of every other file, `sha256sum -c` format".into());
    if zip == ZipKind::Evidence {
        line(String::new());
        line(format!(
            "This zip holds no source. `src/` (`git archive` of `{}`) and `repo.bundle` ({} `refs/heads/harness/{}`) are in the source zip `{}.zip`.",
            r.head_sha,
            if flat.is_some_and(|f| f.kept.is_none()) {
                "the one commit of the flattened export at"
            } else {
                "full history of"
            },
            r.run_id,
            top_dir(&r.repo, &r.run_id, &r.head_sha)
        ));
    }
    md
}

/// Issue 1129: the paragraph of "What the harness did" about the copies of the work that the session could not save: how many, when
/// the first and the last did (one time for one), why the last one did, how many were stored and the command that downloads the newest
/// stored copy. The summary of an older worker has the counts alone.
pub fn copies_sentence(c: &harness_protocol::direct::DirectSnapshots, run_id: &str) -> String {
    let n = c.failures;
    let mut s = if n == 1 {
        "In this session, 1 copy of the work could not be saved".to_string()
    } else {
        format!("In this session, {n} copies of the work could not be saved")
    };
    match (n, c.first_failed_at.as_deref(), c.last_failed_at.as_deref()) {
        (1, _, Some(at)) | (1, Some(at), None) => s.push_str(&format!(", at {}", minute_utc(at))),
        (_, Some(first), Some(last)) => s.push_str(&format!(
            ", the first at {} and the last at {}",
            minute_utc(first),
            minute_utc(last)
        )),
        _ => {}
    }
    match c.last_failure {
        Some(why) if n == 1 => s.push_str(&format!(", because {}", why.words())),
        Some(why) => s.push_str(&format!("; the last one because {}", why.words())),
        None => {}
    }
    s.push('.');
    match c.count {
        0 => s.push_str(" No copy was stored in this session."),
        1 => s.push_str(&format!(
            " 1 copy was stored; `ham pull {run_id} --snapshot` downloads it."
        )),
        k => s.push_str(&format!(
            " {k} copies were stored; `ham pull {run_id} --snapshot` downloads the newest of them."
        )),
    }
    s
}

/// `2026-12-03 07:28 UTC` for `2026-12-03T07:28:45Z`; any other text as it is.
fn minute_utc(at: &str) -> String {
    let head: String = at.chars().take(16).collect();
    if head.chars().count() == 16 && at.as_bytes().get(10) == Some(&b'T') {
        format!("{} UTC", head.replacen('T', " ", 1))
    } else {
        at.to_string()
    }
}

/// An evidence object's path under `evidence/`, or `None` for a name that could escape or is a
/// directory marker.
fn object_rel(key: &str, prefix: &str) -> Option<String> {
    let rel = key.strip_prefix(prefix)?;
    let ok = !rel.is_empty()
        && !rel.ends_with('/')
        && rel
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains('\\'));
    ok.then(|| format!("evidence/{rel}"))
}

fn zip_time(secs: u64) -> DateTime {
    let (y, mo, d, h, mi, s) = civil(secs);
    let n = |v: u64| u8::try_from(v).unwrap_or(0);
    u16::try_from(y)
        .ok()
        .and_then(|y| DateTime::from_date_and_time(y, n(mo), n(d), n(h), n(mi), n(s)).ok())
        .unwrap_or_default()
}

fn check_request(r: &PackageRequest) -> Result<(), DeliveryError> {
    harness_ref(&r.run_id)?;
    check_head_sha(&r.head_sha)?;
    if let Some(b) = &r.base_sha {
        check_head_sha(b)?;
    }
    if let Some(b) = &r.judged_base_sha {
        check_head_sha(b)?;
    }
    let repo_ok = (1..=100).contains(&r.repo.len())
        && !r.repo.starts_with('.')
        && r.repo
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'));
    if !repo_ok {
        return Err(DeliveryError::invalid(format!(
            "repo {:?} is not a repository name",
            r.repo
        )));
    }
    if let Some(u) = &r.pr_url
        && (!u.starts_with("https://") || u.chars().any(|c| c.is_whitespace() || c.is_control()))
    {
        return Err(DeliveryError::invalid(format!(
            "prUrl {u:?} is not an https URL"
        )));
    }
    Ok(())
}

/// What the packager answers: the `delivery.ready` payload, member for member, and for a delivery from a saved copy of the work tree
/// one member more, `copyDiffers`. The member is no part of the
/// payload: `run-session` reads it from this answer for the run card and writes the event from the payload's own members.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Packaged {
    #[serde(flatten)]
    pub ready: DeliveryReadyPayload,
    #[serde(rename = "copyDiffers", skip_serializing_if = "Option::is_none")]
    pub copy_differs: Option<CopyAnswer>,
    /// Issue 1226 (F2): what the scan of the zips' texts left out (the count of the places and their fields, never a value); `None` when
    /// nothing was. Like `copyDiffers` it is no part of the payload: `finalize` reads it for one sentence of `run.completed`.
    #[serde(rename = "leftOut", skip_serializing_if = "Option::is_none")]
    pub left_out: Option<crate::outgoing::LeftOutSummary>,
}

/// The plan's record as the zip names it (`runs/<run>/evidence/direct.json` in the bucket).
const PLAN_RECORD: &str = "evidence/direct.json";
/// The clean-checkout test report as the zip names it; the risk report reads the commands the harness ran from it.
const TEST_REPORT: &str = "evidence/test-report.json";

/// The member of the zip's copy of the plan's record that holds the sentence of `harness_protocol::direct::zip_holds`.
pub const ZIP_HOLDS_MEMBER: &str = "zipHolds";

/// The most bytes of a plan's record the packager reads to add [`ZIP_HOLDS_MEMBER`]. The record holds the worker's summary, which is far
/// smaller; a larger file is copied as the bucket holds it.
const MAX_PLAN_RECORD_BYTES: u64 = 16 * 1024 * 1024;

/// The facts of the plan's record downloaded to `file` ([`PlanFacts::from_record`]); the defaults for a record larger than
/// [`MAX_PLAN_RECORD_BYTES`] or one that cannot be read.
fn plan_facts(file: &Path, run_id: &str) -> PlanFacts {
    if !std::fs::metadata(file).is_ok_and(|m| m.len() <= MAX_PLAN_RECORD_BYTES) {
        return PlanFacts::default();
    }
    std::fs::read(file).map_or_else(
        |_| PlanFacts::default(),
        |b| PlanFacts::from_record(&b, run_id),
    )
}

/// Issue 1196: the model the run was on at `at`, from the record: the target of the last switch at or before `at`, else the model the
/// session started on; `None` when the record names neither or `at` is no time.
fn model_at<'a>(record: &'a RecordFacts, at: &str, start: Option<&'a str>) -> Option<&'a str> {
    let at = harness_protocol::common::parse_utc_unix(at)?;
    record
        .switches
        .iter()
        .rev()
        .find(|w| harness_protocol::common::parse_utc_unix(&w.at).is_some_and(|t| t <= at))
        .map(|w| w.to.as_str())
        .or(start)
}

/// The wire word of a try's kind or result (`fresh_session`, `provider_error`).
fn word_of<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|w| w.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

/// Issue 1196: the section that lists every try of the prompt the summary records: its kind, its start and end, the model it ran on
/// and how it ended, with a failed try's detail. None when the summary lists no try.
fn tries_lines(record: &RecordFacts, chosen: &str) -> Vec<String> {
    if record.attempts.is_empty() {
        return Vec::new();
    }
    let start = record.model_id.as_deref().or(Some(chosen));
    let mut out = vec![
        "## Tries of the prompt".to_string(),
        String::new(),
        "Every try of a prompt the session summary records, with the worker's times (UTC): the first prompt, each resume after a provider \
         failure, each instruction (a later prompt of the harness or of a person, recorded until the engine answered it) and each first send \
         of a fresh session. A try whose record names no model shows the model the run was on when the try started, read from the \
         summary's model and its switches."
            .to_string(),
        String::new(),
        "| Try | Kind | Started | Ended | Model | Result | Detail |".to_string(),
        "| --- | --- | --- | --- | --- | --- | --- |".to_string(),
    ];
    for a in &record.attempts {
        let model = a
            .model_id
            .as_deref()
            .or_else(|| model_at(record, &a.started_at, start))
            .map_or("unknown".to_string(), cell);
        let detail = a
            .detail
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map_or("-".to_string(), cell);
        out.push(format!(
            "| {} | {} | {} | {} | {model} | {} | {detail} |",
            a.n,
            word_of(&a.kind),
            cell(&a.started_at),
            cell(&a.ended_at),
            word_of(&a.result),
        ));
    }
    out.push(String::new());
    out
}

/// Issue 1196: the section that names the model of each round of the goal loop: the model the run was on when the round started, and
/// the switches the record holds between its start and its end. The rounds log names no model; this reads the summary's model and its
/// switches. None when the summary lists no round.
fn round_model_lines(record: &RecordFacts, chosen: &str) -> Vec<String> {
    let Some(g) = record.goal_rounds.as_ref().filter(|g| !g.rounds.is_empty()) else {
        return Vec::new();
    };
    let start = record.model_id.as_deref().or(Some(chosen));
    let mut out = vec![
        "## Models of the goal-loop rounds".to_string(),
        String::new(),
        "The model each round of the goal loop started on, and the switches of route or model during it, read from the session summary's \
         model and its switches (the rounds log names no model)."
            .to_string(),
        String::new(),
        "| Process | Round | Started | Model when it started | Switches during the round |".to_string(),
        "| --- | --- | --- | --- | --- |".to_string(),
    ];
    for r in &g.rounds {
        let started = r.started_at.as_deref();
        let model = started
            .and_then(|t| model_at(record, t, start))
            .map_or("unknown".to_string(), cell);
        let from = started.and_then(harness_protocol::common::parse_utc_unix);
        let to = r
            .ended_at
            .as_deref()
            .and_then(harness_protocol::common::parse_utc_unix);
        let during: Vec<String> = match from {
            Some(from) => record
                .switches
                .iter()
                .filter(|w| {
                    harness_protocol::common::parse_utc_unix(&w.at)
                        .is_some_and(|t| t > from && to.is_none_or(|end| t <= end))
                })
                .map(|w| format!("to {} at {}", cell(&w.to), cell(&w.at)))
                .collect(),
            None => Vec::new(),
        };
        let during = if during.is_empty() {
            "none".to_string()
        } else {
            during.join(", ")
        };
        out.push(format!(
            "| {} | {} | {} | {model} | {during} |",
            r.process,
            r.n,
            started.map_or("unknown".to_string(), cell),
        ));
    }
    out.push(String::new());
    out
}

/// What the zip's own copy of the plan's record (`evidence/direct.json`) says about the session, as the packager read it (issue 1112).
/// `plan-delivery` writes the record before the packager runs; a run whose record the packager cannot find or read has none, and its
/// EVIDENCE.md names no commit of the harness's own and is otherwise the file of earlier releases.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordFacts {
    /// The record holds the worker's summary of the session (`summary` is an object).
    pub summary: bool,
    /// `summary.git.committedByHarness`: the end of the session made a commit for what the engine left uncommitted.
    pub committed_by_harness: Option<bool>,
    /// Issue 1259: `summary.git.headSha`, the head the session's end left (present only when its bundle was stored).
    pub head_sha: Option<String>,
    /// `summary.goalRounds` (protocol 1.73.0, issue 1110): the rounds of the goal loop; `None` when the summary lists none or the member is
    /// not of its form.
    pub goal_rounds: Option<DirectGoalRounds>,
    /// Issue 1196: `summary.attempts`, every try of the prompt the summary lists; empty when it lists none or the member is not of its form.
    pub attempts: Vec<DirectAttempt>,
    /// Issue 1196: `summary.switches`, every confirmed switch of route or model; empty when there was none or the member is not of its form.
    pub switches: Vec<DirectSwitch>,
    /// Issue 1196: `summary.model.id`, the model the session started on.
    pub model_id: Option<String>,
    /// Issue 1233 (protocol 1.82.0): the messages of the user the summary names as not delivered (`summary.observations` of kind
    /// `message_not_delivered`): each id with the state and the reason the control plane stored. Empty when it names none.
    pub not_delivered: Vec<NotDelivered>,
}

/// Issue 1233: one message of the user the run's end rejected before it went out, as the summary in the zip's record names it: the id and
/// the words of the state and the reason the control plane stored (`rejected`, `run-sealed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotDelivered {
    pub message_id: String,
    pub state: String,
    pub reason: Option<String>,
}

/// Issue 1233: the messages a summary's observations name as not delivered, each a valid record of its kind.
fn not_delivered_of(summary: &serde_json::Value) -> Vec<NotDelivered> {
    summary
        .get("observations")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| serde_json::from_value::<DirectObservation>(o.clone()).ok())
        .filter(|o| o.kind == DirectObservationKind::MessageNotDelivered && o.is_valid())
        .filter_map(|o| {
            Some(NotDelivered {
                message_id: o.message_id?,
                state: o.message_state?,
                reason: o.message_reason,
            })
        })
        .collect()
}

impl RecordFacts {
    /// The facts of a record's text: `None` for a text that is no JSON object; a record whose `summary` is no object (`null` after a lost
    /// session) holds no summary.
    pub fn of_json(text: &str) -> Option<RecordFacts> {
        let record = serde_json::from_str::<serde_json::Value>(text).ok()?;
        record.as_object()?;
        let Some(summary) = record.get("summary").filter(|s| s.is_object()) else {
            return Some(RecordFacts::default());
        };
        Some(RecordFacts {
            summary: true,
            committed_by_harness: summary
                .get("git")
                .and_then(|g| g.get("committedByHarness"))
                .and_then(serde_json::Value::as_bool),
            head_sha: summary
                .get("git")
                .and_then(|g| g.get("headSha"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            goal_rounds: summary
                .get("goalRounds")
                .and_then(|g| serde_json::from_value(g.clone()).ok()),
            attempts: summary
                .get("attempts")
                .and_then(|a| serde_json::from_value(a.clone()).ok())
                .unwrap_or_default(),
            switches: summary
                .get("switches")
                .and_then(|w| serde_json::from_value(w.clone()).ok())
                .unwrap_or_default(),
            model_id: summary
                .get("model")
                .and_then(|m| m.get("id"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            not_delivered: not_delivered_of(summary),
        })
    }

    /// The facts of the record file the packager fetched: `None` for a file larger than [`MAX_PLAN_RECORD_BYTES`] or one it cannot read.
    fn of_file(file: &Path) -> Option<RecordFacts> {
        if std::fs::metadata(file).ok()?.len() > MAX_PLAN_RECORD_BYTES {
            return None;
        }
        RecordFacts::of_json(&std::fs::read_to_string(file).ok()?)
    }
}

/// The plan's record (`evidence/direct.json`) as the zip of a zip-only run holds it when the zip holds a workflow file or a root
/// build specification: every byte `plan-delivery` wrote up to the brace that closes the record, then one more member,
/// [`ZIP_HOLDS_MEMBER`], with the sentence that ends the Detail of the run card and of EVIDENCE.md. `plan-delivery` writes its record
/// before the bundle check that finds such a file, so the object in the bucket has no such member and stays as it is; the copy in the zip
/// is the one a person who holds only the zip reads. `None` when the file is not a JSON object, already holds the member or is larger
/// than [`MAX_PLAN_RECORD_BYTES`]: the zip then holds the record as the bucket holds it.
fn record_with_zip_holds(file: &Path, holds: &str) -> Option<Vec<u8>> {
    if std::fs::metadata(file).ok()?.len() > MAX_PLAN_RECORD_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    let record: serde_json::Value = serde_json::from_str(&text).ok()?;
    let members = record.as_object()?;
    if members.contains_key(ZIP_HOLDS_MEMBER) {
        return None;
    }
    // The members the plan wrote stay byte for byte: the new one goes before the closing brace, in the layout of the record.
    let body = text.trim_end().strip_suffix('}')?.trim_end();
    let comma = if members.is_empty() { "" } else { "," };
    let value = serde_json::to_string(holds).ok()?;
    let out = format!("{body}{comma}\n  \"{ZIP_HOLDS_MEMBER}\": {value}\n}}");
    // The result must be the record with exactly this member added; anything else and the copy stays as the bucket holds it.
    let mut want = record.clone();
    want.as_object_mut()?.insert(
        ZIP_HOLDS_MEMBER.into(),
        serde_json::Value::String(holds.into()),
    );
    (serde_json::from_str::<serde_json::Value>(&out).ok()? == want).then(|| out.into_bytes())
}

/// A file entry to add after `src/`: bytes in memory or a file on disk.
enum Body {
    Bytes(Vec<u8>),
    File(PathBuf),
}

impl Body {
    fn source(&self) -> crate::outgoing::Source {
        match self {
            Body::Bytes(b) => crate::outgoing::Source::Bytes(b.clone()),
            Body::File(f) => crate::outgoing::Source::File(f.clone()),
        }
    }
}

impl<B: Blobs, T: Artifacts> Packager<B, T> {
    /// Issue 470, second review (N1, N2): scans EVIDENCE.md of both zips (`evidence_md` is the evidence zip's) and every evidence
    /// object in `rest` as they will be zipped, and puts the body that leaves out what the scan flagged in place of each flagged one.
    /// `repo.bundle` is the code, which the gate scanned; it is not scanned again. Answers what it left out (issue 1226, F2).
    async fn leave_out(
        &self,
        run_id: &str,
        rest: &mut BTreeMap<String, Body>,
        evidence_md: &mut Body,
    ) -> Result<Option<crate::outgoing::LeftOutSummary>, DeliveryError> {
        let names: Vec<String> = rest
            .keys()
            // `repo.bundle` and LINKS.json are code the gate scanned; LINKS.json must keep each
            // target exactly as the link entry of `src/` holds it.
            .filter(|k| k.as_str() != "repo.bundle" && k.as_str() != LINKS_FILE)
            .cloned()
            .collect();
        let mut texts: Vec<crate::outgoing::Outgoing> = names
            .iter()
            .map(|n| crate::outgoing::Outgoing::new(n.as_str(), rest[n].source()))
            .collect();
        texts.push(crate::outgoing::Outgoing::new(
            "EVIDENCE.md of the evidence zip",
            evidence_md.source(),
        ));
        let left =
            crate::outgoing::leave_out_flagged(&self.gitleaks_bin, &self.work_root, &texts).await?;
        if let Some(line) = crate::outgoing::log_line("packager", run_id, &left) {
            eprintln!("{line}");
        }
        let summary = crate::outgoing::summary(&texts, &left);
        for (i, l) in left.into_iter().enumerate() {
            let Some(l) = l else { continue };
            match names.get(i) {
                Some(n) => {
                    rest.insert(n.clone(), Body::Bytes(l.body));
                }
                None => *evidence_md = Body::Bytes(l.body),
            }
        }
        Ok(summary)
    }

    pub async fn package(&self, r: &PackageRequest) -> Result<DeliveryReadyPayload, DeliveryError> {
        Ok(Box::pin(self.package_all(r)).await?.ready)
    }

    /// [`Self::package`] with everything the packager answers ([`Packaged`]).
    pub async fn package_all(&self, r: &PackageRequest) -> Result<Packaged, DeliveryError> {
        check_request(r)?;
        let work = scratch(&self.work_root, "package-")?;
        // Issue 470: a run whose history the validator flattened is packaged from the export it published, one commit of the final tree
        // (on the run's base, or a root commit for a zip).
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
        let flattened;
        let source_head = r.head_sha.clone();
        use crate::export::Delivered;
        // Issue 1340: a rewritten export keeps the plan's base and the run's commits; it has a parent unless the run had no base.
        let has_parent = export.as_ref().map(|e| match e {
            Delivered::Flattened(parent) => parent.is_some(),
            Delivered::Rewritten => r.base_sha.is_some(),
        });
        let rewritten = matches!(export, Some(Delivered::Rewritten));
        // Review of issue 1223: the commit the export was judged from. A pull-request export's parent is the validator's `baseSha`; a zip
        // export is a root commit, judged from the plan's `judgedBaseSha` (the empty tree without one), which differs from the staged
        // `baseSha` for a follow-up judged from an earlier run's base. Issue 1340: a rewritten export was judged from the plan's base.
        let judged_base = match &export {
            Some(Delivered::Flattened(Some(parent))) => Some(parent.clone()),
            Some(Delivered::Rewritten) => r.judged_base_sha.clone().or(r.base_sha.clone()),
            _ => r.judged_base_sha.clone(),
        };
        let r = if let Some(delivered) = export {
            let mut copy = r.clone();
            copy.head_sha = head;
            if let Delivered::Flattened(parent) = delivered {
                copy.base_sha = parent.or(copy.base_sha);
            }
            flattened = copy;
            &flattened
        } else {
            r
        };
        let loaded = crate::bundle::load_downloaded(
            &self.git,
            &downloaded,
            work.path(),
            &r.run_id,
            &r.head_sha,
        )
        .await?
        .map_err(|p| DeliveryError::invalid(p.to_string()))?;
        let hr = harness_ref(&r.run_id)?;
        let repo = loaded.repo.as_path();
        let top = top_dir(&r.repo, &r.run_id, &r.head_sha);
        // Issue 1223 (finding 14): what EVIDENCE.md says of a flattened export, read from the bundle being packaged.
        let flat = match has_parent {
            Some(has_parent) => Some(Flattened {
                source_head,
                has_parent,
                base_in_bundle: match &r.base_sha {
                    Some(b) => self.git.rev_parse(repo, b).await?.is_some(),
                    None => false,
                },
                judged_in_bundle: match &judged_base {
                    Some(b) => self.git.rev_parse(repo, b).await?.is_some(),
                    None => false,
                },
                judged_base: judged_base.clone(),
                kept: match rewritten {
                    true => Some(self.kept(repo, r, &work.path().join("export.json")).await),
                    false => None,
                },
                not_kept: match rewritten {
                    true => None,
                    false => {
                        self.not_kept(&r.run_id, &work.path().join("export.json"))
                            .await
                    }
                },
            }),
            None => None,
        };

        // src/: git archive of the head with export attributes neutralized.
        self.git.verbatim_archives(repo).await?;
        let src_zip = work.path().join("src.zip");
        self.git
            .archive_zip(repo, &r.head_sha, &format!("{top}/src/"), &src_zip)
            .await?;
        // repo.bundle: full history of the harness branch, cloning to the head.
        self.git.symbolic_head(repo, hr.as_str()).await?;
        let bundle = work.path().join("repo.bundle");
        self.git
            .bundle_create(repo, &bundle, &["HEAD", hr.as_str()])
            .await?;

        // Everything after src/, by path under the top directory.
        let mut rest: BTreeMap<String, Body> = BTreeMap::new();
        rest.insert("repo.bundle".into(), Body::File(bundle));
        // Issue 158: the links of src/ get no manifest line; LINKS.json lists them with their targets and the manifest covers it.
        let links = links_json(&src_links(&src_zip, &format!("{top}/"))?)?;
        let has_links = links.is_some();
        if let Some(bytes) = links {
            rest.insert(LINKS_FILE.into(), Body::Bytes(bytes));
        }
        // What the zip of a zip-only run holds that a repository would have refused, in the words of the run card.
        let zip_holds = self.zip_holds(repo, r).await;
        // What a delivered copy of the work tree holds beyond the engine's last commit.
        let copy = self.copy_differs(repo, r, flat.as_ref()).await;
        // EVIDENCE.md is written after the evidence objects are read: it takes facts from the plan's own record ([`PlanFacts`] and,
        // issue 1112, [`RecordFacts`]).
        let mut plan = PlanFacts::default();
        let mut record: Option<RecordFacts> = None;
        let mut report_bytes: Option<Vec<u8>> = None;
        let mut model_record: Option<crate::risk_model::RecordRead> = None;
        let prefix = s3::evidence_prefix(&r.run_id);
        let mut keys = self.blobs.list(&prefix).await?;
        keys.sort();
        for (i, key) in keys.iter().enumerate() {
            let Some(rel) = object_rel(key, &prefix) else {
                continue;
            };
            let file = work.path().join(format!("evidence-{i}"));
            if self.blobs.get_to_file(key, &file).await?.is_some() {
                if rel == PLAN_RECORD {
                    plan = plan_facts(&file, &r.run_id);
                    record = RecordFacts::of_file(&file);
                }
                if rel == TEST_REPORT {
                    report_bytes = std::fs::read(&file).ok();
                }
                // Issue 762: the utility model's record, merged into the risk report when it is bound to it.
                if rel == crate::risk_model::RECORD {
                    model_record = Some(match std::fs::metadata(&file) {
                        Ok(m) if m.len() <= crate::risk_model::MAX_RECORD_BYTES => {
                            std::fs::read(&file).map_or_else(
                                |e| crate::risk_model::RecordRead::Unreadable(e.to_string()),
                                |b| crate::risk_model::RecordRead::of_bytes(&b),
                            )
                        }
                        Ok(m) => crate::risk_model::RecordRead::Unreadable(format!(
                            "the record is {} bytes, over {}",
                            m.len(),
                            crate::risk_model::MAX_RECORD_BYTES
                        )),
                        Err(e) => crate::risk_model::RecordRead::Unreadable(e.to_string()),
                    });
                }
                // The zip's copy of the plan's record also says what the zip holds; every other evidence object, and the record
                // of a zip with no such file, is copied as the bucket holds it.
                let body = match zip_holds.as_deref() {
                    Some(holds) if rel == PLAN_RECORD => {
                        match record_with_zip_holds(&file, holds) {
                            Some(bytes) => Body::Bytes(bytes),
                            None => {
                                eprintln!(
                                    "packager: run {}: {PLAN_RECORD} is not a record the sentence on what the zip holds can join; the zip holds it as the bucket does",
                                    r.run_id
                                );
                                Body::File(file)
                            }
                        }
                    }
                    _ => Body::File(file),
                };
                rest.insert(rel, body);
            }
        }
        // Issue 1259: what the end commit took in, read only when the record says the end of the session made the delivered head.
        let end = self
            .end_commit(repo, r, &plan, record.as_ref(), flat.as_ref())
            .await;
        // Issue 761: the advisory risk report of the change, in both zips. It is computed after the evidence objects are read, because it
        // names the commands the clean-checkout test report ran.
        let risk = self
            .risk(
                repo,
                r,
                &judged_base,
                flat.as_ref(),
                report_bytes.as_deref(),
                model_record.as_ref(),
            )
            .await;
        if let Some((md, json)) = &risk {
            rest.insert(crate::risk::RISK_MD.into(), Body::Bytes(md.clone()));
            rest.insert(crate::risk::RISK_JSON.into(), Body::Bytes(json.clone()));
        }
        // Issue 1112: EVIDENCE.md says what the zip's own copy of the plan's record says, so it is written after the record is read.
        // Issue 1116: the evidence zip has its own, whose list names what this zip holds and the source zip for `src/` and `repo.bundle`.
        // Issue 1319: what the run kept under `.ham/held-back/`, read from the head being packaged; a read that fails names nothing.
        let held = match HeldBack::read(&self.git, repo, &r.head_sha).await {
            Ok(h) => h,
            Err(e) => {
                eprintln!(
                    "packager: run {}: the files under {} were not read, so EVIDENCE.md names none: {e}",
                    r.run_id,
                    crate::held_back::FOLDER
                );
                None
            }
        };
        // Issue 301: the lockfiles of the head that name the session's package proxy; a read that fails names nothing.
        let lockfiles = match crate::proxy_lockfiles::ProxyLockfiles::read(
            &self.git,
            repo,
            &r.head_sha,
        )
        .await
        {
            Ok(p) => p,
            Err(e) => {
                eprintln!(
                    "packager: run {}: the lockfiles were not read for the session's package proxy, so EVIDENCE.md names none: {e}",
                    r.run_id
                );
                None
            }
        };
        // Issue 1319: a pull request that takes workflow files names each one at the end of the Detail row, where a zip names its own.
        let detail_holds = match &zip_holds {
            Some(h) => Some(h.clone()),
            None => self.pull_request_holds(repo, r).await,
        };
        let render = |zip: ZipKind| {
            render_evidence_lockfiles(
                r,
                detail_holds.as_deref(),
                copy.as_ref(),
                &plan,
                record.as_ref(),
                zip,
                flat.as_ref(),
                end.as_ref(),
                has_links && zip == ZipKind::Source,
                risk.is_some(),
                held.as_ref(),
                lockfiles.as_ref(),
            )
            .into_bytes()
        };
        rest.insert("EVIDENCE.md".into(), Body::Bytes(render(ZipKind::Source)));
        let mut evidence_md = Body::Bytes(render(ZipKind::Evidence));
        // Issue 470, second review (N1, N2): the engine's words leave in EVIDENCE.md as rendered and in every evidence object as it is
        // zipped (`evidence/direct.json` with its summary, stop reason, errors and attempt details; `evidence/test-report.json` with each
        // step's output). Each is scanned with the pinned gitleaks before any zip is written; what the scan flags is left out, with the
        // harness sentence in its place, and the code is delivered. Nothing goes into a zip unscanned.
        let left_out = self
            .leave_out(&r.run_id, &mut rest, &mut evidence_md)
            .await?;

        let when = zip_time(self.git.commit_time(repo, &r.head_sha).await?);
        let zip_path = work.path().join(format!("{top}.zip"));
        write_zip(&zip_path, Some(&src_zip), &top, &rest, when)?;

        let sha7 = &r.head_sha[..7];
        let key = s3::deliverable_key(&r.run_id, &r.repo, sha7);
        let (sha256, size_bytes) = sha256_file(&zip_path)?;
        let id = artifact_id(&sha256);
        self.publish(
            &r.run_id,
            &id,
            ArtifactKind::Zip,
            &key,
            &zip_path,
            "application/zip",
        )
        .await?;

        // The evidence tree alone: EVIDENCE.md, evidence/ and their manifest.
        let mut evidence = rest;
        evidence.remove("repo.bundle");
        // Issue 158: LINKS.json describes src/, which the evidence zip does not hold.
        evidence.remove(LINKS_FILE);
        evidence.insert("EVIDENCE.md".into(), evidence_md);
        let ev_top = format!("{top}-evidence");
        let ev_path = work.path().join(format!("{ev_top}.zip"));
        write_zip(&ev_path, None, &ev_top, &evidence, when)?;
        let (ev_sha, _) = sha256_file(&ev_path)?;
        self.publish(
            &r.run_id,
            &format!("evidence-{}", &ev_sha[..20]),
            ArtifactKind::Evidence,
            &s3::evidence_archive_key(&r.run_id, &r.repo, sha7),
            &ev_path,
            "application/zip",
        )
        .await?;

        Ok(Packaged {
            ready: DeliveryReadyPayload {
                artifact_id: id,
                sha256,
                size_bytes,
                pr_url: r.pr_url.clone(),
                delivery_problem: None,
            },
            copy_differs: copy.map(|c| c.answer()),
            left_out,
        })
    }

    /// Issue 1340: the delivery record the validator stored beside the bundle (`export.json`), read into `file`; `None` when it is missing
    /// or cannot be read (EVIDENCE.md then names no count and no reason).
    async fn export_record(
        &self,
        run_id: &str,
        file: &Path,
    ) -> Option<crate::export::ExportRecord> {
        match self
            .blobs
            .get_to_file(&crate::export::export_key(run_id), file)
            .await
        {
            Ok(Some(_)) => serde_json::from_slice(&std::fs::read(file).ok()?).ok(),
            Ok(None) => None,
            Err(e) => {
                eprintln!(
                    "packager: run {run_id}: the delivery record was not read, so EVIDENCE.md names none of it: {e}"
                );
                None
            }
        }
    }

    /// Issue 1340: the reason word the delivery record of a flattened export names (`historyNotKept`).
    async fn not_kept(&self, run_id: &str, file: &Path) -> Option<String> {
        self.export_record(run_id, file)
            .await
            .and_then(|e| e.history_not_kept)
    }

    /// Issue 1340: what EVIDENCE.md says of a rewritten export: the record's counts and the delivered commits with the commit each was
    /// rewritten from, read from the trailers in the bundle being packaged. A read that fails lists no commit and never fails the package.
    async fn kept(&self, repo: &Path, r: &PackageRequest, file: &Path) -> Kept {
        let record = self.export_record(&r.run_id, file).await;
        let range = match &r.base_sha {
            Some(b) => format!("{b}..{}", r.head_sha),
            None => r.head_sha.clone(),
        };
        let mut rows = match self
            .git
            .trailers_in_order(
                repo,
                &range,
                crate::rewrite::REWRITTEN_TRAILER
                    .trim_end()
                    .trim_end_matches(':'),
                crate::copy_differs::SUBJECT_CHARS,
            )
            .await
        {
            Ok(rows) => rows
                .into_iter()
                .map(|(new, from, subject)| {
                    (new, from.into_iter().next().unwrap_or_default(), subject)
                })
                .collect(),
            Err(e) => {
                eprintln!(
                    "packager: run {}: the rewritten commits were not read, so EVIDENCE.md lists none: {e}",
                    r.run_id
                );
                Vec::new()
            }
        };
        let more = rows.len().saturating_sub(MOST_KEPT_ROWS);
        rows.truncate(MOST_KEPT_ROWS);
        Kept {
            replaced: record.as_ref().and_then(|e| e.replaced),
            changed_commits: record.as_ref().and_then(|e| e.changed_commits),
            rows,
            more,
        }
    }

    /// Issue 761: the advisory risk report of the change this package delivers ([`crate::risk`]), by the policy of the base commit, with the
    /// commands the harness ran in the clean checkout (`evidence/test-report.json`), as the bytes of `RISK.md` and `evidence/risk.json`.
    /// The base is the commit the validator judged from: the export's parent, else `judgedBaseSha`, else `baseSha` (run-session sends
    /// `judgedBaseSha` for a zip run and a repository run with `workflowFiles`). `None` when that policy says `report = "off"`. A report that cannot be computed is logged and
    /// its two files say so ([`crate::risk::unavailable`]); it never fails the package.
    async fn risk(
        &self,
        repo: &Path,
        r: &PackageRequest,
        judged_base: &Option<String>,
        flat: Option<&Flattened>,
        test_report: Option<&[u8]>,
        model_record: Option<&crate::risk_model::RecordRead>,
    ) -> Option<(Vec<u8>, Vec<u8>)> {
        let base = match flat {
            Some(_) => judged_base.as_deref(),
            None => r.judged_base_sha.as_deref().or(r.base_sha.as_deref()),
        };
        let verification = test_report
            .map(crate::risk::Verification::from_test_report)
            .unwrap_or_default();
        match crate::risk::compute(
            &self.git,
            repo,
            &r.run_id,
            base,
            &r.head_sha,
            &verification,
            Some(0),
        )
        .await
        {
            Ok(report) => report.map(|mut rep| {
                rep.merge_model(model_record.unwrap_or(&crate::risk_model::RecordRead::Absent));
                (rep.to_markdown().into_bytes(), rep.to_json())
            }),
            Err(e) => {
                eprintln!(
                    "packager: run {}: the risk report was not computed, so its files say so: {e}",
                    r.run_id
                );
                let (md, json) =
                    crate::risk::unavailable(&r.run_id, base, &r.head_sha, &e.to_string());
                Some((md.into_bytes(), json))
            }
        }
    }

    /// Which files of the delivered head differ from the engine's last commit, for a run that is delivered from a saved copy of
    /// the work tree (`direct.headSource` is `snapshot`: the last copy the worker saved, or the files the service read back). The copy is
    /// one commit on top of the engine's `HEAD`, so the bundle being packaged holds both. `None` for a run that is delivered from its
    /// final bundle: nothing is compared and nothing is said. The comparison is an aid to the reader of the zip and of the run card: one
    /// that cannot be made is logged, said in one sentence ([`CopyDiffers::Unknown`]) and never fails the package. Issue 1223 (finding
    /// 14): a flattened export holds one commit of the harness and none of the engine's, so nothing is compared: the export is neither
    /// the engine's last commit nor a sign that the engine made none, and the comparison is [`CopyDiffers::Unknown`].
    async fn copy_differs(
        &self,
        repo: &Path,
        r: &PackageRequest,
        flat: Option<&Flattened>,
    ) -> Option<CopyDiffers> {
        if r.direct.head_source != HeadSource::Snapshot {
            return None;
        }
        if flat.is_some() {
            eprintln!(
                "packager: run {}: the delivered copy is an export of the harness (flattened, or rewritten after a secret repair), so EVIDENCE.md names no file that differs",
                r.run_id
            );
            return Some(CopyDiffers::Unknown);
        }
        Some(
            CopyDiffers::read(
                &self.git,
                repo,
                &r.run_id,
                &r.head_sha,
                r.base_sha.as_deref(),
            )
            .await,
        )
    }

    /// Issue 1259: what the end commit took in on top of the engine's last commit ([`EndCommit`]), for EVIDENCE.md. Read only when the
    /// zip's record holds a summary that says the end of the session made a commit (`git.committedByHarness`) and names the delivered
    /// head as the head it left (`git.headSha`), for a delivery of the final bundle that is not a flattened export; `None` otherwise, and
    /// when the head is no end commit. A read that fails is logged and says nothing: it never fails the package.
    async fn end_commit(
        &self,
        repo: &Path,
        r: &PackageRequest,
        plan: &PlanFacts,
        record: Option<&RecordFacts>,
        flat: Option<&Flattened>,
    ) -> Option<EndCommit> {
        let rec = record?;
        let named = rec.summary
            && rec.committed_by_harness == Some(true)
            && rec.head_sha.as_deref() == Some(r.head_sha.as_str());
        if !named || flat.is_some() || r.direct.head_source != HeadSource::Final || plan.read_back {
            return None;
        }
        let starts: Vec<&str> = [r.base_sha.as_deref(), plan.measured_from.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        match EndCommit::read(&self.git, repo, &r.head_sha, &starts).await {
            Ok(end) => end,
            Err(e) => {
                eprintln!(
                    "packager: run {}: what the end commit took in was not read, so EVIDENCE.md names no file of it: {e}",
                    r.run_id
                );
                None
            }
        }
    }

    /// Issue 1319: the sentence on the workflow files a pull request that takes them holds or removes (`harness_protocol::direct::pull_request_workflows`,
    /// the words of the pull request description), read from the changes between the base the validator judged the pull request from
    /// (`judgedBaseSha`, which plan-delivery writes for such a run; the empty tree without one, as the validator reads it) and the head. `None` for a run without `workflowFiles`, for a zip and
    /// for a pull request with no such file. It ends the Detail row of EVIDENCE.md; the zip's copy of `evidence/direct.json` is not changed
    /// by it. A read that fails is logged and never fails the package.
    async fn pull_request_holds(&self, repo: &Path, r: &PackageRequest) -> Option<String> {
        if r.target != DeliveryTarget::PullRequest || !r.workflow_files {
            return None;
        }
        let base = r.judged_base_sha.as_deref().unwrap_or(EMPTY_TREE);
        match self.git.diff_tree(repo, base, &r.head_sha).await {
            Ok(changes) => {
                // Review of issue 1319: the files the pull request holds, and the ones it removes.
                let workflows = |removed: bool| -> Vec<String> {
                    changes
                        .iter()
                        .filter(|c| {
                            (c.status == 'D') == removed
                                && protected(&c.path) == Some(Protected::Workflow)
                        })
                        .map(|c| c.path.clone())
                        .collect()
                };
                harness_protocol::direct::pull_request_workflows(
                    &workflows(false),
                    &workflows(true),
                )
            }
            Err(e) => {
                eprintln!(
                    "packager: run {}: the changes of the pull request were not read, so EVIDENCE.md names no workflow file: {e}",
                    r.run_id
                );
                None
            }
        }
    }

    /// The sentence on a workflow file or a root build specification that the zip of a zip-only run holds
    /// (`harness_protocol::direct::zip_holds`), read from the changes of the bundle being packaged: the paths changed between a base and
    /// the head and present at the head. The base is `judgedBaseSha`, the plan's `validate.baseSha`, or the empty tree without one, so
    /// for a bundle that holds that base the sentence names the files the bundle validator reports under `findings` and the run card
    /// names, also for a follow-up of a run that was not delivered, whose judged range begins before the staged base. When the bundle
    /// does not hold the judged base (the zip of a flattened export is one root commit, issue 1223), the changes are read from the empty
    /// tree instead: the sentence then names every such file the zip holds, which can be more than the run card names (a file the
    /// judged base held already). `None` for a pull-request run and for a zip with no such file. The sentence is an aid to the reader
    /// of the zip: a read of the changes that fails is logged and never fails the package.
    async fn zip_holds(&self, repo: &Path, r: &PackageRequest) -> Option<String> {
        if r.target != DeliveryTarget::Zip {
            return None;
        }
        // Issue 1223 (finding 14): the zip of a flattened export is one root commit, and its bundle does not hold the base it was judged
        // from. The changes are then read from the empty tree: every such file the zip holds is named, so the sentence is kept (it may
        // name a file the base held already, which the zip holds too). A read of the base that fails is logged as a failed read below.
        let judged = r.judged_base_sha.as_deref().unwrap_or(EMPTY_TREE);
        let base =
            if judged != EMPTY_TREE && matches!(self.git.rev_parse(repo, judged).await, Ok(None)) {
                EMPTY_TREE
            } else {
                judged
            };
        let changes = match self.git.diff_tree(repo, base, &r.head_sha).await {
            Ok(c) => c,
            Err(e) => {
                eprintln!(
                    "packager: run {}: the changes of the zip were not read, so EVIDENCE.md names no workflow file: {e}",
                    r.run_id
                );
                return None;
            }
        };
        let paths = |kind: Protected| -> Vec<String> {
            changes
                .iter()
                .filter(|c| c.status != 'D' && protected(&c.path) == Some(kind))
                .map(|c| c.path.clone())
                .collect()
        };
        harness_protocol::direct::zip_holds(
            &paths(Protected::Workflow),
            &paths(Protected::Buildspec),
        )
    }

    /// Uploads `file` to `key` with its SHA-256 and records the `ART#<id>` item.
    async fn publish(
        &self,
        run_id: &str,
        id: &str,
        kind: ArtifactKind,
        key: &str,
        file: &Path,
        content_type: &'static str,
    ) -> Result<(), DeliveryError> {
        let (sha256, size_bytes) = sha256_file(file)?;
        self.blobs
            .put_file(
                key,
                file,
                &PutMeta {
                    content_type,
                    sha256_hex: sha256.clone(),
                },
            )
            .await?;
        self.artifacts
            .put_artifact(&ArtifactItem {
                run_id: run_id.to_string(),
                artifact_id: id.to_string(),
                kind,
                s3_uri: format!("s3://{}/{key}", self.bucket),
                sha256,
                size_bytes,
            })
            .await
    }
}

/// Writes the zip: git's `src/` entries copied raw (when given), then `rest` in path order, then
/// the manifest.
fn write_zip(
    out: &Path,
    src_zip: Option<&Path>,
    top: &str,
    rest: &BTreeMap<String, Body>,
    when: DateTime,
) -> Result<(), DeliveryError> {
    let mut zw = ZipWriter::new(BufWriter::new(File::create(out)?));
    let mut manifest: BTreeMap<String, String> = BTreeMap::new();
    let top_slash = format!("{top}/");

    if let Some(src_zip) = src_zip {
        copy_src(&mut zw, &mut manifest, src_zip, &top_slash)?;
    }
    write_rest(zw, manifest, &top_slash, rest, when)
}

/// `S_IFMT` and `S_IFLNK` of a Unix mode.
const IFMT: u32 = 0o170_000;
const IFLNK: u32 = 0o120_000;

/// The top-level file that lists the symbolic links of `src/`, written only when `src/` holds one.
pub const LINKS_FILE: &str = "LINKS.json";

/// One symbolic link of `src/` as [`LINKS_FILE`] lists it: its path below the top folder, written as the manifest writes
/// paths (`src/link.py`), and its link text, exactly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SrcLink {
    pub path: String,
    pub target: String,
}

/// The target of the link `name`: a zip entry holds it as text, so one that is not UTF-8 is refused by name.
fn link_target(name: &str, body: Vec<u8>) -> Result<String, DeliveryError> {
    String::from_utf8(body).map_err(|_| {
        DeliveryError::invalid(format!(
            "the symbolic link {name} has a target that is not UTF-8, which a zip entry cannot hold verbatim"
        ))
    })
}

/// The symbolic links among git's `src/` entries, sorted by path. A target that is not UTF-8 is refused as
/// [`copy_src`] refuses it.
fn src_links(src_zip: &Path, top_slash: &str) -> Result<Vec<SrcLink>, DeliveryError> {
    let mut src = ZipArchive::new(File::open(src_zip)?).map_err(zip_err)?;
    let mut links = Vec::new();
    for i in 0..src.len() {
        let mut f = src.by_index(i).map_err(zip_err)?;
        if f.is_dir() || !f.unix_mode().is_some_and(|m| m & IFMT == IFLNK) {
            continue;
        }
        let mut body = Vec::new();
        f.read_to_end(&mut body)?;
        let entry_name = f.name().map_err(zip_err)?.into_owned();
        let name = entry_name
            .strip_prefix(top_slash)
            .unwrap_or(entry_name.as_str())
            .to_string();
        let target = link_target(&name, body)?;
        links.push(SrcLink { path: name, target });
    }
    links.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(links)
}

/// The bytes of [`LINKS_FILE`]: one JSON array of `{"path", "target"}` objects in path order, pretty-printed with a final newline.
/// They depend only on the links, so the same inputs give the same zip on every machine. `None` when `src/` holds no link: such a
/// zip has no [`LINKS_FILE`].
pub fn links_json(links: &[SrcLink]) -> Result<Option<Vec<u8>>, DeliveryError> {
    if links.is_empty() {
        return Ok(None);
    }
    let mut out = serde_json::to_vec_pretty(links)
        .map_err(|e| DeliveryError::invalid(format!("{LINKS_FILE}: {e}")))?;
    out.push(b'\n');
    Ok(Some(out))
}

/// git's `src/` entries into the zip and the manifest. Entries are copied raw, which keeps git's bytes, compression, time and Unix
/// attributes as git wrote them (zip 9 copies an entry's attributes unchanged): a plain file has none, so it has no mode and reads as
/// 100644, and an executable keeps its mode. A link entry is written again with `add_symlink` (same name, target and time), so a
/// link's mode (0120777) and target do not depend on the raw copy and `src/` is the head tree with its modes. A link gets no manifest
/// line: an unzip program makes it a link, which `sha256sum -c` would read through; [`LINKS_FILE`] lists it with its target
/// and has a manifest line of its own.
fn copy_src<W: Write + std::io::Seek>(
    zw: &mut ZipWriter<W>,
    manifest: &mut BTreeMap<String, String>,
    src_zip: &Path,
    top_slash: &str,
) -> Result<(), DeliveryError> {
    let mut src = ZipArchive::new(File::open(src_zip)?).map_err(zip_err)?;
    for i in 0..src.len() {
        let mut link = None;
        {
            let mut f = src.by_index(i).map_err(zip_err)?;
            if !f.is_dir() {
                let mut body = Vec::new();
                f.read_to_end(&mut body)?;
                let entry_name = f.name().map_err(zip_err)?.into_owned();
                let name = entry_name
                    .strip_prefix(top_slash)
                    .unwrap_or(entry_name.as_str());
                if f.unix_mode().is_some_and(|m| m & IFMT == IFLNK) {
                    let target = link_target(name, body)?;
                    link = Some((entry_name.clone(), target, f.last_modified()));
                } else {
                    manifest.insert(name.to_string(), sha256_hex(&body));
                }
            }
        }
        match link {
            Some((name, target, when)) => {
                let opts =
                    SimpleFileOptions::default().last_modified_time(when.unwrap_or_default());
                zw.add_symlink(name, target, opts).map_err(zip_err)?;
            }
            None => {
                let raw = src.by_index_raw(i).map_err(zip_err)?;
                zw.raw_copy_file(raw).map_err(zip_err)?;
            }
        }
    }
    Ok(())
}

/// `rest` in path order, then `MANIFEST.sha256`.
fn write_rest<W: Write + std::io::Seek>(
    mut zw: ZipWriter<W>,
    mut manifest: BTreeMap<String, String>,
    top_slash: &str,
    rest: &BTreeMap<String, Body>,
    when: DateTime,
) -> Result<(), DeliveryError> {
    let deflated = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(when)
        .unix_permissions(0o644);
    for (rel, body) in rest {
        let name = format!("{top_slash}{rel}");
        match body {
            Body::Bytes(b) => {
                zw.start_file(name, deflated).map_err(zip_err)?;
                zw.write_all(b)?;
                manifest.insert(rel.clone(), sha256_hex(b));
            }
            Body::File(p) => {
                let (sha, size) = sha256_file(p)?;
                // A bundle is already compressed; evidence objects deflate.
                let opts = if rel == "repo.bundle" {
                    deflated.compression_method(CompressionMethod::Stored)
                } else {
                    deflated
                }
                .large_file(size >= u64::from(u32::MAX));
                zw.start_file(name, opts).map_err(zip_err)?;
                std::io::copy(&mut File::open(p)?, &mut zw)?;
                manifest.insert(rel.clone(), sha);
            }
        }
    }

    let text: String = manifest
        .iter()
        .map(|(p, h)| format!("{h}  {p}\n"))
        .collect();
    zw.start_file(format!("{top_slash}MANIFEST.sha256"), deflated)
        .map_err(zip_err)?;
    zw.write_all(text.as_bytes())?;
    let mut inner = zw.finish().map_err(zip_err)?;
    inner.flush()?;
    Ok(())
}
