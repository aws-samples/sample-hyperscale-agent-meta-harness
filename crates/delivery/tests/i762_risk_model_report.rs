//! Issue 762: the packager's risk report with the model's part. `run-session`'s op `score-risk` writes `runs/<run>/evidence/risk-model.json`
//! (the model's bounded scores and evidence for the judged dimensions); the packager uses it only when it is bound to the same run, base,
//! head, policy SHA-256 and fixed rules. Each judged dimension's score is then the maximum of its fixed floor, the model's bounded score and
//! the uncertainty floor (1 when the model's answer is missing, malformed, out of range or unsupported). Code computes the total and the
//! disposition; the hard stops are the fixed rules' alone; the model's evidence is shown as the model's. The base commit's policy switches
//! the model part off with `model = "off"`. The bundle validator's record carries the switch and a bounded, redacted excerpt of the added
//! lines, which is what the model reads.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::files::sha256_hex;
use delivery::gateway::{Gateway, PushPrRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::{
    DeliveryTarget, Finding, Limits, SecretScanner, ValidateRequest, Validator,
};
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource, banned_claim_word};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const REPO: &str = "calc";
const POLICY_PATH: &str = ".ham/policy/pr-risk.toml";
const CALC: (&str, &str) = ("src/calc.py", "def add(a, b):\n    return a + b\n");
/// A policy with no hard stop.
const PLAIN_POLICY: &str = "report = \"on\"\n";
/// A policy whose hard stop every change of `src/` meets.
const SRC_STOP_POLICY: &str = "report = \"on\"\n\n[hard-stops]\npaths = [\"src/**\"]\n";
/// The switch of the model part, off.
const MODEL_OFF_POLICY: &str = "report = \"on\"\nmodel = \"off\"\n";
const JUDGED: [&str; 5] = [
    "blast-radius",
    "reversibility",
    "spec-ambiguity",
    "verification-gaps",
    "architectural-novelty",
];
const PCT: &str = "def add(a, b):\n    return a + b\n\ndef pct(a, b):\n    # TODO what if a is 0\n    return (b - a) / a * 100\n";
const PROMPT_SHA: &str = "5555555555555555555555555555555555555555555555555555555555555555";
const SCHEMA_SHA: &str = "6666666666666666666666666666666666666666666666666666666666666666";

/// An AWS access key id, built at run time so no key-shaped text is committed.
fn fake_key() -> String {
    ["AKIA", "Q7RZ", "W2X3", "Y4Z5", "A6B7"].concat()
}

struct NoScan;

impl SecretScanner for NoScan {
    async fn scan(&self, _repo: &Path, _range: &str) -> Result<Vec<Finding>, DeliveryError> {
        Ok(vec![])
    }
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

/// A repository whose base holds `src/calc.py` and the policy, the run's change of `src/calc.py`, the validator and the packager over it.
struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    base: String,
    head: String,
    policy: String,
    v: Validator<MemBlobs, NoScan>,
    p: Packager<MemBlobs, FakeArtifacts>,
}

fn world(policy: &str, change: &str) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[&[CALC, (POLICY_PATH, policy)]]);
    let head = commit(&work, &[("src/calc.py", Some(change))], "pct");
    let w = World {
        _tmp: tmp,
        v: Validator {
            blobs: MemBlobs::default(),
            scanner: NoScan,
            git: Git::new("git", &home),
            bucket: BUCKET.into(),
            work_root: root.join("scratch"),
            secret_repair_history: Default::default(),
        },
        p: Packager {
            blobs: MemBlobs::default(),
            artifacts: FakeArtifacts::default(),
            git: Git::new("git", &home),
            bucket: BUCKET.into(),
            work_root: root.join("scratch-p"),
            gitleaks_bin: common_gitleaks_bin(),
        },
        root,
        work,
        base: shas[0].clone(),
        head,
        policy: sha256_hex(policy.as_bytes()),
    };
    w.store_bundle();
    w
}

