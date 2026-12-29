//! Issue 761: the advisory risk report of a run's own change. The bundle validator writes `runs/<run>/deliverable/risk.json` beside the change
//! record of a passing delivery, and the packager puts `RISK.md` and `evidence/risk.json` into both zips. Eight dimensions get a fixed floor from 0
//! to 3 from the diff, hard stops come from the policy, and the disposition follows the total (0 to 5 agent-ready, 6 to 10 agent-draft, 11 or more,
//! or any hard stop, human-led). The policy is read from the run's base commit (`.ham/policy/pr-risk.toml`, or the path the one-line file
//! `.ham/policy/path` names there), never from the head: a policy the run edits changes nothing in its own report, and the edit is itself a hard
//! stop. No policy file gives the built-in empty policy; `report = "off"` at the base gives no report. The report is advisory: it changes no check
//! and no outcome.
//!
//! Every fixture is a small git repository built here, with a base commit and a head.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::files::sha256_hex;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::{
    DeliveryTarget, Finding, Limits, SecretScanner, ValidateRequest, Validator,
};
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource, banned_claim_word};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::Value;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const REPO: &str = "calc";
const POLICY: &str = ".ham/policy/pr-risk.toml";
const CALC: (&str, &str) = ("src/calc.py", "def add(a, b):\n    return a + b\n");
const PAYMENTS_POLICY: &str = "report = \"on\"\n\n[hard-stops]\npaths = [\"payments/**\"]\n";
/// The eight dimensions in the order of the report.
const DIMENSIONS: [&str; 8] = [
    "diff-size",
    "blast-radius",
    "reversibility",
    "spec-ambiguity",
    "verification-gaps",
    "data-sensitivity",
    "architectural-novelty",
    "dependency-ci-infra",
];

/// `runs/<run>/deliverable/risk.json`, beside the change record.
fn risk_key(run: &str) -> String {
    format!("runs/{run}/deliverable/risk.json")
}

struct NoScan;

impl SecretScanner for NoScan {
    async fn scan(&self, _repo: &Path, _range: &str) -> Result<Vec<Finding>, DeliveryError> {
        Ok(vec![])
    }
}

/// A repository whose base commit holds `src/calc.py`, `README.md` and `files`, and a validator over it.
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
    std::fs::create_dir_all(&home).unwrap();
    let mut all: Vec<(&str, &str)> = vec![CALC, ("README.md", "calc\n")];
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
        self.bundle()
    }
    fn bundle(&self) -> String {
        let f = self.root.join("verified.bundle");
        let head = verified_bundle(&self.work, RUN, &f);
        self.v
            .blobs
            .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
        head
    }
    fn req(&self, head: &str) -> ValidateRequest {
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
            target: Default::default(),
            source_run_ids: Vec::new(),
            flatten: false,
            workflow_files: false,
        }
    }
    /// Validates the head (it must pass, and the change record is written as before) and answers the risk record, if one was written.
    async fn record(&self, head: &str) -> Option<Value> {
        let out = self.v.validate(&self.req(head)).await.unwrap();
        assert!(out.pass, "{:?}", out.violations);
        assert!(
            self.v
                .blobs
                .get(&delivery::changes::changes_key(RUN))
                .is_some(),
            "the change record is written as before"
        );
        self.v
            .blobs
            .get(&risk_key(RUN))
            .map(|b| serde_json::from_slice(&b).unwrap())
    }
    async fn report(&self, head: &str) -> Value {
        self.record(head).await.expect("the risk record")
    }
}

fn dim<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["dimensions"]
        .as_array()
        .unwrap_or_else(|| panic!("no dimensions: {v:#}"))
        .iter()
        .find(|d| d["id"] == id)
        .unwrap_or_else(|| panic!("no dimension {id}: {v:#}"))
}

fn floor(v: &Value, id: &str) -> u64 {
    dim(v, id)["floor"].as_u64().unwrap()
}

