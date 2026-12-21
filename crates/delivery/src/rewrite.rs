//! Issue 1340: the run's commits kept after a secret repair. A run that the delivery gate refused only for secret findings gets one repair
//! attempt; the validation after it (`ValidateRequest.flatten`) keeps the run's commits when it can, and builds the flattened export of
//! [`crate::export`] when it cannot.
//!
//! - The first refusal records where each flagged value is ([`SpansRecord`] at [`spans_key`]): the commit, the path, the blob and the
//!   value's byte interval in that blob, read from the pinned gitleaks' columns and redacted match ([`crate::validator::value_span`]). The
//!   record holds no value, no line and no match.
//! - The flatten call keeps the history when every condition holds, in this order, each with its reason word ([`NotKept`]): the stage's
//!   setting is `keep` (`setting`); the record is this run's, of the request's base and of the request's head or an ancestor of it
//!   (`no-record`); the range holds no merge commit (`merges`); every finding resolved (`spans`); the time left is at least twice the
//!   recorded scan time (`time`). It then rewrites every commit of `base..head` in order: in every blob of each commit's tree each literal
//!   occurrence of a flagged value, matched on the original bytes, becomes `REDACTED`; modes, paths, symbolic links and submodule entries are
//!   kept; each commit keeps its author, committer, dates and message, with the trailer `Harness-Rewritten-From: <old>`, and carries no
//!   signature. A commit whose message or header holds a flagged value or a line the harness writes stops it (`message`); the rewritten
//!   tip must hold the tree of the head (`tree-differs`; a tree entry name that holds a flagged value is such a case too, since no path is
//!   renamed); the rewritten commits must pass every rule again (`scan`). Only then is it published.
//! - Review of issue 1340: an error of the attempt (`error`) and a rewritten bundle over the bundle limit (`bundle-size`) flatten too, and
//!   the marker [`KeepAttempt`] at [`attempt_key`], written before the rewrite, makes a later validation of the same head flatten at once
//!   when that attempt never ended (`interrupted`).
//! - Issue 1451: the attempt reads its marker again right before it publishes and flattens with `interrupted` when the marker is no
//!   longer its own (a retried invocation found it unfinished and marked it); the time left is checked again while the commits, trees
//!   and blobs are read and the commits written ([`Budget`], the same margin), and stops with `time`; the validation that answers an
//!   interrupted attempt marks the marker `interrupted` before its flattened export, so every later validation of that head flattens
//!   without the rewrite.
//! - The flagged values live only in the validator's memory: never in a log line, a command argument, an error text or a file.

use crate::checks::harness_ref;
use crate::error::DeliveryError;
use crate::export::{CommitMap, EXPORT_TRAILER, ExportKind, ExportRecord, export_key};
use crate::files::sha256_file;
use crate::ports::{Blobs, PutMeta};
use crate::validator::{
    SecretScanner, SpanFinding, ValidateOutput, ValidateRequest, Validator, value_span,
};
use harness_protocol::store::s3::verified_bundle_key;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

/// The text each flagged value becomes.
pub const REDACTED: &[u8] = b"REDACTED";

/// The trailer of a rewritten commit's message that names the commit it was rewritten from, read back by
/// [`crate::export::delivered_head`].
pub const REWRITTEN_TRAILER: &str = "Harness-Rewritten-From: ";

/// The stage setting that chooses what a delivery after a secret repair does.
pub const SETTING: &str = "HAMH_SECRET_REPAIR_HISTORY";

/// What a delivery after a secret repair does with the run's commits: `keep` (the default) keeps them when it can; `flatten` delivers
/// the final tree as one new commit, as before issue 1340.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepairHistory {
    #[default]
    Keep,
    Flatten,
}

impl RepairHistory {
    /// The setting's value as the function environment holds it: unset or `keep` keeps, `flatten` flattens (either in any case); any
    /// other value is refused with the sentence that names the setting.
    pub fn from_setting(value: Option<&str>) -> Result<RepairHistory, String> {
        match value {
            None => Ok(RepairHistory::Keep),
            Some(v) if v.eq_ignore_ascii_case("keep") => Ok(RepairHistory::Keep),
            Some(v) if v.eq_ignore_ascii_case("flatten") => Ok(RepairHistory::Flatten),
            Some(v) => Err(format!("{SETTING} must be keep or flatten, got {v:?}")),
        }
    }
}

/// `runs/<run>/deliverable/secret-spans.json`: where the first refusal found each flagged value ([`SpansRecord`]).
pub fn spans_key(run_id: &str) -> String {
    format!("runs/{run_id}/deliverable/secret-spans.json")
}

/// Review of issue 1340: `runs/<run>/deliverable/keep-attempt.json`, beside [`spans_key`]: the marker of a keep attempt ([`KeepAttempt`]).
pub fn attempt_key(run_id: &str) -> String {
    format!("runs/{run_id}/deliverable/keep-attempt.json")
}

/// Review of issue 1340: the marker a keep attempt writes before the rewrite starts: the request's head and the start time (milliseconds
/// since the Unix epoch), and the end time once the attempt ended by itself (kept, or stopped by a condition or an error before the flattened export is built). A validation of the same head that finds a
/// marker without an end flattens at once ([`NotKept::Interrupted`]): the attempt that wrote it did not finish (a process out of memory or
/// time while it read the trees), and a second try would end the same way. Issue 1451: the validation that answers such a marker ends
/// it with `interrupted: true` before its flattened export, and a marker of the same head with that member flattens at once too. It holds no value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepAttempt {
    pub head_sha: String,
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// Issue 1451: the attempt was answered by the flattened export of [`NotKept::Interrupted`]; a marker of an earlier release has no
    /// member and reads `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

impl KeepAttempt {
    /// Whether a validation of `head` that finds this marker flattens at once: it is of `head` and its attempt never ended, or ended
    /// interrupted (issue 1451).
    pub fn stops(&self, head: &str) -> bool {
        self.head_sha == head && (self.finished_at.is_none() || self.interrupted)
    }
}

