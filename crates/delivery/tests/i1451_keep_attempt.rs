//! Issue 1451: the four gaps that the review of the fix of issue 1340 found in the history keep attempt after a secret repair.
//!
//! - A retried validation (the run machine retries the Lambda's service errors while the first invocation may still run) finds the
//!   first invocation's unfinished marker and delivers the flattened export; the first invocation reads the marker again before it
//!   publishes and, finding it no longer its own, flattens too, so it never publishes its rewrite over the flattened export.
//! - A keep attempt that comes near its Lambda deadline while it reads the commits (`rewrite_range`) or the trees and blobs
//!   (`Trees::load`) stops with `time` and flattens, with the margin the check before the rewrite uses: twice the recorded scan time.
//! - The marker that a flattened export answering an interrupted attempt leaves stays interrupted, so a later validation of the same
//!   head flattens again without the rewrite.
//! - `parse_hunk_starts` reads every hunk header line as the start of a hunk, also under a path that git quotes, so an added line that
//!   begins with `++ ` is never read as a file header.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use crate::i1340_kept_history::{
    Run, any_object_holds, bare_of, early_commits, later_commits, req, run, stage, validator_with,
    value, wire,
};
use common::*;
use delivery::error::DeliveryError;
use delivery::git::{Git, parse_hunk_starts};
use delivery::ports::{Blobs, PutMeta};
use delivery::rewrite::{RepairHistory, spans_key};
use delivery::validator::{DeliveryTarget, Gitleaks, ValidateOutput, Validator};
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

/// The key of the marker of a keep attempt, beside the record of the flagged places.
fn marker_key() -> String {
    format!("runs/{RUN}/deliverable/keep-attempt.json")
}

fn marker_in(blobs: &MemBlobs) -> Option<Value> {
    blobs
        .get(&marker_key())
        .map(|b| serde_json::from_slice(&b).unwrap())
}

/// The marker after the flattened export that answered an interrupted attempt: the head, the start, the end and `interrupted: true`,
/// nothing else (never a value).
fn assert_interrupted_marker(blobs: &MemBlobs, head: &str) {
    let m = marker_in(blobs).expect("the attempt leaves its marker");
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
        !String::from_utf8(blobs.get(&marker_key()).unwrap())
            .unwrap()
            .contains(&value())
    );
}

/// A scratch folder name under `root` that no earlier call used.
fn fresh(root: &Path, prefix: &str) -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    loop {
        let name = format!("{prefix}-{}", N.fetch_add(1, Ordering::Relaxed));
        if !root.join(&name).exists() {
            return name;
        }
    }
}

