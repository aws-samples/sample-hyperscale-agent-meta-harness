//! Issue 1223: the repair session stays inside the run's total time
//! (`run.max_run_hours`, the request's `maxRunS`), and the run card of a flattened export says when the export keeps none of the
//! ancestry of a merge of the range the export was judged over.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DEFAULT_MAX_RUN_S, DirectOutcome, SLICE_RESERVE_S};
use harness_protocol::store::TurnItem;
use run_session::ops::{Op, handle};
use run_session::slices::{LoopState, read_plan};
use serde_json::{Value, json};
use support::fakes::*;

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

/// A validator's answer that refused `head` for one secret finding alone.
fn refused(head: &str) -> Value {
    json!({"pass": false, "runId": RUN, "baseSha": BASE, "headSha": head, "changedFiles": 1,
        "violations": [{"rule": "secret", "path": "docs/f1.md", "detail": "x"}],
        "secretFindings": [{"ruleId": "generic-api-key", "path": "docs/f1.md", "line": 1, "commit": head}]})
}

/// A run whose first session started `age_s` seconds before now and ended on `head` with its final bundle.
fn aged(head: &str, age_s: u64) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    let turn: TurnItem = serde_json::from_value(json!({"runId": RUN, "agentId": "direct", "n": 1,
        "taskTokenCiphertext": "Y3Q=", "startedAt": "2026-10-13T18:00:00Z", "rulesDigest": "", "version": 1,
        "startedAtMs": T0 - age_s * 1000}))
    .unwrap();
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), 1), turn);
    mem.put_bundle_t(1);
    let mut s =
        serde_json::to_value(summary(DirectOutcome::ReportedDone, Some("Done."), true)).unwrap();
    s["turn"] = json!(1);
    s["git"]["headSha"] = json!(head);
    mem.put_summary_t(1, &serde_json::from_value(s).unwrap());
    mem
}

fn plan_repair(head: &str) -> Op {
    Op::PlanRepair {
        run_id: RUN.to_string(),
        staged: staged(),
        validated: refused(head),
        loop_state: LoopState {
            slice: 1,
            lost: 0,
            empty: 0,
            cont: false,
            end_reason: None,
        },
    }
}