/// Issue 1451: the time the keep attempt may still spend: the function's deadline and the margin the check before the rewrite holds,
/// twice the recorded scan time. No deadline (the tests' `validate`) never runs short.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Budget {
    deadline: Option<SystemTime>,
    margin_ms: u64,
}

impl Budget {
    fn new(deadline: Option<SystemTime>, scan_ms: u64) -> Budget {
        Budget {
            deadline,
            margin_ms: scan_ms.saturating_mul(2),
        }
    }

    /// Whether less time is left before the deadline than the margin.
    fn short(&self) -> bool {
        self.deadline.is_some_and(|deadline| {
            let left = deadline
                .duration_since(SystemTime::now())
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            left < self.margin_ms
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The record of a refusal for secret findings: the run, the range it judged, the wall time of its secret scan and where each finding's
/// value is. It holds no value, no line and no match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpansRecord {
    pub run_id: String,
    pub base_sha: Option<String>,
    pub head_sha: String,
    pub scan_ms: u64,
    pub findings: Vec<SpanEntry>,
}

/// One finding of a [`SpansRecord`]: the blob of `commit:path` and the value's byte interval in it (`start` inclusive, `end` exclusive),
/// or `unresolved` (no position, out of bounds, no exact split).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanEntry {
    pub rule_id: String,
    pub path: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unresolved: bool,
}

/// Why the run's commits were not kept: the reason word the flattened record names (`historyNotKept`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotKept {
    /// The stage's setting is `flatten`.
    Setting,
    /// No record of this run, of the request's base and of its head or an ancestor of it.
    NoRecord,
    /// The range holds a merge commit.
    Merges,
    /// A finding did not resolve to a value's bytes, or a replacement would form a flagged value again.
    Spans,
    /// Less time is left before the function's deadline than twice the recorded scan time.
    Time,
    /// A commit's message or header holds a flagged value or a line the harness writes.
    Message,
    /// The rewritten tip's tree is not the head's (a flagged value is in the head's tree, or in a tree entry's name).
    TreeDiffers,
    /// The rewritten commits do not pass the rules again.
    Scan,
    /// Review of issue 1340: an error stopped the attempt (a git or parse error of the rewrite, the scan or the publish); its type goes to
    /// the log line, never its text.
    Error,
    /// Review of issue 1340: the rewritten bundle is over the request's bundle limit.
    BundleSize,
    /// Review of issue 1340: an earlier attempt for the same head started and did not finish ([`KeepAttempt`]): the process that ran it
    /// ran out of memory or time, so it is not tried again.
    Interrupted,
}

impl NotKept {
    pub fn word(self) -> &'static str {
        match self {
            NotKept::Setting => "setting",
            NotKept::NoRecord => "no-record",
            NotKept::Merges => "merges",
            NotKept::Spans => "spans",
            NotKept::Time => "time",
            NotKept::Message => "message",
            NotKept::TreeDiffers => "tree-differs",
            NotKept::Scan => "scan",
            NotKept::Error => "error",
            NotKept::BundleSize => "bundle-size",
            NotKept::Interrupted => "interrupted",
        }
    }
}

/// The sentence that says why the run's commits were not kept, for a reason word of [`NotKept`]: EVIDENCE.md's `## Flattened history`
/// ends with it, and run-session's run card says the same words (`crates/run-session/tests/i1340_rewritten_notice.rs` holds them
/// equal). An unknown word gets the sentence without a reason.
pub fn reason_sentence(word: &str) -> String {
    let why = match word {
        "setting" => "the stage's setting HAMH_SECRET_REPAIR_HISTORY is flatten",
        "no-record" => {
            "it had no record of where the scan found the flagged strings in this run's commits"
        }
        "merges" => "the run's commits hold a merge commit",
        "spans" => "it could not find the exact bytes of every flagged string",
        "time" => "too little time was left to rewrite the commits and scan them again",
        "message" => {
            "a commit message or author line holds a flagged string or a trailer line that the harness writes"
        }
        "tree-differs" => {
            "replacing the flagged strings would change the final tree the run tested, or a flagged string is in a path"
        }
        "scan" => "the rewritten commits did not pass the delivery checks again",
        "error" => "an error stopped the rewrite of the commits",
        "bundle-size" => "the rewritten commits made a bundle over the size limit",
        "interrupted" => "an earlier attempt to rewrite the commits did not finish",
        _ => return "The harness did not keep the run's commits.".to_string(),
    };
    format!("The harness did not keep the run's commits because {why}.")
}

/// One finding resolved to the blob its value is in and the value's byte interval there.
struct Resolved {
    blob: String,
    range: std::ops::Range<usize>,
}

/// Resolves `f` against the repository: the blob of `commit:path`, the start lines of the commit's hunks (which fix the column origin)
/// and the exact split of the redacted match. `None` when any part of it does not resolve.
async fn resolve<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    f: &SpanFinding,
    hunks: &mut BTreeMap<String, BTreeMap<String, Vec<u64>>>,
) -> Result<Option<Resolved>, DeliveryError> {
    let Some(pos) = &f.position else {
        return Ok(None);
    };
    let spec = format!("{}:{}", f.finding.commit, f.finding.file);
    let Some(blob) = v.git.object_id(repo, &spec).await? else {
        return Ok(None);
    };
    if !hunks.contains_key(&f.finding.commit) {
        let starts = v.git.hunk_starts(repo, &f.finding.commit).await?;
        hunks.insert(f.finding.commit.clone(), starts);
    }
    let first = hunks
        .get(&f.finding.commit)
        .and_then(|m| m.get(&f.finding.file))
        .map(|starts| starts.contains(&pos.start_line));
    let Ok(mut bytes) = v.git.objects(repo, &[blob.as_str()], "blob").await else {
        return Ok(None);
    };
    let bytes = bytes.pop().unwrap_or_default();
    // The patch names the line's place in its hunk; a path the patch does not show plainly (git quotes it) is split both ways and must
    // fit one.
    let range = match first {
        Some(first) => crate::validator::value_span_in_hunk(&bytes, pos, first),
        None => value_span(&bytes, pos),
    };
    Ok(range.map(|range| Resolved { blob, range }))
}

