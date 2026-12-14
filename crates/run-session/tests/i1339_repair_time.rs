//! Issue 1339 (part 1): the secret-scan repair session has no fixed hour. Its engine time is what the run's total time
//! (`run.max_run_hours`, the request's `maxRunS`) leaves, counted as for any later session of the run (`slices::plan_timing`), up to the
//! longest one session lives (`slices::slice_cap_s`), so a repair making progress is not cut off at 3,600 seconds.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DEFAULT_MAX_RUN_S, DirectOutcome, SLICE_RESERVE_S};
use harness_protocol::store::TurnItem;
use run_session::ops::{Op, handle};
use run_session::slices::{LoopState, plan_timing, read_plan, slice_cap_s, total_s};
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

/// The longest one session's prompt may run on the fakes' stage.
fn cap(mem: &Mem) -> u32 {
    let cfg = mem.config();
    slice_cap_s(cfg.max_lifetime_s, cfg.slice_deadline_s)
}

/// A run with its whole total left plans a repair session of the engine seconds `plan_timing` gives any later session, under the
/// stage's slice cap: more than the hour the repair session had before.
#[tokio::test]
async fn i1339_a_run_with_its_whole_total_left_plans_a_repair_session_of_the_slice_cap() {
    let a = sha('a');
    let mem = aged(&a, 0);
    let cap = cap(&mem);
    let expected = plan_timing(total_s(None), 0, cap).unwrap().engine_s;
    assert_eq!(
        expected, cap,
        "the default total leaves more than one session"
    );
    assert!(expected > 3_600, "{expected}");
    let out = handle(&mem.deps(), &plan_repair(&a)).await.unwrap();
    assert_eq!(out["repair"], json!(true), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert_eq!(plan.engine_s, expected, "{plan:?}");
    assert!(plan.last);
}

/// A run with 10,000 seconds left under its total plans a repair session of those seconds less the reserve every session keeps for
/// its end, not one hour.
#[tokio::test]
async fn i1339_a_run_with_10000_seconds_left_plans_them_less_the_reserve() {
    let a = sha('a');
    let mem = aged(&a, u64::from(DEFAULT_MAX_RUN_S) - 10_000);
    assert!(10_000 - SLICE_RESERVE_S < cap(&mem));
    let out = handle(&mem.deps(), &plan_repair(&a)).await.unwrap();
    assert_eq!(out["repair"], json!(true), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert_eq!(plan.engine_s, 10_000 - SLICE_RESERVE_S, "{plan:?}");
    assert!(plan.last);
}

/// A decision of a release before issue 1223 (`repair.json` without `engineS`) retried by `plan-repair` plans the stage's slice cap,
/// not an hour.
#[tokio::test]
async fn i1339_a_record_with_engine_seconds_zero_plans_the_slice_cap() {
    let a = sha('a');
    let mem = aged(&a, 0);
    let record = json!({"slice": 2, "headSha": a, "engineS": 0, "decidedAtMs": T0,
        "findings": [{"ruleId": "generic-api-key", "path": "docs/f1.md", "line": 1, "commit": a}]});
    mem.put_blob(
        &run_session::repair::repair_key(RUN),
        serde_json::to_vec(&record).unwrap(),
    );
    let out = handle(&mem.deps(), &plan_repair(&a)).await.unwrap();
    assert_eq!(out["repair"], json!(true), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert_eq!(plan.engine_s, cap(&mem), "{plan:?}");
    assert_eq!(plan.planned_at_ms, T0, "{plan:?}");
    assert!(plan.last);
}
