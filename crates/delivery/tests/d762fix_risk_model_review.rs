//! Review of run D762: the fixes of the packager's model part of the risk report.
//!
//! * Finding 2: a model's evidence string that holds a claim word of the product (`harness_protocol::direct::BANNED_CLAIM_WORDS`) never
//!   reaches `RISK.md` or `evidence/risk.json`; the dimension is uncertain with its reason and never drops below its floor.
//! * Finding 4: a score the record calls unsupported or uncertain still raises the dimension (an escalation) and shows uncertain.
//! * Finding 7: a report without a model record says that no model part is in it, in words that also cover a call whose result was lost.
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
use serde_json::{Value, json};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const REPO: &str = "calc";
const POLICY_PATH: &str = ".ham/policy/pr-risk.toml";
const CALC: (&str, &str) = ("src/calc.py", "def add(a, b):\n    return a + b\n");
const PLAIN_POLICY: &str = "report = \"on\"\n";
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

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[&[CALC, (POLICY_PATH, PLAIN_POLICY)]]);
    let head = commit(&work, &[("src/calc.py", Some(PCT))], "pct");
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
        policy: sha256_hex(PLAIN_POLICY.as_bytes()),
    };
    let f = w.root.join("verified.bundle");
    verified_bundle(&w.work, RUN, &f);
    let bytes = std::fs::read(&f).unwrap();
    w.v.blobs.insert(&verified_bundle_key(RUN), bytes.clone());
    w.p.blobs.insert(&verified_bundle_key(RUN), bytes);
    w
}

type Entries = Vec<(String, Vec<u8>)>;

fn open(zip: Vec<u8>) -> Entries {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut out = Vec::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        // The entries sit under one top folder; the report's names are relative to it.
        let name = f.name().unwrap().to_string();
        let rel = name
            .split_once('/')
            .map_or(name.clone(), |(_, r)| r.to_string());
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        out.push((rel, b));
    }
    out
}

impl World {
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

    fn model_record(&self, record: &Value) {
        self.p.blobs.insert(
            &format!("runs/{RUN}/evidence/risk-model.json"),
            serde_json::to_vec(record).unwrap(),
        );
    }

    /// The source zip's `evidence/risk.json` and its `RISK.md`.
    async fn package(&self) -> (Value, String) {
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
        let source = open(
            self.p
                .blobs
                .get(&s3::deliverable_key(RUN, REPO, &self.head[..7]))
                .unwrap(),
        );
        let get = |name: &str| {
            source
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, b)| b.clone())
                .unwrap_or_else(|| panic!("no {name}"))
        };
        (
            serde_json::from_slice(&get("evidence/risk.json")).unwrap(),
            String::from_utf8(get("RISK.md")).unwrap(),
        )
    }

    /// A record bound to this run whose judged entries are `entries` by id (the others: a supported 0 with plain evidence).
    fn record_with(&self, entries: &[(&str, Value)]) -> Value {
        let dims: Vec<Value> = JUDGED
            .iter()
            .map(|id| {
                entries.iter().find(|(d, _)| d == id).map(|(_, e)| e.clone()).unwrap_or_else(|| {
                    json!({"id": id, "score": 0, "uncertain": false, "supported": true,
                        "evidence": [format!("the model's reason for {id}")], "paths": ["src/calc.py"]})
                })
            })
            .collect();
        json!({
            "schemaVersion": 1, "runId": RUN, "base": {"kind": "commit", "sha": self.base}, "headSha": self.head,
            "policySha256": self.policy, "fixedEvaluator": "delivery-risk/1", "evaluator": "risk-model/2", "advisory": true,
            "state": "scored", "prompt": {"sha256": PROMPT_SHA}, "answerSchemaSha256": SCHEMA_SHA,
            "model": {"id": "us.anthropic.claude-haiku-5-5", "region": "us-east-1", "maxTokens": 1500},
            "judged": JUDGED, "uncertainFloor": 1, "dimensions": dims, "ignored": []
        })
    }
}

fn dim<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id)
        .unwrap_or_else(|| panic!("no dimension {id}: {v:#}"))
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a number: {v}"))
}