/// (rule, path) of each hard stop.
fn stops(v: &Value) -> Vec<(String, String)> {
    v["hardStops"]
        .as_array()
        .unwrap_or_else(|| panic!("no hard stops list: {v:#}"))
        .iter()
        .map(|s| {
            (
                s["rule"].as_str().unwrap().to_string(),
                s["path"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

fn lines(n: usize, word: &str) -> String {
    (0..n).map(|i| format!("{word}_{i} = {i}\n")).collect()
}

/// A policy whose weights are all 0 but `weight` on `id`.
fn weights_policy(id: &str, weight: u32) -> String {
    let mut p = String::from("report = \"on\"\n");
    for d in DIMENSIONS {
        let w = if d == id { weight } else { 0 };
        p.push_str(&format!("\n[dimensions.{d}]\nweight = {w}\n"));
    }
    p
}

// ---- the policy comes from the base commit ------------------------------------------------------------------------------------------

#[tokio::test]
async fn i761_a_policy_the_run_edits_changes_nothing_in_its_own_report_and_is_a_hard_stop() {
    let w = world(&[
        (POLICY, PAYMENTS_POLICY),
        ("payments/charge.py", "def charge():\n    return 1\n"),
    ]);
    // The run switches the report off, drops the hard stops and changes a payment file in the same change.
    let head = w.turn(&[
        (POLICY, Some("report = \"off\"\n")),
        ("payments/charge.py", Some("def charge():\n    return 2\n")),
    ]);
    let v = w.report(&head).await;
    assert_eq!(v["policy"]["source"], "base-commit", "{v:#}");
    assert_eq!(v["policy"]["path"], POLICY);
    assert_eq!(
        v["policy"]["sha256"],
        sha256_hex(PAYMENTS_POLICY.as_bytes()),
        "the report names the base commit's policy, not the head's"
    );
    let s = stops(&v);
    assert!(
        s.contains(&("policy-changed".into(), POLICY.into())),
        "{s:?}"
    );
    assert!(
        s.contains(&("path".into(), "payments/charge.py".into())),
        "the base policy's hard stop still applies: {s:?}"
    );
    assert_eq!(v["disposition"], "human-led");
    assert_eq!(v["advisory"], true);
    assert_eq!(v["headSha"], head);
    assert_eq!(v["base"]["sha"], w.base);
}

#[tokio::test]
async fn i761_the_locator_names_the_policy_and_an_edit_of_either_file_is_a_hard_stop() {
    let custom = "config/review/risk.toml";
    let w = world(&[
        (".ham/policy/path", "config/review/risk.toml\n"),
        (custom, PAYMENTS_POLICY),
        // The default path holds another policy; the locator wins.
        (POLICY, "report = \"off\"\n"),
        ("payments/charge.py", "def charge():\n    return 1\n"),
    ]);
    let head = w.turn(&[
        ("payments/charge.py", Some("def charge():\n    return 2\n")),
        (custom, Some("report = \"off\"\n")),
    ]);
    let v = w.report(&head).await;
    assert_eq!(v["policy"]["path"], custom, "{v:#}");
    assert_eq!(
        v["policy"]["sha256"],
        sha256_hex(PAYMENTS_POLICY.as_bytes())
    );
    let s = stops(&v);
    assert!(
        s.contains(&("policy-changed".into(), custom.into())),
        "{s:?}"
    );
    assert!(
        s.contains(&("path".into(), "payments/charge.py".into())),
        "{s:?}"
    );
    assert_eq!(v["disposition"], "human-led");

    // A change of the locator itself is a hard stop too.
    let w = world(&[
        (".ham/policy/path", "config/review/risk.toml\n"),
        (custom, "report = \"on\"\n"),
    ]);
    let head = w.turn(&[(".ham/policy/path", Some("elsewhere.toml\n"))]);
    let v = w.report(&head).await;
    assert!(
        stops(&v).contains(&("policy-changed".into(), ".ham/policy/path".into())),
        "{v:#}"
    );
}

#[tokio::test]
async fn i761_no_policy_file_gives_the_built_in_empty_policy() {
    let w = world(&[]);
    let head = w.turn(&[
        ("src/calc.py", Some("def add(a, b):\n    return b + a\n")),
        (
            "tests/test_calc.py",
            Some("def test_add():\n    assert 1\n"),
        ),
    ]);
    let v = w.report(&head).await;
    assert_eq!(v["schemaVersion"], 1);
    assert_eq!(v["runId"], RUN);
    assert_eq!(v["policy"]["source"], "built-in", "{v:#}");
    assert!(
        v["policy"]["note"].as_str().unwrap().contains(POLICY),
        "the report says no policy file was found: {v:#}"
    );
    assert!(v["hardStops"].as_array().unwrap().is_empty(), "{v:#}");
    let ids: Vec<&str> = v["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, DIMENSIONS);
    for d in v["dimensions"].as_array().unwrap() {
        assert_eq!(d["weight"], 1, "{d}");
        assert_eq!(d["anchors"].as_array().unwrap().len(), 4, "{d}");
    }
    assert_eq!(v["thresholds"]["agentDraft"], 6);
    assert_eq!(v["thresholds"]["humanLed"], 11);
    assert_eq!(v["total"], 0, "{v:#}");
    assert_eq!(v["disposition"], "agent-ready");
    assert!(
        v["evaluator"]
            .as_str()
            .unwrap()
            .starts_with("delivery-risk/"),
        "{v:#}"
    );
}

#[tokio::test]
async fn i761_report_off_at_the_base_writes_no_report() {
    let change = [("src/calc.py", Some("def add(a, b):\n    return b + a\n"))];
    let on = world(&[(POLICY, "report = \"on\"\n")]);
    let head = on.turn(&change);
    assert!(
        on.record(&head).await.is_some(),
        "the same change with the report on has a record"
    );
    let off = world(&[(POLICY, "report = \"off\"\n")]);
    let head = off.turn(&change);
    assert!(
        off.record(&head).await.is_none(),
        "report = off writes no record"
    );
}

#[tokio::test]
async fn i761_a_policy_that_does_not_parse_is_a_hard_stop() {
    let w = world(&[(POLICY, "report = \"maybe\"\n")]);
    let head = w.turn(&[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))]);
    let v = w.report(&head).await;
    assert!(
        stops(&v).iter().any(|(r, _)| r == "policy-unreadable"),
        "{v:#}"
    );
    assert_eq!(v["disposition"], "human-led");
}

// ---- each dimension has a fixed floor from the diff -----------------------------------------------------------------------------------

#[tokio::test]
async fn i761_diff_size_floor_counts_changed_lines() {
    let w = world(&[]);
    let head = w.turn(&[("src/values.py", Some(&lines(450, "value")))]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "diff-size"), 2, "{v:#}");
    assert!(
        dim(&v, "diff-size")["signals"].to_string().contains("450"),
        "{v:#}"
    );
}

#[tokio::test]
async fn i761_generated_files_are_left_out_of_the_diff_size() {
    let w = world(&[(POLICY, "generated = [\"gen/**\"]\n")]);
    let head = w.turn(&[("gen/values.py", Some(&lines(450, "value")))]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "diff-size"), 0, "{v:#}");
}

#[tokio::test]
async fn i761_blast_radius_floor_counts_top_level_folders() {
    let w = world(&[]);
    let head = w.turn(&[
        ("a/x.py", Some("x = 1\n")),
        ("b/x.py", Some("x = 1\n")),
        ("c/x.py", Some("x = 1\n")),
        ("d/x.py", Some("x = 1\n")),
    ]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "blast-radius"), 2, "{v:#}");
}

#[tokio::test]
async fn i761_reversibility_floor_from_a_destructive_migration() {
    let w = world(&[]);
    let head = w.turn(&[(
        "db/migrations/0002_drop_users.sql",
        Some("DROP TABLE users;\n"),
    )]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "reversibility"), 3, "{v:#}");
}

