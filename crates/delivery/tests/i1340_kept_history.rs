//! Issue 1340: after a secret repair the harness keeps the run's commits when it can. The first refusal records where each flagged value
//! is (`runs/<run>/deliverable/secret-spans.json`: blob and byte interval, never a value); the flatten call then rewrites every commit of
//! `base..head` in order, each literal occurrence of a flagged value in every blob replaced with `REDACTED`, identities, dates and messages
//! kept with the trailer `Harness-Rewritten-From: <old>`, the tip's tree the tree the run tested, scanned again. When a condition fails
//! it delivers today's flattened export and names the reason (`historyNotKept`).
//!
//! The values that trip the scan are built at run time from parts: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::git::Git;
use delivery::rewrite::{RepairHistory, spans_key};
use delivery::validator::{
    DeliveryTarget, Finding, Gitleaks, Limits, SecretScanner, ValidateOutput, ValidateRequest,
    Validator,
};
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A random-looking value under a credential-like name: what `generic-api-key` flags (the issue's test constant).
pub(crate) fn value() -> String {
    format!("{}{}", "Zq8vR3nT6wLp", "2XyK9mBc")
}

/// A second value of the same kind, which only a commit after the refusal holds.
fn other_value() -> String {
    format!("{}{}", "Hk4pT9xQ2mNv", "7RbL3wZc")
}

/// An AWS access key id shape built at run time.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

/// The test file of the issue: the flagged constant on line 28.
pub(crate) fn test_file(constant: &str) -> String {
    let mut lines: Vec<String> = (1..=27).map(|i| format!("# line {i}")).collect();
    lines.push(format!("EC2_API = \"{constant}\""));
    lines.push("def test_gateway():".into());
    lines.push("    assert gateway.call(EC2_API)".into());
    lines.join("\n") + "\n"
}

/// git in `dir` with the given author, committer and date (with its zone), in UTC, without any config.
pub(crate) fn git_as(dir: &Path, who: (&str, &str), date: &str, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", who.0)
        .env("GIT_AUTHOR_EMAIL", who.1)
        .env("GIT_COMMITTER_NAME", format!("{} (committer)", who.0))
        .env("GIT_COMMITTER_EMAIL", format!("c.{}", who.1))
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("TZ", "UTC0")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Commits `files` (a `None` body deletes the path) as `who` at `date`; returns the commit.
pub(crate) fn commit_as(
    dir: &Path,
    files: &[(&str, Option<&str>)],
    msg: &str,
    who: (&str, &str),
    date: &str,
) -> String {
    for (path, body) in files {
        let p = dir.join(path);
        match body {
            Some(b) => {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, b).unwrap();
            }
            None => {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    git_as(dir, who, date, &["add", "-A"]);
    git_as(
        dir,
        who,
        date,
        &["commit", "-q", "--allow-empty", "-m", msg],
    );
    git_as(dir, who, date, &["rev-parse", "HEAD"])
}

/// The pinned gitleaks with the default `scan_spans`: it gives no position, as a scanner that cannot say where a match is.
pub(crate) struct NoPositions(pub Gitleaks);

impl SecretScanner for NoPositions {
    async fn scan(&self, repo: &Path, range: &str) -> Result<Vec<Finding>, DeliveryError> {
        self.0.scan(repo, range).await
    }
}

pub(crate) fn validator_with<S: SecretScanner>(
    root: &Path,
    scanner: impl FnOnce(Gitleaks) -> S,
    history: RepairHistory,
) -> Validator<MemBlobs, S> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Validator {
        blobs: MemBlobs::default(),
        scanner: scanner(Gitleaks {
            bin: common_gitleaks_bin(),
            home: home.clone(),
        }),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        secret_repair_history: history,
    }
}

const ALICE: (&str, &str) = ("Alice Tester", "alice@example.invalid");
const BOB: (&str, &str) = ("Bob Fixer", "bob@example.invalid");

/// The run of the issue on a base, before the validator sees it.
pub(crate) struct Run {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub work: PathBuf,
    pub base: String,
}

pub(crate) fn run() -> Run {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[("src/gateway.py", "def call(op):\n    return op\n")]],
    );
    Run {
        _tmp: tmp,
        root,
        work,
        base: shas[0].clone(),
    }
}

/// The commits of the issue's shape: a red test commit holding the flagged constant (as `test/test_k2_gateway.py:28`), a later commit
/// that carries the file unchanged, a copy of the bare value under another path. Returns the commits, the first one the red one.
pub(crate) fn early_commits(w: &Run) -> Vec<String> {
    let v = value();
    vec![
        commit_as(
            &w.work,
            &[("test/test_k2_gateway.py", Some(&test_file(&v)))],
            "Add the failing gateway test",
            ALICE,
            "1790337600 +0200",
        ),
        commit_as(
            &w.work,
            &[(
                "src/gateway.py",
                Some("def call(op):\n    return 'ec2.' + op\n"),
            )],
            "Make the gateway test pass\n\nThe gateway names the service.\n\nRefs: issue 1340",
            BOB,
            "1790341200 -0500",
        ),
        commit_as(
            &w.work,
            &[("notes/value.txt", Some(&format!("{v}\n")))],
            "Keep a note",
            ALICE,
            "1790344800 +0000",
        ),
    ]
}

/// The repair and what follows it: an engine commit after the refusal, an empty commit, the repair that renames the constant and
/// removes the note. Returns those commits.
pub(crate) fn later_commits(w: &Run) -> Vec<String> {
    vec![
        commit_as(
            &w.work,
            &[("src/extra.py", Some("EXTRA = 1\n"))],
            "Add an extra helper",
            BOB,
            "1790348400 +0100",
        ),
        commit_as(&w.work, &[], "An empty commit", ALICE, "1790352000 +0000"),
        commit_as(
            &w.work,
            &[
                (
                    "test/test_k2_gateway.py",
                    Some(&test_file("ec2.DescribeInstances")),
                ),
                ("notes/value.txt", None),
            ],
            "Rename the test constant",
            ALICE,
            "1790355600 +0000",
        ),
    ]
}

/// The work repository's HEAD as the verified bundle FinalGates stages.
pub(crate) fn stage<S: SecretScanner>(w: &Run, v: &Validator<MemBlobs, S>) -> String {
    let f = w.root.join("verified.bundle");
    let head = verified_bundle(&w.work, RUN, &f);
    v.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    head
}

pub(crate) fn req(
    base: Option<&str>,
    head: &str,
    target: DeliveryTarget,
    flatten: bool,
) -> ValidateRequest {
    ValidateRequest {
        run_id: RUN.into(),
        base_sha: base.map(str::to_string),
        head_sha: head.into(),
        allowed_globs: vec!["**".into()],
        limits: Limits::default(),
        source_bundle_uri: None,
        source_bundle_version_id: None,
        source_bundle_sha256: None,
        engine_config: Default::default(),
        third_party: Default::default(),
        target,
        source_run_ids: Vec::new(),
        flatten,
        workflow_files: false,
    }
}

/// `bundle` fetched into the fresh bare repository `<root>/<name>`.
pub(crate) fn bare_of(root: &Path, name: &str, bundle: &[u8]) -> PathBuf {
    let f = root.join(format!("{name}.bundle"));
    std::fs::write(&f, bundle).unwrap();
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "--bare"]);
    git(
        &dir,
        &[
            "fetch",
            "-q",
            f.to_str().unwrap(),
            "+refs/heads/*:refs/heads/*",
        ],
    );
    dir
}

