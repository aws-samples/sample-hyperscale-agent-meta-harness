//! The review of run D761. The report is advisory, so nothing it reads can fail a delivery:
//!
//! * The zip of a flattened export of a zip run is one root commit, and its bundle does not hold the base the export was judged from:
//!   the zip's report says that it could not be computed, and raises no hard stop over a policy it could not read and counts no file as
//!   added (finding 1). The validator's record of the same delivery, whose repository holds the base, is the report by that base's policy.
//! * The bytes of the base files count against the one budget of a report, as the bytes of the head files do, and a file past the
//!   budget is listed as not read (finding 2).
//! * A glob of a policy that is too long or does not compile makes the policy unreadable, a hard stop of the report, and never a panic
//!   of the validator (finding 3).
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::{
    DeliveryTarget, Finding, Limits, SecretScanner, ValidateRequest, Validator,
};
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::Value;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const REPO: &str = "calc";
const POLICY: &str = ".ham/policy/pr-risk.toml";
const CALC: (&str, &str) = ("src/calc.py", "def add(a, b):\n    return a + b\n");
const PAYMENTS_POLICY: &str = "report = \"on\"\n\n[hard-stops]\npaths = [\"payments/**\"]\n";

fn risk_key(run: &str) -> String {
    format!("runs/{run}/deliverable/risk.json")
}

struct NoScan;

impl SecretScanner for NoScan {
    async fn scan(&self, _repo: &Path, _range: &str) -> Result<Vec<Finding>, DeliveryError> {
        Ok(vec![])
    }
}

/// A repository whose base commit holds `src/calc.py` and `files`, and a validator over it.
struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    base: String,
    v: Validator<MemBlobs, NoScan>,
}

fn world(files: &[(&str, &str)]) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let mut all: Vec<(&str, &str)> = vec![CALC];
    all.extend_from_slice(files);
    let (work, shas) = work_repo(&root, "work", &[&all]);
    let v = Validator {
        blobs: MemBlobs::default(),
        scanner: NoScan,
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        secret_repair_history: Default::default(),
    };
    World {
        _tmp: tmp,
        root,
        work,
        base: shas[0].clone(),
        v,
    }
}

impl World {
    /// Commits the run's change and stores the verified bundle; returns the head.
    fn turn(&self, files: &[(&str, Option<&str>)]) -> String {
        commit(&self.work, files, "agent turn");
        let f = self.root.join("verified.bundle");
        let head = verified_bundle(&self.work, RUN, &f);
        self.v
            .blobs
            .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
        head
    }
    fn req(&self, head: &str, target: DeliveryTarget, flatten: bool) -> ValidateRequest {
        ValidateRequest {
            run_id: RUN.into(),
            base_sha: Some(self.base.clone()),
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
    fn record(&self) -> Option<Value> {
        self.v
            .blobs
            .get(&risk_key(RUN))
            .map(|b| serde_json::from_slice(&b).unwrap())
    }
}

/// (rule, evidence) of each hard stop of a report.
fn stops(v: &Value) -> Vec<(String, String)> {
    v["hardStops"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| {
                    (
                        s["rule"].as_str().unwrap_or("").to_string(),
                        s["evidence"].as_str().unwrap_or("").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn evidence() -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: "Cline reported done".into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("Changed add(a, b).".into()),
        model_id: "us.anthropic.claude-sonnet-5-5".into(),
        engine_version: Some("3.0.71".into()),
        rules: vec![],
        usage: None,
        wall_s: Some(190),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

/// Every entry of the source zip stored for `sha7`, by its path under the top folder.
fn zip_entries(blobs: &MemBlobs, sha7: &str) -> Vec<(String, Vec<u8>)> {
    let zip = blobs
        .get(&s3::deliverable_key(RUN, REPO, sha7))
        .expect("the zip is stored");
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut out = Vec::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let rel = name
            .split_once('/')
            .map_or(name.clone(), |(_, r)| r.to_string());
        let mut body = Vec::new();
        f.read_to_end(&mut body).unwrap();
        out.push((rel, body));
    }
    out
}

fn entry<'a>(z: &'a [(String, Vec<u8>)], name: &str) -> &'a [u8] {
    z.iter()
        .find(|(n, _)| n == name)
        .map(|(_, b)| b.as_slice())
        .unwrap_or_else(|| panic!("no {name}"))
}

// ---- finding 1: the zip of a flattened export ----------------------------------------------------------------------------------------

#[tokio::test]
async fn d761fix_the_zip_of_a_flattened_root_commit_export_says_its_report_could_not_be_computed() {
    let w = world(&[(POLICY, PAYMENTS_POLICY)]);
    let head = w.turn(&[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))]);
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::Zip, true))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    // The validator's repository holds the base: its record is the report by the base's policy.
    let record = w.record().expect("the validator's record");
    assert_eq!(record["policy"]["source"], "base-commit", "{record:#}");
    assert!(
        !stops(&record).iter().any(|(r, _)| r == "policy-unreadable"),
        "{record:#}"
    );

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
        w.v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    p.package(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(w.base.clone()),
        judged_base_sha: Some(w.base.clone()),
        head_sha: head.clone(),
        objective: "Change add(a, b)".into(),
        target: DeliveryTarget::Zip,
        workflow_files: false,
        pr_url: None,
        direct: evidence(),
    })
    .await
    .unwrap();
    let z = zip_entries(&p.blobs, &flat[..7]);
    let v: Value = serde_json::from_slice(entry(&z, "evidence/risk.json")).unwrap();
    assert!(
        !stops(&v).iter().any(|(r, _)| r == "policy-unreadable"),
        "the zip's report raises no hard stop over a policy its bundle cannot hold: {v:#}"
    );
    assert!(
        !v.to_string().contains("counts as added"),
        "no file is counted as added from the empty tree: {v:#}"
    );
    assert!(v["disposition"].is_null(), "no disposition: {v:#}");
    let error = v["error"].as_str().unwrap_or_default();
    assert!(
        error.contains(&w.base) && error.contains("not in"),
        "the report says the judged base is not in the bundle: {v:#}"
    );
    assert_eq!(v["base"]["sha"], w.base.as_str(), "{v:#}");
    assert_eq!(v["headSha"], flat.as_str(), "{v:#}");
    let md = String::from_utf8(entry(&z, "RISK.md").to_vec()).unwrap();
    assert!(md.contains("could not be computed"), "{md}");
}