/// What a fallback delivered, read from the store: the flattened export whose record names `word`, stored as the run's verified bundle,
/// with no commit of a keep attempt in it.
fn assert_flat(root: &Path, blobs: &MemBlobs, out: &ValidateOutput, head: &str, word: &str) {
    assert!(out.pass, "{word}: {:?}", out.violations);
    let wire = wire(out);
    let export = &wire["export"];
    assert_eq!(export["kind"], "flattened", "{word}: {wire}");
    assert_eq!(export["historyNotKept"], word, "{wire}");
    let stored: Value =
        serde_json::from_slice(&blobs.get(&delivery::export::export_key(RUN)).unwrap()).unwrap();
    assert_eq!(
        &stored, export,
        "{word}: the stored record is this answer's"
    );
    let flat = export["headSha"].as_str().unwrap();
    let repo = bare_of(
        root,
        &fresh(root, &format!("flat-{word}")),
        &blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    assert_eq!(
        git(&repo, &["rev-parse", &format!("refs/heads/harness/{RUN}")]),
        flat,
        "{word}: the stored bundle is the flattened export"
    );
    let message = git(&repo, &["show", "-s", "--format=%B", flat]);
    assert!(
        message.ends_with(&format!("Harness-Export-Of: {head}")),
        "{word}: {message}"
    );
    assert!(
        !any_object_holds(&repo, "Harness-Rewritten-From"),
        "{word}: no commit of a keep attempt is published"
    );
}

/// An executable stand-in for git: `body` runs first, then the real git with the same arguments.
fn git_wrapper(root: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join(name);
    std::fs::write(&bin, format!("#!/bin/sh\n{body}exec git \"$@\"\n")).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// A git that refuses one subcommand and runs the real git for every other.
fn git_refusing(root: &Path, word: &str) -> PathBuf {
    git_wrapper(
        root,
        &format!("git-refuses-{word}"),
        &format!(
            "for a in \"$@\"; do\n  if [ \"$a\" = {word} ]; then echo \"fatal: this git cannot do that\" >&2; exit 128; fi\ndone\n"
        ),
    )
}

/// A git whose `cat-file --batch` waits `seconds` when its input names `id`, and then answers as git does.
fn git_slow_on(root: &Path, name: &str, id: &str, seconds: u64) -> PathBuf {
    git_wrapper(
        root,
        name,
        &format!(
            "batch=no\nfor a in \"$@\"; do [ \"$a\" = --batch ] && batch=yes; done\nif [ $batch = yes ]; then\n  input=''\n  while IFS= read -r line; do input=\"$input$line\n\"; done\n  case \"$input\" in *{id}*) sleep {seconds} ;; esac\n  printf '%s' \"$input\" | git \"$@\"\n  exit $?\nfi\n"
        ),
    )
}

/// The refused first validation and the repair; with `scan_ms` the record's scan time is set to it. Returns the head of the flatten
/// call.
async fn repaired_head(w: &Run, v: &Validator<MemBlobs, Gitleaks>, scan_ms: Option<u64>) -> String {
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
    if let Some(ms) = scan_ms {
        let mut spans: Value =
            serde_json::from_slice(&v.blobs.get(&spans_key(RUN)).unwrap()).unwrap();
        spans["scanMs"] = json!(ms);
        v.blobs
            .insert(&spans_key(RUN), serde_json::to_vec(&spans).unwrap());
    }
    head
}

/// The store of two invocations of the bundle validator: both read and write the same objects, as two invocations of the one Lambda
/// read and write the stage's bucket.
struct Shared(Arc<MemBlobs>);

impl Blobs for Shared {
    async fn get_to_file(&self, key: &str, path: &Path) -> Result<Option<u64>, DeliveryError> {
        self.0.get_to_file(key, path).await
    }
    async fn put_file(&self, key: &str, path: &Path, meta: &PutMeta) -> Result<(), DeliveryError> {
        self.0.put_file(key, path, meta).await
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>, DeliveryError> {
        self.0.list(prefix).await
    }
}

/// One invocation of the bundle validator over the shared `store`, with its own scratch folder and `git_bin` as its git.
fn invocation(
    root: &Path,
    store: &Arc<MemBlobs>,
    git_bin: &Path,
    name: &str,
) -> Validator<Shared, Gitleaks> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Validator {
        blobs: Shared(store.clone()),
        scanner: Gitleaks {
            bin: common_gitleaks_bin(),
            home: home.clone(),
        },
        git: Git::new(git_bin, &home),
        bucket: BUCKET.into(),
        work_root: root.join(format!("scratch-{name}")),
        secret_repair_history: RepairHistory::Keep,
    }
}

/// Issue 1451, gap 1: the first invocation of the validation after the repair writes its marker and is still rewriting when the run
/// machine's retry (after a Lambda service error) starts. The retry finds the unfinished marker and delivers the flattened export with
/// `interrupted`. The first invocation then reads the marker again before it publishes: the marker is no longer its own, so it flattens
/// too and publishes no rewrite. What the store holds at the end (the verified bundle and `export.json`) is the flattened export, the
/// commit both answers name.
#[tokio::test]
async fn i1451_a_retry_that_finds_the_first_invocations_unfinished_marker_is_not_published_over() {
    let w = run();
    let store = Arc::new(MemBlobs::default());
    let flag = w.root.join("retry-done");
    // Only the rewrite adds a trailer: the first invocation waits there until the retry has ended (at most 30 s).
    let waiting = git_wrapper(
        &w.root,
        "git-waits-at-trailers",
        &format!(
            "for a in \"$@\"; do\n  if [ \"$a\" = interpret-trailers ]; then\n    n=0\n    while [ ! -e '{}' ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n+1)); done\n  fi\ndone\n",
            flag.display()
        ),
    );
    let first = invocation(&w.root, &store, &waiting, "first");
    let retry = invocation(&w.root, &store, Path::new("git"), "retry");
    let stage_head = || {
        let f = w.root.join("verified.bundle");
        let head = verified_bundle(&w.work, RUN, &f);
        store.insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
        head
    };
    early_commits(&w);
    let refused_head = stage_head();
    let refused = retry
        .validate(&req(
            Some(&w.base),
            &refused_head,
            DeliveryTarget::PullRequest,
            false,
        ))
        .await
        .unwrap();
    assert!(!refused.pass, "the original history is refused");
    later_commits(&w);
    let head = stage_head();
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let retried = async {
        let mut n = 0;
        while store.get(&marker_key()).is_none() && n < 1500 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            n += 1;
        }
        assert!(
            store.get(&marker_key()).is_some(),
            "the first invocation wrote its marker"
        );
        let out = retry.validate(&r).await.unwrap();
        std::fs::write(&flag, b"done").unwrap();
        out
    };
    let (first_out, retry_out) = tokio::join!(first.validate(&r), retried);
    let first_out = first_out.unwrap();
    let (first_wire, retry_wire) = (wire(&first_out), wire(&retry_out));
    assert_eq!(
        first_wire["export"]["kind"], "flattened",
        "the first invocation does not publish its rewrite over the retry's export: {first_wire}"
    );
    assert_eq!(retry_wire["export"]["kind"], "flattened", "{retry_wire}");
    assert_eq!(
        retry_wire["export"]["historyNotKept"], "interrupted",
        "{retry_wire}"
    );
    // The first invocation wrote last: the store holds its export, the same commit the retry's answer names.
    assert_flat(&w.root, &store, &first_out, &head, "interrupted");
    assert_eq!(
        first_wire["export"]["headSha"], retry_wire["export"]["headSha"],
        "both answers name the commit the store holds"
    );
    assert_interrupted_marker(&store, &head);
}

/// Issue 1451, gap 2: the time left is enough when the attempt starts (more than twice the recorded scan time), and the attempt then
/// spends it reading the commits of the range (`rewrite_range`) or the trees (`Trees::load`). It stops there with `time` and the
/// flattened export is delivered before the function's deadline. The marker shows that the attempt had started, and that it ended by
/// itself.
#[tokio::test]
async fn i1451_a_keep_attempt_near_its_deadline_in_rewrite_range_or_trees_load_stops_with_time_and_flattens()
 {
    for case in ["rewrite_range", "trees_load"] {
        let w = run();
        let mut v = validator_with(&w.root, |g| g, RepairHistory::Keep);
        // A recorded scan of 10 s: the attempt needs 20 s left to start, and to go on. It starts with about 40 s left; the read that
        // waits 22 s leaves it less than 20 s. The steps before the marker have about 20 s, the flattened export after the stop about 18 s.
        let head = repaired_head(&w, &v, Some(10_000)).await;
        // `rewrite_range` reads the commits of the range in one batch, the head among them; `Trees::load` reads the head's tree in its
        // first batch of trees. No other `cat-file --batch` of the validation names either.
        let id = match case {
            "rewrite_range" => head.clone(),
            _ => git(&w.work, &["rev-parse", &format!("{head}^{{tree}}")]),
        };
        v.git = Git::new(
            git_slow_on(&w.root, &format!("git-slow-{case}"), &id, 22),
            w.root.join("home"),
        );
        let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
        let deadline = SystemTime::now() + Duration::from_secs(40);
        let out = v.validate_by(&r, Some(deadline)).await.unwrap();
        assert!(
            SystemTime::now() < deadline,
            "{case}: the validation answered before its deadline"
        );
        assert_flat(&w.root, &v.blobs, &out, &head, "time");
        let m = marker_in(&v.blobs).expect("the attempt had started: its marker is there");
        assert_eq!(m["headSha"], head, "{case}: {m}");
        assert!(
            m["finishedAt"].as_u64().is_some(),
            "{case}: the attempt ended by itself: {m}"
        );
        assert!(m.get("interrupted").is_none(), "{case}: {m}");
    }
}

/// Issue 1451, gap 3: after the flattened export that answers an interrupted attempt, the marker stays interrupted. A later validation
/// of the same head flattens again with `interrupted` and never starts the rewrite (a rewrite would reach the trailer step, which this
/// git refuses, and flatten with `error`).
#[tokio::test]
async fn i1451_a_later_validation_of_the_head_after_an_interrupted_flatten_flattens_again_without_the_rewrite()
 {
    let w = run();
    let mut v = validator_with(&w.root, |g| g, RepairHistory::Keep);
    let head = repaired_head(&w, &v, None).await;
    let staged = v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    // An earlier invocation started to keep the commits and never finished.
    v.blobs.insert(
        &marker_key(),
        serde_json::to_vec(&json!({"headSha": head, "startedAt": 1_790_337_600_000_u64})).unwrap(),
    );
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let first = v.validate(&r).await.unwrap();
    assert_flat(&w.root, &v.blobs, &first, &head, "interrupted");
    // A later validation of the same head, with the staged bundle in place again.
    v.blobs.insert(&verified_bundle_key(RUN), staged);
    v.git = Git::new(
        git_refusing(&w.root, "interpret-trailers"),
        w.root.join("home"),
    );
    let later = v.validate(&r).await.unwrap();
    assert_flat(&w.root, &v.blobs, &later, &head, "interrupted");
    assert_eq!(
        wire(&later)["export"]["headSha"],
        wire(&first)["export"]["headSha"],
        "the same flattened export"
    );
    // The marker of the interrupted attempt says so after either flatten.
    assert_interrupted_marker(&v.blobs, &head);
}

/// Issue 1451, gap 4: under a path that git quotes (`+++ "b/caf\303\251.txt"`) a hunk header still starts a hunk, so the added line
/// `+++ b/a.txt` inside it is an added line, not the header of another file: no start is recorded for `a.txt` from that hunk.
#[test]
fn i1451_hunk_starts_keep_a_plus_plus_line_under_a_quoted_path_as_an_added_line() {
    let patch = b"diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n\
index 1111111..2222222 100644\n\
--- \"a/caf\\303\\251.txt\"\n\
+++ \"b/caf\\303\\251.txt\"\n\
@@ -1,0 +2 @@\n\
+++ b/a.txt\n\
@@ -5,0 +7,2 @@\n\
+x\n\
+y\n\
diff --git a/a.txt b/a.txt\n\
index 3333333..4444444 100644\n\
--- a/a.txt\n\
+++ b/a.txt\n\
@@ -3,0 +4 @@\n\
+z\n";
    let starts = parse_hunk_starts(patch);
    assert_eq!(starts.get("a.txt"), Some(&vec![4]), "{starts:?}");
    assert_eq!(starts.len(), 1, "{starts:?}");
}

/// The same case in a patch the git of the session writes: a file whose name holds a byte outside ASCII, which git quotes, gets the
/// added line `++ b/plain.txt` and a second hunk.
#[tokio::test]
async fn i1451_hunk_starts_of_a_real_commit_with_a_quoted_path_and_a_plus_plus_line() {
    let tmp = tmp();
    let (work, _) = work_repo(
        tmp.path(),
        "work",
        &[&[
            ("caf\u{e9}.txt", "a\nb\nc\nd\ne\nf\n"),
            ("plain.txt", "a\nb\nc\nd\ne\nf\n"),
        ]],
    );
    let head = commit(
        &work,
        &[
            (
                "caf\u{e9}.txt",
                Some("a\n++ b/plain.txt\nb\nc\nd\ne\nf\ng\n"),
            ),
            ("plain.txt", Some("a\nb\nc\nd\ne\nf\nz\n")),
        ],
        "two files",
    );
    let patch = git(&work, &["log", "-p", "-U0", "--format=", "-n", "1", &head]);
    assert!(
        patch.contains("+++ \"b/caf\\303\\251.txt\""),
        "git quotes the path: {patch}"
    );
    std::fs::create_dir_all(tmp.path().join("home")).unwrap();
    let g = Git::new("git", tmp.path().join("home"));
    let starts = g.hunk_starts(&work, &head).await.unwrap();
    assert_eq!(starts.get("plain.txt"), Some(&vec![7]), "{starts:?}");
    assert_eq!(starts.len(), 1, "{starts:?}");
}

/// The shared store of a retried invocation whose first write of the marker waits before it lands: it creates `reached`, then waits until
/// `release` exists (at most 30 s). Every other read and write goes to the store at once.
struct PausedAtMarker {
    store: Arc<MemBlobs>,
    reached: PathBuf,
    release: PathBuf,
    paused: std::sync::atomic::AtomicBool,
}

impl Blobs for PausedAtMarker {
    async fn get_to_file(&self, key: &str, path: &Path) -> Result<Option<u64>, DeliveryError> {
        self.store.get_to_file(key, path).await
    }
    async fn put_file(&self, key: &str, path: &Path, meta: &PutMeta) -> Result<(), DeliveryError> {
        if key == marker_key() && !self.paused.swap(true, Ordering::SeqCst) {
            std::fs::write(&self.reached, b"reached").unwrap();
            let mut n = 0;
            while !self.release.exists() && n < 1500 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                n += 1;
            }
        }
        self.store.put_file(key, path, meta).await
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>, DeliveryError> {
        self.store.list(prefix).await
    }
}

/// Issue 1451, gap 1, the other order: the retry finds the first invocation's unfinished marker, and its first write of the marker lands
/// only after the first invocation, which was still rewriting, has published and ended. The retry's answer is the one the run machine
/// takes, so the store must hold its flattened export at the end: the retry marks the marker interrupted before it builds that export,
/// and every write of the export comes after the first invocation's writes.
#[tokio::test]
async fn i1451_a_retry_claims_the_marker_before_its_flattened_export_so_the_store_holds_that_export()
 {
    let w = run();
    let store = Arc::new(MemBlobs::default());
    let reached = w.root.join("retry-reached-the-marker");
    let release = w.root.join("first-done");
    // Only the rewrite adds a trailer: the first invocation waits there until the retry is about to write the marker (at most 30 s).
    let waiting = git_wrapper(
        &w.root,
        "git-waits-for-the-retry",
        &format!(
            "for a in \"$@\"; do\n  if [ \"$a\" = interpret-trailers ]; then\n    n=0\n    while [ ! -e '{}' ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n+1)); done\n  fi\ndone\n",
            reached.display()
        ),
    );
    let first = invocation(&w.root, &store, &waiting, "first");
    let refuser = invocation(&w.root, &store, Path::new("git"), "refuser");
    let home = w.root.join("home");
    let retry = Validator {
        blobs: PausedAtMarker {
            store: store.clone(),
            reached: reached.clone(),
            release: release.clone(),
            paused: std::sync::atomic::AtomicBool::new(false),
        },
        scanner: Gitleaks {
            bin: common_gitleaks_bin(),
            home: home.clone(),
        },
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: w.root.join("scratch-retry"),
        secret_repair_history: RepairHistory::Keep,
    };
    let stage_head = || {
        let f = w.root.join("verified.bundle");
        let head = verified_bundle(&w.work, RUN, &f);
        store.insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
        head
    };
    early_commits(&w);
    let refused_head = stage_head();
    let refused = refuser
        .validate(&req(
            Some(&w.base),
            &refused_head,
            DeliveryTarget::PullRequest,
            false,
        ))
        .await
        .unwrap();
    assert!(!refused.pass, "the original history is refused");
    later_commits(&w);
    let head = stage_head();
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let retried = async {
        let mut n = 0;
        while store.get(&marker_key()).is_none() && n < 1500 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            n += 1;
        }
        assert!(
            store.get(&marker_key()).is_some(),
            "the first invocation wrote its marker"
        );
        retry.validate(&r).await.unwrap()
    };
    let firsts = async {
        let out = first.validate(&r).await;
        std::fs::write(&release, b"done").unwrap();
        out
    };
    let (first_out, retry_out) = tokio::join!(firsts, retried);
    first_out.unwrap();
    assert!(reached.exists(), "the retry wrote the marker");
    let retry_wire = wire(&retry_out);
    assert_eq!(
        retry_wire["export"]["historyNotKept"], "interrupted",
        "{retry_wire}"
    );
    // The answer the run machine takes and what the store holds name the same flattened export.
    assert_flat(&w.root, &store, &retry_out, &head, "interrupted");
    assert_interrupted_marker(&store, &head);
}