impl<B: Blobs, S: SecretScanner> Validator<B, S> {
    /// Issue 1340: writes [`SpansRecord`] for a validation that is not a flatten call and ended refused with secret findings. A write
    /// that fails is logged and changes no answer: the later flatten call then has no record and flattens.
    pub(crate) async fn publish_spans(
        &self,
        repo: &Path,
        work: &Path,
        r: &ValidateRequest,
        spans: &[SpanFinding],
        scan_ms: u64,
    ) {
        let mut hunks = BTreeMap::new();
        let mut findings = Vec::with_capacity(spans.len());
        for f in spans {
            let resolved = match resolve(self, repo, f, &mut hunks).await {
                Ok(r) => r,
                Err(e) => {
                    eprintln!(
                        "bundle-validator: run {}: a finding of the secret scan was not resolved: {}",
                        r.run_id,
                        e.error_type()
                    );
                    None
                }
            };
            findings.push(SpanEntry {
                rule_id: f.finding.rule_id.clone(),
                path: f.finding.file.clone(),
                commit: f.finding.commit.clone(),
                unresolved: resolved.is_none(),
                start: resolved.as_ref().map(|x| x.range.start as u64),
                end: resolved.as_ref().map(|x| x.range.end as u64),
                blob: resolved.map(|x| x.blob),
            });
        }
        let record = SpansRecord {
            run_id: r.run_id.clone(),
            base_sha: r.base_sha.clone(),
            head_sha: r.head_sha.clone(),
            scan_ms,
            findings,
        };
        let file = work.join("secret-spans.json");
        let written = match serde_json::to_vec(&record) {
            Ok(bytes) => std::fs::write(&file, bytes).map_err(DeliveryError::from),
            Err(e) => Err(DeliveryError::unavailable(e.to_string())),
        };
        let put = match written.and_then(|()| sha256_file(&file)) {
            Ok((sha256_hex, _)) => {
                let meta = PutMeta {
                    content_type: "application/json",
                    sha256_hex,
                };
                self.blobs
                    .put_file(&spans_key(&r.run_id), &file, &meta)
                    .await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = put {
            eprintln!(
                "bundle-validator: run {}: the record of the flagged places was not written, so a delivery after the repair flattens the history: {e}",
                r.run_id
            );
        }
    }
}

/// `bytes` with each literal occurrence of a value of `values` (longest first, so a value that holds another is matched whole) replaced
/// by [`REDACTED`], matched on the original bytes from the left. `None` when nothing was replaced.
fn replace_values(bytes: &[u8], values: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    let mut i = 0usize;
    let mut copied = 0usize;
    while i < bytes.len() {
        match values.iter().find(|v| bytes[i..].starts_with(v)) {
            Some(v) => {
                let o = out.get_or_insert_with(|| Vec::with_capacity(bytes.len()));
                o.extend_from_slice(&bytes[copied..i]);
                o.extend_from_slice(REDACTED);
                i += v.len();
                copied = i;
            }
            None => i += 1,
        }
    }
    out.map(|mut o| {
        o.extend_from_slice(&bytes[copied..]);
        o
    })
}

fn holds_any(bytes: &[u8], values: &[Vec<u8>]) -> bool {
    values
        .iter()
        .any(|v| bytes.windows(v.len()).any(|w| w == v.as_slice()))
}

/// One entry of a raw tree object: its mode, its name and its object id (20 raw bytes as hex).
struct Entry {
    mode: Vec<u8>,
    name: Vec<u8>,
    id: String,
}

fn parse_tree(raw: &[u8]) -> Result<Vec<Entry>, DeliveryError> {
    let bad = || DeliveryError::unavailable("git: a tree object cannot be read");
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < raw.len() {
        let sp = raw[at..].iter().position(|b| *b == b' ').ok_or_else(bad)? + at;
        let nul = raw[sp..].iter().position(|b| *b == 0).ok_or_else(bad)? + sp;
        let id = raw.get(nul + 1..nul + 21).ok_or_else(bad)?;
        out.push(Entry {
            mode: raw[at..sp].to_vec(),
            name: raw[sp + 1..nul].to_vec(),
            id: id.iter().map(|b| format!("{b:02x}")).collect(),
        });
        at = nul + 21;
    }
    Ok(out)
}

fn raw_id(hex: &str) -> Result<Vec<u8>, DeliveryError> {
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            hex.get(i..i + 2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| DeliveryError::unavailable("git: an object id is not hex"))
        })
        .collect()
}

/// The tree and blob rewrite of one run, memoized by object id.
struct Trees {
    trees: BTreeMap<String, Vec<Entry>>,
    /// Old blob id -> new blob id, for every blob a flagged value was replaced in; a blob that is not here is kept.
    blobs: BTreeMap<String, String>,
    /// Old tree id -> new tree id.
    done: BTreeMap<String, String>,
    /// A tree entry's name holds a flagged value: no path is renamed, so the history cannot be kept.
    name_holds_value: bool,
    /// A replaced blob still holds a flagged value.
    reforms: bool,
}

/// How many objects one `git cat-file --batch` reads.
const BATCH: usize = 256;