/// Every object of every commit the bare repository `repo` holds: whether any blob or commit object holds `needle`.
pub(crate) fn any_object_holds(repo: &Path, needle: &str) -> bool {
    let all = git(
        repo,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname) %(objecttype)",
        ],
    );
    all.lines().any(|l| {
        let (id, kind) = l.split_once(' ').unwrap();
        matches!(kind, "blob" | "commit")
            && Command::new("git")
                .current_dir(repo)
                .args(["cat-file", kind, id])
                .output()
                .unwrap()
                .stdout
                .windows(needle.len())
                .any(|w| w == needle.as_bytes())
    })
}

/// The refused first validation, then the repair, then the validation after it; returns the answer of the flatten call, the early and
/// later commits and the head.
pub(crate) async fn repaired<S: SecretScanner>(
    w: &Run,
    v: &Validator<MemBlobs, S>,
    base: Option<&str>,
    target: DeliveryTarget,
) -> (ValidateOutput, Vec<String>, String) {
    let early = early_commits(w);
    let refused_head = stage(w, v);
    let refused = v
        .validate(&req(base, &refused_head, target, false))
        .await
        .unwrap();
    assert!(!refused.pass, "the original history is refused");
    assert!(
        !refused.secret_findings.is_empty(),
        "{:?}",
        refused.violations
    );
    let mut commits = early;
    commits.extend(later_commits(w));
    let head = stage(w, v);
    let out = v.validate(&req(base, &head, target, true)).await.unwrap();
    (out, commits, head)
}

pub(crate) fn wire(out: &ValidateOutput) -> Value {
    serde_json::to_value(out).unwrap()
}