#[tokio::test]
async fn i761_spec_ambiguity_floor_counts_open_question_markers() {
    let w = world(&[]);
    let body: String = (0..5)
        .map(|i| format!("# TODO decide case {i}\n"))
        .collect();
    let head = w.turn(&[("src/open.py", Some(&body))]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "spec-ambiguity"), 2, "{v:#}");
}

#[tokio::test]
async fn i761_verification_gaps_floor_when_code_changes_without_a_test() {
    let w = world(&[]);
    let head = w.turn(&[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "verification-gaps"), 2, "{v:#}");
    let w = world(&[]);
    let head = w.turn(&[
        ("src/calc.py", Some("def add(a, b):\n    return b + a\n")),
        (
            "tests/test_calc.py",
            Some("def test_add():\n    assert 1\n"),
        ),
    ]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "verification-gaps"), 0, "{v:#}");
}

#[tokio::test]
async fn i761_data_sensitivity_floor_from_a_sensitive_path() {
    let w = world(&[]);
    let head = w.turn(&[("config/auth/session.yaml", Some("ttl: 60\n"))]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "data-sensitivity"), 2, "{v:#}");
}

#[tokio::test]
async fn i761_architectural_novelty_floor_from_a_new_module_with_a_manifest() {
    let w = world(&[]);
    let head = w.turn(&[
        ("newsvc/main.py", Some("print(1)\n")),
        (
            "newsvc/pyproject.toml",
            Some("[project]\nname = \"newsvc\"\n"),
        ),
    ]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "architectural-novelty"), 2, "{v:#}");
}