impl Trees {
    /// Reads every tree reachable from `roots` and every blob they name, and writes the blobs a flagged value was replaced in. Issue 1451:
    /// after each batch of trees and of blobs it stops with [`NotKept::Time`] when `budget` runs short.
    async fn load(
        git: &crate::git::Git,
        repo: &Path,
        roots: &[String],
        values: &[Vec<u8>],
        budget: Budget,
    ) -> Result<Result<Trees, NotKept>, DeliveryError> {
        let mut t = Trees {
            trees: BTreeMap::new(),
            blobs: BTreeMap::new(),
            done: BTreeMap::new(),
            name_holds_value: false,
            reforms: false,
        };
        let mut frontier: Vec<String> = roots
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut blob_ids: BTreeSet<String> = BTreeSet::new();
        while !frontier.is_empty() {
            let mut next = BTreeSet::new();
            for chunk in frontier.chunks(BATCH) {
                let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
                for (id, raw) in chunk.iter().zip(git.objects(repo, &ids, "tree").await?) {
                    let entries = parse_tree(&raw)?;
                    for e in &entries {
                        t.name_holds_value |= holds_any(&e.name, values);
                        match e.mode.as_slice() {
                            b"40000" => {
                                if !t.trees.contains_key(&e.id) {
                                    next.insert(e.id.clone());
                                }
                            }
                            // A submodule entry names a commit of another repository: it is kept as it is.
                            b"160000" => {}
                            _ => {
                                blob_ids.insert(e.id.clone());
                            }
                        }
                    }
                    t.trees.insert(id.clone(), entries);
                }
                if budget.short() {
                    return Ok(Err(NotKept::Time));
                }
            }
            frontier = next
                .into_iter()
                .filter(|id| !t.trees.contains_key(id))
                .collect();
        }
        let blob_ids: Vec<String> = blob_ids.into_iter().collect();
        for chunk in blob_ids.chunks(BATCH) {
            let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
            for (id, bytes) in chunk.iter().zip(git.objects(repo, &ids, "blob").await?) {
                if let Some(new) = replace_values(&bytes, values) {
                    // A value that `REDACTED` and its neighbours would form again is not replaced: the attempt stops.
                    t.reforms |= holds_any(&new, values);
                    let written = git.write_object(repo, "blob", new).await?;
                    t.blobs.insert(id.clone(), written);
                }
            }
            if budget.short() {
                return Ok(Err(NotKept::Time));
            }
        }
        Ok(Ok(t))
    }

    /// The id of tree `id` with every replaced blob in it, written when it changed (bottom up, each tree once).
    async fn rewrite(
        &mut self,
        git: &crate::git::Git,
        repo: &Path,
        id: &str,
    ) -> Result<String, DeliveryError> {
        let mut stack: Vec<(String, bool)> = vec![(id.to_string(), false)];
        while let Some((tree, children_done)) = stack.pop() {
            if self.done.contains_key(&tree) {
                continue;
            }
            let entries = self
                .trees
                .get(&tree)
                .ok_or_else(|| DeliveryError::unavailable("git: a tree was not read"))?;
            if !children_done {
                stack.push((tree.clone(), true));
                for e in entries {
                    if e.mode.as_slice() == b"40000" && !self.done.contains_key(&e.id) {
                        stack.push((e.id.clone(), false));
                    }
                }
                continue;
            }
            let mut changed = false;
            let mut raw = Vec::new();
            for e in entries {
                let new = match e.mode.as_slice() {
                    b"40000" => self
                        .done
                        .get(&e.id)
                        .cloned()
                        .unwrap_or_else(|| e.id.clone()),
                    b"160000" => e.id.clone(),
                    _ => self
                        .blobs
                        .get(&e.id)
                        .cloned()
                        .unwrap_or_else(|| e.id.clone()),
                };
                changed |= new != e.id;
                raw.extend_from_slice(&e.mode);
                raw.push(b' ');
                raw.extend_from_slice(&e.name);
                raw.push(0);
                raw.extend_from_slice(&raw_id(&new)?);
            }
            let new = if changed {
                git.write_object(repo, "tree", raw).await?
            } else {
                tree.clone()
            };
            self.done.insert(tree, new);
        }
        self.done
            .get(id)
            .cloned()
            .ok_or_else(|| DeliveryError::unavailable("git: a tree was not rewritten"))
    }
}

/// The parts of a raw commit object the rewrite reads: its headers after `tree` and `parent` (author, committer, encoding and the rest,
/// without a signature or a merge tag) and its message.
struct RawCommit {
    tree: String,
    headers: Vec<u8>,
    message: Vec<u8>,
}

fn parse_commit(raw: &[u8]) -> Result<RawCommit, DeliveryError> {
    let bad = || DeliveryError::unavailable("git: a commit object cannot be read");
    let split = raw
        .windows(2)
        .position(|w| w == b"\n\n")
        .map_or((raw, &raw[raw.len()..]), |i| (&raw[..i + 1], &raw[i + 2..]));
    let (head, message) = split;
    let mut tree = None;
    let mut headers = Vec::new();
    let mut skipping = false;
    for line in head.split_inclusive(|b| *b == b'\n') {
        // A continuation line belongs to the header before it.
        if line.starts_with(b" ") {
            if !skipping {
                headers.extend_from_slice(line);
            }
            continue;
        }
        skipping = false;
        if let Some(t) = line.strip_prefix(b"tree ") {
            tree = Some(String::from_utf8_lossy(t).trim().to_string());
        } else if line.starts_with(b"parent ") {
        } else if line.starts_with(b"gpgsig") || line.starts_with(b"mergetag ") {
            // No signature is carried: it would not verify on the rewritten commit.
            skipping = true;
        } else {
            headers.extend_from_slice(line);
        }
    }
    Ok(RawCommit {
        tree: tree.ok_or_else(bad)?,
        headers,
        message: message.to_vec(),
    })
}

/// Whether a commit message holds a line that only the harness writes: a rewritten commit's trailer or a flattened export's.
fn names_an_export(message: &[u8]) -> bool {
    message.split(|b| *b == b'\n').any(|l| {
        l.starts_with(REWRITTEN_TRAILER.trim_end().as_bytes())
            || l.starts_with(EXPORT_TRAILER.trim_end().as_bytes())
    })
}

/// The rewritten range: each commit and the commit it became, in order, and how many of them had their tree changed.
struct Rewritten {
    tip: String,
    commits: Vec<CommitMap>,
    changed: u64,
}

/// Why an attempt stopped: a condition that failed or an error; either way the history is flattened (review of issue 1340: an error of the
/// keep path is [`NotKept::Error`], never the caller's).
enum Stop {
    NotKept(NotKept),
    Error(DeliveryError),
}