/// Finding 8: a run with 2,000 seconds left under its total gets a repair session of the time left less the reserve every session keeps
/// for its end, not the full hour of a repair.
#[tokio::test]
async fn i1223_the_repair_session_gets_no_more_than_the_time_left_under_the_runs_total() {
    let a = sha('a');
    let mem = aged(&a, u64::from(DEFAULT_MAX_RUN_S) - 2_000);
    let out = handle(&mem.deps(), &plan_repair(&a)).await.unwrap();
    assert_eq!(out["repair"], json!(true), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert_eq!(plan.engine_s, 2_000 - SLICE_RESERVE_S, "{plan:?}");
    assert!(plan.last);
}

/// Finding 8: a run that has used its whole total gets no repair session. It ends blocked, and its reason says that no repair attempt
/// ran; `ham continue` is delivered flattened as before.
#[tokio::test]
async fn i1223_a_run_that_used_its_whole_time_gets_no_repair_session_and_says_none_ran() {
    let a = sha('a');
    let mem = aged(&a, u64::from(DEFAULT_MAX_RUN_S));
    let out = handle(&mem.deps(), &plan_repair(&a)).await.unwrap();
    assert_eq!(out["repair"], json!(false), "{out}");
    assert!(
        read_plan(&mem.deps().blobs, RUN, 2)
            .await
            .unwrap()
            .is_none()
    );
    assert!(mem.blob(&run_session::repair::repair_key(RUN)).is_none());
    let blocked: Op = serde_json::from_value(json!({
        "op": "mark-blocked", "runId": RUN,
        "state": {"validated": {"result": refused(&a)}},
    }))
    .unwrap();
    handle(&mem.deps(), &blocked).await.unwrap();
    let reason = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap()
        .1["reason"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(reason.contains("No repair attempt ran."), "{reason}");
    assert!(
        mem.blob(&run_session::repair::secret_block_key(RUN))
            .is_some()
    );
}

/// Review of issue 1223 (follow-up 2): a retry of `plan-repair` whose `repair.json` was written with `engineS` (the first call failed
/// before the slice plan) plans the session with those engine seconds, decided with the decision, not a fresh share of the time left.
#[tokio::test]
async fn i1223_a_retried_plan_repair_plans_the_engine_seconds_of_its_record() {
    let a = sha('a');
    // A fresh decision on this run would plan the full repair hour: the run has its whole total left.
    let mem = aged(&a, 0);
    let record = json!({"slice": 2, "headSha": a, "engineS": 1_234, "decidedAtMs": T0,
        "findings": [{"ruleId": "generic-api-key", "path": "docs/f1.md", "line": 1, "commit": a}]});
    mem.put_blob(
        &run_session::repair::repair_key(RUN),
        serde_json::to_vec(&record).unwrap(),
    );
    let out = handle(&mem.deps(), &plan_repair(&a)).await.unwrap();
    assert_eq!(out["repair"], json!(true), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert_eq!(plan.engine_s, 1_234, "{plan:?}");
    assert_eq!(plan.planned_at_ms, T0, "{plan:?}");
    assert!(plan.last);
}

/// Review of the judged-base change: the longest notice of a flattened zip (the flattened sentence, the merge sentence with a two-digit
/// count, and the zip's sentences with a workflow path cut at its most and the build specification) stays whole inside the limit of a
/// detail. The merge words name the range they count; they must not push the end of the zip's sentence out of the run card.
#[tokio::test]
async fn i1223_the_longest_flattened_zip_notice_fits_the_detail_whole() {
    let mem = Mem::default();
    mem.seed(
        harness_protocol::target::RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
    );
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("Done."), true));
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let plan = handle(&mem.deps(), &op).await.unwrap();
    let long = format!(".github/workflows/{}.yml", "w".repeat(200));
    let finding = |rule: &str, path: &str| json!({"rule": rule, "path": path, "detail": "d"});
    let export = json!({"kind": "flattened", "judgedBaseSha": BASE, "sourceHeadSha": HEAD,
        "headSha": sha('f'), "bundleSha256": "cd".repeat(32), "merges": 99});
    let op: Op = serde_json::from_value(json!({"op": "finalize", "runId": RUN, "plan": plan,
        "validated": {"pass": true, "violations": [], "export": export, "findings": [
            finding("workflow-file", &long),
            finding("workflow-file", ".github/workflows/b.yml"),
            finding("workflow-file", ".github/workflows/c.yml"),
            finding("buildspec", "buildspec.yml"),
        ]},
        "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
        "prLink": {}, "prFailure": {}}))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap();
    let completed = mem
        .events()
        .into_iter()
        .rev()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let detail = completed["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains(&run_session::finalize::merge_sentence(99)),
        "{detail}"
    );
    assert!(
        detail.ends_with("a build service runs it only if a build project builds this code."),
        "the zip's sentence is cut: {detail}"
    );
}

/// Finding 15: the export record counts the merge commits of the run's history (`merges`); the run card says that the export keeps
/// none of their ancestry.
#[tokio::test]
async fn i1223_the_run_card_of_a_flattened_export_warns_when_the_merge_ancestry_is_left_out() {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("Done."), true));
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let plan = handle(&mem.deps(), &op).await.unwrap();
    let export = json!({"kind": "flattened", "baseSha": BASE, "judgedBaseSha": BASE, "sourceHeadSha": HEAD,
        "headSha": sha('f'), "bundleSha256": "cd".repeat(32), "merges": 2});
    let op: Op = serde_json::from_value(json!({"op": "finalize", "runId": RUN, "plan": plan,
        "validated": {"pass": true, "violations": [], "export": export},
        "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
        "prLink": {}, "prFailure": {}}))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap();
    let completed = mem
        .events()
        .into_iter()
        .rev()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let detail = completed["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("flattened"), "{completed}");
    assert!(detail.contains("2 merge commits"), "{completed}");
    assert!(detail.contains("ancestry"), "{completed}");
}