/// The issue's shape is delivered as every commit of the run, in order: parents by the map, author, committer, dates (with their zones)
/// and message kept plus the trailer, the tip's tree the head's, and the value in no blob and no message of what leaves.
#[tokio::test]
async fn i1340_a_repaired_run_is_delivered_as_its_commits_in_order_with_each_flagged_value_replaced()
 {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let (out, commits, head) = repaired(&w, &v, Some(&w.base), DeliveryTarget::PullRequest).await;
    assert!(out.pass, "{:?}", out.violations);
    let wire = wire(&out);
    let export = &wire["export"];
    assert_eq!(export["kind"], "rewritten", "{wire}");
    assert_eq!(export["baseSha"], w.base.as_str(), "{wire}");
    assert_eq!(export["judgedBaseSha"], w.base.as_str(), "{wire}");
    assert_eq!(export["sourceHeadSha"], head.as_str(), "{wire}");
    assert_eq!(export["replaced"], 1, "one distinct value: {wire}");
    assert!(export.get("historyNotKept").is_none(), "{wire}");
    let map: Vec<(String, String)> = export["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["from"].as_str().unwrap().into(),
                c["to"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        map.iter().map(|(f, _)| f.clone()).collect::<Vec<_>>(),
        commits,
        "every commit of the run, in order, the ones after the refusal and the empty one too"
    );
    let tip = export["headSha"].as_str().unwrap().to_string();
    assert_eq!(map.last().unwrap().1, tip);
    // Commits 1, 2 and 3 held the value in a blob of their tree (commit 2 carried the file unchanged); 4 and 5 carry the note.
    assert_eq!(export["changedCommits"], 5, "{wire}");
    // The stored record is the answer's.
    let stored: Value =
        serde_json::from_slice(&v.blobs.get(&delivery::export::export_key(RUN)).unwrap()).unwrap();
    assert_eq!(&stored, export);
    let repo = bare_of(
        &w.root,
        "kept",
        &v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    assert_eq!(
        git(&repo, &["rev-parse", &format!("refs/heads/harness/{RUN}")]),
        tip
    );
    let delivered: Vec<String> = git(
        &repo,
        &["rev-list", "--reverse", &format!("{}..{tip}", w.base)],
    )
    .lines()
    .map(str::to_string)
    .collect();
    assert_eq!(
        delivered,
        map.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>()
    );
    let fmt = "--format=%an|%ae|%ad|%cn|%ce|%cd";
    for (i, (from, to)) in map.iter().enumerate() {
        let parent = if i == 0 {
            w.base.clone()
        } else {
            map[i - 1].1.clone()
        };
        assert_eq!(
            git(&repo, &["rev-parse", &format!("{to}^@")]),
            parent,
            "parents by the map"
        );
        assert_eq!(
            git(&repo, &["show", "-s", fmt, "--date=raw", to]),
            git(&w.work, &["show", "-s", fmt, "--date=raw", from]),
            "identities and dates kept"
        );
        let old = git(&w.work, &["show", "-s", "--format=%B", from]);
        let new = git(&repo, &["show", "-s", "--format=%B", to]);
        assert!(
            new.starts_with(old.trim_end()),
            "the message is kept: {new}"
        );
        assert_eq!(
            git(
                &repo,
                &[
                    "show",
                    "-s",
                    "--format=%(trailers:key=Harness-Rewritten-From,valueonly)",
                    to
                ]
            ),
            *from,
            "the trailer names the old commit"
        );
    }
    // A message with a trailer block of its own gets the trailer in that block.
    let second = git(&repo, &["show", "-s", "--format=%B", &map[1].1]);
    assert!(
        second.ends_with(&format!(
            "Refs: issue 1340\nHarness-Rewritten-From: {}",
            map[1].0
        )),
        "{second}"
    );
    assert_eq!(
        git(&repo, &["rev-parse", &format!("{tip}^{{tree}}")]),
        git(&w.work, &["rev-parse", &format!("{head}^{{tree}}")]),
        "the delivered tip holds the tree the run tested"
    );
    // The rewritten test file keeps every other byte, line 28 included.
    let red = git(
        &repo,
        &["show", &format!("{}:test/test_k2_gateway.py", map[0].1)],
    );
    assert_eq!(red.lines().nth(27), Some("EC2_API = \"REDACTED\""));
    assert_eq!(red, test_file("REDACTED").trim_end());
    assert!(
        !any_object_holds(&repo, &value()),
        "the value is in no blob and no message that leaves"
    );
    assert!(!serde_json::to_string(&wire).unwrap().contains(&value()));
    // The red-first commit is found by its trailer: the commit a goal check named still answers.
    let found = git(
        &repo,
        &[
            "log",
            "--format=%H",
            &format!("--grep=Harness-Rewritten-From: {}", commits[0]),
            &tip,
        ],
    );
    assert_eq!(found, map[0].1);
    // The record of the refusal holds no value, no line and no match.
    let spans = String::from_utf8(v.blobs.get(&spans_key(RUN)).unwrap()).unwrap();
    assert!(
        !spans.contains(&value()) && !spans.contains("EC2_API") && !spans.contains("REDACTED"),
        "{spans}"
    );
}

/// What a fallback delivered: today's flattened export, whose record names the reason word; the stored bundle is that export.
fn assert_flattened(
    w: &Run,
    v: &Validator<MemBlobs, impl SecretScanner>,
    out: &ValidateOutput,
    head: &str,
    word: &str,
) {
    assert!(out.pass, "{word}: {:?}", out.violations);
    let wire = wire(out);
    let export = &wire["export"];
    assert_eq!(export["kind"], "flattened", "{word}: {wire}");
    assert_eq!(export["historyNotKept"], word, "{wire}");
    assert!(
        export.get("commits").is_none() && export.get("replaced").is_none(),
        "{wire}"
    );
    let stored: Value =
        serde_json::from_slice(&v.blobs.get(&delivery::export::export_key(RUN)).unwrap()).unwrap();
    assert_eq!(&stored, export, "{word}");
    let flat = export["headSha"].as_str().unwrap();
    let repo = bare_of(
        &w.root,
        &format!("flat-{word}"),
        &v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    assert_eq!(
        git(&repo, &["rev-parse", &format!("refs/heads/harness/{RUN}")]),
        flat
    );
    let message = git(&repo, &["show", "-s", "--format=%B", flat]);
    assert!(
        message.ends_with(&format!("Harness-Export-Of: {head}")),
        "{word}: {message}"
    );
    assert!(
        !message.contains("Harness-Rewritten-From"),
        "{word}: {message}"
    );
    assert!(
        !any_object_holds(&repo, "Harness-Rewritten-From"),
        "{word}: no commit of a keep attempt is published"
    );
}

#[tokio::test]
async fn i1340_the_setting_flatten_delivers_the_flattened_export_and_names_it() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Flatten);
    let (out, _, head) = repaired(&w, &v, Some(&w.base), DeliveryTarget::PullRequest).await;
    assert_flattened(&w, &v, &out, &head, "setting");
    // The flattened path's message is today's, byte for byte.
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let repo = bare_of(
        &w.root,
        "flat-bytes",
        &v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    assert_eq!(
        git(&repo, &["show", "-s", "--format=%B", &flat]),
        delivery::export::export_message(RUN, &head, Some(&w.base)).trim_end()
    );
}

#[tokio::test]
async fn i1340_without_a_record_of_this_run_base_and_head_the_history_is_flattened() {
    // No refusal was recorded (a stage whose first validation ran on the older code).
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    early_commits(&w);
    later_commits(&w);
    let head = stage(&w, &v);
    let out = v
        .validate(&req(
            Some(&w.base),
            &head,
            DeliveryTarget::PullRequest,
            true,
        ))
        .await
        .unwrap();
    assert_flattened(&w, &v, &out, &head, "no-record");
    // A record of another base, and a record of a head that is not an ancestor of the request's, are no record of this run.
    for which in ["base", "head"] {
        let w = run();
        let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
        early_commits(&w);
        let refused = stage(&w, &v);
        let first = match which {
            "base" => req(None, &refused, DeliveryTarget::PullRequest, false),
            _ => req(Some(&w.base), &refused, DeliveryTarget::PullRequest, false),
        };
        assert!(!v.validate(&first).await.unwrap().pass);
        if which == "head" {
            // The run's history was rewritten below the refused head: the request's head does not descend from it.
            git(&w.work, &["reset", "-q", "--hard", &w.base]);
        }
        later_commits(&w);
        let head = stage(&w, &v);
        let out = v
            .validate(&req(
                Some(&w.base),
                &head,
                DeliveryTarget::PullRequest,
                true,
            ))
            .await
            .unwrap();
        assert_flattened(&w, &v, &out, &head, "no-record");
    }
}

#[tokio::test]
async fn i1340_a_merge_commit_in_the_range_flattens_the_history() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    git(&w.work, &["checkout", "-q", "-b", "upstream"]);
    commit(
        &w.work,
        &[("src/up.py", Some("UP = 1\n"))],
        "upstream change",
    );
    git(&w.work, &["checkout", "-q", "main"]);
    early_commits(&w);
    git(
        &w.work,
        &["merge", "-q", "--no-ff", "-m", "merge upstream", "upstream"],
    );
    let refused = stage(&w, &v);
    assert!(
        !v.validate(&req(
            Some(&w.base),
            &refused,
            DeliveryTarget::PullRequest,
            false
        ))
        .await
        .unwrap()
        .pass
    );
    later_commits(&w);
    let head = stage(&w, &v);
    let out = v
        .validate(&req(
            Some(&w.base),
            &head,
            DeliveryTarget::PullRequest,
            true,
        ))
        .await
        .unwrap();
    assert_flattened(&w, &v, &out, &head, "merges");
    assert_eq!(out.export.as_ref().unwrap().merges, 1);
}

#[tokio::test]
async fn i1340_a_finding_without_a_position_flattens_the_history() {
    let w = run();
    let v = validator_with(&w.root, NoPositions, RepairHistory::Keep);
    let (out, _, head) = repaired(&w, &v, Some(&w.base), DeliveryTarget::PullRequest).await;
    assert_flattened(&w, &v, &out, &head, "spans");
    let spans: Value = serde_json::from_slice(&v.blobs.get(&spans_key(RUN)).unwrap()).unwrap();
    assert_eq!(spans["findings"][0]["unresolved"], true, "{spans}");
    assert!(spans["findings"][0].get("blob").is_none(), "{spans}");
}

#[tokio::test]
async fn i1340_too_little_time_left_flattens_the_history_and_enough_time_keeps_it() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    early_commits(&w);
    let refused = stage(&w, &v);
    assert!(
        !v.validate(&req(
            Some(&w.base),
            &refused,
            DeliveryTarget::PullRequest,
            false
        ))
        .await
        .unwrap()
        .pass
    );
    let spans: Value = serde_json::from_slice(&v.blobs.get(&spans_key(RUN)).unwrap()).unwrap();
    assert!(
        spans["scanMs"].as_u64().unwrap() > 0,
        "the scan took time: {spans}"
    );
    later_commits(&w);
    let head = stage(&w, &v);
    let staged = v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let ample = std::time::SystemTime::now() + std::time::Duration::from_secs(900);
    let kept = v.validate_by(&r, Some(ample)).await.unwrap();
    assert_eq!(wire(&kept)["export"]["kind"], "rewritten");
    v.blobs.insert(&verified_bundle_key(RUN), staged);
    let out = v
        .validate_by(&r, Some(std::time::SystemTime::now()))
        .await
        .unwrap();
    assert_flattened(&w, &v, &out, &head, "time");
}