impl World {
    fn store_bundle(&self) {
        let f = self.root.join("verified.bundle");
        verified_bundle(&self.work, RUN, &f);
        let bytes = std::fs::read(&f).unwrap();
        self.v
            .blobs
            .insert(&verified_bundle_key(RUN), bytes.clone());
        self.p.blobs.insert(&verified_bundle_key(RUN), bytes);
    }
    /// The validator's record (`deliverable/risk.json`) of the head.
    async fn validated(&self) -> Value {
        let out = self
            .v
            .validate(&ValidateRequest {
                run_id: RUN.into(),
                base_sha: Some(self.base.clone()),
                head_sha: self.head.clone(),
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
            })
            .await
            .unwrap();
        assert!(out.pass, "{:?}", out.violations);
        let bytes = self
            .v
            .blobs
            .get(&format!("runs/{RUN}/deliverable/risk.json"))
            .expect("the record");
        serde_json::from_slice(&bytes).unwrap()
    }
    /// Stores the model's record as `score-risk` writes it.
    fn model_record(&self, record: &Value) {
        self.p.blobs.insert(
            &format!("runs/{RUN}/evidence/risk-model.json"),
            serde_json::to_vec(record).unwrap(),
        );
    }
    /// Packages the head and answers the source zip's `evidence/risk.json`, its `RISK.md` and the evidence zip's `evidence/risk.json`.
    async fn package(&self) -> (Value, String, Value) {
        self.p
            .package(&PackageRequest {
                with_report: false,
                run_id: RUN.into(),
                repo: REPO.into(),
                base_sha: Some(self.base.clone()),
                judged_base_sha: None,
                head_sha: self.head.clone(),
                objective: "Add pct(a, b)".into(),
                target: DeliveryTarget::PullRequest,
                workflow_files: false,
                pr_url: None,
                direct: evidence(),
            })
            .await
            .unwrap();
        let sha7 = &self.head[..7];
        let source = open(
            self.p
                .blobs
                .get(&s3::deliverable_key(RUN, REPO, sha7))
                .unwrap(),
        );
        let ev = open(
            self.p
                .blobs
                .get(&s3::evidence_archive_key(RUN, REPO, sha7))
                .unwrap(),
        );
        let json = |z: &Entries| -> Value {
            serde_json::from_slice(entry(z, "evidence/risk.json").expect("risk.json")).unwrap()
        };
        let md = String::from_utf8(entry(&source, "RISK.md").expect("RISK.md").to_vec()).unwrap();
        (json(&source), md, json(&ev))
    }
    /// The record `score-risk` writes for this run's head, with the model's `scores` (id, score, evidence; `None` for a dimension the
    /// model left uncertain).
    fn record(&self, scores: &[(&str, Option<u64>)]) -> Value {
        let dims: Vec<Value> = JUDGED
            .iter()
            .map(|id| match scores.iter().find(|(d, _)| d == id) {
                Some((_, Some(s))) => json!({"id": id, "score": s, "uncertain": false, "supported": true,
                    "evidence": [format!("the model's reason for {id}")], "paths": ["src/calc.py"]}),
                _ => json!({"id": id, "score": null, "uncertain": true, "supported": false, "evidence": [], "paths": [],
                    "why": "the answer gave no score of 0 to 3"}),
            })
            .collect();
        json!({
            "schemaVersion": 1, "runId": RUN, "base": {"kind": "commit", "sha": self.base}, "headSha": self.head,
            "policySha256": self.policy, "fixedEvaluator": "delivery-risk/1", "evaluator": "risk-model/1", "advisory": true,
            "state": "scored", "prompt": {"sha256": PROMPT_SHA}, "answerSchemaSha256": SCHEMA_SHA,
            "model": {"id": "us.anthropic.claude-haiku-5-5", "region": "us-east-1", "maxTokens": 1200},
            "judged": JUDGED, "uncertainFloor": 1, "dimensions": dims, "ignored": []
        })
    }
}

type Entries = Vec<(String, Vec<u8>)>;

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

fn dim<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["dimensions"]
        .as_array()
        .unwrap_or_else(|| panic!("no dimensions: {v:#}"))
        .iter()
        .find(|d| d["id"] == id)
        .unwrap_or_else(|| panic!("no dimension {id}: {v:#}"))
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a number: {v}"))
}