// ---- finding 2: the base files count against the budget ------------------------------------------------------------------------------

/// About 1 MB of text, distinct for each `i`.
fn big(i: usize) -> String {
    let mut s = String::with_capacity(1_000_100);
    let mut j = 0usize;
    while s.len() < 1_000_000 {
        s.push_str(&format!("file {i} line {j}\n"));
        j += 1;
    }
    s.truncate(1_000_000);
    s
}

#[tokio::test]
async fn d761fix_the_bytes_of_the_base_files_count_against_the_budget_of_a_report() {
    const FILES: usize = 70;
    let bodies: Vec<String> = (0..FILES).map(big).collect();
    let paths: Vec<String> = (0..FILES).map(|i| format!("data/f{i:02}.txt")).collect();
    let files: Vec<(&str, &str)> = paths
        .iter()
        .map(String::as_str)
        .zip(bodies.iter().map(String::as_str))
        .collect();
    let w = world(&files);
    // The change shrinks each base file of about 1 MB to one line: the heads are small, the bases are 70 MB together.
    let small: Vec<String> = (0..FILES).map(|i| format!("small {i}\n")).collect();
    let change: Vec<(&str, Option<&str>)> = paths
        .iter()
        .map(String::as_str)
        .zip(small.iter().map(|s| Some(s.as_str())))
        .collect();
    let head = commit(&w.work, &change, "shrink");
    let facts = delivery::risk::read_facts(&w.v.git, &w.work, Some(&w.base), &head)
        .await
        .unwrap();
    let read = facts
        .added
        .keys()
        .filter(|p| p.starts_with("data/"))
        .count();
    // 64 MiB of base and head bytes hold 67 of these pairs (67 MB of bases and the small heads are under 67,108,864 bytes, 68 are not). Issue
    // 761: exactly 67, so a reader that stops early is caught as well as one that reads past the budget.
    assert_eq!(
        read, 67,
        "{read} pairs of about 1 MB each were read, not the 67 that 64 MiB holds"
    );
    let unread: Vec<&String> = facts
        .unread
        .iter()
        .filter(|u| u.starts_with("data/"))
        .collect();
    assert_eq!(
        unread.len(),
        FILES - read,
        "each pair past the budget is listed as not read: {unread:?}"
    );
}

// ---- finding 3: a glob of a policy never panics --------------------------------------------------------------------------------------

#[tokio::test]
async fn d761fix_a_policy_glob_that_is_too_long_is_a_hard_stop_and_never_a_panic() {
    let long = "?".repeat(100_000);
    for policy in [
        format!("[hard-stops]\npaths = [\"{long}\"]\n"),
        format!("generated = [\"{long}\"]\n"),
    ] {
        let w = world(&[(POLICY, &policy)]);
        let head = w.turn(&[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))]);
        let out =
            w.v.validate(&w.req(&head, DeliveryTarget::PullRequest, false))
                .await
                .unwrap();
        assert!(out.pass, "{:?}", out.violations);
        let v = w.record().expect("the risk record");
        let unreadable: Vec<String> = stops(&v)
            .into_iter()
            .filter(|(r, _)| r == "policy-unreadable")
            .map(|(_, e)| e)
            .collect();
        assert_eq!(unreadable.len(), 1, "{v:#}");
        assert!(
            unreadable[0].len() < 1000,
            "the hard stop does not quote the whole glob: {} characters",
            unreadable[0].len()
        );
        assert_eq!(v["disposition"], "human-led");
        assert!(
            delivery::risk::Policy::parse(&policy).is_err(),
            "the policy is refused when it is read"
        );
    }
}

