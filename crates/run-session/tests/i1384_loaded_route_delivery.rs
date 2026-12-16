//! Issue 1384: the summary of a run whose restarted engine loaded the saved conversation on a route that no switch named lists that load
//! as its one switch, of class `session_loaded`, with a detail sentence and `finalModel` the loaded route. `plan-delivery` copies that
//! route and the count into the plan (`endedOn`), `finalize` stores them on the search item that `ham runs --json` reads, and the pull
//! request's paragraph about the switch quotes the detail sentence, never "a session_loaded failure". The class word and the sentence are
//! read from the worker's source, so this summary is the one agentd writes.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, DirectSummary, DirectSwitch, DirectSwitchKind};
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";
const SOL: &str = "us.openai.gpt-6.1-sol";
const CLASS: &str = "session_loaded";
const DETAIL_HEAD: &str = "The engine stopped and was started again; the restarted engine loaded its saved conversation on ";

async fn call(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

/// The summary of a run started on `MODEL` whose loaded session was on `SOL`.
fn loaded_summary() -> DirectSummary {
    let mut s = summary(DirectOutcome::ReportedDone, Some("I ran the suite."), true);
    s.switches.push(DirectSwitch {
        n: 1,
        at: "2026-12-14T05:48:09Z".into(),
        from: MODEL.into(),
        to: SOL.into(),
        kind: DirectSwitchKind::Model,
        class: CLASS.into(),
        detail: Some(format!("{DETAIL_HEAD}{SOL}.")),
    });
    s.final_model = Some(SOL.into());
    s.detail = Some(format!("Ran on {SOL} after 1 switch."));
    s
}

/// The class word and the detail sentence of the summary above are the worker's own.
#[test]
fn i1384_the_summary_here_carries_the_workers_class_and_sentence() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agentd/src/direct/fresh.rs"),
    )
    .unwrap();
    assert!(
        src.contains(&format!(
            "pub const SESSION_LOADED_CLASS: &str = \"{CLASS}\";"
        )),
        "TRIGGER PRESENT: the worker records no switch of class {CLASS}"
    );
    assert!(
        src.contains(&format!("\"{DETAIL_HEAD}{{on}}.\"")),
        "the worker's detail sentence"
    );
}

#[tokio::test]
async fn i1384_plan_delivery_of_a_loaded_session_names_the_route_and_one_switch() {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_bundle();
    mem.put_summary(&loaded_summary());
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await;
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await;
    assert_eq!(p["endedOn"], json!({"modelId": SOL, "switches": 1}), "{p}");
    let d = p["pushPr"]["description"].as_str().unwrap();
    let sentence = format!(
        "The last switch, from {MODEL} to {SOL}, followed this failure: {DETAIL_HEAD}{SOL}."
    );
    assert!(d.contains(&sentence), "{d}");
    assert!(!d.contains("session_loaded failure"), "{d}");
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await;
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("endedOnModelId").map(String::as_str),
        Some(SOL),
        "{item:?}"
    );
    assert_eq!(
        item.get("modelSwitches").map(String::as_str),
        Some("1"),
        "{item:?}"
    );
}
