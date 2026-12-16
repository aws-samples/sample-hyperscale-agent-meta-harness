//! Issue 1362: the end of a run that switched models writes the model it ended on and how many switches it made on the run's search item
//! (`endedOnModelId`, a string, and `modelSwitches`, a number), in the same update as the label and the outcome word, so `ham runs --json`
//! names them as fields. The values are the run's summary's (`finalModel`, the number of `switches`): `plan-delivery` copies them into the
//! plan (`endedOn`), and `finalize` hands them to the store. An end without them takes earlier ones off, as it does the goal loop's stop. The
//! search item's `model` stays the model the run was started with.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, DirectSummary, DirectSwitch, DirectSwitchKind};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::plan_delivery::PlannedDelivery;
use serde_json::{Value, json};
use support::fakes::*;

const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";
const SOL: &str = "us.openai.gpt-6.1-sol";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

fn switch(n: u32, from: &str, to: &str) -> DirectSwitch {
    DirectSwitch {
        n,
        at: "2026-12-11T05:48:09Z".into(),
        from: from.into(),
        to: to.into(),
        kind: DirectSwitchKind::Model,
        class: "transient".into(),
        detail: None,
    }
}

/// A summary whose run switched from `MODEL` through each model of `to`, in order, and ended on the last.
fn switched_summary(to: &[&str]) -> DirectSummary {
    let mut s = summary(DirectOutcome::ReportedDone, Some("I ran the suite."), true);
    let mut from = MODEL;
    for (i, m) in to.iter().enumerate() {
        s.switches
            .push(switch(u32::try_from(i).unwrap() + 1, from, m));
        from = m;
    }
    if let Some(last) = to.last() {
        s.final_model = Some((*last).to_string());
        s.detail = Some(format!("Ran on {last} after {} switches.", to.len()));
    }
    s
}

/// A run planned and finalized with `s` as the machine does it, on `mem`; the plan is returned.
async fn deliver_on(mem: &Mem, s: &DirectSummary) -> Value {
    mem.put_bundle();
    mem.put_summary(s);
    call(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    call(
        mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await
    .unwrap();
    p
}

fn seeded() -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem
}

#[tokio::test]
async fn i1362_plan_delivery_copies_the_summary_s_final_model_and_switch_count() {
    let mem = seeded();
    let p = deliver_on(&mem, &switched_summary(&[SOL, SONNET, SOL, SONNET, SOL])).await;
    assert_eq!(
        p["endedOn"],
        json!({"modelId": SOL, "switches": 5}),
        "TRIGGER PRESENT: the plan carries no ended-on model: {p}"
    );
    // The plan reads back whole, and a plan made before the member still reads, with none.
    let back: PlannedDelivery = serde_json::from_value(p.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&back).unwrap()["endedOn"],
        p["endedOn"]
    );
    let mut old = p.clone();
    old.as_object_mut().unwrap().remove("endedOn");
    let old: PlannedDelivery = serde_json::from_value(old).unwrap();
    assert!(serde_json::to_value(&old).unwrap().get("endedOn").is_none());
}

#[tokio::test]
async fn i1362_finalize_stores_the_ended_on_model_and_the_count_on_the_search_item() {
    let mem = seeded();
    deliver_on(&mem, &switched_summary(&[SOL, SONNET, SONNET])).await;
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("endedOnModelId").map(String::as_str),
        Some(SONNET),
        "TRIGGER PRESENT: the search item holds no ended-on model: {item:?}"
    );
    assert_eq!(
        item.get("modelSwitches").map(String::as_str),
        Some("3"),
        "{item:?}"
    );
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("reported_done"),
        "{item:?}"
    );
}

#[tokio::test]
async fn i1362_a_run_with_no_switch_stores_neither_and_its_plan_has_no_member() {
    let mem = seeded();
    let p = deliver_on(&mem, &switched_summary(&[])).await;
    assert!(p.get("endedOn").is_none(), "{p}");
    let item = mem.search_item().unwrap();
    assert!(
        !item.contains_key("endedOnModelId") && !item.contains_key("modelSwitches"),
        "{item:?}"
    );
}