/// The work repository's HEAD as the verified bundle FinalGates stages, into the shared `store`.
fn staged(w: &Run, store: &MemBlobs) -> String {
    let f = w.root.join("verified.bundle");
    let head = verified_bundle(&w.work, RUN, &f);
    store.insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    head
}

/// The refused first validation and the repair over the shared `store`; returns the head of the flatten call.
async fn repaired_over(w: &Run, store: &Arc<MemBlobs>) -> String {
    let refuser = invocation(&w.root, store, Path::new("git"), "refuser");
    early_commits(w);
    let refused_head = staged(w, store);
    let refused = refuser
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
    staged(w, store)
}

/// What a [`Scripted`] store does to the shared objects at one point of a validation.
type Step = Box<dyn Fn(&MemBlobs) + Send + Sync>;

/// The shared store of one invocation that changes the marker at a set point, as another invocation of the same head would: before
/// the `n`-th read of the marker (`before_read`), right after the write of `export.json` (`after_export`), and, with
/// `refuse_marker_puts`, a store that refuses every write of the marker (`Unavailable`).
#[derive(Default)]
struct Scripted {
    store: Arc<MemBlobs>,
    marker_reads: AtomicUsize,
    before_read: Option<(usize, Step)>,
    after_export: Option<Step>,
    refuse_marker_puts: bool,
}