/// A message that holds a flagged value, or a line only the harness writes (a forged `Harness-Rewritten-From` or `Harness-Export-Of`
/// in an engine's message), stops the keep attempt; the flattened export leaves no message of the run.
#[tokio::test]
async fn i1340_a_message_with_the_value_or_a_forged_harness_trailer_flattens_the_history() {
    let v_text = value();
    for (name, message) in [
        ("value", format!("Note {v_text} for later")),
        (
            "rewritten",
            format!("Forge\n\nHarness-Rewritten-From: {}", "a".repeat(40)),
        ),
        (
            "export",
            format!("Forge\n\nHarness-Export-Of: {}", "b".repeat(40)),
        ),
    ] {
        let w = run();
        let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
        early_commits(&w);
        let refused = stage(&w, &v);
        assert!(
            !v.validate(&req(
                Some(&w.base),
                &refused,
                DeliveryTarget::PullRequest,
                false
            ))
            .await
            .unwrap()
            .pass
        );
        commit_as(
            &w.work,
            &[("src/forged.py", Some("F = 1\n"))],
            &message,
            ALICE,
            "1790350000 +0000",
        );
        later_commits(&w);
        let head = stage(&w, &v);
        let out = v
            .validate(&req(
                Some(&w.base),
                &head,
                DeliveryTarget::PullRequest,
                true,
            ))
            .await
            .unwrap();
        assert_flattened(&w, &v, &out, &head, "message");
        assert!(
            !serde_json::to_string(&out).unwrap().contains(&v_text),
            "{name}"
        );
    }
}

/// A forged trailer in an engine's message selects no export. The verified bundle's branch is the plan's head unless the validator
/// published an export (it writes the branch at `headSha`), so a forged line is on the head itself: it names an earlier commit or the
/// head, and the head the plan names stays the head delivered, with no export.
#[tokio::test]
async fn i1340_a_forged_trailer_on_the_engines_own_head_selects_no_export() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let first = commit(&w.work, &[("src/a.py", Some("A = 1\n"))], "first");
    for (i, forged) in [
        format!("Forge\n\nHarness-Rewritten-From: {first}"),
        format!("Forge\n\nHarness-Export-Of: {first}"),
    ]
    .iter()
    .enumerate()
    {
        git(&w.work, &["reset", "-q", "--hard", &first]);
        commit(&w.work, &[("src/b.py", Some("B = 1\n"))], forged);
        let head = stage(&w, &v);
        let downloaded = delivery::bundle::download_verified(&v.blobs, BUCKET, &w.root, RUN)
            .await
            .unwrap();
        let dir = w.root.join(format!("probe-{i}"));
        std::fs::create_dir_all(&dir).unwrap();
        let got = delivery::export::delivered_head(&v.git, &downloaded, &dir, RUN, &head)
            .await
            .unwrap();
        assert_eq!(got.0, head, "{forged}");
        assert!(got.1.is_none(), "{forged}");
    }
}

/// A value the head still holds, or one a base blob the tip holds carries, would change the tested tree: `tree-differs`.
#[tokio::test]
async fn i1340_a_value_left_in_the_head_or_in_a_base_blob_the_tip_holds_is_tree_differs() {
    let v_text = value();
    // The base holds the value in a file the run never touches; the run's own commit holds it as well and the repair removes that one.
    for case in ["head", "base"] {
        let tmp = tmp();
        let root = tmp.path().to_path_buf();
        let base_files: Vec<(&str, String)> = match case {
            "base" => vec![("docs/old.txt", format!("{v_text}\n"))],
            _ => vec![("src/gateway.py", "X = 1\n".to_string())],
        };
        let refs: Vec<(&str, &str)> = base_files.iter().map(|(p, b)| (*p, b.as_str())).collect();
        let (work, shas) = work_repo(&root, "work", &[&refs]);
        let w = Run {
            _tmp: tmp,
            root,
            work,
            base: shas[0].clone(),
        };
        let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
        early_commits(&w);
        let refused = stage(&w, &v);
        assert!(
            !v.validate(&req(
                Some(&w.base),
                &refused,
                DeliveryTarget::PullRequest,
                false
            ))
            .await
            .unwrap()
            .pass
        );
        if case == "head" {
            // The value stays in a file of the head that no rule flags (the bare value alone is no finding).
            commit_as(
                &w.work,
                &[(
                    "test/test_k2_gateway.py",
                    Some(&test_file("ec2.DescribeInstances")),
                )],
                "Rename",
                ALICE,
                "1790355600 +0000",
            );
        } else {
            later_commits(&w);
        }
        let head = stage(&w, &v);
        let out = v
            .validate(&req(
                Some(&w.base),
                &head,
                DeliveryTarget::PullRequest,
                true,
            ))
            .await
            .unwrap();
        assert_flattened(&w, &v, &out, &head, "tree-differs");
    }
}

/// The rewritten commits are scanned again with the rules unchanged; a commit added after the refusal that holds another credential is
/// found there: `scan`, and the flattened export of the final tree is judged as before.
#[tokio::test]
async fn i1340_a_credential_in_a_commit_after_the_refusal_fails_the_rescan_and_flattens() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    early_commits(&w);
    let refused = stage(&w, &v);
    assert!(
        !v.validate(&req(
            Some(&w.base),
            &refused,
            DeliveryTarget::PullRequest,
            false
        ))
        .await
        .unwrap()
        .pass
    );
    let key = planted_key();
    commit_as(
        &w.work,
        &[("src/later.py", Some(&format!("ID = '{key}'\n")))],
        "Later",
        BOB,
        "1790346000 +0000",
    );
    commit_as(
        &w.work,
        &[("src/later.py", None)],
        "Drop it",
        BOB,
        "1790347000 +0000",
    );
    later_commits(&w);
    let head = stage(&w, &v);
    let out = v
        .validate(&req(
            Some(&w.base),
            &head,
            DeliveryTarget::PullRequest,
            true,
        ))
        .await
        .unwrap();
    assert_flattened(&w, &v, &out, &head, "scan");
    assert!(!serde_json::to_string(&out).unwrap().contains(&key));
    let _ = other_value();
}

/// A zip with a base and a zip without a base are delivered with the run's commits too: on the plan's base, or from the empty tree, whose
/// first rewritten commit is a root commit.
#[tokio::test]
async fn i1340_a_zip_with_and_without_a_base_keeps_the_runs_commits() {
    for with_base in [true, false] {
        let w = run();
        let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
        let base = with_base.then_some(w.base.as_str());
        let (out, commits, head) = repaired(&w, &v, base, DeliveryTarget::Zip).await;
        assert!(out.pass, "{with_base}: {:?}", out.violations);
        let export = out.export.as_ref().unwrap();
        assert_eq!(wire(&out)["export"]["kind"], "rewritten");
        assert_eq!(export.base_sha.as_deref(), base, "the base, for a zip too");
        let map: Vec<&str> = export.commits.iter().map(|c| c.from.as_str()).collect();
        let mut want: Vec<&str> = Vec::new();
        if !with_base {
            // Without a base every commit of the head is rewritten, the run's first commit a root commit.
            want.push(w.base.as_str());
        }
        want.extend(commits.iter().map(String::as_str));
        assert_eq!(map, want, "{with_base}");
        let repo = bare_of(
            &w.root,
            "zip",
            &v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
        );
        let first = &export.commits[0].to;
        let parents = git(&repo, &["rev-list", "--parents", "-n", "1", first]);
        match base {
            Some(b) => assert_eq!(parents, format!("{first} {b}")),
            None => assert_eq!(parents, *first, "a root commit"),
        }
        assert_eq!(
            git(
                &repo,
                &["rev-parse", &format!("{}^{{tree}}", export.head_sha)]
            ),
            git(&w.work, &["rev-parse", &format!("{head}^{{tree}}")])
        );
        assert!(!any_object_holds(&repo, &value()), "{with_base}");
    }
}