impl From<DeliveryError> for Stop {
    fn from(e: DeliveryError) -> Self {
        Stop::Error(e)
    }
}

/// Issue 1340: the validation after the repair attempt (`flatten: true`). It keeps the run's commits when every condition of the module
/// holds ([`keep`]); when one fails it builds today's flattened export ([`crate::export::flatten`]), whose record names the reason word.
/// Review of issue 1340: an error of the keep path never makes a delivery fail that flattening would make. An error of the keep path (a git or parse error,
/// a scan that did not finish, a publish that failed) flattens with `error` and logs the error's type, never its text; a rewritten bundle
/// over the limit flattens with `bundle-size`; an earlier attempt for the same head that did not finish flattens with `interrupted`. Only
/// an error of the flattened export itself is the caller's, which the machine retries. A process that ends before it answers (out of
/// memory or time) is not retried by the run machine; its marker serves a later validation of the same head. Issue 1451: the time left is
/// checked again between the steps of the rewrite, so a rewrite that comes near the deadline stops with `time` at its next check; one
/// step longer than the margin can still run the function out of time.
pub(crate) async fn after_repair<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    work: &Path,
    r: &ValidateRequest,
    deadline: Option<SystemTime>,
) -> Result<ValidateOutput, DeliveryError> {
    let mut attempt: Option<KeepAttempt> = None;
    let (why, error) = match keep(v, repo, work, r, deadline, &mut attempt).await {
        Ok(out) => {
            // Review of the issue 1451 fix: a retry can mark the marker interrupted after this attempt's read before publish and
            // before this end; the end is written only over the attempt's own marker, so that mark stays and a later validation of
            // the head flattens without the rewrite.
            finish_own_attempt(v, work, r, attempt).await;
            return Ok(out);
        }
        Err(Stop::NotKept(why)) => (why, None),
        Err(Stop::Error(e)) => (NotKept::Error, Some(e.error_type())),
    };
    let word = match error {
        Some(kind) => format!("{}: {kind}", why.word()),
        None => why.word().to_string(),
    };
    eprintln!(
        "bundle-validator: run {}: the run's commits are not kept ({word}); the final tree is delivered as one commit",
        r.run_id
    );
    // The attempt ended by itself here, before the flattened export is built: a retry after a failed export names this reason again
    // and is not taken for an interrupted attempt. Issue 1451: an interrupted attempt is marked finished and `interrupted` before its
    // flattened export too. A keep attempt of the same head that is still running reads the marker again before it publishes and then
    // flattens as well, so the export this validation writes is not overwritten by a rewrite; every later validation of the head
    // flattens again. An export that fails puts the marker back as this validation found it (the machine retries the validation, and
    // the retry flattens at once again), so the marker of an interrupted attempt is superseded only by the export that answers it.
    if why == NotKept::Interrupted {
        let found = attempt.clone();
        finish_attempt(v, work, r, attempt, true).await;
        let out = crate::export::flatten(v, repo, work, r, Some(why.word())).await;
        if out.is_err()
            && let Some(found) = found
            && let Err(e) = put_attempt(v, work, r, &found).await
        {
            eprintln!(
                "bundle-validator: run {}: the marker of the interrupted keep attempt was not put back, so it stays interrupted: {}",
                r.run_id,
                e.error_type()
            );
        }
        return out;
    }
    finish_attempt(v, work, r, attempt, false).await;
    crate::export::flatten(v, repo, work, r, Some(why.word())).await
}

/// Review of issue 1340: the marker of an earlier keep attempt, when one can be read; `None` when there is none. Without `s3:ListBucket` S3
/// answers AccessDenied for a key that does not exist, so that answer reads as none, as for the record of the flagged places.
async fn read_attempt<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    work: &Path,
    r: &ValidateRequest,
) -> Result<Option<KeepAttempt>, DeliveryError> {
    let file = work.join("keep-attempt.read.json");
    match v.blobs.get_to_file(&attempt_key(&r.run_id), &file).await {
        Ok(Some(_)) => {}
        Ok(None) | Err(DeliveryError::AccessDenied(_)) => return Ok(None),
        Err(e) => return Err(e),
    }
    serde_json::from_slice(&std::fs::read(&file)?)
        .map(Some)
        .map_err(|_| DeliveryError::unavailable("the marker of a keep attempt cannot be read"))
}

/// Writes the marker `attempt` at [`attempt_key`].
async fn put_attempt<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    work: &Path,
    r: &ValidateRequest,
    attempt: &KeepAttempt,
) -> Result<(), DeliveryError> {
    let file = work.join("keep-attempt.json");
    std::fs::write(&file, serde_json::to_vec(attempt).unwrap_or_default())?;
    let (sha256_hex, _) = sha256_file(&file)?;
    let meta = PutMeta {
        content_type: "application/json",
        sha256_hex,
    };
    v.blobs
        .put_file(&attempt_key(&r.run_id), &file, &meta)
        .await
}

/// Review of issue 1340: marks the keep attempt of this validation finished once it ended by itself: after the kept history was published,
/// or when a condition or an error stopped it, before the flattened export is built. A later validation of the same head (a retry after an
/// export that failed) is then not taken for an interrupted one. The marker of an interrupted attempt is ended with `interrupted`
/// before the flattened export that answers it is built, and put back as found when that export fails (issue 1451: a running keep
/// attempt of the same head sees it before it publishes, and a later validation of the head flattens again, without the rewrite). A
/// write that fails is logged: that later validation then flattens.
async fn finish_attempt<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    work: &Path,
    r: &ValidateRequest,
    attempt: Option<KeepAttempt>,
    interrupted: bool,
) {
    let Some(mut attempt) = attempt else {
        return;
    };
    attempt.finished_at = Some(now_ms());
    attempt.interrupted |= interrupted;
    if let Err(e) = put_attempt(v, work, r, &attempt).await {
        eprintln!(
            "bundle-validator: run {}: the marker of the keep attempt was not marked finished, so a later validation of the same head flattens: {}",
            r.run_id,
            e.error_type()
        );
    }
}