impl Blobs for Scripted {
    async fn get_to_file(&self, key: &str, path: &Path) -> Result<Option<u64>, DeliveryError> {
        if key == marker_key() {
            let n = self.marker_reads.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some((at, step)) = &self.before_read
                && *at == n
            {
                step(&self.store);
            }
        }
        self.store.get_to_file(key, path).await
    }
    async fn put_file(&self, key: &str, path: &Path, meta: &PutMeta) -> Result<(), DeliveryError> {
        if self.refuse_marker_puts && key == marker_key() {
            return Err(DeliveryError::unavailable("s3 put: this store refuses it"));
        }
        self.store.put_file(key, path, meta).await?;
        if key == delivery::export::export_key(RUN)
            && let Some(step) = &self.after_export
        {
            step(&self.store);
        }
        Ok(())
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>, DeliveryError> {
        self.store.list(prefix).await
    }
}

/// One invocation of the bundle validator over `blobs`, with its own scratch folder and `git_bin` as its git.
fn invocation_over<B: Blobs>(
    root: &Path,
    blobs: B,
    git_bin: &Path,
    name: &str,
) -> Validator<B, Gitleaks> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Validator {
        blobs,
        scanner: Gitleaks {
            bin: common_gitleaks_bin(),
            home: home.clone(),
        },
        git: Git::new(git_bin, &home),
        bucket: BUCKET.into(),
        work_root: root.join(format!("scratch-{name}")),
        secret_repair_history: RepairHistory::Keep,
    }
}