#[tokio::test]
async fn i1362_a_later_end_without_a_switch_takes_the_earlier_values_off() {
    let mem = seeded();
    {
        let mut items = mem.0.search_items.lock().unwrap();
        let item = items.entry(search_key(&mem.run())).or_default();
        // Before the fake clock's plan time, so the end below is the later one.
        item.insert("lastActivity".into(), "2026-09-01T00:00:00Z".into());
        item.insert("outcome".into(), "Cline reported done".into());
        item.insert("outcomeCode".into(), "reported_done".into());
        item.insert("endedOnModelId".into(), SOL.into());
        item.insert("modelSwitches".into(), "5".into());
    }
    deliver_on(&mem, &switched_summary(&[])).await;
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("reported_done")
    );
    assert!(
        !item.contains_key("endedOnModelId") && !item.contains_key("modelSwitches"),
        "TRIGGER PRESENT: the later end left the earlier values: {item:?}"
    );
}

/// A run whose only switch lowered the reasoning effort (issue 1198) stayed on its model: agentd records no `finalModel` for it, and its
/// detail says it ran on the model it started on. The plan names that model and the count, as the watch view does from the switch's `to`.
#[tokio::test]
async fn i1362_an_effort_switch_names_the_model_the_run_started_on() {
    let mem = seeded();
    let mut s = summary(DirectOutcome::ReportedDone, Some("I ran the suite."), true);
    let mut w = switch(1, MODEL, MODEL);
    w.kind = DirectSwitchKind::Effort;
    s.switches.push(w);
    s.final_model = None;
    s.detail = Some(format!("Ran on {MODEL} after 1 switch."));
    let p = deliver_on(&mem, &s).await;
    assert_eq!(
        p["endedOn"],
        json!({"modelId": MODEL, "switches": 1}),
        "TRIGGER PRESENT: an effort switch leaves the plan without the model: {p}"
    );
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("endedOnModelId").map(String::as_str),
        Some(MODEL),
        "{item:?}"
    );
    assert_eq!(
        item.get("modelSwitches").map(String::as_str),
        Some("1"),
        "{item:?}"
    );
}

/// `mark-blocked` writes the plan's `endedOn` on the search item beside the outcome word, and a blocked plan without it takes earlier values off.
#[tokio::test]
async fn i1362_mark_blocked_writes_the_plan_s_ended_on_model_or_takes_it_off() {
    let mem = seeded();
    let plan = json!({"outcome": "stopped_silence", "detail": "no output for 900 s", "deliver": false,
                      "endedOn": {"modelId": SOL, "switches": 2}});
    call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": {"plan": {"result": plan}}}),
    )
    .await
    .unwrap();
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("endedOnModelId").map(String::as_str),
        Some(SOL),
        "TRIGGER PRESENT: mark-blocked left the ended-on model out: {item:?}"
    );
    assert_eq!(
        item.get("modelSwitches").map(String::as_str),
        Some("2"),
        "{item:?}"
    );

    let mem = seeded();
    {
        let mut items = mem.0.search_items.lock().unwrap();
        let item = items.entry(search_key(&mem.run())).or_default();
        item.insert("lastActivity".into(), "2026-09-01T00:00:00Z".into());
        item.insert("endedOnModelId".into(), SOL.into());
        item.insert("modelSwitches".into(), "5".into());
    }
    let plan =
        json!({"outcome": "stopped_silence", "detail": "no output for 900 s", "deliver": false});
    call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": {"plan": {"result": plan}}}),
    )
    .await
    .unwrap();
    let item = mem.search_item().unwrap();
    assert!(
        !item.contains_key("endedOnModelId") && !item.contains_key("modelSwitches"),
        "{item:?}"
    );
}