#[tokio::test]
async fn i761_dependency_ci_infra_floor_from_ci_and_infrastructure_files() {
    let w = world(&[]);
    let head = w.turn(&[("requirements.txt", Some("requests==2.0\n"))]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "dependency-ci-infra"), 1, "{v:#}");
    let w = world(&[]);
    let head = w.turn(&[
        (".gitlab-ci.yml", Some("test:\n  script: [make]\n")),
        ("infra/main.tf", Some("resource \"x\" \"y\" {}\n")),
    ]);
    let v = w.report(&head).await;
    assert_eq!(floor(&v, "dependency-ci-infra"), 3, "{v:#}");
}

// ---- hard stops -----------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i761_a_hard_stop_path_gives_human_led() {
    let w = world(&[(POLICY, PAYMENTS_POLICY)]);
    let head = w.turn(&[("payments/refund.py", Some("x = 1\n"))]);
    let v = w.report(&head).await;
    assert_eq!(
        stops(&v),
        [("path".to_string(), "payments/refund.py".to_string())]
    );
    assert_eq!(v["disposition"], "human-led");
}

#[tokio::test]
async fn i761_a_hard_stop_content_pattern_gives_human_led() {
    let w = world(&[(POLICY, "[hard-stops]\npatterns = [\"SKIP_LOGIN_CHECK\"]\n")]);
    let head = w.turn(&[(
        "src/app.py",
        Some("import os\nflag = os.environ.get(\"SKIP_LOGIN_CHECK\")\n"),
    )]);
    let v = w.report(&head).await;
    let hit = &v["hardStops"][0];
    assert_eq!(hit["rule"], "content", "{v:#}");
    assert_eq!(hit["path"], "src/app.py");
    assert!(
        hit["evidence"].as_str().unwrap().contains("line 2"),
        "{v:#}"
    );
    assert_eq!(v["disposition"], "human-led");
}

#[tokio::test]
async fn i761_a_rename_into_a_hard_stop_path_is_a_hard_stop() {
    let w = world(&[
        (POLICY, PAYMENTS_POLICY),
        ("src/util.py", "def f():\n    return 1\n"),
    ]);
    std::fs::create_dir_all(w.work.join("payments")).unwrap();
    git(&w.work, &["mv", "src/util.py", "payments/util.py"]);
    git(&w.work, &["commit", "-q", "-m", "move"]);
    let head = w.bundle();
    let v = w.report(&head).await;
    let hit = v["hardStops"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["rule"] == "path")
        .unwrap_or_else(|| panic!("{v:#}"));
    assert_eq!(hit["path"], "payments/util.py");
    assert_eq!(hit["from"], "src/util.py", "the rename is named: {v:#}");
    assert_eq!(
        floor(&v, "diff-size"),
        0,
        "a pure move changes no line: {v:#}"
    );
    assert_eq!(v["disposition"], "human-led");
}