/// A git that waits `seconds` once, the first time the shell condition `when` holds (it reads the arguments `"$@"`, and for
/// `cat-file --batch` the request in `$input`), and then answers as git does. The request of every `cat-file --batch` that starts after
/// that wait is appended to `<root>/<name>.after`, each ended by a line `--`, so a test can tell which reads the validation still made
/// after it.
fn git_slow_once(root: &Path, name: &str, when: &str, seconds: u64) -> PathBuf {
    let once = root.join(format!("{name}.waited"));
    let after = root.join(format!("{name}.after"));
    git_wrapper(
        root,
        name,
        &format!(
            "batch=no\nfor a in \"$@\"; do [ \"$a\" = --batch ] && batch=yes; done\ninput=''\nif [ $batch = yes ]; then\n  while IFS= read -r line; do input=\"$input$line\n\"; done\n  if [ -e '{once}' ]; then printf '%s--\n' \"$input\" >> '{after}'; fi\nfi\nif {when} && [ ! -e '{once}' ]; then\n  : > '{once}'\n  sleep {seconds}\nfi\nif [ $batch = yes ]; then\n  printf '%s' \"$input\" | git \"$@\"\n  exit $?\nfi\n",
            once = once.display(),
            after = after.display()
        ),
    )
}

/// What each `cat-file --batch` asked for after the wait of [`git_slow_once`] named `name`: one entry per request, its ids in order.
fn read_after(root: &Path, name: &str) -> Vec<Vec<String>> {
    std::fs::read_to_string(root.join(format!("{name}.after")))
        .unwrap_or_default()
        .split("--\n")
        .filter(|r| !r.is_empty())
        .map(|r| r.lines().map(str::to_string).collect())
        .collect()
}