/// Review of the issue 1451 fix: ends the attempt that published its rewrite. The marker is read again first, and the end is written
/// only when it is still the attempt's own `started`: a retry that found it unfinished meanwhile marked it ended and `interrupted`, and
/// that mark stays, so a later validation of the head flattens without the rewrite. A marker that is gone, another, or that cannot be
/// read is not written over (logged by the error's type); the S3 writes are not conditional, so a mark that lands between this read and
/// the write is still overwritten.
async fn finish_own_attempt<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    work: &Path,
    r: &ValidateRequest,
    attempt: Option<KeepAttempt>,
) {
    // `attempt` is the attempt's own marker: `keep` sets it before the rewrite, so an attempt that published has one.
    let run = &r.run_id;
    match read_attempt(v, work, r).await {
        Ok(found) if found == attempt => {
            finish_attempt(v, work, r, attempt, false).await;
        }
        Ok(_) => eprintln!(
            "bundle-validator: run {run}: the marker of the keep attempt is no longer its own, so it is left as it is"
        ),
        Err(e) => {
            let kind = e.error_type();
            eprintln!(
                "bundle-validator: run {run}: the marker of the keep attempt cannot be read, so it is not marked finished: {kind}"
            );
        }
    }
}

/// The record of this run's refusal, when it is one for the request's base and for its head or an ancestor of it.
async fn read_record<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    work: &Path,
    r: &ValidateRequest,
) -> Result<Option<SpansRecord>, DeliveryError> {
    let file = work.join("secret-spans.read.json");
    // Without `s3:ListBucket` S3 answers AccessDenied for a key that does not exist: a run with no record (a follow-up, a refusal that ran
    // on an earlier release, a write that failed) reads as having none, and flattens, never as an error the machine does not retry.
    match v.blobs.get_to_file(&spans_key(&r.run_id), &file).await {
        Ok(Some(_)) => {}
        Ok(None) => return Ok(None),
        Err(DeliveryError::AccessDenied(e)) => {
            eprintln!(
                "bundle-validator: run {}: the record of the flagged places cannot be read, so it counts as none: {e}",
                r.run_id
            );
            return Ok(None);
        }
        Err(e) => return Err(e),
    }
    let Ok(record) = serde_json::from_slice::<SpansRecord>(&std::fs::read(&file)?) else {
        return Ok(None);
    };
    if record.run_id != r.run_id || record.base_sha != r.base_sha {
        return Ok(None);
    }
    if record.head_sha != r.head_sha
        && (v.git.rev_parse(repo, &record.head_sha).await?.as_deref()
            != Some(record.head_sha.as_str())
            || !v
                .git
                .is_ancestor(repo, &record.head_sha, &r.head_sha)
                .await?)
    {
        return Ok(None);
    }
    Ok(Some(record))
}

/// The flagged values of `record`: the bytes of each finding's interval in its blob, distinct, the longest first. `None` when a finding
/// is unresolved or its interval does not name bytes of its blob.
async fn values_of<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    record: &SpansRecord,
) -> Result<Option<Vec<Vec<u8>>>, DeliveryError> {
    let mut values: BTreeSet<Vec<u8>> = BTreeSet::new();
    if record.findings.is_empty() {
        return Ok(None);
    }
    for f in &record.findings {
        let (false, Some(blob), Some(start), Some(end)) = (f.unresolved, &f.blob, f.start, f.end)
        else {
            return Ok(None);
        };
        let Ok(mut bytes) = v.git.objects(repo, &[blob.as_str()], "blob").await else {
            return Ok(None);
        };
        let bytes = bytes.pop().unwrap_or_default();
        let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
            return Ok(None);
        };
        match bytes.get(start..end) {
            Some(value) if !value.is_empty() => {
                values.insert(value.to_vec());
            }
            _ => return Ok(None),
        }
    }
    let mut values: Vec<Vec<u8>> = values.into_iter().collect();
    values.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    Ok(Some(values))
}

/// The conditions and the rewrite, in the order of the module's list; `Ok` is the published rewritten export.
async fn keep<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    work: &Path,
    r: &ValidateRequest,
    deadline: Option<SystemTime>,
    attempt: &mut Option<KeepAttempt>,
) -> Result<ValidateOutput, Stop> {
    let not_kept = |why| Err(Stop::NotKept(why));
    if v.secret_repair_history != RepairHistory::Keep {
        return not_kept(NotKept::Setting);
    }
    // An earlier attempt for this head that started and never finished: its process ran out of memory or time, and would again. Issue
    // 1451: one that the flattened export of such an attempt ended (`interrupted`) flattens again, without the rewrite.
    if let Some(found) = read_attempt(v, work, r).await?
        && found.stops(&r.head_sha)
    {
        *attempt = Some(found);
        return not_kept(NotKept::Interrupted);
    }
    let Some(record) = read_record(v, repo, work, r).await? else {
        return not_kept(NotKept::NoRecord);
    };
    let base = r.base_sha.as_deref();
    let range = match base {
        Some(b) => format!("{b}..{}", r.head_sha),
        None => r.head_sha.clone(),
    };
    if v.git.merge_count(repo, &range).await? > 0 {
        return not_kept(NotKept::Merges);
    }
    let Some(values) = values_of(v, repo, &record).await? else {
        return not_kept(NotKept::Spans);
    };
    let budget = Budget::new(deadline, record.scan_ms);
    if budget.short() {
        return not_kept(NotKept::Time);
    }
    // The marker goes before the rewrite, whose cost grows with the trees it reads: a process that does not finish leaves it behind.
    let started = KeepAttempt {
        head_sha: r.head_sha.clone(),
        started_at: now_ms(),
        finished_at: None,
        interrupted: false,
    };
    put_attempt(v, work, r, &started).await?;
    *attempt = Some(started.clone());
    let rewritten = match rewrite_range(v, repo, &range, &r.head_sha, &values, budget).await? {
        Ok(done) => done,
        Err(why) => return not_kept(why),
    };
    // The rewritten commits are judged by every rule again, the secret scan with its rules unchanged, also the commits that the record
    // did not see (those added after the refusal).
    let judged = v
        .judge_scan(
            repo,
            work,
            r,
            base,
            &rewritten.tip,
            base,
            &rewritten.tip,
            None,
        )
        .await?;
    if !judged.violations.is_empty() {
        return not_kept(NotKept::Scan);
    }
    // Issue 1451: the run machine retries a Lambda service error while this invocation may still run, and the retry flattens when it
    // finds this attempt's marker unfinished. Right before it publishes, the attempt reads the marker again: one that is no longer the
    // marker it wrote (another start, or ended by the retry's flattened export) stops it with `interrupted`, so the rewrite is not
    // published over that export and both answers name the same flattened commit. A marker of another head is left as it is. A
    // marker that is missing (S3's AccessDenied for a key reads as missing) stops it with `interrupted`, its own marker ended so; one
    // that cannot be read (it does not parse, or S3 answers another error) stops it with `error`.
    let now = read_attempt(v, work, r).await?;
    if now.as_ref() != Some(&started) {
        *attempt = match now {
            Some(found) if found.head_sha == r.head_sha => Some(found),
            Some(_) => None,
            None => Some(started),
        };
        return not_kept(NotKept::Interrupted);
    }
    match publish(v, repo, work, r, &rewritten, values.len() as u64, judged).await? {
        Ok(out) => Ok(out),
        Err(why) => not_kept(why),
    }
}