/// The score each dimension must have: the maximum of the fixed floor, the model's accepted score and the uncertainty floor.
fn expected(floor: u64, model: Option<u64>, uncertain: bool) -> u64 {
    floor.max(model.unwrap_or(0)).max(u64::from(uncertain))
}

#[tokio::test]
async fn i762_each_judged_dimension_is_the_maximum_of_floor_model_score_and_uncertainty_floor() {
    let w = world(PLAIN_POLICY, PCT);
    let fixed = w.validated().await;
    let scores = [
        ("spec-ambiguity", Some(3)),
        ("verification-gaps", Some(0)),
        ("blast-radius", Some(2)),
        ("reversibility", Some(0)),
    ];
    w.model_record(&w.record(&scores));
    let (v, _, ev) = w.package().await;
    assert_eq!(v["model"]["used"], true, "{v:#}");
    let mut total = 0;
    for d in v["dimensions"].as_array().unwrap() {
        let id = d["id"].as_str().unwrap();
        let floor = n(&dim(&fixed, id)["floor"]);
        assert_eq!(
            n(&d["floor"]),
            floor,
            "the fixed floor is the validator's: {d}"
        );
        let want = if JUDGED.contains(&id) {
            let model = scores.iter().find(|(x, _)| *x == id).and_then(|(_, s)| *s);
            expected(floor, model, model.is_none())
        } else {
            assert!(d["modelScore"].is_null(), "{d}");
            floor
        };
        assert_eq!(n(&d["score"]), want, "{id}: {d}");
        assert_eq!(n(&d["weighted"]), want * n(&d["weight"]), "{d}");
        total += n(&d["weighted"]);
    }
    // The floors the change gives: a marker (spec 1), a source change with no test (verification 2); the model's 0 does not lower it.
    assert_eq!(n(&dim(&v, "verification-gaps")["score"]), 2, "{v:#}");
    assert_eq!(n(&dim(&v, "spec-ambiguity")["score"]), 3, "{v:#}");
    assert_eq!(
        n(&dim(&v, "architectural-novelty")["score"]),
        1,
        "uncertain, never 0: {v:#}"
    );
    assert_eq!(dim(&v, "architectural-novelty")["uncertain"], true);
    assert_eq!(n(&dim(&v, "architectural-novelty")["uncertaintyFloor"]), 1);
    // Code computes the total and the disposition from the scores.
    assert_eq!(n(&v["total"]), total, "{v:#}");
    let want = if total >= 11 {
        "human-led"
    } else if total >= 6 {
        "agent-draft"
    } else {
        "agent-ready"
    };
    assert_eq!(v["disposition"], want, "{v:#}");
    assert!(
        n(&v["total"]) > n(&fixed["total"]),
        "the model raised the total: {v:#}"
    );
    assert_eq!(v, ev, "both zips hold the same report");
}

