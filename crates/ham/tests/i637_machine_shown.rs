//! Issue 637: what `ham` prints about the machine of Rust work: the line of `ham "<prompt>" --check` before its last line, and the sentence of the
//! run at the end of its `ham runs` line and in the JSON row.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use chatfx::*;
use ham::cli::{CHECK_LAST_LINE, run_json, runs_row_line};
use ham_core::run_index::{RunIndexItem, RunRow};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use home::{ham_env, home, text};
use serde_json::{Value, json};
use support::Fake;

const SAID: &str = "The session runs on an Instances machine: the repository holds a Cargo.toml.";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i637_the_check_prints_the_machine_before_its_last_line() {
    let fake = Fake::start_with(false).await;
    fake.mem.inner.lock().unwrap().instances_runtime = true;
    fake.mem.allow_repo("cc:hamh-e2e-hamh");
    let h = home(&fake, "i637-check");
    let words = "Build --repo cc:hamh-e2e-hamh --direct --no-rules --no-skills --check";
    let words: Vec<&str> = words.split(' ').collect();
    let o = ham_env(&h, &words, &[]).await;
    let out = text(&o.stdout);
    let want = "A start would run on an Instances machine if its start commit holds a Cargo.toml, unless the work needs containers, the stage is full or EC2 has no free capacity.";
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        ["cc:hamh-e2e-hamh: admissible", want, CHECK_LAST_LINE],
        "{}",
        text(&o.stderr)
    );
}

#[test]
fn i637_ham_runs_says_the_machine_once() {
    let item = |reason: Value| -> RunIndexItem {
        let item =
            json!({"runId": RUN, "createdAt": "2026-12-30T07:20:00Z", "machineReason": reason});
        serde_json::from_value(item).unwrap()
    };
    let summary: harness_protocol::api::v1::RunSummary = serde_json::from_value(json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-30T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test"
    }))
    .unwrap();
    let row = RunRow::new(summary.clone(), Some(&item(json!(SAID))));
    let line = runs_row_line(&row);
    assert!(line.ends_with(&format!("  {SAID}")), "{line}");
    assert_eq!(run_json(&row)["machineReason"], SAID);
    let row = RunRow::new(summary, Some(&item(Value::Null)));
    assert!(!runs_row_line(&row).contains("machine"));
    assert!(run_json(&row).get("machineReason").is_none());
}

#[test]
fn i637_the_run_screen_says_the_machine_once_while_the_run_works_and_after_it() {
    let mut events = base_events();
    events.push(Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: "01K6A000000000000000000004".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 4,
        ts: "2026-10-16T08:15:10Z".into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({"kind": "machine", "text": SAID}),
        },
    });
    let shown = |events: Vec<Envelope>| screen(&ready(events), 160, 50);
    let working = shown(events.clone());
    assert_eq!(working.matches(SAID).count(), 1, "{working}");
    // The zip of a run that ended is not on this machine yet: the delivery card says only that it comes.
    events.extend(completion_events());
    let ended = shown(events.clone());
    assert!(ended.contains("downloading the zip"), "{ended}");
    assert_eq!(ended.matches(SAID).count(), 1, "{ended}");
    // With the zip the delivery card is the final card, which leaves the sentence to the status card above it.
    let mut state = ham_core::state::RunState::new(RUN);
    for e in events {
        state.apply(e);
    }
    let (view, card) = (state.view(), Default::default());
    assert!(ham_core::render::final_card(&view, &card).contains(SAID));
    assert!(!ham_core::render::final_card_shown(&view, &card).contains(SAID));
}