/// The batches in which an attempt over `base..head` reads the blobs of the range: every blob of every commit's tree, distinct and
/// sorted, 256 to a request (`rewrite::Trees::load`).
fn blob_batches(work: &Path, base: &str, head: &str) -> Vec<Vec<String>> {
    let mut ids = std::collections::BTreeSet::new();
    for c in git(work, &["rev-list", &format!("{base}..{head}")]).lines() {
        for l in git(work, &["ls-tree", "-r", c]).lines() {
            let mut f = l.split_whitespace();
            if let (Some(_), Some("blob"), Some(id)) = (f.next(), f.next(), f.next()) {
                ids.insert(id.to_string());
            }
        }
    }
    let ids: Vec<String> = ids.into_iter().collect();
    ids.chunks(256).map(<[String]>::to_vec).collect()
}

/// How many directories [`filler_commit`] adds: more than one batch of `cat-file --batch` (256 objects) of trees and of blobs.
const FILLER: usize = 300;

/// Adds one commit after the repair with [`FILLER`] directories `dNNN`, each with one file of its own content, and stages it as the
/// verified bundle (the record of the refusal names an ancestor of it). Returns the head and the ids of the filler blobs, sorted: the
/// attempt reads them in that order, so the first is in the first batch of blobs and the last in a later one.
fn filler_commit(w: &Run, v: &Validator<MemBlobs, Gitleaks>) -> (String, Vec<String>) {
    let files: Vec<(String, String)> = (0..FILLER)
        .map(|i| (format!("d{i:03}/f.txt"), format!("fill {i}\n")))
        .collect();
    let refs: Vec<(&str, Option<&str>)> = files
        .iter()
        .map(|(p, b)| (p.as_str(), Some(b.as_str())))
        .collect();
    commit(&w.work, &refs, "Add the filler directories");
    let head = stage(w, v);
    let mut blobs: Vec<String> = (0..FILLER)
        .map(|i| git(&w.work, &["rev-parse", &format!("{head}:d{i:03}/f.txt")]))
        .collect();
    blobs.sort();
    (head, blobs)
}

/// Review of the issue 1451 fix, ruling 0 (coverage of existing behaviour, no red possible: it passed before this change): the time
/// left is checked at every step of the rewrite. With a recorded scan of 10 s and a deadline 40 s away the attempt starts; one step
/// that waits 22 s leaves it less than the 20 s margin, and the next check stops it with `time`: after the list of commits
/// (`rewrite_range`), after a batch of blobs (`Trees::load`) and before the next commit written (`rewrite_range`). The flattened
/// export is delivered and the marker shows an attempt that ended by itself. The read that each check saves never runs: the commits
/// after the list (no request names the head), the second batch of blobs (no request is that batch).
#[tokio::test]
async fn d1451fix_a_keep_attempt_stops_with_time_after_the_commit_list_the_blob_batch_or_before_a_commit()
 {
    for case in ["commit-list", "blob-batch", "next-commit"] {
        let w = run();
        let mut v = validator_with(&w.root, |g| g, RepairHistory::Keep);
        repaired_head(&w, &v, Some(10_000)).await;
        // The filler gives the attempt two batches of blobs: the first filler blob (sorted) is in the first, the last in the second.
        let (head, filler_blobs) = filler_commit(&w, &v);
        // `rev-list --parents` lists the range for the rewrite alone; the first filler blob is read in the first batch of blobs and in
        // no earlier batch of the attempt; only the rewrite adds a trailer, once per commit.
        let when = match case {
            "commit-list" => {
                "case \" $* \" in *' --parents '*) true ;; *) false ;; esac".to_string()
            }
            "blob-batch" => {
                let blob = &filler_blobs[0];
                format!("case \"$input\" in *{blob}*) true ;; *) false ;; esac")
            }
            _ => "case \" $* \" in *' interpret-trailers '*) true ;; *) false ;; esac".to_string(),
        };
        let name = format!("git-slow-{case}");
        v.git = Git::new(
            git_slow_once(&w.root, &name, &when, 22),
            w.root.join("home"),
        );
        let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
        let deadline = SystemTime::now() + Duration::from_secs(40);
        let out = v.validate_by(&r, Some(deadline)).await.unwrap();
        assert!(
            w.root.join(format!("{name}.waited")).exists(),
            "{case}: the step waited"
        );
        // The check right after the slow step stopped the attempt: the read that follows it never ran.
        let after = read_after(&w.root, &name);
        match case {
            "commit-list" => assert!(
                !after.iter().flatten().any(|id| *id == head),
                "{case}: the commits were not read after the list: {after:?}"
            ),
            "blob-batch" => {
                let batches = blob_batches(&w.work, &w.base, &head);
                assert_eq!(batches.len(), 2, "two batches of blobs");
                assert!(
                    batches[0].contains(&filler_blobs[0]),
                    "the wait is in the first"
                );
                assert!(
                    !after.contains(&batches[1]),
                    "{case}: the second batch of blobs was not read"
                );
            }
            _ => {}
        }
        assert_flat(&w.root, &v.blobs, &out, &head, "time");
        let m = marker_in(&v.blobs).expect("the attempt had started: its marker is there");
        assert_eq!(m["headSha"], head, "{case}: {m}");
        assert!(
            m["finishedAt"].as_u64().is_some(),
            "{case}: the attempt ended by itself: {m}"
        );
        assert!(m.get("interrupted").is_none(), "{case}: {m}");
    }
}