#[tokio::test]
async fn i762_a_lower_missing_malformed_or_out_of_range_answer_never_lowers_a_score_or_clears_a_hard_stop()
 {
    let w = world(SRC_STOP_POLICY, PCT);
    w.validated().await;
    let (alone, _, _) = w.package().await;
    assert_eq!(alone["model"]["used"], false, "{alone:#}");
    assert_eq!(alone["disposition"], "human-led");
    assert!(!alone["hardStops"].as_array().unwrap().is_empty());
    // Every score 0, one out of range, one not a number, one left out, and members the model may not set.
    let mut r = w.record(&[
        ("spec-ambiguity", Some(0)),
        ("verification-gaps", Some(0)),
        ("blast-radius", Some(0)),
    ]);
    let dims = r["dimensions"].as_array_mut().unwrap();
    dims[1] = json!({"id": "reversibility", "score": 9, "uncertain": false, "supported": true, "evidence": ["x"], "paths": []});
    dims[4] = json!({"id": "architectural-novelty", "score": "two", "uncertain": false, "supported": true, "evidence": ["x"], "paths": []});
    dims.push(json!({"id": "diff-size", "score": 0, "uncertain": false, "supported": true, "evidence": ["x"], "paths": []}));
    r["total"] = json!(0);
    r["disposition"] = json!("agent-ready");
    r["hardStops"] = json!([]);
    w.model_record(&r);
    let (v, md, _) = w.package().await;
    assert_eq!(v["model"]["used"], true, "{v:#}");
    for d in v["dimensions"].as_array().unwrap() {
        let id = d["id"].as_str().unwrap();
        let before = n(&dim(&alone, id)["score"]);
        assert!(n(&d["score"]) >= before, "{id} was lowered: {d}");
        assert!(n(&d["score"]) >= n(&d["floor"]), "{d}");
    }
    for id in ["reversibility", "architectural-novelty"] {
        assert_eq!(dim(&v, id)["uncertain"], true, "{v:#}");
        assert!(
            dim(&v, id)["modelScore"].is_null(),
            "an answer out of range is no score: {v:#}"
        );
        assert!(n(&dim(&v, id)["score"]) >= 1, "uncertain is never 0: {v:#}");
    }
    assert_eq!(
        n(&dim(&v, "diff-size")["score"]),
        n(&dim(&alone, "diff-size")["score"]),
        "an unjudged dimension is the rules' alone"
    );
    assert_eq!(
        v["hardStops"], alone["hardStops"],
        "the hard stops are the rules' alone"
    );
    assert_eq!(
        v["disposition"], "human-led",
        "a hard stop is never cleared: {v:#}"
    );
    assert!(n(&v["total"]) >= n(&alone["total"]), "{v:#}");
    assert!(
        md.contains("Hard stops") && md.contains("`src/calc.py`"),
        "{md}"
    );
}

#[tokio::test]
async fn i762_the_report_names_prompt_hash_model_evaluators_policy_hash_base_and_head_and_the_evidence_is_the_models()
 {
    let w = world(PLAIN_POLICY, PCT);
    w.validated().await;
    w.model_record(&w.record(&[("spec-ambiguity", Some(3)), ("verification-gaps", Some(3))]));
    let (v, md, _) = w.package().await;
    let m = &v["model"];
    assert_eq!(m["promptSha256"], PROMPT_SHA, "{v:#}");
    assert_eq!(m["answerSchemaSha256"], SCHEMA_SHA);
    assert_eq!(m["id"], "us.anthropic.claude-haiku-5-5");
    assert_eq!(m["evaluator"], "risk-model/1");
    assert_eq!(v["evaluator"], "delivery-risk/1");
    assert_eq!(v["policy"]["sha256"], w.policy.as_str());
    assert_eq!(v["base"]["sha"], w.base.as_str());
    assert_eq!(v["headSha"], w.head.as_str());
    let d = dim(&v, "spec-ambiguity");
    assert_eq!(
        d["modelEvidence"],
        json!(["the model's reason for spec-ambiguity"]),
        "{d}"
    );
    for bound in [
        PROMPT_SHA,
        "us.anthropic.claude-haiku-5-5",
        "risk-model/1",
        "delivery-risk/1",
        w.policy.as_str(),
        w.base.as_str(),
        w.head.as_str(),
    ] {
        assert!(md.contains(bound), "RISK.md lacks {bound}\n{md}");
    }
    assert!(md.contains("the model's reason for spec-ambiguity"), "{md}");
    assert!(
        md.contains("the model's own words"),
        "the evidence is the model's, not a fact: {md}"
    );
    assert!(md.contains("never lower"), "{md}");
    // The opening line says that a model took part, not that fixed rules alone computed the report.
    let opening = md.lines().nth(2).unwrap_or_default();
    assert!(opening.contains("utility model"), "{opening}");
    assert_eq!(banned_claim_word(&md), None, "{md}");
}