/// A change kind the policy lists in `exempt` raises no hard stop of its lists; a change of the policy file is never exempt.
#[tokio::test]
async fn i761_an_exempt_change_kind_raises_no_hard_stop_of_the_lists() {
    let policy = "exempt = [\"docs\"]\n\n[hard-stops]\npaths = [\"payments/**\"]\n";
    let w = world(&[(POLICY, policy)]);
    let head = w.turn(&[
        ("payments/README.md", Some("How refunds work.\n")),
        ("payments/refund.py", Some("x = 1\n")),
    ]);
    let v = w.report(&head).await;
    assert_eq!(
        stops(&v),
        [("path".to_string(), "payments/refund.py".to_string())],
        "the document is exempt, the code is not: {v:#}"
    );
    let w = world(&[(POLICY, policy)]);
    let head = w.turn(&[(POLICY, Some("exempt = [\"docs\", \"tests\"]\n"))]);
    let v = w.report(&head).await;
    assert!(
        stops(&v).contains(&("policy-changed".into(), POLICY.into())),
        "{v:#}"
    );
}

// ---- dispositions at the edges of the thresholds ---------------------------------------------------------------------------------------

#[tokio::test]
async fn i761_totals_give_the_three_dispositions_at_the_edges() {
    for (weight, want) in [
        (0, "agent-ready"),
        (5, "agent-ready"),
        (6, "agent-draft"),
        (10, "agent-draft"),
        (11, "human-led"),
    ] {
        let w = world(&[(POLICY, &weights_policy("spec-ambiguity", weight))]);
        let head = w.turn(&[("src/open.py", Some("# TODO decide\n"))]);
        let v = w.report(&head).await;
        assert_eq!(floor(&v, "spec-ambiguity"), 1, "{v:#}");
        assert_eq!(v["total"], weight, "{v:#}");
        assert_eq!(v["disposition"], want, "weight {weight}: {v:#}");
        assert!(v["hardStops"].as_array().unwrap().is_empty());
    }
}

/// The bucket of a deployed stage refuses the write of `risk.json` until its role holds the grant: the validation answers exactly what it answers
/// when the write goes through, and the change record is still written.
struct RefusingRisk {
    inner: MemBlobs,
}

