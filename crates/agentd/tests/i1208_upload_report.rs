//! Issue 1208, a file sent as an upload: the whole run, from the run's input to a step of the clean-checkout test report.
//!
//! A file of `--attach` too large for the start request is put at `runs/<run>/input/upload/<name>` before the run starts (issue 1146). The
//! attachments module reads it at startup, places it in `<agent data>/context/attachments/` and names that folder in the engine's environment
//! (`HAMH_ATTACHMENTS_DIR`); the report module keeps the variables of that environment its steps get at its own startup. So a setup line of the
//! run's test commands that reads the upload through the variable works only when `attachments` is asked before `report`, as `Hooks::standard`
//! asks them. `i1208_attachments_steps.rs` builds the steps' environment by hand; these tests go through the real startup of a whole run.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::attachments::AttachmentsHook;
use agentd::direct::hooks::{DirectHook, HookEnv, Hooks};
use agentd::direct::report::{ReportHook, Settings};
use agentd::events::{EventRecorder, TurnControls};
use direct_support::{Direct, Opts, RUN, sha};
use harness_protocol::direct::{DirectOutcome, TestReport, TestStepRole, s3 as keys};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const NAME: &str = "node-toolchain.tar.gz";

/// The run's own test commands: two setup lines that read the upload through the variable (the first fails without it, the second prints
/// its byte count), then three commands that print pytest-style result lines.
const TEST_COMMAND: &str = "# the upload is the toolchain the tests need\n\
setup: test -s \"$HAMH_ATTACHMENTS_DIR/node-toolchain.tar.gz\"\n\
setup: wc -c \"$HAMH_ATTACHMENTS_DIR/node-toolchain.tar.gz\"\n\
echo \"1 passed in 0.01s\"\n\
echo \"2 passed in 0.01s\"\n\
echo \"3 passed in 0.01s\"\n";

/// Bytes that are no text, as a tarball is (90,000 of them).
fn tarball() -> Vec<u8> {
    let mut b = Vec::new();
    for i in 0..22_500u32 {
        b.extend_from_slice(&i.to_le_bytes());
    }
    b
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Order {
    /// The order of the product: `attachments`, then `report`.
    Product,
    /// The other order: `report` keeps the engine's environment before `attachments` names the folder in it.
    ReportFirst,
}

/// A whole run whose request lists one upload (put in the bucket where `ham` puts it) and sends the run's test commands, with the two
/// modules in `order`.
async fn run_with_upload(order: Order) -> (Direct, Vec<u8>) {
    let mut d = Direct::start(Opts {
        test_command: Some(TEST_COMMAND.to_string()),
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let bytes = tarball();
    d.aws.put(&s3::upload_key(RUN, NAME), bytes.clone());
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    v["uploads"] = json!([{"name": NAME, "size": bytes.len(), "sha256": sha(&bytes)}]);
    assert_eq!(
        v["testCommand"],
        json!(TEST_COMMAND),
        "the rig sent the commands"
    );
    let body = serde_json::to_vec(&v).unwrap();
    d.aws.put(&keys::request_key(RUN), body.clone());
    d.req.request.sha256 = sha(&body);
    d.request_json = body;

    let attachments: Arc<dyn DirectHook> = Arc::new(AttachmentsHook::new());
    let report: Arc<dyn DirectHook> = Arc::new(ReportHook::new(Settings {
        enabled: true,
        budget: Duration::from_secs(120),
        step: Duration::from_secs(30),
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_workspace: true,
        guess_build: None,
    }));
    let modules = match order {
        Order::Product => vec![attachments, report],
        Order::ReportFirst => vec![report, attachments],
    };
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{order:?}: {}",
        d.engine_trace()
    );
    // In both orders the session itself found the folder and the upload in it: only the report's copy of the environment differs.
    let dir = d.agent_data().join("context/attachments");
    assert_eq!(std::fs::read(dir.join(NAME)).unwrap(), bytes, "{order:?}");
    let seen = d
        .engine_probe()
        .lines()
        .find_map(|l| l.strip_prefix("HAMH_ATTACHMENTS_DIR="))
        .map(str::to_string);
    assert_eq!(seen, Some(dir.display().to_string()), "{order:?}");
    (d, bytes)
}

fn report_of(d: &Direct) -> TestReport {
    let bytes = d
        .aws
        .get(&keys::test_report_key(RUN))
        .expect("a report was uploaded");
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1208_an_uploaded_file_reaches_the_reports_setup_and_every_command_runs() {
    let (d, bytes) = run_with_upload(Order::Product).await;
    let r = report_of(&d);
    assert_eq!(r.steps.len(), 5, "{r:?}");
    let (setup, tests) = r.steps.split_at(2);
    for s in setup {
        assert_eq!(s.role, TestStepRole::Setup, "{s:?}");
        assert_eq!(s.exit_code, Some(0), "{s:?}");
    }
    assert!(
        setup[1].output_tail.contains(&bytes.len().to_string())
            && setup[1].output_tail.contains(NAME),
        "the setup read the upload through HAMH_ATTACHMENTS_DIR: {:?}",
        setup[1]
    );
    for (i, s) in tests.iter().enumerate() {
        assert_eq!(s.role, TestStepRole::Test, "{s:?}");
        assert!(!s.is_not_run(), "{s:?}");
        assert_eq!(s.exit_code, Some(0), "{s:?}");
        assert_eq!(s.counts.unwrap().passed, i as u32 + 1, "{s:?}");
    }
    let summary = r.summary();
    assert!(!summary.setup_failed, "{summary:?}");
    // The summary takes the largest count of the steps of one runner (`combine_counts` in harness-protocol's `test_report.rs`): three pytest-style
    // steps that print 1, 2 and 3 passed read 3 of 3.
    assert_eq!(
        summary.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 3 of 3"),
        "{r:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1208_with_report_before_attachments_the_setup_fails_and_no_command_runs_so_the_order_matters()
 {
    let (d, _) = run_with_upload(Order::ReportFirst).await;
    let r = report_of(&d);
    assert_eq!(r.steps.len(), 5, "{r:?}");
    let first = &r.steps[0];
    assert_eq!(first.role, TestStepRole::Setup, "{first:?}");
    // `test -s` of a path without the folder exits 1: the setup ran and failed, it was not skipped (a skipped step has no exit code).
    assert!(!first.is_not_run(), "{first:?}");
    assert_eq!(
        first.exit_code,
        Some(1),
        "TRIGGER PRESENT: the report kept the environment before the folder was named, so its setup cannot see the upload: {first:?}"
    );
    for s in &r.steps[1..] {
        assert!(
            s.is_not_run(),
            "a step behind the failed setup is not run: {s:?}"
        );
        assert_eq!(s.exit_code, None, "{s:?}");
    }
    let summary = r.summary();
    assert!(summary.setup_failed, "{summary:?}");
    assert_eq!(summary.claim(), None, "{summary:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1208_the_product_asks_attachments_before_report() {
    let d = Direct::start(Opts::default()).await;
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _) = TurnControls::new();
    let env = HookEnv::new(&d.app, &d.req, &rec, &controls);
    let names = Hooks::standard(&env).names();
    let at = |n: &str| {
        names
            .iter()
            .position(|x| *x == n)
            .unwrap_or_else(|| panic!("{n} is not in {names:?}"))
    };
    assert!(
        at("attachments") < at("report"),
        "crates/agentd/tests/i1208_upload_report.rs: `attachments` must be asked before `report`, because the report keeps the engine's \
         HAMH_ATTACHMENTS_DIR at its own startup and the attachments module sets it there (issue 1208): {names:?}"
    );
}