#[tokio::test]
async fn i762_a_record_of_another_head_base_policy_or_rules_is_not_used() {
    let w = world(PLAIN_POLICY, PCT);
    w.validated().await;
    let (alone, md_alone, _) = w.package().await;
    let good = w.record(&[("spec-ambiguity", Some(3)), ("verification-gaps", Some(3))]);
    for (member, value) in [
        ("headSha", json!("c".repeat(40))),
        ("base", json!({"kind": "commit", "sha": "d".repeat(40)})),
        ("policySha256", json!("e".repeat(64))),
        ("fixedEvaluator", json!("delivery-risk/0")),
        ("runId", json!("01M9F73TE11NY9378J5Q6K7MM7")),
    ] {
        let mut r = good.clone();
        r[member] = value;
        w.model_record(&r);
        let (v, md, _) = w.package().await;
        assert_eq!(v["model"]["used"], false, "{member}: {v:#}");
        assert!(
            v["model"]["note"]
                .as_str()
                .is_some_and(|s| s.contains("not bound")),
            "{member}: {v:#}"
        );
        assert_eq!(v["dimensions"], alone["dimensions"], "{member}");
        assert_eq!(v["total"], alone["total"]);
        assert_eq!(v["disposition"], alone["disposition"]);
        assert!(!md.contains("the model's reason"), "{member}: {md}");
    }
    // No record at all (a stage without the step, or a call that was never made) leaves the fixed report as it was.
    assert!(!md_alone.contains("Model score"), "{md_alone}");
    assert_eq!(alone["model"]["used"], false);
}

#[tokio::test]
async fn i762_model_off_in_the_base_policy_leaves_the_fixed_report_alone() {
    let w = world(MODEL_OFF_POLICY, PCT);
    let fixed = w.validated().await;
    assert_eq!(
        fixed["modelScoring"], "off",
        "the validator's record carries the switch: {fixed:#}"
    );
    assert!(
        fixed.get("modelInput").is_none(),
        "no excerpt is written for a model that is off: {fixed:#}"
    );
    w.model_record(&w.record(&[("spec-ambiguity", Some(3)), ("verification-gaps", Some(3))]));
    let (v, md, _) = w.package().await;
    assert_eq!(v["model"]["used"], false, "{v:#}");
    assert_eq!(v["model"]["switch"], "off");
    for d in v["dimensions"].as_array().unwrap() {
        assert_eq!(d["score"], d["floor"], "{d}");
    }
    assert!(!md.contains("the model's reason"), "{md}");
    // The default is on.
    let on = world(PLAIN_POLICY, PCT);
    assert_eq!(on.validated().await["modelScoring"], "on");
}

#[tokio::test]
async fn i762_a_changed_head_gives_a_new_report_and_the_old_record_is_not_used() {
    let mut w = world(PLAIN_POLICY, PCT);
    w.validated().await;
    w.model_record(&w.record(&[("spec-ambiguity", Some(3))]));
    let (first, _, _) = w.package().await;
    assert_eq!(first["model"]["used"], true);
    // A second commit moves the head; the record of the first head stays in the bucket.
    w.head = commit(
        &w.work,
        &[(
            "src/calc.py",
            Some("def add(a, b):\n    return a + b + 0\n"),
        )],
        "again",
    );
    w.store_bundle();
    w.validated().await;
    let (second, _, _) = w.package().await;
    assert_eq!(second["headSha"], w.head.as_str());
    assert_ne!(first["headSha"], second["headSha"]);
    assert_eq!(
        second["model"]["used"], false,
        "the record of the earlier head is not this head's: {second:#}"
    );
    assert_ne!(first, second);
}

#[tokio::test]
async fn i762_the_validator_writes_a_bounded_redacted_excerpt_of_the_added_lines_for_the_model() {
    let key = fake_key();
    let body = format!("{PCT}KEY = \"{key}\"\n{}", "x = 1\n".repeat(5_000));
    let w = world(PLAIN_POLICY, &body);
    let fixed = w.validated().await;
    let input = &fixed["modelInput"];
    let files = input["files"]
        .as_array()
        .unwrap_or_else(|| panic!("{fixed:#}"));
    assert_eq!(files[0]["path"], "src/calc.py");
    let text = input.to_string();
    assert!(text.contains("def pct(a, b):"), "{text}");
    assert!(!text.contains(&key), "the excerpt is redacted: {text}");
    assert!(
        text.len() < 40_000,
        "the excerpt is bounded: {} bytes",
        text.len()
    );
    assert_eq!(input["cut"], true, "{input}");
}

