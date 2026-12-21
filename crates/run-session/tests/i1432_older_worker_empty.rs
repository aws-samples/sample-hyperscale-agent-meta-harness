//! Issue 1432 (protocol 1.91.0): a zero-byte attachment is valid, and a worker image of 1.90.0 or older refuses it, which would end the run
//! `stopped_setup_failed`. run-session pins a new run at its first session to the image `live` serves, which during a stage update may still
//! be such a worker. `harness_protocol::image_rows::unread_request` names `attachments.empty` (and `uploads.empty`) for such a row, so
//! `refuse_unread_request` makes the run wait (`Unavailable`, which the machine retries) for a worker that reads it, refuses it on a `v<N>` pin
//! (`Invalid`: that image never changes), and lets it pass on the row of 1.91.0. A held run waits the same way; run-session's code is unchanged.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use dispatcher::endpoints::EndpointState;
use harness_protocol::api::v1::{StartDirectRunRequest, StartWhen};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::Attachment;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::start_session::refuse_unread_request;
use serde_json::{Value, json};
use support::fakes::*;

const NOW: &str = "2026-12-18T05:00:00Z";
const LABEL_RUN: &str = "01KQ0000000000000000000E14";

fn stored(attachments: Vec<Attachment>) -> Value {
    let req: StartDirectRunRequest = serde_json::from_value(json!({
        "prompt": "Answer the review", "target": {"mode": "s3-only"}, "model": MODEL, "rules": [],
        "attachments": attachments
    }))
    .unwrap();
    serde_json::to_value(req).unwrap()
}

fn with_empty() -> Value {
    stored(vec![
        Attachment::new("review-notes.md", "Fix the two findings.\n"),
        Attachment::new("change-since-previous-review.diff", ""),
    ])
}

#[test]
fn i1432_a_1_90_0_worker_waits_for_a_request_with_an_empty_attachment() {
    let e = refuse_unread_request(LABEL_RUN, &with_empty(), Some("1.90.0"), false).unwrap_err();
    assert!(matches!(e, RunSessionError::Unavailable(_)), "{e:?}");
    let words = e.to_string();
    assert!(words.contains("attachments.empty"), "{words}");
    assert!(words.contains("the worker of protocol 1.90.0"), "{words}");
    assert!(words.contains("the run waits"), "{words}");
}

#[test]
fn i1432_a_v_n_pin_to_an_older_worker_refuses_the_request() {
    let e = refuse_unread_request(LABEL_RUN, &with_empty(), Some("1.90.0"), true).unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
    assert!(e.to_string().contains("attachments.empty"), "{e}");
}

#[test]
fn i1432_the_1_91_0_worker_takes_the_request_and_a_request_without_an_empty_item_is_as_before() {
    assert!(refuse_unread_request(LABEL_RUN, &with_empty(), Some("1.91.0"), false).is_ok());
    assert!(refuse_unread_request(LABEL_RUN, &with_empty(), None, false).is_ok());
    let plain = stored(vec![Attachment::new("review-notes.md", "Fix it.\n")]);
    for p in ["1.76.0", "1.89.0", "1.90.0", "1.91.0"] {
        assert!(
            refuse_unread_request(LABEL_RUN, &plain, Some(p), false).is_ok(),
            "{p}"
        );
    }
}

/// `live` serves `version` with `v<version>` READY.
fn live_on(mem: &Mem, version: &str) {
    let mut eps = mem.0.endpoints.lock().unwrap();
    for name in ["live".to_string(), format!("v{version}")] {
        eps.insert(
            name.clone(),
            EndpointState {
                name,
                status: "READY".into(),
                live_version: Some(version.into()),
            },
        );
    }
}

#[tokio::test]
async fn i1432_a_run_with_an_empty_file_waits_while_live_serves_a_1_90_0_worker() {
    set_clock(u64::try_from(parse_utc_unix(NOW).unwrap()).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Answer the review",
        MODEL,
        json!({"attachments": [Attachment::new("change-since-previous-review.diff", "")]}),
    );
    mem.image_protocol("1", "1.90.0");
    mem.image_protocol("2", "1.91.0");
    live_on(&mem, "1");
    let start: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .unwrap();
    let e = handle(&mem.deps(), &start).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Unavailable(_)), "{e:?}");
    assert!(e.to_string().contains("attachments.empty"), "{e}");
    assert!(mem.invocations().is_empty(), "never invoked");
    assert_eq!(mem.run().runtime_endpoint, None, "not pinned");
    // A held run waits the same way.
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: Some("2026-12-18T04:59:00Z".into()),
        after_run: None,
    }));
    let look: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": RUN, "checks": 1})).unwrap();
    assert_eq!(handle(&mem.deps(), &look).await.unwrap()["state"], "wait");
    // `live` moves to an image of 1.91.0: the run starts there.
    live_on(&mem, "2");
    assert_eq!(handle(&mem.deps(), &look).await.unwrap()["state"], "start");
    handle(&mem.deps(), &start).await.unwrap();
    assert_eq!(mem.invoke_targets()[0].1, "v2");
}