impl delivery::ports::Blobs for RefusingRisk {
    async fn get_to_file(&self, key: &str, path: &Path) -> Result<Option<u64>, DeliveryError> {
        self.inner.get_to_file(key, path).await
    }
    async fn put_file(
        &self,
        key: &str,
        path: &Path,
        meta: &delivery::ports::PutMeta,
    ) -> Result<(), DeliveryError> {
        if key.ends_with("/risk.json") {
            return Err(DeliveryError::AccessDenied(format!(
                "s3 put {key}: AccessDenied"
            )));
        }
        self.inner.put_file(key, path, meta).await
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>, DeliveryError> {
        self.inner.list(prefix).await
    }
}

#[tokio::test]
async fn i761_a_refused_write_of_the_report_changes_nothing_of_the_validation() {
    let w = world(&[(POLICY, PAYMENTS_POLICY)]);
    let head = w.turn(&[("payments/refund.py", Some("x = 1\n"))]);
    let with = w.v.validate(&w.req(&head)).await.unwrap();
    assert!(w.v.blobs.get(&risk_key(RUN)).is_some());
    let blobs = RefusingRisk {
        inner: MemBlobs::default(),
    };
    blobs.inner.insert(
        &verified_bundle_key(RUN),
        w.v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    let v = Validator {
        blobs,
        scanner: NoScan,
        git: Git::new("git", w.root.join("home")),
        bucket: BUCKET.into(),
        work_root: w.root.join("scratch2"),
        secret_repair_history: Default::default(),
    };
    let without = v.validate(&w.req(&head)).await.unwrap();
    assert_eq!(
        without, with,
        "a human-led report and its refused write change no answer"
    );
    assert!(without.pass);
    assert!(v.blobs.inner.get(&risk_key(RUN)).is_none());
    assert!(
        v.blobs
            .inner
            .get(&delivery::changes::changes_key(RUN))
            .is_some()
    );
}

// ---- the zips ---------------------------------------------------------------------------------------------------------------------------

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
        cline_message: Some("Added pct(a, b).".into()),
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

type Entries = Vec<(String, Vec<u8>)>;

/// Every entry of a zip under its top folder, with its bytes.
fn open(zip: Vec<u8>) -> Entries {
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

fn entry<'a>(z: &'a Entries, name: &str) -> Option<&'a [u8]> {
    z.iter().find(|(n, _)| n == name).map(|(_, b)| b.as_slice())
}

fn text(z: &Entries, name: &str) -> String {
    String::from_utf8(
        entry(z, name)
            .unwrap_or_else(|| panic!("no {name}"))
            .to_vec(),
    )
    .unwrap()
}

struct Packaged {
    base: String,
    head: String,
    source: Entries,
    evidence: Entries,
}

/// Packages a change of `src/calc.py` on a base that also holds `base_files`; `report` is the clean-checkout test report the evidence holds.
async fn package_with(base_files: &[(&str, &str)], report: Option<Value>) -> Packaged {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut all: Vec<(&str, &str)> = vec![CALC];
    all.extend_from_slice(base_files);
    let (work, shas) = work_repo(&root, "work", &[&all]);
    let head = commit(
        &work,
        &[(
            "src/calc.py",
            Some(
                "def add(a, b):\n    return a + b\n\ndef pct(a, b):\n    return (b - a) / a * 100\n",
            ),
        )],
        "pct",
    );
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    if let Some(report) = report {
        p.blobs.insert(
            &format!("runs/{RUN}/evidence/test-report.json"),
            serde_json::to_vec(&report).unwrap(),
        );
    }
    let base = shas[0].clone();
    p.package(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(base.clone()),
        judged_base_sha: None,
        head_sha: head.clone(),
        objective: "Add pct(a, b)".into(),
        target: DeliveryTarget::PullRequest,
        workflow_files: false,
        pr_url: None,
        direct: evidence(),
    })
    .await
    .unwrap();
    let sha7 = &head[..7];
    let source = open(p.blobs.get(&s3::deliverable_key(RUN, REPO, sha7)).unwrap());
    let evidence = open(
        p.blobs
            .get(&s3::evidence_archive_key(RUN, REPO, sha7))
            .unwrap(),
    );
    Packaged {
        base,
        head,
        source,
        evidence,
    }
}

async fn package(base_files: &[(&str, &str)]) -> Packaged {
    package_with(base_files, None).await
}

fn contents(md: &str) -> &str {
    &md[md.find("## Contents\n").expect("a Contents section")..]
}

#[tokio::test]
async fn i761_both_zips_hold_risk_md_and_evidence_risk_json_bound_to_base_head_and_policy() {
    let z = package(&[(POLICY, PAYMENTS_POLICY)]).await;
    let policy_sha = sha256_hex(PAYMENTS_POLICY.as_bytes());
    for (zip, names) in [("source", &z.source), ("evidence", &z.evidence)] {
        let json = entry(names, "evidence/risk.json")
            .unwrap_or_else(|| panic!("the {zip} zip holds no evidence/risk.json"));
        let md = text(names, "RISK.md");
        let v: Value = serde_json::from_slice(json).unwrap();
        assert_eq!(v["base"]["sha"], z.base, "{v:#}");
        assert_eq!(v["headSha"], z.head);
        assert_eq!(v["policy"]["sha256"], policy_sha);
        assert_eq!(v["advisory"], true);
        for bound in [
            z.base.as_str(),
            z.head.as_str(),
            policy_sha.as_str(),
            v["disposition"].as_str().unwrap(),
        ] {
            assert!(
                md.contains(bound),
                "RISK.md of the {zip} zip lacks {bound}\n{md}"
            );
        }
        assert!(md.contains("advisory"), "{md}");
        assert_eq!(banned_claim_word(&md), None, "{md}");
        // MANIFEST.sha256 covers both.
        let manifest = text(names, "MANIFEST.sha256");
        for (name, body) in [("RISK.md", md.as_bytes()), ("evidence/risk.json", json)] {
            assert!(
                manifest.contains(&format!("{}  {name}\n", sha256_hex(body))),
                "the {zip} zip's manifest lacks {name}\n{manifest}"
            );
        }
        let ev = text(names, "EVIDENCE.md");
        let c = contents(&ev);
        assert!(c.contains("- `RISK.md`: "), "{c}");
        assert!(c.contains("- `evidence/risk.json`: "), "{c}");
    }
}