/// Issue 761: the globs of one policy together are capped too (`MAX_TOTAL_GLOB_CHARS`), so 500 globs of the length cap
/// each cannot make every path's scoring match half a million characters of patterns.
#[test]
fn d761fix_the_globs_of_a_policy_together_are_capped() {
    let one = "a".repeat(delivery::risk::MAX_GLOB_CHARS);
    let n = delivery::risk::MAX_TOTAL_GLOB_CHARS / delivery::risk::MAX_GLOB_CHARS + 1;
    let list = vec![format!("\"{one}\""); n].join(", ");
    let err = delivery::risk::Policy::parse(&format!("generated = [{list}]\n"))
        .expect_err("globs over the total cap are refused");
    assert!(err.contains("characters together"), "{err}");
    // Split between the two lists, the cap is the same.
    let half = vec![format!("\"{one}\""); n / 2 + 1].join(", ");
    let err = delivery::risk::Policy::parse(&format!(
        "generated = [{half}]\n[hard-stops]\npaths = [{half}]\n"
    ))
    .expect_err("the cap counts both lists");
    assert!(err.contains("characters together"), "{err}");
    // At the cap, the policy is read.
    let at = vec![
        format!("\"{one}\"");
        delivery::risk::MAX_TOTAL_GLOB_CHARS / delivery::risk::MAX_GLOB_CHARS
    ]
    .join(", ");
    assert!(delivery::risk::Policy::parse(&format!("generated = [{at}]\n")).is_ok());
}

/// The two bounds of a glob: a glob over the length cap is refused when the policy is read even when it would compile, and
/// `Glob::try_new` refuses a glob whose program passes its size limit without a panic.
#[test]
fn d761fix_each_bound_of_a_policy_glob_refuses_on_its_own() {
    let long_literal = "a".repeat(delivery::risk::MAX_GLOB_CHARS + 1);
    let err = delivery::risk::Policy::parse(&format!("generated = [\"{long_literal}\"]\n"))
        .expect_err("a glob over the length cap is refused");
    assert!(err.contains("characters long"), "{err}");
    let at_cap = "a".repeat(delivery::risk::MAX_GLOB_CHARS);
    assert!(
        delivery::risk::Policy::parse(&format!("generated = [\"{at_cap}\"]\n")).is_ok(),
        "a glob at the cap is read"
    );
    // Every character of a glob is escaped, so only the size of its program can make it fail to compile; no glob within the cap does
    // (`*?` 512 times, `?` 1,024 times compile under 1 MiB). `Glob::try_new` is the guard behind the cap: it refuses without a panic.
    assert!(delivery::glob::Glob::try_new(&"*?".repeat(512)).is_ok());
    let err = delivery::glob::Glob::try_new(&"?".repeat(100_000))
        .expect_err("a glob whose program passes the size limit is refused");
    assert!(err.contains("size limit"), "{err}");
}

/// A policy built in code, never read by `Policy::parse`, with globs that cannot compile: the scoring skips them and never panics.
#[test]
fn d761fix_the_scoring_skips_a_glob_that_cannot_compile_and_never_panics() {
    use delivery::risk::{Facts, HardStops, Policy, PolicyRead, PolicySource, Verification};
    let long = "?".repeat(100_000);
    let read = PolicyRead {
        source: PolicySource::BuiltIn {
            note: "built in code".into(),
        },
        policy: Policy {
            generated: vec![long.clone()],
            hard_stops: HardStops {
                paths: vec![long],
                patterns: vec![],
            },
            ..Policy::default()
        },
        error: None,
        watched: vec![],
    };
    let facts = Facts {
        deltas: vec![delivery::git::Delta {
            status: 'M',
            path: "src/calc.py".into(),
            from: None,
            added: Some(1),
            deleted: Some(1),
        }],
        ..Facts::default()
    };
    let r = delivery::risk::assess(
        RUN,
        None,
        &"c".repeat(40),
        &read,
        &facts,
        &Verification::default(),
        Some(0),
    );
    assert!(r.hard_stops.is_empty(), "{:?}", r.hard_stops);
    assert_eq!(r.disposition, "agent-ready");
}