/// Rewrites every commit of `range` (parents before children) with the flagged `values` replaced; the inner error is the condition that
/// failed. Objects it writes go to the scratch repository only. Issue 1451: it stops with [`NotKept::Time`] when `budget` runs short,
/// checked after the list of commits, after each batch of commits read, inside [`Trees::load`] and before each commit it writes.
async fn rewrite_range<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    range: &str,
    head: &str,
    values: &[Vec<u8>],
    budget: Budget,
) -> Result<Result<Rewritten, NotKept>, DeliveryError> {
    let order = v.git.commits_in_order(repo, range).await?;
    if order.last().map(|(c, _)| c.as_str()) != Some(head) {
        return Ok(Err(NotKept::Spans));
    }
    if budget.short() {
        return Ok(Err(NotKept::Time));
    }
    let mut parsed = Vec::with_capacity(order.len());
    for chunk in order.chunks(BATCH) {
        let ids: Vec<&str> = chunk.iter().map(|(c, _)| c.as_str()).collect();
        for ((old, parents), raw) in chunk.iter().zip(v.git.objects(repo, &ids, "commit").await?) {
            let c = parse_commit(&raw)?;
            // A message or a header (author, committer) that holds a flagged value, or a line the harness writes, stops the rewrite.
            if holds_any(&c.message, values)
                || holds_any(&c.headers, values)
                || names_an_export(&c.message)
            {
                return Ok(Err(NotKept::Message));
            }
            parsed.push((old.clone(), parents.clone(), c));
        }
        if budget.short() {
            return Ok(Err(NotKept::Time));
        }
    }
    let roots: Vec<String> = parsed.iter().map(|(_, _, c)| c.tree.clone()).collect();
    let mut trees = match Trees::load(&v.git, repo, &roots, values, budget).await? {
        Ok(t) => t,
        Err(why) => return Ok(Err(why)),
    };
    if trees.name_holds_value {
        return Ok(Err(NotKept::TreeDiffers));
    }
    if trees.reforms {
        return Ok(Err(NotKept::Spans));
    }
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut commits = Vec::with_capacity(parsed.len());
    let mut changed = 0u64;
    let mut tip = String::new();
    for (old, parents, c) in parsed {
        if budget.short() {
            return Ok(Err(NotKept::Time));
        }
        let tree = trees.rewrite(&v.git, repo, &c.tree).await?;
        if tree != c.tree {
            changed += 1;
        }
        let mut raw = format!("tree {tree}\n").into_bytes();
        for p in &parents {
            let p = map.get(p).unwrap_or(p);
            raw.extend_from_slice(format!("parent {p}\n").as_bytes());
        }
        raw.extend_from_slice(&c.headers);
        raw.push(b'\n');
        let trailer = format!("{REWRITTEN_TRAILER}{old}");
        raw.extend_from_slice(
            &v.git
                .add_trailer(repo, c.message, trailer.trim_end())
                .await?,
        );
        let new = v.git.write_object(repo, "commit", raw).await?;
        map.insert(old.clone(), new.clone());
        commits.push(CommitMap {
            from: old,
            to: new.clone(),
        });
        tip = new;
    }
    // The delivered tip holds exactly the tree the run tested: no flagged value is in a blob of it.
    let head_tree = v.git.object_id(repo, &format!("{head}^{{tree}}")).await?;
    let tip_tree = v.git.object_id(repo, &format!("{tip}^{{tree}}")).await?;
    if head_tree.is_none() || head_tree != tip_tree {
        return Ok(Err(NotKept::TreeDiffers));
    }
    Ok(Ok(Rewritten {
        tip,
        commits,
        changed,
    }))
}