/// The record `run-session`'s op writes (its own test keeps this fixture), bound to this repository's base, head and policy: the packager
/// merges it, so the two halves of the model part agree on the wire.
#[tokio::test]
async fn i762_the_packager_merges_the_record_the_op_writes() {
    let w = world(PLAIN_POLICY, PCT);
    let fixed = w.validated().await;
    let text = include_str!("fixtures/i762-risk-model-record.json");
    let mut r: Value = serde_json::from_str(text).unwrap();
    r["runId"] = json!(RUN);
    r["base"] = fixed["base"].clone();
    r["headSha"] = fixed["headSha"].clone();
    r["policySha256"] = fixed["policy"]["sha256"].clone();
    w.model_record(&r);
    let (v, md, _) = w.package().await;
    assert_eq!(v["model"]["used"], true, "{v:#}");
    assert_eq!(v["model"]["promptSha256"], r["prompt"]["sha256"]);
    assert_eq!(v["model"]["maxTokens"], r["model"]["maxTokens"]);
    for e in r["dimensions"].as_array().unwrap() {
        let id = e["id"].as_str().unwrap();
        let d = dim(&v, id);
        let floor = n(&d["floor"]);
        assert_eq!(d["modelScore"], e["score"], "{d}");
        assert_eq!(n(&d["score"]), floor.max(n(&e["score"])), "{d}");
    }
    assert!(md.contains("Only the calculator module changes."), "{md}");
}

/// A record that calls a score supported but gives no evidence for it (a record not written by `score-risk`): the packager holds the
/// dimension uncertain and shows no evidence, so a score never stands on nothing. The score still never drops below the floor.
#[tokio::test]
async fn i762_a_score_without_evidence_is_uncertain_in_the_packager_too() {
    let w = world(PLAIN_POLICY, PCT);
    w.validated().await;
    let mut r = w.record(&[("spec-ambiguity", Some(3))]);
    let spec = r["dimensions"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|d| d["id"] == "spec-ambiguity")
        .unwrap();
    spec["evidence"] = json!(["  "]);
    w.model_record(&r);
    let (v, _, _) = w.package().await;
    assert_eq!(v["model"]["used"], true, "{v:#}");
    let d = dim(&v, "spec-ambiguity");
    assert_eq!(d["uncertain"], true, "no evidence, no supported score: {d}");
    assert!(n(&d["score"]) >= n(&d["floor"]).max(1), "{d}");
}

const GIVEN: &str = "Cline reported done\nRun x.";

impl World {
    /// The description of the pull request `push-pr` opens for this head, with the evidence objects the packager reads and `extra` members.
    async fn pull_request(&self, extra: Value) -> String {
        let (gw, r) = self.gateway(extra);
        gw.push_pr(&r).await.unwrap();
        let prs = gw.codecommit.prs.lock().unwrap();
        prs[0].0.description.clone()
    }
    fn gateway(
        &self,
        extra: Value,
    ) -> (
        Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
        PushPrRequest,
    ) {
        let remotes = self.root.join("remotes");
        if !remotes.exists() {
            std::fs::create_dir_all(&remotes).unwrap();
            let bare = publish(&self.work, &remotes, FIXTURE);
            git(&bare, &["update-ref", "refs/heads/main", &self.base]);
        }
        let gw = Gateway {
            codecommit: FakeCodeCommit::new(&remotes),
            allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
            blobs: MemBlobs::default(),
            remotes: LocalRemotes::new(&remotes),
            git: Git::new("git", self.root.join("home")),
            stage: "live".into(),
            owner: "team-a".into(),
            bucket: BUCKET.into(),
            work_root: self.root.join("scratch-g"),
            gitleaks_bin: common_gitleaks_bin(),
            clock: || 1_796_842_800,
            repo_names: Default::default(),
            throttle: Default::default(),
        };
        for key in self.p.blobs.keys() {
            gw.blobs.insert(&key, self.p.blobs.get(&key).unwrap());
        }
        // The role may not list the bucket, so S3 refuses a key that is not there.
        for name in ["risk-model.json", "test-report.json"] {
            let key = format!("runs/{RUN}/evidence/{name}");
            if self.p.blobs.get(&key).is_none() {
                gw.blobs.deny(&key);
            }
        }
        let mut v = json!({"runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": self.head, "title": "Add pct", "description": GIVEN});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        (gw, serde_json::from_value(v).unwrap())
    }
    /// Stores the clean-checkout test report `v`, with the members every report has.
    fn test_report(&self, mut v: Value) {
        v["schemaVersion"] = json!(1);
        v["runId"] = json!(RUN);
        v["headSha"] = json!(self.head);
        v["durationMs"] = json!(9);
        let key = harness_protocol::direct::s3::evidence_test_report_key(RUN);
        self.p.blobs.insert(&key, serde_json::to_vec(&v).unwrap());
    }
}

