//! Issue 1174: a run that the goal loop stopped for no progress, with no file changed outside the run's records, ends `stalled` with the
//! reason run-session wrote (`no_progress: the harness ended the run because Cline made no progress (rule ...), ...`). Every view of the
//! client shows `stalled` with that reason and none shows `complete (delivered)`: the `ham runs` line, `ham runs --json`, `ham watch`
//! (`--once`, its JSON and the card of a follow), the `ham pull` card and the terminal app's Runs screen and run screen. The client has
//! no code of its own for this reason: it shows the status and the stored reason of every stalled run.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use chatfx::*;
use ham::api::{Api, Retry};
use ham::cli::{run_json, runs_row_line};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{App, DirectSettings, Msg};
use ham::watch::{WatchOptions, watch, watch_once};
use ham_core::run_index::{RunIndexItem, RunRow};
use ham_core::runfilter::{IndexEntry, IndexedRead, RunsRead};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalStatus;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

const REASON: &str = "no_progress: the harness ended the run because Cline made no progress (rule round-no-progress), and no file changed outside the run's records";
const SENTENCE: &str = "the harness ended the run because Cline made no progress (rule round-no-progress), and no file changed outside the run's records";
const LABEL: &str = "Cline stopped: the harness ended the run (Cline made no progress in 20 minutes: no file changed and 31 of 40 tool calls counted as no progress)";
const DETAIL: &str = "The harness ended the run: Cline made no progress in 20 minutes: no file changed and 31 of 40 tool calls counted as no progress. Rule: round-no-progress.";

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

/// A run the goal loop stopped: its events say `stalled` and its Run item holds the reason, as run-session leaves them.
async fn stopped_run(fake: &Fake) -> String {
    let run = home::new_run(fake, "i1174-parser").await;
    fake.mem.harness(
        &run,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": support::MODEL}),
    );
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "stalled", "phase": "delivering"}),
    );
    let bytes = support::zip_bytes(3000);
    let size = bytes.len();
    let (id, sha) = fake.mem.deliverable(&run, bytes);
    fake.mem.harness(
        &run,
        EventType::DeliveryReady,
        json!({"artifactId": id, "sha256": sha, "sizeBytes": size}),
    );
    fake.mem.harness(
        &run,
        EventType::RunCompleted,
        json!({"status": "stalled", "outcome": "stopped_other", "label": LABEL, "detail": DETAIL}),
    );
    {
        let mut g = fake.mem.inner.lock().unwrap();
        let item = g.runs.get_mut(&run).unwrap();
        item.status = GoalStatus::Stalled;
        item.status_reason = Some(REASON.into());
    }
    run
}

fn summary_json() -> Value {
    json!({
        "runId": RUN, "status": "stalled", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "resumeMode": "follow_up",
        "statusReason": REASON,
    })
}

fn row() -> RunRow {
    let summary: RunSummary = serde_json::from_value(summary_json()).unwrap();
    let item = RunIndexItem {
        run_id: RUN.into(),
        created_at: "2026-12-04T07:20:00Z".into(),
        ..RunIndexItem::default()
    };
    RunRow::new(summary, Some(&item))
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn i1174_the_runs_line_says_stalled_with_the_reason() {
    let line = runs_row_line(&row());
    assert!(line.contains("  stalled (delivered)  "), "{line}");
    assert!(line.ends_with(&format!("  stalled: {SENTENCE}")), "{line}");
    assert!(!line.contains("complete"), "{line}");
}

#[test]
fn i1174_the_json_row_says_stalled_with_the_reason() {
    let v = run_json(&row());
    assert_eq!(v["status"], "stalled");
    assert_eq!(v["statusReason"], REASON);
}

#[tokio::test]
async fn i1174_watch_once_and_its_json_say_stalled_with_the_reason() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &run, false, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains(&format!("run {run} stalled (delivered)")),
        "{text}"
    );
    assert!(!text.contains("complete (delivered)"), "{text}");
    assert_eq!(view.status_reason.as_deref(), Some(REASON));
    let mut out = Vec::new();
    watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(line["run"]["status"], "stalled", "{line}");
    assert_eq!(line["run"]["statusReason"], REASON, "{line}");
}