#[tokio::test]
async fn i761_report_off_puts_neither_file_in_a_zip() {
    let z = package(&[(POLICY, "report = \"off\"\n")]).await;
    for names in [&z.source, &z.evidence] {
        assert!(entry(names, "RISK.md").is_none());
        assert!(entry(names, "evidence/risk.json").is_none());
        assert!(!text(names, "EVIDENCE.md").contains("RISK.md"));
    }
}

/// The packager's copy adds what the harness itself saw: each command of the clean-checkout test report with its exit code. What the run's
/// own log said about the same command (`logged`, agent-reported) stays apart and never lowers a floor.
#[tokio::test]
async fn i761_the_zip_report_names_the_harness_observed_commands_apart_from_the_agent_reported_ones()
 {
    let report = serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "headSha": "c".repeat(40), "status": "ran", "durationMs": 900,
        "steps": [{
            "role": "test", "source": "lifecycle_log", "command": "pytest -q", "exitCode": 1, "durationMs": 800,
            "outputTail": "1 failed", "logged": {"exitCode": 0, "passed": 3, "failed": 0}
        }]
    });
    let z = package_with(&[], Some(report)).await;
    let v: Value = serde_json::from_slice(entry(&z.source, "evidence/risk.json").unwrap()).unwrap();
    let ver = &v["verification"];
    assert_eq!(
        ver["observed"],
        serde_json::json!([{"command": "pytest -q", "exitCode": 1}]),
        "{v:#}"
    );
    assert_eq!(
        ver["agentReported"],
        serde_json::json!([{"command": "pytest -q", "exitCode": 0}]),
        "{v:#}"
    );
    assert_eq!(
        floor(&v, "verification-gaps"),
        3,
        "a failing observed command: {v:#}"
    );
    let md = text(&z.source, "RISK.md");
    assert!(md.contains("`pytest -q`"), "{md}");
}

/// The example policy of the user guide (section "The risk report", its first `toml` block) is a policy the validator reads: committed at the
/// base, the report names it as the base commit's policy and raises no hard stop for a policy that cannot be read. The test holds whatever
/// the example's values are.
#[tokio::test]
async fn i761_the_user_guide_example_policy_is_read() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    let at = guide.find("### The risk report\n").expect("the section");
    let rest = &guide[at..];
    let start = rest.find("```toml\n").expect("a toml block") + "```toml\n".len();
    let end = start + rest[start..].find("```").unwrap();
    let example = &rest[start..end];
    let w = world(&[(POLICY, example)]);
    let head = w.turn(&[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))]);
    match w.record(&head).await {
        // The example may switch the report off; then nothing is written and nothing more is asked.
        None => assert!(example.contains("report = \"off\""), "no record"),
        Some(v) => {
            assert_eq!(v["policy"]["source"], "base-commit", "{v:#}");
            assert_eq!(v["policy"]["sha256"], sha256_hex(example.as_bytes()));
            assert!(
                !stops(&v).iter().any(|(r, _)| r == "policy-unreadable"),
                "the example does not parse: {v:#}"
            );
        }
    }
}