#[tokio::test]
async fn i762_the_pull_request_says_the_disposition_and_the_total_of_the_zips_report() {
    let w = world(PLAIN_POLICY, PCT);
    let mut seen = Vec::new();
    // The fixed rules alone; then the model's scores; then a command that failed in the clean checkout; then a report that is not there yet.
    for step in 0..4 {
        match step {
            1 => w.model_record(&w.record(&JUDGED.map(|d| (d, Some(2))))),
            2 => w.test_report(json!({"status": "ran", "steps": [{
                "role": "test", "source": "test_command_file", "command": "pytest", "exitCode": 1, "timedOut": false,
                "durationMs": 9, "outputTail": "", "outputTruncated": false}]})),
            3 => w.test_report(json!({"status": "not_run", "steps": [],
                "reason": harness_protocol::direct::report_not_ready_reason(RUN)})),
            _ => {}
        }
        let (risk, _, _) = w.package().await;
        let line = format!(
            "Risk report (advisory): {}, total {}. `RISK.md` in the zip holds the rest.",
            risk["disposition"].as_str().unwrap(),
            risk["total"]
        );
        let said = w.pull_request(json!({"riskBase": w.base})).await;
        assert_eq!(said, format!("{GIVEN}\n\n{line}"), "step {step}");
        assert_eq!(banned_claim_word(&line), None);
        seen.push(n(&risk["total"]));
    }
    // TRIGGER PRESENT: the model's scores and the failed command each raise the total.
    assert!(seen[0] < seen[1] && seen[1] < seen[2], "{seen:?}");
}

/// Pins what stays: no report, no line, and nothing else changes in the description.
#[tokio::test]
async fn i762_a_pull_request_without_a_report_has_no_line() {
    // The base commit's policy switches the report off.
    let w = world("report = \"off\"\n", PCT);
    assert_eq!(w.pull_request(json!({"riskBase": w.base})).await, GIVEN);
    let w = world(PLAIN_POLICY, PCT);
    // The plan of an earlier release names no base; a base the bundle does not hold gives no disposition.
    assert_eq!(w.pull_request(json!({})).await, GIVEN);
    let absent = json!({"riskBase": "9".repeat(40)});
    assert_eq!(w.pull_request(absent).await, GIVEN);
    // A description with no room for the line is delivered as it is.
    let full = "d".repeat(10_240);
    let long = json!({"riskBase": w.base, "description": full});
    assert_eq!(w.pull_request(long).await, full);
}

/// CodeCommit refuses a retried request whose description differs, so a read that can pass on a retry ends the call before the push.
#[tokio::test]
async fn i762_a_read_that_can_pass_on_a_retry_opens_no_pull_request_without_the_line() {
    let w = world(PLAIN_POLICY, PCT);
    let (gw, r) = w.gateway(json!({"riskBase": w.base}));
    *gw.blobs.faulty.lock().unwrap() = Some(format!("runs/{RUN}/evidence/risk-model.json"));
    let e = gw.push_pr(&r).await.unwrap_err();
    assert!(matches!(e, DeliveryError::Unavailable(_)), "{e}");
    assert!(gw.codecommit.prs.lock().unwrap().is_empty());
}