#[tokio::test]
async fn i1174_the_card_at_the_end_of_a_follow_says_stalled() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: false,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let done = watch(&api(&fake), &run, &opts, &mut out, &mut err)
        .await
        .unwrap();
    assert_eq!(done.view.status, Some(GoalStatus::Stalled));
    assert_eq!(done.view.status_reason.as_deref(), Some(REASON));
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains(&format!("Run       {run} stalled (delivered)")),
        "{text}"
    );
    assert!(text.contains(&format!("Outcome   {LABEL}")), "{text}");
    assert!(!text.contains("complete (delivered)"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1174_the_pull_card_says_stalled() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1174-pull");
    let run = stopped_run(&fake).await;
    let o = home::ham(&h, &["pull", &run]).await;
    let out = home::text(&o.stdout);
    assert!(
        out.lines()
            .any(|l| l == format!("Run       {run} stalled (delivered)")),
        "{out}\n{}",
        home::text(&o.stderr)
    );
    assert!(
        out.lines().any(|l| l == format!("Outcome   {LABEL}")),
        "{out}"
    );
    assert!(!out.contains("complete (delivered)"), "{out}");
}

#[test]
fn i1174_the_runs_screen_says_stalled_with_the_reason() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<RunSummary> = vec![serde_json::from_value(summary_json()).unwrap()];
    let entry = IndexEntry {
        run_id: RUN.into(),
        title: Some("Repair the parser".into()),
        model: None,
        name: None,
        name_source: None,
        tags: None,
        provider_detail: None,
        tags_from_parent: Vec::new(),
    };
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(runs),
        index: vec![entry],
    })));
    let shown = screen(&app, 400, 30);
    let row = shown
        .lines()
        .find(|l| l.contains("Repair the parser"))
        .unwrap_or_default();
    assert!(row.contains("stalled"), "{shown}");
    assert!(!row.contains("complete"), "{shown}");
    let text = flat(&shown);
    assert!(
        text.contains(&format!("stalled: {}", flat(SENTENCE))),
        "{text}"
    );
}

fn harness_event(
    seq: u64,
    event_type: EventType,
    value: Value,
) -> harness_protocol::envelope::Envelope {
    harness_protocol::envelope::Envelope {
        schema_version: harness_protocol::envelope::SCHEMA_VERSION,
        event_id: format!("01K6A00000000000000000{seq:04}"),
        run_id: chatfx::RUN.into(),
        task_id: None,
        agent_id: None,
        seq,
        ts: T0.into(),
        event_type,
        authority: harness_protocol::envelope::Authority::Harness,
        payload: harness_protocol::envelope::Payload::Inline { value },
    }
}

#[test]
fn i1174_the_run_screen_says_stalled() {
    let mut events = base_events();
    events.extend([
        harness_event(20, EventType::GoalStatus, json!({"status": "stalled", "phase": "delivering"})),
        harness_event(
            21,
            EventType::DeliveryReady,
            json!({"artifactId": "01M5A2R7K3C9XJ4D8E6F0000AA", "sha256": "ab".repeat(32), "sizeBytes": 1234}),
        ),
        harness_event(
            22,
            EventType::RunCompleted,
            json!({"status": "stalled", "outcome": "stopped_other", "label": LABEL, "detail": DETAIL}),
        ),
    ]);
    let app = ready(events);
    let text = flat(&screen(&app, 160, 40));
    assert!(text.contains("stalled"), "{text}");
    assert!(!text.contains("complete (delivered)"), "{text}");
    assert!(text.contains("the harness ended the run"), "{text}");
}