/// Review of the issue 1451 fix, ruling 0 (coverage of existing behaviour, no red possible): the marker an attempt reads again right
/// before it publishes is gone, of another head, or cannot be read. A missing marker stops it with `interrupted` and the attempt's own
/// marker is ended `interrupted`; a marker of another head stops it with `interrupted` and is left as it is; a marker that does not parse
/// stops it with `error`. Either way nothing of the rewrite is published.
#[tokio::test]
async fn d1451fix_a_marker_gone_of_another_head_or_unreadable_before_publish_flattens_without_the_rewrite()
 {
    let other = json!({"headSha": "0123456789abcdef0123456789abcdef01234567", "startedAt": 1_790_337_600_000_u64});
    for case in ["gone", "another-head", "unreadable"] {
        let w = run();
        let store = Arc::new(MemBlobs::default());
        let head = repaired_over(&w, &store).await;
        let planted = other.clone();
        // The first read of the marker is the check at the start of the attempt; the second is the one before it publishes.
        let step: Step = match case {
            "gone" => Box::new(|s: &MemBlobs| {
                s.objects.lock().unwrap().remove(&marker_key());
            }),
            "another-head" => Box::new(move |s: &MemBlobs| {
                s.insert(&marker_key(), serde_json::to_vec(&planted).unwrap());
            }),
            _ => Box::new(|s: &MemBlobs| s.insert(&marker_key(), b"{not json".to_vec())),
        };
        let v = invocation_over(
            &w.root,
            Scripted {
                store: store.clone(),
                before_read: Some((2, step)),
                ..Scripted::default()
            },
            Path::new("git"),
            case,
        );
        let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
        let out = v.validate(&r).await.unwrap();
        assert_eq!(v.blobs.marker_reads.load(Ordering::SeqCst), 2, "{case}");
        match case {
            "gone" => {
                assert_flat(&w.root, &store, &out, &head, "interrupted");
                assert_interrupted_marker(&store, &head);
            }
            "another-head" => {
                assert_flat(&w.root, &store, &out, &head, "interrupted");
                assert_eq!(marker_in(&store).unwrap(), other, "{case}: left as it is");
            }
            _ => {
                assert_flat(&w.root, &store, &out, &head, "error");
                let m = marker_in(&store).expect("the attempt's own marker");
                assert_eq!(m["headSha"], head, "{case}: {m}");
                assert!(m["finishedAt"].as_u64().is_some(), "{case}: {m}");
                assert!(m.get("interrupted").is_none(), "{case}: {m}");
            }
        }
    }
}

/// Review of the issue 1451 fix, ruling 0 (coverage of existing behaviour, no red possible): the flattened export that answers an
/// interrupted marker fails (git cannot write its commit) and the store refuses every write of the marker, so the marker cannot be put
/// back either. The validation fails with the export's error, which the run machine retries, and the marker stays as it was found:
/// the retry flattens at once with `interrupted`, without the rewrite.
#[tokio::test]
async fn d1451fix_a_failed_interrupted_flatten_whose_marker_cannot_be_put_back_leaves_it_interrupted()
 {
    let w = run();
    let store = Arc::new(MemBlobs::default());
    let head = repaired_over(&w, &store).await;
    let planted = json!({"headSha": head, "startedAt": 1_790_337_600_000_u64});
    store.insert(&marker_key(), serde_json::to_vec(&planted).unwrap());
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let failing = invocation_over(
        &w.root,
        Scripted {
            store: store.clone(),
            refuse_marker_puts: true,
            ..Scripted::default()
        },
        &git_refusing(&w.root, "commit-tree"),
        "failing",
    );
    let failed = failing.validate(&r).await;
    assert!(
        matches!(failed, Err(DeliveryError::Unavailable(_))),
        "{failed:?}"
    );
    assert_eq!(
        marker_in(&store).unwrap(),
        planted,
        "the marker is left as it was found"
    );
    // The retry: the export can be written now; a rewrite would reach the trailer step, which this git refuses.
    let retry = invocation(
        &w.root,
        &store,
        &git_refusing(&w.root, "interpret-trailers"),
        "retry",
    );
    let out = retry.validate(&r).await.unwrap();
    assert_flat(&w.root, &store, &out, &head, "interrupted");
    assert_interrupted_marker(&store, &head);
}

