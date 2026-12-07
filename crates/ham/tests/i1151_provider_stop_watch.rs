//! Issue 1151: `ham watch` says that the model provider stopped a run. No event carries the reason, so the line of `--once`, the status
//! line of a follow and the card at the end of a follow take it from the run's detail (`statusReason`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{WatchOptions, watch, watch_once};
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalStatus;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

const STOPPED: &str = "provider_error: the model provider stopped the run before Cline finished (its content filter blocked a response)";

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

/// A run the model provider stopped: its events say `stalled`, and its Run item holds the reason, as run-session leaves them.
async fn stopped_run(fake: &Fake) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": "Repair one file", "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let run = api(fake)
        .start_direct_run(&req, "k-i1151")
        .await
        .unwrap()
        .run_id;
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
        json!({"status": "stalled", "outcome": "stopped_provider_error", "label": "Cline stopped: the model provider failed",
               "detail": "engine error -32603: Internal error: blocked"}),
    );
    {
        let mut g = fake.mem.inner.lock().unwrap();
        let item = g.runs.get_mut(&run).unwrap();
        item.status = GoalStatus::Stalled;
        item.status_reason = Some(STOPPED.into());
    }
    run
}

#[tokio::test]
async fn i1151_once_says_the_provider_stopped_the_run() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &run, false, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("stalled (provider stopped it; work so far saved)"),
        "{text}"
    );
    assert_eq!(view.status_reason.as_deref(), Some(STOPPED));
}

#[tokio::test]
async fn i1151_the_end_of_a_follow_says_the_provider_stopped_the_run() {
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
    assert_eq!(done.view.status_reason.as_deref(), Some(STOPPED));
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains(&format!(
            "Run       {run} stalled (provider stopped it; work so far saved)"
        )),
        "{text}"
    );
    // The status line above the card says it too: the follow never writes the old word for this run.
    assert!(!text.contains("stalled (delivered)"), "{text}");
    assert!(
        text.lines().any(|l| l.starts_with(&format!(
            "run {run} stalled (provider stopped it; work so far saved) agents "
        ))),
        "{text}"
    );
}

// Point 2: the JSON view of `ham watch` carries the reason the summary stores as `statusReason`, in the line of `--once`, in the lines
// of a follow and in the last line of the follow.
#[tokio::test]
async fn b1062_the_json_view_carries_the_status_reason() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    let mut out = Vec::new();
    watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let line: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(line["run"]["statusReason"], STOPPED, "{line}");
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    watch(&api(&fake), &run, &opts, &mut out, &mut err)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.len() >= 2, "{text}");
    for l in &lines {
        assert_eq!(l["run"]["statusReason"], STOPPED, "{text}");
    }
    // A view with no reason has no member, so the JSON of every other run is what it was.
    let plain = ham::watch::view_json(&ham_core::state::RunState::new(&run).view());
    assert!(plain.get("statusReason").is_none(), "{plain}");
}

// Point 3: the stalled status and `run.completed` arrive in the same read and the one read of the run fails. The follow reads the run
// again before it prints the line, so it never prints `stalled (delivered)` for a run the provider stopped.
#[tokio::test]
async fn b1062_a_failed_read_of_the_reason_in_the_last_cycle_is_made_again() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    // The owner check passes; every try of the next read of the run fails (the api of this file tries 4 times).
    fake.faults
        .run_get_pass
        .store(1, std::sync::atomic::Ordering::SeqCst);
    fake.faults
        .run_get_500
        .store(4, std::sync::atomic::Ordering::SeqCst);
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: false,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let done = watch(&api(&fake), &run, &opts, &mut out, &mut err)
        .await
        .unwrap();
    let (text, err) = (
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    );
    assert!(!text.contains("stalled (delivered)"), "{text}");
    assert!(
        text.lines().any(|l| l.starts_with(&format!(
            "run {run} stalled (provider stopped it; work so far saved) agents "
        ))),
        "{text}"
    );
    assert!(err.contains("ham: reading the run: "), "{err}");
    assert_eq!(done.view.status_reason.as_deref(), Some(STOPPED));
}

// Point 3: a read of the run that keeps failing is made again only up to the bound of the wait for the end (`watch_settled`), then the
// follow ends as before and the card reads the run once more.
#[tokio::test]
async fn b1062_the_reads_again_of_the_reason_stop_at_the_bound() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    fake.faults
        .run_get_pass
        .store(1, std::sync::atomic::Ordering::SeqCst);
    fake.faults
        .run_get_500
        .store(u32::MAX, std::sync::atomic::Ordering::SeqCst);
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: false,
        download_dir: None,
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let began = std::time::Instant::now();
    let done = ham::watch::watch_settled(
        &api(&fake),
        &run,
        &opts,
        Duration::from_millis(300),
        &mut out,
        &mut err,
    )
    .await
    .unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "{:?}",
        began.elapsed()
    );
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("stalled (delivered)"), "{text}");
    // The status line the follow held is printed before the card: a follow that ran out of its bound still says where the run stands.
    assert!(
        text.lines()
            .any(|l| l.starts_with(&format!("run {run} stalled (delivered) agents "))),
        "{text}"
    );
    assert_eq!(done.view.status_reason, None);
    // The label had come: only the reason ran out of time, so the follow does not say that run.completed did not arrive.
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("ham: reading the run: "), "{err}");
    assert!(!err.contains("run.completed did not arrive"), "{err}");
}

/// Issue 1151: the follow reads the run's reason when the view first shows a stalled run in its delivery phase, the one case whose status
/// line the reason changes (run-session stores it in the same write as the status). A run that works, or that ends another way, needs none.
#[test]
fn i1151_the_follow_reads_the_reason_when_the_run_stalls_in_its_delivery() {
    use ham::watch::reason_due;
    use ham_core::state::RunState;
    use harness_protocol::goal::GoalPhase;
    let mut v = RunState::new("01K6A0000000000000000000S7").view();
    assert!(!reason_due(&v));
    v.status = Some(GoalStatus::Active);
    v.phase = Some(GoalPhase::Delivering);
    assert!(!reason_due(&v));
    v.status = Some(GoalStatus::Stalled);
    assert!(reason_due(&v));
    v.phase = Some(GoalPhase::Green);
    assert!(!reason_due(&v));
    v.status = Some(GoalStatus::Complete);
    v.phase = Some(GoalPhase::Delivering);
    v.completed = true;
    assert!(!reason_due(&v));
}

#[tokio::test]
async fn i1151_the_card_of_ham_pull_says_the_provider_stopped_the_run() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    let h = home::home(&fake, "i1151-pull");
    let o = home::ham(&h, &["pull", &run]).await;
    let (out, err) = (home::text(&o.stdout), home::text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out} {err}");
    assert!(
        out.contains(&format!(
            "Run       {run} stalled (provider stopped it; work so far saved)"
        )),
        "{out}"
    );
}
