//! Review of run D762: the fixes of the op `score-risk`. The model's evidence never brings a claim word of the product
//! (`harness_protocol::direct::BANNED_CLAIM_WORDS`) into the record, and the system text tells the model not to use them (finding 2).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::utility::{UtilityModel, UtilityModels};
use harness_protocol::direct::banned_claim_word;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::sync::Arc;
use support::fakes::*;

const CATALOG: &str = include_str!("../../ham-core/assets/utility-models.json");
const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "2222222222222222222222222222222222222222";
const POLICY_SHA: &str = "4444444444444444444444444444444444444444444444444444444444444444";
const PROMPT: &str = "Add pct(a, b) to the calculator and keep the tests green";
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

fn record_key() -> String {
    format!("runs/{RUN}/evidence/risk-model.json")
}

/// The shipped catalog's row with a smoke record for risk scoring, as the maintainers add one.
fn row_with_record() -> UtilityModel {
    let mut v: Value = serde_json::from_str(CATALOG).unwrap();
    v["models"][0]["purposes"]["risk-score"] = json!({
        "smokeRecordId": "s6:fixture/smoke-utility-risk-score-fixture.json",
        "smokedAt": "2026-12-10T00:00:00Z"
    });
    UtilityModels::parse(&v.to_string())
        .unwrap()
        .default_model()
        .clone()
}

/// The fixed report of `paths` (one changed file each, two added lines each) and the change record that lists them.
fn world_with(paths: &[&str], answers: Vec<Scripted>) -> (Mem, Arc<ScriptedUtilityClient>) {
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, PROMPT, MODEL);
    let client = mem.enable_naming_with(answers, quick_budget());
    *mem.0.utility_cfg.lock().unwrap() = Some(row_with_record());
    let floors = [0u8, 0, 0, 2, 2, 0, 0, 0];
    let dims: Vec<Value> = DIMENSIONS
        .iter()
        .zip(floors)
        .map(|(id, f)| json!({"id": id, "floor": f, "weight": 1, "weighted": f, "anchors": ["a", "b", "c", "d"], "signals": {}}))
        .collect();
    let files: Vec<Value> = paths
        .iter()
        .map(|p| json!({"path": p, "lines": ["def pct(a, b):", "    return (b - a) / a * 100"]}))
        .collect();
    let report = json!({
        "schemaVersion": 1, "runId": RUN, "base": {"kind": "commit", "sha": BASE}, "headSha": HEAD,
        "policy": {"source": "base-commit", "path": ".ham/policy/pr-risk.toml", "sha256": POLICY_SHA},
        "evaluator": "delivery-risk/1", "advisory": true, "dimensions": dims, "hardStops": [], "hardStopsOmitted": 0,
        "total": 4, "thresholds": {"agentDraft": 6, "humanLed": 11}, "disposition": "agent-ready",
        "verification": {"testReportRead": false, "status": null, "observed": [], "agentReported": []}, "unread": [],
        "modelScoring": "on", "modelInput": {"files": files, "cut": false}
    });
    mem.put_blob(
        &format!("runs/{RUN}/deliverable/risk.json"),
        serde_json::to_vec(&report).unwrap(),
    );
    let listed: Vec<Value> = paths
        .iter()
        .map(|p| json!({"path": p, "status": "M"}))
        .collect();
    let changes = json!({"schemaVersion": 1, "runId": RUN, "headSha": HEAD, "base": {"kind": "commit", "sha": BASE},
        "total": paths.len(), "omitted": 0, "files": listed});
    mem.put_blob(
        &format!("runs/{RUN}/deliverable/changes.json"),
        serde_json::to_vec(&changes).unwrap(),
    );
    (mem, client)
}

