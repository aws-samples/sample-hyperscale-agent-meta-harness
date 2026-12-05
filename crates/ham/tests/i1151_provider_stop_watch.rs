//! Issue 1151: `ham watch` says that the model provider stopped a run. No event carries the reason, so the line of `--once`, the status
//! line of a follow and the card at the end of a follow take it from the run's detail (`statusReason`).
#![allow(clippy::unwrap_used)]

mod home;
mod support;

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