/// The entries of the zip stored under `key`, by their path under the top folder.
fn zip_entries(bytes: Vec<u8>) -> std::collections::BTreeMap<String, Vec<u8>> {
    use std::io::Read;
    let mut a = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = std::collections::BTreeMap::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let rel = name
            .split_once('/')
            .map_or(name.clone(), |(_, r)| r.to_string());
        let mut body = Vec::new();
        f.read_to_end(&mut body).unwrap();
        out.insert(rel, body);
    }
    out
}

fn package_request(
    base: Option<&str>,
    head: &str,
    target: &str,
) -> delivery::packager::PackageRequest {
    serde_json::from_value(serde_json::json!({
        "runId": RUN, "repo": FIXTURE, "baseSha": base, "headSha": head,
        "objective": "o", "target": target,
        "direct": {"outcome": "reported_done", "label": "Cline reported done", "modelId": "m", "rules": [], "headSource": "final"},
    }))
    .unwrap()
}

/// `delivered_head`, repo-gateway `push-pr` and the packager deliver the rewritten tip on the plan's base, and EVIDENCE.md's
/// `## Rewritten history` lists each delivered commit with the commit it was rewritten from.
#[tokio::test]
async fn i1340_push_pr_and_the_packager_deliver_the_rewritten_tip_on_the_plans_base() {
    use delivery::gateway::{Gateway, PushPrRequest};
    use delivery::packager::Packager;
    let w = run();
    let remotes = w.root.join("codecommit");
    std::fs::create_dir_all(&remotes).unwrap();
    publish(&w.work, &remotes, FIXTURE);
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let (out, commits, head) = repaired(&w, &v, Some(&w.base), DeliveryTarget::PullRequest).await;
    assert!(out.pass, "{:?}", out.violations);
    let export = out.export.clone().unwrap();
    let tip = export.head_sha.clone();
    let bundle = v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    // delivered_head names the rewritten export, and gives no base of its own: the plan's base stays.
    let probe = w.root.join("probe");
    std::fs::create_dir_all(&probe).unwrap();
    let downloaded = delivery::bundle::download_verified(&v.blobs, BUCKET, &probe, RUN)
        .await
        .unwrap();
    let (got, which) = delivery::export::delivered_head(&v.git, &downloaded, &probe, RUN, &head)
        .await
        .unwrap();
    assert_eq!(got, tip);
    assert_eq!(which, Some(delivery::export::Delivered::Rewritten));
    let home = w.root.join("home");
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes),
        git: Git::new("git", &home),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: w.root.join("gw"),
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    gw.blobs.insert(&verified_bundle_key(RUN), bundle.clone());
    let pr = gw
        .push_pr(&PushPrRequest {
            run_id: RUN.into(),
            target: format!("cc:{FIXTURE}").parse().unwrap(),
            head_sha: head.clone(),
            title: "Deliver".into(),
            description: "d".into(),
            comments: vec![],
            source_ref: None,
            follow_up: None,
            aim_base: None,
            workflow_files: false,
            workflow_base: None,
            risk_base: None,
        })
        .await
        .unwrap();
    assert_eq!(pr.head_sha, tip, "the pull request is the rewritten tip");
    let bare = remotes.join(format!("{FIXTURE}.git"));
    assert_eq!(
        refs(&bare).get(&format!("refs/heads/harness/{RUN}")),
        Some(&tip)
    );
    let pushed: Vec<String> = git(
        &bare,
        &["rev-list", "--reverse", &format!("{}..{tip}", w.base)],
    )
    .lines()
    .map(str::to_string)
    .collect();
    assert_eq!(
        pushed,
        export
            .commits
            .iter()
            .map(|c| c.to.clone())
            .collect::<Vec<_>>(),
        "every commit, in order, on the base"
    );
    for old in &commits {
        assert!(
            !git_ok(&bare, &["cat-file", "-e", old]),
            "no original commit reaches the repository"
        );
    }
    assert!(!any_object_holds(&bare, &value()));
    // The packager zips the rewritten tip; its EVIDENCE.md lists the kept commits.
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: w.root.join("pk"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs.insert(&verified_bundle_key(RUN), bundle);
    p.blobs.insert(
        &delivery::export::export_key(RUN),
        v.blobs.get(&delivery::export::export_key(RUN)).unwrap(),
    );
    p.package(&package_request(Some(&w.base), &head, "pull-request"))
        .await
        .unwrap();
    let zip = harness_protocol::store::s3::deliverable_key(RUN, FIXTURE, &tip[..7]);
    let entries = zip_entries(p.blobs.get(&zip).expect("the zip is named after the tip"));
    let md = String::from_utf8(entries["EVIDENCE.md"].clone()).unwrap();
    assert!(md.contains(&format!("| Base | `{}` |", w.base)), "{md}");
    assert!(md.contains(&format!("| Head | `{tip}` |")), "{md}");
    assert!(md.contains("## Rewritten history"), "{md}");
    assert!(!md.contains("## Flattened history"), "{md}");
    assert!(
        md.contains("replaced 1 string that the secret scan flagged with `REDACTED` in 5 commits"),
        "{md}"
    );
    assert!(
        md.contains(&format!(
            "The final tree of `{tip}` is the tree of `{head}`"
        )),
        "{md}"
    );
    for (c, subject) in export.commits.iter().zip([
        "Add the failing gateway test",
        "Make the gateway test pass",
        "Keep a note",
        "Add an extra helper",
        "An empty commit",
        "Rename the test constant",
    ]) {
        assert!(
            md.contains(&format!(
                "| `{}` | `{}` | {subject} |",
                &c.to[..12],
                &c.from[..12]
            )),
            "{subject}: {md}"
        );
    }
    assert!(md.contains("full history of `refs/heads/harness/"), "{md}");
    assert!(!md.contains(&value()));
    // repo.bundle holds the run's commits, rewritten.
    let rb = bare_of(&w.root, "zip-bundle", &entries["repo.bundle"]);
    assert_eq!(
        git(&rb, &["rev-list", "--count", &format!("{}..{tip}", w.base)]),
        "6"
    );
}

