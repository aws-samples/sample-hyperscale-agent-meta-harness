//! The run of a repair session that the repair-time tests share (issues 1223 and 1339): a run whose first session ended on a head the
//! secret scan refused, aged by the seconds its first session started before now, and the `PlanRepair` op for it.

use super::fakes::*;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::store::TurnItem;
use run_session::ops::Op;
use run_session::slices::LoopState;
use serde_json::{Value, json};

pub fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

/// A validator's answer that refused `head` for one secret finding alone.
pub fn refused(head: &str) -> Value {
    json!({"pass": false, "runId": RUN, "baseSha": BASE, "headSha": head, "changedFiles": 1,
        "violations": [{"rule": "secret", "path": "docs/f1.md", "detail": "x"}],
        "secretFindings": [{"ruleId": "generic-api-key", "path": "docs/f1.md", "line": 1, "commit": head}]})
}

/// A run whose first session started `age_s` seconds before now and ended on `head` with its final bundle.
pub fn aged(head: &str, age_s: u64) -> Mem {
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

pub fn plan_repair(head: &str) -> Op {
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