async fn score(mem: &Mem) -> Value {
    let op: Op = serde_json::from_value(json!({"op": "score-risk", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await.expect("the op never fails")
}

fn record(mem: &Mem) -> Value {
    serde_json::from_slice(&mem.blob(&record_key()).expect("the model record")).unwrap()
}

fn dim<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id)
        .unwrap_or_else(|| panic!("no dimension {id}: {v:#}"))
}

fn answer(dims: Value) -> Scripted {
    Scripted::Text(json!({ "dimensions": dims }).to_string())
}

/// Finding 2: an evidence string of the model that holds a claim word (`pct is tested by test_pct`) is dropped from the record, the
/// dimension is uncertain with a reason, and the reason and every string the record keeps hold no claim word. The model's score is kept as
/// the model's (the packager decides what counts).
#[tokio::test]
async fn d762fix_an_evidence_string_with_a_claim_word_is_dropped_and_the_dimension_is_uncertain() {
    let (mem, _) = world_with(
        &["src/calc.py"],
        vec![answer(json!([
            {"id": "verification-gaps", "score": 0, "evidence": ["pct is tested by test_pct.", "The change was Verified."], "paths": ["src/calc.py"]},
            {"id": "spec-ambiguity", "score": 2, "evidence": ["pct is tested", "The request does not say what pct(0, b) returns."], "paths": ["src/calc.py"]},
            {"id": "blast-radius", "score": 1, "evidence": ["Only the calculator module changes."], "paths": ["src/calc.py"]},
            {"id": "reversibility", "score": 0, "evidence": ["A pure function."], "paths": ["src/calc.py"]},
            {"id": "architectural-novelty", "score": 0, "evidence": ["One function in an existing module."], "paths": ["src/calc.py"]}
        ]))],
    );
    let out = score(&mem).await;
    assert_eq!(out["scored"], "scored", "{out}");
    let v = record(&mem);
    let text = serde_json::to_string(&v).unwrap();
    assert_eq!(
        banned_claim_word(&text),
        None,
        "the record holds a claim word: {v:#}"
    );
    // Every string was a claim: no evidence is left, and the dimension is uncertain with a reason.
    let gaps = dim(&v, "verification-gaps");
    assert_eq!(gaps["evidence"], json!([]), "{gaps}");
    assert_eq!(gaps["uncertain"], true, "{gaps}");
    assert_eq!(gaps["supported"], false, "{gaps}");
    assert!(
        gaps["why"].as_str().is_some_and(|w| w.contains("claim")),
        "{gaps}"
    );
    // One of two strings was a claim: the other is kept, and the dimension is still uncertain, because the model made a claim.
    let spec = dim(&v, "spec-ambiguity");
    assert_eq!(
        spec["evidence"],
        json!(["The request does not say what pct(0, b) returns."]),
        "{spec}"
    );
    assert_eq!(spec["uncertain"], true, "{spec}");
    assert_eq!(spec["score"], 2, "the score is the model's: {spec}");
    // The other dimensions are as before.
    assert_eq!(dim(&v, "blast-radius")["uncertain"], false, "{v:#}");
}

/// Finding 2: the pinned system text tells the model not to use the product's claim words, and names each of them.
#[tokio::test]
async fn d762fix_the_system_text_tells_the_model_not_to_use_the_claim_words() {
    let (mem, client) = world_with(&["src/calc.py"], vec![answer(json!([]))]);
    score(&mem).await;
    let sent = client.requests();
    let system = sent[0].body["system"][0]["text"].as_str().unwrap();
    for word in harness_protocol::direct::BANNED_CLAIM_WORDS {
        assert!(
            system.contains(&format!("\"{word}\"")),
            "the system text does not name {word:?}: {system}"
        );
    }
    assert!(system.contains("Never use the words"), "{system}");
}

fn user_text(client: &ScriptedUtilityClient) -> String {
    client.requests()[0].body["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Finding 5: a change of many long paths (200 paths of about 1,000 bytes, far over the user turn's bound) gives a user turn that stays
/// within its bound and still closes every tag it opened, in order: the paths are cut by bytes before the turn is built.
#[tokio::test]
async fn d762fix_a_long_paths_block_is_cut_by_bytes_and_every_tag_of_the_user_turn_is_closed() {
    let long: Vec<String> = (0..200)
        .map(|i| format!("src/{i:03}/{}.py", "p".repeat(1_000)))
        .collect();
    let paths: Vec<&str> = long.iter().map(String::as_str).collect();
    let (mem, client) = world_with(&paths, vec![answer(json!([]))]);
    score(&mem).await;
    let user = user_text(&client);
    assert!(
        user.chars().count() <= run_session::risk_model::MAX_USER_CHARS,
        "{} characters",
        user.chars().count()
    );
    let mut at = 0;
    for tag in [
        "<request>",
        "</request>",
        "<paths>",
        "</paths>",
        "<floors>",
        "</floors>",
        "<added>",
        "</added>",
    ] {
        assert_eq!(user.matches(tag).count(), 1, "{tag} once");
        let i = user.find(tag).unwrap();
        assert!(i >= at, "{tag} out of order");
        at = i;
    }
    // The floors are whole, and the turn says that paths were left out.
    assert!(
        user.contains("verification-gaps: 2"),
        "the floors survive the cut"
    );
    assert!(
        user.contains("more"),
        "the turn says that paths were left out"
    );
}

/// Finding 5: a changed path that holds `&`, `<` or `>` reaches the model escaped; the model cites it as it was shown, or as it is, and both
/// are the change's path, so the finding is supported.
#[tokio::test]
async fn d762fix_a_path_cited_as_the_model_was_shown_it_is_the_changes_path() {
    let shown = "src/a&amp;b&lt;c&gt;.py";
    let ev = |id: &str, path: &str| json!({"id": id, "score": 1, "evidence": ["One module changes."], "paths": [path]});
    let (mem, client) = world_with(
        &["src/a&b<c>.py"],
        vec![answer(json!([
            ev("blast-radius", shown),
            ev("reversibility", "src/a&b<c>.py"),
            ev("spec-ambiguity", "src/other.py"),
            ev("verification-gaps", shown),
            ev("architectural-novelty", shown)
        ]))],
    );
    score(&mem).await;
    assert!(
        user_text(&client).contains(shown),
        "the model is shown the escaped path"
    );
    let v = record(&mem);
    for id in [
        "blast-radius",
        "reversibility",
        "verification-gaps",
        "architectural-novelty",
    ] {
        assert_eq!(dim(&v, id)["uncertain"], false, "{id}: {v:#}");
        assert_eq!(dim(&v, id)["supported"], true, "{id}: {v:#}");
    }
    // A path the change does not hold is still unsupported.
    assert_eq!(dim(&v, "spec-ambiguity")["supported"], false, "{v:#}");
}

/// Finding 6: risk scoring has a stage switch of its own, the word `risk-score` in `UTILITY_PURPOSES`, beside the three purposes of
/// `UtilityPurpose`. The word is no unknown word (no warning, the listed purposes are served), and it changes none of the three.
#[test]
fn d762fix_utility_purposes_takes_risk_score_as_a_word_of_its_own() {
    use ham_core::utility::UtilityPurpose::{PromptHelp, RunName, RunTags};
    let read = |v: &str| {
        run_session::lambda::purposes_from_lookup(&|k| {
            (k == "UTILITY_PURPOSES").then(|| v.to_string())
        })
    };
    for (value, want) in [
        (
            "run-name,run-tags,prompt-help,risk-score",
            vec![RunName, RunTags, PromptHelp],
        ),
        (" Risk-Score , run-name ", vec![RunName]),
        ("run-tags,risk-score", vec![RunTags]),
    ] {
        let s = read(value);
        assert!(s.warning.is_none(), "{value}: {:?}", s.warning);
        assert_eq!(s.purposes, want, "{value}");
    }
    // A misspelt word is still unknown, and the warning names the word of risk scoring among the words that exist.
    let s = read("run-name,risk-scores");
    assert_eq!(s.purposes, vec![RunName]);
    assert!(
        s.warning
            .as_deref()
            .is_some_and(|w| w.contains("risk-score")),
        "{:?}",
        s.warning
    );
}

/// Finding 6: a stage whose `UTILITY_PURPOSES` leaves out `risk-score` makes no risk call, even with a row that holds the record; the same
/// stage with the word makes the call. The configuration is the function's own, read from the environment.
#[tokio::test]
async fn d762fix_a_stage_without_the_word_risk_score_makes_no_risk_call() {
    let env = |purposes: &str| {
        let purposes = purposes.to_string();
        move |k: &str| match k {
            "HAMH_STAGE" => Some("direct".to_string()),
            "BUCKET_NAME" => Some("b".to_string()),
            "INTERNAL_API_URL" => {
                Some("https://abc.execute-api.us-east-1.amazonaws.com/direct".to_string())
            }
            "TENANT" => Some("t".to_string()),
            "WORKER_MAX_LIFETIME_S" => Some("28800".to_string()),
            "RUN_STATE_MACHINE_ARN" => Some(MACHINE.to_string()),
            "AWS_REGION" => Some("us-east-1".to_string()),
            "UTILITY_PURPOSES" => Some(purposes.clone()),
            _ => None,
        }
    };
    for (purposes, want) in [
        ("run-name,run-tags,prompt-help", "off"),
        ("run-name,run-tags,prompt-help,risk-score", "scored"),
    ] {
        let (mem, client) = world_with(&["src/calc.py"], vec![answer(json!([]))]);
        let mut deps = mem.deps();
        let mut cfg =
            run_session::lambda::config_from_lookup(env(purposes), RUNTIME.into()).unwrap();
        cfg.utility = Some(row_with_record());
        deps.cfg = cfg;
        let op: Op = serde_json::from_value(json!({"op": "score-risk", "runId": RUN})).unwrap();
        let out = handle(&deps, &op).await.unwrap();
        assert_eq!(out["scored"], want, "{purposes}: {out}");
        if want == "off" {
            assert_eq!(out["reason"], "purpose_off", "{out}");
            assert!(client.requests().is_empty(), "{purposes}: no call");
            assert!(mem.blob(&record_key()).is_none());
        } else {
            assert_eq!(client.requests().len(), 1, "{purposes}");
        }
    }
}

/// Review of run D762fixb, finding 3: a cited path is checked against the change before any claim word is masked. A path the change does
/// not hold that holds a claim word (`docs/verified-builds.md`) leaves the entry unsupported and uncertain, and the record does not repeat
/// it; a changed path that holds a claim word, cited correctly, keeps the entry supported and is masked in the record, still counted.
#[tokio::test]
async fn d762fixbfix_a_cited_path_with_a_claim_word_is_checked_before_it_is_masked() {
    let ev = |id: &str, paths: Value| json!({"id": id, "score": 1, "evidence": ["One module changes."], "paths": paths});
    let (mem, _) = world_with(
        &["src/calc.py", "tests/test_tested.py"],
        vec![answer(json!([
            ev("blast-radius", json!(["docs/verified-builds.md"])),
            ev(
                "reversibility",
                json!(["src/calc.py", "docs/verified-builds.md"])
            ),
            ev("spec-ambiguity", json!(["tests/test_tested.py"])),
            ev("verification-gaps", json!(["src/calc.py"])),
            ev("architectural-novelty", json!(["src/calc.py"]))
        ]))],
    );
    score(&mem).await;
    let v = record(&mem);
    assert_eq!(
        banned_claim_word(&serde_json::to_string(&v).unwrap()),
        None,
        "the record holds a claim word: {v:#}"
    );
    for id in ["blast-radius", "reversibility"] {
        let d = dim(&v, id);
        assert_eq!(d["supported"], false, "{id}: {d}");
        assert_eq!(d["uncertain"], true, "{id}: {d}");
        assert!(
            d["why"]
                .as_str()
                .is_some_and(|w| w.contains("1 path(s) the change does not hold")),
            "{id}: {d}"
        );
    }
    // The cited paths are all still counted in the record: the one with a claim word is masked, not dropped.
    let rev = dim(&v, "reversibility")["paths"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rev.len(), 2, "{v:#}");
    assert_eq!(rev[0], "src/calc.py", "{v:#}");
    let spec = dim(&v, "spec-ambiguity");
    assert_eq!(spec["supported"], true, "{spec}");
    assert_eq!(spec["uncertain"], false, "{spec}");
    assert_eq!(spec["paths"].as_array().map(Vec::len), Some(1), "{spec}");
    assert_eq!(dim(&v, "verification-gaps")["supported"], true, "{v:#}");
}

/// Review of run D762fixb, finding 2 (the lead's pick): `UTILITY_PURPOSES` whose only word is `risk-score` serves run-name, as an empty list
/// does, and switches risk scoring on; the CDK app refuses such a list while the utility model is on. This pins today's reading.
#[test]
fn d762fixbfix_a_lone_risk_score_word_serves_run_name_as_an_empty_list_does() {
    use ham_core::utility::UtilityPurpose::RunName;
    for value in ["risk-score", " Risk-Score ", ""] {
        let s = run_session::lambda::purposes_from_lookup(&|k| {
            (k == "UTILITY_PURPOSES").then(|| value.to_string())
        });
        assert!(s.warning.is_none(), "{value:?}: {:?}", s.warning);
        assert_eq!(s.purposes, vec![RunName], "{value:?}");
        assert_eq!(s.risk_scoring, !value.is_empty(), "{value:?}");
    }
}

/// Finding 2, the names the record lists as ignored: a member or a dimension the model gave that is not kept is named in `ignored`; a name
/// that holds a claim word is not written into the record as it is.
#[tokio::test]
async fn d762fix_an_ignored_name_with_a_claim_word_is_not_written_into_the_record() {
    let (mem, _) = world_with(
        &["src/calc.py"],
        vec![Scripted::Text(
            json!({"verified": true, "total": 0, "dimensions": [{"id": "tested", "score": 0, "evidence": ["x"], "paths": []}]}).to_string(),
        )],
    );
    score(&mem).await;
    let v = record(&mem);
    assert_eq!(
        banned_claim_word(&serde_json::to_string(&v).unwrap()),
        None,
        "{v:#}"
    );
    let ignored = v["ignored"].as_array().unwrap();
    assert!(ignored.iter().any(|i| i == "total"), "{v:#}");
    assert_eq!(ignored.len(), 3, "every name is still counted: {v:#}");
}