/// A flattened export's EVIDENCE.md says why the run's commits were not kept, from the record's reason word.
#[tokio::test]
async fn i1340_the_zip_of_a_flattened_export_says_why_the_history_was_not_kept() {
    use delivery::packager::Packager;
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Flatten);
    let (out, _, head) = repaired(&w, &v, Some(&w.base), DeliveryTarget::PullRequest).await;
    let flat = out.export.unwrap().head_sha;
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", w.root.join("home")),
        bucket: BUCKET.into(),
        work_root: w.root.join("pk"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs.insert(
        &verified_bundle_key(RUN),
        v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    p.blobs.insert(
        &delivery::export::export_key(RUN),
        v.blobs.get(&delivery::export::export_key(RUN)).unwrap(),
    );
    p.package(&package_request(Some(&w.base), &head, "pull-request"))
        .await
        .unwrap();
    let zip = harness_protocol::store::s3::deliverable_key(RUN, FIXTURE, &flat[..7]);
    let md =
        String::from_utf8(zip_entries(p.blobs.get(&zip).unwrap())["EVIDENCE.md"].clone()).unwrap();
    assert!(md.contains("## Flattened history"), "{md}");
    assert!(
        md.contains("The harness did not keep the run's commits because the stage's setting HAMH_SECRET_REPAIR_HISTORY is flatten."),
        "{md}"
    );
    for word in [
        "setting",
        "no-record",
        "merges",
        "spans",
        "time",
        "message",
        "tree-differs",
        "scan",
    ] {
        let s = ham_core::delivery_words::reason_sentence(word);
        assert!(
            s.starts_with("The harness did not keep the run's commits because ")
                && s.ends_with('.'),
            "{word}: {s}"
        );
    }
    assert_eq!(
        ham_core::delivery_words::reason_sentence("other"),
        "The harness did not keep the run's commits."
    );
}

/// The stage setting `HAMH_SECRET_REPAIR_HISTORY`: unset or `keep` keeps, `flatten` flattens (in any case), anything else stops the
/// function at its start with one sentence that names it; the validator of the function carries it.
#[test]
fn i1340_the_lambda_reads_the_setting_and_refuses_a_bad_value() {
    use delivery::lambda::Config;
    let cfg = |value: Option<&str>| {
        Config::from_lookup(|k| match k {
            "BUCKET_NAME" => Some("b".into()),
            "TABLE_NAME" => Some("t".into()),
            "HAMH_STAGE" => Some("direct".into()),
            "HAMH_OWNER" => Some("team-a".into()),
            "HAMH_SECRET_REPAIR_HISTORY" => value.map(str::to_string),
            _ => None,
        })
    };
    assert_eq!(
        cfg(None).unwrap().secret_repair_history,
        RepairHistory::Keep
    );
    for keep in ["keep", "KEEP", "Keep"] {
        assert_eq!(
            cfg(Some(keep)).unwrap().secret_repair_history,
            RepairHistory::Keep
        );
    }
    for flatten in ["flatten", "FLATTEN", "Flatten"] {
        assert_eq!(
            cfg(Some(flatten)).unwrap().secret_repair_history,
            RepairHistory::Flatten
        );
    }
    for bad in ["", "squash", "keep ", "off"] {
        let err = cfg(Some(bad)).unwrap_err();
        assert_eq!(
            err,
            format!("HAMH_SECRET_REPAIR_HISTORY must be keep or flatten, got {bad:?}")
        );
    }
    let t = tmp();
    let c = Config::from_lookup(|k| match k {
        "BUCKET_NAME" => Some("b".into()),
        "TABLE_NAME" => Some("t".into()),
        "HAMH_STAGE" => Some("direct".into()),
        "HAMH_OWNER" => Some("team-a".into()),
        "HAMH_SECRET_REPAIR_HISTORY" => Some("flatten".into()),
        "WORK_ROOT" => Some(t.path().display().to_string()),
        _ => None,
    })
    .unwrap();
    let sdk = aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .build();
    let v = delivery::lambda::validator(&c, &sdk).unwrap();
    assert_eq!(v.secret_repair_history, RepairHistory::Flatten);
}

/// The event of the bundle validator carries the deadline of its invocation to the validation after the repair: a deadline that has
/// passed flattens a run that would be kept (`time`).
#[tokio::test]
async fn i1340_the_event_carries_the_deadline_to_the_validation() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    early_commits(&w);
    let refused = stage(&w, &v);
    assert!(
        !v.validate(&req(
            Some(&w.base),
            &refused,
            DeliveryTarget::PullRequest,
            false
        ))
        .await
        .unwrap()
        .pass
    );
    later_commits(&w);
    let head = stage(&w, &v);
    let input =
        serde_json::to_value(req(Some(&w.base), &head, DeliveryTarget::PullRequest, true)).unwrap();
    let out =
        delivery::lambda::validator_event_by(&v, input, Some(std::time::SystemTime::UNIX_EPOCH))
            .await
            .unwrap();
    assert_eq!(out["export"]["historyNotKept"], "time", "{out}");
}

/// A path of an earlier commit whose name holds a flagged value: no path is renamed, so the history cannot be kept without the value
/// leaving in a tree entry; `tree-differs`.
#[tokio::test]
async fn i1340_a_flagged_value_in_a_path_name_is_tree_differs() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    early_commits(&w);
    let name = format!("notes/{}.txt", value());
    commit_as(
        &w.work,
        &[(name.as_str(), Some("named\n"))],
        "A named note",
        ALICE,
        "1790345000 +0000",
    );
    let refused = stage(&w, &v);
    assert!(
        !v.validate(&req(
            Some(&w.base),
            &refused,
            DeliveryTarget::PullRequest,
            false
        ))
        .await
        .unwrap()
        .pass
    );
    commit_as(
        &w.work,
        &[(name.as_str(), None)],
        "Drop the named note",
        ALICE,
        "1790346000 +0000",
    );
    later_commits(&w);
    let head = stage(&w, &v);
    let out = v
        .validate(&req(
            Some(&w.base),
            &head,
            DeliveryTarget::PullRequest,
            true,
        ))
        .await
        .unwrap();
    assert_flattened(&w, &v, &out, &head, "tree-differs");
}

/// Review of issue 1340: S3 answers a role without `s3:ListBucket` on the bucket AccessDenied for a key that does not exist, so a run with no
/// record (a follow-up, a stage whose refusal ran on an earlier release, a record whose write failed) reads AccessDenied, not "no such key". The
/// flatten call then delivers the flattened export with `no-record`; it never ends the run on an error the machine does not retry.
#[tokio::test]
async fn i1340_a_record_the_role_cannot_read_is_no_record_and_flattens() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    early_commits(&w);
    later_commits(&w);
    let head = stage(&w, &v);
    v.blobs.deny(&spans_key(RUN));
    let out = v
        .validate(&req(
            Some(&w.base),
            &head,
            DeliveryTarget::PullRequest,
            true,
        ))
        .await
        .unwrap();
    assert_flattened(&w, &v, &out, &head, "no-record");
}