/// Publishes the rewritten export as [`crate::export::flatten`] publishes the flattened one: the harness branch at the new tip, its
/// bundle as the run's verified bundle, the change and risk records, and `export.json` (`kind: rewritten`). A bundle over the request's
/// limit publishes nothing and is [`NotKept::BundleSize`] (review of issue 1340): the flattened export is judged against the same limit.
async fn publish<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    repo: &Path,
    work: &Path,
    r: &ValidateRequest,
    rewritten: &Rewritten,
    replaced: u64,
    judged: crate::validator::Judged,
) -> Result<Result<ValidateOutput, NotKept>, DeliveryError> {
    let mut out = ValidateOutput {
        pass: true,
        run_id: r.run_id.clone(),
        base_sha: r.base_sha.clone(),
        head_sha: r.head_sha.clone(),
        changed_files: judged.changes.len() as u64,
        violations: Vec::new(),
        findings: judged.findings,
        secret_findings: Vec::new(),
        export: None,
        verified_bundle_uri: Some(format!(
            "s3://{}/{}",
            v.bucket,
            verified_bundle_key(&r.run_id)
        )),
    };
    let hr = harness_ref(&r.run_id)?;
    v.git.update_ref(repo, hr.as_str(), &rewritten.tip).await?;
    let bundle = work.join("rewritten.bundle");
    v.git.bundle_create(repo, &bundle, &[hr.as_str()]).await?;
    let (sha256_hex, size) = sha256_file(&bundle)?;
    if size > r.limits.max_bundle_bytes {
        return Ok(Err(NotKept::BundleSize));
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
    let base = r.base_sha.as_deref();
    v.publish_changes(work, r, &rewritten.tip, base, &judged.changes)
        .await;
    v.publish_risk(repo, work, r, &rewritten.tip, base).await;
    let record = ExportRecord {
        kind: ExportKind::Rewritten,
        base_sha: r.base_sha.clone(),
        judged_base_sha: r.base_sha.clone(),
        source_head_sha: r.head_sha.clone(),
        head_sha: rewritten.tip.clone(),
        bundle_sha256: sha256_hex,
        merges: 0,
        commits: rewritten.commits.clone(),
        replaced: Some(replaced),
        changed_commits: Some(rewritten.changed),
        history_not_kept: None,
    };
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
    Ok(Ok(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<u8> {
        s.as_bytes().to_vec()
    }

    #[test]
    fn i1340_replace_values_replaces_every_literal_occurrence_longest_first() {
        let values = vec![v("abcdef"), v("abc")];
        assert_eq!(
            replace_values(b"x abcdef abc y", &values),
            Some(v("x REDACTED REDACTED y"))
        );
        assert_eq!(replace_values(b"nothing here", &values), None);
        assert_eq!(
            replace_values(b"abcabc", &values),
            Some(v("REDACTEDREDACTED"))
        );
        // Bytes that are no UTF-8 around a value are kept as they are.
        assert_eq!(
            replace_values(b"\xff abc \xfe", &values),
            Some(b"\xff REDACTED \xfe".to_vec())
        );
        // A value that `REDACTED` and the bytes after it would form again is still found by the check of the caller.
        let again = vec![v("EDq9")];
        let replaced = replace_values(b"EDq9q9", &again).unwrap();
        assert_eq!(replaced, v("REDACTEDq9"));
        assert!(holds_any(&replaced, &again));
        assert!(!holds_any(b"plain", &again));
    }

    #[test]
    fn i1340_a_tree_object_is_read_and_its_ids_written_back_raw() {
        let id = "0123456789abcdef0123456789abcdef01234567";
        let mut raw = b"100644 a.txt\0".to_vec();
        raw.extend_from_slice(&raw_id(id).unwrap());
        raw.extend_from_slice(b"40000 dir\0");
        raw.extend_from_slice(&raw_id(id).unwrap());
        let entries = parse_tree(&raw).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (entries[0].mode.as_slice(), entries[0].name.as_slice()),
            (&b"100644"[..], &b"a.txt"[..])
        );
        assert_eq!(entries[1].id, id);
        assert!(parse_tree(b"100644 cut").is_err());
        assert!(parse_tree(b"100644 a\0short").is_err());
        assert!(raw_id("zz").is_err());
    }

    #[test]
    fn i1340_a_commit_object_keeps_its_headers_but_the_signature_and_its_message() {
        let (tree, parent) = ("1".repeat(40), "2".repeat(40));
        let raw = format!(
            "tree {tree}\nparent {parent}\nauthor A <a@x> 1790337600 +0200\ncommitter C <c@x> 1790337600 -0500\n\
             encoding ISO-8859-1\ngpgsig -----BEGIN-----\n line one\n -----END-----\nmergetag object 3\n tag x\n\nSubject\n\nBody\n"
        );
        let c = parse_commit(raw.as_bytes()).unwrap();
        assert_eq!(c.tree, tree);
        assert_eq!(
            c.headers,
            b"author A <a@x> 1790337600 +0200\ncommitter C <c@x> 1790337600 -0500\nencoding ISO-8859-1\n".to_vec()
        );
        assert_eq!(c.message, b"Subject\n\nBody\n".to_vec());
        assert!(parse_commit(b"author A\n\nno tree\n").is_err());
        // A commit with no message at all.
        let bare =
            parse_commit(format!("tree {tree}\nauthor A <a@x> 1 +0000\n").as_bytes()).unwrap();
        assert!(bare.message.is_empty());
    }

    #[test]
    fn i1340_a_harness_trailer_in_a_message_is_found() {
        assert!(names_an_export(b"x\n\nHarness-Rewritten-From: abc\n"));
        assert!(names_an_export(b"x\n\nHarness-Export-Of: abc\n"));
        assert!(!names_an_export(
            b"x\n\nsee Harness-Export-Of: abc in the text\n"
        ));
    }

    #[test]
    fn i1340_the_setting_and_the_reason_words() {
        assert_eq!(RepairHistory::from_setting(None), Ok(RepairHistory::Keep));
        assert_eq!(
            RepairHistory::from_setting(Some("FLATTEN")),
            Ok(RepairHistory::Flatten)
        );
        assert!(RepairHistory::from_setting(Some("x")).is_err());
        let words: Vec<&str> = [
            NotKept::Setting,
            NotKept::NoRecord,
            NotKept::Merges,
            NotKept::Spans,
            NotKept::Time,
            NotKept::Message,
            NotKept::TreeDiffers,
            NotKept::Scan,
        ]
        .iter()
        .map(|w| w.word())
        .collect();
        assert_eq!(
            words,
            [
                "setting",
                "no-record",
                "merges",
                "spans",
                "time",
                "message",
                "tree-differs",
                "scan"
            ]
        );
    }
}