/// Finding 2: a record (as a model answer could make one) whose evidence and reason say `pct is tested`: RISK.md and the JSON report hold no
/// claim word, the claim is not shown, the dimension is uncertain and its score is never below its fixed floor or the uncertainty floor.
#[tokio::test]
async fn d762fix_a_models_claim_word_never_reaches_risk_md_and_the_dimension_keeps_its_floor() {
    let w = world();
    let fixed = w.validated().await;
    let r = w.record_with(&[
        (
            "verification-gaps",
            json!({"id": "verification-gaps", "score": 0, "uncertain": false, "supported": true,
                "evidence": ["pct is tested", "pct is tested by test_pct."], "paths": ["src/calc.py"]}),
        ),
        (
            "spec-ambiguity",
            json!({"id": "spec-ambiguity", "score": 1, "uncertain": true, "supported": false,
                "evidence": ["The request leaves pct(0, b) open.", "Everything is Verified."], "paths": ["src/calc.py"],
                "why": "the change was evaluated and gated"}),
        ),
    ]);
    w.model_record(&r);
    let (v, md) = w.package().await;
    assert_eq!(v["model"]["used"], true, "{v:#}");
    assert_eq!(banned_claim_word(&md), None, "{md}");
    assert_eq!(
        banned_claim_word(&serde_json::to_string(&v).unwrap()),
        None,
        "{v:#}"
    );
    let gaps = dim(&v, "verification-gaps");
    assert_eq!(gaps["uncertain"], true, "a claim is no evidence: {gaps}");
    assert!(
        gaps["uncertainWhy"]
            .as_str()
            .is_some_and(|w| w.contains("claim")),
        "{gaps}"
    );
    let floor = n(&dim(&fixed, "verification-gaps")["floor"]);
    assert!(n(&gaps["score"]) >= floor.max(1), "{gaps}");
    assert!(!md.contains("pct is tested"), "{md}");
    // The string without a claim word stays, as the model's words; the reason with claim words is replaced by the packager's own.
    assert!(md.contains("The request leaves pct(0, b) open."), "{md}");
    let spec = dim(&v, "spec-ambiguity");
    assert_eq!(spec["uncertain"], true, "{spec}");
    assert!(
        n(&spec["score"]) >= n(&dim(&fixed, "spec-ambiguity")["floor"]).max(1),
        "{spec}"
    );
}

/// Finding 4: a score the record marks unsupported or uncertain is still counted, as an escalation (it can only raise the dimension), and the
/// dimension shows uncertain; RISK.md says so beside the score.
#[tokio::test]
async fn d762fix_an_unsupported_score_still_raises_the_dimension_as_an_escalation_and_shows_uncertain()
 {
    let w = world();
    let fixed = w.validated().await;
    let r = w.record_with(&[(
        "reversibility",
        json!({"id": "reversibility", "score": 3, "uncertain": true, "supported": false,
            "evidence": ["drops a table"], "paths": ["db/migrate/001.sql"],
            "why": "the model's evidence names 1 path(s) the change does not hold"}),
    )]);
    w.model_record(&r);
    let (v, md) = w.package().await;
    let d = dim(&v, "reversibility");
    assert_eq!(n(&dim(&fixed, "reversibility")["floor"]), 0, "{fixed:#}");
    assert_eq!(
        n(&d["score"]),
        3,
        "an unsupported score raises as an escalation: {d}"
    );
    assert_eq!(d["uncertain"], true, "{d}");
    assert_eq!(d["modelScore"], 3, "{d}");
    assert!(
        md.contains("3 (unsupported)"),
        "RISK.md marks the score as unsupported: {md}"
    );
}

/// Finding 7: without a model record (the step did not run, made no call, or its result was lost) the report says that no model part is in
/// it, without saying that no call was made.
#[tokio::test]
async fn d762fix_a_report_without_a_model_record_says_no_result_was_recorded_and_not_that_no_call_was_made()
 {
    let w = world();
    w.validated().await;
    let (v, md) = w.package().await;
    assert_eq!(v["model"]["used"], false, "{v:#}");
    let note = v["model"]["note"].as_str().unwrap();
    assert!(note.contains("no model result was recorded"), "{note}");
    assert!(
        note.contains("lost"),
        "the note covers a call whose result was lost: {note}"
    );
    assert!(md.contains(note), "{md}");
}

/// Finding 2, every text of the record the report shows: the record's state, reason, rules and model id are copied into RISK.md and
/// risk.json; one that holds a claim word is not shown as written, and the dimensions keep their floors.
#[tokio::test]
async fn d762fix_no_text_member_of_the_record_brings_a_claim_word_into_the_report() {
    let w = world();
    w.validated().await;
    let mut r = w.record_with(&[]);
    r["state"] = json!("verified");
    r["reason"] = json!("the change was tested");
    r["evaluator"] = json!("gated/1");
    r["model"]["id"] = json!("evaluated-model");
    r["model"]["region"] = json!("tested-region");
    w.model_record(&r);
    let (v, md) = w.package().await;
    assert_eq!(v["model"]["used"], true, "{v:#}");
    assert_eq!(banned_claim_word(&md), None, "{md}");
    assert_eq!(
        banned_claim_word(&serde_json::to_string(&v).unwrap()),
        None,
        "{v:#}"
    );
}