/// Review of issue 1340: the zip of a kept history on a base holds that base's history, so its risk report is computed, as the user guide says;
/// the zip of a flattened zip export is one root commit and its report could not be computed.
#[tokio::test]
async fn i1340_the_zip_of_a_kept_history_has_a_computed_risk_report() {
    use delivery::packager::Packager;
    for (history, computed) in [(RepairHistory::Keep, true), (RepairHistory::Flatten, false)] {
        let w = run();
        let v = validator_with(&w.root, |g| g, history);
        let (out, _, head) = repaired(&w, &v, Some(&w.base), DeliveryTarget::Zip).await;
        assert!(out.pass, "{:?}", out.violations);
        let tip = out.export.unwrap().head_sha;
        let p = Packager {
            blobs: MemBlobs::default(),
            artifacts: FakeArtifacts::default(),
            git: Git::new("git", w.root.join("home")),
            bucket: BUCKET.into(),
            work_root: w.root.join("pk"),
            gitleaks_bin: common_gitleaks_bin(),
        };
        p.blobs.insert(
            &verified_bundle_key(RUN),
            v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
        );
        p.blobs.insert(
            &delivery::export::export_key(RUN),
            v.blobs.get(&delivery::export::export_key(RUN)).unwrap(),
        );
        let mut r = package_request(Some(&w.base), &head, "zip");
        r.judged_base_sha = Some(w.base.clone());
        p.package(&r).await.unwrap();
        let zip = harness_protocol::store::s3::deliverable_key(RUN, FIXTURE, &tip[..7]);
        let entries = zip_entries(p.blobs.get(&zip).unwrap());
        let md = String::from_utf8(entries["RISK.md"].clone()).unwrap();
        assert_eq!(
            !md.contains("could not be computed"),
            computed,
            "{history:?}: {md}"
        );
        if computed {
            // Judged from the plan's base, which the kept zip holds, never from the empty tree.
            assert!(md.contains(&format!("| Base | `{}` |", w.base)), "{md}");
        }
    }
}

// ---- Review of issue 1340 (the lead's rulings): an error, a bundle-size refusal or an interrupted attempt of the keep path flattens. ----
//
// * An error inside the keep path (here a git that cannot add a trailer) delivers the flattened export with `historyNotKept: error`.
// * A rewritten bundle over the bundle limit delivers the flattened export with `historyNotKept: bundle-size`; nothing of the keep
//   attempt is published.
// * A keep attempt writes a small marker beside the record of the flagged places before the rewrite starts (the head and the start time,
//   never a value). A validation that finds an unfinished marker of the same head flattens at once with `historyNotKept: interrupted`; a
//   marker of another head, or one a finished keep superseded, is ignored. Issue 1451: the flatten that answers an interrupted marker
//   marks it finished and `interrupted`, which a later validation of the same head honours too.
// * `parse_hunk_starts` reads a header only outside a hunk body and drops the tab git writes after a path that holds a space.

use delivery::git::parse_hunk_starts;
use serde_json::json;

const WHO: (&str, &str) = ("Carol Keeper", "carol@example.invalid");

/// The key of the marker of a keep attempt, beside the record of the flagged places.
fn marker_key() -> String {
    format!("runs/{RUN}/deliverable/keep-attempt.json")
}

/// A git that refuses one subcommand (an ordinary word in its argument list) and runs the real git for every other.
fn git_that_refuses(root: &std::path::Path, word: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    // `word` is a shell case pattern: `a|b` refuses either subcommand.
    let bin = root.join(format!("git-refusing-{}", word.replace('|', "-")));
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n  case \"$a\" in\n    {word}) echo \"fatal: this git cannot do that\" >&2; exit 128 ;;\n  esac\ndone\nexec git \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// The refused first validation (it writes the record of the flagged places), then the repair; returns the refused head and the head
/// the flatten call names.
async fn refused_then_repaired(w: &Run, v: &Validator<MemBlobs, Gitleaks>) -> (String, String) {
    early_commits(w);
    let refused_head = stage(w, v);
    let refused = v
        .validate(&req(
            Some(&w.base),
            &refused_head,
            DeliveryTarget::PullRequest,
            false,
        ))
        .await
        .unwrap();
    assert!(!refused.pass, "the original history is refused");
    later_commits(w);
    let head = stage(w, v);
    (refused_head, head)
}

fn marker(v: &Validator<MemBlobs, Gitleaks>) -> Option<Value> {
    v.blobs
        .get(&marker_key())
        .map(|b| serde_json::from_slice(&b).unwrap())
}

/// The stored marker names the head, its start and its end, and nothing else (never a value).
fn assert_finished_marker(v: &Validator<MemBlobs, Gitleaks>, head: &str) {
    let m = marker(v).expect("a keep attempt leaves its marker");
    assert_eq!(m["headSha"], head, "{m}");
    assert!(m["startedAt"].as_u64().is_some(), "{m}");
    assert!(m["finishedAt"].as_u64().is_some(), "{m}");
    let mut keys: Vec<&String> = m.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["finishedAt", "headSha", "startedAt"], "{m}");
    assert!(
        !String::from_utf8(v.blobs.get(&marker_key()).unwrap())
            .unwrap()
            .contains(&value())
    );
}

/// Issue 1451: the stored marker after the flattened export that answered an interrupted attempt: every check of
/// [`assert_finished_marker`], and the marker also says `interrupted: true`, so a later validation of the same head flattens again.
fn assert_interrupted_marker(v: &Validator<MemBlobs, Gitleaks>, head: &str) {
    let m = marker(v).expect("a keep attempt leaves its marker");
    assert_eq!(m["headSha"], head, "{m}");
    assert!(m["startedAt"].as_u64().is_some(), "{m}");
    assert!(m["finishedAt"].as_u64().is_some(), "{m}");
    assert_eq!(m["interrupted"], true, "{m}");
    let mut keys: Vec<&String> = m.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["finishedAt", "headSha", "interrupted", "startedAt"],
        "{m}"
    );
    assert!(
        !String::from_utf8(v.blobs.get(&marker_key()).unwrap())
            .unwrap()
            .contains(&value())
    );
}

#[tokio::test]
async fn d1340qfix_an_error_inside_the_keep_path_delivers_the_flattened_export_with_error() {
    let w = run();
    let mut v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    // Only the rewrite adds a trailer: the first validation and the flattened export never call it.
    v.git = Git::new(
        git_that_refuses(&w.root, "interpret-trailers"),
        w.root.join("home"),
    );
    let (_, head) = refused_then_repaired(&w, &v).await;
    let out = v
        .validate(&req(
            Some(&w.base),
            &head,
            DeliveryTarget::PullRequest,
            true,
        ))
        .await
        .expect("an error of the keep path falls back to the flattened export");
    assert_flattened(&w, &v, &out, &head, "error");
    // The error text never reaches the answer.
    assert!(
        !serde_json::to_string(&wire(&out))
            .unwrap()
            .contains("fatal")
    );
    assert_finished_marker(&v, &head);
}

#[tokio::test]
async fn d1340qfix_a_rewritten_bundle_over_the_limit_delivers_the_flattened_export_with_bundle_size()
 {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let _ = refused_then_repaired(&w, &v).await;
    // Every rewritten commit gains a trailer with a full commit id, so the rewritten bundle is larger than the staged one; the flattened
    // export is one commit on the base.
    for i in 0..40 {
        commit_as(
            &w.work,
            &[],
            &format!("Empty step {i}"),
            WHO,
            "1790359200 +0000",
        );
    }
    let head = stage(&w, &v);
    let staged = v.blobs.get(&verified_bundle_key(RUN)).unwrap().len() as u64;
    let mut r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    r.limits.max_bundle_bytes = staged;
    let out = v.validate(&r).await.unwrap();
    assert_flattened(&w, &v, &out, &head, "bundle-size");
    assert_finished_marker(&v, &head);
}

