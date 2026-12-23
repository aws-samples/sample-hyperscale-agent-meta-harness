//! Issue 1490: the later runs of a series are on the engine and the model of its stored request, whatever the default model is when they start.
//! This pins what the hold does already: the next run's request is the current run's stored object, byte for byte.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::v1::{Schedule, StartWhen};
use harness_protocol::store::s3;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const FIRST: &str = "2026-12-04T09:00:00Z";

#[tokio::test]
async fn i1490d_the_next_run_of_a_series_keeps_the_model_of_the_stored_request() {
    for model in [
        "global.anthropic.claude-sonnet-5-5",
        "us.anthropic.claude-opus-5-5",
        "us.anthropic.claude-opus-5-6",
    ] {
        let at = harness_protocol::common::parse_utc_unix(FIRST).unwrap();
        set_clock(u64::try_from(at).unwrap() * 1_000);
        let mem = Mem::default();
        mem.seed(RunTarget::S3Only, "Run the nightly dependency audit", model);
        {
            let mut runs = mem.0.runs.lock().unwrap();
            let r = runs.get_mut(RUN).unwrap();
            r.start_when = Some(Box::new(StartWhen {
                at: Some(FIRST.to_string()),
                after_run: None,
            }));
            r.schedule = Some(Box::new(Schedule {
                first_at: FIRST.to_string(),
                every_s: 86_400,
                until: None,
            }));
        }
        let op: Op =
            serde_json::from_value(json!({"op": "hold-check", "runId": RUN, "checks": 1})).unwrap();
        handle(&mem.deps(), &op).await.unwrap();
        let next: Vec<String> = mem
            .0
            .runs
            .lock()
            .unwrap()
            .keys()
            .filter(|k| *k != RUN)
            .cloned()
            .collect();
        assert_eq!(next.len(), 1, "{next:?}");
        let stored: Value =
            serde_json::from_slice(&mem.0.blobs.lock().unwrap()[&s3::request_key(&next[0])])
                .unwrap();
        assert_eq!(stored["model"], json!(model));
    }
}