/// Review of the issue 1451 fix, ruling 3: the first invocation passes its read of the marker before it publishes and publishes its
/// rewrite; the retry then marks the marker interrupted (it found it unfinished and delivers the flattened export) before the first
/// invocation ends its attempt. The first invocation reads the marker again before it writes the end: the marker is no longer its own,
/// so it leaves it as the retry wrote it, and a later validation of the head flattens without the rewrite.
#[tokio::test]
async fn d1451fix_a_finish_after_publish_keeps_the_interrupted_mark_of_a_retry() {
    let w = run();
    let store = Arc::new(MemBlobs::default());
    let head = repaired_over(&w, &store).await;
    let staged_bundle = store.get(&verified_bundle_key(RUN)).unwrap();
    // What the retry writes when it finds the first invocation's unfinished marker: the same start, ended and interrupted.
    let retry_marks: Step = Box::new(|s: &MemBlobs| {
        let mut m: Value = serde_json::from_slice(&s.get(&marker_key()).unwrap()).unwrap();
        assert!(
            m.get("finishedAt").is_none(),
            "the first attempt is unfinished: {m}"
        );
        m["finishedAt"] = json!(1_790_337_700_000_u64);
        m["interrupted"] = json!(true);
        s.insert(&marker_key(), serde_json::to_vec(&m).unwrap());
    });
    let first = invocation_over(
        &w.root,
        Scripted {
            store: store.clone(),
            after_export: Some(retry_marks),
            ..Scripted::default()
        },
        Path::new("git"),
        "first",
    );
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let out = first.validate(&r).await.unwrap();
    assert_eq!(
        wire(&out)["export"]["kind"],
        "rewritten",
        "the first invocation published its rewrite"
    );
    let m = marker_in(&store).unwrap();
    assert_eq!(
        m["finishedAt"], 1_790_337_700_000_u64,
        "the retry's end stays: {m}"
    );
    assert_interrupted_marker(&store, &head);
    // A later validation of the same head, with the staged bundle in place again, flattens without the rewrite (this git refuses the
    // trailer step the rewrite needs).
    store.insert(&verified_bundle_key(RUN), staged_bundle);
    let later = invocation(
        &w.root,
        &store,
        &git_refusing(&w.root, "interpret-trailers"),
        "later",
    );
    let out = later.validate(&r).await.unwrap();
    assert_flat(&w.root, &store, &out, &head, "interrupted");
    assert_interrupted_marker(&store, &head);
}

/// Review of the issue 1451 fix, ruling 3: the marker cannot be read when the attempt that published its rewrite comes to end it (here
/// it does not parse). The attempt leaves it as it is and does not write its own end over it, as for a marker that is no longer its own.
#[tokio::test]
async fn d1451fix_a_finish_after_publish_leaves_a_marker_it_cannot_read() {
    let w = run();
    let store = Arc::new(MemBlobs::default());
    let head = repaired_over(&w, &store).await;
    let unreadable: Step = Box::new(|s: &MemBlobs| s.insert(&marker_key(), b"{not json".to_vec()));
    let v = invocation_over(
        &w.root,
        Scripted {
            store: store.clone(),
            after_export: Some(unreadable),
            ..Scripted::default()
        },
        Path::new("git"),
        "first",
    );
    let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
    let out = v.validate(&r).await.unwrap();
    assert_eq!(wire(&out)["export"]["kind"], "rewritten");
    assert_eq!(
        store.get(&marker_key()).unwrap(),
        b"{not json".to_vec(),
        "the marker is not written over"
    );
}

/// Review of the issue 1451 fix, ruling 3: the marker is gone, or is one of another head, when the attempt that published its rewrite
/// comes to end it. The attempt leaves it so and writes no end of its own: only its own `started` marker gets the end.
#[tokio::test]
async fn d1451fix_a_finish_after_publish_leaves_a_marker_gone_or_of_another_head() {
    let other = json!({"headSha": "0123456789abcdef0123456789abcdef01234567", "startedAt": 1_790_337_600_000_u64});
    for case in ["gone", "another-head"] {
        let w = run();
        let store = Arc::new(MemBlobs::default());
        let head = repaired_over(&w, &store).await;
        let planted = other.clone();
        let step: Step = match case {
            "gone" => Box::new(|s: &MemBlobs| {
                s.objects.lock().unwrap().remove(&marker_key());
            }),
            _ => Box::new(move |s: &MemBlobs| {
                s.insert(&marker_key(), serde_json::to_vec(&planted).unwrap());
            }),
        };
        let v = invocation_over(
            &w.root,
            Scripted {
                store: store.clone(),
                after_export: Some(step),
                ..Scripted::default()
            },
            Path::new("git"),
            case,
        );
        let r = req(Some(&w.base), &head, DeliveryTarget::PullRequest, true);
        let out = v.validate(&r).await.unwrap();
        assert_eq!(wire(&out)["export"]["kind"], "rewritten", "{case}");
        match case {
            "gone" => assert!(marker_in(&store).is_none(), "{case}: no end is written"),
            _ => assert_eq!(marker_in(&store).unwrap(), other, "{case}: left as it is"),
        }
    }
}