#[tokio::test]
async fn d1340qfix_an_unfinished_marker_of_the_head_flattens_at_once_with_interrupted() {
    let w = run();
    let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let (_, head) = refused_then_repaired(&w, &v).await;
    // An earlier validation started to keep the commits and never finished (its Lambda ran out of memory or time).
    v.blobs.insert(
        &marker_key(),
        serde_json::to_vec(&json!({"headSha": head, "startedAt": 1_790_337_600_000_u64})).unwrap(),
    );
    let out = v
        .validate(&req(
            Some(&w.base),
            &head,
            DeliveryTarget::PullRequest,
            true,
        ))
        .await
        .unwrap();
    assert_flattened(&w, &v, &out, &head, "interrupted");
    // Issue 1451: the finished flatten marks the marker finished and interrupted, so a later validation of the same head flattens again.
    assert_interrupted_marker(&v, &head);
}

#[tokio::test]
async fn d1340qfix_a_marker_of_another_head_or_a_finished_one_is_ignored_and_a_keep_finishes_its_own()
 {
    for case in ["other-head", "finished"] {
        let w = run();
        let v = validator_with(&w.root, |g| g, RepairHistory::Keep);
        let (refused_head, head) = refused_then_repaired(&w, &v).await;
        let m = match case {
            "other-head" => json!({"headSha": refused_head, "startedAt": 1_790_337_600_000_u64}),
            _ => {
                json!({"headSha": head, "startedAt": 1_790_337_600_000_u64, "finishedAt": 1_790_337_660_000_u64})
            }
        };
        v.blobs
            .insert(&marker_key(), serde_json::to_vec(&m).unwrap());
        let out = v
            .validate(&req(
                Some(&w.base),
                &head,
                DeliveryTarget::PullRequest,
                true,
            ))
            .await
            .unwrap();
        assert!(out.pass, "{case}: {:?}", out.violations);
        assert_eq!(wire(&out)["export"]["kind"], "rewritten", "{case}");
        assert_finished_marker(&v, &head);
        assert_ne!(
            marker(&v).unwrap()["startedAt"],
            1_790_337_600_000_u64,
            "{case}: the attempt wrote its own marker"
        );
    }
}

/// An added line whose text begins with `++ ` is a `+++ ` line inside a hunk body, not a file header; a path that holds a space is
/// written `+++ b/<path>` followed by a tab.
#[test]
fn d1340qfix_hunk_starts_read_headers_outside_hunk_bodies_and_drop_the_tab_after_a_path() {
    let patch = b"diff --git a/a.txt b/a.txt\n\
index 1111111..2222222 100644\n\
--- a/a.txt\n\
+++ b/a.txt\n\
@@ -1,0 +2 @@\n\
+++ b/other.txt\n\
@@ -5,0 +7,2 @@\n\
+x\n\
+y\n\
diff --git a/my file.txt b/my file.txt\n\
new file mode 100644\n\
index 0000000..3333333\n\
--- /dev/null\n\
+++ b/my file.txt\t\n\
@@ -0,0 +1,3 @@\n\
+one\n\
+two\n\
+three\n";
    let starts = parse_hunk_starts(patch);
    assert_eq!(starts.get("a.txt"), Some(&vec![2, 7]), "{starts:?}");
    assert_eq!(starts.get("my file.txt"), Some(&vec![1]), "{starts:?}");
    assert_eq!(starts.len(), 2, "{starts:?}");
}

/// The same two cases in a patch the git of the session writes.
#[tokio::test]
async fn d1340qfix_hunk_starts_of_a_real_commit_with_a_spaced_path_and_a_plus_plus_line() {
    let tmp = tmp();
    let (work, _) = work_repo(
        tmp.path(),
        "work",
        &[&[("plain.txt", "a\nb\nc\nd\ne\nf\n")]],
    );
    let head = commit(
        &work,
        &[
            ("my file.txt", Some("x\n")),
            ("plain.txt", Some("a\n++ q\nb\nc\nd\ne\nf\ng\n")),
        ],
        "two files",
    );
    std::fs::create_dir_all(tmp.path().join("home")).unwrap();
    let g = Git::new("git", tmp.path().join("home"));
    let starts = g.hunk_starts(&work, &head).await.unwrap();
    assert_eq!(starts.get("my file.txt"), Some(&vec![1]), "{starts:?}");
    assert_eq!(starts.get("plain.txt"), Some(&vec![2, 8]), "{starts:?}");
    assert_eq!(starts.len(), 2, "{starts:?}");
}

/// Second review: a keep attempt that ended by itself (here with an error) is finished before the flattened export is built, so a
/// flattened export that fails for a passing cause (the machine retries `Unavailable`) is followed by a validation that names the
/// attempt's own reason, not `interrupted`.
#[tokio::test]
async fn d1340qfix_a_retry_after_a_failed_flatten_names_the_reason_of_the_ended_attempt() {
    let w = run();
    let mut v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let (_, head) = refused_then_repaired(&w, &v).await;
    let home = w.root.join("home");
    // The rewrite cannot add a trailer and the flattened export cannot write its commit: the validation fails as a whole.
    v.git = Git::new(
        git_that_refuses(&w.root, "interpret-trailers|commit-tree"),
        &home,
    );
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let failed = v.validate(&r).await;
    assert!(
        matches!(failed, Err(delivery::error::DeliveryError::Unavailable(_))),
        "{failed:?}"
    );
    // The retry: the flattened export can be written now, the rewrite still cannot.
    v.git = Git::new(git_that_refuses(&w.root, "interpret-trailers"), &home);
    let out = v.validate(&r).await.unwrap();
    assert_flattened(&w, &v, &out, &head, "error");
    assert_finished_marker(&v, &head);
}

/// Second review: the marker of an interrupted attempt stays unfinished until the flattened export that answers it was built, so a retry
/// after that export failed flattens at once again and never repeats the rewrite that did not finish.
#[tokio::test]
async fn d1340qfix_an_interrupted_marker_stays_until_its_flattened_export_was_built() {
    let w = run();
    let mut v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let (_, head) = refused_then_repaired(&w, &v).await;
    let planted = json!({"headSha": head, "startedAt": 1_790_337_600_000_u64});
    v.blobs
        .insert(&marker_key(), serde_json::to_vec(&planted).unwrap());
    let home = w.root.join("home");
    v.git = Git::new(git_that_refuses(&w.root, "commit-tree"), &home);
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let failed = v.validate(&r).await;
    assert!(
        matches!(failed, Err(delivery::error::DeliveryError::Unavailable(_))),
        "{failed:?}"
    );
    assert_eq!(
        marker(&v).unwrap(),
        planted,
        "the marker of the interrupted attempt is left as it was"
    );
    v.git = Git::new("git", &home);
    let out = v.validate(&r).await.unwrap();
    assert_flattened(&w, &v, &out, &head, "interrupted");
    assert_interrupted_marker(&v, &head);
}
